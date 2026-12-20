# name_token (src)

## Overview
Core Name-Token domain library. Enforces Bitcoin's `<= 520`-byte script-push limit (`ScriptPush`), parses and serializes Name-Token inscriptions on Bitcoin `TxOut` scripts, models token lifecycles (mint / update / revoke) and Same-Index Chain mint layout verification, and applies Bitcoin blocks to a persistence port, handling chain reorganizations. It has no infrastructure dependencies: storage is abstracted by `NameTokenRepository`. `src/bin/` exists but is empty.

## Interface
- [`lib.rs`](./lib.rs): declares modules (including `#[cfg(feature = "sqlite")] pub mod sqlite`) and re-exports `ScriptPush`, `ScriptPushError`, `Inscription`, `InscriptionSection`, `InscriptionScriptError`, `NameToken`, `NameTokenEvent`, `UpdateNameTokenError`, `MintTransactionError`, `NameTokenRepository`, `NameTokenRepositoryError`, `NameTokenService`, `NameTokenServiceError`, `Label`, `Position`, `InMemoryNameTokenRepository`.
- [`script_push.rs`](./script_push.rs): `MAX_SCRIPT_ELEMENT_SIZE` (`520`), `ScriptPushError::ExceedsMaxElementSize { len, max }`, `ScriptPush(Vec<u8>)` (`try_from_bytes`, `TryFrom<Vec<u8>>`, `TryFrom<&[u8]>`, `as_bytes`, `as_push_bytes`, `len`, `is_empty`, `AsRef<[u8]>`, byte-slice/array `PartialEq`; derives `Ord`, `Hash`, `Serialize`, `Deserialize` with `Vec<u8>` JSON integer-array compatibility).
- [`label.rs`](./label.rs): `Label(ScriptPush)` newtype (`try_new`, `From<ScriptPush>`, `TryFrom<Vec<u8>>`, `TryFrom<&[u8]>`, `as_bytes`, `as_push_bytes`, `AsRef<[u8]>`, `PartialEq<[u8]>`, `PartialEq<&[u8]>`); derives `Ord`, `Hash`, `Serialize`, `Deserialize`.
- [`position.rs`](./position.rs): `Position::new(BlockId, blockindex, OutPoint)` with getters `block_id`, `block_height`, `block_hash`, `blockindex`, `outpoint`, `txid`, `vout`. Derives `Ord`.
- [`inscription.rs`](./inscription.rs): `InscriptionScriptError::{MalformedLockingScript, ExceedsMaxElementSize, ExceedsMaxScriptSize, ExceedsMaxOps}`, `InscriptionSection { protocol: ScriptPush, arguments: Vec<ScriptPush> }` (+ `new`), `Inscription { label, sections }`, `Inscription::from_txout(&TxOut) -> Option<Inscription>`, `Inscription::from_txout_with_locking_script(&TxOut) -> Option<(Inscription, &Script)>`, `Inscription::to_script_pubkey(&self, locking_script: &Script) -> Result<ScriptBuf, InscriptionScriptError>`.
- [`name_token.rs`](./name_token.rs): `NameTokenEvent::{Minted, Updated, Revoked}` (+ `position()`), `NameToken` (`new`, `label`, `events`, `first_position`, `last_position`, `last_outpoint`, `inscription`, `is_revoked`, `has_minted`, `protocol_args(&[u8]) -> Option<&[ScriptPush]>`, `update`, `revoke`, `process_same_index_chain`, `verify_mint_transaction`, `select_root_token`, `undo_block_events`), `UpdateNameTokenError::{LabelMismatch, Revoked, StaleInscription}`, `MintTransactionError::{MissingInputs, PrevoutCountMismatch, InscribedInput, MissingTokenOutput, MissingTokenInscription, InscriptionMismatch, UnexpectedInscribedOutput}`.
- [`name_token_repository.rs`](./name_token_repository.rs): `NameTokenRepositoryError { CorruptedState(String), Storage(String) }` and synchronous fallible `NameTokenRepository` trait (port) returning `Result<_, NameTokenRepositoryError>`: `get_name_token_by_outpoint`, `get_name_tokens_by_label`, `save_block_updates`, `get_name_tokens_by_block`, `undo_block_updates`, `get_chain`.
- [`name_token_service.rs`](./name_token_service.rs): `NameTokenServiceError { MissingGenesis, Repository(NameTokenRepositoryError), ChainUpdate(String) }`, synchronous `NameTokenService::new(Box<dyn NameTokenRepository>) -> Result<Self, NameTokenServiceError>`, `apply_block_connected_to(&Block, height, connected_to: BlockId) -> Result<(), NameTokenServiceError>`, `get_name_token(&[u8]) -> Result<Option<NameToken>, NameTokenServiceError>`, `tip() -> Option<CheckPoint>`, `genesis_hash() -> Option<BlockHash>`.
- [`in_memory_name_token_repository.rs`](./in_memory_name_token_repository.rs): `InMemoryNameTokenRepository` (`Default`), a `Mutex`-guarded in-memory implementation of `NameTokenRepository`.
- [`sqlite`](./sqlite/README.md): optional `#[cfg(feature = "sqlite")]` SQLite infrastructure adapter (`SqliteNameTokenRepository`, `SqliteRepositoryError`).

## Invariants
- `ScriptPush` enforces `len <= 520` (`MAX_SCRIPT_ELEMENT_SIZE`) at construction and deserialization while preserving `Vec<u8>` JSON integer-array `serde` encoding.
- An inscription is `OP_FALSE OP_IF <"name"> <label> [OP_NOP <protocol> <args…>]… OP_ENDIF`; `OP_NOP` separates sections, `OP_ENDIF` ends the last. On read (`Inscription::from_txout`), any other opcode, missing label, non-`"name"` header, or `> 520`-byte script push returns `None` (extra push-bytes arguments after `<label>` inside the `"name"` header section are ignored).
- On write (`Inscription::to_script_pubkey`), any well-formed locking script (including an empty script) is accepted and appended verbatim; malformed locking scripts (`MalformedLockingScript`), `> 520`-byte pushes inside `locking_script` (`ExceedsMaxElementSize`), combined script length `> 10,000` bytes (`ExceedsMaxScriptSize`), and static non-push opcode count `> 201` (`ExceedsMaxOps`) are rejected. Data pushes always use explicit push opcodes (`push_slice`) so 1-byte numeric values (`0x01..=0x10`, `0x81`) round-trip through `Inscription::from_txout`.
- `NameToken::verify_mint_transaction` verifies `!tx.input.is_empty()`, `spent_prevouts.len() == tx.input.len()`, zero inscribed prevouts, `tx.output[0]` matching `expected`, and zero inscribed outputs in `tx.output[1..]` without prescribing a specific locking script or dust value.
- `Position` ordering is derived field-wise: `block_id`, then `blockindex`, then `outpoint`.
- `NameToken::update` fails with `LabelMismatch`, `Revoked`, or `StaleInscription` (new position not strictly greater than `last_position`), checked in that order.
- `process_same_index_chain` pairs the Nth input with the Nth output: no input/inscription → mint; input only → revoke; both → update. On `LabelMismatch` it revokes and mints; on `Revoked` it mints; on `StaleInscription` it returns nothing.
- `select_root_token` picks the non-revoked token of the label with the smallest `first_position` (First Confirmed Rule).
- `NameTokenService::get_name_token` returns `None` for `> 520`-byte label slices.
- `first_position` / `last_position` panic if a token has no events.
- `NameTokenService::apply_transaction` iterates `max(inputs, outputs)` indices; each position's outpoint is `(txid, index)`. Within a block, pending updates are consulted by `last_outpoint` before the repository.
- Reorg: if the stored tip differs from `connected_to`, all blocks above `connected_to.height` are undone (events removed via `undo_block_events`; tokens with no remaining events are dropped) before the new block is applied.
- Startup validation: if persisted checkpoints returned by `get_chain` are non-empty but lack height `0`, `NameTokenService::new` returns `Err(NameTokenServiceError::MissingGenesis)` instead of falling back to an empty chain.
- A `LocalChain` is created when rebuilt from `get_chain` in `new`, when the first applied block has `height == 0`, or when the first applied block has `height > 0` and `connected_to.height == 0` (in which case `(connected_to.hash, 0)` is persisted before `(block_hash, height)` and both checkpoints seed `LocalChain`). If `height > 0 && connected_to.height > 0`, `chain` remains `None`.
- `NameTokenRepository` implementors must be `Send + Sync`; `save_block_updates` and `undo_block_updates` are documented as atomic.

## Side Effects
- `NameTokenService` mutates its internal `Mutex<Option<LocalChain>>` and calls repository writes `save_block_updates` / `undo_block_updates`; reads via `get_chain` in `new`.
- `InMemoryNameTokenRepository` mutates only in-process state (`Mutex`); no disk or network access.
- No other file performs I/O.

## Verification
- Run: `cargo test -p name_token --all-features`
