# DNS-Nostr Token Minting and Domain Transaction Modeling (Issue #36)

- **Author:** Luigi Minardi
- **Status:** Implemented
- **Date:** 2026-11-28

---

## Overview

In the **Name-Token** protocol (defined in [`docs/domain.md`](../domain.md)), a unique name is represented on Bitcoin by a **Token UTXO** whose `scriptPubKey` embeds an `OP_FALSE OP_IF … OP_ENDIF` inscription ahead of a spendable locking script. State transitions follow the **Same-Index Chain** rule (input `k` continues to output `k` to update a token, or revokes it if output `k` carries no matching inscription), and global ownership follows **First-is-Root** (the earliest confirmed non-revoked mint for a label is authoritative). A **DNS-Nostr Token** attaches a `"dns-nostr"` section mapping a DNS label to a 32-byte Nostr public key so `dns_nostr_server` can resolve `<label>.nostr.dns.name.`. Unlike Token UTXOs, **Standard UTXOs** are ordinary BIP 84 SegWit outputs used to fund fees and transfers.

`name_token` and `dns_nostr_token` currently only parse inscriptions from confirmed outputs (`Inscription::from_txout`) and process Same-Index Chain transitions (`NameToken::process_same_index_chain`). Neither crate can serialize an inscription onto a locking script or verify a mint transaction's Same-Index Chain layout, forcing test helpers such as `end_to_end/src/dns_nostr_server_e2e/utils/token_tx.rs` to assemble raw opcodes manually. Meanwhile, `dns_nostr_wallet` supports BIP 39 seed creation/import, BIP 84 Standard UTXO sync, balance queries, and Bitcoin transfers, but cannot mint a DNS-Nostr Token or persist Token UTXOs.

This design adds `<= 520`-byte script-push enforcement (`ScriptPush`), `<inscription> <locking_script>` script assembly with Bitcoin consensus spendability checks, and post-selection Same-Index Chain mint layout verification to `name_token` and `dns_nostr_token`. Locking-script choice, dust sizing, coin selection, fee estimation, change calculation, and signing remain outside those protocol crates. On top of those domain APIs, it adds `MintTokenUsecase` and `dns_nostr_wallet wallet token mint <label>` (`just wallet token mint <label>`). The wallet derives the label's SLIP-0044 (`1237'`) Nostr public key and next `m/44'/coin'/0'/0x6E616D65/i` P2PKH locking key (`0x6E616D65` = ASCII `"name"`), builds and signs the mint transaction with `bdk_wallet` (`TxOrdering::Untouched`), broadcasts it to regtest (`-acceptnonstdtxn=1`), atomically persists BDK `ChangeSet`, `next_token_derivation_index`, and the minted `DnsNostrTokenOutput` row in `wallet.sqlite`, tracks confirmation and reorg/eviction status during sync, and prints only the bare `<txid>`.

## The Problem

1. **Read-only domain crates force raw opcode assembly:** `name_token` and `dns_nostr_token` read inscriptions from `TxOut`, but expose no way to serialize an inscription onto a locking script or verify a mint transaction's Same-Index Chain layout. Existing test builders (`token_tx.rs` and `name_token` unit tests) hand-assemble raw opcodes, and `dns_nostr_wallet` would otherwise have to duplicate that logic.
2. **Unchecked script serialization produces unspendable or unparseable UTXOs:**
   - **Consensus limits:** Bitcoin consensus does not execute `scriptPubKey` at mint time, but enforces `MAX_SCRIPT_ELEMENT_SIZE` (`520` bytes), `MAX_SCRIPT_SIZE` (`10,000` bytes), and `MAX_OPS_PER_SCRIPT` (`201` non-push opcodes) even inside unexecuted `OP_FALSE OP_IF … OP_ENDIF` branches when the UTXO is spent. Exceeding those limits creates a permanently unspendable UTXO.
   - **Unsafe locking scripts:** Prepending `OP_FALSE OP_IF … OP_ENDIF` to an empty script, a SegWit witness program (BIP 141 / BIP 341), or a P2SH script (BIP 16) disables witness or redeem-script validation and creates an anyone-can-spend or signatureless legacy output.
   - **Push-opcode round-trip symmetry:** `Inscription::from_txout` accepts only `Instruction::PushBytes` for labels, protocols, and arguments. Encoding 1-byte payloads (`0x01..=0x10`, `0x81`) as minimal numeric opcodes (`OP_PUSHNUM_*` / `OP_1NEGATE`) breaks parsing; serialization must always emit explicit data pushes (`ScriptBuf::push_slice`) so every valid payload length (`0..=520` bytes), including all 1-byte values, round-trips through `Inscription::from_txout`.
3. **No wallet minting flow, dust policy, or Token UTXO persistence:**
   - `KeyDerivationPolicy` (see [`dns_nostr_wallet_rearchitecture.md`](./dns_nostr_wallet_rearchitecture.md)) already defines `name_token_utxo_key` (`m/44'/coin'/0'/0x6E616D65/i`) and `nostr_key` (`m/44'/1237'/0'/0x6E616D65/hash31(label)` where `hash31` is the 31-bit non-hardened hash of the label), but `dns_nostr_wallet` has no command to mint a token, no Token UTXO table, and no persisted monotonic index `i`.
   - Because the Name-Token protocol does not prescribe a locking script or dust value, the wallet must lock `output[0]` with P2PKH and fund it at `ScriptBuf::minimal_non_dust()` (`708–894 sats` for 1–63 byte DNS labels, rather than a hardcoded `546 sats` that Bitcoin Core rejects as dust).
   - BDK's `bdk_anchors` confirmation table drops transaction `blockindex` (the transaction's position inside a block), so the wallet must record `(block_height, block_hash, blockindex)` on confirmed Token UTXOs for future `name_token::Position` construction.
4. **Transaction ordering, duplicate-mint, and eviction hazards:**
   - `bdk_wallet::TxBuilder` defaults to `TxOrdering::Shuffle`, which can move the token inscription off `output[0]`. In addition, BDK omits a change output when selected inputs match `token_value + fee` within its change dust threshold, so mint layout verification must allow both 1-output (no change) and multi-output transactions rather than assuming `outputs.len() == 2`.
   - Minting a `<label>` already held by a non-evicted local mint wastes fees on a token guaranteed to lose First-is-Root against the wallet's own earlier mint.
   - If an unconfirmed mint is conflicted or evicted from mempool and dropped from BDK's canonical transactions, failing to track its eviction leaves the label permanently blocked locally.

## Goals

- Enforce `<= 520`-byte script pushes via a `ScriptPush` value object in `name_token` used by `name_token::Label` and `InscriptionSection`, preserving `Vec<u8>` JSON integer-array `serde` encoding for existing `dns_nostr_server` `name-tokens.sqlite` databases (`events_json`).
- Add `<inscription> <locking_script>` script assembly in `name_token` and `dns_nostr_token` enforcing Bitcoin consensus limits (`<= 520`-byte pushes, `<= 10,000`-byte total script, `<= 201` non-push opcodes), rejecting empty/SegWit/P2SH locking scripts, and emitting explicit data pushes so boundary payloads (including 1-byte `0x00`, `0x01..=0x10`, `0x81`) round-trip through `Inscription::from_txout`.
- Add stateless Same-Index Chain mint layout verification in `name_token` and `dns_nostr_token` checking that all spent input prevouts match the transaction's input count and carry no inscriptions, `output[0]` carries the expected inscription, and `output[1..]` carry no inscriptions — without prescribing P2PKH, dust thresholds, coin selection, fees, or signing in the domain crates.
- Refactor `end_to_end/src/dns_nostr_server_e2e/utils/token_tx.rs` and `name_token`'s unit test helpers to use the domain inscription script builder instead of hand-assembling opcodes.
- Implement `MintTokenUsecase` and `dns_nostr_wallet wallet token mint <label>` (`just wallet token mint <label>`) with fail-fast `Label` validation before any SQLite or RPC I/O, bare 64-character hex `<txid>` on `stdout`, and errors on `stderr`.
- Inside `DnsNostrWallet`, reject local duplicate active `<label>` mints, derive the label's `1237'` Nostr pubkey and next `0x6E616D65/i` P2PKH locking key, fund `<inscription> <P2PKH>` at `ScriptBuf::minimal_non_dust()`, build and sign via `bdk_wallet` (`TxOrdering::Untouched`) while keeping Token UTXOs isolated from `wallet balance` and `wallet send`, and broadcast on regtest (`-acceptnonstdtxn=1`).
- Atomically commit BDK `ChangeSet`, `next_token_derivation_index` (stored on `dns_nostr_wallet`), and `dns_nostr_token_outputs` inside a single SQLite transaction following `SendBitcoinUsecase`'s 2-save flow (post-sync save, post-broadcast save), tracking `Pending` / `Confirmed` / `Evicted` status across block connects, reorgs, and mempool evictions.
- Verify domain invariants, round-trip symmetry, layout validation, duplicate-label rejection, eviction/reorg status transitions, and atomic SQLite persistence in offline unit tests (`just test`); verify wallet minting in `dns_nostr_wallet_e2e` and server indexing of domain-built scripts in `dns_nostr_server_e2e` (`just test-e2e`); and update `docs/domain.md`, `AGENTS.md`, root `README.md`, and affected directory contract READMEs.

## Non-Goals

- Enforcing P2PKH specifically or Bitcoin relay dust thresholds inside `name_token` or `dns_nostr_token`.
- Global First-is-Root "label already taken" conflict checks or warnings against the chain in `dns_nostr_wallet`.
- Token update (Issue #38), transfer (Issue #39), revocation (Issue #40), owned-token listing CLI commands (Issue #41), multi-hop `NameToken` event-history replay (`parent_outpoint` / `reconstruct_name_token` / `confirmed_name_tokens`), or historical Token UTXO scanning on `wallet import`.
- Pre-existing `wallet.sqlite` schema migration shims (consistent with the `0.0.0` pre-release policy in [`wallet_bip84_sync_balance_send.md`](./wallet_bip84_sync_balance_send.md)).
- Publishing DNS zone files to Nostr relays (Issue #37).
- Redesigning bare `OP_FALSE OP_IF … OP_ENDIF <P2PKH>` scripts into Taproot or P2WSH for default `acceptnonstdtxn=0` mainnet/testnet relay policy.
- Moving UTXO coin selection, fee estimation, change calculation, or signing into `name_token` or `dns_nostr_token`.
- Introducing `tokio` or an async runtime into `dns_nostr_wallet`, or adding CLI flags to `wallet token mint` (such as `--fee-rate`, `--dry-run`, or `--yes`).

## Open Questions

None.

## Critical User Journeys (CUJs)

### CUJ 1: Mint a DNS-Nostr Token from a Funded Regtest Wallet

- **Given:** An initialized `dns_nostr_wallet` with a confirmed BIP 84 balance (for example `1.0` BTC) and a reachable Bitcoin Core regtest node running with `-acceptnonstdtxn=1`.
- **When:** The user runs `just wallet token mint alice` (invoking `dns_nostr_wallet wallet token mint alice`), mines 1 block, and runs `just wallet balance`.
- **Then:**
  - `wallet token mint alice` validates `"alice"`, syncs the wallet, confirms `"alice"` is not already held by a non-evicted local token output, builds and signs the mint transaction (`output[0]` locked to `m/44'/1'/0'/0x6E616D65/0` P2PKH carrying `"alice"`'s `1237'` Nostr pubkey funded at `720 sats`, `output[1]` BIP 84 change when above dust), broadcasts it, persists the wallet state atomically, and prints only the 64-character hex `<txid>` on `stdout`.
  - `wallet balance` reflects `1.0 - 720 sats - fee` because `output[0]` is locked to chain `0x6E616D65/0` and is never included in spendable BIP 84 balance or selected by `wallet send`.
  - After 1 confirmation and sync, the wallet marks the minted output `Confirmed` with `(block_id, blockindex)`. The confirmed `output[0]` script is built with `DnsNostrToken::to_script_pubkey` and parses back via `DnsNostrToken::try_from_txout` with `"alice"` and its `1237'` Nostr pubkey (the same format `dns_nostr_server` indexes).

### CUJ 2: Sequential Minting Advances Token Key Indices and Reuses Unconfirmed Change

- **Given:** A wallet that has just minted `"alice"` (persisted at derivation index `0`) whose unconfirmed BIP 84 change output (`trusted_pending`) covers another mint and fee.
- **When:** The user runs `just wallet token mint bob` before the first mint confirms.
- **Then:**
  - The wallet allocates index `i = 1`, locks `"bob"`'s `output[0]` to `m/44'/1'/0'/0x6E616D65/1`, spends the `trusted_pending` BIP 84 change output as `input[0]` (verified uninscribed before signing), broadcasts the transaction, persists `(bob_txid, 0)` alongside `(alice_txid, 0)`, advances `next_token_derivation_index` to `2`, and prints `<bob_txid>`.

### CUJ 3: Reject Invalid Label, Local Duplicate Label, or Insufficient Funds Without Broadcasting

- **Given:** An initialized `dns_nostr_wallet` (or an empty wallet directory for invalid-label input).
- **When:** The user runs `just wallet token mint Bad_Label` (invalid RFC-1034 label), runs `just wallet token mint alice` when `"alice"` is already held by a `Pending` or `Confirmed` local token output, or runs `just wallet token mint bob` when spendable BIP 84 balance is `0`.
- **Then:**
  - Invalid label input fails immediately with an `InvalidLabel` error on `stderr` before touching `wallet.sqlite` or calling Bitcoin Core RPC.
  - Local duplicate label fails with `LabelAlreadyMinted` on `stderr` before fee estimation or broadcasting; re-minting becomes allowed once a prior unconfirmed mint is evicted from mempool and marked `Evicted` during sync.
  - Insufficient funds fails with `InsufficientFunds` on `stderr` before broadcasting, without advancing `next_token_derivation_index` or inserting a token output row.

### CUJ 4: Domain Inscription Script Construction and Same-Index Chain Verification

- **Given:** A Rust caller (such as `dns_nostr_wallet` or `end_to_end/src/dns_nostr_server_e2e/utils/token_tx.rs`) holding a `DnsNostrToken` (or general `name_token::Inscription`) and a legacy spendable locking script (for example P2PKH).
- **When:** The caller builds `<inscription> <locking_script>` via the domain API, chooses its own output value, and verifies a post-selection transaction against all spent input prevouts.
- **Then:**
  - `DnsNostrToken::to_script_pubkey` round-trips back to the exact `DnsNostrToken` via `DnsNostrToken::try_from_txout`, while `name_token::Inscription::to_script_pubkey` round-trips through `Inscription::from_txout` across all valid payload lengths (`0..=520` bytes), including 1-byte values `0x00`, `0x01..=0x10`, and `0x81`.
  - Script construction enforces Bitcoin's `520`-byte push, `10,000`-byte total script, and `201` non-push opcode limits, and rejects empty, SegWit witness-program, and P2SH locking scripts.
  - Layout verification rejects transactions whose prevout count does not match `tx.input.len()`, where any spent input prevout is inscribed, where `output[0]` does not match the target inscription, or where any `output[1..]` carries an inscription — without enforcing a dust threshold or P2PKH specifically.

---

## Technical Plan (Architecture)

### 1. Architectural Overview & Crate Dependency Direction

Dependencies continue to point strictly inward along the existing crate boundaries. `dns_nostr_wallet` depends on `dns_nostr_token` (never directly on `name_token`), and `dns_nostr_token` moves its existing `bitcoin` dev-dependency into `[dependencies]` (no new crates are added to the workspace graph, since `name_token` already depends on `bitcoin`).

```text
┌──────────────────────────────────────────────────────────────────────────────┐
│ dns_nostr_wallet (Binary Crate — Sync, Clean Architecture)                   │
│                                                                              │
│  Adapters:    CliController (wallet token mint <label>)                      │
│               SqliteNameTokenWalletRepository (atomic BDK + token SQLite tx) │
│               RpcBlockchainAdapter (RPC -26 scriptpubkey hint on broadcast)  │
│                  │                                                           │
│                  ▼                                                           │
│  Application: MintTokenUsecase (2-save flow matching SendBitcoinUsecase)     │
│                  │                                                           │
│                  ▼                                                           │
│  Domain:      DnsNostrWallet (aggregate root + unified staging)              │
│               DnsNostrTokenOutput & TokenOutputStatus                        │
│               KeyDerivationPolicy (1237' Nostr key + 0x6E616D65/i P2PKH key) │
│               SyncService, BlockchainPort, NameTokenWalletRepository         │
└───────────────────────────────┬──────────────────────────────────────────────┘
                                │ uses DnsNostrToken, Label, errors
                                ▼
┌──────────────────────────────────────────────────────────────────────────────┐
│ dns_nostr_token (DNS-Nostr Domain Library)                                   │
│  Label (+ Display/Error on InvalidLabel)                                     │
│  DnsNostrToken::new / try_from_inscription / try_from_txout /                │
│                 to_inscription / to_script_pubkey / verify_mint_transaction  │
│  Re-exports InscriptionScriptError, MintTransactionError                     │
└───────────────────────────────┬──────────────────────────────────────────────┘
                                │ delegates inscription & Same-Index Chain rules
                                ▼
┌──────────────────────────────────────────────────────────────────────────────┐
│ name_token (Core Name-Token Domain Library)                                  │
│  ScriptPush (<= 520-byte Vec<u8> wrapper, Vec<u8>-compatible serde)          │
│  Label(ScriptPush), InscriptionSection { protocol, arguments }               │
│  Inscription::from_txout / to_script_pubkey(&Script)                         │
│  NameToken::process_same_index_chain / verify_mint_transaction               │
└──────────────────────────────────────────────────────────────────────────────┘
```

Responsibility boundary:
- **`name_token` & `dns_nostr_token` own:** inscription encoding/decoding, Bitcoin consensus script limits and fail-closed locking-script safety checks, and Same-Index Chain mint layout verification.
- **`dns_nostr_wallet` owns:** P2PKH locking-script selection, `minimal_non_dust()` output sizing, BIP 84 coin selection, fee estimation, change creation, PSBT signing, local duplicate-`<label>` checks, broadcast, and atomic persistence of Token UTXOs and lifecycle status.

---

### 2. `name_token`: `ScriptPush`, Inscription Serialization & Mint Verification

#### 2.1 `ScriptPush` & `Label` (`script_push.rs`, `label.rs`)

`ScriptPush` replaces `pub type Bytes = Vec<u8>` across `Label` and `InscriptionSection` so `> 520`-byte script elements are unrepresentable in memory.

- **Representation:** `pub struct ScriptPush(Vec<u8>)` with private inner field and invariant `len <= 520` (`MAX_SCRIPT_ELEMENT_SIZE`). Wrapping `Vec<u8>` rather than `PushBytesBuf` derives `Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize` directly and validates `<= 520` bytes on deserialization via `#[serde(try_from = "Vec<u8>")]`, keeping JSON serialization byte-identical to `Vec<u8>` integer arrays.
- **`events_json` compatibility:** Because `NameTokenEvent` embeds `Inscription` (which contains `Label` and `InscriptionSection`), existing `dns_nostr_server` `name-tokens.sqlite` rows in `name_tokens.events_json` deserialize without migration for all rows whose elements are `<= 520` bytes.
- **Push-bytes view & comparisons:** `as_push_bytes(&self) -> &PushBytes` converts zero-copy via `PushBytes::try_from(self.0.as_slice())` (infallible because `len <= 520`). Implement `AsRef<[u8]>`, `PartialEq<[u8]>`, `PartialEq<&[u8]>`, `PartialEq<[u8; N]>`, and `PartialEq<&[u8; N]>` so byte-literal comparisons in existing `inscription.rs` compile without friction.
- **`Label(ScriptPush)`:** Replaces infallible `Label::new`/`From<Vec<u8>>` with `Label::try_new` and `TryFrom<Vec<u8>>` / `TryFrom<&[u8]>`. `NameTokenService::get_name_token(&self, label_bytes: &[u8])` returns `None` for `> 520`-byte slices.

#### 2.2 `Inscription` Serialization & Read-Side Consistency (`inscription.rs`)

- **Read side (`Inscription::from_txout`):** Rejects `> 520`-byte script pushes via `ScriptPush::try_from`, ignoring unspendable oversized pushes on-chain. Total script length and opcode count are enforced on write (`to_script_pubkey`), not retroactively on `from_txout`, to keep parsing behavior focused on well-formed elements.
- **Write side (`Inscription::to_script_pubkey(&self, locking_script: &Script) -> Result<ScriptBuf, InscriptionScriptError>`):**
  1. Rejects unsafe locking scripts before assembly: `locking_script.is_empty() || locking_script.is_witness_program() || locking_script.is_p2sh()` returns `InscriptionScriptError::UnsupportedLockingScript`. Legacy locking scripts (P2PKH, P2PK, bare multisig, timelocks) remain allowed without coupling `name_token` to P2PKH.
  2. Emits `OP_FALSE OP_IF <"name"> <label> [OP_NOP <protocol> <args...>]... OP_ENDIF` using `ScriptBuf::push_opcode` and `ScriptBuf::push_slice` (which writes explicit `OP_PUSHBYTES_*` / `OP_PUSHDATA1` / `OP_PUSHDATA2` pushes rather than `OP_PUSHNUM_*` / `OP_1NEGATE`, preserving round-trip symmetry for 1-byte `0x01..=0x10` and `0x81`).
  3. Appends `locking_script.as_bytes()` verbatim.
  4. Enforces consensus spendability limits on the combined script:
     - `MalformedLockingScript`: `locking_script.instructions()` yields an error.
     - `ExceedsMaxElementSize { len, max: 520 }`: any push in `locking_script` exceeds `520` bytes.
     - `ExceedsMaxScriptSize { len, max: 10_000 }`: combined byte length exceeds `10,000`.
     - `ExceedsMaxOps { count, max: 201 }`: static non-push opcode count across envelope plus `locking_script` exceeds `201` (note: dynamic `OP_CHECKMULTISIG` pubkey op counts in arbitrary caller-supplied scripts are not evaluated).

#### 2.3 Same-Index Chain Mint Layout Verification (`name_token.rs`)

- Update `NameToken::protocol_args(&self, protocol: &[u8]) -> Option<&[ScriptPush]>`.
- Add `NameToken::verify_mint_transaction(expected: &Inscription, spent_prevouts: &[TxOut], tx: &Transaction) -> Result<(), MintTransactionError>` alongside `NameToken::process_same_index_chain`:
  1. Reject empty `tx.input` (`MissingInputs`) and reject `spent_prevouts.len() != tx.input.len()` (`PrevoutCountMismatch { expected, actual }`).
  2. Verify no spent prevout carries an inscription (`InscribedInput { index }`) — preventing `input[0]` from turning the mint into an update/revoke-and-mint and preventing `input[1..]` from revoking another Name-Token.
  3. Verify `tx.output[0]` exists (`MissingTokenOutput`) and parses to `expected` (`MissingTokenInscription` or `InscriptionMismatch`).
  4. Verify no output in `tx.output[1..]` carries an inscription (`UnexpectedInscribedOutput { index }`), supporting both 1-output exact-match mints and multi-output mints with change.

---

### 3. `dns_nostr_token`: Conversion, Delegation & Minimal Re-Exports

- Move `bitcoin.workspace = true` from `[dev-dependencies]` to `[dependencies]` in `dns_nostr_token/Cargo.toml`.
- Implement `fmt::Display` and `std::error::Error` for `InvalidLabel`.
- Extend `DnsNostrToken` with:
  - `new(label: Label, nostr_pubkey: PublicKey) -> Self`
  - `try_from_inscription(&Inscription) -> Result<Self, DnsNostrTokenFromNameTokenError>` and `try_from_txout(&TxOut) -> Option<Self>`
  - `to_inscription(&self) -> Inscription` (infallible: label `<= 63`, protocol `9`, pubkey `32` bytes) and `From<&DnsNostrToken> for Inscription`
  - `to_script_pubkey(&self, locking_script: &Script) -> Result<ScriptBuf, InscriptionScriptError>`
  - `verify_mint_transaction(&self, spent_prevouts: &[TxOut], tx: &Transaction) -> Result<(), MintTransactionError>`
- Keep `TryFrom<NameToken>`'s label-first error precedence (validate `value.label()` before inspecting `value.protocol_args(b"dns-nostr")`).
- Re-export only `name_token::{InscriptionScriptError, MintTransactionError}` from `dns_nostr_token/src/lib.rs`, avoiding leaky re-exports of `NameToken`, `NameTokenEvent`, `Position`, or `Inscription`.

---

### 4. `dns_nostr_wallet`: Minting Use Case, Token Output State & SQLite Persistence

#### 4.1 `MintTokenUsecase` & Minting Data Flow

`MintTokenUsecase` mirrors `SendBitcoinUsecase`'s exact 2-save flow (see [`wallet_bip84_sync_balance_send.md`](./wallet_bip84_sync_balance_send.md)):

```text
CLI: wallet token mint <label>
  │
  ▼
CliController ──▶ MintTokenUsecase::execute(raw_label)
                    │
                    ├─ 1. Validate Label::new(raw_label)     [fail-fast: zero DB/RPC I/O]
                    ├─ 2. repository.load() + network check
                    ├─ 3. sync_service.sync(&mut wallet)     [updates Confirmed / Evicted status]
                    │     repository.save(&mut wallet)       [Save #1: persists sync progress]
                    ├─ 4. Reject if wallet.has_active_token_for_label(&label)
                    ├─ 5. blockchain.estimate_fee_rate()
                    ├─ 6. wallet.build_and_sign_mint_transaction(label, fee_rate)
                    │       ├─ Derive 1237' Nostr pubkey & 0x6E616D65/i P2PKH locking key
                    │       ├─ Build <inscription> <P2PKH> funded at minimal_non_dust()
                    │       ├─ Build PSBT (TxOrdering::Untouched, excluding unspendable UTXOs)
                    │       ├─ Extract all spent prevouts & run token.verify_mint_transaction
                    │       └─ Sign & extract Transaction -> PreparedMint
                    ├─ 7. blockchain.broadcast(&tx)          [on err: index i & BDK change unconsumed]
                    ├─ 8. wallet.record_broadcasted_mint(prepared, now)
                    └─ 9. repository.save(&mut wallet)       [Save #2: atomic BDK + token commit]
                            └─ on err: BroadcastSucceededButPersistFailed { txid, reason }
```

Why this 2-save sequence matches `SendBitcoinUsecase`:
- **Sync integration (zero changes to `SyncService`):** Existing `SyncService::sync` fetches new blocks from the wallet's tip-anchored checkpoint (anchored at wallet creation height rather than genesis) and passes each block into `wallet.apply_block_connected_to`, then checks `wallet.unconfirmed_txids()` against `get_mempool_entry` and passes missing transactions into `wallet.apply_evicted_txs`. Updating `DnsNostrWallet`'s hooks keeps `SyncService` unchanged.
- **Clean failure rollback before broadcast:** If label validation, duplicate-label check, fee estimation, coin selection, layout verification, signing, or `broadcast` fails, Save #1 has already preserved sync progress, while neither `next_token_derivation_index` nor BDK's speculative internal change index is committed — preventing BIP 84 internal gap-limit exhaustion on repeated RPC failures.
- **Post-broadcast failure:** If `broadcast` succeeds and Save #2 fails, the use case returns `BroadcastSucceededButPersistFailed { txid, reason }` (documented in `## Risks & Limits`).

#### 4.2 Domain Model (`dns_nostr_token_output.rs` & `dns_nostr_wallet.rs`)

- **`TokenOutputStatus` & `DnsNostrTokenOutput` (`dns_nostr_token_output.rs`):**
  - Algebraic lifecycle enum using `bdk_wallet::chain::BlockId` (already imported by `DnsNostrWallet`), making invalid `(Confirmed, Evicted)` states and duplicated outpoints unrepresentable at compile time:
    - `TokenOutputStatus::Pending`
    - `TokenOutputStatus::Confirmed { block_id: BlockId, blockindex: usize }`
    - `TokenOutputStatus::Evicted { evicted_at: u64 }`
  - `DnsNostrTokenOutput`:
    - `outpoint: OutPoint` (`txid`, `vout`)
    - `txout: TxOut` (`value: Amount`, `script_pubkey: ScriptBuf`) — single source of truth for inscription parsing and future legacy P2PKH sighashing without `-txindex=1`
    - `derivation_index: u32` (`< 2^31`, corresponding to `m/44'/coin'/0'/0x6E616D65/i`)
    - `status: TokenOutputStatus`
  - Methods: `is_canonical(&self) -> bool` (`!matches!(self.status, TokenOutputStatus::Evicted { .. })`) and `dns_nostr_token(&self) -> Option<DnsNostrToken>` (`DnsNostrToken::try_from_txout(&self.txout)`).
  - `StagedTokenChanges`: `next_derivation_index: Option<u32>` and `upserted_outputs: Vec<DnsNostrTokenOutput>` with deduplicating `stage_upsert` (replacing any prior staged entry for the same `outpoint`).
- **`DnsNostrWallet` extensions (`dns_nostr_wallet.rs`):**
  - Holds `token_outputs: Vec<DnsNostrTokenOutput>`, `next_token_derivation_index: u32`, and `staged_token_changes: StagedTokenChanges`.
  - `from_loaded` clamps `next_token_derivation_index` to at least `max(output.derivation_index).saturating_add(1)`.
  - `has_active_token_for_label(&self, label: &Label) -> bool`: returns `true` if any canonical `DnsNostrTokenOutput` parses to a `DnsNostrToken` matching `label`.
  - `unconfirmed_txids(&self) -> Vec<Txid>`: returns the deduplicated union of BDK's unconfirmed txids and all `Pending` `DnsNostrTokenOutput` txids, ensuring conflicted or double-spent unconfirmed mints dropped from BDK's canonical transactions are still probed for mempool eviction.
  - `apply_block_connected_to`: captures `is_reorg` (`latest_checkpoint().block_id() != connected_to`) first, calls `self.bdk_wallet.apply_block_connected_to(block, height, connected_to)?` second so BDK errors never mutate token state, then rolls back `Confirmed` outputs with `block_id.height > connected_to.height` to `Pending`. After reorg rollback, if any `token_outputs` are not `Confirmed` (`Pending` or `Evicted`), scans `block.txdata` once to promote matching txids to `Confirmed { block_id, blockindex }`; short-circuits `block.txdata` hashing whenever all outputs are already `Confirmed`.
  - `apply_evicted_txs`: forwards to BDK, then marks matching `Pending` outputs `Evicted { evicted_at: ts }` (idempotent: already-`Evicted` and `Confirmed` outputs are untouched).
  - Shared private BDK PSBT build/sign/finalize helper on `DnsNostrWallet` reused by both `build_and_sign_transaction` and `build_and_sign_mint_transaction` (reusing existing `unspendable_outpoints()` to exclude immature coinbase and unconfirmed external UTXOs). `build_and_sign_mint_transaction` sets `TxOrdering::Untouched`, extracts every input prevout from `psbt.inputs` (`witness_utxo`, falling back to `non_witness_utxo`, erroring if missing), verifies via `token.verify_mint_transaction(&spent_prevouts, &psbt.unsigned_tx)`, signs, and returns `PreparedMint { transaction, token_output }` without staging `next_token_derivation_index` yet.
  - `record_broadcasted_mint(&mut self, prepared: PreparedMint, seen_at: u64)`: registers the transaction via `bdk_wallet.apply_unconfirmed_txs`, appends `token_output`, advances `next_token_derivation_index` via `checked_add(1)` (up to `0x8000_0000`), and stages both in `staged_token_changes`.
  - Unified staging: `has_staged_changes(&self) -> bool` checks `self.bdk_wallet.staged().is_some_and(|cs| !cs.is_empty()) || !self.staged_token_changes.is_empty()`, alongside `staged_token_changes(&self)` and `clear_staged_changes(&mut self)` (retaining existing `staged()` / `take_staged()`).

#### 4.3 SQLite Schema & Atomic Persistence (`sqlite_name_token_wallet_repository.rs`)

Following the pre-release schema policy from [`wallet_bip84_sync_balance_send.md`](./wallet_bip84_sync_balance_send.md), `next_token_derivation_index` lives directly on the existing singleton `dns_nostr_wallet` table, both tables are created in `init_tables_raw`, and no legacy `sqlite_master` migration shims or `PRAGMA busy_timeout` overrides are added:

```sql
CREATE TABLE IF NOT EXISTS dns_nostr_wallet (
    id INTEGER PRIMARY KEY CHECK (id = 0),
    mnemonic TEXT NOT NULL,
    next_token_derivation_index INTEGER NOT NULL DEFAULT 0
        CHECK (next_token_derivation_index >= 0 AND next_token_derivation_index <= 2147483648)
);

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
    evicted_at INTEGER NULL CHECK (evicted_at IS NULL OR evicted_at >= 0),
    PRIMARY KEY (txid, vout),
    CHECK ((block_height IS NULL) = (block_hash IS NULL)
       AND (block_height IS NULL) = (blockindex IS NULL)),
    CHECK (block_height IS NULL OR evicted_at IS NULL)
);
```

- **`create_in_conn` & `save_in_conn`:** Both commit inside a single `rusqlite::Transaction` and call `wallet.clear_staged_changes()` only after `tx.commit()` succeeds. `save()` early-returns `Ok(())` when `!wallet.has_staged_changes()`. Token output upserts update `(block_height, block_hash, blockindex, evicted_at)` on conflict on `(txid, vout)`; `next_token_derivation_index` updates `dns_nostr_wallet WHERE id = 0`.
- **`load_from_conn`:** Reads `mnemonic` and `next_token_derivation_index` (`0..=0x8000_0000`) from `dns_nostr_wallet` and `SELECT … FROM dns_nostr_token_outputs ORDER BY rowid ASC` (`derivation_index < 0x8000_0000`), mapping missing tables/columns or invalid persisted values to `WalletRepositoryError::CorruptedState`.

#### 4.4 RPC Adapter Diagnostics & CLI Wiring

- **`RpcBlockchainAdapter::broadcast` (`rpc_blockchain_adapter.rs`):** When Bitcoin Core returns JSON-RPC error code `-26` whose message mentions `scriptpubkey`, appends a hint that bare Name-Token inscription scripts require `-acceptnonstdtxn=1` on regtest.
- **`CliController` (`cli_controller.rs`) & `main.rs`:** Adds `WalletCommand::Token { command: TokenCommand }` with `TokenCommand::Mint { label: String }` (no flags), returning bare 64-char hex `<txid>` on `stdout`. Existing `justfile` `wallet *args` forwards `just wallet token mint <label>` unchanged.

---

### 5. End-to-End Integration & Test Strategy

Wallet and server E2E suites remain decoupled; interoperability is verified piecewise through the shared `DnsNostrToken` domain contract:

- **`dns_nostr_server_e2e` (`end_to_end/src/dns_nostr_server_e2e/utils/token_tx.rs`):** Replaces manual opcode assembly in `build_token_script_pubkey` with `DnsNostrToken::new(label.clone(), *nostr_pubkey).to_script_pubkey(&ScriptBuf::new_p2pkh(owner_pubkey_hash))`, exercising `dns_nostr_server` indexing of domain-constructed scripts across all token-lifecycle server scenarios (`mint_e2e`, `update_e2e`, `revoke_e2e`).
- **`dns_nostr_wallet_e2e` (`end_to_end/src/dns_nostr_wallet_e2e/token_e2e/`):** Adds three black-box regtest scenarios (using pre-existing `WalletCli` from `dns_nostr_wallet_e2e/utils/wallet_cli.rs`, `TempWalletDir` from `dns_nostr_wallet_e2e/utils/temp_wallet_dir.rs`, `RegtestBitcoinClient::get_raw_transaction` from `utils/regtest_bitcoin.rs`, and `report_step` from `utils/report.rs`):
  1. **`mints_sequentially_and_isolates_token_utxos`:** Creates a fresh wallet via `wallet create` (avoiding `BIP39_VECTOR` so persistent regtest volumes do not break `import_e2e` and `address_e2e` on repeated runs), funds it with `1.0` BTC, mints `"alice"` and `"bob"` sequentially before mining, verifies bare 64-hex `txid`s, verifies `tx2` spends `(tx1_txid, 1)`, verifies `wallet balance` excludes both `minimal_non_dust()` outputs, sends `0.25` BTC to a second fresh wallet and verifies the send transaction spends neither `(tx1_txid, 0)` nor `(tx2_txid, 0)`, mines 1 block, fetches both mint transactions via `get_raw_transaction`, and verifies `output[0]` parses through `DnsNostrToken::try_from_txout`, equals `script_pubkey.minimal_non_dust()`, and ends with two distinct 25-byte `Script::is_p2pkh()` locking scripts. (Exact `BIP39_VECTOR` / `ALICE_NOSTR_PUBLIC` / `0x6E616D65/0..1` derivation vectors are verified in `dns_nostr_wallet` offline unit tests.)
  2. **`rejects_invalid_label`:** Invokes `wallet token mint Bad_Label` in an empty `TempWalletDir` and asserts non-zero exit, error on `stderr`, empty `stdout`, and no `wallet.sqlite` created.
  3. **`rejects_insufficient_funds`:** Runs `wallet create` without funding, invokes `wallet token mint alice`, and asserts non-zero exit with `"insufficient funds"` on `stderr` and empty `stdout`. (Local duplicate-`<label>` rejection is verified in offline unit tests.)

---

## Alternatives Considered

### Alternative A: Pre-Broadcast Index Reservation / Write-Ahead Token State

- **Pros:** Prevents reusing `m/44'/coin'/0'/0x6E616D65/i` (and, with write-ahead output rows, prevents stranding a confirmed Token UTXO) if `broadcast` succeeds and post-broadcast SQLite persistence fails.
- **Cons:** Either commits BDK's speculative BIP 84 internal change index before `broadcast` (risking exhaustion of BDK's 25-address internal gap limit on repeated RPC failures), or requires splitting `NameTokenWalletRepository`'s 3-method trait into partial-commit modes and adding RPC error classification + a 4th write path — while `wallet import` already resets `next_token_derivation_index = 0` until historical Token UTXO scanning exists.
- **Reason for Rejection:** Aligning `MintTokenUsecase` with `SendBitcoinUsecase`'s 2-save flow avoids repository trait bloat, eliminates pre-broadcast BIP 84 change-index leakage, and keeps crash-safety boundaries consistent and explicitly documented in `## Risks & Limits`.

### Alternative B: Storing `parent_outpoint` & Multi-Hop `NameToken` Event Replay in Issue #36

- **Pros:** Prepares `dns_nostr_token_outputs` and `DnsNostrWallet` for update/transfer/revoke lineage (`Minted -> Updated -> Revoked`) ahead of Issues #38–#41.
- **Cons:** Introduces unused domain methods (`reconstruct_name_token`, `confirmed_name_tokens`), nullable `derivation_index`, cyclic-parent validation, and leaky `name_token` re-exports (`NameToken`, `NameTokenEvent`, `Position`, `Inscription`) in `dns_nostr_token/src/lib.rs` with zero production callers in Issue #36.
- **Reason for Rejection:** Violates YAGNI and risks cementing the wrong lineage schema before update/transfer/revoke semantics are implemented; storing `(block_id, blockindex)` on `TokenOutputStatus::Confirmed` already preserves all confirmation data Issue #36 produces.

### Alternative C: Reusing `bdk_wallet`'s `TxGraph` (`bdk_txs`) + Side `blockindex` Table

- **Pros:** Avoids storing `value_sat` and `script_pubkey` outside `bdk_txs`.
- **Cons:** Couples Token UTXO persistence to `bdk_wallet` retaining non-BIP-84 transactions in `TxGraph` across future BDK versions and still requires an extra table because `bdk_anchors` discards transaction `blockindex`.
- **Reason for Rejection:** A dedicated `dns_nostr_token_outputs` table keeps unlocking metadata (`outpoint`, `txout`, `derivation_index`) and confirmation/eviction status self-contained without coupling to `bdk_txs` internals.

### Alternative D: Pre-Existing `wallet.sqlite` Upgrade Shims (`dns_nostr_token_state` + `sqlite_master` Probing) & `PRAGMA busy_timeout = 5000`

- **Pros:** Allows older pre-#36 local regtest `wallet.sqlite` files to load without recreation, and waits on transient SQLite lock contention.
- **Cons:** Adds a second singleton `id = 0` table alongside `dns_nostr_wallet`, `sqlite_master` probing on every `load()`, and lazy DDL inside `save()`, diverging from Issue #35's `0.0.0` pre-release policy; `busy_timeout = 5000` also masks single-process concurrency races instead of failing fast with `SQLITE_BUSY`.
- **Reason for Rejection:** Folding `next_token_derivation_index` into `dns_nostr_wallet`, initializing `dns_nostr_token_outputs` once in `init_tables_raw`, and keeping fail-fast SQLite locking keeps persistence simple and consistent with Issue #35.

### Alternative E: Enforcing P2PKH Specifically and Non-Dust Sizing Inside `name_token` / `dns_nostr_token`

- **Pros:** Prevents domain callers from selecting any locking script other than P2PKH or under-dust amounts.
- **Cons:** Couples protocol domain crates to one locking script (`P2PKH`) and Bitcoin Core relay dust policies that the Name-Token protocol does not define.
- **Reason for Rejection:** Rejecting provably broken locking templates (`is_empty() || is_witness_program() || is_p2sh()`) inside `Inscription::to_script_pubkey` achieves fail-closed safety while keeping locking-script choice (`P2PKH`) and `minimal_non_dust()` sizing in `dns_nostr_wallet`.

### Alternative F: Wrapping `PushBytesBuf` or Validating Raw `Vec<u8>` Only at Serialization Boundaries

- **Pros:** Boundary-only validation avoids a new value object; wrapping `PushBytesBuf` matches `bitcoin`'s push type directly.
- **Cons:** Boundary-only validation allows invalid `> 520`-byte values in memory; wrapping `PushBytesBuf` still requires manual `<= 520` checks plus manual `Ord`, `PartialOrd`, `Hash`, `Serialize`, and `Deserialize` implementations.
- **Reason for Rejection:** `ScriptPush(Vec<u8>)` enforces `<= 520` bytes at construction time, derives standard traits and `Vec<u8>` JSON `serde` automatically, and exposes zero-copy `&PushBytes` cleanly.

### Alternative G: Allowing Local Duplicate `<label>` Mints or Adding Global On-Chain Conflict Checks

- **Pros:** Skipping local duplicate checks simplifies minting; global conflict checks could warn if another wallet already owns `<label>`.
- **Cons:** Allowing local duplicates wastes fees on a token guaranteed to lose First-is-Root against the wallet's own earlier mint; global checks are impossible for a tip-anchored wallet without a full-chain index from genesis or a `dns_nostr_server` lookup API.
- **Reason for Rejection:** Checking local canonical token outputs prevents self-inflicted duplicate fees without requiring full-chain indexing or server coupling.

### Alternative H: Moving Coin Selection, Fee Sizing, or Signing into `name_token` / `dns_nostr_token`

- **Pros:** Centralizes full mint transaction construction inside the domain libraries.
- **Cons:** Pulls `bdk_wallet`, Standard UTXO management, fee estimation, and private-key signing into pure protocol crates, violating Clean Architecture boundaries.
- **Reason for Rejection:** BIP 84 UTXO selection, fee sizing, and signing belong in `dns_nostr_wallet`; protocol crates own inscription encoding and Same-Index Chain layout verification only.

### Alternative I: Appending the Token `TxOut` to a `Psbt` After `bdk_wallet::TxBuilder::finish()`

- **Pros:** Avoids setting `TxOrdering::Untouched` on `TxBuilder`.
- **Cons:** `finish()` computes coin selection, fees, and change before returning the `Psbt`; mutating outputs afterward invalidates fee rate and change math.
- **Reason for Rejection:** Adding the token recipient before `finish()` with `TxOrdering::Untouched` preserves accurate BDK fee and change calculation.

### Alternative J: Redesigning Inscriptions into Taproot / P2WSH for Default `acceptnonstdtxn=0` Relay Policy

- **Pros:** Relays under Bitcoin Core's default mainnet/testnet standardness policy without `-acceptnonstdtxn=1`.
- **Cons:** Breaks compatibility with `Inscription::from_txout`, `dns_nostr_server`, and the Name-Token protocol specification.
- **Reason for Rejection:** Preserving protocol compatibility with `dns_nostr_server` on regtest (`-acceptnonstdtxn=1`) is required for Issue #36.

### Alternative K: Modeling Update, Transfer, and Revoke Transactions or Stateless Derivation Index `0`

- **Pros:** Delivering all lifecycle operations at once avoids follow-up issues; keeping derivation stateless requires no new SQLite columns or tables.
- **Cons:** Adding update/transfer/revoke pulls mixed legacy-P2PKH + SegWit-P2WPKH signing into Issue #36; stateless index `0` reuses the same P2PKH key across every mint and loses the `(outpoint, txout, derivation_index, status)` metadata required by Issues #38–#41.
- **Reason for Rejection:** Scoping Issue #36 to minting with persisted monotonic `next_token_derivation_index` and `dns_nostr_token_outputs` keeps the change minimal while storing everything needed for future spending.

---

## Non-Functional Requirements

### Security & Privacy

- `dns_nostr_token_outputs` stores only public output and confirmation metadata (`txid`, `vout`, `value_sat`, `script_pubkey`, `derivation_index`, `block_height`, `block_hash`, `blockindex`, `evicted_at`); no secret keys or seeds are added to token tables or logs.
- `DnsNostrWallet::Debug` never prints `master_key`, descriptors, or mnemonic phrases, and `wallet.sqlite` retains `0600` permissions on Unix.
- `Inscription::to_script_pubkey` rejects empty, SegWit witness-program, and P2SH locking scripts fail-closed so anyone-can-spend outputs cannot be built through the domain API.

### Operational Economics & Relay Constraints

- Bare `<inscription> <P2PKH>` outputs pay full non-witness weight (`4 WU/byte`), yielding ~197–259 vB for a 1-input/2-output mint (`708–894 sats` locked in `output[0]` at `minimal_non_dust()` for 1–63 byte DNS labels, plus `~197–259 sats` fee at `RpcBlockchainAdapter::estimate_fee_rate()`'s regtest `1 sat/vB` floor).
- Bare inscription scripts require Bitcoin Core `-acceptnonstdtxn=1` (configured in `docker-compose.yml` for regtest); `RpcBlockchainAdapter::broadcast` appends an actionable hint on RPC `-26` `scriptpubkey` rejections.
- Chaining more than 25 unconfirmed mints via `trusted_pending` change without mining hits Bitcoin Core's `DEFAULT_ANCESTOR_LIMIT = 25` (`too-long-mempool-chain`).

### Backward Compatibility & Crash Safety

- `ScriptPush` and `name_token::Label` preserve `Vec<u8>` JSON integer-array `serde` encoding so existing `dns_nostr_server` `name-tokens.sqlite` databases (`events_json`) deserialize without migration for all rows with `<= 520`-byte elements.
- `SqliteNameTokenWalletRepository` enforces tuple completeness (`block_height`, `block_hash`, `blockindex`) and mutual exclusion (`block_height IS NULL OR evicted_at IS NULL`) via SQL `CHECK` constraints, validates `derivation_index < 2^31` and `next_token_derivation_index <= 2^31`, and commits BDK `ChangeSet`, `next_token_derivation_index`, and `dns_nostr_token_outputs` inside one SQLite transaction.

---

## Risks & Limits

| Risk / Limit | Impact | Mitigation / Accepted Boundary |
| --- | --- | --- |
| **Post-broadcast SQLite save failure (`BroadcastSucceededButPersistFailed`) or ambiguous RPC broadcast timeout** | Transaction confirms on-chain, but `dns_nostr_wallet` has no `dns_nostr_token_outputs` row and did not advance `next_token_derivation_index`; retry could reuse index `i` or mint a duplicate label. | Accepted boundary matching `SendBitcoinUsecase` (`wallet_bip84_sync_balance_send.md`); error prints `<txid>` and reason so the operator can inspect the chain. Historical Token UTXO recovery is deferred to `wallet import` scanning. |
| **`wallet import` resets `next_token_derivation_index = 0`** | Importing a seed that previously minted tokens does not recover historical Token UTXOs, risking `0x6E616D65/i` index reuse and bypassing local duplicate-`<label>` checks. | Documented non-goal for Issue #36; resolved when historical `0x6E616D65/i` block scanning is added on `wallet import`. |
| **Pre-existing local `wallet.sqlite` incompatibility** | A `wallet.sqlite` created before Issue #36 lacks `next_token_derivation_index` and `dns_nostr_token_outputs` and fails `load()` with `CorruptedState`. | Accepted `0.0.0` pre-release policy (same as Issue #35); recreate local regtest wallet via `wallet import` or `wallet create`. |
| **Concurrent CLI invocations against one `wallet.sqlite`** | `dns_nostr_wallet` is a single-user, single-threaded CLI without cross-process locking; simultaneous writers could race on coin selection or derivation index. | Fail-fast default SQLite locking (`SQLITE_BUSY`) is preserved without `busy_timeout`; concurrent CLI processes against the same `DNS_NOSTR_WALLET_DIR` are unsupported. |
| **Global First-is-Root on-chain label collision / mempool race** | Another wallet may already own `<label>` on-chain or confirm first in the same block, causing the user's mint to lose First-is-Root despite spending fees. | Local duplicate check prevents self-collisions only; global chain conflict checks require a full-chain index and are out of scope. |
| **Immediate broadcast without a wallet-side fee ceiling** | High mempool feerates from `estimatesmartfee` are paid without interactive confirmation. | Accepted boundary matching `SendBitcoinUsecase`; CLI intentionally exposes no confirmation/fee flags in Issue #36. |
| **Out-of-band spend of a Token UTXO** | If another tool holding the same seed spends a Token UTXO, `dns_nostr_wallet` does not scan arbitrary spends of `0x6E616D65/i` outputs yet. | Out of scope until Token UTXO lifecycle tracking in Issues #38–#40. |
| **25-ancestor unconfirmed chain limit** | Minting >25 tokens sequentially without mining fails with Bitcoin Core `too-long-mempool-chain`. | Mine a block (`just miner-mineblock`) to confirm pending change before continuing. |
| **`just containers-reset` leaving stale `wallet.sqlite`** | Resetting regtest Docker volumes leaves a local `wallet.sqlite` pointing at an erased chain's block hashes. | Delete `DNS_NOSTR_WALLET_DIR` (`./.data/dns-nostr-wallet`) alongside `just containers-reset` when resetting local regtest state. |

---

## Additional Resources

- [`docs/domain.md`](../domain.md) — Canonical ubiquitous language and domain model.
- [`docs/designs/wallet_bip84_sync_balance_send.md`](./wallet_bip84_sync_balance_send.md) — Prior wallet sync, SQLite staging, and BIP 84 `send` design (Issue #35).
- [`docs/designs/dns_nostr_wallet_rearchitecture.md`](./dns_nostr_wallet_rearchitecture.md) — Wallet Clean Architecture boundaries and `KeyDerivationPolicy` design.

---

## Future Improvements

- **Token Update, Transfer, Revocation & Listing (Issues #38–#41):** Spend persisted `(txid, vout = 0)` `DnsNostrTokenOutput`s using legacy P2PKH sighashes paired with supplementary BIP 84 fee inputs (`input[1..]`), add lineage tracking (`parent_outpoint`) and `NameToken` event-history replay once update/revoke transitions exist, and expose owned-token listing commands.
- **Historical Token UTXO Recovery on `wallet import`:** Scan confirmed blocks for `m/44'/coin'/0'/0x6E616D65/i` scripts during `wallet import` to populate `dns_nostr_token_outputs` and initialize `next_token_derivation_index` past the highest on-chain index.
- **Publishing DNS Zone Files to Nostr (Issue #37):** Use `KeyDerivationPolicy::nostr_key` (`1237'`) to sign and publish DNS zone events for minted labels to Nostr relays.
- **`just containers-reset` Wallet State Reset:** Optionally clean local regtest `wallet.sqlite` state alongside regtest chain wipes so stale checkpoints do not linger.

---

## Detailed Implementation Plan

Work is partitioned into four incremental phases. Every phase leaves the workspace buildable and testable.

### Phase 1: Protocol Domain Crates, Server Adapter & Script Callers

**Checkpoint after Phase 1:** `cargo test -p name_token -p dns_nostr_token -p dns_nostr_server -p end_to_end` (builds with zero warnings and passes all unit tests).

#### 1. `name_token/Cargo.toml` (Modify)

- **Type / Scope:** Crate Manifest
- **Rationale:** Adds `serde_json` to `[dev-dependencies]` so `test_script_push` and `test_label` can verify `Vec<u8>` JSON integer-array compatibility.
- **Proposed Changes:** Add `serde_json.workspace = true` under `[dev-dependencies]`.

#### 2. `name_token/src/script_push.rs` (Create)

- **Type / Scope:** `name_token` Domain Value Object & Co-located Unit Tests (`test_script_push`)
- **Rationale:** Replaces raw `Vec<u8>` (`Bytes`) with a `<= 520`-byte domain value object that keeps `Vec<u8>` JSON `serde` compatibility without manual trait boilerplate.
- **Proposed Changes:**
  - Define `pub struct ScriptPush(Vec<u8>)` (private inner field) deriving `Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize` with `#[serde(try_from = "Vec<u8>")]`, plus `ScriptPushError::ExceedsMaxElementSize { len: usize, max: usize }` (`Display`, `Error`).
  - Expose `ScriptPush::try_from_bytes(bytes: impl Into<Vec<u8>>) -> Result<Self, ScriptPushError>`, `TryFrom<Vec<u8>>`, `TryFrom<&[u8]>`, `as_bytes(&self) -> &[u8]`, `as_push_bytes(&self) -> &PushBytes` (`PushBytes::try_from(self.0.as_slice()).expect("ScriptPush length <= 520")`), `len(&self) -> usize`, `is_empty(&self) -> bool`.
  - Implement `AsRef<[u8]>`, `PartialEq<[u8]>`, `PartialEq<&[u8]>`, `impl<const N: usize> PartialEq<[u8; N]>`, and `impl<const N: usize> PartialEq<&[u8; N]>` (supporting byte-literal comparisons in `inscription.rs`).
  - Add `test_script_push` covering sizes `0`, `1`, `75`, `76`, `255`, `256`, `520`, and `521` bytes, `Ord` ordering, and `serde_json` integer-array round-tripping (including rejecting `521`-byte JSON arrays).

#### 3. `name_token/src/label.rs` (Modify)

- **Type / Scope:** `name_token` Domain Value Object & Co-located Unit Tests (`test_label`)
- **Rationale:** Wraps `ScriptPush` inside `name_token::Label` so every `Label` satisfies Bitcoin's `520`-byte script-push limit while preserving transparent `serde` JSON array encoding.
- **Proposed Changes:**
  - Change `pub struct Label(Vec<u8>)` to `pub struct Label(ScriptPush)` (deriving `Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize`).
  - Replace infallible `new`/`From<Vec<u8>>`/`From<&[u8]>` with `Label::try_new(bytes: impl Into<Vec<u8>>) -> Result<Self, ScriptPushError>`, `From<ScriptPush>`, `TryFrom<Vec<u8>>`, `TryFrom<&[u8]>`, and expose `as_bytes(&self) -> &[u8]`, `as_push_bytes(&self) -> &PushBytes`, `AsRef<[u8]>`, `PartialEq<[u8]>`, `PartialEq<&[u8]>`.
  - Add `test_label` covering valid labels up to `520` bytes, `521`-byte rejection, and `serde_json` compatibility.

#### 4. `name_token/src/inscription.rs` (Modify)

- **Type / Scope:** `name_token` Domain Value Object, Script Serializer & Co-located Unit Tests (`test_inscription`)
- **Rationale:** Adds symmetric `<inscription> <locking_script>` script assembly with Bitcoin consensus limits and fail-closed locking-script checks while removing `Bytes = Vec<u8>`.
- **Proposed Changes:**
  - Remove `pub type Bytes = Vec<u8>`; update `InscriptionSection` to `{ pub protocol: ScriptPush, pub arguments: Vec<ScriptPush> }` with `InscriptionSection::new(protocol: ScriptPush, arguments: Vec<ScriptPush>) -> Self`.
  - Update `parse_section` inside `Inscription::from_txout` to convert each `Instruction::PushBytes(push_bytes)` via `ScriptPush::try_from(push_bytes.as_bytes()).ok()?` (ignoring `> 520`-byte pushes on-chain).
  - Add `InscriptionScriptError` (`UnsupportedLockingScript`, `MalformedLockingScript`, `ExceedsMaxElementSize { len: usize, max: usize }`, `ExceedsMaxScriptSize { len: usize, max: usize }`, `ExceedsMaxOps { count: usize, max: usize }`, implementing `Debug, Clone, PartialEq, Eq, Display, Error`).
  - Add `Inscription::to_script_pubkey(&self, locking_script: &Script) -> Result<ScriptBuf, InscriptionScriptError>`:
    - Reject `locking_script.is_empty() || locking_script.is_witness_program() || locking_script.is_p2sh()` with `UnsupportedLockingScript`.
    - Build the envelope with `ScriptBuf::push_opcode` and `ScriptBuf::push_slice` (guaranteed in `bitcoin 0.32.6` manifest / `0.32.7` lockfile to emit explicit data pushes, never `OP_PUSHNUM_*` / `OP_1NEGATE`), then append `locking_script.as_bytes()` verbatim.
    - Validate `locking_script.instructions()` (`MalformedLockingScript`), `<= 520`-byte pushes in `locking_script` (`ExceedsMaxElementSize`), `<= 10,000` combined script bytes (`ExceedsMaxScriptSize`), and `<= 201` static non-push opcodes (`opcode.to_u8() > OP_PUSHNUM_16.to_u8()`, `ExceedsMaxOps`).
  - Expand `test_inscription` to verify round-trip symmetry for boundary payload sizes (`0`, `1`-byte `0x00`/`0x01..=0x10`/`0x81`, `76`, `256`, and `520` bytes), plus rejection of empty/SegWit/P2SH locking scripts, `> 10,000`-byte scripts, `> 201` non-push opcodes, `> 520`-byte locking-script pushes, and malformed locking scripts.

#### 5. `name_token/src/name_token.rs` (Modify)

- **Type / Scope:** `name_token` Aggregate Root & Co-located Unit Tests (`test_name_token`)
- **Rationale:** Places write-side Same-Index Chain mint layout verification alongside `NameToken::process_same_index_chain` and eliminates raw opcode assembly in `test_name_token`.
- **Proposed Changes:**
  - Change `NameToken::protocol_args(&self, protocol: &[u8]) -> Option<&[ScriptPush]>`.
  - Add `MintTransactionError` (`MissingInputs`, `PrevoutCountMismatch { expected: usize, actual: usize }`, `InscribedInput { index: usize }`, `MissingTokenOutput`, `MissingTokenInscription`, `InscriptionMismatch`, `UnexpectedInscribedOutput { index: usize }`, implementing `Debug, Clone, PartialEq, Eq, Display, Error`).
  - Add `NameToken::verify_mint_transaction(expected: &Inscription, spent_prevouts: &[TxOut], tx: &Transaction) -> Result<(), MintTransactionError>` verifying `!tx.input.is_empty()`, `spent_prevouts.len() == tx.input.len()`, zero inscribed prevouts, `tx.output[0]` matching `expected`, and zero inscribed outputs in `tx.output[1..]`.
  - Refactor `inscribed_output` in `test_name_token` to use `Inscription::to_script_pubkey` and add unit tests for all `verify_mint_transaction` acceptance/rejection cases (1-output exact-match, 2-output with change, empty inputs, prevout count mismatch, inscribed `input[0]` / `input[1]`, empty outputs, uninscribed/mismatched `output[0]`, inscribed `output[1]`).

#### 6. `name_token/src/name_token_service.rs` (Modify)

- **Type / Scope:** `name_token` Domain Service & Co-located Unit Tests
- **Rationale:** Adapts `get_name_token(&[u8])` to fallible `Label::try_from` and removes duplicated raw opcode assembly from `inscription_script` test helper.
- **Proposed Changes:**
  - Convert `label_bytes` via `let Ok(label) = Label::try_from(label_bytes) else { return None; };` in `get_name_token`.
  - Refactor `inscription_script` test helper to use `Inscription::to_script_pubkey` and add a unit test confirming `> 520`-byte lookups return `None`.

#### 7. `name_token/src/lib.rs` (Modify)

- **Type / Scope:** `name_token` Crate Root Exports
- **Rationale:** Exposes the new script-push and mint-verification types while removing the obsolete `Bytes` alias.
- **Proposed Changes:** Declare `pub mod script_push;` and re-export `ScriptPush`, `ScriptPushError`, `InscriptionScriptError`, and `MintTransactionError` (removing `Bytes`).

#### 8. `name_token/README.md` & `name_token/src/README.md` (Modify)

- **Type / Scope:** Crate & Directory Contract READMEs
- **Rationale:** Keeps crate and directory contracts aligned with `serde_json` dev-dependency, `ScriptPush`, `Inscription::to_script_pubkey`, and `NameToken::verify_mint_transaction`.
- **Proposed Changes:** Add `serde_json` to dev-dependencies in `name_token/README.md`, and update `Interface` and `Invariants` in `name_token/src/README.md` (including the read-side `<= 520`-byte push filter and write-side consensus/locking-script guards).

#### 9. `dns_nostr_token/Cargo.toml` (Modify)

- **Type / Scope:** Crate Manifest
- **Rationale:** Enables `DnsNostrToken` to expose `to_script_pubkey(&Script)` and `verify_mint_transaction(&[TxOut], &Transaction)` directly without coupling `dns_nostr_wallet` to `name_token`.
- **Proposed Changes:** Move `bitcoin.workspace = true` from `[dev-dependencies]` to `[dependencies]`.

#### 10. `dns_nostr_token/src/label.rs` (Modify)

- **Type / Scope:** `dns_nostr_token` Domain Value Object & Co-located Unit Tests (`test_label`)
- **Rationale:** Provides human-readable CLI and use-case error messages when `wallet token mint <label>` rejects an invalid DNS label.
- **Proposed Changes:** Implement `fmt::Display` and `std::error::Error` for `InvalidLabel`; add unit tests asserting display output for all five variants.

#### 11. `dns_nostr_token/src/dns_nostr_token.rs` (Modify)

- **Type / Scope:** `dns_nostr_token` Domain Value Object & Co-located Unit Tests (`test_dns_nostr_token`)
- **Rationale:** Bridges `DnsNostrToken` to `name_token::Inscription`, script assembly, `TxOut` parsing, and Same-Index Chain mint verification.
- **Proposed Changes:**
  - Add `DnsNostrToken::new(label: Label, nostr_pubkey: PublicKey) -> Self`, `DnsNostrToken::try_from_inscription(inscription: &Inscription) -> Result<Self, DnsNostrTokenFromNameTokenError>`, `DnsNostrToken::try_from_txout(txout: &TxOut) -> Option<Self>`, `DnsNostrToken::to_inscription(&self) -> Inscription` (+ `From<&DnsNostrToken> for Inscription`), `DnsNostrToken::to_script_pubkey(&self, locking_script: &Script) -> Result<ScriptBuf, InscriptionScriptError>`, and `DnsNostrToken::verify_mint_transaction(&self, spent_prevouts: &[TxOut], tx: &Transaction) -> Result<(), MintTransactionError>`.
  - Keep `TryFrom<NameToken>`'s label-first error precedence: validate `value.label()` first (`InvalidUtf8Label` / `InvalidLabel`), then extract `value.protocol_args(b"dns-nostr")` and decode the 32-byte `PublicKey` (reusing a private `extract_nostr_pubkey(args: &[ScriptPush])` helper shared with `try_from_inscription`).
  - Update `test_dns_nostr_token` fixtures for `ScriptPush`/`Label::try_from` and add unit tests covering `to_inscription`, `to_script_pubkey`, `try_from_txout`, and `verify_mint_transaction`.

#### 12. `dns_nostr_token/src/dns_nostr_service.rs` (Modify)

- **Type / Scope:** `dns_nostr_token` Domain Service
- **Rationale:** Removes obsolete `name_token::Bytes` conversion.
- **Proposed Changes:** Pass `label.as_bytes()` directly to `self.name_token_service.get_name_token(label.as_bytes())`.

#### 13. `dns_nostr_token/src/lib.rs` (Modify)

- **Type / Scope:** `dns_nostr_token` Crate Root Exports
- **Rationale:** Re-exports only the two error types returned by `DnsNostrToken`'s public methods so `dns_nostr_wallet` never needs a direct `name_token` dependency.
- **Proposed Changes:** Add `pub use name_token::{InscriptionScriptError, MintTransactionError};`.

#### 14. `dns_nostr_token/README.md` & `dns_nostr_token/src/README.md` (Modify)

- **Type / Scope:** Crate & Directory Contract READMEs
- **Rationale:** Documents `bitcoin` moving to `[dependencies]`, `DnsNostrToken`'s new methods, `InvalidLabel` `Display`/`Error`, and `lib.rs` error re-exports.
- **Proposed Changes:** Update dependency list, `Interface`, and `Invariants`.

#### 15. `dns_nostr_server/src/sqlite_name_token_repository.rs` (Modify)

- **Type / Scope:** `dns_nostr_server` SQLite Repository Adapter & Co-located Unit Tests
- **Rationale:** Adapts `name_token_from_row` from `Bytes::from_hex` to `Vec::<u8>::from_hex` + `Label::try_from`, and verifies backward compatibility with pre-existing `events_json` payloads.
- **Proposed Changes:**
  - Remove `Bytes` import and decode `label_hex` via `Label::try_from(Vec::<u8>::from_hex(&label_hex).expect("Invalid label hex")).expect("Invalid label length")`.
  - Add a unit test in `test_sqlite_name_token_repository` deserializing a hardcoded pre-existing `events_json` integer-array string into `Vec<NameTokenEvent>` and round-tripping through `save_block_updates` / `get_name_tokens_by_label`.

#### 16. `end_to_end/src/dns_nostr_server_e2e/utils/token_tx.rs` (Modify)

- **Type / Scope:** Server E2E Test Harness Helper & Co-located Unit Tests (`test_token_tx`)
- **Rationale:** Eliminates raw opcode assembly in `end_to_end` and exercises `DnsNostrToken::to_script_pubkey` across all token-lifecycle server E2E scenarios (`mint_e2e`, `update_e2e`, `revoke_e2e`).
- **Proposed Changes:** Replace manual `Builder::new().push_opcode(...)` logic in `build_token_script_pubkey` with `DnsNostrToken::new(label.clone(), *nostr_pubkey).to_script_pubkey(&ScriptBuf::new_p2pkh(owner_pubkey_hash)).expect("valid DNS-Nostr P2PKH token script")` and prune the 8 newly unused `opcodes::all::*` / `OP_FALSE` imports for warning-free compilation.

---

### Phase 2: Wallet Domain, SQLite Persistence & RPC Adapter

**Checkpoint after Phase 2:** `cargo test -p dns_nostr_wallet` (builds with zero warnings and passes all wallet domain/adapter tests).

#### 17. `dns_nostr_wallet/src/domain/dns_nostr_token_output.rs` (Create)

- **Type / Scope:** `dns_nostr_wallet` Domain Value Objects & Co-located Unit Tests (`test_dns_nostr_token_output`)
- **Rationale:** Models minted Token UTXO outputs with unlocking metadata and an algebraic `TokenOutputStatus` enum as specified in Section 4.2, preventing invalid `(Confirmed, Evicted)` states at compile time.
- **Proposed Changes:**
  - Define `TokenOutputStatus` (`Pending`, `Confirmed { block_id: BlockId, blockindex: usize }`, `Evicted { evicted_at: u64 }`, deriving `Debug, Clone, PartialEq, Eq`).
  - Define `DnsNostrTokenOutput { pub outpoint: OutPoint, pub txout: TxOut, pub derivation_index: u32, pub status: TokenOutputStatus }` (`Debug, Clone, PartialEq, Eq`) with `is_canonical(&self) -> bool` and `dns_nostr_token(&self) -> Option<DnsNostrToken>`.
  - Define `StagedTokenChanges { pub next_derivation_index: Option<u32>, pub upserted_outputs: Vec<DnsNostrTokenOutput> }` with `is_empty(&self) -> bool` and deduplicating `stage_upsert(&mut self, output: DnsNostrTokenOutput)`.
  - Add `test_dns_nostr_token_output` testing `is_canonical()`, `dns_nostr_token()`, and `stage_upsert` deduplication.

#### 18. `dns_nostr_wallet/src/domain/dns_nostr_wallet.rs` (Modify)

- **Type / Scope:** `dns_nostr_wallet` Aggregate Root & Co-located Unit Tests (`test_dns_nostr_wallet`)
- **Rationale:** Keeps `master_key` encapsulated while adding mint transaction build/verify/sign, Token UTXO tracking, `unconfirmed_txids()` union, BDK-first block/reorg reconciliation, and unified staging.
- **Proposed Changes:**
  - Extend `WalletError` with `LabelAlreadyMinted(Label)`, `KeyDerivation(KeyDerivationError)`, `InscriptionScript(InscriptionScriptError)`, and `MintLayout(MintTransactionError)`.
  - Define `PreparedMint { pub transaction: Transaction, pub token_output: DnsNostrTokenOutput }`.
  - Add `token_outputs: Vec<DnsNostrTokenOutput>`, `next_token_derivation_index: u32`, and `staged_token_changes: StagedTokenChanges` to `DnsNostrWallet`; update `from_loaded(bdk_wallet, master_key, token_outputs, next_token_derivation_index)` (clamping `next_token_derivation_index` via `max_persisted_index.saturating_add(1)`).
  - Add `token_outputs(&self) -> &[DnsNostrTokenOutput]`, `next_token_derivation_index(&self) -> u32`, `has_active_token_for_label(&self, label: &Label) -> bool`, `build_and_sign_mint_transaction(&mut self, label: Label, fee_rate: FeeRate) -> Result<PreparedMint, WalletError>`, and `record_broadcasted_mint(&mut self, prepared: PreparedMint, seen_at: u64)`.
  - Factor shared BDK PSBT build/sign/finalize logic into one private method reused by `build_and_sign_transaction` and `build_and_sign_mint_transaction` (reusing `unspendable_outpoints()`). In `build_and_sign_mint_transaction`: derive P2PKH hash via `CompressedPublicKey(utxo_xpriv.private_key.public_key(&secp)).pubkey_hash()`, set `TxOrdering::Untouched`, extract every spent prevout from `psbt.inputs` (`witness_utxo`, falling back to `non_witness_utxo.output[vout]`, returning `WalletError::TxBuild` if absent), verify via `token.verify_mint_transaction(&spent_prevouts, &psbt.unsigned_tx)`, and sign without staging `next_token_derivation_index` yet.
  - In `record_broadcasted_mint`, call `bdk_wallet.apply_unconfirmed_txs([(prepared.transaction, seen_at)])`, advance `next_token_derivation_index` via `checked_add(1)`, and stage both `next_derivation_index` and `prepared.token_output`.
  - Update `unconfirmed_txids(&self)` to return the deduplicated union of BDK unconfirmed txids and `Pending` `token_outputs` txids.
  - Update `apply_block_connected_to`: capture `is_reorg` first, execute `bdk_wallet.apply_block_connected_to(block, height, connected_to)?` second, roll back `Confirmed` outputs with `block_id.height > connected_to.height` to `Pending`, and scan `block.txdata` only if any `token_outputs` are not `Confirmed`, staging only changed outputs.
  - Update `apply_evicted_txs`: forward to BDK, then transition matching `Pending` outputs to `Evicted { evicted_at: ts }` (skipping `Confirmed` and already-`Evicted` outputs).
  - Add unified staging API: `has_staged_changes(&self) -> bool` (`self.bdk_wallet.staged().is_some_and(|cs| !cs.is_empty()) || !self.staged_token_changes.is_empty()`), `staged_token_changes(&self) -> &StagedTokenChanges`, and `clear_staged_changes(&mut self)` (retaining public `staged()` / `take_staged()` for existing tests).
  - Add unit tests covering: deterministic `BIP39_VECTOR` / `ALICE_NOSTR_PUBLIC` / `0x6E616D65/0..1` mint outputs at `minimal_non_dust()`, `TxOrdering::Untouched`, 1-output exact-match vs. 2-output change, BIP 84 `spendable_balance` isolation, `LabelAlreadyMinted` rejection and re-mint after eviction, `unconfirmed_txids()` including conflicted `Pending` mints, BDK-error atomicity in `apply_block_connected_to`, and confirmation/reorg/eviction transitions.

#### 19. `dns_nostr_wallet/src/domain/name_token_wallet_repository.rs` & `dns_nostr_wallet/src/domain/mod.rs` (Modify)

- **Type / Scope:** `dns_nostr_wallet` Persistence Port & Domain Module Index
- **Rationale:** Documents unified atomic staging across `create` and `save` and registers `dns_nostr_token_output`.
- **Proposed Changes:** Update trait doc comments in `name_token_wallet_repository.rs` to specify atomic commit across `dns_nostr_wallet`, BDK `ChangeSet`, and `dns_nostr_token_outputs`, clearing staged changes only after commit. Add `pub mod dns_nostr_token_output;` to `domain/mod.rs`.

#### 20. `dns_nostr_wallet/src/adapters/sqlite_name_token_wallet_repository.rs` (Modify)

- **Type / Scope:** `dns_nostr_wallet` SQLite Repository Adapter & Co-located Unit Tests (`test_sqlite_name_token_wallet_repository`)
- **Rationale:** Persists `next_token_derivation_index` on `dns_nostr_wallet` and `dns_nostr_token_outputs` atomically alongside BDK `ChangeSet` in one `rusqlite::Transaction`.
- **Proposed Changes:**
  - Extend `init_tables_raw` with `next_token_derivation_index` on `dns_nostr_wallet` and the `dns_nostr_token_outputs` table (including SQL `CHECK` constraints for index bounds, `block_*` tuple completeness, and `block_height IS NULL OR evicted_at IS NULL`).
  - Update `create_in_conn` to persist `next_token_derivation_index` + any staged token outputs and call `wallet.clear_staged_changes()` after `tx.commit()`.
  - Gate `save()` and `save_in_conn` on `wallet.has_staged_changes()`, update `dns_nostr_wallet.next_token_derivation_index` when staged, upsert `upserted_outputs` via `INSERT INTO dns_nostr_token_outputs (...) VALUES (...) ON CONFLICT(txid, vout) DO UPDATE SET block_height = excluded.block_height, block_hash = excluded.block_hash, blockindex = excluded.blockindex, evicted_at = excluded.evicted_at`, and call `wallet.clear_staged_changes()` only after `tx.commit()`.
  - Update `load_from_conn` to read `next_token_derivation_index` (`0..=0x8000_0000`) from `dns_nostr_wallet`, query `SELECT ... FROM dns_nostr_token_outputs ORDER BY rowid ASC`, validate `derivation_index < 0x8000_0000`, `Txid`, `BlockHash`, `u32`/`u64`/`usize` bounds, and status invariants (mapping missing tables/columns or invalid data to `WalletRepositoryError::CorruptedState`), and construct `DnsNostrWallet::from_loaded`.
  - Add unit tests covering: token-only staged changes, `Pending` -> `Confirmed` -> reorg -> `Evicted` persistence across reloads, `next_token_derivation_index == 0x8000_0000` loadability, `create_in_conn` staged clearing, and `CorruptedState` detection on missing columns/tables or malformed rows (preserving `path_backed_load_on_clean_wallet_leaves_file_unchanged` in `test_sqlite_name_token_wallet_repository`).

#### 21. `dns_nostr_wallet/src/adapters/rpc_blockchain_adapter.rs` (Modify)

- **Type / Scope:** `dns_nostr_wallet` Bitcoin Core RPC Adapter & Co-located Unit Tests (`test_rpc_blockchain_adapter`)
- **Rationale:** Surfaces an actionable diagnostic if Bitcoin Core rejects bare `<inscription> <P2PKH>` scripts with RPC `-26` `scriptpubkey`.
- **Proposed Changes:** Add a private formatting method on `RpcBlockchainAdapter` so JSON-RPC error code `-26` whose message contains `scriptpubkey` appends a hint that bare Name-Token inscription scripts require Bitcoin Core `-acceptnonstdtxn=1` on regtest; add unit tests verifying `-26` `scriptpubkey` formatting vs. ordinary broadcast errors.

---

### Phase 3: Wallet Use Case, CLI, Composition Root & Wallet Docs

**Checkpoint after Phase 3:** `just test` (all offline workspace unit tests pass with zero warnings).

#### 22. `dns_nostr_wallet/src/application/mod.rs` & `dns_nostr_wallet/src/application/send_bitcoin_usecase.rs` (Modify)

- **Type / Scope:** `dns_nostr_wallet` Application Module Index & Timestamp Reuse
- **Rationale:** Registers `mint_token_usecase` and avoids duplicating `unix_timestamp_now()` a third time across use cases.
- **Proposed Changes:** Add `pub mod mint_token_usecase;` and `pub(crate) fn unix_timestamp_now() -> u64` in `application/mod.rs`; reuse `crate::application::unix_timestamp_now` in `send_bitcoin_usecase.rs`.

#### 23. `dns_nostr_wallet/src/application/mint_token_usecase.rs` (Create)

- **Type / Scope:** `dns_nostr_wallet` Application Use Case & Co-located Unit Tests (`test_mint_token_usecase`)
- **Rationale:** Orchestrates fail-fast label validation, wallet load/network check, sync + Save #1, duplicate-label check, fee estimation, mint build/verify/sign, broadcast, and Save #2.
- **Proposed Changes:**
  - Define `MintTokenUsecase` (`new(Network, Arc<dyn NameTokenWalletRepository>, Arc<dyn BlockchainPort>, Arc<SyncService>)`, `execute(&self, label: &str) -> Result<Txid, MintTokenUsecaseError>`).
  - Define `MintTokenUsecaseError`:
    - `InvalidLabel(InvalidLabel)`
    - `WalletNotFound`
    - `NetworkMismatch { configured: Network, stored: Network }`
    - `LabelAlreadyMinted(Label)`
    - `InsufficientFunds { needed: Amount, available: Amount, immature: Amount }`
    - `Blockchain(BlockchainError)`
    - `Sync(SyncServiceError)`
    - `Wallet(String)`
    - `BroadcastSucceededButPersistFailed { txid: Txid, reason: String }`
    - Implement `Display`, `Error`, `From<BlockchainError>`, `From<SyncServiceError>`, `From<WalletRepositoryError>`, and `From<WalletError>` (mapping `InsufficientFunds` and `LabelAlreadyMinted` to their dedicated variants and all other `WalletError` variants to `Wallet(String)`).
  - Add `test_mint_token_usecase` covering: invalid label with zero DB/RPC calls; missing wallet & network mismatch; insufficient funds leaving `next_token_derivation_index == 0`; local duplicate `<label>` rejection before fee estimation and re-mint allowed after mempool eviction; failed `broadcast` preserving sync progress while leaving `next_token_derivation_index == 0`, zero `dns_nostr_token_outputs` rows, and uncommitted BDK change discarded; failed Save #2 (`FailOnNthSaveRepository` failing on call `#2`) returning `BroadcastSucceededButPersistFailed { txid, reason }`; and sequential mints spending `trusted_pending` BIP 84 change.

#### 24. `dns_nostr_wallet/src/adapters/cli_controller.rs` & `dns_nostr_wallet/src/main.rs` (Modify)

- **Type / Scope:** `dns_nostr_wallet` Clap CLI Controller, Co-located Tests (`test_cli_controller`) & Composition Root
- **Rationale:** Exposes `dns_nostr_wallet wallet token mint <label>` (`just wallet token mint <label>`) returning bare `<txid>` on `stdout`.
- **Proposed Changes:**
  - Add `WalletCommand::Token { #[command(subcommand)] command: TokenCommand }` and `TokenCommand::Mint { label: String }` (no flags) to `cli_controller.rs`, wire `mint_token: MintTokenUsecase` and `CliControllerError::MintToken(MintTokenUsecaseError)`, and add unit tests verifying parsing, flag rejection (`--fee-rate`, `--yes`), bare 64-hex `txid` output, and error propagation.
  - Construct `MintTokenUsecase::new(config.network, repository, blockchain, sync_service)` in `main.rs` and pass it into `CliController::new(...)`.

#### 25. `dns_nostr_wallet` Contract READMEs (Modify)

- **Target Files:** `dns_nostr_wallet/README.md`, `dns_nostr_wallet/src/README.md`, `dns_nostr_wallet/src/domain/README.md`, `dns_nostr_wallet/src/application/README.md`, `dns_nostr_wallet/src/adapters/README.md`
- **Type / Scope:** Crate & Directory Contract READMEs
- **Rationale:** Keeps wallet contracts aligned with `wallet token mint <label>`, `dns_nostr_token_output.rs`, `MintTokenUsecase`, `dns_nostr_token_outputs`, and `RpcBlockchainAdapter`'s `-26` hint.
- **Proposed Changes:** Update `Overview`, `Interface`, `Invariants`, and `Side Effects` across all five files (noting update/transfer/revoke/listing and historical Token UTXO scanning remain deferred).

---

### Phase 4: Wallet E2E Suite & Top-Level Documentation

**Checkpoint after Phase 4:** `just build && just test && just test-e2e` (all 5 `dns_nostr_server_e2e` and all 16 `dns_nostr_wallet_e2e` scenarios pass).

#### 26. `end_to_end/src/dns_nostr_wallet_e2e/token_e2e/mod.rs` (Create)

- **Type / Scope:** Wallet E2E Feature Suite Runner
- **Rationale:** Groups atomic `wallet token mint` black-box CLI scenarios following the `dns_nostr_wallet_e2e` feature-folder layout.
- **Proposed Changes:** Declare and execute `mints_sequentially_and_isolates_token_utxos`, `rejects_invalid_label`, and `rejects_insufficient_funds` via `report_step`.

#### 27. `end_to_end/src/dns_nostr_wallet_e2e/token_e2e/mints_sequentially_and_isolates_token_utxos.rs` (Create)

- **Type / Scope:** Black-Box Wallet E2E Scenario
- **Rationale:** Verifies end-to-end regtest minting, sequential index progression over `trusted_pending` change, Token UTXO isolation from `wallet balance` and `wallet send`, and on-chain `DnsNostrToken` + P2PKH output scripts without contaminating `BIP39_VECTOR`.
- **Proposed Changes:** Create a fresh wallet via `wallet create` in `TempWalletDir`, fund it with `1.0` BTC, run `wallet token mint alice` and `wallet token mint bob` sequentially before mining, verify bare 64-hex `txid`s, verify `wallet balance` excludes both `minimal_non_dust()` outputs, send `0.25` BTC to a second fresh wallet and verify the send transaction spends neither `(tx1_txid, 0)` nor `(tx2_txid, 0)`, mine 1 block, fetch raw mint transactions via `RegtestBitcoinClient::get_raw_transaction`, assert `tx2` spends `(tx1_txid, 1)`, and assert each `output[0]` parses via `DnsNostrToken::try_from_txout`, equals `script_pubkey.minimal_non_dust()`, and ends with two distinct 25-byte `Script::is_p2pkh()` trailing locking scripts (verified by comparing the envelope prefix against `token.to_script_pubkey(&ScriptBuf::new_p2pkh(&PubkeyHash::all_zeros()))` and checking `Script::from_bytes(&script_bytes[script_bytes.len() - 25..]).is_p2pkh()`).

#### 28. `end_to_end/src/dns_nostr_wallet_e2e/token_e2e/rejects_invalid_label.rs` & `rejects_insufficient_funds.rs` (Create)

- **Type / Scope:** Black-Box Wallet E2E Scenarios
- **Rationale:** Verifies CLI exit status and `stderr` diagnostics on invalid labels (zero wallet created) and unfunded wallets.
- **Proposed Changes:**
  - `rejects_invalid_label.rs`: invoke `wallet token mint Bad_Label` in an empty `TempWalletDir`; assert non-zero exit, non-empty `stderr`, empty `stdout`, and no `wallet.sqlite` file created.
  - `rejects_insufficient_funds.rs`: initialize a wallet via `wallet create` without funding; invoke `wallet token mint alice`; assert non-zero exit with `"insufficient funds"` on `stderr` and empty `stdout`.

#### 29. `end_to_end/src/dns_nostr_wallet_e2e/mod.rs` & `end_to_end` Contract READMEs (Modify)

- **Target Files:** `end_to_end/src/dns_nostr_wallet_e2e/mod.rs`, `end_to_end/README.md`, `end_to_end/src/README.md`, `end_to_end/src/dns_nostr_wallet_e2e/README.md`
- **Type / Scope:** Wallet E2E Suite Runner & Contract READMEs
- **Rationale:** Wires `token_e2e` into `dns_nostr_wallet_e2e::run_all` and updates scenario counts (from 13 scenarios across 5 features to 16 scenarios across 6 features).
- **Proposed Changes:** Declare `mod token_e2e;` and add `passed += token_e2e::run_all(&wallet_cli, bitcoin_client)?;` in `mod.rs`; update `Overview`, `Interface`, and `Invariants` across the three `end_to_end` READMEs (noting `dns_nostr_token` usage for verifying mined `output[0]` inscriptions while keeping zero dependency on `dns_nostr_server_e2e`).

#### 30. `docs/domain.md`, `AGENTS.md` & Root `README.md` (Modify)

- **Type / Scope:** Canonical Domain Model, Agent Reference & User-Facing Documentation
- **Rationale:** Keeps domain terminology, architecture descriptions, and CLI usage synchronized with the implementation.
- **Proposed Changes:**
  - `docs/domain.md`: Add `ScriptPush`, `TokenOutputStatus`, `DnsNostrTokenOutput`, and `MintTokenUsecase`; update `Label`, `Inscription Section`, `Inscription`, `DnsNostrToken`, `DnsNostrWallet`, `NameTokenWalletRepository`, and the High-Level Domain Model diagram (`Bytes` -> `ScriptPush`, plus read-side `<= 520`-byte push invariant).
  - `AGENTS.md`: Update top WIP callout, architecture summary (noting `wallet token mint` is built while update/transfer/revoke/listing and historical Token UTXO scanning remain pending), and the `just wallet` command usage (`just wallet ... | token mint <label>`).
  - `README.md`: Move DNS-Nostr token creation out of `(planned)` under Features and add `cargo run -p dns_nostr_wallet -- wallet token mint <LABEL>` to the Wallet CLI block.

---

### Verification Plan

- **Compilation / Build:** `just build` (`cargo build --workspace`) — zero compiler errors or warnings across `name_token`, `dns_nostr_token`, `dns_nostr_server`, `dns_nostr_wallet`, and `end_to_end`.
- **Offline Unit Tests:** `just test` (`cargo test --workspace`) — verifies:
  - `ScriptPush` `<= 520`-byte boundaries and `Vec<u8>`-compatible `serde` (`events_json` fixture compatibility in `dns_nostr_server`).
  - `Inscription::to_script_pubkey` round-trip symmetry across boundary payload sizes (`0`, `1`-byte `0x00`/`0x01..=0x10`/`0x81`, `76`, `256`, `520` bytes) and rejection of empty/SegWit/P2SH locking scripts, `> 10,000`-byte scripts, `> 201` static non-push opcodes, `> 520`-byte locking-script pushes, and malformed locking scripts.
  - `NameToken::verify_mint_transaction` acceptance of 1-output and 2-output mints and rejection of empty inputs, prevout count mismatches, inscribed inputs, missing/mismatched `output[0]`, and inscribed `output[1..]`.
  - `DnsNostrWallet` mint building (deterministic `BIP39_VECTOR` / `ALICE_NOSTR_PUBLIC` / `0x6E616D65/0..1` vectors, `TxOrdering::Untouched`, `minimal_non_dust()`, BIP 84 balance isolation), local duplicate-`<label>` rejection, eviction re-enablement, `unconfirmed_txids()` union for conflicted mints, BDK-first `apply_block_connected_to` error atomicity, and confirmation/reorg/eviction status transitions.
  - `MintTokenUsecase` fail-fast validation, 2-save persistence flow (no index or change address consumed on insufficient funds or failed broadcast; `BroadcastSucceededButPersistFailed` on Save #2 failure), and atomic `SqliteNameTokenWalletRepository` transactions (`0..=0x8000_0000` boundary, `CorruptedState` detection).
- **Full-Stack End-to-End Suite:** `just test-e2e` — starts Docker (`bitcoin-core` regtest with `-acceptnonstdtxn=1` + `nostr-relay`), builds `dns_nostr_server` and `dns_nostr_wallet`, and runs all 5 `dns_nostr_server_e2e` scenarios (exercising `DnsNostrToken::to_script_pubkey` across token-lifecycle scenarios) plus all 16 `dns_nostr_wallet_e2e` scenarios (including `token_e2e/`).
