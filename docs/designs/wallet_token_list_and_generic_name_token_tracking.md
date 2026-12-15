# Wallet: List Owned Tokens (`wallet token-list`) and Generic Name-Token Tracking (Issue #41)

- **Author:** Luigi Minardi
- **Status:** Implemented
- **Date:** 2026-12-14

---

## Overview

In the **Name-Token** protocol (defined in [`docs/domain.md`](../domain.md)), any Bitcoin UTXO whose `scriptPubKey` begins with an `OP_FALSE OP_IF "name" <label> ... OP_ENDIF` inscription represents a Name-Token, and a **DNS-Nostr Token** is a specialization whose label conforms to RFC 1034 DNS rules and whose `"dns-nostr"` section carries a 32-byte Nostr public key. `dns_nostr_wallet` isolates all wallet-owned Token UTXOs on the dedicated derivation chain `m/44'/coin'/0'/0x6E616D65/i` so standard BIP 84 wallets do not accidentally spend them.

Today, `dns_nostr_wallet` can create or import a BIP 39 seed, sync BIP 84 Standard UTXOs, check spendable balance, send Bitcoin, mint a DNS-Nostr Token (`wallet token-mint <label>`), and publish DNS zone files to Nostr (`wallet dns-publish <label> --zone-file <path>`). However, the wallet provides no command to inspect which Name-Tokens it currently owns, and its block-discovery logic ignores any on-chain Name-Token locked to `m/44'/coin'/0'/0x6E616D65/i` unless it carries both a valid DNS label and a valid `"dns-nostr"` section.

This design addresses both gaps:

1. **Generic Name-Token tracking in `dns_nostr_wallet`:** Expand block discovery, persistence, duplicate-label mint protection, and publish error classification from DNS-Nostr Tokens only to arbitrary valid `name_token::Inscription` UTXOs locked to the wallet's `0x6E616D65` P2PKH chain.
2. **Add `dns_nostr_wallet wallet token-list` (`just wallet token-list`):** Verify wallet existence and configured network before making any RPC calls, sync Bitcoin state via Bitcoin Core, persist updated wallet state, and print a deterministic, compact single-line JSON array of the wallet's active (`Pending` and `Confirmed`) owned Name-Tokens to `stdout`.

## The Problem

1. **No way to inspect owned tokens:** After minting tokens or importing an existing BIP 39 seed (`wallet import`), operators and automated scripts (including `end_to_end` suites) have no supported CLI command to verify which labels the wallet owns, whether a mint is still `Pending` or `Confirmed`, how many confirmations it has, which outpoint holds it, or which Nostr public key is inscribed in it. Users must either inspect SQLite directly or probe `wallet dns-publish` / `wallet token-mint` by trial and error.
2. **Wallet discovery is blind to generic and name-only Name-Tokens:** The Name-Token protocol allows arbitrary `0..=520`-byte labels and zero or more protocol sections (including name-only tokens with no `"dns-nostr"` section, or tokens carrying other protocol sections). Because `DnsNostrWallet::discover_block_token_outputs` currently filters with `DnsNostrToken::try_from_txout_with_locking_script`, any name-only or non-DNS Name-Token sent to a wallet `0x6E616D65/i` address is silently ignored during normal sync and `wallet import`.
3. **Cross-command inconsistencies once generic tokens are tracked:**
   - `wallet token-mint <label>` currently checks for active duplicates by parsing each stored output through `dns_nostr_token()`. If the wallet owns an active name-only token whose raw label bytes are `b"alice"`, `wallet token-mint alice` would overlook it and mint a second token for `"alice"`.
   - `wallet dns-publish <label>` currently skips stored outputs where `dns_nostr_token()` returns `None`. If the wallet owns an active name-only token for `"alice"`, `wallet token-list` would display `"alice"` while `wallet dns-publish alice` would report `TokenNotFound("alice")` (or surface an older `Spent`/`Evicted` error, or tell the user to wait for confirmations on an unpublishable token).
   - `SqliteNameTokenWalletRepository::load` currently reads stored token `script_pubkey` blobs without verifying that they contain a valid `name_token::Inscription`. A corrupted script in `wallet.sqlite` would either be dropped silently or trigger a panic during listing.
4. **Ambiguous text formatting for machine consumption and arbitrary bytes:** A space-delimited `<label> <first_position>` format cannot safely represent `Pending` tokens (which have no block position), transferred tokens (whose original mint position is unavailable without chain-wide ancestry indexing), or generic Name-Token labels containing whitespace, control characters, empty bytes, or non-UTF-8 bytes.

## Goals

- Add the zero-argument CLI subcommand `dns_nostr_wallet wallet token-list` (and expose `just wallet token-list` in `justfile`):
  - Verify wallet existence and network match (`wallet.network() == configured_network`) before issuing any Bitcoin Core RPC calls.
  - Sync Bitcoin state with Bitcoin Core via `SyncService::sync` and persist staged updates via `repository.save`.
  - Print a compact single-line JSON array (`[]` when no active tokens exist) to `stdout` on exit code `0`, and print `error: ...` to `stderr` on exit code `1`.
  - Include only active owned Token UTXOs (`Pending` and `Confirmed`), excluding `Spent` and `Evicted` outputs.
  - Emit a fixed seven-key object for every token entry (`label`, `label_hex`, `outpoint`, `status`, `block_height`, `confirmations`, `nostr_pubkey`), always serializing `null` fields rather than omitting them.
  - Represent arbitrary `0..=520`-byte raw labels unambiguously with `label` (`string | null`, valid UTF-8 with no Unicode control characters; empty `b""` renders as `""`) paired with `label_hex` (lowercase hex of raw label bytes).
  - Populate `nostr_pubkey` only when the inscription parses as a valid `DnsNostrToken` (valid RFC 1034 DNS label plus valid 32-byte pubkey in the first `b"dns-nostr"` section); otherwise emit `null`.
  - Sort output deterministically in ascending order by `(derivation_index, outpoint.txid.to_string(), outpoint.vout)` without exposing `derivation_index` in JSON.
  - Compute `confirmations` safely (`0` when pending; checked subtraction + saturating increment against chain tip height when confirmed).
- Expand `DnsNostrWallet` block discovery to track any valid `name_token::Inscription` locked to the wallet's `m/44'/coin'/0'/0x6E616D65/*` P2PKH chain (both on incremental sync and `wallet import`) while keeping zero parsing overhead on non-wallet outputs.
- Generalize wallet token output naming (`NameTokenOutput` / `name_token_outputs`) and validate `Inscription::from_txout` when loading stored token rows from SQLite (returning `CorruptedState` on invalid scripts).
- Enforce raw-byte label duplicate checks (`inscription.label.as_bytes() == label.as_bytes()`) across all active owned Name-Tokens in `wallet token-mint <label>`.
- Reject active generic tokens lacking a valid `"dns-nostr"` section in `wallet dns-publish <label>` with a dedicated `TokenMissingDnsNostrSection(Label)` error ranked explicitly between foreign-pubkey DNS-Nostr outputs and pending valid DNS-Nostr outputs.
- Verify behavior with unit tests (`just test`) and full-stack regtest E2E tests (`just test-e2e`), and update `AGENTS.md`, `README.md`, `docs/domain.md`, and affected per-directory contract `README.md` files.

## Non-Goals

- Global on-chain **First-is-Root Uniqueness** conflict detection or chain-wide Name-Token indexing inside `dns_nostr_wallet` (the wallet reports its own `0x6E616D65` UTXOs only and does not guarantee global label authority or that a foreign `nostr_pubkey` can be published by this wallet).
- Token update (Issue #38), transfer (Issue #39), or revocation (Issue #40) commands.
- Plain-text table output, pretty-printed JSON, or CLI flags such as `--json`, `--all`, or `--offline`.
- Backward-compatible SQLite schema migrations or automatic retroactive token rescans for pre-existing local `0.0.0` `wallet.sqlite` files (pre-production databases can be reset via `just containers-reset` or recreated via `wallet import`).
- Original-mint `first_position` ancestry tracking across updates or transfers.
- Nostr relay queries or zone-file lookups during `wallet token-list`.

## Open Questions

None.

## Critical User Journeys (CUJs)

### CUJ 1: Inspect Empty, Pending, and Confirmed Minted Tokens

- **Given:** Running regtest `bitcoind` (`-acceptnonstdtxn=1`) and a newly created, funded `dns_nostr_wallet` with no tokens yet.
- **When:**
  1. The user runs `wallet token-list`.
  2. The user runs `wallet token-mint alice` (without mining a block) and runs `wallet token-list`.
  3. One block is mined at height `H`, then a second block is mined at height `H + 1`, and the user runs `wallet token-list` after each block.
- **Then:**
  - Step 1 prints `[]` on a single line to `stdout` and exits `0`.
  - Step 2 prints a single-line JSON array containing one entry for `"alice"` with `label: "alice"`, `label_hex: "616c696365"`, `outpoint: "<txid>:0"`, `status: "pending"`, `block_height: null`, `confirmations: 0`, and `nostr_pubkey` equal to the wallet's 64-character lowercase hex derived NIP-06 (`1237'`) Nostr pubkey for `"alice"`.
  - Step 3 updates the entry to `status: "confirmed"`, `block_height: H`, and `confirmations: 1` after the first block, then `confirmations: 2` after the second block, persisting the synced state in `wallet.sqlite`.

### CUJ 2: Discover and List Generic, Non-UTF-8, and Multi-Output Name-Tokens

- **Given:** Running regtest `bitcoind` and a wallet whose `0x6E616D65` P2PKH addresses receive confirmed on-chain inscriptions including:
  1. A name-only token for `b"bob"` (no `"dns-nostr"` section) at derivation index `0`.
  2. A token carrying non-UTF-8 raw label bytes (for example `[0xFF, 0xFE]`) or control bytes (for example `b"bad\nlabel"`) or an empty 0-byte label (`b""`) at derivation index `1`.
  3. Two distinct confirmed token outputs paying to the same derivation index `2`.
- **When:** The user imports the wallet seed into a fresh `DNS_NOSTR_WALLET_DIR` via `wallet import <words...>` (or syncs an existing wallet) and runs `wallet token-list`.
- **Then:**
  - All active generic Name-Tokens on `m/44'/coin'/0'/0x6E616D65/*` are discovered and emitted in a single-line JSON array ordered ascending by `(derivation_index, outpoint.txid.to_string(), outpoint.vout)`.
  - Name-only and non-DNS tokens serialize `"nostr_pubkey": null`.
  - Non-UTF-8 and control-character labels serialize `"label": null` alongside their exact lowercase hex in `label_hex`; an empty 0-byte label serializes `"label": ""` and `"label_hex": ""`.
  - `derivation_index` is not emitted in the JSON output.

### CUJ 3: Consistent Cross-Command Rules for Generic Name-Tokens

- **Given:** A synced `dns_nostr_wallet` holding an active (confirmed or pending) name-only Name-Token for raw label bytes `b"alice"` (with no `"dns-nostr"` section).
- **When:**
  1. The user runs `wallet token-mint alice`.
  2. The user runs `wallet dns-publish alice --zone-file data/zone-files/example.zone`.
  3. Separately, the wallet also holds a confirmed valid DNS-Nostr Token for `"alice"` whose `nostr_pubkey` matches the wallet's derived `1237'` key, and the user runs `wallet dns-publish alice --zone-file data/zone-files/example.zone`.
- **Then:**
  - Step 1 exits non-zero with an error stating that the wallet already owns an active token for `"alice"`, without broadcasting a transaction.
  - Step 2 exits non-zero with a distinct error stating that the wallet's active token for `"alice"` does not contain a valid `"dns-nostr"` section (rather than reporting `TokenNotFound` or asking the user to wait for confirmations), without publishing to Nostr.
  - Step 3 succeeds because a confirmed matching DNS-Nostr Token takes precedence over an active token missing a `"dns-nostr"` section.

### CUJ 4: Hide Spent/Evicted Tokens and Surface Operational Failures

- **Given:** A synced `dns_nostr_wallet` tracking active tokens, plus operational failure scenarios.
- **When:**
  1. A confirmed Token UTXO is spent on-chain, or a pending mint transaction is evicted from the mempool (or disconnected in a chain reorganization and dropped), and the user runs `wallet token-list`.
  2. A shallow chain reorganization disconnects only the spending block while keeping the creation block, and the user runs `wallet token-list`.
  3. The user runs `wallet token-list` against a missing wallet directory, a mismatched `DNS_NOSTR_NETWORK`, an unreachable Bitcoin Core RPC endpoint, or a `wallet.sqlite` row whose stored `script_pubkey` is not a valid `name_token::Inscription`.
- **Then:**
  - In case 1, `Spent` and `Evicted` outputs are omitted from the JSON array (`[]` if no other active tokens remain).
  - In case 2, the restored `Confirmed` token reappears in `wallet token-list` with its original `block_height` and updated `confirmations`.
  - In case 3, `wallet token-list` writes `error: ...` to `stderr` and exits `1` without printing partial JSON to `stdout`. Missing wallet, network mismatch, and corrupted SQLite state fail before any Bitcoin Core RPC calls.

---

## Technical Plan (Architecture)

### 1. Architectural Overview & Crate Dependency Direction

Source-code dependencies point strictly inward across workspace crates and within `dns_nostr_wallet`:

- **`name_token` and `dns_nostr_token` (unchanged):** Already expose `name_token::Inscription::from_txout`, `name_token::Inscription::from_txout_with_locking_script`, `name_token::Label`, and `DnsNostrToken::try_from_inscription`. No changes are required in either domain library crate.
- **`dns_nostr_wallet/Cargo.toml`:** Add a direct path dependency on `name_token = { path = "../name_token" }` plus workspace-pinned `serde.workspace = true` and `serde_json.workspace = true` (already present in the root `Cargo.toml` `[workspace.dependencies]`, adding zero new external crates to `Cargo.lock`).
  - `name_token` is used in `domain/` (`name_token_output.rs`, `dns_nostr_wallet.rs`) for generic inscription parsing and raw label bytes, and in `adapters/sqlite_name_token_wallet_repository.rs` for load-time `Inscription::from_txout` integrity validation.
  - `serde` and `serde_json` are confined strictly to `adapters/cli_controller.rs` via a private presentation DTO. Domain entities, value objects, and application use cases never import `serde` or `serde_json`.
  - Hex encoding reuses `bitcoin::hex::DisplayHex` (for `label_hex`) and `nostr_sdk::PublicKey::to_hex()` (for `nostr_pubkey`); no external `hex` crate is added.
- **`end_to_end/Cargo.toml`:** Add `serde_json.workspace = true` so black-box E2E scenarios can parse and validate `wallet token-list` JSON output strictly.

```text
┌──────────────────────────────────────────────────────────────────────────────────────────┐
│ dns_nostr_wallet (Binary Crate — Synchronous Core, Clean Architecture)                   │
│                                                                                          │
│  Composition Root: main.rs (wires EnvironmentConfig, SQLite, RPC, SyncService, Usecases) │
│                                                                                          │
│  Adapters:   CliController (adds WalletCommand::TokenList, private TokenListEntryDto,    │
│                             serde_json::to_string compact single-line JSON output)       │
│              SqliteNameTokenWalletRepository (renames table -> name_token_outputs,       │
│                             validates Inscription::from_txout on load -> CorruptedState) │
│              RpcBlockchainAdapter, NostrSdkRelayAdapter, EnvironmentConfig (unchanged)   │
│                 │                                                                        │
│                 ▼                                                                        │
│  Application: ListTokensUsecase (load -> verify network -> sync -> save -> active_tokens)│
│               MintTokenUsecase (active raw-byte duplicate check via DnsNostrWallet)      │
│               PublishDnsUsecase (+ TokenMissingDnsNostrSection(Label) error mapping)     │
│                 │                                                                        │
│                 ▼                                                                        │
│  Domain:      DnsNostrWallet (generic Inscription discovery, active_tokens projection,   │
│                               raw-byte duplicate check, dns-publish error precedence)    │
│               NameTokenOutput, TokenOutputStatus, StagedTokenChanges,                    │
│               OwnedNameToken, ActiveTokenStatus (in domain/name_token_output.rs)         │
│               SyncService, KeyDerivationPolicy, ZoneFile, Ports (unchanged)              │
└──────────────────────────────┬───────────────────────────────────────┬───────────────────┘
                               │                                       │
         uses DnsNostrToken,   │                                       │ uses Inscription,
         Label, try_from_      │                                       │ Label
         inscription           ▼                                       ▼
┌──────────────────────────────────────────┐     ┌─────────────────────────────────────────┐
│ dns_nostr_token (unchanged)              │────▶│ name_token (unchanged)                  │
│  DnsNostrToken::try_from_inscription     │     │  Inscription::from_txout                │
│  Label (RFC 1034 DNS label)              │     │  Inscription::from_txout_with_locking_  │
└──────────────────────────────────────────┘     │    script                               │
                                                 └─────────────────────────────────────────┘
```

---

### 2. Domain Data Model & Active-Token Projection (`domain/name_token_output.rs`)

Because the wallet now tracks arbitrary Name-Tokens rather than only DNS-Nostr Tokens, rename `domain/dns_nostr_token_output.rs` to `domain/name_token_output.rs` and `DnsNostrTokenOutput` to `NameTokenOutput`:

- **`NameTokenOutput`:** Retains its four fields (`outpoint: OutPoint`, `txout: TxOut`, `derivation_index: u32`, `status: TokenOutputStatus`) and `is_unspent_active()` / `is_confirmed_unspent()` predicates.
  - Add `pub fn inscription(&self) -> Option<name_token::Inscription>` delegating to `name_token::Inscription::from_txout(&self.txout)`.
  - Update `pub fn dns_nostr_token(&self) -> Option<DnsNostrToken>` to parse lazily via `self.inscription().and_then(|inscription| DnsNostrToken::try_from_inscription(&inscription).ok())`, keeping `dns_nostr_token` as the single source of truth for `"dns-nostr"` protocol parsing.
- **`StagedTokenChanges`:** Replaces `Vec<DnsNostrTokenOutput>` with `Vec<NameTokenOutput>`.
- **Typed read projection for listing (`OwnedNameToken` and `ActiveTokenStatus`):** Define pure domain value types in `domain/name_token_output.rs` (no `serde` derives, no `derivation_index` leakage):
  - `ActiveTokenStatus`:
    - `Pending`
    - `Confirmed { block_height: u32, confirmations: u32 }`
  - `OwnedNameToken`:
    - `pub label: name_token::Label` (raw `0..=520`-byte label)
    - `pub outpoint: OutPoint`
    - `pub status: ActiveTokenStatus`
    - `pub nostr_pubkey: Option<nostr_sdk::PublicKey>`

Modeling `ActiveTokenStatus` as an algebraic enum makes invalid combinations (such as `Pending` with a `block_height` or `Confirmed` without a `block_height`) unrepresentable in the domain and application layers.

---

### 3. Aggregate Root Changes (`domain/dns_nostr_wallet.rs`)

#### 3.1 Generic Name-Token Block Discovery

In `DnsNostrWallet::discover_block_token_outputs`:

1. Keep the O(1) fast path unchanged: skip any output with `script_bytes.len() <= 25`, extract the trailing 25 bytes `tail_25`, and look up `tail_25` in `TokenScriptLookahead` (`m/44'/coin'/0'/0x6E616D65/*`). Non-wallet outputs incur zero inscription-parsing overhead.
2. Replace `DnsNostrToken::try_from_txout_with_locking_script(txout)` with `name_token::Inscription::from_txout_with_locking_script(txout)`.
3. Keep the exact boundary check `locking_script.as_bytes() == tail_25` so forged scripts such as `<valid inscription> OP_RETURN <25-byte P2PKH>` remain rejected.
4. Keep `upsert_confirmed_token_output`, monotonic `next_token_derivation_index` advancement, gap-limit lookahead expansion, `mark_block_spent_token_outputs`, `reconcile_token_outputs_with_local_chain`, and `apply_evicted_txs` intact—all lifecycle transitions automatically apply to generic `NameTokenOutput`s on both incremental sync and `wallet import`.

#### 3.2 Pure Active-Token Listing Projection (`DnsNostrWallet::active_tokens`)

Add `pub fn active_tokens(&self) -> Vec<OwnedNameToken>` on `DnsNostrWallet` (pure read method decoupled from `SyncService`):

1. Read `tip_height = self.bdk_wallet.latest_checkpoint().height()`.
2. Filter `self.token_outputs` to active entries (`output.is_unspent_active()`, i.e. `Pending` or `Confirmed`).
3. For each active output:
   - Parse the output's `name_token::Inscription`, skipping any unparseable entry defensively without panicking (SQLite load-time validation prevents invalid scripts from entering a loaded wallet).
   - Attempt to parse the inscription as a `DnsNostrToken` and extract its `nostr_pubkey`; any non-DNS label or inscription lacking a valid 32-byte pubkey in its first `b"dns-nostr"` section yields `None`.
   - Derive `status`:
     - `Pending` maps to `ActiveTokenStatus::Pending`.
     - `Confirmed` maps to `ActiveTokenStatus::Confirmed` with the confirmation block height and a checked confirmation count (`tip_height - block_height + 1`, saturating on overflow and falling back to `0` if `tip_height < block_height`), mirroring the confirmation math used in `unspendable_outpoints`.
4. Sort deterministically ascending by `(output.derivation_index, output.outpoint.txid.to_string(), output.outpoint.vout)` and strip the sort key before returning `Vec<OwnedNameToken>`.
   - Sorting by `outpoint.txid.to_string()` (display-order big-endian hex) and numeric `outpoint.vout` avoids `bitcoin::OutPoint::cmp`'s internal little-endian byte ordering and avoids string-sorting `:10` before `:2` when multiple active outputs pay to the same `0x6E616D65/i` key.

#### 3.3 Raw-Byte Duplicate Guard for `wallet token-mint`

Update `DnsNostrWallet::has_active_token_for_label(&self, label: &dns_nostr_token::label::Label) -> bool` to match raw inscription label bytes across all active outputs:

- Check whether any active (`Pending` or `Confirmed`) token output parses as a `name_token::Inscription` whose raw label bytes equal the requested label's bytes.
- Exact raw-byte matching means an active generic token for `b"alice"` blocks `wallet token-mint alice`, while `b"ALICE"` (distinct raw bytes) does not.
- Update `WalletError::LabelAlreadyMinted(label)` `Display` text to `"wallet already holds an active token UTXO for label `{label}`"` (matching `MintTokenUsecaseError::LabelAlreadyMinted`), reflecting active ownership whether minted locally or received.

#### 3.4 `wallet dns-publish` Error Classification & Precedence

Add `WalletError::TokenMissingDnsNostrSection(Label)` (and corresponding `PublishDnsUsecaseError::TokenMissingDnsNostrSection(Label)`) with `Display`:
`"active token for label `{label}` does not contain a valid `dns-nostr` section"`.

In `DnsNostrWallet::sign_dns_zone_event(&self, label: &Label, zone_file: &ZoneFile)`:

1. Match every stored output in `self.token_outputs` whose parsed inscription has raw label bytes equal to the requested label's bytes, skipping any output that does not parse or does not match.
2. Attempt `DnsNostrToken::try_from_inscription(&inscription).ok()`. Because `label` is already a validated `dns_nostr_token::Label` with identical bytes, failure here means the `"dns-nostr"` section is missing or has a missing/invalid 32-byte public key.
3. Evaluate candidates using this strict precedence order:
   1. `Confirmed` + valid `DnsNostrToken` + `token.nostr_pubkey == expected_pubkey` -> sign and return `Ok(event)` immediately.
   2. `Confirmed` + valid `DnsNostrToken` + foreign `nostr_pubkey` -> `Err(WalletError::TokenPubkeyMismatch { label, expected })`.
   3. `Confirmed | Pending` + missing/invalid `dns-nostr` section -> `Err(WalletError::TokenMissingDnsNostrSection(label))`.
   4. `Pending` + valid `DnsNostrToken` -> `Err(WalletError::TokenPendingConfirmation(label))`.
   5. `Spent` (any matching raw label) -> `Err(WalletError::TokenSpent(label))`.
   6. `Evicted` (any matching raw label) -> `Err(WalletError::TokenEvicted(label))`.
   7. None matched -> `Err(WalletError::TokenNotFound(label))`.

Ranking active generic tokens missing a valid `dns-nostr` section ahead of `TokenPendingConfirmation`, `TokenSpent`, `TokenEvicted`, and `TokenNotFound` ensures users are never told to wait for confirmations on an unpublishable token, while a confirmed matching DNS-Nostr Token still wins even if an attacker sends dust with a name-only inscription for the same label.

---

### 4. SQLite Persistence (`adapters/sqlite_name_token_wallet_repository.rs`)

- **Table rename (no migration):** Rename `dns_nostr_token_outputs` to `name_token_outputs` in `init_tables_raw`, `upsert_token_output`, `select_token_outputs`, and repository tests. All column names, types, primary key `(txid, vout)`, and `CHECK` constraints remain identical. Because `map_read_error` already maps `"no such table"` to `WalletRepositoryError::CorruptedState`, any legacy pre-release `0.0.0` `wallet.sqlite` fails fast before RPC (recreated via `just containers-reset` or `wallet import`).
- **Load-time inscription integrity check:** In `decode_token_output_row`, construct `txout` and validate `name_token::Inscription::from_txout(&txout).is_some()`. If validation fails, return `Err(WalletRepositoryError::CorruptedState(format!("invalid token inscription script for token output `{txid}:{vout}`")))`. This guarantees no corrupted script can silently disappear from `wallet token-list` or trigger a runtime panic.

---

### 5. Application Use Case (`application/list_tokens_usecase.rs`)

Add `ListTokensUsecase` following the exact pattern of `PublishDnsUsecase` (without `NostrRelayPort`) and omitting any unused `Blockchain(BlockchainError)` variant:

```text
ListTokensUsecase::execute(&self) -> Result<Vec<OwnedNameToken>, ListTokensUsecaseError>
  1. wallet = repository.load()?.ok_or(WalletNotFound)?
  2. verify wallet.network() == self.network else Err(NetworkMismatch { configured, stored })
  3. sync_service.sync(&mut wallet, &*blockchain)?    // errors -> Sync(SyncServiceError)
  4. repository.save(&mut wallet)?                    // no-op when !wallet.has_staged_changes()
  5. Ok(wallet.active_tokens())
```

Error enum:
- `ListTokensUsecaseError::WalletNotFound`
- `ListTokensUsecaseError::NetworkMismatch { configured: Network, stored: Network }`
- `ListTokensUsecaseError::Sync(SyncServiceError)`
- `ListTokensUsecaseError::Wallet(String)` (from `WalletRepositoryError`)

Because checks 1 and 2 run before `sync_service.sync`, missing wallets, corrupted SQLite state (including invalid token scripts), and network mismatches fail with zero Bitcoin Core RPC calls.

---

### 6. CLI Presentation & Composition Root (`adapters/cli_controller.rs`, `main.rs`)

- **CLI grammar (`WalletCommand::TokenList`):** Zero arguments and zero flags (`dns_nostr_wallet wallet token-list`; already forwarded by `just wallet token-list` via `wallet *args`). Help text states explicitly that the command syncs against Bitcoin Core and lists active wallet-owned Name-Token UTXOs only (no global First-is-Root uniqueness check, no guarantee that a foreign `nostr_pubkey` is publishable by this wallet).
- **Private presentation DTO (`TokenListEntryDto`):** Confined to `adapters/cli_controller.rs` with `#[derive(Serialize)]` and all seven fields always emitted (no `skip_serializing_if`):

| JSON Key | JSON Type | Source & Formatting Rule |
| -------- | --------- | ------------------------ |
| `label` | `string \| null` | Valid UTF-8 string with no Unicode control characters (C0/DEL/C1); empty `b""` renders as `""`; non-UTF-8 or control-character labels render as `null` |
| `label_hex` | `string` | Lowercase hex of raw label bytes via `bitcoin::hex::DisplayHex` (`""` for empty `b""`) |
| `outpoint` | `string` | `outpoint.to_string()` (`"<txid>:<vout>"`) |
| `status` | `string` | `"pending"` or `"confirmed"` |
| `block_height` | `u32 \| null` | `null` when pending; block height when confirmed |
| `confirmations` | `u32` | `0` when pending; `>= 1` on a synced chain (checked tip minus block height + 1; `0` defensively if `tip_height < block_id.height`) when confirmed |
| `nostr_pubkey` | `string \| null` | 64-char lowercase hex via `PublicKey::to_hex()` iff valid `DnsNostrToken`; otherwise `null` |

- **Output & error contract:**
  - `CliController::token_list` serializes `Vec<TokenListEntryDto>` with `serde_json::to_string(&entries)` (compact single-line JSON; empty wallet prints `[]`).
  - `main.rs` prints the returned string on a single line to `stdout` with exit code `0`, or prints `error: <message>` to `stderr` with exit code `1`.
  - `main.rs` constructs `ListTokensUsecase` and injects it into `CliController::new(...)`.

---

### 7. Non-Functional Considerations

- **Scanning performance:** Checking the 25-byte `P2PKH` tail against `TokenScriptLookahead` before invoking `Inscription::from_txout_with_locking_script` keeps block scanning O(1) per output with zero parsing cost on unrelated transactions.
- **Security & terminal safety:** Secrets (`mnemonic`, `master_key`) and internal metadata (`derivation_index`) never appear in JSON output or error strings. Filtering Unicode control characters (`char::is_control`) out of `label` prevents an attacker from injecting ANSI escape sequences or newlines into operator terminals via crafted on-chain inscriptions while preserving lossless identity in `label_hex`.
- **Sync & persistence behavior:** `wallet token-list` always requires Bitcoin Core RPC reachability to guarantee fresh confirmation counts, spend detection, and reorg reconciliation. `repository.save` short-circuits immediately when `sync` produces no staged changes, avoiding redundant SQLite writes on unchanged tips.

---

## Risks & Limits

1. **Dust-griefing DoS on `wallet token-mint`:** A third party who observes any wallet `0x6E616D65/i` P2PKH address on-chain can send dust with a name-only inscription for `b"<label>"`. Because `has_active_token_for_label` checks raw label bytes across all active owned Name-Tokens, that inbound dust UTXO blocks `wallet token-mint <label>` via CLI until revoke/transfer commands ship (Issues #38–#40). `wallet dns-publish` remains protected by precedence rule 1 (a confirmed matching DNS-Nostr Token still takes precedence over an inbound name-only token).
2. **False-authority / unpublishable-token UX risk:** `wallet token-list` reports only the wallet's own `0x6E616D65` UTXOs. It does not check global First-is-Root authority on Bitcoin, nor does it verify that a non-null `nostr_pubkey` matches the wallet's derived NIP-06 (`1237'`) key. CLI help text states both limits explicitly.
3. **Gap-limit discovery ceiling & unpaginated JSON output:** `TokenScriptLookahead` scans `TOKEN_DISCOVERY_GAP_LIMIT = 20` indices ahead of the highest discovered derivation index; tokens sent beyond that gap are not discovered until earlier indices are used. `wallet token-list` emits an unpaginated single-line JSON array bounded by the count of active owned Token UTXOs.
4. **Pre-release SQLite schema break:** Renaming `dns_nostr_token_outputs` to `name_token_outputs` without a migration causes existing local `0.0.0` `wallet.sqlite` files to fail fast with `CorruptedState`. Local development databases must be reset via `just containers-reset` or recreated via `wallet import`.

---

## Alternatives Considered

### Alternative 1: Global First-is-Root Conflict Checking in `wallet token-list`

- **Pros:** Would report whether each wallet-owned token is globally authoritative on Bitcoin, matching what `dns_nostr_server` resolves.
- **Cons:** Requires `dns_nostr_wallet` to scan and index every Name-Token across the entire blockchain (not just its own `0x6E616D65` outputs), duplicating `dns_nostr_server`'s global index, expanding local SQLite storage, and slowing wallet sync.
- **Reason for Rejection:** The wallet stays scoped to its own `0x6E616D65` UTXOs and does not duplicate `dns_nostr_server`'s global chain index.

### Alternative 2: Nested `wallet token list` Subcommand Grammar

- **Pros:** Groups token commands under a nested `token` subcommand namespace (`wallet token list`, `wallet token mint`, etc.).
- **Cons:** Breaks consistency with the already-shipped flat hyphenated CLI grammar (`wallet token-mint`, `wallet dns-publish`) and either breaks existing scripts or introduces duplicate alias paths.
- **Reason for Rejection:** `wallet token-list` follows the established flat hyphenated CLI grammar (`wallet token-mint`, `wallet dns-publish`).

### Alternative 3: Space-Delimited Plain-Text `<label> <first_position>` Output

- **Pros:** Avoids adding `serde` and `serde_json` to `dns_nostr_wallet` and produces compact human-readable lines.
- **Cons:** `Pending` tokens have no block position; updated or transferred tokens cannot recover original-mint `first_position` without chain-wide ancestry traversal (`txindex`); generic `0..=520`-byte labels containing whitespace, control bytes, empty bytes, or non-UTF-8 bytes break space-delimited framing.
- **Reason for Rejection:** Plain-text space-delimited framing cannot losslessly represent pending, transferred, or arbitrary-byte Name-Tokens; structured JSON is required.

### Alternative 4: Single `label` String with `"0x..."` Hex Fallback for Non-UTF-8 Bytes

- **Pros:** Eliminates the second `label_hex` field for ordinary ASCII DNS labels.
- **Cons:** Creates an unresolvable encoding collision: a valid UTF-8 label literally starting with `"0x"` (such as `"0xdeadbeef"`) serializes identically to raw non-UTF-8 bytes, preventing lossless decoding by callers.
- **Reason for Rejection:** Replaced by dual projection (`label: string | null` plus always-present `label_hex: string`) so UTF-8 labels starting with `"0x"` never collide with raw non-UTF-8 bytes.

### Alternative 5: Keep Wallet Discovery Restricted to `DnsNostrToken` Only

- **Pros:** Smaller diff with no direct `name_token` dependency in `dns_nostr_wallet`, no rename of `DnsNostrTokenOutput` / `dns_nostr_token_outputs`, and no `TokenMissingDnsNostrSection` error branch in `wallet dns-publish`.
- **Cons:** Silently ignores valid on-chain name-only and non-DNS Name-Tokens locked to the wallet's `m/44'/coin'/0'/0x6E616D65/*` chain during sync and `wallet import`, hiding owned Token UTXOs from operators and allowing `wallet token-mint` to duplicate an already-owned raw label.
- **Reason for Rejection:** Generic and name-only Name-Tokens will exist on-chain and must be tracked on the wallet's `0x6E616D65` chain.

### Alternative 6: Extract `nostr_pubkey` from a `b"dns-nostr"` Section on Non-DNS Labels

- **Pros:** Surfaces an inscribed `"dns-nostr"` pubkey even when the token's label is uppercase or otherwise fails RFC 1034 DNS validation.
- **Cons:** Diverges from `DnsNostrToken::try_from_inscription`, `dns_nostr_server`, and `wallet dns-publish` (which all require a valid RFC 1034 label), duplicates protocol parsing outside `dns_nostr_token`, and misleads operators into treating an unresolvable token as a valid DNS-Nostr Token.
- **Reason for Rejection:** `nostr_pubkey` must be `null` unless the token is a full valid `DnsNostrToken` (valid RFC 1034 DNS label plus valid `b"dns-nostr"` section).

### Alternative 7: Pretty-Printed Multi-Line JSON Output

- **Pros:** Easier for a human to scan directly in a terminal without piping to `jq`.
- **Cons:** Breaks single-line `stdout` conventions shared by all other wallet commands (`address`, `balance`, `send`, `token-mint`, `dns-publish`) and complicates single-line log or shell capture.
- **Reason for Rejection:** Compact single-line JSON (`serde_json::to_string`) matches existing single-line CLI output and can be formatted with `jq` when needed.

### Alternative 8: Sort Output by Visible `label_hex` Instead of `derivation_index`

- **Pros:** Output ordering is verifiable strictly from fields emitted in the JSON payload.
- **Cons:** Discards wallet derivation order across sequential mints and imports, sorting tokens lexicographically by raw bytes instead.
- **Reason for Rejection:** Sorting by `derivation_index` (with deterministic display-order `(txid, vout)` tie-breaking) preserves wallet derivation order.

### Alternative 9: Automatic One-Time Token-Only Rescan via `PRAGMA user_version`

- **Pros:** Automatically backfills previously ignored generic Name-Tokens on pre-existing local `wallet.sqlite` files without resetting local state.
- **Cons:** Introduces schema-version migration paths and one-off rescan code for a pre-production (`0.0.0`) database with no production deployments.
- **Reason for Rejection:** Pre-release (`0.0.0`) local development databases can be wiped and recreated via `just containers-reset` or `wallet import` without carrying migration code.

---

## Additional Resources

- [`docs/domain.md`](../domain.md) — Canonical ubiquitous language and domain model.
- [`docs/designs/wallet_dns_publish_and_token_sync.md`](./wallet_dns_publish_and_token_sync.md) — Prior design establishing Token UTXO discovery, `TokenScriptLookahead`, `Spent` tracking, reorg reconciliation, and `wallet dns-publish`.
- [GitHub Issue #41](https://github.com/luigiminardim/dns-nostr-tokens/issues/41) — Feature request for listing owned tokens in `dns_nostr_wallet`.

## Future Improvements

- **Offline read-only inspection (`--offline`):** Because `DnsNostrWallet::active_tokens(&self)` is pure and decoupled from `SyncService`, a future read-only CLI flag can skip Bitcoin Core RPC sync without changing domain or presentation code.
- **Generic protocol section metadata:** Because `NameTokenOutput` persists the full raw `TxOut` script, future protocol-specific metadata (such as a `protocols` list) can be projected lazily without changing SQLite storage.
- **Token lifecycle mutations (Issues #38–#40):** Update, transfer, and revocation commands will remove the current read/write asymmetry where an inbound generic/name-only token blocks `wallet token-mint` and cannot yet be updated or revoked via CLI.

---

## Detailed Implementation Plan

### Summary of Affected Files

- **Create:**
  - `dns_nostr_wallet/src/domain/name_token_output.rs`
  - `dns_nostr_wallet/src/application/list_tokens_usecase.rs`
  - `end_to_end/src/dns_nostr_wallet_e2e/token_list_e2e/mod.rs`
  - `end_to_end/src/dns_nostr_wallet_e2e/token_list_e2e/lists_empty_pending_confirmed_and_imported_tokens.rs`
  - `end_to_end/src/dns_nostr_wallet_e2e/token_list_e2e/tracks_generic_name_only_tokens_and_rejects_mint_and_publish.rs`
  - `end_to_end/src/dns_nostr_wallet_e2e/token_list_e2e/rejects_uninitialized_wallet_and_unknown_flag.rs`
- **Delete (replaced by `name_token_output.rs`):**
  - `dns_nostr_wallet/src/domain/dns_nostr_token_output.rs`
- **Modify:**
  - `Cargo.lock`
  - `dns_nostr_wallet/Cargo.toml`
  - `dns_nostr_wallet/src/domain/mod.rs`
  - `dns_nostr_wallet/src/domain/dns_nostr_wallet.rs`
  - `dns_nostr_wallet/src/application/mod.rs`
  - `dns_nostr_wallet/src/application/publish_dns_usecase.rs`
  - `dns_nostr_wallet/src/application/mint_token_usecase.rs`
  - `dns_nostr_wallet/src/adapters/sqlite_name_token_wallet_repository.rs`
  - `dns_nostr_wallet/src/adapters/cli_controller.rs`
  - `dns_nostr_wallet/src/main.rs`
  - `end_to_end/Cargo.toml`
  - `end_to_end/src/dns_nostr_wallet_e2e/mod.rs`
  - `docs/domain.md`
  - `AGENTS.md`
  - `README.md`
  - `dns_nostr_wallet/README.md`
  - `dns_nostr_wallet/src/README.md`
  - `dns_nostr_wallet/src/domain/README.md`
  - `dns_nostr_wallet/src/application/README.md`
  - `dns_nostr_wallet/src/adapters/README.md`
  - `end_to_end/README.md`
  - `end_to_end/src/README.md`
  - `end_to_end/src/dns_nostr_wallet_e2e/README.md`
- **Unchanged (verified):**
  - `Cargo.toml` (already defines `serde` with `derive` and `serde_json` under `[workspace.dependencies]`).
  - `justfile` (`just wallet *args` already forwards `token-list` and all `DNS_NOSTR_*` environment variables).
  - `name_token/` and `dns_nostr_token/` (already expose `Inscription::from_txout`, `Inscription::from_txout_with_locking_script`, `name_token::Label`, and `DnsNostrToken::try_from_inscription`).
  - `dns_nostr_wallet/src/adapters/rpc_blockchain_adapter.rs`, `dns_nostr_wallet/src/adapters/nostr_sdk_relay_adapter.rs`, `dns_nostr_wallet/src/adapters/environment_config.rs`, and `dns_nostr_wallet/src/domain/sync_service.rs` (no direct dependency on `DnsNostrTokenOutput` or token listing).

---

### Phased Execution Plan

#### Phase 1: Domain & Persistence

**Checkpoint:** `just build && just test`

##### 1. `dns_nostr_wallet/Cargo.toml` & `Cargo.lock` (Modify)

- **Type / Scope:** Crate manifest & workspace lockfile.
- **Proposed Changes:**
  - Add `name_token = { path = "../name_token" }`, `serde.workspace = true`, and `serde_json.workspace = true` to `[dependencies]` in `dns_nostr_wallet/Cargo.toml` so the wallet domain/repository can parse generic `name_token::Inscription` values and `cli_controller.rs` can serialize compact JSON without introducing any new external crates to `Cargo.lock`.
  - Refresh `Cargo.lock` for the added workspace dependency edges.

##### 2. `dns_nostr_wallet/src/domain/dns_nostr_token_output.rs` (Delete) & `dns_nostr_wallet/src/domain/name_token_output.rs` (Create)

- **Type / Scope:** Domain value objects & unit tests.
- **Proposed Changes:**
  - Replace `dns_nostr_token_output.rs` with `name_token_output.rs` to align domain naming with generic Name-Token custody.
  - Retain `TokenOutputStatus` (`Pending`, `Confirmed { block_id, blockindex }`, `Spent { confirmed_block_id, confirmed_blockindex, spent_block_id }`, `Evicted { evicted_at }`).
  - Rename `DnsNostrTokenOutput` to `NameTokenOutput` with the same four public fields (`outpoint`, `txout`, `derivation_index`, `status`) and predicates (`is_unspent_active`, `is_confirmed_unspent`).
  - Add `NameTokenOutput::inscription(&self) -> Option<name_token::Inscription>` calling `name_token::Inscription::from_txout(&self.txout)`.
  - Update `NameTokenOutput::dns_nostr_token(&self) -> Option<DnsNostrToken>` to delegate to `self.inscription().and_then(|inscription| DnsNostrToken::try_from_inscription(&inscription).ok())`.
  - Update `StagedTokenChanges::upserted_outputs` and `stage_upsert` to use `NameTokenOutput`.
  - Define pure read-projection value types (deriving `Debug, Clone, PartialEq, Eq`, with zero `serde` derives):
    - `ActiveTokenStatus { Pending, Confirmed { block_height: u32, confirmations: u32 } }`
    - `OwnedNameToken { pub label: name_token::Label, pub outpoint: OutPoint, pub status: ActiveTokenStatus, pub nostr_pubkey: Option<nostr_sdk::PublicKey> }`
  - In `#[cfg(test)] mod test_name_token_output`, verify all four `TokenOutputStatus` predicates, `inscription()` vs `dns_nostr_token()` across DNS-Nostr, name-only, non-DNS-label-with-`dns-nostr`-section, and plain P2PKH scripts, and `StagedTokenChanges::stage_upsert` deduplication.

##### 3. `dns_nostr_wallet/src/domain/mod.rs` (Modify)

- **Type / Scope:** Domain module declarations.
- **Proposed Changes:**
  - Replace `pub mod dns_nostr_token_output;` with `pub mod name_token_output;`.

##### 4. `dns_nostr_wallet/src/domain/dns_nostr_wallet.rs` (Modify)

- **Type / Scope:** Domain aggregate root & unit tests.
- **Proposed Changes:**
  - Update all references from `DnsNostrTokenOutput` to `NameTokenOutput` (`PreparedMint::token_output`, `DnsNostrWallet::token_outputs`, `from_loaded`, `token_outputs(&self)`, `upsert_confirmed_token_output`, `mark_block_spent_token_outputs`, `build_and_sign_mint_transaction`).
  - Add `WalletError::TokenMissingDnsNostrSection(Label)` with `Display`: `"active token for label `{label}` does not contain a valid `dns-nostr` section"`.
  - Update `WalletError::LabelAlreadyMinted(label)` `Display` to `"wallet already holds an active token UTXO for label `{label}`"` so domain and use-case errors both reflect locally minted or externally received active tokens.
  - In `discover_block_token_outputs`: replace `DnsNostrToken::try_from_txout_with_locking_script(txout)` with `name_token::Inscription::from_txout_with_locking_script(txout)` while keeping the `script_bytes.len() > 25` check, O(1) `tail_25` `TokenScriptLookahead` lookup beforehand, and exact `locking_script.as_bytes() == tail_25` check afterward.
  - In `has_active_token_for_label(&self, label: &Label) -> bool`: check `output.is_unspent_active()` and `output.inscription().is_some_and(|inscription| inscription.label.as_bytes() == label.as_bytes())`.
  - In `sign_dns_zone_event(&self, label: &Label, zone_file: &ZoneFile)`: match stored outputs by raw `inscription.label.as_bytes() == label.as_bytes()` first, attempt `DnsNostrToken::try_from_inscription(&inscription)`, and enforce exact 7-tier precedence:
    1. `Confirmed` + valid `DnsNostrToken` + matching `expected_pubkey` -> sign and return `Ok(event)`
    2. `Confirmed` + valid `DnsNostrToken` + foreign `nostr_pubkey` -> `Err(WalletError::TokenPubkeyMismatch { label, expected })`
    3. `Confirmed | Pending` + missing/invalid `dns-nostr` section -> `Err(WalletError::TokenMissingDnsNostrSection(label))`
    4. `Pending` + valid `DnsNostrToken` -> `Err(WalletError::TokenPendingConfirmation(label))`
    5. `Spent` -> `Err(WalletError::TokenSpent(label))`
    6. `Evicted` -> `Err(WalletError::TokenEvicted(label))`
    7. None -> `Err(WalletError::TokenNotFound(label))`
  - Add `pub fn active_tokens(&self) -> Vec<OwnedNameToken>`:
    - Compute `tip_height = self.bdk_wallet.latest_checkpoint().height()`.
    - Filter `self.token_outputs` to `output.is_unspent_active()`.
    - Parse `output.inscription()` (skipping `None` defensively without panicking), derive `nostr_pubkey = DnsNostrToken::try_from_inscription(&inscription).ok().map(|t| t.nostr_pubkey)`, and compute `confirmations = tip_height.checked_sub(block_id.height).map_or(0, |delta| delta.saturating_add(1))` for `Confirmed` outputs.
    - Sort ascending by `(output.derivation_index, output.outpoint.txid.to_string(), output.outpoint.vout)` and return `Vec<OwnedNameToken>`.
  - Add unit tests in `mod test_dns_nostr_wallet` covering:
    - Discovery of name-only, non-DNS, non-UTF-8, empty-label (`b""`), and multi-section generic inscriptions on `0x6E616D65/*` (while still rejecting `<valid inscription> OP_RETURN <25-byte P2PKH>`).
    - `active_tokens()` returning `Pending` and `Confirmed` entries with exact `block_height`, `confirmations` (including `tip_height == block_height`, `tip_height > block_height`, and `tip_height < block_height` returning `0`), `nostr_pubkey` (`Some` only for valid `DnsNostrToken`, `None` for name-only and non-DNS label carrying a `b"dns-nostr"` section), omitting `Spent` and `Evicted`, and restoring a shallow-reorged token back into `active_tokens()`.
    - Deterministic sorting by `(derivation_index, txid_display_hex, vout)` including multiple outputs at the same `derivation_index`, numeric `vout` ordering (`2` before `10`), and display-order hex txid tie-breaking distinct from little-endian `OutPoint::cmp`.
    - `has_active_token_for_label` blocking `b"alice"` when owning an active name-only `b"alice"` while allowing `"alice"` when only owning `b"ALICE"`.
    - Full `sign_dns_zone_event` precedence matrix (confirmed matching overrides name-only; confirmed foreign overrides name-only; confirmed/pending name-only overrides pending valid DNS-Nostr, spent, evicted, and not-found).

##### 5. `dns_nostr_wallet/src/application/mint_token_usecase.rs` (Modify)

- **Type / Scope:** Application use case tests.
- **Proposed Changes:**
  - Update test import from `dns_nostr_token_output` to `name_token_output`.
  - Add unit test in `mod test_mint_token_usecase` confirming an active name-only token with raw bytes `b"alice"` rejects `execute("alice")` with `MintTokenUsecaseError::LabelAlreadyMinted`, while an active token with raw bytes `b"ALICE"` does not block `execute("alice")`.

##### 6. `dns_nostr_wallet/src/adapters/sqlite_name_token_wallet_repository.rs` (Modify)

- **Type / Scope:** SQLite repository adapter & unit tests.
- **Proposed Changes:**
  - Update imports and signatures from `DnsNostrTokenOutput` to `NameTokenOutput`.
  - Rename table `dns_nostr_token_outputs` to `name_token_outputs` across `init_tables_raw`, `upsert_token_output`, `select_token_outputs`, doc comments, and test SQL.
  - In `decode_token_output_row`: after decoding `txout`, validate `name_token::Inscription::from_txout(&txout).is_some()`; if `None`, return `Err(WalletRepositoryError::CorruptedState(format!("invalid token inscription script for token output `{txid}:{vout}`")))`.
  - Update existing tests for the `name_token_outputs` table name (supplying a valid inscription script blob in `rejects_corrupted_spent_height_below_creation_or_same_height_hash_mismatch` so spend-height validation is still directly tested) and add tests covering:
    - Round-trip persistence and reload of generic name-only and non-UTF-8 `NameTokenOutput` rows.
    - `CorruptedState` error on loading a row with valid coordinates/txid but an invalid non-inscription `script_pubkey` (e.g., plain P2PKH or `X'00'`).
    - `CorruptedState` error without mutating the file when loading a legacy database that only has `dns_nostr_token_outputs`.

#### Phase 2: Application & CLI Wiring

**Checkpoint:** `just build && just test && cargo clippy --workspace --all-targets`

##### 7. `dns_nostr_wallet/src/application/list_tokens_usecase.rs` (Create)

- **Type / Scope:** Application use case & unit tests.
- **Proposed Changes:**
  - Implement `ListTokensUsecase` holding `(network: Network, repository: Arc<dyn NameTokenWalletRepository>, blockchain: Arc<dyn BlockchainPort>, sync_service: Arc<SyncService>)`.
  - Implement `ListTokensUsecaseError { WalletNotFound, NetworkMismatch { configured: Network, stored: Network }, Sync(SyncServiceError), Wallet(String) }` with `From<WalletRepositoryError>` (`WalletRepositoryError::NotFound => Self::WalletNotFound`, and all other variants `=> Self::Wallet(err.to_string())`), `From<SyncServiceError>`, `Display`, and `std::error::Error`.
  - `execute(&self) -> Result<Vec<OwnedNameToken>, ListTokensUsecaseError>`: load wallet, check `wallet.network() == self.network` before any RPC, run `sync_service.sync(&mut wallet, &*self.blockchain)?`, call `repository.save(&mut wallet)?`, and return `Ok(wallet.active_tokens())`.
  - Add co-located `#[cfg(test)] mod test_list_tokens_usecase` testing: missing wallet (zero RPC calls), network mismatch (zero RPC calls), corrupted SQLite state (zero RPC calls), sync failure propagation, empty wallet returning empty `Vec`, syncing and persisting pending/confirmed/generic tokens while omitting spent/evicted outputs.

##### 8. `dns_nostr_wallet/src/application/publish_dns_usecase.rs` (Modify)

- **Type / Scope:** Application use case & unit tests.
- **Proposed Changes:**
  - Add `PublishDnsUsecaseError::TokenMissingDnsNostrSection(Label)`, map `WalletError::TokenMissingDnsNostrSection(label)` in `From<WalletError>`, and implement `Display` matching `WalletError`.
  - Add unit tests in `mod test_publish_dns_usecase` verifying confirmed and pending name-only tokens return `TokenMissingDnsNostrSection` without calling `NostrRelayPort`, while a coexisting confirmed matching DNS-Nostr token still publishes.

##### 9. `dns_nostr_wallet/src/application/mod.rs` (Modify)

- **Type / Scope:** Application module declarations.
- **Proposed Changes:**
  - Add `pub mod list_tokens_usecase;`.

##### 10. `dns_nostr_wallet/src/adapters/cli_controller.rs` (Modify)

- **Type / Scope:** CLI adapter, JSON presentation DTO & unit tests.
- **Proposed Changes:**
  - Add `WalletCommand::TokenList` (zero args/flags) with doc help clarifying that `wallet token-list` syncs against Bitcoin Core and prints active wallet-owned Name-Token UTXOs on the wallet's `0x6E616D65` chain as compact single-line JSON (no global First-is-Root uniqueness check, no guarantee that a foreign `nostr_pubkey` is publishable by this wallet).
  - Add `list_tokens: ListTokensUsecase` field to `CliController` and constructor parameter to `CliController::new(...)`.
  - Add `CliControllerError::ListTokens(ListTokensUsecaseError)` (`From` + `Display`) and `CliControllerError::Serialization(String)` (`Display`).
  - Wire `WalletCommand::TokenList => self.token_list()`.
  - Define private `#[derive(Serialize)] struct TokenListEntryDto` with no `skip_serializing_if` attributes and exact field types:
    - `label: Option<String>` — `std::str::from_utf8(bytes).ok().filter(|s| !s.chars().any(char::is_control)).map(str::to_owned)`
    - `label_hex: String` — `token.label.as_bytes().to_lower_hex_string()` (`bitcoin::hex::DisplayHex`)
    - `outpoint: String` — `token.outpoint.to_string()`
    - `status: &'static str`, `block_height: Option<u32>`, `confirmations: u32` — mapped from `ActiveTokenStatus`:
      - `ActiveTokenStatus::Pending => ("pending", None, 0)`
      - `ActiveTokenStatus::Confirmed { block_height, confirmations } => ("confirmed", Some(block_height), confirmations)`
    - `nostr_pubkey: Option<String>` — `token.nostr_pubkey.map(|pk| pk.to_hex())`
  - Serialize via `serde_json::to_string(&entries)` (compact single-line JSON; `[]` when empty).
  - Expand `mod test_cli_controller` with unit tests verifying:
    - Clap parsing accepts `wallet token-list` and rejects `wallet token list`, `wallet token-list --json`, `wallet token-list --all`, `wallet token-list --offline`, and extra positional arguments.
    - Empty wallet returns exact string `"[]"`.
    - Mixed tokens (pending DNS-Nostr, confirmed DNS-Nostr, name-only, non-DNS label with `dns-nostr` section, non-UTF-8 bytes, control characters `\n` / `\x1b` / `\u{0085}`, empty `b""`, UTF-8 `"0xdeadbeef"`) serialize to a single line with no embedded newline, exact 7 keys per object (including explicit `null` values), no `derivation_index` key, and exact expected field values.
    - Missing wallet and network mismatch propagate errors without panicking.

##### 11. `dns_nostr_wallet/src/main.rs` (Modify)

- **Type / Scope:** Binary composition root.
- **Proposed Changes:**
  - Import `ListTokensUsecase`, instantiate it with `(config.network, Arc::clone(&repository), Arc::clone(&blockchain), Arc::clone(&sync_service))`, and pass it to `CliController::new(...)`.

#### Phase 3: E2E & Documentation

**Checkpoint:** `just test-e2e`

##### 12. `end_to_end/Cargo.toml` & `end_to_end/src/dns_nostr_wallet_e2e/` (Create / Modify)

- **Type / Scope:** Black-box regtest E2E suite.
- **Proposed Changes:**
  - `end_to_end/Cargo.toml` (Modify): add `serde_json.workspace = true`.
  - `end_to_end/src/dns_nostr_wallet_e2e/mod.rs` (Modify): declare `mod token_list_e2e;` and run `token_list_e2e::run_all(&wallet_cli, bitcoin_client)?`.
  - `end_to_end/src/dns_nostr_wallet_e2e/token_list_e2e/mod.rs` (Create): invoke the three scenarios below via `report_step`.
  - `end_to_end/src/dns_nostr_wallet_e2e/token_list_e2e/lists_empty_pending_confirmed_and_imported_tokens.rs` (Create): verify empty `[]`, pending mints (`status: "pending"`, `block_height: null`, `confirmations: 0`), confirmed state (`block_height: H`, `confirmations: 1` then `2`), single-line JSON with exact 7 keys and matching `nostr_pubkey`, and identical recovery after `wallet import` into a fresh `TempWalletDir`.
  - `end_to_end/src/dns_nostr_wallet_e2e/token_list_e2e/tracks_generic_name_only_tokens_and_rejects_mint_and_publish.rs` (Create): mint one seed token to obtain the wallet's `0x6E616D65/0` 25-byte P2PKH locking script from the confirmed transaction, broadcast a regtest transaction locking both a name-only inscription (`b"nameonly"`) and a non-UTF-8 inscription (`[0xFF, 0xFE]`) to that same P2PKH script, mine 1 block, and verify: (a) `wallet token-list` discovers all active tokens with `"nostr_pubkey": null` for the generic tokens, `"label": null` + `"label_hex": "fffe"` for non-UTF-8, and deterministic `(txid, vout)` ordering across outputs sharing `derivation_index = 0`; (b) `wallet token-mint nameonly` fails as a duplicate active label; (c) `wallet dns-publish nameonly --zone-file ...` fails with the missing `dns-nostr` section error.
  - `end_to_end/src/dns_nostr_wallet_e2e/token_list_e2e/rejects_uninitialized_wallet_and_unknown_flag.rs` (Create): verify non-zero exit, empty stdout, and stderr error on missing wallet (without creating `wallet.sqlite`), unknown flag/argument (`--json`, positional arg), and `DNS_NOSTR_NETWORK` mismatch.

##### 13. Documentation & Directory Contracts (Modify)

- **Type / Scope:** Domain model, repository docs, and Engineering Governance Model (EGM) directory contracts.
- **Proposed Changes:**
  - `docs/domain.md`: replace `DnsNostrTokenOutput` with `NameTokenOutput`, document `OwnedNameToken` and `ActiveTokenStatus`, update `DnsNostrWallet` (generic `Inscription` discovery, `active_tokens`, raw-byte duplicate guard, `TokenMissingDnsNostrSection`), update `NameTokenWalletRepository` (`name_token_outputs` and load-time `Inscription::from_txout` validation), and add `ListTokensUsecase` under Wallet use cases.
  - `AGENTS.md`: update the opening status note (list `wallet token-list` as implemented, keep update/transfer/revoke as unbuilt), update the crate dependency diagram to include `dns_nostr_wallet ──▶ name_token`, and add `token-list` to the `just wallet` command list.
  - `README.md`: add `wallet token-list` to the DNS-Nostr Wallet features and CLI command list.
  - `dns_nostr_wallet/README.md`, `dns_nostr_wallet/src/README.md`, `dns_nostr_wallet/src/domain/README.md`, `dns_nostr_wallet/src/application/README.md`, `dns_nostr_wallet/src/adapters/README.md`: update `Interface`, `Invariants`, and `Side Effects` to reflect `name_token`/`serde`/`serde_json` dependencies, `name_token_output.rs`, `NameTokenOutput`, `OwnedNameToken`, `ActiveTokenStatus`, `active_tokens`, `TokenMissingDnsNostrSection`, `ListTokensUsecase`, `WalletCommand::TokenList`, `name_token_outputs`, and load-time inscription validation.
  - `end_to_end/README.md`, `end_to_end/src/README.md`, `end_to_end/src/dns_nostr_wallet_e2e/README.md`: register `token_list_e2e/` (`21` wallet scenarios across `8` feature folders) and the `serde_json` dependency.

---

### Verification Plan

- **Compilation / Build:** `just build` (compiles all five workspace crates with zero warnings).
- **Offline Unit Tests:** `just test` (`cargo test --workspace` — runs all unit tests across `name_token`, `dns_nostr_token`, `dns_nostr_server`, `dns_nostr_wallet`, and `end_to_end` with zero Docker/network dependencies).
- **Static Analysis & Linting:** `cargo clippy --workspace --all-targets`.
- **Full-Stack Regtest E2E:** `just test-e2e` (starts Docker `bitcoin-core` regtest + `nostr-rs-relay`, builds `dns_nostr_server` and `dns_nostr_wallet`, and executes all server, wallet—including all 3 new `token_list_e2e` scenarios—and wallet-server E2E suites).

---

*Drafted with EGM*
