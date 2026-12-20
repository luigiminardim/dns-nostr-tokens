# Synchronous `NameTokenService` and Global Name-Token Tracking in `dns_nostr_wallet`

*   **Author:** Luigi Minardi
*   **Status:** Implemented
*   **Date:** 2026-12-16

--------------------------------------------------------------------------------

## Overview

`dns_nostr_wallet` manages Bitcoin funds and wallet-owned Name-Tokens, while `name_token::NameTokenService` implements global Name-Token indexing and **First-is-Root Uniqueness** conflict resolution. Today, `dns_nostr_wallet` only tracks its own Token UTXOs on derivation chain `m/44'/coin'/0'/0x6E616D65/i`. Because it does not observe Name-Tokens minted by other wallets, it cannot tell whether a label is globally registered or whether an owned token is the authoritative root. Meanwhile, `NameTokenRepository`, `NameTokenService`, and `DnsNostrService` expose `async` interfaces even though every implementation runs synchronously.

This design covers a prerequisite refactor ahead of token transfers ([Issue #39](https://github.com/luigiminardim/dns-nostr-tokens/issues/39#issuecomment-7750339594)):

1.  Make `NameTokenRepository`, `NameTokenService`, and `DnsNostrService` synchronous and fallible via a domain `NameTokenRepositoryError` (`Result`), eliminating `.unwrap()` panics in `SqliteNameTokenRepository`.
2.  Move `SqliteNameTokenRepository` from `dns_nostr_server` into `name_token` as an infrastructure submodule (`name_token::sqlite`, feature-gated behind a `sqlite` Cargo feature) so both `dns_nostr_server` and `dns_nostr_wallet` share one SQLite implementation without adding a new workspace crate.
3.  Run an independent `NameTokenService` outside the `DnsNostrWallet` aggregate, persisted to a separate `<wallet_dir>/name-tokens.sqlite` database (public chain state only), leaving `wallet.sqlite` and `DnsNostrWallet` unchanged in schema and focused strictly on private wallet state.
4.  Enforce global First-is-Root state across `wallet token-mint`, `wallet token-list`, and `wallet dns-publish`.

## The Problem

Name-Token uniqueness on Bitcoin is governed by **First-is-Root Uniqueness**: among all non-revoked Name-Tokens for the same label across the entire blockchain, only the earliest confirmed one (smallest `first_position()`) is valid. `dns_nostr_server` enforces this rule by indexing every confirmed block with `NameTokenService`, but `dns_nostr_wallet` currently has no global view of the blockchain:

*   **Blindness to other wallets' tokens:** `wallet token-mint <label>` only checks whether *this* wallet already holds an active token for `<label>`. A user can spend fees minting a label that another wallet already registered on-chain, producing a non-root duplicate that `dns_nostr_server` will ignore.
*   **Ambiguous ownership status:** `wallet token-list` reports confirmation status (`pending` or `confirmed`) but cannot tell the user whether an owned token is the global valid root or a non-root duplicate.
*   **Misleading DNS publishing:** `wallet dns-publish <label> --zone-file <path>` allows publishing a Nostr zone event for a wallet-owned duplicate even when another wallet (or an earlier name-only token in the same wallet) holds the global valid root. The publish succeeds locally, yet `dns_nostr_server` resolves the root token's Nostr pubkey instead.
*   **Blocked token transfers (Issue #39):** Incoming transfers break local-only tie-breaking. A valid root token minted at block 10 and transferred into the wallet at block 50 has a newer UTXO confirmation height than a non-root duplicate minted at block 20. Without global lineage tracking (`first_position()` and `last_outpoint()`), the wallet cannot identify which owned UTXO is the authoritative root.
*   **Unnecessary `async` boundary on `NameTokenService`:** Both `InMemoryNameTokenRepository` and `SqliteNameTokenRepository` execute synchronously. Keeping `NameTokenRepository`, `NameTokenService`, and `DnsNostrService` `async` forces `dns_nostr_wallet` (which is synchronous) to bridge through a Tokio runtime just to reuse domain logic that performs no asynchronous I/O.
*   **Complexity of atomic staged persistence:** Earlier attempts to embed `NameTokenService` inside `DnsNostrWallet` with single-transaction `wallet.sqlite` atomicity required a custom `StagedNameTokenRepository` (dual in-memory indexes, upsert/tombstone delta tracking, eager full-table loading on every CLI invocation, and a breaking `wallet.sqlite` schema version bump). Because global Name-Token state is public, rebuildable blockchain data, coupling its persistence atomically to private wallet UTXO state adds complexity without proportional benefit.

## Goals

*   Convert `NameTokenRepository`, `NameTokenService`, and `DnsNostrService` from `async` to synchronous and return explicit `Result` errors (`NameTokenRepositoryError` / `NameTokenServiceError`), removing `async-trait` and the `tokio` dev-dependency from `name_token` and `dns_nostr_token`. Update `dns_nostr_server` to eliminate panics in `SqliteNameTokenRepository` and map lookup errors in `NostrAuthority`, and update `end_to_end` accordingly.
*   Move `SqliteNameTokenRepository` into `name_token` as an infrastructure submodule (`name_token::sqlite`, behind a `sqlite` Cargo feature) and reuse it in both `dns_nostr_server` and `dns_nostr_wallet`.
*   Keep `DnsNostrWallet` and `wallet.sqlite` focused on private wallet state (BDK wallet + owned `name_token_outputs`, rollback journal mode, `0600` permissions, no breaking schema migration), while storing global Name-Tokens in a separate `<wallet_dir>/name-tokens.sqlite` database managed by an independent `NameTokenService` outside `DnsNostrWallet`.
*   Sync `NameTokenService` from block `0` via Bitcoin Core RPC on all wallet commands (`create`, `import`, `address`, `balance`, `send`, `token-mint`, `token-list`, `dns-publish`), using `NameTokenService`'s own `chain_checkpoints` so wallet and global Name-Token indexes converge independently after any crash or reorg.
*   Remove `tip_anchor` (`fetch_tip_anchor` / `apply_tip_anchor`) and the pass-through `SyncService` so all wallet commands call `BlockchainPort` directly.
*   Reject `wallet token-mint <label>` whenever any confirmed on-chain Name-Token holds `<label>` or the local wallet has a pending mint for `<label>`, distinguishing global-root conflicts from local-pending conflicts in error output.
*   Extend `wallet token-list` JSON output with an explicit root-validity status field (`"valid" | "non_root" | "pending"`) computed from the global root's `last_outpoint()`, while continuing to display all active wallet-owned tokens (including non-root duplicates).
*   Restrict `wallet dns-publish <label> --zone-file <path>` to succeed only when the wallet owns the confirmed global valid root token (`root.last_outpoint()`), rejecting non-root duplicates and pending mints superseded by an existing confirmed global root.
*   Update affected unit tests, E2E suites, CLI `--help` text, `docs/domain.md`, `AGENTS.md`, `README.md`, and directory `README.md` contracts.

## Non-Goals

*   Atomic single-transaction updates across `wallet.sqlite` and `name-tokens.sqlite`.
*   Implementing `wallet token-address` and `wallet token-send` (Issue #39) — deferred to a follow-up after this refactor lands.
*   Implementing `wallet token-update` (Issue #38) or `wallet token-revoke` (Issue #40).
*   Creating a separate workspace crate for the SQLite `NameTokenRepository` adapter.
*   Mainnet/testnet protocol activation heights, chunked initial block download (IBD) checkpointing, pruned-node (`prune > 0`) support, or interactive sync progress indicators.

## Open Questions

None.

## Critical User Journeys (CUJs)

### CUJ 1: Prevent Minting an Already-Registered Global Label

*   **Given**: Wallet A has minted and confirmed a Name-Token for `"alice"` (either a DNS-Nostr Token or a generic name-only Name-Token). Wallet B is newly created via `wallet create` and funded with Standard UTXOs.
*   **When**: The user runs `wallet token-mint alice` on Wallet B.
*   **Then**: Wallet B syncs both its wallet state and its independent `name-tokens.sqlite` index from block `0`, detects that `"alice"` is already held by a confirmed global Name-Token on-chain, and rejects the mint before fee estimation or transaction construction with an error naming the global root outpoint. No transaction is broadcast and no fees are spent.

### CUJ 2: Inspect Root Validity of Owned Tokens

*   **Given**: Wallet A holds three active Token UTXOs: `"alpha"` (confirmed as the global valid root), `"beta"` (confirmed, but Wallet B holds an earlier confirmed root for `"beta"`), and `"gamma"` (broadcasted locally, not yet confirmed).
*   **When**: The user runs `wallet token-list` on Wallet A.
*   **Then**: Wallet A syncs both its wallet state and `name-tokens.sqlite`, and the JSON output lists all three active wallet-owned tokens with validity statuses `"valid"` for `"alpha"`, `"non_root"` for `"beta"`, and `"pending"` for `"gamma"`.

### CUJ 3: Reject DNS Publishing for Non-Root Tokens

*   **Given**: Wallet A holds a confirmed non-root duplicate DNS-Nostr Token for `"beta"` (while Wallet B holds the confirmed global root), or Wallet A holds both a name-only global root at `blockindex 0` and a DNS-Nostr duplicate at `blockindex 1`, or Wallet A holds a pending mint for `"beta"` while Wallet B already holds the confirmed global root.
*   **When**: The user runs `wallet dns-publish beta --zone-file zone.txt` on Wallet A.
*   **Then**: Wallet A syncs both its wallet state and `name-tokens.sqlite`, and rejects publishing without contacting the Nostr relay, reporting that this wallet does not hold the confirmed global valid root (citing the global root outpoint when held by a non-matching UTXO).

### CUJ 4: Reorg Rollback Restores Accurate Global State

*   **Given**: Wallet A has synced a block containing a confirmed Name-Token for `"delta"` (minted by Wallet B) into `name-tokens.sqlite`.
*   **When**: The chain reorganizes to disconnect that block and Wallet A runs `wallet token-list` or `wallet token-mint delta`.
*   **Then**: `NameTokenService` rolls back the disconnected block in `name-tokens.sqlite` independently of `wallet.sqlite`. `"delta"` is no longer globally registered, and `wallet token-mint delta` can proceed.

### CUJ 5: Existing `wallet.sqlite` Files Continue Working Without Migration

*   **Given**: A user upgrades to this version while an existing `wallet.sqlite` file is already present on disk (with no `name-tokens.sqlite` yet).
*   **When**: The user runs any syncing wallet command (e.g., `wallet balance` or `wallet token-list`).
*   **Then**: `wallet.sqlite` opens without schema errors or migration, and `dns_nostr_wallet` initializes `<wallet_dir>/name-tokens.sqlite` and syncs global Name-Tokens from block `0`.

--------------------------------------------------------------------------------

## Technical Plan (Architecture)

The refactor is organized into five parts that preserve Clean Architecture (dependencies pointing inward; domain ports defined in inner layers; composition roots in `main.rs`) and Domain-Driven Design boundaries.

### 1. Synchronous `NameTokenRepository`, `NameTokenService`, and `DnsNostrService`

All current implementations of `NameTokenRepository` (`InMemoryNameTokenRepository` and `SqliteNameTokenRepository`) execute synchronously behind a `Mutex`. Removing `async` eliminates runtime bridging overhead in `dns_nostr_wallet` and simplifies `dns_nostr_server`.

*   **`name_token::NameTokenRepository`:** Remove `#[async_trait]` and `async` from all six trait methods (`get_name_token_by_outpoint`, `get_name_tokens_by_label`, `save_block_updates`, `get_name_tokens_by_block`, `undo_block_updates`, `get_chain`). Introduce `pub enum NameTokenRepositoryError { CorruptedState(String), Storage(String) }` (aligning with `WalletRepositoryError`) and have all six methods return `Result<T, NameTokenRepositoryError>`.
*   **`name_token::NameTokenService`:**
    *   Add `NameTokenServiceError::Repository(NameTokenRepositoryError)` and `NameTokenServiceError::ChainUpdate(String)`.
    *   Make `new`, `apply_block_connected_to`, `get_name_token`, and internal helpers (`apply_transaction`, `apply_same_index_chain`, `find_name_token_by_outpoint`) synchronous and fallible, returning `Result<_, NameTokenServiceError>`.
    *   Retain `tip(&self) -> Option<CheckPoint>` and `genesis_hash(&self) -> Option<BlockHash>` for reading the service's persisted `LocalChain` state (returning `None` before genesis is indexed).
    *   Stop swallowing `LocalChain` mutation errors inside `apply_block_connected_to`: propagate errors from `chain.disconnect_from(...)`, `LocalChain::from_blocks(...)`, and `chain.insert_block(...)` as `NameTokenServiceError::ChainUpdate`.
*   **`dns_nostr_token::DnsNostrService`:** Make `get_token(&self, label: &Label) -> Result<Option<DnsNostrToken>, NameTokenServiceError>` synchronous (propagating repository errors while returning `Ok(None)` when no root exists or the root Name-Token lacks a valid `"dns-nostr"` section).
*   **Crate dependencies:** Remove `async-trait` and dev-dependency `tokio` from `name_token/Cargo.toml` (converting `#[tokio::test]` to `#[test]`), and remove `async-trait` from `dns_nostr_token/Cargo.toml`. Retain `async-trait` in the workspace `Cargo.toml` and `dns_nostr_server/Cargo.toml` because `hickory_server::authority::Authority` still requires it.
*   **`dns_nostr_server` adapters:**
    *   Update `GetDnsNostrToken::get_token(&self, label: &CoreLabel) -> Result<Option<DnsNostrToken>, NameTokenServiceError>` in `nostr_authority.rs` (dropping `std::future::Future`), and map `Err(_)` in `NostrAuthority::get_zone_file` to `LookupError::ResponseCode(ResponseCode::ServFail)` rather than treating storage errors as `NXDOMAIN`.
    *   Update `BlockchainWatcher::sync_blocks` and `main.rs` to call `NameTokenService::new` and `apply_block_connected_to` synchronously and handle `Result<(), NameTokenServiceError>`.

### 2. Shared `name_token::sqlite` Infrastructure Submodule

Move `SqliteNameTokenRepository` and `SqliteRepositoryError` from `dns_nostr_server` into `name_token` as an optional infrastructure submodule (`name_token/src/sqlite/`):

*   **Feature gate:** Add `rusqlite = { version = "0.31.0", features = ["bundled"], optional = true }`, `serde_json = { workspace = true, optional = true }`, and `[features] sqlite = ["dep:rusqlite", "dep:serde_json"]` to `name_token/Cargo.toml`. Export `#[cfg(feature = "sqlite")] pub mod sqlite;` from `name_token/src/lib.rs`.
*   **Inward dependency direction:** Core `name_token` domain modules (`NameToken`, `NameTokenRepository`, `NameTokenService`) never import `name_token::sqlite`. Only `name_token::sqlite` imports `NameTokenRepository` and domain types. Crates that do not need SQLite (such as `dns_nostr_token`) compile `name_token` without `rusqlite`.
*   **Fallible SQLite adapter:** `SqliteNameTokenRepository::open` creates missing parent directories (via `std::fs::create_dir_all`), configures WAL mode (`PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA busy_timeout = 5000;`), stores `chain_checkpoints` and `name_tokens` (with `idx_name_tokens_label_hex` and `idx_name_tokens_last_outpoint`), and returns `Result<_, NameTokenRepositoryError>` across all six `NameTokenRepository` methods (mapping SQLite errors and poisoned `Mutex::lock()` calls to `Storage`, and malformed hex/JSON/event rows to `CorruptedState`, with zero `.unwrap()` / `.expect()` calls).
*   **Consumers:**
    *   `dns_nostr_server` enables `name_token = { path = "../name_token", features = ["sqlite"] }`, removes its direct `rusqlite` dependency and `dns_nostr_server/src/sqlite_name_token_repository.rs`, and imports `name_token::sqlite::{SqliteNameTokenRepository, SqliteRepositoryError}`.
    *   `dns_nostr_wallet` enables `name_token = { path = "../name_token", features = ["sqlite"] }` and uses `name_token::sqlite::SqliteNameTokenRepository` for `<wallet_dir>/name-tokens.sqlite`.

### 3. Independent `NameTokenService` and `name-tokens.sqlite` in `dns_nostr_wallet`

Global Name-Token indexing is decoupled from the `DnsNostrWallet` aggregate and from `wallet.sqlite`:

```text
                ┌──────────────────────────────────────────────────────┐
                │          dns_nostr_wallet (Use Cases / main.rs)      │
                │                                                      │
                │  blockchain.sync(&mut wallet, &name_token_service)   │
                │             │                        │               │
                │             ▼                        ▼               │
                │  ┌─────────────────────┐  ┌───────────────────────┐  │
                │  │   DnsNostrWallet    │  │   NameTokenService    │  │
                │  │  (private state)    │  │ (global First-is-Root)│  │
                │  │  - BDK LocalChain   │  │  - own LocalChain     │  │
                │  │  - owned Token UTXOs│  │  - SqliteNameTokenRepo│  │
                │  └──────────┬──────────┘  └───────────┬───────────┘  │
                └─────────────┼─────────────────────────┼──────────────┘
                              │ single tx on save()     │ per-block tx
                              ▼                         ▼
                ┌─────────────────────────┐ ┌──────────────────────────┐
                │ wallet.sqlite (0600)    │ │ name-tokens.sqlite (WAL) │
                │ - rollback journal mode │ │ - public chain data only │
                │ - dns_nostr_wallet      │ │ - chain_checkpoints      │
                │ - bdk_* tables          │ │ - name_tokens (+indexes) │
                │ - name_token_outputs    │ └──────────────────────────┘
                └─────────────────────────┘
```

*   **Storage paths (`EnvironmentConfig`):** Keep `db_path()` pointing to `<wallet_dir>/wallet.sqlite` and add `name_tokens_db_path()` pointing to `<wallet_dir>/name-tokens.sqlite`.
*   **No `wallet.sqlite` schema change:**
    *   `wallet.sqlite` retains its existing tables (`dns_nostr_wallet`, `bdk_*`, `name_token_outputs`), rollback journal mode, `0600` file permissions, and `PRAGMA busy_timeout = 5000;` — with **no** `name_tokens` table and **no** breaking `PRAGMA user_version` bump.
    *   `DnsNostrWallet` stays decoupled from `NameTokenService` and global token state; `DnsNostrWallet::apply_block_connected_to` only updates BDK `LocalChain` and owned `name_token_outputs`.
*   **Independent sync in `BlockchainPort` and `RpcBlockchainAdapter`:**
    *   Update `BlockchainPort::sync(&self, wallet: &mut DnsNostrWallet, name_token_service: &NameTokenService) -> Result<(), BlockchainError>`.
    *   Inside `RpcBlockchainAdapter::sync`:
        1.  Verify Bitcoin Core's genesis hash matches `wallet.genesis_hash()`. If `name_token_service.genesis_hash()` is `Some(stored)`, also verify `stored == wallet.genesis_hash()` (returning `BlockchainError::GenesisMismatch` on mismatch).
        2.  Sync `wallet` from `wallet.latest_checkpoint()` via `bdk_bitcoind_rpc::Emitter`, then reconcile evicted unconfirmed transactions from the mempool.
        3.  Sync `name_token_service` from `name_token_service.tip()` (or genesis checkpoint `LocalChain::from_genesis_hash(wallet.genesis_hash()).0.tip()` when empty) via a second `Emitter`, feeding each block to `name_token_service.apply_block_connected_to(&emission.block, emission.block_height(), emission.connected_to())` (mapping `NameTokenServiceError` to `BlockchainError::ChainUpdate`).
        4.  Verify that `Some(wallet.latest_checkpoint().block_id()) == name_token_service.tip().map(|cp| cp.block_id())`; if the two tips diverged (e.g., a block was mined or a reorg occurred between steps 2 and 3), return `Err(BlockchainError::ChainUpdate(...))` so the command fails fast instead of acting on skewed state.
    *   Because each store syncs from its own persisted checkpoint, a crash or RPC failure mid-sync leaves both stores recoverable: the next command's `sync()` converges both to the same chain tip without replaying already-applied blocks.
*   **Composition root (`dns_nostr_wallet/src/main.rs`):**
    *   Parse CLI arguments first (so `--help` and invalid arguments do not touch disk), then open `SqliteNameTokenRepository::open(config.name_tokens_db_path())` (creating `<wallet_dir>` if needed) and construct `Arc<NameTokenService>` via `NameTokenService::new(Box::new(name_token_repository))`.
    *   Pass `Arc::clone(&name_token_service)` into all 8 wallet use cases (`CreateWalletUsecase`, `ImportWalletUsecase`, `GetReceiveAddressUsecase`, `GetBalanceUsecase`, `SendBitcoinUsecase`, `MintTokenUsecase`, `ListTokensUsecase`, `PublishDnsUsecase`).
    *   Each use case validates preconditions (e.g., invalid label, existing wallet on `create`/`import`, network mismatch) before calling `self.blockchain.sync(&mut wallet, &self.name_token_service)?`.

### 4. Removing `tip_anchor` and `SyncService`

*   Remove `fetch_tip_anchor` from `BlockchainPort` and `RpcBlockchainAdapter`, and remove `apply_tip_anchor` from `DnsNostrWallet`.
*   Delete `dns_nostr_wallet/src/domain/sync_service.rs` (`SyncService` and `SyncServiceError`).
*   Update `CreateWalletUsecase` and all other wallet use cases to call `self.blockchain.sync(&mut wallet, &self.name_token_service)?` directly, mapping `BlockchainError` on each use-case error enum.

### 5. Global First-is-Root Command Semantics

All three token commands query `NameTokenService::get_name_token(label.as_bytes())` directly (not `DnsNostrService::get_token`), because a confirmed generic Name-Token without a `"dns-nostr"` section still occupies the global First-is-Root slot for that label. Owned root matching always compares `owned_output.outpoint == root.last_outpoint()` on a `Confirmed` output, preserving compatibility with future updated or transferred tokens (Issue #39).

*   **`wallet token-mint <label>` (`MintTokenUsecase` & `DnsNostrWallet`):**
    *   After syncing and persisting `wallet`, before `estimate_fee_rate()`:
        1.  Query `let global_root = self.name_token_service.get_name_token(label.as_bytes())?;`: if `Some(root)`, fail with `MintTokenUsecaseError::LabelAlreadyRegistered { label, root_outpoint: root.last_outpoint() }`.
        2.  Check local unconfirmed mints via `wallet.has_pending_token_for_label(&label)`: if `true`, fail with `MintTokenUsecaseError::LabelAlreadyPending(label)`.
    *   Pass `global_root.as_ref()` into `DnsNostrWallet::build_and_sign_mint_transaction(label, global_root.as_ref(), fee_rate)` so the aggregate also enforces `WalletError::LabelAlreadyRegistered` and `WalletError::LabelAlreadyPending`.
    *   Update CLI `--help` text to document that concurrent mempool races between wallets resolve via First-is-Root upon confirmation.
*   **`wallet token-list` (`ListTokensUsecase`, `ListedNameToken`, `CliController`):**
    *   Add `pub enum TokenValidityStatus { Valid, NonRoot, Pending }` to `name_token_output.rs` and keep `DnsNostrWallet::active_tokens(&self) -> Vec<OwnedNameToken>` pure and decoupled from `NameTokenService`.
    *   In `ListTokensUsecase::execute`, enrich each `OwnedNameToken` into `ListedNameToken { token: OwnedNameToken, validity: TokenValidityStatus }`:
        *   If the output is `TokenOutputStatus::Pending` -> `TokenValidityStatus::Pending` (pending outputs always report `"pending"` regardless of existing confirmed global roots until confirmation resolves any race).
        *   If `TokenOutputStatus::Confirmed`: query `self.name_token_service.get_name_token(token.label.as_bytes())?`; if `Some(root)` and `root.last_outpoint() == token.outpoint` -> `TokenValidityStatus::Valid`, otherwise -> `TokenValidityStatus::NonRoot`.
    *   Extend `TokenListEntryDto` in `cli_controller.rs` with `validity: &'static str` (`"valid"`, `"non_root"`, `"pending"`), bringing the JSON object to 8 keys, and update `token-list` `--help` text accordingly.
*   **`wallet dns-publish <label> --zone-file <path>` (`PublishDnsUsecase` & `DnsNostrWallet`):**
    *   After syncing and persisting `wallet`, `PublishDnsUsecase` queries `let global_root = self.name_token_service.get_name_token(label.as_bytes())?;` and calls `wallet.sign_dns_zone_event(&label, &zone_file, global_root.as_ref())?`.
    *   In `DnsNostrWallet::sign_dns_zone_event`:
        1.  If `global_root` is `Some(root)`:
            *   Look up the `Confirmed` wallet output whose `outpoint == root.last_outpoint()`.
            *   If absent (another wallet holds the global root, even if this wallet holds a confirmed duplicate or a pending mint): return `Err(WalletError::TokenNotGlobalRoot { label, root_outpoint: root.last_outpoint() })`.
            *   If present: verify that this exact output parses as a `DnsNostrToken` (else `TokenMissingDnsNostrSection` — never falling back to a later duplicate) and matches `expected_pubkey` (the wallet's derived Nostr public key for that token's derivation index, else `TokenPubkeyMismatch`), then sign the event.
        2.  If `global_root` is `None` (no confirmed non-revoked global root exists on-chain): inspect local `token_outputs` for `label` to report `TokenPendingConfirmation`, `TokenSpent`, `TokenEvicted`, or `TokenNotFound`.
    *   Add `PublishDnsUsecaseError::TokenNotGlobalRoot { label: Label, root_outpoint: OutPoint }` and update the existing coexisting-token unit test in `publish_dns_usecase.rs` so a DNS-Nostr duplicate at `blockindex 1` behind a name-only root at `blockindex 0` is rejected with `TokenMissingDnsNostrSection`.

--------------------------------------------------------------------------------

## Alternatives Considered

### Alternative A: Bundle `wallet token-address` and `wallet token-send` (Issue #39) with Temporary Earliest-Local-UTXO Tie-Breaking

*   **Pros:** Ships token transfer commands immediately without a prerequisite global-indexing refactor.
*   **Cons:** Earliest-local-UTXO selection is inverted by incoming transfers: a valid root token minted at block 10 and transferred into the wallet at block 50 has a higher local UTXO confirmation height than a non-root duplicate minted at block 20. Combining global indexing with Issue #39 in one change would also make the diff too large to review safely.
*   **Reason for Rejection:** Global First-is-Root lineage tracking is a prerequisite for accurate token transfer semantics and warrants its own focused refactor ahead of Issue #39.

### Alternative B: Keep `NameTokenService` `async` and Bridge with a Tokio Runtime Inside `dns_nostr_wallet`

*   **Pros:** Avoids touching `name_token`, `dns_nostr_token`, and `dns_nostr_server` method signatures.
*   **Cons:** Both `InMemoryNameTokenRepository` and `SqliteNameTokenRepository` execute synchronously. Keeping `async` forces synchronous `dns_nostr_wallet` code to drive `block_on` through a Tokio runtime for purely synchronous mutex and SQLite operations, while retaining unused `async-trait` dependencies in `name_token` and `dns_nostr_token`.
*   **Reason for Rejection:** `NameTokenRepository` implementations perform no asynchronous I/O, so removing `async` simplifies both `dns_nostr_server` and `dns_nostr_wallet`.

### Alternative C: Keep `NameTokenRepository` Infallible (Panicking on Adapter Errors)

*   **Pros:** Smaller diff in `dns_nostr_token`, `dns_nostr_server`, and `dns_nostr_wallet` because callers do not propagate `Result`.
*   **Cons:** `SqliteNameTokenRepository` must `.unwrap()` / `.expect()` on every SQLite query, JSON decode, and transaction commit, crashing the DNS server or wallet on transient I/O or lock failures. It also diverges from `dns_nostr_wallet::NameTokenWalletRepository`, which already models repository failures via `WalletRepositoryError`.
*   **Reason for Rejection:** Repository failures are part of the domain port contract; returning `Result<_, NameTokenRepositoryError>` eliminates panics in `SqliteNameTokenRepository` and keeps repository error handling consistent across crates.

### Alternative D: Keep `tip_anchor` on `wallet create` (and Retain `SyncService`)

*   **Pros:** Fast initial `wallet create` because historical blocks prior to wallet creation are skipped for BDK wallet state.
*   **Cons:** Retains `SyncService`, `fetch_tip_anchor`, and `apply_tip_anchor` solely to optimize one command on regtest chains while `name-tokens.sqlite` still scans from block `0`.
*   **Reason for Rejection:** Removing `tip_anchor` and `SyncService` keeps `wallet create` and `wallet import` on one uniform `BlockchainPort::sync` code path.

### Alternative E: Atomic Single-Transaction Persistence in `wallet.sqlite` via `StagedNameTokenRepository`

*   **Pros:** Single SQLite file (`wallet.sqlite`), single `bdk_blocks` chain authority, and atomic commit across BDK `ChangeSet`, `name_token_outputs`, and global `name_tokens`.
*   **Cons:** Requires a custom 300+ line `StagedNameTokenRepository` (dual in-memory indexes plus upsert/tombstone delta tracking), eager full-table loading of all historical Name-Tokens into RAM on every CLI invocation, and a breaking `wallet.sqlite` schema version bump (`PRAGMA user_version = 1`) that rejects pre-refactor wallets.
*   **Reason for Rejection:** The added complexity of `StagedNameTokenRepository` makes the wallet harder to understand and maintain, and atomic coupling between private UTXOs and public, rebuildable Name-Token state is unnecessary when both stores sync independently from their own checkpoints.

### Alternative F: Single `wallet.sqlite` with Eager Per-Block Commits (No `StagedNameTokenRepository`)

*   **Pros:** Keeps a single SQLite file and eliminates `StagedNameTokenRepository` and eager RAM loading.
*   **Cons:** Breaks the invariant that `wallet.sqlite` is only created after `wallet create` / `wallet import` finishes syncing (leaving partial files without a mnemonic row on mid-sync failure), introduces two checkpoint tables (`bdk_blocks` and `chain_checkpoints`) in one file, and causes write-lock contention on rollback-journal `wallet.sqlite`.
*   **Reason for Rejection:** Separating public global Name-Token state into `<wallet_dir>/name-tokens.sqlite` avoids lock contention, preserves `wallet.sqlite`'s `0600` rollback-journal guarantees, and requires no `wallet.sqlite` schema changes.

### Alternative G: Keep Atomic `wallet.sqlite`, Reuse `InMemoryNameTokenRepository` with Full Rewrite on `save()`

*   **Pros:** Deletes `StagedNameTokenRepository` while keeping single-file atomicity and single `bdk_blocks` chain authority.
*   **Cons:** `InMemoryNameTokenRepository::get_name_token_by_outpoint` performs an `O(N)` linear scan per transaction input during sync, and `save()` rewrites all `name_tokens` rows whenever new blocks arrive.
*   **Reason for Rejection:** Performance degrades linearly with historical Name-Token count and still couples `wallet.sqlite` schema to global token state.

### Alternative H: Separate Workspace Crate (`name_token_sqlite`) or Wallet-Local Copy of `SqliteNameTokenRepository`

*   **Pros:** A new `name_token_sqlite` crate keeps `name_token/Cargo.toml` free of optional `rusqlite`; a wallet-local copy avoids touching `dns_nostr_server`.
*   **Cons:** Adding a 6th workspace crate adds build/maintenance boilerplate for a single adapter module, while duplicating `SqliteNameTokenRepository` in `dns_nostr_wallet` risks schema and query drift between server and wallet.
*   **Reason for Rejection:** Exporting `sqlite` as an optional infrastructure submodule from `name_token` (`#[cfg(feature = "sqlite")]`) shares one tested implementation across server and wallet without creating a new crate.

### Alternative I: Plain `is_root: bool` in `wallet token-list` or Hiding Non-Root Tokens

*   **Pros:** Simpler boolean field or shorter list output.
*   **Cons:** A boolean conflates freshly minted `Pending` tokens (`is_root: false`) with confirmed tokens that lost a First-is-Root race (`is_root: false`). Hiding non-root tokens prevents users from seeing UTXOs they own and will be able to transfer in Issue #39.
*   **Reason for Rejection:** `wallet token-list` must display all active wallet-owned tokens with an explicit three-state `validity` field (`"valid" | "non_root" | "pending"`).

### Alternative J: Extract a Forward-Only Block Function on `NameToken` Instead of Reusing `NameTokenService`

*   **Pros:** Avoids running `NameTokenService` in `dns_nostr_wallet`.
*   **Cons:** A forward-only block function does not handle chain reorganizations (`undo_block_events`, pruning undone mints, and disconnecting checkpoints), forcing `dns_nostr_wallet` to duplicate reorg orchestration that `NameTokenService` already implements and tests.
*   **Reason for Rejection:** Reusing `NameTokenService` keeps forward indexing and reorg rollback in one domain service shared by server and wallet.

--------------------------------------------------------------------------------

## Non-Functional Requirements

*   **Security & Privacy (`wallet.sqlite` vs `name-tokens.sqlite`):**
    *   `wallet.sqlite` stores the plaintext BIP 39 mnemonic. Keep SQLite in rollback journal mode (do **not** enable `PRAGMA journal_mode = WAL`, because `-wal` and `-shm` sidecar files inherit the process `umask` and can expose mnemonic bytes at `0644`), keep `0600` file permissions, and configure `PRAGMA busy_timeout = 5000;`.
    *   `name-tokens.sqlite` stores only public on-chain Bitcoin block headers and Name-Token inscriptions (no mnemonic, keys, or wallet-ownership metadata), so WAL mode (`PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA busy_timeout = 5000;`) is safe.
*   **Performance & Scaling Boundary:**
    *   `name-tokens.sqlite` uses SQLite B-tree indexes (`idx_name_tokens_label_hex` and `idx_name_tokens_last_outpoint`), eliminating `O(total historical Name-Tokens)` eager RAM loads on every CLI invocation.
    *   Initial sync of `name-tokens.sqlite` scans from block `0` via Bitcoin Core RPC and requires an unpruned node (`prune=0`). This is scoped to pre-1.0 / regtest chain lengths.
*   **Rollout & Rollback:**
    *   Existing `wallet.sqlite` files open without migration. `<wallet_dir>/name-tokens.sqlite` is created on first run and can be deleted at any time to force a clean resync from block `0` without affecting wallet keys or UTXOs (including recovering from a corrupted or locked `name-tokens.sqlite`, which otherwise blocks syncing commands).

--------------------------------------------------------------------------------

## Future Improvements

*   **Token Transfers (Issue #39):** Add `wallet token-address` and `wallet token-send` on top of the global First-is-Root tracking introduced here, allowing transfers of both valid root and non-root tokens.
*   **Single-Pass Dual Sync:** If initial sync latency on long chains becomes noticeable, share a single Bitcoin Core RPC block fetch pass when `wallet` and `name_token_service` are at the same height instead of running two sequential `Emitter` loops.
*   **Mainnet / Testnet Scaling & Pruned Nodes:** Add protocol activation heights and light-client / pruned-node sync support so global Name-Token indexing does not require scanning from block `0` on an unpruned node.

--------------------------------------------------------------------------------

## Detailed Implementation Plan

### Phase 1: Synchronous Fallible `NameTokenService`, `name_token::sqlite`, `DnsNostrService`, and `dns_nostr_server` (Items 1–17)

**Phase 1 Checkpoint:** `just check && just test` passes with zero warnings.

#### 1. `name_token/Cargo.toml` (Modify)

*   **Type / Scope**: Crate build configuration.
*   **Proposed Changes**: Remove `async-trait.workspace = true` from `[dependencies]` and `tokio.workspace = true` from `[dev-dependencies]`. Add optional `rusqlite = { version = "0.31.0", features = ["bundled"], optional = true }`, `serde_json = { workspace = true, optional = true }`, and `[features] sqlite = ["dep:rusqlite", "dep:serde_json"]`.

#### 2. `name_token/src/name_token_repository.rs` (Modify)

*   **Type / Scope**: Domain port trait & error enum.
*   **Proposed Changes**:
    *   Define `pub enum NameTokenRepositoryError { CorruptedState(String), Storage(String) }` implementing `Debug, Clone, PartialEq, Eq, Display, Error`.
    *   Remove `#[async_trait]` and `async` from `NameTokenRepository`.
    *   Update all six methods to synchronous `Result<_, NameTokenRepositoryError>` signatures: `get_name_token_by_outpoint`, `get_name_tokens_by_label`, `save_block_updates`, `get_name_tokens_by_block`, `undo_block_updates`, and `get_chain`.

#### 3. `name_token/src/in_memory_name_token_repository.rs` (Modify)

*   **Type / Scope**: In-memory repository implementation.
*   **Proposed Changes**: Remove `#[async_trait]` and `async` from `impl NameTokenRepository for InMemoryNameTokenRepository`; return `Result<_, NameTokenRepositoryError>` (mapping poisoned mutex errors to `NameTokenRepositoryError::CorruptedState`).

#### 4. `name_token/src/name_token_service.rs` (Modify)

*   **Type / Scope**: Core domain service & unit tests.
*   **Proposed Changes**:
    *   Extend `NameTokenServiceError` with `Repository(NameTokenRepositoryError)` and `ChainUpdate(String)`.
    *   Convert `new`, `apply_block_connected_to`, `get_name_token`, `apply_transaction`, `apply_same_index_chain`, and `find_name_token_by_outpoint` from `async` to synchronous, returning `Result<_, NameTokenServiceError>`. Retain `tip(&self) -> Option<CheckPoint>` and `genesis_hash(&self) -> Option<BlockHash>`.
    *   Stop swallowing `LocalChain` errors in `apply_block_connected_to`: propagate `Err` from `chain.disconnect_from(...)`, `LocalChain::from_blocks(...)`, and `chain.insert_block(...)` as `NameTokenServiceError::ChainUpdate`.
    *   Convert `SharedRepository` test helper and all `#[tokio::test]` tests to synchronous `#[test]`, adding unit tests for repository error propagation and chain-update error propagation.

#### 5. `name_token/src/sqlite/mod.rs` and `name_token/src/sqlite/sqlite_name_token_repository.rs` (Create)

*   **Type / Scope**: Optional SQLite infrastructure submodule & unit tests.
*   **Proposed Changes**:
    *   Move `SqliteRepositoryError` and `SqliteNameTokenRepository` from `dns_nostr_server/src/sqlite_name_token_repository.rs` into `name_token/src/sqlite/sqlite_name_token_repository.rs`, re-exported from `name_token/src/sqlite/mod.rs`.
    *   Implement synchronous fallible `NameTokenRepository` (`Result<_, NameTokenRepositoryError>`), replacing `.unwrap()` / `.expect()` calls on SQLite queries, transactions, hex/JSON decoding, and `Mutex::lock()` poisoning with explicit `Storage` / `CorruptedState` errors, and ensure `SqliteNameTokenRepository::open` creates missing parent directories via `std::fs::create_dir_all`.
    *   Preserve `PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA busy_timeout = 5000;`, `chain_checkpoints`, `name_tokens`, `idx_name_tokens_label_hex`, and `idx_name_tokens_last_outpoint`.
    *   Convert unit tests to synchronous `#[test]` and include coverage for malformed persisted rows returning `Err(NameTokenRepositoryError::CorruptedState(_))`.

#### 6. `name_token/src/lib.rs` (Modify)

*   **Type / Scope**: Crate exports.
*   **Proposed Changes**: Re-export `NameTokenRepositoryError` from `name_token_repository` and declare `#[cfg(feature = "sqlite")] pub mod sqlite;`.

#### 7. `name_token/README.md`, `name_token/src/README.md`, and `name_token/src/sqlite/README.md` (Modify / Create)

*   **Type / Scope**: Directory `README.md` contracts.
*   **Proposed Changes**: Document synchronous fallible `NameTokenRepository` (`NameTokenRepositoryError`), `NameTokenService` (`NameTokenServiceError::{MissingGenesis, Repository, ChainUpdate}`), and the optional `sqlite` feature / `name_token::sqlite` infrastructure submodule contract.

#### 8. `dns_nostr_token/Cargo.toml` (Modify)

*   **Type / Scope**: Crate build configuration.
*   **Proposed Changes**: Remove `async-trait.workspace = true` from `[dependencies]`.

#### 9. `dns_nostr_token/src/dns_nostr_service.rs` (Modify)

*   **Type / Scope**: Domain service.
*   **Proposed Changes**: Convert `DnsNostrService::get_token(&self, label: &Label) -> Result<Option<DnsNostrToken>, NameTokenServiceError>` to synchronous; propagate `Err` from `NameTokenService::get_name_token` and return `Ok(None)` when no root exists or `DnsNostrToken::try_from` fails.

#### 10. `dns_nostr_token/README.md` and `dns_nostr_token/src/README.md` (Modify)

*   **Type / Scope**: Directory `README.md` contracts.
*   **Proposed Changes**: Update `DnsNostrService::get_token` contract to synchronous `Result<Option<DnsNostrToken>, NameTokenServiceError>`.

#### 11. `dns_nostr_server/Cargo.toml` (Modify)

*   **Type / Scope**: Crate build configuration.
*   **Proposed Changes**: Enable `features = ["sqlite"]` on `name_token` and remove the direct `rusqlite` dependency.

#### 12. `dns_nostr_server/src/sqlite_name_token_repository.rs` (Delete)

*   **Type / Scope**: Relocated SQLite adapter.
*   **Proposed Changes**: Delete file (moved to `name_token/src/sqlite/sqlite_name_token_repository.rs`).

#### 13. `dns_nostr_server/src/lib.rs` (Modify)

*   **Type / Scope**: Library module exports.
*   **Proposed Changes**: Remove `pub mod sqlite_name_token_repository;`.

#### 14. `dns_nostr_server/src/nostr_authority.rs` (Modify)

*   **Type / Scope**: DNS authority adapter & unit tests.
*   **Proposed Changes**:
    *   Remove `std::future::Future` import and change `GetDnsNostrToken::get_token(&self, label: &CoreLabel) -> Result<Option<DnsNostrToken>, NameTokenServiceError>` to synchronous.
    *   In `NostrAuthority::get_zone_file`, map `Err(_)` from `get_token` to `LookupError::ResponseCode(ResponseCode::ServFail)` instead of treating repository errors as `NXDOMAIN`. Update `get_zone_file` and `create_in_memory_zone_authority` from `Option<_>` to `Result<_, LookupError>` and propagate `?` in `lookup` and `search`.
    *   Update `GetDnsNostrTokenStub` and add a unit test verifying repository errors produce `ServFail`.

#### 15. `dns_nostr_server/src/blockchain_watcher.rs` (Modify)

*   **Type / Scope**: Server blockchain sync adapter.
*   **Proposed Changes**: Remove `.await` on `name_token_service.apply_block_connected_to(...)` inside `sync_blocks` and log/handle `Err(NameTokenServiceError)` without panicking (breaking out of the current poll iteration to retry on the next tick).

#### 16. `dns_nostr_server/src/main.rs` (Modify)

*   **Type / Scope**: Server composition root.
*   **Proposed Changes**: Import `SqliteNameTokenRepository` from `name_token::sqlite`, remove `.await` from `NameTokenService::new(name_token_repository)`, and update the exhaustive `match` to handle `NameTokenServiceError::Repository(_)` and `NameTokenServiceError::ChainUpdate(_)` by logging to `stderr` and returning `ExitCode::FAILURE`.

#### 17. `dns_nostr_server/README.md` and `dns_nostr_server/src/README.md` (Modify)

*   **Type / Scope**: Directory `README.md` contracts.
*   **Proposed Changes**: Remove `sqlite_name_token_repository.rs` from `dns_nostr_server/src/README.md` (noting `name_token::sqlite::SqliteNameTokenRepository` usage) and update `GetDnsNostrToken` and `NostrAuthority` (`ServFail` on repository error) contracts.

### Phase 2: Independent `NameTokenService` & `SyncService` Removal in `dns_nostr_wallet` (Items 18–34)

**Phase 2 Checkpoint:** `just check && just test` passes with zero warnings.

#### 18. `dns_nostr_wallet/Cargo.toml` (Modify)

*   **Type / Scope**: Crate build configuration.
*   **Proposed Changes**: Enable `features = ["sqlite"]` on `name_token = { path = "../name_token", features = ["sqlite"] }`.

#### 19. `dns_nostr_wallet/src/domain/sync_service.rs` (Delete)

*   **Type / Scope**: Removed pass-through domain service.
*   **Proposed Changes**: Delete file; wallet use cases call `BlockchainPort::sync` directly.

#### 20. `dns_nostr_wallet/src/domain/mod.rs` (Modify)

*   **Type / Scope**: Domain module exports.
*   **Proposed Changes**: Remove `pub mod sync_service;`.

#### 21. `dns_nostr_wallet/src/domain/blockchain_port.rs` (Modify)

*   **Type / Scope**: Domain port trait & test fakes.
*   **Proposed Changes**:
    *   Remove `fetch_tip_anchor` from `BlockchainPort` and `FakeBlockchain`.
    *   Update `fn sync(&self, wallet: &mut DnsNostrWallet, name_token_service: &NameTokenService) -> Result<(), BlockchainError>;` and update `FakeBlockchain`'s `SyncHook` accordingly.

#### 22. `dns_nostr_wallet/src/domain/name_token_output.rs` (Modify)

*   **Type / Scope**: Domain value objects.
*   **Proposed Changes**: Add `pub enum TokenValidityStatus { Valid, NonRoot, Pending }` and `pub struct ListedNameToken { pub token: OwnedNameToken, pub validity: TokenValidityStatus }`.

#### 23. `dns_nostr_wallet/src/domain/dns_nostr_wallet.rs` (Modify)

*   **Type / Scope**: Wallet aggregate root & unit tests.
*   **Proposed Changes**:
    *   Replace `WalletError::LabelAlreadyMinted(Label)` with `LabelAlreadyRegistered { label: Label, root_outpoint: OutPoint }` and `LabelAlreadyPending(Label)`; add `TokenNotGlobalRoot { label: Label, root_outpoint: OutPoint }`.
    *   Remove `apply_tip_anchor` from `DnsNostrWallet`.
    *   Keep `active_tokens(&self) -> Vec<OwnedNameToken>` pure and decoupled from `NameTokenService`.
    *   Replace `has_active_token_for_label` with `has_pending_token_for_label(&self, label: &Label) -> bool`.
    *   Update `build_and_sign_mint_transaction(&mut self, label: Label, global_root: Option<&NameToken>, fee_rate: FeeRate)` to check `global_root` (`LabelAlreadyRegistered`) and local pending mints (`LabelAlreadyPending`).
    *   Update `sign_dns_zone_event(&self, label: &Label, zone_file: &ZoneFile, global_root: Option<&NameToken>)` to enforce global root authority via `root.last_outpoint()` (rejecting non-root duplicates and superseded pending mints with `TokenNotGlobalRoot`, and rejecting a wallet-owned name-only root with `TokenMissingDnsNostrSection` without falling back to later duplicates).
    *   Update `test_dns_nostr_wallet` unit tests to pass `Option<&NameToken>`.

#### 24. `dns_nostr_wallet/src/adapters/environment_config.rs` (Modify)

*   **Type / Scope**: Environment configuration & unit tests.
*   **Proposed Changes**: Add `pub fn name_tokens_db_path(&self) -> PathBuf` returning `self.wallet_dir.join("name-tokens.sqlite")` and add a unit test verifying both `db_path()` and `name_tokens_db_path()`.

#### 25. `dns_nostr_wallet/src/adapters/sqlite_name_token_wallet_repository.rs` (Modify)

*   **Type / Scope**: SQLite wallet persistence adapter.
*   **Proposed Changes**: Configure `PRAGMA busy_timeout = 5000;` while preserving rollback journal mode (no WAL), Unix `0600` file permissions, and the existing `wallet.sqlite` schema without migration.

#### 26. `dns_nostr_wallet/src/adapters/rpc_blockchain_adapter.rs` (Modify)

*   **Type / Scope**: Bitcoin Core RPC adapter & unit tests.
*   **Proposed Changes**:
    *   Remove `fetch_tip_anchor` and its helper/tests (`MAX_ANCHOR_HEADERS`).
    *   Update `sync(&self, wallet: &mut DnsNostrWallet, name_token_service: &NameTokenService)`:
        1.  Verify Bitcoin Core's genesis hash matches `wallet.genesis_hash()`, and if `name_token_service.genesis_hash()` is `Some(stored)`, verify `stored == wallet.genesis_hash()`.
        2.  Sync `wallet` from `wallet.latest_checkpoint()` via `Emitter` and reconcile mempool evictions.
        3.  Sync `name_token_service` from `name_token_service.tip()` (or `LocalChain::from_genesis_hash(wallet.genesis_hash()).0.tip()` when empty) via `Emitter`, calling `name_token_service.apply_block_connected_to(...)` and mapping `NameTokenServiceError` to `BlockchainError::ChainUpdate`.
        4.  Assert `Some(wallet.latest_checkpoint().block_id()) == name_token_service.tip().map(|cp| cp.block_id())`, returning `Err(BlockchainError::ChainUpdate(...))` if the tips diverged mid-sync.

#### 27. `dns_nostr_wallet/src/adapters/cli_controller.rs` (Modify)

*   **Type / Scope**: CLI adapter & unit tests.
*   **Proposed Changes**:
    *   Add `validity: &'static str` (`"valid"`, `"non_root"`, `"pending"`) to `TokenListEntryDto` and map from `ListedNameToken`.
    *   Update `--help` doc comments for `token-mint`, `token-list`, and `dns-publish` to document global First-is-Root semantics and the `validity` field.
    *   Update unit tests to inject `Arc<NameTokenService>` (backed by `InMemoryNameTokenRepository`) into the 8 use cases and assert the 8-key `TokenListEntryDto` JSON.

#### 28. `dns_nostr_wallet/src/application/create_wallet_usecase.rs` (Modify)

*   **Type / Scope**: Application use case & unit tests.
*   **Proposed Changes**: Remove `SyncService` dependency; inject `name_token_service: Arc<NameTokenService>`; replace `sync_service.tip_anchor(...)` with `self.blockchain.sync(&mut wallet, &self.name_token_service)?`; replace `Sync(SyncServiceError)` with `Blockchain(BlockchainError)` in `CreateWalletUsecaseError`.

#### 29. `dns_nostr_wallet/src/application/import_wallet_usecase.rs`, `get_receive_address_usecase.rs`, `get_balance_usecase.rs`, `send_bitcoin_usecase.rs` (Modify)

*   **Type / Scope**: Application use cases & unit tests.
*   **Proposed Changes**: Remove `SyncService`; inject `name_token_service: Arc<NameTokenService>`; call `self.blockchain.sync(&mut wallet, &self.name_token_service)?`; replace `Sync(SyncServiceError)` with `Blockchain(BlockchainError)` on each use-case error enum and update unit tests.

#### 30. `dns_nostr_wallet/src/application/mint_token_usecase.rs` (Modify)

*   **Type / Scope**: Application use case & unit tests.
*   **Proposed Changes**:
    *   Remove `SyncService`; inject `name_token_service: Arc<NameTokenService>`; call `self.blockchain.sync(&mut wallet, &self.name_token_service)?`.
    *   Replace `LabelAlreadyMinted(Label)` with `LabelAlreadyRegistered { label: Label, root_outpoint: OutPoint }` and `LabelAlreadyPending(Label)` (with distinct display messages citing `root_outpoint` for global conflicts), and add `GlobalTokenIndex(NameTokenServiceError)` (with `From<NameTokenServiceError>`) to `MintTokenUsecaseError`.
    *   Query `let global_root = self.name_token_service.get_name_token(label.as_bytes())?;` and check `wallet.has_pending_token_for_label(&label)` before `estimate_fee_rate()`; pass `global_root.as_ref()` into `wallet.build_and_sign_mint_transaction(...)`.
    *   Add unit tests for global conflict (both DNS-Nostr and generic name-only tokens from another wallet) and local pending conflict.

#### 31. `dns_nostr_wallet/src/application/list_tokens_usecase.rs` (Modify)

*   **Type / Scope**: Application use case & unit tests.
*   **Proposed Changes**: Remove `SyncService`; inject `name_token_service: Arc<NameTokenService>`; add `GlobalTokenIndex(NameTokenServiceError)` (with `From<NameTokenServiceError>`) to `ListTokensUsecaseError`; call `self.blockchain.sync(&mut wallet, &self.name_token_service)?`, then map `wallet.active_tokens()` into `Vec<ListedNameToken>` by computing `TokenValidityStatus` via `self.name_token_service.get_name_token(...)`; add unit tests verifying `"valid"`, `"non_root"`, and `"pending"` statuses.

#### 32. `dns_nostr_wallet/src/application/publish_dns_usecase.rs` (Modify)

*   **Type / Scope**: Application use case & unit tests.
*   **Proposed Changes**:
    *   Remove `SyncService`; inject `name_token_service: Arc<NameTokenService>`; call `self.blockchain.sync(&mut wallet, &self.name_token_service)?`.
    *   Query `let global_root = self.name_token_service.get_name_token(label.as_bytes())?;` and call `wallet.sign_dns_zone_event(&label, &zone_file, global_root.as_ref())?`.
    *   Add `PublishDnsUsecaseError::TokenNotGlobalRoot { label: Label, root_outpoint: OutPoint }` (mapping `WalletError::TokenNotGlobalRoot`) and `PublishDnsUsecaseError::GlobalTokenIndex(NameTokenServiceError)` (with `From<NameTokenServiceError>`).
    *   Update the coexisting-token unit test so a DNS-Nostr duplicate at `blockindex 1` behind a name-only root at `blockindex 0` is rejected with `TokenMissingDnsNostrSection`, and add unit tests for rejecting a confirmed non-root duplicate and a pending local mint when another wallet holds the confirmed global root.

#### 33. `dns_nostr_wallet/src/main.rs` (Modify)

*   **Type / Scope**: Wallet composition root.
*   **Proposed Changes**: Parse CLI arguments before opening `name_token::sqlite::SqliteNameTokenRepository::open(config.name_tokens_db_path())`, construct `Arc<NameTokenService>` via `NameTokenService::new(Box::new(name_token_repository))`, remove `SyncService`, and pass `Arc::clone(&name_token_service)` into all 8 use-case constructors.

#### 34. `dns_nostr_wallet/README.md`, `dns_nostr_wallet/src/README.md`, `dns_nostr_wallet/src/domain/README.md`, `dns_nostr_wallet/src/adapters/README.md`, `dns_nostr_wallet/src/application/README.md` (Modify)

*   **Type / Scope**: Directory `README.md` contracts.
*   **Proposed Changes**: Document independent `name-tokens.sqlite` (`name_token::sqlite::SqliteNameTokenRepository` + `NameTokenService`), removal of `SyncService` and `tip_anchor`, `EnvironmentConfig::name_tokens_db_path`, `TokenValidityStatus` / `ListedNameToken`, updated `BlockchainPort::sync` signature, and updated use-case error/behavior contracts.

### Phase 3: End-to-End Suites & Project Documentation (Items 35–41)

**Phase 3 Checkpoint:** `just check && just test && just test-e2e` passes.

#### 35. `end_to_end/src/dns_nostr_wallet_e2e/token_e2e/mints_sequentially_and_isolates_token_utxos.rs` and `end_to_end/src/dns_nostr_wallet_e2e/token_e2e/rejects_insufficient_funds.rs` (Modify)

*   **Type / Scope**: E2E test scenarios.
*   **Proposed Changes**: Replace hardcoded `"alice"` and `"bob"` labels with `unique_label(...)` so global duplicate checks do not interfere across scenarios or repeated E2E runs.

#### 36. `end_to_end/src/dns_nostr_wallet_e2e/token_list_e2e/lists_empty_pending_confirmed_and_imported_tokens.rs` (Modify)

*   **Type / Scope**: E2E test scenario.
*   **Proposed Changes**: Update `assert_seven_keys` to assert 8 keys (adding `"validity"`), asserting `"pending"` for unconfirmed tokens and `"valid"` for confirmed global root tokens (including after `wallet import`).

#### 37. `end_to_end/src/dns_nostr_wallet_e2e/token_list_e2e/tracks_generic_name_only_tokens_and_rejects_mint_and_publish.rs` (Modify)

*   **Type / Scope**: E2E test scenario.
*   **Proposed Changes**: Align the duplicate `wallet token-mint <nameonly_label>` stderr assertion with the new global-registration error wording (including the global root outpoint) and assert `"validity": "valid"` on the listed tokens.

#### 38. `end_to_end/src/dns_nostr_wallet_e2e/token_e2e/rejects_globally_registered_label.rs` (Create) and `end_to_end/src/dns_nostr_wallet_e2e/token_e2e/mod.rs` (Modify)

*   **Type / Scope**: New E2E test scenario.
*   **Proposed Changes**: Mint and confirm a unique label on Wallet A, create and fund Wallet B (`wallet create`), run `wallet token-mint <label>` on Wallet B, and assert rejection citing Wallet A's root outpoint.

#### 39. `end_to_end/src/dns_nostr_wallet_e2e/token_list_e2e/reports_non_root_validity_and_rejects_non_root_publish.rs` (Create) and `end_to_end/src/dns_nostr_wallet_e2e/token_list_e2e/mod.rs` (Modify)

*   **Type / Scope**: New E2E test scenario.
*   **Proposed Changes**: Confirm a root token for `<label>` on Wallet A, confirm a competing duplicate DNS-Nostr Token for `<label>` to Wallet B's `0x6E616D65` address, verify `wallet token-list` on Wallet B reports `"validity": "non_root"`, and verify `wallet dns-publish <label>` on Wallet B fails with the non-root error citing Wallet A's root outpoint.

#### 40. `end_to_end/src/dns_nostr_wallet_e2e/README.md` (Modify)

*   **Type / Scope**: Directory `README.md` contract.
*   **Proposed Changes**: Register the two new E2E scenarios and updated `token-list` / `token-mint` assertions.

#### 41. `docs/domain.md`, `AGENTS.md`, and `README.md` (Modify)

*   **Type / Scope**: Project-wide domain and agent/user documentation.
*   **Proposed Changes**:
    *   `docs/domain.md`: Remove `SyncService` and `tip_anchor`; add `NameTokenRepositoryError`, `TokenValidityStatus`, and `ListedNameToken`; update `NameTokenRepository`, `NameTokenService`, `DnsNostrService`, `DnsNostrWallet`, and `BlockchainPort` entries.
    *   `AGENTS.md`: Update wallet architecture notes (`name-tokens.sqlite` global Name-Token index, `name_token::sqlite`, genesis sync on `wallet create`) and verify no stale references to `SyncService` or `tip_anchor`.
    *   `README.md`: Remove `(tip-anchored)` from the `wallet create` CLI comment and note genesis sync.

### Verification Plan

*   **Compilation/Build & Linting**: `just check` (`cargo check --workspace --all-targets` with `-D warnings`), `just build`, and `cargo check -p name_token --all-targets` (without `--features sqlite`, verifying the default non-SQLite build compiles cleanly alongside the workspace's `sqlite`-enabled build).
*   **Unit Tests**: `just test` (`cargo test --workspace`) covering:
    *   Synchronous `NameTokenService` / `InMemoryNameTokenRepository` / `name_token::sqlite::SqliteNameTokenRepository` error propagation and `NostrAuthority` `ServFail` mapping.
    *   `SqliteNameTokenWalletRepository` rollback-journal `0600` persistence without `name_tokens` schema changes.
    *   `EnvironmentConfig::name_tokens_db_path` and `RpcBlockchainAdapter` dual-store genesis verification.
    *   `MintTokenUsecase`, `ListTokensUsecase`, and `PublishDnsUsecase` global First-is-Root checks (including the updated coexisting-token test).
*   **E2E/Integration**: `just test-e2e` (self-contained full-stack suite running Docker regtest Bitcoin Core + Nostr relay + `dns_nostr_server` + `dns_nostr_wallet`, verifying all existing and newly added wallet/server scenarios).

--------------------------------------------------------------------------------

*Drafted with EGM*
