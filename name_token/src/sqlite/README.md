# name_token::sqlite

## Overview
Optional (`#[cfg(feature = "sqlite")]`) SQLite infrastructure adapter implementing `name_token::NameTokenRepository`. Shared by `dns_nostr_server` and `dns_nostr_wallet` (for `<wallet_dir>/name-tokens.sqlite`). Core `name_token` domain modules never import this submodule.

## Interface
- [`mod.rs`](./mod.rs): declares `sqlite_name_token_repository` and re-exports `SqliteNameTokenRepository`, `SqliteRepositoryError`.
- [`sqlite_name_token_repository.rs`](./sqlite_name_token_repository.rs): `SqliteRepositoryError { CreateParentDir(std::io::Error), Sqlite(rusqlite::Error), LockPoisoned }`, `SqliteNameTokenRepository` (`Clone`), `open(impl AsRef<Path>) -> Result<Self, SqliteRepositoryError>`, `in_memory() -> Result<Self, SqliteRepositoryError>`, and the synchronous fallible `NameTokenRepository` implementation (`Result<_, NameTokenRepositoryError>`).

## Invariants
- `SqliteNameTokenRepository::open` creates missing parent directories via `std::fs::create_dir_all`, enables `PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA busy_timeout = 5000;`, defines `chain_checkpoints(height INTEGER PRIMARY KEY, blockhash CHAR(64) NOT NULL)` and `name_tokens(first_txid, first_vout, label_hex, events_json, last_txid, last_vout)`, retains `DROP TABLE IF EXISTS` for legacy `state` and `name_token_versions`, and creates lookup indexes `idx_name_tokens_label_hex` and `idx_name_tokens_last_outpoint`.
- Malformed persisted rows or poisoned mutexes return `NameTokenRepositoryError::CorruptedState`; SQLite errors return `NameTokenRepositoryError::Storage` without panicking.

## Side Effects
- Disk: creates missing parent directories and opens/writes the SQLite database (plus `-wal`/`-shm` sidecars) at the configured path.

## Verification
- Run: `cargo test -p name_token --features sqlite`
