# Auto-Update `dns-nostr` Section During `wallet dns-publish`

*   **Author:** Luigi Minardi
*   **Status:** Implemented
*   **Date:** 2026-12-21

--------------------------------------------------------------------------------

## Overview

`wallet dns-publish <label> --zone-file <path>` publishes a validated RFC 1035 DNS zone file as a signed Nostr kind-1 event so `dns_nostr_server` can resolve `<label>.nostr.dns.name.`. Today, the command requires the wallet's owned Name-Token (domain terms are defined in [`docs/domain.md`](../domain.md)) to already carry a valid `dns-nostr` Inscription Section matching the wallet's derived Nostr public key (`m/44'/1237'/0'/0x6E616D65/hash31(label)`).

When a user receives a Name-Token from `wallet token-send` (which strips all protocol sections on transfer) or from an external wallet (which may carry a previous owner's Nostr public key or a malformed `dns-nostr` section), `wallet dns-publish` fails. Because no standalone update command exists, recipients have no way to bind a received Name-Token to their own Nostr public key and publish DNS records for it.

This feature extends `wallet dns-publish` to repair the token on-chain automatically when needed. When the wallet owns the confirmed global First-is-Root Name-Token (the earliest confirmed mint for `<label>`) and its first `dns-nostr` section is missing, malformed, or bound to a different Nostr public key, `wallet dns-publish` builds, verifies, signs, and broadcasts a fee-paying Bitcoin Same-Index Chain self-update transaction (spending the token at Input 0 and recreating it at Output 0) back to this wallet. The self-update preserves all non-`dns-nostr` Inscription Sections, sets one canonical `dns-nostr` section for this wallet's derived Nostr public key, and publishes the pre-signed Nostr zone event in the same invocation. Standard output changes from a bare hex event ID to compact single-line JSON `{"nostr_event_id":"<64-hex>","bitcoin_txid":"<64-hex>"|null}`.

## The Problem

A Name-Token transferred via `wallet token-send` arrives as a protocol-free Name-Token UTXO (only the `"name"` header and `Label`, with zero Inscription Sections). A Name-Token received from an external wallet may carry another wallet's `dns-nostr` public key, a malformed `dns-nostr` section, duplicate `dns-nostr` sections, or unrelated third-party protocol sections.

In all of these cases, running `wallet dns-publish <label> --zone-file <path>` currently aborts with `TokenMissingDnsNostrSection` or `TokenPubkeyMismatch`. The user owns the authoritative global root Name-Token on Bitcoin, yet cannot publish DNS records for it:

1.  **Broken post-transfer workflow:** `wallet token-send` strips protocol sections so the recipient is not left pointing at the sender's Nostr key, but the recipient then has no CLI path to attach their own `dns-nostr` section.
2.  **Multi-protocol data risk:** A naive update that overwrites the entire inscription would destroy non-`dns-nostr` protocol sections attached to the same Name-Token.
3.  **Ambiguous multi-step failure modes:** Automatically broadcasting a Bitcoin transaction and publishing to a Nostr relay in one command crosses three non-atomic boundaries (Bitcoin RPC broadcast, local SQLite persistence, and Nostr relay WebSocket publish). Without explicit ordering and structured partial-failure reporting, a relay outage or disk error after broadcast would hide the broadcast `bitcoin_txid` and leave the user unsure whether BTC was spent or how to recover.
4.  **Unconfirmed name-only token misclassification:** Today, when an unconfirmed (`Pending`) name-only token has no confirmed global root yet, the wallet's `global_root == None` branch misclassifies it as `TokenNotFound` instead of returning `TokenPendingConfirmation`.

## Goals

*   Automatically build, verify, hybrid-sign (Name-Token P2PKH Input 0 + BIP 84 fee inputs), and broadcast a Bitcoin Same-Index Chain self-update transaction during `wallet dns-publish <label> --zone-file <path>` whenever the wallet owns the confirmed global First-is-Root Name-Token for `<label>` and its first `dns-nostr` section is missing, malformed, or bound to a different Nostr public key.
*   Preserve all non-`dns-nostr` Inscription Sections in their original relative order during a self-update: replace the first `dns-nostr` section in place with `[expected_pubkey]` and drop any duplicate `dns-nostr` sections (or append one canonical `dns-nostr` section if none existed).
*   Keep the already-bound no-transaction fast path free of Bitcoin work: when the confirmed global root's first `dns-nostr` section is already valid and matches this wallet's derived Nostr public key, make zero fee-estimation RPC calls, require zero BTC balance, perform only Save #1 (post-sync wallet persistence), and emit `"bitcoin_txid":null`.
*   Execute the auto-update path in a deterministic order: pre-sign the Nostr kind-1 zone event in memory before touching Bitcoin -> Save #1 (post-sync) -> estimate fee / build / verify / hybrid-sign self-update transaction -> broadcast Bitcoin transaction -> record via `record_broadcasted_transaction` and persist Save #2 (post-broadcast, without advancing `next_token_derivation_index` or inserting a `Pending` `NameTokenOutput`) -> publish the pre-signed Nostr event to the relay.
*   Change `wallet dns-publish` stdout to compact single-line JSON `{"nostr_event_id":"<64-hex>","bitcoin_txid":"<64-hex>"|null}`.
*   Surface explicit partial-failure error variants carrying `bitcoin_txid` and `source_outpoint` when Save #2 or Nostr relay publishing fails after Bitcoin broadcast, and explicit error messages stating the required action when `InsufficientFunds` or Bitcoin consensus script limits (`InscriptionScript`) prevent the self-update.
*   Remove dead `TokenMissingDnsNostrSection` and `TokenPubkeyMismatch` error variants, fix pending name-only tokens to return `TokenPendingConfirmation`, and update `TokenEvicted` messages so they do not mislabel an update transaction as a mint (`TokenPendingSpend` already uses generic wording).
*   Reuse existing Same-Index Chain update construction, hybrid signing, and `NameToken::verify_update_transaction` verification logic; keep `name_token`, `wallet.sqlite`, and `name-tokens.sqlite` schemas unchanged.

## Non-Goals

*   Adding a separate `wallet token-update` or `wallet token-revoke` CLI subcommand.
*   Adding interactive confirmation prompts, `--yes`, `--dry-run`, or `--no-bitcoin-update` CLI flags.
*   Allowing `wallet dns-publish` to update non-root tokens or unconfirmed mints.
*   Supporting unconfirmed re-publishes while a self-update transaction is still in the mempool (`TokenPendingSpend` blocks retries until 1 confirmation).
*   Tracking self-update Output 0 as a local `Pending` `NameTokenOutput` or advancing `next_token_derivation_index` before block confirmation.
*   Modifying `name_token` consensus or verification rules, or changing `wallet.sqlite` / `name-tokens.sqlite` database schemas.
*   Implementing a mainnet sat/vB or absolute satoshi fee cap policy (tracked separately as a future mainnet hardening item).

## Open Questions

None. The BDK 0-BDK-input / 0-change tracking behavior was verified against `bdk_wallet` and is documented in `## Risks & Mitigations` below.

## Critical User Journeys (CUJs)

### CUJ 1: No-Transaction Fast Path (Token Already Bound)

*   **Given**: The wallet owns the confirmed global First-is-Root Name-Token for `alice` whose first `dns-nostr` section already contains this wallet's derived Nostr public key for `alice`, and the wallet has `0` spendable BTC.
*   **When**: The user runs `wallet dns-publish alice --zone-file zone.txt`.
*   **Then**: The wallet validates the zone file, syncs chain state, signs the Nostr kind-1 zone event, persists sync state (Save #1), skips fee estimation and Bitcoin transaction construction, publishes the event to the configured Nostr relay, and prints `{"nostr_event_id":"<64-hex>","bitcoin_txid":null}` to stdout.

### CUJ 2: Auto-Update After Transfer or External Receive

*   **Given**: The wallet holds spendable BTC for fees and owns the confirmed global First-is-Root Name-Token for `alice` received via `wallet token-send` (no sections) or an external wallet whose first `dns-nostr` section is missing, malformed, or bound to a foreign Nostr pubkey (optionally alongside duplicate trailing `dns-nostr` sections or non-`dns-nostr` protocol sections such as `b"other-proto"`).
*   **When**: The user runs `wallet dns-publish alice --zone-file zone.txt`.
*   **Then**: The wallet pre-signs the Nostr kind-1 event in memory and builds, verifies, and broadcasts a Same-Index Chain self-update transaction locking Output 0 to `current_token_address()` (the next unused Name-Token P2PKH address at `next_token_derivation_index`). Output 0 preserves all non-`dns-nostr` sections in original order, replaces the first `dns-nostr` section with this wallet's derived Nostr public key (dropping any duplicate `dns-nostr` sections), or appends one if absent. The wallet records the broadcast via `record_broadcasted_transaction` (Save #2, without advancing `next_token_derivation_index` or inserting a `Pending` `NameTokenOutput`), publishes the pre-signed Nostr event to the relay, and prints `{"nostr_event_id":"<64-hex>","bitcoin_txid":"<64-hex>"}` to stdout. After 1 Bitcoin block confirmation and server sync, `dns_nostr_server` resolves `alice.nostr.dns.name.` using the published zone file, and the next wallet sync discovers Output 0 and advances `next_token_derivation_index`.

### CUJ 3: Insufficient Funds on Auto-Update Path

*   **Given**: The wallet owns a confirmed global First-is-Root Name-Token for `alice` lacking a matching `dns-nostr` section, and has `0` spendable BTC (and the Token UTXO value cannot cover Output 0 dust + fee).
*   **When**: The user runs `wallet dns-publish alice --zone-file zone.txt`.
*   **Then**: The command fails before broadcasting any Bitcoin transaction or publishing to Nostr, returning an `InsufficientFunds` error whose message explains that an on-chain Bitcoin self-update is required to bind this wallet's Nostr key to the Name-Token and instructs the user to fund the wallet via `wallet address`.

### CUJ 4: Post-Broadcast Nostr Relay Failure

*   **Given**: The wallet owns a confirmed global First-is-Root Name-Token for `alice` needing a `dns-nostr` update, has spendable BTC, and the configured Nostr relay is unreachable or rejects the event.
*   **When**: The user runs `wallet dns-publish alice --zone-file zone.txt`.
*   **Then**: The Bitcoin self-update transaction is broadcast and persisted (Save #2), the Nostr publish fails, and the command exits non-zero with `UpdateBroadcastSucceededButNostrPublishFailed` printing the broadcast `bitcoin_txid` and `source_outpoint` to stderr and instructing the user to wait for 1 confirmation and re-run `wallet dns-publish` (which will then take the no-transaction fast path).

### CUJ 5: Ineligible Token States and Consensus Limits

*   **Given**: The wallet's token for `alice` is in one of the following states: (a) an unconfirmed (`Pending`) mint or name-only token, (b) a confirmed token with an unconfirmed pending spend in the mempool (including an in-flight self-update), (c) a confirmed non-root token, or (d) a confirmed root token whose preserved non-`dns-nostr` sections plus the canonical `dns-nostr` section exceed Bitcoin's `MAX_SCRIPT_SIZE` (`10,000` bytes) or `MAX_OPS_PER_SCRIPT` (`201` ops).
*   **When**: The user runs `wallet dns-publish alice --zone-file zone.txt`.
*   **Then**: The command fails before broadcasting Bitcoin or publishing to Nostr, returning `TokenPendingConfirmation` for (a), `TokenPendingSpend` for (b), `TokenNotGlobalRoot` for (c), or `InscriptionScript` for (d) without stripping non-`dns-nostr` sections.

--------------------------------------------------------------------------------

## Technical Plan (Architecture)

### Dependency Direction & Layer Placement

All changes preserve the Clean Architecture Dependency Rule (`CliController` -> `PublishDnsUsecase` -> `DnsNostrWallet` / `KeyDerivationPolicy` -> `dns_nostr_token` -> `name_token`):

*   **`name_token` (unchanged):** `NameToken::verify_update_transaction` already verifies arbitrary `expected: &Inscription` Same-Index Chain updates, and `Inscription::to_script_pubkey` already enforces `MAX_SCRIPT_SIZE = 10_000` bytes and `MAX_OPS_PER_SCRIPT = 201`.
*   **`dns_nostr_token` (domain library):** Owns section-preserving `dns-nostr` canonicalization via `DnsNostrToken::apply_to_inscription(&self, base: &Inscription) -> Inscription`, keeping `Self::PROTOCOL` (`b"dns-nostr"`) private to `dns_nostr_token`.
*   **`dns_nostr_wallet::domain`:**
    *   `KeyDerivationPolicy` gains `bitcoin_key(master_key, keychain, index)` so BIP 84 child-key derivation for hybrid signing lives in the policy rather than inline in `DnsNostrWallet`.
    *   `DnsNostrWallet` replaces error-driven `sign_dns_zone_event` with a pure domain classifier `prepare_dns_publish` returning `DnsPublishPlan` (`Ready` vs `NeedsTokenUpdate` carrying an opaque `PreparedTokenSelfUpdate`), and shares its Same-Index Chain update transaction pipeline between `token-send` and `dns-publish` self-updates.
*   **`dns_nostr_wallet::application`:** `PublishDnsUsecase` orchestrates the fast path (`Ready`) and the auto-update path (`NeedsTokenUpdate`), enforces side-effect ordering across Bitcoin RPC, SQLite Save #2, and Nostr relay publish, and returns `PublishDnsResult { nostr_event_id, bitcoin_txid }`.
*   **`dns_nostr_wallet::adapters`:** `CliController` maps `PublishDnsResult` to a private `DnsPublishOutputDto` serialized as compact single-line JSON (`serde_json::to_string`), matching `wallet token-list`.
*   **Persistence (unchanged):** The wallet stores BDK BIP 84 descriptor state and wallet-owned `name_token_outputs` in `wallet.sqlite`, while `name_token_service` maintains a local global Name-Token index in `name-tokens.sqlite` inside the wallet directory (independent of `dns_nostr_server`'s own `name-tokens.sqlite`). Both schemas remain untouched.

### End-to-End Execution Flow

```text
CliController::dns_publish(label, zone_file_path)
  │  reads & bounds-checks zone file (<= 32 KiB UTF-8)
  ▼
PublishDnsUsecase::execute(label, raw_zone_file)
  │
  ├─ 1. Validate Label::new & ZoneFile::parse (fail fast, 0 I/O)
  ├─ 2. repository.load() & check network match
  ├─ 3. blockchain.sync(&mut wallet, &name_token_service)
  ├─ 4. repository.save(&mut wallet)                              [Save #1]
  ├─ 5. global_root = name_token_service.get_name_token(label)
  ├─ 6. plan = wallet.prepare_dns_publish(&label, &zone_file, global_root.as_ref())?
  │       (checks global root ownership, pending spend, pre-signs Nostr kind-1 event in memory)
  │
  ├──▶ DnsPublishPlan::Ready { event }                            [No-Transaction Fast Path]
  │      ├─ (skips estimate_fee_rate, 0 BTC required, no Save #2)
  │      ├─ nostr_event_id = nostr_relay.publish_event(&event)?
  │      └─ Ok(PublishDnsResult { nostr_event_id, bitcoin_txid: None })
  │
  └──▶ DnsPublishPlan::NeedsTokenUpdate { event, update }         [update: PreparedTokenSelfUpdate]
         ├─ fee_rate = blockchain.estimate_fee_rate()?
         ├─ tx = wallet.build_and_sign_self_update_transaction(&update, fee_rate)?
         │         (Output 0 -> current_token_address(), shared Same-Index Chain update pipeline)
         ├─ source_outpoint = tx.input[0].previous_output
         ├─ bitcoin_txid = blockchain.broadcast(&tx)?
         ├─ wallet.record_broadcasted_transaction(tx, unix_timestamp_now())
         ├─ repository.save(&mut wallet)                          [Save #2]
         │    └─ Err(e) ─▶ BroadcastSucceededButPersistFailed { txid, source_outpoint, reason }
         │                 (aborts before Nostr publish so disk failure is never masked)
         ├─ nostr_event_id = nostr_relay.publish_event(&event)
         │    └─ Err(e) ─▶ UpdateBroadcastSucceededButNostrPublishFailed { txid, source_outpoint, error }
         └─ Ok(PublishDnsResult { nostr_event_id, bitcoin_txid: Some(bitcoin_txid) })
  │
  ▼
CliController serializes DnsPublishOutputDto:
  {"nostr_event_id":"<64-hex>","bitcoin_txid":"<64-hex>"|null}
```

### Component Design

#### 1. Section-Preserving Upsert (`dns_nostr_token`)

Add `DnsNostrToken::apply_to_inscription(&self, base: &Inscription) -> Inscription`:

*   Builds the canonical `b"dns-nostr"` `InscriptionSection` (`[self.nostr_pubkey.to_bytes()]`) and `label` from `self.label.as_bytes()`, sharing section construction with `DnsNostrToken::to_inscription`.
*   Iterates `base.sections` in order: non-`dns-nostr` sections are cloned in original relative order, the first `b"dns-nostr"` section is replaced in place, additional `b"dns-nostr"` sections are dropped, and if no `b"dns-nostr"` section existed, the canonical section is appended at the end.
*   `Inscription::parse_header` already discards extra pushes in the `"name"` header during parsing, so preservation operates at the parsed `InscriptionSection` level.
*   `DnsNostrToken::try_from_inscription` and `NameToken::protocol_args` inspect only the first `b"dns-nostr"` section. Therefore, when the first `b"dns-nostr"` section already decodes to `expected_pubkey`, the token is already authoritative for `dns_nostr_server` and `prepare_dns_publish` takes the no-transaction `Ready` fast path (leaving any duplicate trailing `dns-nostr` sections untouched).

#### 2. BIP 84 Key Derivation (`KeyDerivationPolicy`)

Add `KeyDerivationPolicy::bitcoin_key(master_key: &Xpriv, keychain: KeychainKind, index: u32) -> Result<Xpriv, KeyDerivationError>`:

*   Derives `m/84'/coin'/0'/{0,1}/index` (`0` for `External`, `1` for `Internal`; `coin` is `0` on `NetworkKind::Main`, `1` on `NetworkKind::Test`), rejecting hardened `index >= 2^31` with `KeyDerivationError::InvalidChildIndex(index)`.
*   Removes inline BIP 84 path construction from `DnsNostrWallet`'s hybrid signer.

#### 3. Domain Classification & Shared Update Pipeline (`DnsNostrWallet`)

*   **`PreparedTokenSelfUpdate`, `DnsPublishPlan`, and `prepare_dns_publish(&self, label: &Label, zone_file: &ZoneFile, global_root: Option<&NameToken>) -> Result<DnsPublishPlan, WalletError>`:**
    *   Replaces `sign_dns_zone_event`.
    *   `PreparedTokenSelfUpdate` is an opaque struct with private fields (`source: NameTokenOutput`, `target_inscription: Inscription`), mirroring `PreparedMint` so `NameTokenOutput` and `Inscription` stay encapsulated inside the wallet aggregate.
    *   Derives `nostr_keys = KeyDerivationPolicy::nostr_key(&self.master_key, label)?` and `expected_pubkey = nostr_keys.public_key()`.
    *   When `global_root` is `Some(root)`:
        1.  Verifies this wallet holds a `Confirmed` `NameTokenOutput` at `root.last_outpoint()`; if not (including when the wallet owns no token output for `label` at all), returns `WalletError::TokenNotGlobalRoot`.
        2.  Checks `self.pending_spend_txid(root_output.outpoint)`; if present, returns `WalletError::TokenPendingSpend`.
        3.  Pre-signs the Nostr kind-1 event in memory (`EventBuilder::text_note(zone_file.as_str()).sign_with_keys(&nostr_keys)`) so local signing errors never trigger Bitcoin fee estimation or broadcast.
        4.  Parses `root_output.inscription()`, returning `WalletError::UpdateLayout(UpdateTransactionError::MissingSourceInscription)` if `None`.
        5.  If `DnsNostrToken::try_from_inscription(&inscription)` succeeds with `token.nostr_pubkey == expected_pubkey`, returns `DnsPublishPlan::Ready { event }`.
        6.  Otherwise, computes `target_inscription = DnsNostrToken::new(label.clone(), expected_pubkey).apply_to_inscription(&inscription)` and returns `DnsPublishPlan::NeedsTokenUpdate { event, update: PreparedTokenSelfUpdate { source, target_inscription } }`.
    *   When `global_root` is `None`:
        *   Scans all wallet `token_outputs` whose `inscription.label` matches `label`, independent of whether a `dns-nostr` section is present.
        *   Returns errors in strict precedence: `GlobalTokenIndexInconsistent` (if a local `Confirmed` output exists despite `global_root == None`) -> `TokenPendingConfirmation` -> `TokenSpent` -> `TokenEvicted` -> `TokenNotFound`. This fixes unconfirmed name-only tokens so they return `TokenPendingConfirmation`.
*   **Shared Same-Index Chain Update Pipeline:**
    *   Both `build_and_sign_transfer_transaction` and new `build_and_sign_self_update_transaction(&mut self, prepared: &PreparedTokenSelfUpdate, fee_rate: FeeRate) -> Result<Transaction, WalletError>` delegate to a shared internal Same-Index Chain update pipeline.
    *   The pipeline serializes `expected_inscription.to_script_pubkey(&destination.script_pubkey())?` (failing with `WalletError::InscriptionScript` if Bitcoin's `MAX_SCRIPT_SIZE = 10_000` bytes or `MAX_OPS_PER_SCRIPT = 201` ops is exceeded, without stripping non-`dns-nostr` sections), sets Output 0 value to `minimal_non_dust()`, builds the PSBT, verifies via `NameToken::verify_update_transaction`, asserts Output 0 script and dust value match, and hybrid-signs Input 0 (Name-Token P2PKH) and Inputs `1..N` (BIP 84 via `KeyDerivationPolicy::bitcoin_key`).
    *   **Dust-deficit funding invariant:** Unlike `wallet token-send` (which strips sections so `output_0_value <= source.txout.value`), `dns-publish` self-updates add a `dns-nostr` section, making `output_0_value > source.txout.value` the common case for transferred tokens. The shared update PSBT builder handles this without unsigned underflow: when `source.txout.value < output_0_value + fee_1_1`, it bypasses the 0-BDK-input branch and selects BIP 84 UTXOs until `total_in >= output_0_value + fee` (covering both `output_0_value - source.txout.value` and the transaction fee).
    *   `build_and_sign_self_update_transaction` locks Output 0 to `self.current_token_address()?` (the next unused Name-Token P2PKH address at `next_token_derivation_index`) without advancing `next_token_derivation_index`.

#### 4. Persistence Model

*   After `blockchain.broadcast(&tx)` succeeds, `PublishDnsUsecase` calls `wallet.record_broadcasted_transaction(tx, seen_at)` and performs Save #2 — matching `SendTokenUsecase`.
*   `next_token_derivation_index` is **not** incremented on broadcast and no `Pending` `NameTokenOutput` row is inserted into `name_token_outputs`. Locking Output 0 to `current_token_address()` avoids reusing the source UTXO's P2PKH pubkey; once the self-update confirms in a block, `discover_block_token_outputs` discovers Output 0 via `TokenScriptLookahead` (the lookahead window of derived Name-Token P2PKH scripts starting at `next_token_derivation_index`), advances `next_token_derivation_index`, and `mark_block_spent_token_outputs` marks `source` as `Spent`.
*   For standard dust-funded Token UTXOs (1+ BIP 84 fee inputs) and heavily over-funded Token UTXOs (BIP 84 internal change output), at least one input or output script belongs to BDK's BIP 84 descriptors. `bdk_wallet` stores the unconfirmed transaction as relevant, so `pending_spend_txid(source.outpoint)` returns `Some(txid)` (blocking retries with `TokenPendingSpend`), `active_tokens()` hides `source` until 1 confirmation, and `unconfirmed_txids()` polls Bitcoin Core for mempool eviction.

#### 5. Error Model & CLI Output Contract

*   **Removed dead variants:** Remove `TokenMissingDnsNostrSection` and `TokenPubkeyMismatch` from both `WalletError` and `PublishDnsUsecaseError`.
*   **New `PublishDnsUsecaseError` variants:**
    *   `InsufficientFunds { needed: Amount, available: Amount, immature: Amount }`: Display states that an on-chain Bitcoin self-update is required to bind this wallet's Nostr public key to the Name-Token and instructs the user to fund the wallet via `wallet address`.
    *   `InscriptionScript(InscriptionScriptError)`: Display reports that preserving existing inscription sections while adding or updating `dns-nostr` exceeds Bitcoin script consensus limits.
    *   `BroadcastSucceededButPersistFailed { txid: Txid, source_outpoint: OutPoint, reason: String }`: Returned if Save #2 fails after broadcast; aborts before Nostr publish, prints `txid` and `source_outpoint`, and warns not to retry until confirmed.
    *   `UpdateBroadcastSucceededButNostrPublishFailed { txid: Txid, source_outpoint: OutPoint, error: NostrRelayError }`: Returned if Nostr relay publish fails after Bitcoin broadcast and Save #2; prints `txid`, `source_outpoint`, and the relay error, and instructs the user to wait for 1 confirmation and re-run `wallet dns-publish` (which will then take the no-transaction fast path).
*   **Updated `TokenEvicted` wording:** Update `WalletError::TokenEvicted`, `PublishDnsUsecaseError::TokenEvicted`, and `SendTokenUsecaseError::TokenEvicted` Display strings from `"mint transaction ..."` to `"unconfirmed token transaction ..."` so evicted transactions are not mislabeled as mints.
*   **CLI stdout contract (`CliController`):** `PublishDnsUsecase::execute` returns `PublishDnsResult { nostr_event_id: EventId, bitcoin_txid: Option<Txid> }`. `CliController::dns_publish` maps it to a private `DnsPublishOutputDto` and prints compact single-line JSON via `serde_json::to_string`:
    *   No-transaction fast path: `{"nostr_event_id":"<64-hex>","bitcoin_txid":null}`
    *   Auto-update path: `{"nostr_event_id":"<64-hex>","bitcoin_txid":"<64-hex>"}`
*   **CLI help text:** Update `WalletCommand::TokenSend` (remove stale `"until token-update is implemented"` text) and `WalletCommand::DnsPublish` (document automatic BTC spending on self-update, non-`dns-nostr` section preservation, 1-confirmation propagation delay before `dns_nostr_server` serves the updated binding, and compact JSON stdout format).

--------------------------------------------------------------------------------

## Alternatives Considered

### Alternative A: Separate `wallet token-update` Subcommand

*   **Pros:** Keeps `wallet dns-publish` read-only on Bitcoin (zero BTC spending) and gives users an explicit command for mutating inscription sections.
*   **Cons:** Expands the CLI surface area, adds another command users must learn and remember to run after receiving a transferred Name-Token, and turns a single user intent ("publish DNS records for my token") into a two-command workflow.
*   **Reason for Rejection:** Keeping the post-transfer workflow a single command minimizes CLI surface area and removes a mandatory manual step before DNS publishing works.

### Alternative B: Opt-In Flag (`--update-token`) or Interactive Confirmation Prompt

*   **Pros:** Prevents accidental BTC fee spending during `wallet dns-publish` by requiring explicit user confirmation or an opt-in flag.
*   **Cons:** Adds interactive TTY/flag complexity inconsistent with `wallet token-mint` and `wallet token-send` (both of which spend BTC automatically without prompts or flags), and forces scripting callers to pass extra flags.
*   **Reason for Rejection:** Automatic BTC spending without prompts or opt-in flags preserves CLI consistency with `wallet token-mint` and `wallet token-send` and keeps non-interactive scripting uniform.

### Alternative C: Stripping All Non-`dns-nostr` Inscription Sections on Self-Update

*   **Pros:** Minimizes Output 0 script size, dust amount, and transaction fees, and avoids hitting Bitcoin script consensus limits (`MAX_SCRIPT_SIZE`, `MAX_OPS_PER_SCRIPT`) on tokens carrying many third-party sections.
*   **Cons:** Permanently destroys unrelated protocol sections attached to a multi-protocol Name-Token whenever the owner publishes DNS records.
*   **Reason for Rejection:** Data loss on unrelated protocol sections breaks multi-protocol Name-Token interoperability; `dns-publish` must scope its mutation strictly to the `dns-nostr` section.

### Alternative D: Deferring Nostr Publish Until the Bitcoin Self-Update Confirms

*   **Pros:** Guarantees the Nostr relay only receives a zone event after the on-chain `dns-nostr` binding is already confirmed, avoiding orphan Nostr events if the Bitcoin transaction is evicted.
*   **Cons:** Forces the user to wait for 1 Bitcoin block confirmation and run `wallet dns-publish` a second time before DNS resolution can activate.
*   **Reason for Rejection:** Signing and publishing the Nostr zone event in the same invocation allows DNS resolution to activate automatically once 1 Bitcoin block confirms without a second user action.

### Alternative E: Publishing to Nostr First, Then Broadcasting Bitcoin

*   **Pros:** Avoids spending BTC fees if the Nostr relay is unreachable or rejects the zone event.
*   **Cons:** Leaves a signed zone event published on the Nostr relay even if Bitcoin fee estimation, coin selection (`InsufficientFunds`), or RPC broadcast fails.
*   **Reason for Rejection:** Broadcasting Bitcoin before publishing to Nostr ensures local funding and RPC errors never publish orphan zone events. If the relay fails after broadcast, the on-chain binding still succeeds and `UpdateBroadcastSucceededButNostrPublishFailed` surfaces `bitcoin_txid` so the user can re-run `wallet dns-publish` on the no-transaction fast path after 1 confirmation.

### Alternative F: Advancing `next_token_derivation_index` and Staging a `Pending` `NameTokenOutput` on Broadcast

*   **Pros:** Matches `PreparedMint` / `record_broadcasted_mint`, keeps the token visible as `Pending` in `wallet token-list` while unconfirmed, and prevents `wallet token-address` or `wallet token-mint` from reusing `next_token_derivation_index` during the unconfirmed window.
*   **Cons:** Introduces a second local persistence state machine for self-updates (including eviction rollback for a pending update output) that diverges from `SendTokenUsecase`'s simpler `record_broadcasted_transaction` model.
*   **Reason for Rejection:** Reusing `SendTokenUsecase`'s `record_broadcasted_transaction` model avoids adding a second pending-output state machine and eviction rollback path, relying instead on confirmed-block discovery (`discover_block_token_outputs`).

### Alternative G: Keeping Bare Hex `nostr_event_id` on Stdout and Printing `bitcoin_txid` to Stderr

*   **Pros:** Preserves backward compatibility with existing scripts that parse `wallet dns-publish` stdout as a bare 64-character hex string.
*   **Cons:** Forces callers to parse unstructured stderr text to discover whether a Bitcoin transaction was broadcast and what its `txid` is, breaking stdout/stderr separation.
*   **Reason for Rejection:** Emitting compact single-line JSON `{"nostr_event_id":"<64-hex>","bitcoin_txid":"<64-hex>"|null}` on stdout provides machine-readable output consistent with `wallet token-list` while reserving stderr for errors.

--------------------------------------------------------------------------------

## Risks & Mitigations

*   **Untrusted foreign-section fee & dust griefing:** Because `wallet dns-publish` automatically spends BTC with no prompt or fee cap while preserving up to `10,000` bytes of non-`dns-nostr` sections, an attacker could transfer a token padded with ~9.9 KB of junk sections to trigger elevated transaction weight fees and `minimal_non_dust()` output value. **Mitigation:** Pre-mainnet regtest scope only; `InsufficientFunds` and CLI help text make BTC spending explicit, and an absolute satoshi fee cap is tracked in `## Future Improvements` before mainnet usage.
*   **Bitcoin Core mempool standardness vs. consensus limits:** `Inscription::to_script_pubkey` enforces Bitcoin consensus limits (`MAX_SCRIPT_SIZE = 10_000` bytes, `MAX_OPS_PER_SCRIPT = 201` ops), whereas standard Bitcoin nodes enforce stricter mempool policy limits on bare scripts and transaction weight. **Mitigation:** Regtest environments run with non-standard transactions accepted; on stricter nodes, mempool policy rejections surface directly from `blockchain.broadcast(&tx)` as an RPC error before Save #2 or Nostr publish.
*   **Orphan Nostr events & ambiguous broadcast timeouts:** Publishing the Nostr event before 1 Bitcoin confirmation leaves an orphan zone event on the relay if the Bitcoin transaction is evicted or reorged out. Likewise, an RPC timeout during `blockchain.broadcast(&tx)` can leave the transaction in the mempool without Save #2 running. **Mitigation:** Orphan Nostr events are harmless (no on-chain token points to the event until confirmation); on broadcast timeout, the next wallet sync discovers the confirmed output via `TokenScriptLookahead` once mined.
*   **Verified 0-BDK-input / 0-change edge case:** Because BDK only indexes BIP 84 descriptor scripts, if `source.txout.value` falls inside the narrow over-funded band `output_0_value + fee_1_1 <= source.txout.value < output_0_value + fee_1_2 + change_dust` (where `fee_1_1` is the 1-input/1-output fee and `fee_1_2` is the 1-input/2-output fee; ~340 sats wide at 1 sat/vB), the self-update transaction has zero BIP 84 inputs and zero BIP 84 change outputs. BDK ignores the unconfirmed transaction, so `pending_spend_txid` returns `None` and `unconfirmed_txids()` omits it until confirmation. If the user retries before confirmation, under Bitcoin Core 28+ (`mempoolfullrbf=1` enabled by default), the retry either fails RPC broadcast as a conflicting double-spend or replaces the first transaction via RBF if the new fee rate qualifies (invalidating the earlier `bitcoin_txid`). **Mitigation:** Matches `SendTokenUsecase`'s existing behavior; once mined, `discover_block_token_outputs` and `mark_block_spent_token_outputs` reconcile both outputs normally.
*   **Concurrent `next_token_derivation_index` reuse:** Running `wallet token-address` or `wallet token-mint` while a self-update is unconfirmed reuses the unadvanced `next_token_derivation_index`, causing P2PKH pubkey reuse across those outputs. **Mitigation:** `discover_block_token_outputs` tracks all confirmed outputs at the reused index with no fund loss; users avoiding pubkey reuse should wait 1 confirmation before minting or generating a new token receive address.

## Non-Functional Requirements

*   **Security & Privacy:** Master keys (`Xpriv`), derived BIP 84 private keys, Name-Token UTXO private keys, and Nostr secret keys remain inside `DnsNostrWallet` and `KeyDerivationPolicy` and are never logged, serialized to JSON, or included in error messages. Pre-signing the Nostr event in memory before Bitcoin broadcast ensures local key or signing failures never spend BTC.
*   **Rollout & Backward Compatibility:** Changing `wallet dns-publish` stdout from bare 64-char hex to compact JSON `{"nostr_event_id":"<64-hex>","bitcoin_txid":"<64-hex>"|null}` is a breaking CLI output change. All in-repo unit tests, E2E suites, and documentation are updated in the same change. SQLite schemas (`wallet.sqlite`, `name-tokens.sqlite`) are unchanged, so existing wallets upgrade without migration.

## Future Improvements

*   **Mainnet Fee Cap Policy:** Before mainnet usage, add both a maximum sat/vB ceiling (to bound fee-rate spikes) and an absolute satoshi total-fee cap (to bound total cost from large preserved non-`dns-nostr` sections) in `RpcBlockchainAdapter::estimate_fee_rate` and wallet transaction builders.
*   **Unconfirmed Self-Update Chaining:** If users frequently need to re-publish DNS records before a self-update confirms, allow publishing additional Nostr events against the pre-derived `expected_pubkey` while the self-update is still in the mempool.

--------------------------------------------------------------------------------

## Detailed Implementation Plan

### Phase 1: Domain Library & Key Derivation

#### 1. `dns_nostr_token/src/dns_nostr_token.rs` (Modify)

*   **Type / Scope**: Domain Library (`dns_nostr_token`) + Co-located Unit Tests
*   **Proposed Changes**:
    *   Extract a private helper on `DnsNostrToken` to build the canonical `b"dns-nostr"` `InscriptionSection` (`[self.nostr_pubkey.to_bytes()]`), shared by both `to_inscription` and `apply_to_inscription`.
    *   Add `pub fn apply_to_inscription(&self, base: &Inscription) -> Inscription` implementing the section-preserving upsert rules in Component Design §1.
    *   Add unit tests in `test_dns_nostr_token` covering: empty sections (appends), non-`dns-nostr` sections only (preserves order + appends), existing `dns-nostr` between non-`dns-nostr` sections (replaces in place), malformed `dns-nostr` section (empty args / wrong length), and duplicate `dns-nostr` sections (replaces first in place and drops duplicates).

#### 2. `dns_nostr_wallet/src/domain/key_derivation_policy.rs` (Modify)

*   **Type / Scope**: Domain Policy (`dns_nostr_wallet`) + Co-located Unit Tests
*   **Proposed Changes**:
    *   Add `pub fn bitcoin_key(master_key: &Xpriv, keychain: KeychainKind, index: u32) -> Result<Xpriv, KeyDerivationError>` deriving `m/84'/coin'/0'/{0,1}/index` and rejecting hardened indices (`>= 2^31`) with `KeyDerivationError::InvalidChildIndex(index)`.
    *   Add unit tests in `test_key_derivation_policy` verifying mainnet/regtest external and internal derived keys match BDK's BIP 84 descriptor addresses and hardened indices fail.

*   **Phase 1 Checkpoint**: `just check && just test` must pass with zero warnings.

---

### Phase 2: Wallet Aggregate, Use Cases & CLI

> **Module Re-exports Note:** `dns_nostr_wallet/src/domain/mod.rs`, `dns_nostr_wallet/src/application/mod.rs`, and `dns_nostr_wallet/src/lib.rs` only declare `pub mod ...;` with no type re-exports, so no changes to those files are needed.

#### 3. `dns_nostr_wallet/src/domain/dns_nostr_wallet.rs` (Modify)

*   **Type / Scope**: Domain Aggregate Root (`dns_nostr_wallet`) + Co-located Unit Tests
*   **Proposed Changes**:
    *   Remove dead `WalletError::TokenMissingDnsNostrSection` and `WalletError::TokenPubkeyMismatch` variants and their `Display` arms. (`WalletError::InscriptionScript(InscriptionScriptError)` and its `From` impl already exist.)
    *   Update `WalletError::TokenEvicted` `Display` text to `"unconfirmed token transaction for label ... was evicted from the mempool"` instead of `"mint transaction ..."`.
    *   Define `#[derive(Debug, Clone)] pub struct PreparedTokenSelfUpdate { source: NameTokenOutput, target_inscription: Inscription }` (private fields) and `#[derive(Debug, Clone)] pub enum DnsPublishPlan { Ready { event: nostr_sdk::Event }, NeedsTokenUpdate { event: nostr_sdk::Event, update: PreparedTokenSelfUpdate } }`.
    *   Replace `sign_dns_zone_event` with `pub fn prepare_dns_publish(&self, label: &Label, zone_file: &ZoneFile, global_root: Option<&NameToken>) -> Result<DnsPublishPlan, WalletError>` per Component Design §3 (returning `WalletError::UpdateLayout(UpdateTransactionError::MissingSourceInscription)` if `root_output.inscription()` is `None`, and returning `GlobalTokenIndexInconsistent -> TokenPendingConfirmation -> TokenSpent -> TokenEvicted -> TokenNotFound` when `global_root` is `None`).
    *   Rename `build_transfer_psbt` -> `build_update_psbt` and `hybrid_sign_transfer_psbt` -> `hybrid_sign_update_psbt` (delegating BIP 84 key derivation to `KeyDerivationPolicy::bitcoin_key`), and extract private `build_and_sign_update_transaction(&mut self, source, destination, expected_inscription, fee_rate) -> Result<Transaction, WalletError>`.
    *   Update `build_and_sign_transfer_transaction` to delegate to `build_and_sign_update_transaction`.
    *   Add `pub fn build_and_sign_self_update_transaction(&mut self, prepared: &PreparedTokenSelfUpdate, fee_rate: FeeRate) -> Result<Transaction, WalletError>` locking Output 0 to `self.current_token_address()?` without advancing `next_token_derivation_index` and delegating to `build_and_sign_update_transaction`.
    *   Update existing `sign_dns_zone_event_*` unit tests and add tests in `test_dns_nostr_wallet` for: `prepare_dns_publish` returning `Ready` vs `NeedsTokenUpdate` (missing, malformed, foreign pubkey, duplicate `dns-nostr` with matching first section -> `Ready`, duplicate `dns-nostr` with foreign first section -> `NeedsTokenUpdate`), pending name-only token returning `TokenPendingConfirmation`, `build_and_sign_self_update_transaction` preserving non-`dns-nostr` sections + funding `output_0_value > source.txout.value` + verifying Same-Index Chain + keeping `next_token_derivation_index` unchanged + failing on `InscriptionScriptError` consensus ceilings.

#### 4. `dns_nostr_wallet/src/application/publish_dns_usecase.rs` (Modify)

*   **Type / Scope**: Application Use Case (`dns_nostr_wallet`) + Co-located Unit Tests
*   **Proposed Changes**:
    *   Define `#[derive(Debug, Clone, PartialEq, Eq)] pub struct PublishDnsResult { pub nostr_event_id: EventId, pub bitcoin_txid: Option<Txid> }`.
    *   Remove `TokenMissingDnsNostrSection` and `TokenPubkeyMismatch` from `PublishDnsUsecaseError`.
    *   Add `InsufficientFunds { needed: Amount, available: Amount, immature: Amount }`, `InscriptionScript(InscriptionScriptError)`, `BroadcastSucceededButPersistFailed { txid: Txid, source_outpoint: OutPoint, reason: String }`, and `UpdateBroadcastSucceededButNostrPublishFailed { txid: Txid, source_outpoint: OutPoint, error: NostrRelayError }` to `PublishDnsUsecaseError` with `Display` messages stating the broadcast `txid`, `source_outpoint`, or required recovery/funding action (and update `TokenEvicted` wording).
    *   Update private `Self::map_wallet_error(&label, error)` to remove the deleted arms, add explicit mappings for `WalletError::InsufficientFunds` and `WalletError::InscriptionScript` (retaining `PublishDnsUsecaseError::Wallet(other.to_string())` as the catch-all), and route errors from both `prepare_dns_publish` and `build_and_sign_self_update_transaction` through `Self::map_wallet_error`.
    *   Update `PublishDnsUsecase::execute(&self, label: &str, raw_zone_file: &str) -> Result<PublishDnsResult, PublishDnsUsecaseError>` per the End-to-End Execution Flow, reading `source_outpoint` from `tx.input[0].previous_output`.
    *   Extend `test_publish_dns_usecase::CountingRepository` with `failing_save_on` (matching `test_send_token_usecase::CountingRepository`).
    *   Update existing unit tests and add tests in `test_publish_dns_usecase` covering: no-transaction fast path (`estimate_fee_rate_calls() == 0`, `save_calls() == 1`, `bitcoin_txid == None`, 0 BTC), auto-update success path (`save_calls() == 2`, `broadcast_calls() == 1`, `bitcoin_txid == Some(txid)`, `next_token_derivation_index` unchanged, no `Pending` `NameTokenOutput` inserted, retry blocked with `TokenPendingSpend`), `InsufficientFunds`, `InscriptionScript`, Save #2 failure (`BroadcastSucceededButPersistFailed`, relay not called), and Nostr failure after broadcast (`UpdateBroadcastSucceededButNostrPublishFailed` carrying `txid` and `source_outpoint`).

#### 5. `dns_nostr_wallet/src/application/send_token_usecase.rs` (Modify)

*   **Type / Scope**: Application Use Case (`dns_nostr_wallet`)
*   **Proposed Changes**:
    *   Update `SendTokenUsecaseError::TokenEvicted` `Display` text from `"mint transaction ..."` to `"unconfirmed token transaction ..."` for consistency with `WalletError` and `PublishDnsUsecaseError`.

#### 6. `dns_nostr_wallet/src/adapters/cli_controller.rs` (Modify)

*   **Type / Scope**: CLI Adapter (`dns_nostr_wallet`) + Co-located Unit Tests
*   **Proposed Changes**:
    *   Update `WalletCommand::TokenSend` doc comment to remove the stale `"until token-update is implemented"` note and point recipients to `wallet dns-publish`.
    *   Update `WalletCommand::DnsPublish` doc comment to explain automatic BTC fee spending when repairing `dns-nostr`, preservation of non-`dns-nostr` sections, 1-confirmation propagation delay, and compact JSON stdout format.
    *   Add private `#[derive(Serialize)] struct DnsPublishOutputDto { nostr_event_id: String, bitcoin_txid: Option<String> }` and serialize `PublishDnsResult` in `CliController::dns_publish` via `serde_json::to_string`.
    *   Rename `dns_publish_prints_bare_64_char_lowercase_hex_event_id` in `test_cli_controller` to `dns_publish_prints_compact_json_for_fast_path_and_auto_update` and assert compact single-line JSON for both no-transaction fast-path (`"bitcoin_txid":null`) and auto-update (`"bitcoin_txid":"<64-hex>"`) executions.

*   **Phase 2 Checkpoint**: `just check && just test` must pass with zero warnings.

---

### Phase 3: End-to-End Suites

> **Existing `dns_publish_e2e` Scenarios Note:** Both existing files in `end_to_end/src/dns_nostr_wallet_e2e/dns_publish_e2e/` (`rejects_invalid_inputs_and_unowned_or_pending_tokens.rs` and `rejects_unreachable_relay.rs`) only assert failure stderr strings and do not parse stdout or assert removed error variants, so neither requires modification.

#### 7. `end_to_end/src/wallet_server_e2e/mint_publish_and_resolve_dns.rs` (Modify)

*   **Type / Scope**: Cross-Binary E2E Test
*   **Proposed Changes**:
    *   Parse `wallet dns-publish` stdout as compact JSON, assert `nostr_event_id` is 64-char lowercase hex and `bitcoin_txid` is `null` (no-transaction fast path after `token-mint`).

#### 8. `end_to_end/src/wallet_server_e2e/import_recovers_token_and_updates_dns.rs` (Modify)

*   **Type / Scope**: Cross-Binary E2E Test
*   **Proposed Changes**:
    *   Parse both `wallet dns-publish` stdout outputs as compact JSON, assert distinct 64-char lowercase hex `nostr_event_id` values and `bitcoin_txid == null`.

#### 9. `end_to_end/src/wallet_server_e2e/transfer_auto_updates_and_resolves_dns.rs` (Create) & `end_to_end/src/wallet_server_e2e/mod.rs` (Modify)

*   **Type / Scope**: Cross-Binary E2E Test
*   **Proposed Changes**:
    *   Create and register a new E2E scenario verifying the full transfer -> auto-update -> resolve lifecycle: Wallet A mints and publishes v1; Wallet A transfers to Wallet B via `token-send` -> `NXDOMAIN`; Wallet B (0 BTC) fails `dns-publish` with `insufficient funds`; fund Wallet B -> `dns-publish` succeeds returning JSON with non-null `bitcoin_txid` and `nostr_event_id`; pre-confirmation `dns-publish` fails with pending spend and DNS still returns `NXDOMAIN`; mine 1 block -> `dns_nostr_server` resolves Wallet B's v2 zone, `wallet token-list` shows the updated `nostr_pubkey` and `"validity":"valid"`, and a subsequent `dns-publish` takes the no-transaction fast path (`bitcoin_txid: null`).

#### 10. `end_to_end/src/dns_nostr_wallet_e2e/token_list_e2e/tracks_generic_name_only_tokens_and_rejects_mint_and_publish.rs` (Delete) -> `tracks_generic_name_only_tokens_and_auto_updates_on_publish.rs` (Create) & `end_to_end/src/dns_nostr_wallet_e2e/token_list_e2e/mod.rs` (Modify)

*   **Type / Scope**: Wallet E2E Test
*   **Proposed Changes**:
    *   Update step 3 (previously asserting `dns-publish` fails with `does not contain a valid dns-nostr section` on a funded confirmed name-only root) to assert `dns-publish` succeeds with non-null `bitcoin_txid`, mines 1 block, and confirms `wallet token-list` now reports the wallet's derived `nostr_pubkey` on the updated confirmed output. Rename file and registration in `mod.rs` to match the new behavior.

#### 11. `end_to_end/src/dns_nostr_wallet_e2e/dns_publish_e2e/auto_updates_multi_section_and_reports_relay_failure.rs` (Create) & `end_to_end/src/dns_nostr_wallet_e2e/dns_publish_e2e/mod.rs` (Modify)

*   **Type / Scope**: Wallet E2E Test
*   **Proposed Changes**:
    *   Create and register a wallet E2E scenario covering: (a) auto-updating a confirmed token carrying both a foreign `dns-nostr` pubkey and an unrelated `b"other-proto"` section, inspecting the mined transaction's Output 0 inscription via `getrawtransaction` to confirm `b"other-proto"` is preserved and `dns-nostr` carries this wallet's pubkey; (b) triggering auto-update against a deterministic unreachable relay URL (binding and dropping a `TcpListener` on `127.0.0.1:0` to obtain a closed local port), verifying stderr contains the broadcast `bitcoin_txid` and recovery instructions, mining 1 block, and verifying a re-run against the live relay succeeds on the no-transaction fast path (`bitcoin_txid: null`).

*   **Phase 3 Checkpoint**: `just test-e2e` must pass all `dns_nostr_server_e2e`, `dns_nostr_wallet_e2e`, and `wallet_server_e2e` scenarios against live regtest `bitcoind`, `nostr-rs-relay`, and `dns_nostr_server`.

---

### Phase 4: Documentation & Directory Contracts

#### 12. Documentation & Directory Contracts (Modify)

*   **Files**:
    *   `docs/domain.md`: Update `DnsNostrToken` (add `apply_to_inscription`), `KeyDerivationPolicy` (add `bitcoin_key`), and `DnsNostrWallet` (replace `sign_dns_zone_event` with `prepare_dns_publish` / `DnsPublishPlan` / `PreparedTokenSelfUpdate` and `build_and_sign_self_update_transaction`; remove `TokenMissingDnsNostrSection`).
    *   `AGENTS.md` and `README.md`: Update `wallet dns-publish` descriptions (auto-updating `dns-nostr` while preserving non-`dns-nostr` sections, compact JSON stdout) and update `README.md`'s `(planned)` feature list to reflect implemented transfer and auto-update behavior.
    *   `dns_nostr_token/README.md` and `dns_nostr_token/src/README.md`: Document `DnsNostrToken::apply_to_inscription`.
    *   `dns_nostr_wallet/README.md`, `dns_nostr_wallet/src/README.md`, `dns_nostr_wallet/src/domain/README.md`, `dns_nostr_wallet/src/application/README.md`, `dns_nostr_wallet/src/adapters/README.md`: Update public symbols, invariants, side effects, and CLI JSON output contracts.
    *   `end_to_end/src/dns_nostr_wallet_e2e/README.md` (including updating the scenario count on line 7) and `end_to_end/src/wallet_server_e2e/README.md`: Register the updated and new E2E scenarios.

*   **Phase 4 Checkpoint**: `just check` must pass with zero warnings.

### Verification Plan

*   **Static Analysis & Compilation**: `just check` (`cargo check --workspace --all-targets` with `-D warnings`) must pass with zero warnings.
*   **Offline Unit Tests**: `just test` (`cargo test --workspace`) must pass all existing and added unit tests across `name_token`, `dns_nostr_token`, `dns_nostr_server`, and `dns_nostr_wallet`.
*   **Full-Stack E2E Suite**: `just test-e2e` must pass all `dns_nostr_server_e2e`, `dns_nostr_wallet_e2e`, and `wallet_server_e2e` scenarios against live regtest `bitcoind`, `nostr-rs-relay`, and `dns_nostr_server`.

--------------------------------------------------------------------------------

*Drafted with EGM*
