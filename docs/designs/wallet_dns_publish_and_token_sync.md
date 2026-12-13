# Wallet: Publish DNS Records to Nostr & Token UTXO Chain Sync (Issue #37)

- **Author:** Luigi Minardi
- **Status:** Implemented
- **Date:** 2026-12-13

---

## Overview

In the **Name-Token** protocol (defined in [`docs/domain.md`](../domain.md)), a **DNS-Nostr Token** links a Bitcoin Token UTXO for a DNS `<label>` to a 32-byte Nostr public key. When a DNS client queries `<label>.nostr.dns.name.`, `dns_nostr_server` resolves the authoritative token from Bitcoin using **First-is-Root Uniqueness** (the earliest confirmed, non-revoked mint for `<label>` wins; later competing mints are ignored), fetches the latest Nostr kind 1 (`TextNote`) event published by that token's Nostr public key from its configured relay, parses the event body as an RFC 1035 primary zone file under `<label>.<DNS_NOSTR_ZONE_ORIGIN>`, and answers the DNS query.

Today, `dns_nostr_wallet` can create or import a BIP 39 seed, sync BIP 84 Standard UTXOs, check spendable balance, send Bitcoin, and mint a DNS-Nostr Token (`wallet token-mint <label>`). However, a wallet user cannot publish DNS records for a minted token without deriving keys externally and using separate Nostr tooling. In addition, `DnsNostrWallet` tracks only Token UTXOs broadcast from its own SQLite database: `apply_block_connected_to` skips block scanning whenever no locally recorded token is unconfirmed, never discovers historical Token UTXOs on `m/44'/coin'/0'/0x6E616D65/*` during `wallet import`, and never records on-chain spends or spend-block reorganizations.

This design closes both halves of the workflow:

1. **Complete Token UTXO chain synchronization in `DnsNostrWallet`:** Discover historical and newly confirmed `<inscription> <25-byte P2PKH>` Token UTXOs on `m/44'/coin'/0'/0x6E616D65/*` (including during `wallet import`), track `Spent` transitions without discarding creation confirmation coordinates, and reconcile confirmations and spends against `bdk_wallet.local_chain()` across chain reorganizations.
2. **Add `dns_nostr_wallet wallet dns-publish <label> --zone-file <path>` (`just wallet dns-publish <label> --zone-file <path>`):** Validate `<label>` and the zone file locally before any database or network I/O, sync and persist Bitcoin state, verify an unspent `Confirmed` wallet Token UTXO for `<label>` whose inscribed Nostr public key matches the wallet's derived `1237'` key, sign and publish a Nostr kind 1 (`TextNote`) event to `DNS_NOSTR_NOSTR_RELAY_URL`, and print the bare 64-character lowercase hex Nostr event ID to `stdout`.

## The Problem

1. **No wallet path from minted token to live DNS resolution:** `wallet token-mint <label>` commits `KeyDerivationPolicy::nostr_key(master_key, label)` (`m/44'/1237'/0'/0x6E616D65/hash31(label)`) on Bitcoin, but `dns_nostr_wallet` exposes no Nostr key-export, zone-validation, or event-publishing command.
2. **Imported wallets miss historical tokens, and synced wallets miss spends:**
   - `DnsNostrWallet::apply_block_connected_to` returns early when `self.token_outputs` contains no unconfirmed outputs and matches only `txid`s already recorded locally. Importing a seed (`wallet import`) recovers BIP 84 Bitcoin funds but leaves `token_outputs` empty, causing `wallet dns-publish` to fail for previously minted labels and `wallet token-mint` to reuse derivation index `0`.
   - When a Token UTXO is spent on-chain (for example, revoked or transferred by another tool or wallet instance), the wallet still treats it as active. Because `is_canonical()` checks `!matches!(status, Evicted { .. })`, adding `Spent` without explicit status predicates would treat `Spent` tokens as active and block re-minting in `wallet token-mint`.
3. **Naive block scanning and flat status storage break under adversarial scripts and reorgs:**
   - `Inscription::from_txout` stops reading at the first `OP_ENDIF` without checking trailing bytes. Matching `DnsNostrToken::try_from_txout` plus a trailing 25-byte `P2PKH` suffix would falsely accept forged unspendable scripts such as `<valid inscription> OP_RETURN <25-byte P2PKH>`.
   - Any third party can send dust to `<Inscription(label, attacker_nostr_pubkey)> <wallet_P2PKH>` once a wallet P2PKH address appears on-chain. Publishing without verifying that a confirmed output's inscribed `nostr_pubkey` matches the wallet's derived `1237'` key would publish under a key `dns_nostr_server` will not query; letting a foreign-pubkey output shadow an owned matching output would let an attacker block publishing for dust fees.
   - Overwriting creation confirmation coordinates `(block_id, blockindex)` with a spend block loses the creation anchor if a shallow chain reorganization disconnects only the spending block.
4. **Unchecked zone files publish unresolvable DNS state to Nostr:** `dns_nostr_server` parses raw Nostr event text with `hickory-proto` under `<label>.<DNS_NOSTR_ZONE_ORIGIN>` as an `IN`-class primary zone requiring an apex `SOA` record. Malformed syntax, `$INCLUDE` directives, non-`IN` classes, missing or non-apex `SOA` records, hardcoded `$ORIGIN` or out-of-zone FQDN owners, conflicting `CNAME` records, or oversized files exceeding relay frame caps would either fail at DNS query time (`NXDomain`) or fail after unnecessary Bitcoin sync and relay traffic.

## Goals

- Extend `DnsNostrWallet` (`apply_block_connected_to`) and `SqliteNameTokenWalletRepository` (`wallet.sqlite`) to:
  - Discover valid `<inscription> <25-byte P2PKH>` Token UTXOs on `m/44'/coin'/0'/0x6E616D65/*` across historical and incremental blocks using gap-limit lookahead, exact `OP_ENDIF`-to-25-byte-`P2PKH` boundary verification, and monotonic `next_token_derivation_index` updates (without filtering on `nostr_pubkey` during sync).
  - Track `Spent` Token UTXOs non-destructively while retaining creation confirmation coordinates `(confirmed_block_id, confirmed_blockindex)` alongside `spent_block_id`.
  - Reconcile `Confirmed` and `Spent` outputs directly against `bdk_wallet.local_chain()` membership so shallow spend-block disconnects restore `Confirmed` and creation-block disconnects revert to `Pending` (where existing mempool eviction checks transition dropped or double-spent transactions to `Evicted` in the same sync).
- Allow `MintTokenUsecase` to re-mint labels whose prior tracked outputs are `Spent` or `Evicted`, while still blocking duplicate mints when any unspent `Pending | Confirmed` output exists for `<label>`.
- Add `dns_nostr_wallet wallet dns-publish <label> --zone-file <path>` (`just wallet dns-publish <label> --zone-file <path>`):
  - Read `DNS_NOSTR_NOSTR_RELAY_URL` (default `ws://localhost:8080`, validating `ws://` / `wss://` matching `dns_nostr_server`).
  - Validate `<label>` and `--zone-file <path>` in memory before any SQLite, Bitcoin RPC, or Nostr I/O.
  - Sync Bitcoin state via `SyncService::sync`, persist once via `repository.save`, require a `Confirmed` unspent Token UTXO for `<label>` whose inscribed `nostr_pubkey` matches the wallet's derived `1237'` key, sign a Nostr kind 1 (`TextNote`) event inside `DnsNostrWallet`, publish it synchronously to the configured relay with bounded timeouts and NIP-20 acceptance verification, and print only the 64-character lowercase hex event ID to `stdout`.
- Verify all unit tests via `just test` and full-stack wallet-to-server DNS resolution and `wallet import` token recovery via `just test-e2e`.
- Synchronize `docs/domain.md`, `AGENTS.md`, root `README.md`, and affected per-directory contract `README.md` files.

## Non-Goals

- Publishing to multiple Nostr relays simultaneously, configuration files, CLI `--relay` flags, or SQLite-stored relay settings.
- CLI commands for token update (Issue #38), transfer (Issue #39), revocation (Issue #40), or owned-token listing (Issue #41).
- Global on-chain First-is-Root Uniqueness conflict indexing across third-party wallets inside `dns_nostr_wallet`.
- Migrating from Nostr kind 1 (`TextNote`) to NIP-01 replaceable events or guaranteeing deterministic ordering when multiple publishes occur within the same Unix second.
- Expanding `$INCLUDE` directives from local disk inside zone files.
- Automatic in-place SQLite migration of legacy pre-release `0.0.0` `wallet.sqlite` files (existing `0.0.0` clean-break policy via `just containers-reset` or re-importing from seed applies).

## Open Questions

None.

## Critical User Journeys (CUJs)

### CUJ 1: Mint, Confirm, Publish a Zone File, and Resolve DNS Through `dns_nostr_server`

- **Given:** Running regtest `bitcoind` (`-acceptnonstdtxn=1`), `nostr-rs-relay` (`ws://localhost:8080`), `dns_nostr_server` serving `nostr.dns.name.`, a newly created and funded `dns_nostr_wallet`, and a valid RFC 1035 zone file such as [`data/zone-files/example.zone`](../../data/zone-files/example.zone) (defining `text IN TXT "bitcoin is the future"`).
- **When:** The user runs `wallet token-mint <label>`, mines 1 block, runs `wallet dns-publish <label> --zone-file data/zone-files/example.zone`, and queries `text.<label>.nostr.dns.name. TXT` against `dns_nostr_server`.
- **Then:**
  - `wallet dns-publish` validates `<label>` and the zone file locally, syncs the wallet, marks the token output `Confirmed`, persists wallet state, verifies the token's inscribed `nostr_pubkey` matches the wallet's derived `1237'` key, signs and publishes a kind 1 (`TextNote`) event containing the zone file text to `ws://localhost:8080`, and prints only the 64-character lowercase hex Nostr event ID to `stdout`.
  - `dns_nostr_server` resolves `text.<label>.nostr.dns.name. TXT` and returns `"bitcoin is the future"`.

### CUJ 2: Recover Historical Tokens via `wallet import` and Publish Updated DNS Records

- **Given:** A BIP 39 seed phrase that previously minted and confirmed a DNS-Nostr Token for `<label>` on-chain, and a fresh empty `DNS_NOSTR_WALLET_DIR`.
- **When:** The user runs `wallet import <words...>`, runs `wallet dns-publish <label> --zone-file <zone_v1>`, waits across a 1-second Unix timestamp boundary, runs `wallet dns-publish <label> --zone-file <zone_v2>`, and queries `dns_nostr_server`.
- **Then:**
  - During `wallet import <words...>`, `SyncService::sync` scans from height `0` to the chain tip, discovers the historical `<inscription> <25-byte P2PKH>` Token UTXO on `m/44'/coin'/0'/0x6E616D65/*` via gap-limit lookahead, persists it as `Confirmed`, and advances `next_token_derivation_index` past its derivation index.
  - Each `wallet dns-publish` loads the recovered state, performs incremental sync, signs and publishes its zone file, and prints a distinct 64-character hex event ID to `stdout`; `dns_nostr_server` serves the records from `<zone_v2>`.

### CUJ 3: Fail Fast on Invalid Inputs and Enforce `Confirmed` Matching-Pubkey Ownership

- **Given:** An initialized `dns_nostr_wallet` (or uninitialized directory for pre-I/O checks), Bitcoin Core regtest, and a Nostr relay.
- **When:** The user invokes `wallet dns-publish` with:
  1. An invalid DNS `<label>`, a missing/unreadable/oversized/non-UTF-8 `--zone-file`, or a zone file with bad syntax, `$INCLUDE` (relative or absolute), non-`IN` DNS class, missing/duplicate/non-apex `SOA`, hardcoded `$ORIGIN` or out-of-zone FQDN owner, or conflicting `CNAME` records; or
  2. A valid `<label>` and zone file when `<label>` is unowned, only `Pending` (0 confirmations), `Spent`, `Evicted`, or `Confirmed` only with a foreign `nostr_pubkey` (spoofed dust or inbound transfer); or
  3. An unreachable or rejecting Nostr relay (`DNS_NOSTR_NOSTR_RELAY_URL`).
- **Then:**
  - Case 1 exits non-zero with a clear `stderr` error before touching `wallet.sqlite`, Bitcoin Core RPC, or Nostr.
  - Case 2 syncs and persists updated Bitcoin state, then exits non-zero with a distinct `stderr` error matching the token's status (prompting to wait for 1 confirmation when `Pending`, or explaining the pubkey mismatch when only foreign-pubkey outputs exist) without publishing any Nostr event. If a label's prior token is `Spent` or `Evicted`, `wallet token-mint <label>` permits minting it again.
  - Case 3 persists post-sync wallet state, shuts down the Nostr client within bounded timeouts, and exits non-zero with the connection, timeout, or NIP-20 rejection message on `stderr`.

### CUJ 4: Preserve Token State Accuracy Across Spends and Chain Reorganizations

- **Given:** A synced `dns_nostr_wallet` tracking wallet-owned Token UTXOs.
- **When:**
  1. A confirmed Token UTXO is spent in block `H+1` (or created and spent within the same block), then synced; or
  2. A shallow chain reorganization disconnects block `H+1` (the spending block) while keeping creation block `H`; or
  3. A deep chain reorganization disconnects creation block `H`.
- **Then:**
  - In case 1, the wallet marks the output `Spent` with `spent_block_id` while preserving its creation confirmation coordinates `(confirmed_block_id, confirmed_blockindex)`; `wallet dns-publish` rejects the spent label while `wallet token-mint` allows re-minting it.
  - In case 2, reconciliation detects via `bdk_wallet.local_chain()` that `spent_block_id` is no longer in the active chain while `confirmed_block_id` remains anchored, clears the spend anchor, and restores the output to `Confirmed` with its original `(block_id, blockindex)`.
  - In case 3, reconciliation detects that `confirmed_block_id` is no longer in `local_chain`, reverts the output to `Pending` (where `RpcBlockchainAdapter::sync` probes `get_mempool_entry` in the same sync pass, keeping live mempool mints `Pending` and marking dropped or double-spent transactions `Evicted`), and keeps `next_token_derivation_index` monotonic so previously exposed keys are never reused.

---

## Technical Plan (Architecture)

### 1. Architectural Overview & Crate Dependency Direction

Source-code dependencies point strictly inward across crates and within `dns_nostr_wallet`:

- `name_token` and `dns_nostr_token` each add one locking-script extraction method (`from_txout_with_locking_script` / `try_from_txout_with_locking_script`) and remain free of `hickory-proto` and `tokio`.
- Workspace `Cargo.toml` pins `hickory-proto = "0.24.2"` under `[workspace.dependencies]` (shared by `dns_nostr_wallet` and `end_to_end`, matching `hickory-server = "0.24.2"` in `dns_nostr_server`).
- `dns_nostr_wallet/Cargo.toml` adds `hickory-proto.workspace = true` (confined to `domain/zone_file.rs`) and `tokio.workspace = true` (confined strictly to `adapters/nostr_sdk_relay_adapter.rs`). The domain, application, controller, and `main.rs` layers remain synchronous.

```text
┌──────────────────────────────────────────────────────────────────────────────────────────┐
│ dns_nostr_wallet (Binary Crate — Synchronous Core, Clean Architecture)                   │
│                                                                                          │
│  Composition Root: main.rs (wires EnvironmentConfig, SQLite, RPC, NostrSdkRelayAdapter)  │
│                                                                                          │
│  Adapters:   CliController (dns_nostr_wallet wallet dns-publish <label> --zone-file ...) │
│              EnvironmentConfig (DNS_NOSTR_NOSTR_RELAY_URL, default ws://localhost:8080)  │
│              SqliteNameTokenWalletRepository (adds spent_block_height, spent_block_hash) │
│              RpcBlockchainAdapter (unchanged RPC emitter & mempool eviction checks)      │
│              NostrSdkRelayAdapter (local current_thread tokio runtime, keyless Client)   │
│                 │                                                                        │
│                 ▼                                                                        │
│  Application: PublishDnsUsecase (validate -> load -> sync -> save -> sign -> publish)    │
│               MintTokenUsecase (active-label gate: Pending | Confirmed only)             │
│                 │                                                                        │
│                 ▼                                                                        │
│  Domain:      DnsNostrWallet (aggregate root, block discovery/spend/reorg, signing)      │
│               DnsNostrTokenOutput, TokenOutputStatus (+ Spent), StagedTokenChanges       │
│               ZoneFile (hickory-proto single .invalid. parse, <= 32 KiB, IN, SOA, CNAME) │
│               KeyDerivationPolicy (adds m/44'/coin'/0'/0x6E616D65 chain key & P2PKH)     │
│               TokenScriptLookahead (lazy O(1) 25-byte P2PKH gap-limit index)             │
│               NostrRelayPort (+ #[cfg(test)] FakeNostrRelay), SyncService                │
└───────────────────────────────────────┬──────────────────────────────────────────────────┘
                                        │ uses DnsNostrToken, Label, try_from_txout_with_locking_script
                                        ▼
┌──────────────────────────────────────────────────────────────────────────────────────────┐
│ dns_nostr_token (DNS-Nostr Domain Library — no hickory-proto, no tokio)                  │
│  DnsNostrToken::try_from_txout_with_locking_script(&TxOut) -> Option<(Self, &Script)>    │
└───────────────────────────────────────┬──────────────────────────────────────────────────┘
                                        │ delegates to Inscription
                                        ▼
┌──────────────────────────────────────────────────────────────────────────────────────────┐
│ name_token (Core Name-Token Domain Library — no hickory-proto, no tokio)                 │
│  Inscription::from_txout_with_locking_script(&TxOut) -> Option<(Self, &Script)>          │
└──────────────────────────────────────────────────────────────────────────────────────────┘
```

---

### 2. Exact `OP_ENDIF`-to-Locking-Script Extraction (`name_token` & `dns_nostr_token`)

`Inscription::from_txout` currently consumes instructions up to `OP_ENDIF` and discards the remainder of `script_pubkey`.

- **`name_token/src/inscription.rs`:** Add `pub fn from_txout_with_locking_script(txout: &TxOut) -> Option<(Inscription, &Script)>`. Because `parse_section` stops immediately after consuming `OP_ENDIF`, `bitcoin::script::Instructions::as_script(&self) -> &Script` returns the exact trailing slice beginning at the byte immediately following `OP_ENDIF`. Delegate `Inscription::from_txout` to `from_txout_with_locking_script` so parsing stays single-sourced.
- **`dns_nostr_token/src/dns_nostr_token.rs`:** Add `pub fn try_from_txout_with_locking_script(txout: &TxOut) -> Option<(Self, &Script)>` delegating to `Inscription::from_txout_with_locking_script` and `Self::try_from_inscription`. Delegate `DnsNostrToken::try_from_txout` to `try_from_txout_with_locking_script`.

This ensures forged scripts such as `<valid inscription> OP_RETURN <25-byte P2PKH>` yield a locking script starting with `OP_RETURN` (26+ bytes) rather than the exact 25-byte `P2PKH` script, while valid multi-section inscriptions and non-minimal push encodings match `dns_nostr_server`.

---

### 3. Token UTXO Lifecycle, Gap-Limit Discovery & Reorg Reconciliation (`dns_nostr_wallet`)

#### 3.1 Domain Data Model (`domain/dns_nostr_token_output.rs`)

Extend `TokenOutputStatus` with `Spent`, preserving creation confirmation coordinates for shallow spend-block rollbacks:

```rust
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenOutputStatus {
    Pending,
    Confirmed {
        block_id: BlockId,
        blockindex: usize,
    },
    Spent {
        confirmed_block_id: BlockId,
        confirmed_blockindex: usize,
        spent_block_id: BlockId,
    },
    Evicted {
        evicted_at: u64,
    },
}
```

`DnsNostrTokenOutput` retains its existing four fields (`outpoint`, `txout`, `derivation_index`, `status`) and `StagedTokenChanges` retains `next_derivation_index` and `upserted_outputs` (all state transitions remain non-destructive). Replace `is_canonical(&self)` with two predicates:

- `pub fn is_unspent_active(&self) -> bool`: returns `matches!(self.status, TokenOutputStatus::Pending | TokenOutputStatus::Confirmed { .. })`. Used by `DnsNostrWallet::has_active_token_for_label` (and therefore `MintTokenUsecase`) so `Spent` and `Evicted` labels can be re-minted while `Pending` and `Confirmed` outputs block duplicate mints.
- `pub fn is_confirmed_unspent(&self) -> bool`: returns `matches!(self.status, TokenOutputStatus::Confirmed { .. })`.

#### 3.2 Lazy Gap-Limit Lookahead Index (`domain/key_derivation_policy.rs` & `DnsNostrWallet`)

- **`KeyDerivationPolicy`:** Add:
  - `pub fn name_token_utxo_chain_key(master_key: &Xpriv) -> Result<Xpriv, KeyDerivationError>` deriving the 4-level parent `m/44'/coin'/0'/0x6E616D65`.
  - `pub fn name_token_utxo_p2pkh_bytes(chain_key: &Xpriv, secp: &Secp256k1<All>, index: u32) -> Result<[u8; 25], KeyDerivationError>` deriving child `index` (`< 0x8000_0000`) and returning its exact 25-byte `P2PKH` `scriptPubKey`.
  - Refactor `name_token_utxo_key` to derive through `name_token_utxo_chain_key` + single child derivation.
- **Lazy in-memory lookahead on `DnsNostrWallet`:**
  - `DnsNostrWallet` holds `token_script_lookahead: Option<TokenScriptLookahead>`, initialized to `None` in both `new()` and `from_loaded()`. This keeps `DnsNostrWallet::from_loaded(...) -> Self` infallible and avoids `Secp256k1` and BIP 32 setup when zero new blocks are synced.
  - On the first call to `apply_block_connected_to`, `DnsNostrWallet` initializes `TokenScriptLookahead` (`chain_key: Xpriv`, `secp: Secp256k1<All>`, `derived_up_to: u32`, `p2pkh_to_index: HashMap<[u8; 25], u32>`), propagating any `KeyDerivationError` through `apply_block_connected_to`'s existing `Result<(), WalletError>`.
  - `ensure_window(&mut self, next_index: u32) -> Result<(), WalletError>` uses a locally scoped gap limit (`const TOKEN_DISCOVERY_GAP_LIMIT: u32 = 20;`) and derives only `derived_up_to .. next_index.saturating_add(TOKEN_DISCOVERY_GAP_LIMIT).min(0x8000_0000)` without mutating `next_token_derivation_index`.
  - `TokenScriptLookahead` implements redacted `Debug` printing only `derived_up_to` and `entries_len`.

#### 3.3 Block Application, Discovery, Spend Tracking & Reorg Rollback (`DnsNostrWallet::apply_block_connected_to`)

Remove the early return on `!has_unconfirmed_tokens` and remove the legacy `Confirmed -> Pending` height-only loop. After `self.bdk_wallet.apply_block_connected_to(block, height, connected_to)?` succeeds (leaving `token_outputs` and `staged_token_changes` untouched if BDK returns `Err`), define `let block_id = BlockId { height, hash: block.block_hash() };` and execute three ordered phases:

1. **Phase 1 — Reorg Reconciliation via `bdk_wallet.local_chain()`:**
   Define `in_chain(id: BlockId) -> bool` as `self.bdk_wallet.local_chain().get(id.height).is_some_and(|cp| cp.hash() == id.hash)`. Inspect every entry in `self.token_outputs`:

   | Current Status | `in_chain(confirmed_block_id)` | `in_chain(spent_block_id)` | Transition |
   | --- | --- | --- | --- |
   | `Pending` / `Evicted` | n/a | n/a | No-op |
   | `Confirmed { block_id, .. }` | `true` | n/a | No-op |
   | `Confirmed { block_id, .. }` | `false` | n/a | Demote to `Pending`; `stage_upsert` |
   | `Spent { confirmed_block_id, .., spent_block_id }` | `true` | `true` | No-op |
   | `Spent { confirmed_block_id, confirmed_blockindex, spent_block_id }` | `true` | `false` | Restore `Confirmed { block_id: confirmed_block_id, blockindex: confirmed_blockindex }`; `stage_upsert` |
   | `Spent { confirmed_block_id, .., spent_block_id }` | `false` | `true` or `false` | Demote to `Pending` (rolls back both creation and spend, including same-block create+spend); `stage_upsert` |

   `next_token_derivation_index` remains strictly monotonic and is never decremented. Checking `local_chain()` directly guarantees correctness on both idempotent historical block re-applications and sparse tip-anchor checkpoint replacements (`apply_tip_anchor`).

2. **Phase 2 — Token Output Discovery (all `block.txdata` outputs):**
   Initialize `token_script_lookahead` lazily if `None`, track matched `(blockindex, vout)` positions in `seen_in_block: HashSet<(usize, usize)>`, and repeat discovery until no output expands `next_token_derivation_index`:
   - Call `lookahead.ensure_window(self.next_token_derivation_index)?`.
   - For each `(blockindex, tx)` and `(vout, txout)`:
     - Skip if `seen_in_block.contains(&(blockindex, vout))`.
     - Let `script_bytes = txout.script_pubkey.as_bytes()`; skip if `script_bytes.len() <= 25`.
     - Extract `tail_25: &[u8; 25]` from `&script_bytes[script_bytes.len() - 25..]` and check `lookahead.lookup_p2pkh(tail_25)`. Skip immediately on miss (**before** calling `tx.compute_txid()`).
     - Call `DnsNostrToken::try_from_txout_with_locking_script(txout)` and verify `locking_script.as_bytes() == tail_25` (rejects intervening opcodes such as `OP_RETURN`).
     - Compute `outpoint = OutPoint { txid: tx.compute_txid(), vout: vout as u32 }` and insert `(blockindex, vout)` into `seen_in_block`.
     - Update or insert in `self.token_outputs`:
       - Existing `Confirmed { block_id: existing_id, blockindex: existing_idx }` with `existing_id == block_id && existing_idx == blockindex`: no-op (avoids redundant staging on idempotent re-application).
       - Existing `Spent { confirmed_block_id, .. }` with `confirmed_block_id == block_id`: no-op (preserves spend state on idempotent re-application).
       - Existing `Pending`, `Evicted`, or stale `Confirmed`/`Spent`: update status to `Confirmed { block_id, blockindex }` and call `staged_token_changes.stage_upsert(output)`.
       - Absent from `self.token_outputs`: insert `DnsNostrTokenOutput { outpoint, txout: txout.clone(), derivation_index, status: Confirmed { block_id, blockindex } }` and call `staged_token_changes.stage_upsert(output)`.
     - If `derivation_index.saturating_add(1) > self.next_token_derivation_index`: advance `self.next_token_derivation_index = derivation_index.saturating_add(1).min(0x8000_0000)`, set `self.staged_token_changes.next_derivation_index = Some(self.next_token_derivation_index)`, and mark `window_expanded = true`.

3. **Phase 3 — Spend Scanning (all `block.txdata` inputs):**
   - Short-circuit immediately if `!self.token_outputs.iter().any(DnsNostrTokenOutput::is_confirmed_unspent)` (zero allocation during historical blocks with no owned tokens).
   - Collect the wallet's `Confirmed` token outpoints into a small `HashSet<OutPoint>` (typically 1–10 entries), scan `tx.input` across `block.txdata` for any `txin.previous_output` present in that set, and transition each matching `Confirmed { block_id: confirmed_block_id, blockindex: confirmed_blockindex }` output to `Spent { confirmed_block_id, confirmed_blockindex, spent_block_id: block_id }` via `stage_upsert`.

Key invariants of this 3-phase flow:

- **No `nostr_pubkey` filtering during sync:** Every valid `<DnsNostrToken inscription> <25-byte wallet P2PKH>` output is tracked so inbound transfers, `next_token_derivation_index`, and spend tracking remain accurate.
- **Intra-block ordering & same-block create+spend:** Repeating Phase 2 when `window_expanded` catches out-of-order derivation indices within one block, and running Phase 2 before Phase 3 transitions same-block create-then-spend outputs through `Confirmed` -> `Spent`.
- **Reorg + mempool reconciliation:** When a creation block is disconnected and not re-mined in the replacement block, Phase 1 demotes the output to `Pending`; in the same `SyncService::sync` call, `RpcBlockchainAdapter::sync` probes `get_mempool_entry` on every `Pending` token txid, keeping live mempool mints `Pending` and marking dropped or double-spent transactions `Evicted`. If the creation transaction is re-mined in the replacement block, Phase 2 promotes it to `Confirmed` at the new `(block_id, blockindex)`.
- **Re-confirming an `Evicted` mint:** If a previously `Evicted` output is re-broadcast and mined, Phase 2 promotes it to `Confirmed`.

#### 3.4 SQLite Schema & Persistence (`adapters/sqlite_name_token_wallet_repository.rs`)

Update `dns_nostr_token_outputs` DDL (`load()` remains strictly read-only; missing columns on legacy `0.0.0` DBs map to `WalletRepositoryError::CorruptedState` via `map_read_error`):

```sql
CREATE TABLE IF NOT EXISTS dns_nostr_token_outputs (
    txid CHAR(64) NOT NULL,
    vout INTEGER NOT NULL CHECK (vout >= 0),
    value_sat INTEGER NOT NULL CHECK (value_sat >= 0),
    script_pubkey BLOB NOT NULL,
    derivation_index INTEGER NOT NULL
        CHECK (derivation_index >= 0 AND derivation_index < 2147483648),
    block_height INTEGER NULL CHECK (block_height IS NULL OR block_height >= 0),
    block_hash CHAR(64) NULL,
    blockindex INTEGER NULL CHECK (blockindex IS NULL OR blockindex >= 0),
    spent_block_height INTEGER NULL CHECK (spent_block_height IS NULL OR spent_block_height >= 0),
    spent_block_hash CHAR(64) NULL,
    evicted_at INTEGER NULL CHECK (evicted_at IS NULL OR evicted_at >= 0),
    PRIMARY KEY (txid, vout),
    CHECK ((block_height IS NULL) = (block_hash IS NULL)
       AND (block_height IS NULL) = (blockindex IS NULL)),
    CHECK ((spent_block_height IS NULL) = (spent_block_hash IS NULL)),
    CHECK (spent_block_height IS NULL
       OR (block_height IS NOT NULL
           AND (spent_block_height > block_height
                OR (spent_block_height = block_height
                    AND spent_block_hash = block_hash)))),
    CHECK (block_height IS NULL OR evicted_at IS NULL)
)
```

Persistence and row-decoding rules (executed inside the single SQLite transaction of `create_in_conn` and `save_in_conn`, clearing staged changes only after `tx.commit()` succeeds):

- `upsert_token_output` inserts all 11 columns (`txid`, `vout`, `value_sat`, `script_pubkey`, `derivation_index`, `block_height`, `block_hash`, `blockindex`, `spent_block_height`, `spent_block_hash`, `evicted_at`) with `ON CONFLICT(txid, vout) DO UPDATE SET block_height = excluded.block_height, block_hash = excluded.block_hash, blockindex = excluded.blockindex, spent_block_height = excluded.spent_block_height, spent_block_hash = excluded.spent_block_hash, evicted_at = excluded.evicted_at` (`value_sat`, `script_pubkey`, and `derivation_index` are immutable per outpoint).
- `decode_token_output_row` accepts only four column tuples and rejects any other combination, `spent_block_height < block_height`, or same-height hash mismatch as `WalletRepositoryError::CorruptedState`:

| Status | `block_height` / `block_hash` / `blockindex` | `spent_block_height` / `spent_block_hash` | `evicted_at` |
| --- | --- | --- | --- |
| `Pending` | `NULL` / `NULL` / `NULL` | `NULL` / `NULL` | `NULL` |
| `Confirmed` | `Some` / `Some` / `Some` | `NULL` / `NULL` | `NULL` |
| `Spent` | `Some` / `Some` / `Some` | `Some` / `Some` (`>=` creation) | `NULL` |
| `Evicted` | `NULL` / `NULL` / `NULL` | `NULL` / `NULL` | `Some` |

---

### 4. Origin-Agnostic Zone File Validation (`domain/zone_file.rs`)

`ZoneFile` is an immutable domain value object (`#[derive(Debug, Clone, PartialEq, Eq)] pub struct ZoneFile(String);`) wrapping validated raw zone text verbatim (preserving CRLF and trailing whitespace; `as_str(&self) -> &str` returns the exact input string) with `pub const MAX_ZONE_FILE_BYTES: usize = 32_768;` (`32 KiB`).

```rust
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ZoneFileError {
    UnexpectedBom,
    TooLarge { len: usize, max: usize },
    Empty,
    IncludeDirectiveNotAllowed,
    Parse(String),
    UnsupportedDnsClass { owner: String, dns_class: String },
    OutOfZoneRecord { owner: String },
    MissingApexSoa,
    NonApexSoa { owner: String },
    CnameConflict { owner: String },
}
```

`ZoneFile::parse(label: &Label, raw: &str) -> Result<ZoneFile, ZoneFileError>` enforces checks in strict deterministic order:

1. **BOM, size, non-empty, and `$INCLUDE` guards (before invoking Hickory):**
   - `raw.starts_with('\u{FEFF}')` -> `ZoneFileError::UnexpectedBom`.
   - `raw.len() > MAX_ZONE_FILE_BYTES` -> `ZoneFileError::TooLarge { len: raw.len(), max: MAX_ZONE_FILE_BYTES }`.
   - `raw.trim().is_empty()` -> `ZoneFileError::Empty`.
   - Reject any line whose leading non-whitespace token (ignoring `;` comments) matches `$INCLUDE` case-insensitively -> `ZoneFileError::IncludeDirectiveNotAllowed`. This guard is mandatory because `hickory-proto 0.24.2` (`zone.rs:230-244`) unconditionally calls `fs::read_to_string` on absolute `$INCLUDE` paths (e.g., `$INCLUDE /etc/passwd`) even when `path = None`.
2. **Single RFC 6761 synthetic-origin parse (`hickory_proto::serialize::txt::Parser::new(raw, None, Some(origin)).parse()`):**
   - Construct `origin = Name::from_ascii(format!("{label}.nostr.dns.invalid."))` (19 wire octets for `.nostr.dns.invalid.`, strictly `>=` `dns_nostr_server`'s default 16-wire-octet `.nostr.dns.name.`).
   - Because Hickory appends `origin` to both relative record owners and relative RDATA targets (`internal IN CNAME aname`, `MX`, `NS`, `SOA`, `SRV`, `PTR`, `DNAME`) and enforces the 255-octet DNS wire limit across all of them, any zone file accepted here will not fail `Parser::parse()` (`DomainNameTooLong`) under default `nostr.dns.name.`.
   - Hickory's `Parser` also rejects syntax errors and duplicate `SOA` records at the same owner (`"SOA is already specified"`), mapped to `ZoneFileError::Parse(error.to_string())`.
3. **Deterministic `BTreeMap` record-set checks (iterating `(rr_key, record_set)` in `BTreeMap` key order):**
   - **In-zone owner:** Require `origin_lower.zone_of(&rr_key.name)`. Violations (including hardcoded `$ORIGIN` or FQDN owners such as `<label>.nostr.dns.name.` or `example.com.`) return `ZoneFileError::OutOfZoneRecord { owner: rr_key.name.to_string() }`.
   - **DNS class parity:** Require `record_set.dns_class() == DNSClass::IN`. Violations return `ZoneFileError::UnsupportedDnsClass { owner: relative_owner, dns_class: record_set.dns_class().to_string() }`.
   - **Apex SOA placement:** Any `RecordType::SOA` at `rr_key.name != origin_lower` returns `ZoneFileError::NonApexSoa { owner: relative_owner }`. After scanning all record sets, if no `RecordType::SOA` exists at `origin_lower`, return `ZoneFileError::MissingApexSoa`.
   - **CNAME exclusivity (RFC 1034 / RFC 2181):** Track record types per owner `LowerName` in a `BTreeMap<LowerName, BTreeSet<RecordType>>`. For any owner carrying `RecordType::CNAME` alongside any other `RecordType` (including `SOA` at `@`), return `ZoneFileError::CnameConflict { owner: relative_owner }`. (Note: `hickory-proto 0.24.2`'s `RecordSet::insert` overwrites duplicate `CNAME` records at the same owner last-write-wins, matching `dns_nostr_server`; see `## Risks & Limits`.)
4. **Relative owner error formatting:** Format `owner == origin_lower` as `"@"`, strip the synthetic `.nostr.dns.invalid.` origin suffix for in-zone owners (e.g., `"text"`, `"a.b"`), and print out-of-zone owners verbatim so the synthetic suffix never appears in user-facing error messages.

---

### 5. Signing Inside `DnsNostrWallet` & Synchronous Nostr Relay Publishing

#### 5.1 Publish Authorization & Event Signing (`DnsNostrWallet::sign_dns_zone_event`)

`master_key` remains private inside `DnsNostrWallet`. Add:

```rust
pub fn sign_dns_zone_event(
    &self,
    label: &Label,
    zone_file: &ZoneFile,
) -> Result<nostr_sdk::Event, WalletError>
```

Selection and deterministic error precedence:

1. Derive `nostr_keys = KeyDerivationPolicy::nostr_key(&self.master_key, label)?` and `expected_pubkey = nostr_keys.public_key()`.
2. Scan entries `(output, token)` in `self.token_outputs` where `output.dns_nostr_token()` parses to `token` with `token.label == *label`.
3. Evaluate statuses in strict precedence order (no sorting needed because `nostr_keys` depends only on `(&self.master_key, label)`):
   - Any `Confirmed { .. }` entry with `token.nostr_pubkey == expected_pubkey` -> build and sign `EventBuilder::text_note(zone_file.as_str()).sign_with_keys(&nostr_keys).map_err(|error| WalletError::EventSigning(error.to_string()))` and return `Ok(event)`.
   - Else any `Confirmed { .. }` entry (all carrying foreign Nostr public keys) -> `Err(WalletError::TokenPubkeyMismatch { label: label.clone(), expected: expected_pubkey })`.
   - Else any `Pending` entry -> `Err(WalletError::TokenPendingConfirmation(label.clone()))`.
   - Else any `Spent { .. }` entry -> `Err(WalletError::TokenSpent(label.clone()))`.
   - Else any `Evicted { .. }` entry -> `Err(WalletError::TokenEvicted(label.clone()))`.
   - Otherwise -> `Err(WalletError::TokenNotFound(label.clone()))`.

`has_active_token_for_label` continues checking `output.is_unspent_active()` across all tracked wallet Token UTXOs for `label` regardless of `nostr_pubkey` so `wallet token-mint` never spends fees minting a guaranteed First-is-Root loser against an existing confirmed inbound transfer or dust output. `MintTokenUsecaseError::LabelAlreadyMinted`'s `Display` wording is calibrated to `"wallet already holds an active token UTXO for label \`{label}\`"` to stay accurate for both locally minted and chain-discovered outputs.

#### 5.2 `NostrRelayPort` (`domain/nostr_relay_port.rs`) & `NostrSdkRelayAdapter` (`adapters/nostr_sdk_relay_adapter.rs`)

- **Domain port (`domain/nostr_relay_port.rs`):**

```rust
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NostrRelayError {
    InvalidRelayUrl(String),
    Connection(String),
    Timeout(String),
    Rejected { event_id: EventId, reason: String },
    Publish(String),
}

pub trait NostrRelayPort: Send + Sync {
    fn publish_event(&self, event: &Event) -> Result<EventId, NostrRelayError>;
}
```

Co-locate `#[cfg(test)] pub struct FakeNostrRelay` (`new()`, `with_error(NostrRelayError)`, `published_events() -> Vec<Event>`, `call_count() -> usize`) matching `FakeBlockchain` in `blockchain_port.rs`.

- **Infrastructure adapter (`adapters/nostr_sdk_relay_adapter.rs`):**
  - Struct fields: `relay_url: String`, `connect_timeout: Duration`, `send_timeout: Duration`.
  - Constructors:
    - `pub fn new(relay_url: impl Into<String>) -> Self` (default `connect_timeout = Duration::from_secs(5)`, `send_timeout = Duration::from_secs(10)`).
    - `pub fn with_timeouts(relay_url: impl Into<String>, connect_timeout: Duration, send_timeout: Duration) -> Self`.
  - Because `dns_nostr_wallet` is a one-shot synchronous CLI, `publish_event(&self, event: &Event)` constructs a local `tokio::runtime::Builder::new_current_thread().enable_all().build()` on demand (avoiding Tokio runtime initialization on all non-Nostr commands and avoiding `OnceLock` error-caching boilerplate; callers must not invoke `publish_event` from inside an existing Tokio runtime because `Runtime::block_on` panics when nested).
  - Error mapping inside `publish_event`:
    1. Tokio runtime creation failure -> `Err(NostrRelayError::Publish(error.to_string()))`.
    2. Instantiate keyless `nostr_sdk::Client::default()`.
    3. `client.add_relay(&self.relay_url).await`: on error, run `client.shutdown().await`; map URL-parse errors to `NostrRelayError::InvalidRelayUrl(error.to_string())` and other add errors to `NostrRelayError::Connection(error.to_string())`.
    4. Connect via `tokio::time::timeout(self.connect_timeout, client.try_connect_relay(&self.relay_url, self.connect_timeout)).await`: on `Err(_elapsed)` run `client.shutdown().await` and return `Err(NostrRelayError::Timeout(...))`; on `Ok(Err(error))` run `client.shutdown().await` and return `Err(NostrRelayError::Connection(error.to_string()))`.
    5. Send via `tokio::time::timeout(self.send_timeout, client.send_event(event)).await` and unconditionally run `client.shutdown().await` before matching the result:
       - `Err(_elapsed)` -> `Err(NostrRelayError::Timeout(...))`.
       - `Ok(Err(error))` -> `Err(NostrRelayError::Publish(error.to_string()))`.
       - `Ok(Ok(output))` when `output.success.is_empty()` -> collect `output.failed` entries sorted by `RelayUrl`, join as `"{url}: {msg}"` (or `"relay did not acknowledge event"` if empty), and return `Err(NostrRelayError::Rejected { event_id: event.id, reason })`.
       - `Ok(Ok(_))` with `!output.success.is_empty()` -> `Ok(event.id)`.

---

### 6. Use Case, Config & CLI Wiring (`PublishDnsUsecase`, `EnvironmentConfig`, `CliController`, `main.rs`)

#### 6.1 `PublishDnsUsecase` (`application/publish_dns_usecase.rs`)

```rust
pub struct PublishDnsUsecase {
    network: Network,
    repository: Arc<dyn NameTokenWalletRepository>,
    blockchain: Arc<dyn BlockchainPort>,
    sync_service: Arc<SyncService>,
    nostr_relay: Arc<dyn NostrRelayPort>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PublishDnsUsecaseError {
    InvalidLabel(InvalidLabel),
    InvalidZoneFile(ZoneFileError),
    WalletNotFound,
    NetworkMismatch { configured: Network, stored: Network },
    Sync(SyncServiceError),
    TokenNotFound(Label),
    TokenPendingConfirmation(Label),
    TokenSpent(Label),
    TokenEvicted(Label),
    TokenPubkeyMismatch { label: Label, expected: PublicKey },
    NostrRelay(NostrRelayError),
    Wallet(String),
}
```

`From` conversions match sibling use cases (`MintTokenUsecaseError`, `SendBitcoinUsecaseError`, `GetBalanceUsecaseError`):
- `WalletRepositoryError` -> `Self::Wallet(error.to_string())` (for both `repository.load` and `repository.save`).
- `SyncServiceError` -> `Self::Sync(error)`.
- `NostrRelayError` -> `Self::NostrRelay(error)`.
- `WalletError` -> maps the five token ownership variants 1:1 (`TokenNotFound`, `TokenPendingConfirmation`, `TokenSpent`, `TokenEvicted`, `TokenPubkeyMismatch`), and maps all other variants (including `KeyDerivation` and `EventSigning`) to `Self::Wallet(other.to_string())`.

Execution sequence (single-save flow):

```text
1. Label::new(label)                   ──▶ Err(InvalidLabel)           [0 I/O]
2. ZoneFile::parse(&label, raw_zone)   ──▶ Err(InvalidZoneFile)        [0 I/O]
3. repository.load()                   ──▶ Err(WalletNotFound / Wallet)
4. wallet.network() == self.network    ──▶ Err(NetworkMismatch)
5. sync_service.sync(&mut wallet, rpc) ──▶ Err(Sync)
6. repository.save(&mut wallet)        ──▶ Err(Wallet)                 [single save]
7. wallet.sign_dns_zone_event(...)     ──▶ Err(Token* | Wallet)
8. nostr_relay.publish_event(&event)   ──▶ Err(NostrRelay)
9. Ok(event_id)
```

Because signing and publishing do not modify wallet state, only one `repository.save(&mut wallet)` is required immediately after sync.

#### 6.2 `EnvironmentConfig` (`adapters/environment_config.rs`)

Add `pub const NOSTR_RELAY_URL_VARIABLE: &str = "DNS_NOSTR_NOSTR_RELAY_URL";` and `pub nostr_relay_url: String` to `EnvironmentConfig`. In `from_lookup`, parse with `Self::parse_url(NOSTR_RELAY_URL_VARIABLE, &value, &["ws://", "wss://"], "ws:// or wss://")` (which already verifies non-empty authority without whitespace) and default to `"ws://localhost:8080"`, matching `dns_nostr_server/src/environment_config.rs`. Include `nostr_relay_url` in `Debug`.

#### 6.3 `CliController` (`adapters/cli_controller.rs`) & `main.rs`

- `CliController` already nests `WalletCommand` under `Command::Wallet` (`dns_nostr_wallet wallet <subcommand>`, wrapped by `just wallet <subcommand>`). Add:
  - `WalletCommand::DnsPublish { label: String, #[arg(long = "zone-file")] zone_file: PathBuf }` with doc comment noting the 1-confirmation requirement and that Nostr kind 1 events have 1-second `created_at` resolution (two publishes within the same second may not replace each other).
- Extend `CliControllerError` with:
  - `PublishDns(PublishDnsUsecaseError)` (`From<PublishDnsUsecaseError>`)
  - `ReadingZoneFile { path: PathBuf, kind: io::ErrorKind }`
  - `ZoneFileTooLarge { path: PathBuf, max: usize }`
  - `InvalidZoneFileUtf8 { path: PathBuf }`
- File I/O boundary in `CliController::dns_publish`:
  - Open `--zone-file <path>` with `File::open(&path)` and read at most `MAX_ZONE_FILE_BYTES + 1` bytes via `Read::take`.
  - If `bytes.len() > MAX_ZONE_FILE_BYTES`, return `Err(CliControllerError::ZoneFileTooLarge { path, max: MAX_ZONE_FILE_BYTES })` without loading unbounded files into memory.
  - Decode via `String::from_utf8(bytes)`, returning `Err(CliControllerError::InvalidZoneFileUtf8 { path })` on non-UTF-8 bytes.
  - Invoke `self.publish_dns.execute(&label, &raw_zone)?` and return `Ok(event_id.to_hex())` so `main.rs` prints only the bare 64-character lowercase hex event ID followed by a newline on `stdout`.
- `main.rs` constructs `Arc::new(NostrSdkRelayAdapter::new(config.nostr_relay_url.clone()))` as `Arc<dyn NostrRelayPort>`, builds `PublishDnsUsecase`, and passes it as the 7th argument to `CliController::new`.

---

### 7. End-to-End Testing Topology (`end_to_end`)

To enable full-stack wallet-to-server verification without relocating existing harness files or churning 21 unrelated scenario files:

- **Share existing harnesses via `pub(crate)` visibility inside `end_to_end`:**
  - Change `mod utils;` to `pub(crate) mod utils;` in `end_to_end/src/dns_nostr_server_e2e/mod.rs` and `end_to_end/src/dns_nostr_wallet_e2e/mod.rs`.
  - Extend `WalletCli` (`end_to_end/src/dns_nostr_wallet_e2e/utils/wallet_cli.rs`) to pass `DNS_NOSTR_NOSTR_RELAY_URL` from `self.config.nostr_relay_url` by default, and add `pub fn run_with_relay_override(&self, wallet_dir: &Path, relay_url: &str, args: &[&str]) -> Result<Output, String>` for failure tests.
- **Wallet-only E2E suite (`end_to_end/src/dns_nostr_wallet_e2e/dns_publish_e2e/`):**
  - Verifies CLI-level failure modes: invalid label, missing/oversized/malformed/non-`IN`/out-of-zone/`$INCLUDE` zone files (written inside `TempWalletDir`), unowned label, unconfirmed `Pending` token rejection, and unreachable relay URL.
- **Dedicated cross-binary E2E suite (`end_to_end/src/wallet_server_e2e/`):**
  - Sequenced in `end_to_end/src/main.rs` after `dns_nostr_server_e2e` drops its `ManagedServer` (reusing `config.db_path` so the server starts synced near the regtest tip).
  - Always uses fresh `wallet create` seeds (never `BIP39_VECTOR`), `unique_label(...)`, and anchors `data/zone-files/example.zone` from `Path::new(env!("CARGO_MANIFEST_DIR")).parent()`.
  - **Scenario 1 (`mint_publish_and_resolve_dns`):** Independent wallet create -> fund -> mint -> mine 1 block -> `wallet dns-publish` with `example.zone` -> assert bare 64-lowercase-hex event ID on `stdout` -> poll `dns_nostr_server` for `text.<label>.<origin> TXT` == `"bitcoin is the future"`.
  - **Scenario 2 (`import_recovers_token_and_updates_dns`):** Independent wallet create -> fund -> mint -> mine 1 block -> publish `v1` -> `wallet import <seed>` into a second `TempWalletDir` -> wait across a 1-second Unix timestamp boundary -> `wallet dns-publish` with `v2` from the imported wallet -> assert bare 64-lowercase-hex event ID -> poll `dns_nostr_server` for `v2`'s `TXT` record.

---

## Alternatives Considered

### Alternative A: Publish Without Bitcoin Sync or Local Token Ownership Check

- **Pros:** Allows publishing DNS records offline or before a mint transaction confirms, and skips Bitcoin Core RPC latency during `wallet dns-publish`.
- **Cons:** Users can publish Nostr events for labels they do not own, labels whose mints were evicted from mempool, or labels whose tokens were already spent or revoked, producing silently unresolvable DNS state.
- **Reason for Rejection:** Preventing silent unresolvable publishes outweighs saving one incremental RPC sync; `wallet dns-publish` must verify current on-chain ownership before signing and publishing.

### Alternative B: Allow `wallet dns-publish` on `Pending` (0-Confirmation) Local Mints

- **Pros:** Removes the 1-block wait between `wallet token-mint` and `wallet dns-publish`.
- **Cons:** `dns_nostr_server` only indexes confirmed blocks, so publishing for an unconfirmed mint produces immediately unresolvable DNS records and encourages publishing for mints that may be evicted or lose First-is-Root confirmation ordering.
- **Reason for Rejection:** Requiring 1 confirmation aligns wallet publish eligibility with `dns_nostr_server`'s confirmed-block indexing boundary.

### Alternative C: Defer Historical Token UTXO Block Discovery and `Spent`/Reorg Tracking to a Later Issue

- **Pros:** Smaller initial change limited to Nostr publishing and zone validation.
- **Cons:** Any seed restored via `wallet import` would have empty `token_outputs`, causing `wallet dns-publish` to fail for all previously minted tokens and `wallet token-mint` to reuse derivation index `0`; tokens spent externally would remain falsely marked `Confirmed`.
- **Reason for Rejection:** `wallet import` recovery and spend accuracy are prerequisites for reliable `wallet dns-publish` ownership checks and safe `next_token_derivation_index` progression.

### Alternative D: Validate Zone Files Against Root Origin `.` (`Name::root()`), Dual Synthetic Origins, or Configured `DNS_NOSTR_ZONE_ORIGIN`

- **Pros:** `Name::root()` avoids inventing a suffix; dual synthetic origins (`<label>.dns-nostr.` + `<label>.dns-check.`) catch a user hardcoding the first synthetic suffix; configuring `DNS_NOSTR_ZONE_ORIGIN` matches one server's exact origin.
- **Cons:** Parsing under `.` accepts out-of-zone records and fails to model `<label>.<origin>` nesting; dual parsing doubles Hickory parse work and still misses relative RDATA targets unless the second origin is lengthened; requiring `DNS_NOSTR_ZONE_ORIGIN` couples the wallet to a single server operator's zone origin.
- **Reason for Rejection:** A single Hickory parse under RFC 6761 `<label>.nostr.dns.invalid.` (19 wire octets, `>=` default 16-octet `.nostr.dns.name.`) enforces owner and RDATA wire-length parity with `dns_nostr_server` and rejects hardcoded FQDNs/`$ORIGIN` in one pass without server-origin configuration.

### Alternative E: Guarantee Deterministic Ordering for Multiple Publishes Within One Second

- **Pros:** Eliminates NIP-01 `created_at` tie-breaking by lexical SHA-256 `EventId` when two updates occur in the same Unix second.
- **Cons:** Requires either artificial `sleep(1s)` / persisted last-publish timestamps in `wallet.sqlite` or migrating `dns_nostr_server` and the protocol away from Nostr kind 1 (`TextNote`).
- **Reason for Rejection:** The protocol uses kind 1 (`TextNote`), and adding stateful sleeps or schema columns for same-second CLI updates is disproportionate to the rare edge case; documenting the 1-second timestamp resolution in CLI help text and `## Risks & Limits` is sufficient.

### Alternative F: Configure Target Nostr Relay via CLI Flag (`--relay`), Config File, or SQLite Settings

- **Pros:** Supports per-command relay overrides or persisted multi-relay lists.
- **Cons:** Introduces a second configuration mechanism inconsistent with `dns_nostr_server`'s `DNS_NOSTR_NOSTR_RELAY_URL` environment variable and expands scope into config/database settings management.
- **Reason for Rejection:** Matching `dns_nostr_server`'s `DNS_NOSTR_NOSTR_RELAY_URL` environment variable keeps single-relay configuration uniform across both binaries without introducing config files or SQLite settings tables.

### Alternative G: Nested Algebraic `TokenOutputState` Enum Instead of Flat `TokenOutputStatus`

- **Pros:** Encodes state invariants in nested algebraic types.
- **Cons:** Increases pattern-matching nesting across `DnsNostrWallet`, `SqliteNameTokenWalletRepository`, and unit tests relative to the existing flat `TokenOutputStatus` enum.
- **Reason for Rejection:** Keeping the flat 4-variant `TokenOutputStatus` (`Pending`, `Confirmed`, `Spent`, `Evicted`) preserves existing repository and test simplicity while SQLite `CHECK` constraints enforce column-tuple validity.

### Alternative H: Track `TokenOutputOrigin` (`LocalBroadcast` vs. `ChainDiscovered`) and Delete Reorged Chain Outputs from SQLite

- **Pros:** Distinguishes `TokenNotFound` from `TokenEvicted` if a chain-discovered output from an orphaned block is double-spent.
- **Cons:** Adds `TokenOutputOrigin`, a new SQLite `origin` column, `StagedTokenChanges::deleted_outpoints` with mutual upsert/delete cancellation, and SQLite `DELETE` queries across five files, while deleting a reorged creation tx that returned to mempool on an imported wallet (hiding a live mempool mint and allowing duplicate minting).
- **Reason for Rejection:** Uniformly demoting disconnected creation blocks to `Pending` keeps all state transitions non-destructive, preserves live mempool visibility on imported wallets, and lets existing `RpcBlockchainAdapter::sync` mempool checks mark dropped or double-spent transactions `Evicted` in the same sync pass.

### Alternative I: Verify Exact `OP_ENDIF`-to-`P2PKH` Boundary via `token.to_script_pubkey` Equality in `dns_nostr_wallet`

- **Pros:** Leaves `name_token` and `dns_nostr_token` unchanged.
- **Cons:** Silently ignores valid on-chain `DnsNostrToken` UTXOs carrying additional non-`dns-nostr` inscription sections, extra section arguments, or non-minimal push opcodes, diverging from `dns_nostr_server`.
- **Reason for Rejection:** Exposing `Inscription::from_txout_with_locking_script` in `name_token` and `DnsNostrToken::try_from_txout_with_locking_script` in `dns_nostr_token` keeps inscription parsing single-sourced and preserves server parity.

### Alternative J: Set `MAX_ZONE_FILE_BYTES` to `64 KiB` Instead of `32 KiB`

- **Pros:** Accommodates larger zone files (~800–1,200 typical records) and matches the common `64 KiB` Nostr content limit.
- **Cons:** Quote-, tab-, or newline-heavy zone files near `64 KiB` can expand past `128 KiB` after JSON escaping and fail at `scsibug/nostr-rs-relay:0.8.8` instead of failing locally before sync, and stricter `64 KiB` relays reject them outright.
- **Reason for Rejection:** Capping raw zone input at `32 KiB` (`32,768` bytes) stays well below `64 KiB` raw `content` limits and keeps typical ASCII zone files within both `64 KiB` and `128 KiB` relay WebSocket frame limits.

### Alternative K: Migrate `dns_nostr_wallet` to Async (`#[tokio::main]`) or Use Blocking `tungstenite` Instead of Adapter-Confined Tokio

- **Pros:** `#[tokio::main]` avoids calling `Runtime::block_on` in `NostrSdkRelayAdapter`; blocking `tungstenite` avoids `tokio` in `dns_nostr_wallet/Cargo.toml`.
- **Cons:** Migrating the entire wallet crate to async forces async traits across `NameTokenWalletRepository`, `BlockchainPort`, `SyncService`, all use cases, and `CliController` even though SQLite and `bdk_bitcoind_rpc` are synchronous; blocking `tungstenite` adds a new direct dependency (plus TLS) and requires hand-writing WebSocket timeouts, ping/pong, and NIP-20 `OK`/`NOTICE`/`AUTH` framing despite `nostr-sdk = "0.41.0"` already being a direct dependency.
- **Reason for Rejection:** Constructing a local `current_thread` Tokio runtime inside `NostrSdkRelayAdapter::publish_event` keeps the domain, application, and CLI layers synchronous while reusing `nostr-sdk`'s existing transport and NIP-20 handling with zero new third-party crates.

---

## Non-Functional Requirements

### Security & Privacy

- `master_key`, derived `m/44'/coin'/0'/0x6E616D65` chain keys, and derived `1237'` Nostr secret keys never leave `DnsNostrWallet` and are redacted from all `Debug` implementations (`DnsNostrWallet`, `TokenScriptLookahead`).
- `NostrSdkRelayAdapter` instantiates a keyless `Client::default()` and accepts only pre-signed `&nostr_sdk::Event` payloads.
- `--zone-file` reads are capped at `MAX_ZONE_FILE_BYTES + 1` (`32,769` bytes) before UTF-8 decoding; `ZoneFile::parse` explicitly rejects `$INCLUDE` directives (both relative and absolute paths) before invoking `hickory-proto`, preventing arbitrary local file reads.
- Foreign-pubkey dust outputs sent to a wallet `P2PKH` address cannot trick `wallet dns-publish` into signing for an unresolvable key or shadow a legitimate `Confirmed` output whose inscribed `nostr_pubkey` matches the wallet's derived `1237'` key.

### Performance & Latency

- Caching the derived `m/44'/coin'/0'/0x6E616D65` parent key and incremental `HashMap<[u8; 25], u32>` lookahead map (`GAP_LIMIT = 20`) filters non-matching block outputs in O(1) before computing `tx.compute_txid()`, derives each child key at most once per wallet instance, and skips Phase 3 spend scanning entirely when the wallet holds no `Confirmed` token outputs.
- Constructing `TokenScriptLookahead` lazily on the first `apply_block_connected_to` call avoids `Secp256k1` and BIP 32 setup when zero new blocks are synced.
- Constructing the `current_thread` Tokio runtime inside `NostrSdkRelayAdapter::publish_event` avoids initializing a Tokio runtime on non-Nostr wallet commands (`create`, `import`, `address`, `balance`, `send`, `token-mint`).
- Bounded connect (`5s`) and send (`10s`) timeouts with unconditional `client.shutdown().await` prevent hung CLI processes or leaked WebSocket tasks against unresponsive relays.

### Rollout & Compatibility

- Consistent with the `0.0.0` pre-release policy established in [`wallet_bip84_sync_balance_send.md`](./wallet_bip84_sync_balance_send.md) and [`dns_nostr_token_minting.md`](./dns_nostr_token_minting.md), no in-place `ALTER TABLE` migration is added for legacy `0.0.0` `wallet.sqlite` databases. `repository.load()` remains strictly read-only and surfaces missing columns (`spent_block_height`, `spent_block_hash`) as `WalletRepositoryError::CorruptedState`; local regtest environments reset via `just containers-reset` or seed re-import.

---

## Risks & Limits

| Risk / Limit | Impact | Mitigation / Accepted Boundary |
| --- | --- | --- |
| Local ownership check vs. global First-is-Root authority | If another wallet confirmed `<label>` earlier on-chain, `wallet dns-publish` succeeds locally while `dns_nostr_server` resolves `<label>` to the earlier owner's Nostr pubkey. | Global First-is-Root indexing in the wallet is a Non-Goal; operators verify resolution via `just dns-query`. |
| `TOKEN_DISCOVERY_GAP_LIMIT = 20` on `wallet import` | Because `next_token_derivation_index` is strictly monotonic across evictions and reorgs, 20 consecutive evicted/orphaned mints create a gap that `wallet import` from height `0` will not bridge. | Matches BIP 44's standard gap limit of 20; configurable gap limits are deferred. |
| Foreign-pubkey dust / inbound transfers before Issues `#38`–`#40` | Third-party `<Inscription(label, foreign_pubkey)> <wallet_P2PKH>` dust tracked during sync causes `wallet dns-publish` to return `TokenPubkeyMismatch` and `wallet token-mint` to return `LabelAlreadyMinted` until update/revoke commands exist. | Keeping `has_active_token_for_label` pubkey-agnostic prevents spending fees on a guaranteed First-is-Root loser; `Display` text states the wallet holds an active token UTXO for `<label>`. |
| Nostr kind 1 (`TextNote`) clock skew, single-relay retention, and post-accept `send_timeout` | Wall-clock rollback or two publishes within the same Unix second can leave an older event authoritative in `dns_nostr_server`; single-relay pruning drops DNS state; a `10s` `send_timeout` after relay acceptance leaves the event live despite returning `Timeout`. | Documented in CLI help text; retrying `wallet dns-publish` after `>= 1s` is idempotent. Multi-relay and NIP-01 replaceable events are listed under `## Future Improvements`. |
| Custom `DNS_NOSTR_ZONE_ORIGIN` longer than 19 wire octets | Subdomains near the 255-octet DNS wire limit that pass `<label>.nostr.dns.invalid.` (19 octets) can still exceed 255 octets on a server configured with an unusually long custom `DNS_NOSTR_ZONE_ORIGIN`. | Covers default `.nostr.dns.name.` (16 octets) with 3 octets of margin for both owners and relative RDATA targets without coupling the wallet to server config. |
| Duplicate `CNAME` records at the same owner | `hickory-proto 0.24.2`'s `RecordSet::insert` overwrites earlier `CNAME` records at the same owner last-write-wins instead of returning an error. | Matches `dns_nostr_server`'s own `hickory-proto` parser behavior; `CNAME` conflicts with other record types (e.g., `A`, `TXT`, `SOA`) are still rejected by `ZoneFileError::CnameConflict`. |

---

## Additional Resources

- [`docs/domain.md`](../domain.md) — Canonical ubiquitous language and domain model.
- [`docs/designs/wallet_bip84_sync_balance_send.md`](./wallet_bip84_sync_balance_send.md) — Prior design covering BIP 84 sync, `SyncService`, `RpcBlockchainAdapter`, and `0.0.0` SQLite policy.
- [`docs/designs/dns_nostr_token_minting.md`](./dns_nostr_token_minting.md) — Prior design covering Issue #36 (`wallet token-mint`, `DnsNostrTokenOutput`, and `dns_nostr_token_outputs`).
- [`data/zone-files/example.zone`](../../data/zone-files/example.zone) — Example RFC 1035 zone file used for E2E verification.

---

## Future Improvements

- **Multi-relay publishing and persistent relay configuration:** Support publishing to multiple Nostr relays (or configuring relay lists via config files / SQLite).
- **Token lifecycle CLI commands (`#38`–`#41`):** Build token update, transfer, revocation, and owned-token listing commands on top of the Token UTXO discovery and `Spent` lifecycle tracking introduced here.
- **NIP-01 replaceable / addressable DNS events:** Evaluate migrating from kind 1 (`TextNote`) to replaceable Nostr events across `dns_nostr_server` and `dns_nostr_wallet` to avoid relay retention of obsolete zone files and eliminate same-second tie-breaking ambiguity.

---

## Detailed Implementation Plan

### File Write Allowlist

- **Modify:** `Cargo.toml`, `Cargo.lock`, `name_token/src/inscription.rs`, `dns_nostr_token/src/dns_nostr_token.rs`, `dns_nostr_wallet/Cargo.toml`, `dns_nostr_wallet/src/domain/mod.rs`, `dns_nostr_wallet/src/domain/key_derivation_policy.rs`, `dns_nostr_wallet/src/domain/dns_nostr_token_output.rs`, `dns_nostr_wallet/src/domain/dns_nostr_wallet.rs`, `dns_nostr_wallet/src/application/mod.rs`, `dns_nostr_wallet/src/application/mint_token_usecase.rs`, `dns_nostr_wallet/src/adapters/mod.rs`, `dns_nostr_wallet/src/adapters/environment_config.rs`, `dns_nostr_wallet/src/adapters/sqlite_name_token_wallet_repository.rs`, `dns_nostr_wallet/src/adapters/cli_controller.rs`, `dns_nostr_wallet/src/main.rs`, `end_to_end/Cargo.toml`, `end_to_end/src/main.rs`, `end_to_end/src/dns_nostr_server_e2e/mod.rs`, `end_to_end/src/dns_nostr_wallet_e2e/mod.rs`, `end_to_end/src/dns_nostr_wallet_e2e/utils/wallet_cli.rs`, `docs/domain.md`, `AGENTS.md`, `README.md`, `name_token/src/README.md`, `dns_nostr_token/src/README.md`, `dns_nostr_wallet/README.md`, `dns_nostr_wallet/src/README.md`, `dns_nostr_wallet/src/domain/README.md`, `dns_nostr_wallet/src/application/README.md`, `dns_nostr_wallet/src/adapters/README.md`, `end_to_end/README.md`, `end_to_end/src/README.md`, `end_to_end/src/dns_nostr_server_e2e/README.md`, `end_to_end/src/dns_nostr_wallet_e2e/README.md`.
- **Create:** `dns_nostr_wallet/src/domain/zone_file.rs`, `dns_nostr_wallet/src/domain/nostr_relay_port.rs`, `dns_nostr_wallet/src/application/publish_dns_usecase.rs`, `dns_nostr_wallet/src/adapters/nostr_sdk_relay_adapter.rs`, `end_to_end/src/dns_nostr_wallet_e2e/dns_publish_e2e/mod.rs`, `end_to_end/src/dns_nostr_wallet_e2e/dns_publish_e2e/rejects_invalid_inputs_and_unowned_or_pending_tokens.rs`, `end_to_end/src/dns_nostr_wallet_e2e/dns_publish_e2e/rejects_unreachable_relay.rs`, `end_to_end/src/wallet_server_e2e/mod.rs`, `end_to_end/src/wallet_server_e2e/mint_publish_and_resolve_dns.rs`, `end_to_end/src/wallet_server_e2e/import_recovers_token_and_updates_dns.rs`, `end_to_end/src/wallet_server_e2e/README.md`.
- **Delete:** None.
- **Unchanged (verified):** `justfile` (`just wallet *args` already forwards `dns-publish` and `DNS_NOSTR_*` environment variables); `dns_nostr_wallet` is a binary-only crate (no `lib.rs`); `dns_nostr_wallet/src/adapters/rpc_blockchain_adapter.rs` and `dns_nostr_wallet/src/domain/blockchain_port.rs` do not construct `DnsNostrTokenOutput` or match `TokenOutputStatus` directly and need no edits.

---

### Phase 1: Workspace Dependency Pin & Locking-Script Extraction

**Checkpoint:** `just build && just test` must pass before starting Phase 2.

#### 1.1 `Cargo.toml`, `dns_nostr_wallet/Cargo.toml`, `end_to_end/Cargo.toml`, `Cargo.lock` (Modify)
- Add `hickory-proto = "0.24.2"` under `[workspace.dependencies]` in `Cargo.toml`.
- Switch `hickory-proto = "0.24.2"` in `end_to_end/Cargo.toml` to `hickory-proto.workspace = true` in the same phase so only one pin exists.
- Add `hickory-proto.workspace = true` (used exclusively by `domain/zone_file.rs`) and `tokio.workspace = true` (used exclusively by `adapters/nostr_sdk_relay_adapter.rs`; workspace `tokio` features already enable `Builder::new_current_thread().enable_all()`) to `dns_nostr_wallet/Cargo.toml`.
- Update `Cargo.lock` via `cargo build --workspace`.

#### 1.2 `name_token/src/inscription.rs` (Modify)
- Add `pub fn from_txout_with_locking_script(txout: &TxOut) -> Option<(Inscription, &Script)>` calling `Self::parse_inscription(&mut instructions)?` and returning `(Inscription { label, sections }, instructions.as_script())`.
- Delegate `Inscription::from_txout` to `Self::from_txout_with_locking_script(txout).map(|(inscription, _)| inscription)`.
- Add unit tests in `test_inscription`:
  - `from_txout_with_locking_script_returns_exact_post_endif_slice` (valid `<inscription> <25-byte P2PKH>`).
  - `from_txout_with_locking_script_preserves_intervening_op_return` (`<inscription> OP_RETURN <25-byte P2PKH>` yields 26-byte trailing slice starting with `OP_RETURN`).
  - `from_txout_with_locking_script_handles_multi_section_and_non_minimal_push` (explicit raw script bytes with a second custom section + `OP_PUSHDATA1` non-minimal push before `OP_ENDIF` + 25-byte `P2PKH`).

#### 1.3 `dns_nostr_token/src/dns_nostr_token.rs` (Modify)
- Add `pub fn try_from_txout_with_locking_script(txout: &TxOut) -> Option<(Self, &Script)>` delegating to `Inscription::from_txout_with_locking_script` and `Self::try_from_inscription`.
- Delegate `DnsNostrToken::try_from_txout` to `Self::try_from_txout_with_locking_script(txout).map(|(token, _)| token)`.
- Add unit tests in `test_dns_nostr_token` verifying round-trip locking-script extraction and rejection of `<inscription> OP_RETURN <25-byte P2PKH>` when comparing `locking_script.as_bytes()` against the expected 25-byte `P2PKH`.

---

### Phase 2: Token UTXO Lifecycle, Gap-Limit Discovery, Spend Tracking & SQLite Persistence

**Checkpoint:** `just build && just test` must pass before starting Phase 3.

#### 2.1 `dns_nostr_wallet/src/domain/key_derivation_policy.rs` (Modify)
- Add `pub fn name_token_utxo_chain_key(master_key: &Xpriv) -> Result<Xpriv, KeyDerivationError>` deriving `m/44'/coin'/0'/0x6E616D65`.
- Add `pub fn name_token_utxo_p2pkh_bytes(chain_key: &Xpriv, secp: &Secp256k1<All>, index: u32) -> Result<[u8; 25], KeyDerivationError>` deriving non-hardened child `index` (`< 0x8000_0000`) and returning its 25-byte `P2PKH` `scriptPubKey`.
- Refactor `name_token_utxo_key` to call `name_token_utxo_chain_key` + single child derivation.
- Add unit tests verifying `name_token_utxo_chain_key` derivation, `name_token_utxo_p2pkh_bytes` parity with `name_token_utxo_key` for mainnet/regtest vectors, and rejection of hardened index `0x8000_0000`.

#### 2.2 `dns_nostr_wallet/src/domain/dns_nostr_token_output.rs` (Modify)
- Add `TokenOutputStatus::Spent { confirmed_block_id: BlockId, confirmed_blockindex: usize, spent_block_id: BlockId }`.
- Replace `is_canonical(&self)` with `pub fn is_unspent_active(&self) -> bool` (`Pending | Confirmed { .. }`) and `pub fn is_confirmed_unspent(&self) -> bool` (`Confirmed { .. }`).
- Update existing unit tests in `test_dns_nostr_token_output` to cover all four statuses (`Pending`, `Confirmed`, `Spent`, `Evicted`) and both predicates.

#### 2.3 `dns_nostr_wallet/src/domain/dns_nostr_wallet.rs` (Modify)
- Add private `TokenScriptLookahead` (`chain_key: Xpriv`, `secp: Secp256k1<All>`, `derived_up_to: u32`, `p2pkh_to_index: HashMap<[u8; 25], u32>`, redacted `Debug`) with `ensure_window(&mut self, next_index: u32) -> Result<(), WalletError>` (scoping `const TOKEN_DISCOVERY_GAP_LIMIT: u32 = 20;` locally) and `lookup_p2pkh(&self, tail_25: &[u8; 25]) -> Option<u32>`.
- Store `token_script_lookahead: Option<TokenScriptLookahead>` on `DnsNostrWallet`, initialized to `None` in `new()` and `from_loaded()` (keeping `from_loaded(...) -> Self` infallible).
- Update `has_active_token_for_label` to filter on `output.is_unspent_active()`.
- Verify `unconfirmed_txids()` (`matches!(output.status, Pending)`) and `apply_evicted_txs()` (transitions only `Pending -> Evicted`) ignore `Spent` outputs.
- Replace `apply_block_connected_to` token logic with Technical Plan §3.3 Phases 1–3 (reconciling via `bdk_wallet.local_chain()`, lazy lookahead init, pre-`txid` 25-byte tail check, exact `OP_ENDIF` locking-script verification, and Phase 3 short-circuit when no `Confirmed` outputs exist).
- Add a synthetic `Block` / `BlockId` test helper inside `test_dns_nostr_wallet` and named unit tests:
  - `lookahead_window_bounds_and_hardened_clamp` (`ensure_window(0)` -> `0..20`, `ensure_window(0x7FFF_FFFB)` clamps at `0x8000_0000`)
  - `discovers_historical_token_outputs_across_gap_limit_and_out_of_order_block` (index `0`, index `19`, out-of-order index `20` before `0..19` in one block)
  - `rejects_forged_op_return_before_p2pkh_and_accepts_multi_section_inscription`
  - `tracks_foreign_pubkey_output_during_sync`
  - `marks_confirmed_token_spent_in_later_block_and_same_block`
  - `shallow_reorg_restores_spent_token_to_confirmed`
  - `deep_reorg_demotes_confirmed_and_spent_tokens_to_pending_and_keeps_index_monotonic`
  - `same_block_create_and_spend_reorg_into_create_only_and_empty_replacement_blocks`
  - `idempotent_block_reapplication_does_not_demote_or_restage`
  - `evicted_local_mint_reconfirms_when_mined_later`
  - `has_active_token_for_label_returns_false_for_spent_and_evicted`

#### 2.4 `dns_nostr_wallet/src/adapters/sqlite_name_token_wallet_repository.rs` (Modify)
- Update `dns_nostr_token_outputs` DDL in `init_tables_raw` to match Technical Plan §3.4 (`spent_block_height`, `spent_block_hash`, and tightened `CHECK` constraints).
- Verify `map_read_error` maps SQLite `no such column` errors on legacy `0.0.0` schemas to `WalletRepositoryError::CorruptedState` without modifying the DB file on `load()`.
- Update `upsert_token_output` (11 columns, `ON CONFLICT(txid, vout) DO UPDATE SET` updating only status columns, `i64::try_from(blockindex)` returning `WalletRepositoryError::Storage` on overflow), `select_token_outputs`, and `decode_token_output_row` (enforcing the 4-row tuple table and `spent_block_height >= block_height` / same-height hash equality).
- Confirm `save_in_conn` clears `staged_token_changes` only after `tx.commit()` succeeds (existing behavior on line 426).
- Add unit tests:
  - `persists_and_reloads_spent_status_and_shallow_reorg_back_to_confirmed`
  - `rejects_corrupted_spent_height_below_creation_or_same_height_hash_mismatch`
  - `rejects_legacy_schema_missing_spent_columns_without_mutating_file`
  - `preserves_staged_token_changes_when_commit_fails`

#### 2.5 `dns_nostr_wallet/src/application/mint_token_usecase.rs` (Modify)
- Calibrate `MintTokenUsecaseError::LabelAlreadyMinted` `Display` text to `"wallet already holds an active token UTXO for label \`{label}\`"` (updating any unit test asserting the old string).
- Add unit test `allows_reminting_after_confirmed_token_is_spent` applying a spend block through `FakeBlockchain` (using `FakeBlockchain`'s block-queue / sync hook or pre-synced `Spent` state persisted in `SqliteNameTokenWalletRepository::in_memory`) and asserting `MintTokenUsecase::execute` succeeds at the next derivation index while `Pending` and `Confirmed` still return `LabelAlreadyMinted`.

---

### Phase 3: Origin-Agnostic Zone File Validation

**Checkpoint:** `just build && just test` must pass before starting Phase 4.

#### 3.1 `dns_nostr_wallet/src/domain/zone_file.rs` (Create) & `dns_nostr_wallet/src/domain/mod.rs` (Modify)
- Export `pub mod zone_file;` in `dns_nostr_wallet/src/domain/mod.rs` (alphabetical `pub mod` order, matching existing `mod.rs`).
- Implement `pub const MAX_ZONE_FILE_BYTES: usize = 32_768;`, `ZoneFile`, `ZoneFileError`, `Display` + `Error`, and `ZoneFile::parse` strictly following Technical Plan §4:
  - Deterministic check order: BOM -> size -> empty -> case-insensitive `$INCLUDE` line guard -> single Hickory parse under `<label>.nostr.dns.invalid.` -> `BTreeMap` iteration checking `zone_of` (`OutOfZoneRecord`), `dns_class() == DNSClass::IN` (`UnsupportedDnsClass`), non-apex `SOA` (`NonApexSoa`), apex `SOA` presence (`MissingApexSoa`), and `CNAME` exclusivity (`CnameConflict`).
  - Relative owner formatting displays `@` for apex, stripped relative names (`text`, `a.b`) for in-zone owners, and verbatim FQDN for out-of-zone owners.
  - `as_str(&self) -> &str` returns `raw` verbatim (including CRLF).
- Add named unit tests in `test_zone_file`:
  - `accepts_example_zone_and_minimal_soa_txt_and_crlf`
  - `rejects_utf8_bom_empty_and_whitespace_only`
  - `enforces_32768_byte_size_boundary` (passes `32,768`, rejects `32,769`)
  - `rejects_relative_and_absolute_include_directives` (`$INCLUDE other.zone`, `$INCLUDE /etc/passwd`, lowercase `$include /etc/passwd`)
  - `rejects_syntax_error_and_duplicate_apex_soa_via_parse_error`
  - `rejects_missing_and_non_apex_soa`
  - `rejects_non_in_and_mixed_dns_classes`
  - `rejects_out_of_zone_owner_and_hardcoded_origin_directive`
  - `rejects_oversized_relative_owner_and_relative_rdata_target` (wire length exceeding 255 octets under `<label>.nostr.dns.invalid.`)
  - `rejects_cname_coexisting_with_a_or_apex_soa`
  - `error_messages_do_not_leak_synthetic_invalid_suffix`

---

### Phase 4: Signing, Nostr Relay Port/Adapter, `PublishDnsUsecase`, Config, CLI & Composition Root

**Checkpoint:** `just build && just test` must pass before starting Phase 5.

#### 4.1 `dns_nostr_wallet/src/domain/nostr_relay_port.rs` (Create) & `dns_nostr_wallet/src/domain/mod.rs` (Modify)
- Export `pub mod nostr_relay_port;` in `dns_nostr_wallet/src/domain/mod.rs`.
- Define `NostrRelayError` (`Display` + `Error`), synchronous `NostrRelayPort`, and `#[cfg(test)] pub struct FakeNostrRelay` (`new()`, `with_error(NostrRelayError)`, `published_events(&self) -> Vec<Event>`, `call_count(&self) -> usize`).

#### 4.2 `dns_nostr_wallet/src/domain/dns_nostr_wallet.rs` (Modify)
- Add six `WalletError` variants (preserving `#[derive(Debug, Clone, PartialEq, Eq)]`) with exact `Display` templates:
  - `TokenNotFound(Label)` -> `"no token found in this wallet for label \`{label}\`"`
  - `TokenPendingConfirmation(Label)` -> `"token for label \`{label}\` is pending confirmation; wait for at least 1 Bitcoin confirmation before publishing"`
  - `TokenSpent(Label)` -> `"token for label \`{label}\` has been spent and can no longer be published"`
  - `TokenEvicted(Label)` -> `"mint transaction for label \`{label}\` was evicted from the mempool"`
  - `TokenPubkeyMismatch { label: Label, expected: PublicKey }` -> `"confirmed token for label \`{label}\` does not match this wallet's derived Nostr public key ({expected})"`
  - `EventSigning(String)` -> `"failed to sign Nostr event: {reason}"`
- Implement `pub fn sign_dns_zone_event(&self, label: &Label, zone_file: &ZoneFile) -> Result<nostr_sdk::Event, WalletError>` following Technical Plan §5.1 (no dead sort).
- Add named unit tests in `test_dns_nostr_wallet`:
  - `sign_dns_zone_event_produces_verifiable_kind_1_event` (verifies `event.verify()`, author pubkey, kind 1, verbatim content)
  - `sign_dns_zone_event_ignores_foreign_pubkey_when_matching_confirmed_exists`
  - `sign_dns_zone_event_enforces_error_precedence_matrix` (`Confirmed` mismatch > `Pending` > `Spent` > `Evicted` > `TokenNotFound`)

#### 4.3 `dns_nostr_wallet/src/application/publish_dns_usecase.rs` (Create) & `dns_nostr_wallet/src/application/mod.rs` (Modify)
- Export `pub mod publish_dns_usecase;` in `dns_nostr_wallet/src/application/mod.rs`.
- Implement `PublishDnsUsecase::new(network: Network, repository: Arc<dyn NameTokenWalletRepository>, blockchain: Arc<dyn BlockchainPort>, sync_service: Arc<SyncService>, nostr_relay: Arc<dyn NostrRelayPort>) -> Self`, `PublishDnsUsecase::execute(&self, label: &str, raw_zone_file: &str) -> Result<EventId, PublishDnsUsecaseError>`, `From` impls, and `Display` + `Error` following Technical Plan §6.1 (`Display` delegates directly to `InvalidLabel`, `InvalidZoneFile`, `Sync`, `NostrRelay`, and `WalletError` messages, matching `MintTokenUsecaseError`).
- Add named unit tests in `test_publish_dns_usecase`:
  - `fails_fast_on_invalid_label_and_invalid_zone_with_zero_io`
  - `returns_wallet_not_found_and_network_mismatch`
  - `persists_sync_state_once_on_happy_path_and_publishes_verified_event`
  - `persists_sync_state_even_when_ownership_check_or_relay_publish_fails`
  - `propagates_all_five_token_ownership_errors_and_relay_errors`

#### 4.4 `dns_nostr_wallet/src/adapters/environment_config.rs` (Modify)
- Add `pub const NOSTR_RELAY_URL_VARIABLE: &str = "DNS_NOSTR_NOSTR_RELAY_URL";` and `pub nostr_relay_url: String` (default `"ws://localhost:8080"` via `Self::parse_url` in `from_lookup`, included in `Debug`).
- Update any existing `EnvironmentConfig` struct literals in `test_environment_config` and add unit tests for default, override, and invalid URLs (`ws://`, `wss://`, `http://localhost:8080`, whitespace).

#### 4.5 `dns_nostr_wallet/src/adapters/nostr_sdk_relay_adapter.rs` (Create) & `dns_nostr_wallet/src/adapters/mod.rs` (Modify)
- Export `pub mod nostr_sdk_relay_adapter;` in `dns_nostr_wallet/src/adapters/mod.rs`.
- Implement `NostrSdkRelayAdapter` (`new`, `with_timeouts`, `NostrRelayPort::publish_event`) strictly following Technical Plan §5.2 (local `current_thread` Tokio runtime inside `publish_event`, keyless `Client::default()`, bounded timeouts, unconditional `client.shutdown().await`, sorted `output.failed` formatting).
- Add offline unit tests in `test_nostr_sdk_relay_adapter`:
  - `rejects_invalid_relay_url` (`NostrRelayError::InvalidRelayUrl`)
  - `fails_within_bounded_timeout_against_closed_local_port` (binds `TcpListener::bind("127.0.0.1:0")`, records port, drops listener, asserts `NostrRelayError::Connection | NostrRelayError::Timeout` within bounded elapsed time)

#### 4.6 `dns_nostr_wallet/src/adapters/cli_controller.rs` & `dns_nostr_wallet/src/main.rs` (Modify)
- In `cli_controller.rs`:
  - Add `WalletCommand::DnsPublish { label: String, #[arg(long = "zone-file")] zone_file: PathBuf }`.
  - Add `CliControllerError::{PublishDns(PublishDnsUsecaseError), ReadingZoneFile { path: PathBuf, kind: io::ErrorKind }, ZoneFileTooLarge { path: PathBuf, max: usize }, InvalidZoneFileUtf8 { path: PathBuf }}` with `From<PublishDnsUsecaseError>` and exact `Display` messages.
  - Append `publish_dns: PublishDnsUsecase` as the 7th parameter to `CliController::new(...)` (updating existing controller test constructors).
  - Implement `CliController::dns_publish` reading at most `MAX_ZONE_FILE_BYTES + 1` bytes via `File::open` + `Read::take`, rejecting oversized or non-UTF-8 files before calling `self.publish_dns.execute(&label, &raw_zone)?`, and returning `Ok(event_id.to_hex())`.
  - Add unit tests in `test_cli_controller`:
    - `parses_wallet_dns_publish_args` (using `parse(&["wallet", "dns-publish", "alice", "--zone-file", "zone.txt"])` matching existing `token-mint` tests)
    - `rejects_missing_zone_file_flag_and_unknown_flags`
    - `rejects_missing_oversized_and_non_utf8_zone_files`
    - `dns_publish_prints_bare_64_char_lowercase_hex_event_id` (using `FakeBlockchain` + `FakeNostrRelay`)
- In `main.rs`:
  - Construct `let nostr_relay: Arc<dyn NostrRelayPort> = Arc::new(NostrSdkRelayAdapter::new(config.nostr_relay_url.clone()));`, wire `PublishDnsUsecase::new(...)`, and pass it into `CliController::new(...)`. (Existing `main.rs` already prints `Ok(output)` via `println!("{output}")` and `Err(error)` to `stderr` with `ExitCode::FAILURE`.)

---

### Phase 5: End-to-End Suites (`dns_publish_e2e` & `wallet_server_e2e`)

**Checkpoint:** `just build && just test && just test-e2e` must pass before starting Phase 6.

#### 5.1 Shared Harness Exposure (`end_to_end/src/dns_nostr_server_e2e/mod.rs`, `end_to_end/src/dns_nostr_wallet_e2e/mod.rs`, `end_to_end/src/dns_nostr_wallet_e2e/utils/wallet_cli.rs` — Modify)
- Change `mod utils;` to `pub(crate) mod utils;` in `end_to_end/src/dns_nostr_server_e2e/mod.rs` and `end_to_end/src/dns_nostr_wallet_e2e/mod.rs`.
- In `wallet_cli.rs`, pass `.env("DNS_NOSTR_NOSTR_RELAY_URL", &self.config.nostr_relay_url)` inside `WalletCli::run` and add `pub fn run_with_relay_override(&self, wallet_dir: &Path, relay_url: &str, args: &[&str]) -> Result<Output, String>`.

#### 5.2 Wallet-Only `dns-publish` E2E Suite (`end_to_end/src/dns_nostr_wallet_e2e/dns_publish_e2e/` — Create & register in `dns_nostr_wallet_e2e/mod.rs`)
- Create `end_to_end/src/dns_nostr_wallet_e2e/dns_publish_e2e/mod.rs` exposing `pub fn run_all(wallet_cli: &WalletCli, bitcoin_client: &RegtestBitcoinClient) -> Result<usize, ScenarioError>` (matching `token_e2e::run_all`).
- Create `rejects_invalid_inputs_and_unowned_or_pending_tokens.rs`: writes invalid/oversized/malformed/non-`IN`/out-of-zone/`$INCLUDE` zone files inside `TempWalletDir` and verifies non-zero exit + `stderr` for each, plus unowned label and unconfirmed `Pending` minted token.
- Create `rejects_unreachable_relay.rs`: mints + confirms a fresh token, invokes `wallet_cli.run_with_relay_override(dir.path(), "ws://127.0.0.1:1", &["wallet", "dns-publish", &label, "--zone-file", &zone_path])`, and asserts non-zero exit + relay error on `stderr`.
- Add `mod dns_publish_e2e;` and `passed += dns_publish_e2e::run_all(&wallet_cli, bitcoin_client)?;` in `end_to_end/src/dns_nostr_wallet_e2e/mod.rs`.

#### 5.3 Cross-Binary Wallet-to-Server E2E Suite (`end_to_end/src/wallet_server_e2e/` — Create & register in `end_to_end/src/main.rs`)
- Create `end_to_end/src/wallet_server_e2e/mod.rs` exposing `pub async fn run_all(config: &E2eConfig, bitcoin_client: &RegtestBitcoinClient) -> Result<usize, ScenarioError>`: starts `ManagedServer::start(config).await`, constructs `DnsClient` and `WalletCli`, runs both scenarios, dumps server stderr on failure, and stops the server process on exit (including on failure).
- Create `mint_publish_and_resolve_dns.rs`: independent fresh `wallet create` -> fund -> mint `unique_label("walletpub")` -> mine 1 block -> `wallet dns-publish` using `Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("data/zone-files/example.zone")` -> assert `stdout` is 64 lowercase hex chars -> poll `dns_nostr_server` for `text.<label>.<origin> TXT` == `"bitcoin is the future"`.
- Create `import_recovers_token_and_updates_dns.rs`: independent fresh `wallet create` -> fund -> mint + confirm `unique_label("walletimp")` -> publish `v1` -> `wallet import <seed>` into a second fresh `TempWalletDir` -> wait across a 1-second Unix timestamp boundary -> `wallet dns-publish` with `v2` from the imported wallet -> assert `stdout` is 64 lowercase hex chars -> poll `dns_nostr_server` for `v2`'s `TXT` record.
- Create `end_to_end/src/wallet_server_e2e/README.md` following the repository's per-directory contract format (`Interface`, `Invariants`, `Side Effects`, `Verification` per [`AGENTS.md`](../../AGENTS.md)).
- Register `mod wallet_server_e2e;` and run `wallet_server_e2e::run_all(&config, &bitcoin_client).await` in `end_to_end/src/main.rs` after `dns_nostr_server_e2e` and `dns_nostr_wallet_e2e`.

---

### Phase 6: Documentation & Directory Contract READMEs

**Checkpoint:** `just test && just test-e2e` final green check after documentation updates.

#### 6.1 Domain Model, Agent Guidelines & Human README (Modify)
- `docs/domain.md`: add `ZoneFile` (immutable validated RFC 1035 primary zone text value object, `<= 32 KiB`, `IN` class, single apex `SOA`, no `$INCLUDE`, RFC 6761 `.invalid.` portability), `NostrRelayPort` (synchronous outbound port publishing pre-signed Nostr events), `PublishDnsUsecase` (application use case orchestrating validation, sync, persistence, signing, and relay publication), and update `TokenOutputStatus` (`Spent`), `DnsNostrTokenOutput` (`is_unspent_active`, `is_confirmed_unspent`), `DnsNostrWallet` (gap-limit discovery, spend tracking, `local_chain()` reorg reconciliation, `sign_dns_zone_event`), `KeyDerivationPolicy` (`name_token_utxo_chain_key`, `name_token_utxo_p2pkh_bytes`), `Inscription`, `DnsNostrToken`, and `NameTokenWalletRepository`.
- `AGENTS.md`: update both the top summary paragraph and the Architecture paragraph (wallet now supports `wallet dns-publish` and historical Token UTXO scanning on `wallet import`), the `just wallet ...` command list, `DNS_NOSTR_NOSTR_RELAY_URL` under `dns_nostr_wallet` env vars, and the `end_to_end` contract table (`wallet_server_e2e/README.md`).
- `README.md`: update the human-facing wallet workflow to include `wallet dns-publish <label> --zone-file <path>`.

#### 6.2 Per-Directory Contract `README.md` Files (Modify)
Update `Interface`, `Invariants`, `Side Effects`, and `Verification` sections (per [`AGENTS.md`](../../AGENTS.md)) in:
- `name_token/src/README.md`
- `dns_nostr_token/src/README.md`
- `dns_nostr_wallet/README.md`, `dns_nostr_wallet/src/README.md`, `dns_nostr_wallet/src/domain/README.md`, `dns_nostr_wallet/src/application/README.md`, `dns_nostr_wallet/src/adapters/README.md`
- `end_to_end/README.md`, `end_to_end/src/README.md`, `end_to_end/src/dns_nostr_server_e2e/README.md`, `end_to_end/src/dns_nostr_wallet_e2e/README.md`

---

### Verification Plan

- **Build Check:** `just build` (`cargo build --workspace`) must complete with no compiler warnings across all five workspace crates.
- **Offline Unit Tests:** `just test` (`cargo test --workspace`) passes all existing tests and all unit tests added in Phases 1–4 without Docker.
- **Full-Stack E2E Verification:** `just test-e2e` starts `bitcoin-core` (`-acceptnonstdtxn=1`) and `nostr-rs-relay`, builds `dns_nostr_server` and `dns_nostr_wallet`, and passes all scenarios in `dns_nostr_server_e2e`, `dns_nostr_wallet_e2e` (including `dns_publish_e2e`), and `wallet_server_e2e`.
- **Pre-Release `justfile` Smoke Check (optional — run before release to confirm `justfile` recipes end-to-end):** Run `just containers-reset && just containers-up`, start `just serve` in a separate terminal, and run `just wallet create`, `ADDR=$(just wallet address)`, `just miner-fund "$ADDR" 1`, `just wallet token-mint alice`, `just miner-mineblock 1`, `just wallet dns-publish alice --zone-file data/zone-files/example.zone`, and `just dns-query text.alice TXT`.

---

*Drafted with EGM*
