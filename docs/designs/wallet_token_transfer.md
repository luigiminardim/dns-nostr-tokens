# Wallet Name-Token Transfer (`wallet token-address` and `wallet token-send`)

*   **Author:** Luigi Minardi
*   **Status:** Implemented
*   **Date:** 2026-12-21

--------------------------------------------------------------------------------

## Overview

This design adds Name-Token transfer support to `dns_nostr_wallet`, tracking [GitHub issue #39](https://github.com/luigiminardim/dns-nostr-tokens/issues/39). It introduces two non-interactive CLI commands:

*   `wallet token-address` syncs the wallet with Bitcoin Core, derives the legacy Pay-to-Public-Key-Hash (`P2PKH`) address at the wallet's current unused token derivation index (`m/44'/coin'/0'/0x6E616D65/i`) without incrementing that index, and prints `name-token:<p2pkh-address>`.
*   `wallet token-send <recipient> <label>` validates the `name-token:<p2pkh-address>` recipient and UTF-8 label, syncs with Bitcoin Core, selects the oldest confirmed wallet-owned Name-Token for `<label>` by global `first_position` (the block height, transaction index, and output index of the token's original mint; see [Domain Model](../domain.md)), constructs and broadcasts a Same-Index Chain update transaction, records the broadcast transaction in `bdk_wallet`, and prints the bare `<txid>`.

Every transfer spends the confirmed source Token UTXO at Input 0 and creates a minimal non-dust Output 0 locked to the recipient's `P2PKH` script with a protocol-free Name-Token inscription (`OP_FALSE OP_IF "name" <label> OP_ENDIF`, with all protocol sections stripped). Stripping all protocol sections cuts off the sender's Nostr DNS control as soon as the transfer confirms while keeping global **First-is-Root** continuity intact for the recipient (under First-is-Root, the non-revoked token for a label with the smallest `first_position` is the global valid root; later mints of the same label are `non_root` duplicates).

## The Problem

Today, `dns_nostr_wallet` can mint DNS-Nostr Tokens (`wallet token-mint`), list owned Name-Tokens (`wallet token-list`), and publish DNS zone files (`wallet dns-publish`), but it cannot transfer a Name-Token to another wallet or generate a receive address for incoming tokens.

Standard Bitcoin sends cannot fill this gap for five reasons:

1.  **Isolated key chain**: Token UTXOs live on `m/44'/coin'/0'/0x6E616D65/i` (`P2PKH`), separate from BIP 84 Standard UTXOs (`m/84'/coin'/0'/{0,1}/i`, `P2WPKH`), so `wallet send` cannot see or spend them.
2.  **Protocol continuity**: Transferring a Name-Token without revoking it requires a Same-Index Chain update where Input 0 spends the source Token UTXO and Output 0 reinscribes the same label to the recipient's locking script. Spending a Token UTXO in a normal payment revokes the name.
3.  **Accidental sends to non-token wallets**: Accepting bare Bitcoin addresses or SegWit/P2SH scripts risks sending a Name-Token to a wallet that cannot discover or spend bare-inscription `P2PKH` outputs, or creating anyone-can-spend / broken outputs.
4.  **Residual sender authority**: If a transfer copied the sender's `"dns-nostr"` protocol section onto Output 0, the former owner's Nostr key would remain authoritative for DNS resolution after custody changed hands.
5.  **Seed recovery and local state hazards**: Incrementing the token derivation index on every `wallet token-address` call would let unused receive addresses exhaust the 20-address `wallet import` gap limit and strand subsequent `token-mint` outputs. Likewise, breaking the pre-1.0 SQLite schema to persist a new `PendingSpend` status adds migration and downgrade hazards when `bdk_wallet` already tracks unconfirmed transactions.

## Goals

*   Introduce a `NameTokenAddress` domain value object in `dns_nostr_wallet::domain` that enforces a strict lowercase `name-token:` prefix, rejects surrounding whitespace, and accepts only network-matching Base58Check `P2PKH` addresses (Mainnet `1...`; Testnet/Regtest `m...`/`n...`).
*   Add `wallet token-address` (`GetTokenAddressUsecase`) that syncs with Bitcoin Core (persisting synced chain state if changed), derives the `P2PKH` address at the current unused `next_token_derivation_index` (`< 0x8000_0000`) without incrementing it, and prints `name-token:<p2pkh-address>`.
*   Add `wallet token-send <recipient> <label>` (`SendTokenUsecase`, matching `wallet send <address> <amount_btc>` argument order) that:
    *   validates `<recipient>` and UTF-8 `name_token::Label` (`0..=520` bytes, including `""` and non-DNS labels) before any database or RPC I/O;
    *   syncs with Bitcoin Core and persists synced chain progress;
    *   queries `NameTokenService::get_name_tokens` to select the oldest confirmed wallet-owned token for `<label>` by global `first_position` (so the global valid root wins when owned, and the oldest `non_root` duplicate is sent otherwise);
    *   fails with `TokenPendingSpend` (citing `outpoint` and `spending_txid`) if that selected token already has an in-flight unconfirmed spend in `bdk_wallet`, rather than falling through to a younger duplicate;
    *   builds, verifies (via generic `NameToken::verify_update_transaction`), signs, broadcasts, and records a Same-Index Chain transfer with Input 0 pinned, Output 0 set to `minimal_non_dust()` with a protocol-free inscription to the recipient `P2PKH` script, and optional BIP 84 change, supporting both BIP 84-funded transfers and over-funded 0-BDK-input Token UTXOs without requiring `-txindex=1`;
    *   prints the bare `<txid>`.
*   Add `NameTokenService::get_name_tokens` and generic `NameToken::verify_update_transaction` + `UpdateTransactionError` in `name_token`.
*   Derive pending-spend state dynamically from unconfirmed `bdk_wallet.transactions()` with zero SQLite schema changes: for transfers involving BIP 84 inputs or change, hide in-flight spends from `wallet token-list` and block `wallet dns-publish` and repeat `wallet token-send` with `TokenPendingSpend`.
*   Keep `dns_nostr_server` and `dns_nostr_token` unchanged: once a transfer confirms with stripped protocol sections, DNS queries for the transferred label return `NXDomain`.
*   Cover the feature with unit and regtest E2E tests (normal transfer, over-funded 0-BDK-input transfer with and without change, 520-byte UTF-8 label, empty-string label, non-DNS label, non-root duplicate `first_position` ordering, self-transfer, `dns_nostr_server` `NXDomain` after transfer, recipient `wallet token-list` / `wallet import` discovery, and mempool eviction / reorg recovery) and update `AGENTS.md`, `docs/domain.md`, and directory `README.md` contracts.

## Non-Goals

*   Persisting a `TokenOutputStatus::PendingSpend` variant or changing the `name_token_outputs` SQLite schema.
*   Accepting non-UTF-8 raw-byte labels or an `--outpoint` flag in `wallet token-send`.
*   Interactive confirmation prompts or `--yes`, `--dry-run`, or `--fee-rate` CLI flags.
*   Implementing `wallet token-update` or `wallet token-revoke`.
*   Supporting SegWit, P2SH, or Taproot Name-Token receive addresses, or distinguishing Testnet from Regtest in the address prefix (both use Bitcoin Base58Check `0x6f`).
*   Multi-process wallet file locking or expanding `TOKEN_DISCOVERY_GAP_LIMIT` beyond 20.

## Open Questions

*   **BDK 2.4.0 0-BDK-input transaction handling**: Verify in `bdk_wallet 2.4.0` whether `TxBuilder::add_foreign_utxo` followed by `bdk_wallet.sign()` and `apply_unconfirmed_txs()` succeeds when zero BIP 84 inputs are selected (both when BIP 84 change is created and when excess is below dust with no change output). **Deterministic fallback if BDK rejects 0-BDK-input builds**: construct the 1-input unsigned `Transaction` directly in `build_and_sign_transfer_transaction` when `source.txout.value` covers `output_0_value + fee` (computing the exact 1-input fee for 1 or 2 outputs, adding a BIP 84 change output if excess exceeds dust, and signing Input 0 directly).
*   **Dust threshold for 520-byte labels**: Verify that `output_0_script.minimal_non_dust()` for a 520-byte label inscription passes Bitcoin Core regtest's dust relay policy at default settings. **Deterministic fallback if rejected**: bump `output_0_value` to Bitcoin Core's dust formula for non-witness outputs (`(output_serialized_size + 148) * 3` satoshis at `3 sat/vB` dust relay fee).
*   **Bitcoin Core `-26` non-standard bare-inscription input error string**: Verify Bitcoin Core 28.1's exact RPC error message when broadcasting a transaction that spends a bare-inscription input under standardness rules (Bitcoin Core's default relay policy rejects bare-inscription `scriptPubKey` outputs and inputs as non-standard unless `-acceptnonstdtxn=1` is enabled). **Deterministic fallback**: match the exact verified substring in `RpcBlockchainAdapter::format_broadcast_error` (alongside the existing `scriptpubkey` match) and append the `-acceptnonstdtxn=1` hint; if Bitcoin Core returns a generic `-26` `non-mandatory-script-verify-flag` / `scriptpubkey` error, match that exact string.

## Critical User Journeys (CUJs)

### CUJ 1: Recipient Generates a Name-Token Receive Address

*   **Given**: A recipient has an initialized `dns_nostr_wallet` synced (or able to sync) with Bitcoin Core.
*   **When**: The recipient runs `wallet token-address` one or more times before any incoming token confirms.
*   **Then**: Each invocation syncs with Bitcoin Core, derives the `P2PKH` address at the current unused `next_token_derivation_index` without incrementing it, and prints `name-token:<p2pkh-address>`. Repeated calls return the same address until a confirmed token or a local `wallet token-mint` advances the index, preventing gap-limit exhaustion on future `wallet import`.

### CUJ 2: Sender Transfers a Confirmed DNS-Nostr Token

*   **Given**: A sender owns a confirmed DNS-Nostr Token for label `alice` and has spendable BIP 84 funds for fees (or an over-funded Token UTXO). The recipient provides a valid `name-token:<p2pkh-address>` for the same network.
*   **When**: The sender runs `wallet token-send name-token:<p2pkh-address> alice`.
*   **Then**: The wallet validates arguments, syncs, selects the confirmed token for `alice`, builds and broadcasts a Same-Index Chain update transaction with a protocol-free Output 0 to the recipient's `P2PKH` script, records the unconfirmed transaction in `bdk_wallet`, and prints `<txid>`. While unconfirmed, `alice` is hidden from the sender's `wallet token-list`. Once mined into a block:
    *   the sender's `wallet token-list` no longer shows `alice` (marked `Spent`);
    *   the recipient's `wallet token-list` (and a fresh `wallet import` of the recipient's seed) discovers `alice` as `valid` with `nostr_pubkey: None`;
    *   `dns_nostr_server` returns `NXDomain` for `alice.nostr.dns.name.` because the `"dns-nostr"` section was stripped.

### CUJ 3: Sender Retries Transfer or Publishes DNS While Transfer Is Unconfirmed

*   **Given**: A sender has broadcast a BIP 84-funded (or BIP 84-change-producing) transfer for `alice` that is still unconfirmed in the mempool.
*   **When**: The sender runs `wallet token-send <recipient> alice` again, or runs `wallet dns-publish alice --zone-file <path>`.
*   **Then**: Both commands fail with `TokenPendingSpend`, reporting the source `outpoint` and in-flight `spending_txid`, without broadcasting a conflicting transaction, publishing a stale Nostr zone event, or falling through to a younger duplicate token. If the unconfirmed transfer is later evicted from the mempool and the wallet syncs, `alice` becomes available again in `wallet token-list`, `wallet token-send`, and `wallet dns-publish`.

### CUJ 4: Sender Owns Duplicate Confirmed Tokens for the Same Label

*   **Given**: A sender owns two confirmed tokens for label `alice` (either the global valid root plus a `non_root` duplicate, or two `non_root` duplicates).
*   **When**: The sender runs `wallet token-send <recipient> alice`.
*   **Then**: The wallet queries `NameTokenService::get_name_tokens(&label)`, joins the sender's confirmed owned outpoints against non-revoked global tokens, and transfers the token with the smallest global `first_position` (the global root if owned, otherwise the oldest `non_root` duplicate).

### CUJ 5: Sender Transfers a Generic, Empty, 520-Byte, or Over-Funded Token

*   **Given**: A sender owns a confirmed Name-Token whose label is non-DNS (e.g., `"My Label!"`), empty (`""`), or 520 UTF-8 bytes long, or whose Token UTXO carries enough satoshis to cover Output 0 plus transaction fees with zero BIP 84 inputs.
*   **When**: The sender runs `wallet token-send <recipient> <label>`.
*   **Then**: The wallet accepts the UTF-8 label, constructs and signs the Same-Index Chain update (with zero BIP 84 inputs when the Token UTXO is over-funded, adding BIP 84 change only when excess exceeds dust), broadcasts the transaction, and prints `<txid>`.

## Technical Plan (Architecture)

Dependencies continue to point inward (`adapters -> application -> domain -> name_token`). `dns_nostr_server` and `dns_nostr_token` require no code changes.

### Component & Data Flow

```text
CLI: `wallet token-address`
  CliController
    └── GetTokenAddressUsecase
          ├── NameTokenWalletRepository::load()
          ├── BlockchainPort::sync(&mut wallet, &name_token_service)
          ├── NameTokenWalletRepository::save(&mut wallet)          # persists sync progress if changed
          └── DnsNostrWallet::current_token_address()               # non-incrementing index -> NameTokenAddress

CLI: `wallet token-send <recipient> <label>`
  CliController
    └── SendTokenUsecase
          ├── NameTokenAddress::parse(recipient, network)?                  # fail-fast, zero DB/RPC I/O
          ├── name_token::Label::try_from(label.as_bytes())         # 0..=520 bytes UTF-8
          ├── NameTokenWalletRepository::load() + network check
          ├── BlockchainPort::sync(&mut wallet, &name_token_service)
          ├── NameTokenWalletRepository::save(&mut wallet)          # Save #1: sync progress
          ├── NameTokenService::get_name_tokens(&label)             # all tokens for global first_position
          ├── BlockchainPort::estimate_fee_rate()
          ├── DnsNostrWallet::build_and_sign_transfer_transaction(...)
          │     ├── select oldest confirmed owned token by global first_position
          │     ├── check pending_spend_txid(source.outpoint) via bdk_wallet.transactions()
          │     ├── build PSBT (add_foreign_utxo + TxOrdering::Custom pinning Input 0 / Output 0)
          │     ├── NameToken::verify_update_transaction(...) + exact Output 0 script/value check
          │     └── hybrid sign: BDK signs BIP 84 inputs 1..N; domain helper signs legacy Input 0
          ├── BlockchainPort::broadcast(&tx)
          ├── DnsNostrWallet::record_broadcasted_transaction(tx, seen_at)
          └── NameTokenWalletRepository::save(&mut wallet)          # Save #2: BDK unconfirmed tx
```

### 1. Core Protocol Additions (`name_token`)

*   **`NameTokenService::get_name_tokens(&self, label: &Label) -> Result<Vec<NameToken>, NameTokenServiceError>`**:
    *   Accepts a validated `&Label` (`<= 520` bytes) and delegates to `NameTokenRepository::get_name_tokens_by_label(label)` (already indexed by `idx_name_tokens_label_hex` in SQLite).
*   **Generic `NameToken::verify_update_transaction` and `UpdateTransactionError`** (re-exported in `name_token/src/lib.rs`):
    *   Locking-script-agnostic invariant check that shares output-0 and tail-output validation helpers with `verify_mint_transaction`.
    *   Enforces: non-empty inputs with matching `spent_prevouts` length; Input 0 spends `expected_source_outpoint` whose prevout inscription label matches `expected.label`; no other input (`1..`) carries an inscription; Output 0 carries `expected` inscription; and no other output (`1..`) carries an inscription.

### 2. Wallet Domain (`dns_nostr_wallet::domain`)

*   **`NameTokenAddress` value object (`name_token_address.rs`)**:
    *   Concrete network-validated value object (no generic typestate).
    *   `NameTokenAddress::parse(raw: &str, expected_network: Network) -> Result<Self, NameTokenAddressError>` rejects leading/trailing whitespace, requires the exact lowercase `name-token:` prefix, parses a Bitcoin Base58Check address, enforces `P2PKH` (rejecting SegWit, P2SH, Taproot), and checks `expected_network` (Mainnet `1...` vs. Testnet/Regtest `m...`/`n...`).
    *   Provides `from_pubkey_hash(pubkey_hash, network)`, `script_pubkey(&self) -> ScriptBuf`, `address(&self) -> &Address`, and `Display` emitting `name-token:<p2pkh-address>`.
*   **Non-incrementing token receive address (`DnsNostrWallet::current_token_address`)**:
    *   Derives the `P2PKH` address at `self.next_token_derivation_index` (`< 0x8000_0000`) and wraps it in `NameTokenAddress` without incrementing the index or staging changes. Index advancement continues to happen on block confirmation (`discover_block_token_outputs`) and on `wallet token-mint` (`record_broadcasted_mint`).
*   **Dynamic pending-spend derivation (zero SQLite schema changes)**:
    *   `DnsNostrWallet::pending_spend_txid(&self, outpoint: OutPoint) -> Option<Txid>` scans unconfirmed `bdk_wallet.transactions()` for an input spending `outpoint`.
    *   `active_tokens()` hides `Confirmed` Token UTXOs with a pending spend from `wallet token-list`; `sign_dns_zone_event(...)` rejects them with `WalletError::TokenPendingSpend`.
    *   When an unconfirmed transfer is evicted from the mempool, `RpcBlockchainAdapter::sync` removes it via `wallet.apply_evicted_txs(evicted)` so the token becomes active again.
*   **Source token selection by global `first_position`**:
    *   `DnsNostrWallet::build_and_sign_transfer_transaction(...)` filters wallet `Confirmed` `NameTokenOutput`s matching `label`.
    *   If none exist, it inspects non-confirmed outputs for `label` and returns the most specific lifecycle error in strict precedence order: `TokenPendingConfirmation` > `TokenSpent` > `TokenEvicted` > `TokenNotFound`.
    *   It joins each confirmed owned outpoint against non-revoked entries in `global_tokens` (returning `GlobalTokenIndexInconsistent` if any confirmed owned outpoint is missing from the global index), selects the candidate with the smallest global `first_position`, and checks `pending_spend_txid(selected.outpoint)` **after** selection (preventing retries from falling through to a younger duplicate).
*   **Transfer PSBT construction, verification, and hybrid signing**:
    *   Constructs the Same-Index Chain update transaction inside `build_and_sign_transfer_transaction` with a protocol-free Output 0 (`Inscription { label, sections: vec![] }`) locked to `recipient.script_pubkey()` at `minimal_non_dust()`, pinning `source.outpoint` to Input 0 and the inscribed output to Output 0 while excluding other Token UTXOs via `unspendable_outpoints()` (the wallet's existing UTXO protection list).
    *   Verifies the unsigned transaction via `NameToken::verify_update_transaction` and exact Output 0 script/value checks before signing.
    *   Hybrid-signs the PSBT: BDK signs BIP 84 SegWit inputs `1..N` (skipped when the over-funded Token UTXO requires zero BIP 84 inputs), and the wallet signs legacy Input 0 directly against the full persisted `source.txout.script_pubkey` (no `-txindex=1` or `non_witness_utxo` required).
*   **`WalletError` unification**:
    *   Widens `TokenNotFound`, `TokenPendingConfirmation`, `TokenSpent`, and `TokenEvicted` to carry `name_token::Label`, and adds `TokenPendingSpend`, `GlobalTokenIndexInconsistent`, and `UpdateLayout(UpdateTransactionError)`.

### 3. Application Layer (`dns_nostr_wallet::application`)

*   **`GetTokenAddressUsecase` (`get_token_address_usecase.rs`)**:
    *   Loads wallet, verifies configured network, syncs with Bitcoin Core, persists synced state, and returns `wallet.current_token_address()`.
*   **`SendTokenUsecase` (`send_token_usecase.rs`)**:
    *   Validates `NameTokenAddress::parse(recipient, self.network)?` and `name_token::Label::try_from(label.as_bytes())` before any DB/RPC I/O.
    *   Loads wallet, verifies network, syncs, performs Save #1 (preserving sync progress), fetches `global_tokens`, estimates fee rate, builds/signs the transfer, broadcasts, records the unconfirmed tx in `bdk_wallet`, and performs Save #2.
    *   Maps Save #2 failure to `BroadcastSucceededButPersistFailed { txid, source_outpoint, reason }` with an explicit do-not-retry message.
*   **`PublishDnsUsecase` (`publish_dns_usecase.rs`)**:
    *   Adds `PublishDnsUsecaseError::TokenPendingSpend { label, outpoint, spending_txid }` mapped from `WalletError::TokenPendingSpend`.

### 4. Adapters & Composition Root (`dns_nostr_wallet::adapters`, `main.rs`)

*   **`CliController` (`cli_controller.rs`)**:
    *   Groups wallet use cases in `WalletUsecases` (removing `#[allow(clippy::too_many_arguments)]`) and adds `WalletCommand::TokenAddress` and `WalletCommand::TokenSend { recipient, label }`, documenting that transferring a DNS-Nostr Token strips all protocol sections (including on self-transfers) until `token-update` is implemented.
*   **`RpcBlockchainAdapter` (`rpc_blockchain_adapter.rs`)**:
    *   Extends `format_broadcast_error` (which currently matches Bitcoin Core's `-26` `scriptpubkey` non-standard output rejection) to also match Bitcoin Core 28.1's `-26` non-standard bare-inscription input rejection and append the `-acceptnonstdtxn=1` hint.
*   **`main.rs`**:
    *   Instantiates `GetTokenAddressUsecase` and `SendTokenUsecase` and wires `WalletUsecases` into `CliController::new`.

## Alternatives Considered

### Alternative A: Nested `wallet token transfer <label> <address> [--yes] [--dry-run]` CLI Syntax

*   **Pros**: Matches the original draft in GitHub issue #39 and offers interactive safety flags (`--yes`, `--dry-run`).
*   **Cons**: Diverges from the flat non-interactive kebab-case commands used everywhere else in `dns_nostr_wallet` (`token-mint`, `token-list`, `dns-publish`, `send`) and adds interactive prompt handling to a scriptable CLI.
*   **Reason for Rejection**: Rejected by author ([issue #39 comment](https://github.com/luigiminardim/dns-nostr-tokens/issues/39#issuecomment-7750339594)): flat non-interactive `wallet token-address` and `wallet token-send` commands stay consistent with the existing CLI.

### Alternative B: `wallet token-send <label> <recipient>` Argument Order

*   **Pros**: Puts the token label first, matching `wallet token-mint <label>` and `wallet dns-publish <label>`.
*   **Cons**: Reverses the argument order of `wallet send <address> <amount_btc>`, increasing the chance of swapped-argument mistakes when sending assets.
*   **Reason for Rejection**: Supersedes the earlier draft in [issue #39 comment](https://github.com/luigiminardim/dns-nostr-tokens/issues/39#issuecomment-7750339594): matching `wallet send <address> <amount_btc>` with `wallet token-send <recipient> <label>` keeps all send commands consistent.

### Alternative C: Persisting `TokenOutputStatus::PendingSpend` in `name_token_outputs`

*   **Pros**: Tracks in-flight spends even for rare 0-BDK-input, 0-BDK-change over-funded transfers.
*   **Cons**: Requires a breaking SQLite schema change on `name_token_outputs`, creates silent downgrade corruption if an older binary opens the database, and forces updates across five wallet state-machine handlers (`mark_block_spent_token_outputs`, `upsert_confirmed_token_output`, `reconcile_token_outputs_with_local_chain`, `apply_evicted_txs`, and `unconfirmed_txids`).
*   **Reason for Rejection**: Supersedes the earlier draft in [issue #39 comment](https://github.com/luigiminardim/dns-nostr-tokens/issues/39#issuecomment-7750339594): deriving pending-spend dynamically from `bdk_wallet.transactions()` avoids any schema break and reuses BDK's existing mempool eviction and reorg tracking for all transfers involving BIP 84 inputs or change.

### Alternative D: Unconditionally Incrementing `next_token_derivation_index` in `wallet token-address`

*   **Pros**: Gives each `wallet token-address` call a fresh `P2PKH` address, avoiding address reuse across concurrent unconfirmed senders.
*   **Cons**: Calling `wallet token-address` 20+ times without receiving a confirmed token exhausts `TOKEN_DISCOVERY_GAP_LIMIT = 20`, stranding subsequent `wallet token-mint` and receive outputs on `wallet import`.
*   **Reason for Rejection**: Supersedes the earlier draft in [issue #39 comment](https://github.com/luigiminardim/dns-nostr-tokens/issues/39#issuecomment-7750339594): returning the current unused `next_token_derivation_index` without incrementing prevents gap-limit exhaustion caused by repeated unused `wallet token-address` calls, while `discover_block_token_outputs` and `record_broadcasted_mint` still advance the index automatically once used.

### Alternative E: Local-Only Duplicate Selection Without `NameTokenService::get_name_tokens`

*   **Pros**: Avoids adding a method to `NameTokenService`.
*   **Cons**: `wallet.sqlite` stores only each Token UTXO's latest confirmation coordinates, not its original mint `first_position`. After multi-hop transfers, local coordinates cannot reliably identify the oldest `non_root` duplicate.
*   **Reason for Rejection**: `NameTokenRepository::get_name_tokens_by_label` already exists (indexed by `idx_name_tokens_label_hex`), so exposing `NameTokenService::get_name_tokens` is minimal and preserves global `first_position` ordering.

### Alternative F: Restricting `wallet token-send` to DNS-Nostr RFC-1034 Labels, Global-Root Tokens, or Non-Empty Labels

*   **Pros**: Reuses `dns_nostr_token::Label` directly without widening `WalletError`.
*   **Cons**: Strands generic Name-Tokens, empty-string `""` labels, and `non_root` duplicate tokens that the wallet already discovers and lists.
*   **Reason for Rejection**: Supporting any UTF-8 `name_token::Label` (`0..=520` bytes) and transferring the oldest confirmed owned token by global `first_position` matches the `name_token` protocol.

### Alternative G: Accepting Bare Bitcoin Addresses, SegWit/P2SH Recipients, or Separating Testnet/Regtest Prefixes

*   **Pros**: Slightly shorter recipient strings or broader Bitcoin address compatibility.
*   **Cons**: Bare addresses risk sending Name-Tokens to standard wallets that cannot spend or track them; SegWit/P2SH outputs break bare-inscription `P2PKH` assumptions or create anyone-can-spend scripts; Testnet and Regtest share Bitcoin's standard Base58Check `0x6f` `P2PKH` prefix.
*   **Reason for Rejection**: Strict `name-token:<p2pkh-address>` ([issue #39 comment](https://github.com/luigiminardim/dns-nostr-tokens/issues/39#issuecomment-7750339594)) prevents accidental sends to non-token wallets while keeping standard Bitcoin Base58Check `P2PKH` network checks.

### Alternative H: Preserving Non-`dns-nostr` Protocol Sections on Transfer

*   **Pros**: Avoids stripping third-party protocol metadata when transferring a token.
*   **Cons**: Leaves sender-controlled metadata attached to a token whose custody has moved to a new owner.
*   **Reason for Rejection**: Stripping all protocol sections removes all sender-controlled protocol sections on transfer.

### Alternative I: Fetching `non_witness_utxo` via `getrawtransaction` for Input 0 Signing

*   **Pros**: Supplies `non_witness_utxo` to PSBT Input 0 in standard BIP 174 legacy form.
*   **Cons**: Requires Bitcoin Core `-txindex=1` and adds an extra RPC round-trip even though the wallet already persists the exact source `TxOut` in `wallet.sqlite`.
*   **Reason for Rejection**: Signing legacy Input 0 directly against the persisted `source.txout.script_pubkey` ([issue #39 comment](https://github.com/luigiminardim/dns-nostr-tokens/issues/39#issuecomment-7750339594)) works without `-txindex=1` or extra RPCs.

### Alternative J: Tracking Pending Self-Transfer Receipts Immediately or Showing Pending Spends in `wallet token-list`

*   **Pros**: Surfaces in-flight transfer activity inside `wallet token-list`.
*   **Cons**: Adds new display states and pending-receipt tracking complexity for a rare self-transfer case.
*   **Reason for Rejection**: Hiding pending-spend tokens from `wallet token-list` until confirmation or eviction keeps the listing contract simple and unambiguous.

## Non-Functional Requirements

*   **Security & Privacy**:
    *   `master_key` and derived `utxo_xpriv` values stay private inside `DnsNostrWallet` and are never logged, printed, or exposed in errors.
    *   `NameTokenAddress::parse(raw, expected_network)` rejects malformed, whitespace-padded, wrong-network, and non-`P2PKH` recipients before any database or RPC I/O.
    *   Stripping all protocol sections on transfer fails DNS resolution closed (`NXDomain`) upon confirmation so the former owner cannot continue publishing DNS records.
    *   Reusing the current unused `next_token_derivation_index` across concurrent unconfirmed senders is an accepted privacy trade-off in exchange for preventing `wallet import` gap-limit exhaustion from repeated unused `wallet token-address` calls.
*   **Consistency & Concurrency**:
    *   The wallet CLI assumes single-process execution per `DNS_NOSTR_WALLET_DIR` (no cross-process file lock).
    *   Two-phase persistence (`save` after sync, `save` after broadcast) preserves synced state even if fee estimation, building, or broadcast fails. If broadcast succeeds and the second `save` fails, `BroadcastSucceededButPersistFailed` prints the broadcast `txid`, `source_outpoint`, and a do-not-retry warning.
    *   In the rare case of an over-funded Token UTXO transferred with zero BIP 84 inputs and zero BIP 84 change, BDK's relevance filter may not track the unconfirmed tx locally; the token remains `Confirmed` locally until confirmation, while Bitcoin Core still rejects conflicting retries (`txn-mempool-conflict`).
*   **Backward Compatibility**:
    *   Zero SQLite schema changes on `wallet.sqlite` or `name-tokens.sqlite`.
    *   Zero code changes in `dns_nostr_server` or `dns_nostr_token`.

## Risks & Mitigations

*   **Concurrent `wallet token-address` and `wallet token-mint` sharing `derivation_index`**: Because `wallet token-address` does not increment `next_token_derivation_index`, running `wallet token-mint` before an incoming transfer confirms reuses the same `derivation_index` (`P2PKH` key) for both outputs. **Mitigation**: `name_token_outputs` is keyed by `(txid, vout)` (not `derivation_index`), so multiple `NameTokenOutput` rows can safely share a `derivation_index` and spend independently; `discover_block_token_outputs` scans all indices up to `next_token_derivation_index + TOKEN_DISCOVERY_GAP_LIMIT` and discovers both outputs.
*   **Non-standard relay policy (`-26`) on Mainnet / Testnet**: Bare-inscription outputs and inputs are non-standard under Bitcoin Core's default relay policy (`-26`) and require a node configured with `-acceptnonstdtxn=1` (regtest) or direct miner submission on public networks. **Mitigation**: `RpcBlockchainAdapter::format_broadcast_error` detects Bitcoin Core's `-26` rejection for both outputs (`scriptpubkey`) and bare-inscription inputs and appends an explicit `-acceptnonstdtxn=1` hint.
*   **Local/global index divergence (`GlobalTokenIndexInconsistent`)**: If `wallet.sqlite` and `name-tokens.sqlite` diverge (for example, manual deletion or partial corruption of `name-tokens.sqlite`), `wallet token-send` fails closed with `GlobalTokenIndexInconsistent { label, outpoint }` rather than guessing `first_position`. **Mitigation**: The user recovers by deleting `name-tokens.sqlite*` (or re-running `wallet import` in a fresh directory) and running any wallet sync command to rebuild the global Name-Token index from Bitcoin Core.

## Additional Resources

*   [GitHub Issue #39](https://github.com/luigiminardim/dns-nostr-tokens/issues/39) and [author design comment](https://github.com/luigiminardim/dns-nostr-tokens/issues/39#issuecomment-7750339594)
*   [Domain Model (`docs/domain.md`)](../domain.md)

## Future Improvements

*   **`wallet token-update`**: Reuse `NameToken::verify_update_transaction` and the foreign-UTXO Input 0 signing path so a recipient can attach their own `"dns-nostr"` Nostr pubkey (or other protocol sections) to a transferred Name-Token.
*   **`wallet token-revoke`**: Reuse the same foreign-UTXO Input 0 signing path to explicitly revoke an owned Name-Token without reinscribing Output 0.

--------------------------------------------------------------------------------

## Detailed Implementation Plan

### Phase 1: Core Protocol Additions (`name_token`)

#### 1. `name_token/src/name_token.rs` (Modify)

*   **Type / Scope**: Core domain entity & unit tests (`name_token`).
*   **Proposed Changes**:
    *   Add `UpdateTransactionError` (`Debug, Clone, PartialEq, Eq`, `Display`, `Error`) with variants `MissingInputs`, `PrevoutCountMismatch { expected: usize, actual: usize }`, `UnexpectedSourceOutpoint { expected: OutPoint, actual: OutPoint }`, `MissingSourceInscription`, `SourceLabelMismatch`, `UnexpectedInscribedInput { index: usize }`, `MissingTokenOutput`, `MissingTokenInscription`, `InscriptionMismatch`, and `UnexpectedInscribedOutput { index: usize }`.
    *   Extract private helpers on `NameToken` for output-0 inscription matching and tail-output scanning reused by `verify_mint_transaction` and `verify_update_transaction`.
    *   Add `NameToken::verify_update_transaction(expected_source_outpoint: OutPoint, expected: &Inscription, spent_prevouts: &[TxOut], tx: &Transaction) -> Result<(), UpdateTransactionError>`.
    *   Add unit tests in `test_name_token` covering valid updates (with/without extra BIP 84 inputs and change outputs, empty label, 520-byte label, stripped protocol sections) and each `UpdateTransactionError` variant.

#### 2. `name_token/src/name_token_service.rs` (Modify)

*   **Type / Scope**: Core domain service & unit tests (`name_token`).
*   **Proposed Changes**:
    *   Add `pub fn get_name_tokens(&self, label: &Label) -> Result<Vec<NameToken>, NameTokenServiceError>` delegating to `self.repository.get_name_tokens_by_label(label)`.
    *   Add unit tests in `test_name_token_service` covering empty results, multiple competing tokens (root, non-root, updated, revoked), and repository error propagation.

#### 3. `name_token/src/lib.rs` (Modify)

*   **Type / Scope**: Crate public exports (`name_token`).
*   **Proposed Changes**:
    *   Re-export `UpdateTransactionError` from `crate::name_token`.

*   **Phase 1 Checkpoint**: `just check && just test` (all `name_token` unit tests pass).

### Phase 2: Wallet Domain, Application & Adapters (`dns_nostr_wallet`)

#### 4. `dns_nostr_wallet/src/domain/name_token_address.rs` (Create)

*   **Type / Scope**: Domain value object & unit tests (`dns_nostr_wallet::domain`).
*   **Proposed Changes**:
    *   Define concrete `NameTokenAddress` (`Debug, Clone, PartialEq, Eq`, `Display`) and `NameTokenAddressError` (`MissingPrefix`, `InvalidAddress(String)`, `NetworkMismatch { expected: Network }`, `UnsupportedAddressType`).
    *   Implement `NameTokenAddress::parse(raw: &str, expected_network: Network) -> Result<Self, NameTokenAddressError>` rejecting leading/trailing whitespace, non-lowercase or missing `name-token:` prefix, malformed Base58Check addresses, wrong-network addresses, and non-`P2PKH` address types (SegWit, P2SH, Taproot).
    *   Implement `from_pubkey_hash(pubkey_hash: PubkeyHash, network: Network) -> Self`, `script_pubkey(&self) -> ScriptBuf`, `address(&self) -> &Address`, and `Display` emitting `name-token:<p2pkh-address>`.
    *   Add unit tests in `test_name_token_address` covering Mainnet (`1...`), Testnet/Regtest (`m...`/`n...`), and all rejection cases.

#### 5. `dns_nostr_wallet/src/domain/mod.rs` (Modify)

*   **Type / Scope**: Domain module declarations (`dns_nostr_wallet::domain`).
*   **Proposed Changes**:
    *   Export `pub mod name_token_address;`.

#### 6. `dns_nostr_wallet/src/domain/dns_nostr_wallet.rs` (Modify)

*   **Type / Scope**: Wallet aggregate root & unit tests (`dns_nostr_wallet::domain`).
*   **Proposed Changes**:
    *   Widen `WalletError::TokenNotFound`, `TokenPendingConfirmation`, `TokenSpent`, and `TokenEvicted` to carry `name_token::Label` (rendered via a UTF-8 / hex display helper) instead of duplicating DNS vs. non-DNS variants; add `WalletError::TokenPendingSpend { label: name_token::Label, outpoint: OutPoint, spending_txid: Txid }`, `WalletError::GlobalTokenIndexInconsistent { label: name_token::Label, outpoint: OutPoint }`, and `WalletError::UpdateLayout(UpdateTransactionError)` with `From<UpdateTransactionError>`.
    *   Add private helper `pending_spend_txid(&self, outpoint: OutPoint) -> Option<Txid>` scanning unconfirmed transactions in `self.bdk_wallet.transactions()`.
    *   Update `active_tokens(&self)` to skip `Confirmed` Token UTXOs where `pending_spend_txid(output.outpoint).is_some()`.
    *   Update `sign_dns_zone_event(...)` to check `pending_spend_txid(root_output.outpoint)` and return `WalletError::TokenPendingSpend`.
    *   Add `pub fn current_token_address(&self) -> Result<NameTokenAddress, WalletError>` deriving the `P2PKH` address at `self.next_token_derivation_index` (via `KeyDerivationPolicy::name_token_utxo_key`, enforcing `< 0x8000_0000`) without incrementing the index or staging changes.
    *   Add `pub fn build_and_sign_transfer_transaction(&mut self, recipient: &NameTokenAddress, label: &name_token::Label, global_tokens: &[NameToken], fee_rate: FeeRate) -> Result<Transaction, WalletError>`:
        *   filter `Confirmed` owned outputs matching `label`; if none exist, return the most specific non-confirmed lifecycle error in strict precedence order: `TokenPendingConfirmation` > `TokenSpent` > `TokenEvicted` > `TokenNotFound`;
        *   join confirmed owned outpoints against non-revoked `global_tokens` (returning `GlobalTokenIndexInconsistent` on mismatch), select minimum `first_position()`, and check `pending_spend_txid(selected.outpoint)` post-selection;
        *   construct protocol-free `expected_inscription = Inscription { label: label.clone(), sections: vec![] }`, `output_0_script = expected_inscription.to_script_pubkey(&recipient.script_pubkey())?`, and `output_0_value = output_0_script.minimal_non_dust()`;
        *   build PSBT with `TxBuilder::add_foreign_utxo` (`witness_utxo: Some(source.txout.clone())`, `non_witness_utxo: None`, `Weight::from_non_witness_data_size(108)` covering worst-case un-grinded RFC 6979 ECDSA `scriptSig`), `unspendable(self.unspendable_outpoints())`, and `TxOrdering::Custom` pinning `source.outpoint` to Input 0 and `output_0_script` to Output 0 (applying the Open Question 1 fallback only if `bdk_wallet 2.4.0` rejects 0-BDK-input builds);
        *   verify unsigned tx with `NameToken::verify_update_transaction` + exact Output 0 `script_pubkey` and `value` checks;
        *   hybrid sign: BDK `sign()` for BIP 84 SegWit inputs `1..N` (skipped when `psbt.inputs.len() == 1`, asserting `final_script_witness.is_some()` on inputs `1..N`), direct legacy ECDSA `SIGHASH_ALL` signing of Input 0 over full persisted `source.txout.script_pubkey`, attaching `final_script_sig`, and `psbt.extract_tx()`.
    *   Add unit tests in `test_dns_nostr_wallet` covering `current_token_address`, dynamic `pending_spend_txid` hiding/blocking and eviction recovery, BIP 84-funded transfer, 0-BDK-input transfer (with and without change), `first_position` duplicate selection, post-selection `TokenPendingSpend` (no fallthrough to younger duplicate), `GlobalTokenIndexInconsistent`, empty/non-DNS/520-byte labels, self-transfer, insufficient funds, and non-confirmed lifecycle error precedence.

#### 7. `dns_nostr_wallet/src/application/get_token_address_usecase.rs` (Create)

*   **Type / Scope**: Application use case & unit tests (`dns_nostr_wallet::application`).
*   **Proposed Changes**:
    *   Define `GetTokenAddressUsecase` and `GetTokenAddressUsecaseError` (`WalletNotFound`, `NetworkMismatch`, `Blockchain`, `Wallet(String)` — matching existing use cases where `WalletRepositoryError::NotFound` maps to `WalletNotFound` and other repository/wallet errors map to `Wallet(String)`).
    *   Implement `execute(&self) -> Result<NameTokenAddress, GetTokenAddressUsecaseError>`: load wallet -> verify network -> `blockchain.sync` -> `repository.save` -> `wallet.current_token_address()`.
    *   Add unit tests in `test_get_token_address_usecase` covering idempotent repeated calls, advancement after confirmed receive, sync persistence, uninitialized wallet, and network mismatch.

#### 8. `dns_nostr_wallet/src/application/send_token_usecase.rs` (Create)

*   **Type / Scope**: Application use case & unit tests (`dns_nostr_wallet::application`).
*   **Proposed Changes**:
    *   Define `SendTokenUsecase` and `SendTokenUsecaseError` (`InvalidRecipient(NameTokenAddressError)`, `InvalidLabel(name_token::ScriptPushError)`, `WalletNotFound`, `NetworkMismatch`, `TokenNotFound`, `TokenPendingConfirmation`, `TokenSpent`, `TokenEvicted`, `TokenPendingSpend { label, outpoint, spending_txid }`, `GlobalTokenIndexInconsistent { label, outpoint }`, `InsufficientFunds`, `Blockchain`, `GlobalTokenIndex`, `Wallet(String)` — mapping `WalletRepositoryError::NotFound` to `WalletNotFound` and other repository/wallet errors to `Wallet(String)` — and `BroadcastSucceededButPersistFailed { txid, source_outpoint, reason }` with do-not-retry guidance in `Display`).
    *   Implement `execute(&self, recipient: &str, label: &str) -> Result<Txid, SendTokenUsecaseError>`: validate recipient & UTF-8 label (zero DB/RPC I/O) -> load wallet -> verify network -> sync -> Save #1 -> `name_token_service.get_name_tokens` -> `estimate_fee_rate` -> `build_and_sign_transfer_transaction` -> `broadcast` -> `record_broadcasted_transaction` -> Save #2 -> `Ok(txid)`.
    *   Add unit tests in `test_send_token_usecase` covering fail-fast validation without DB/RPC I/O, normal transfer + two-phase save, Save #2 failure (`BroadcastSucceededButPersistFailed`), `TokenPendingSpend`, duplicate `first_position` ordering, empty/non-DNS/520-byte labels, and error paths.

#### 9. `dns_nostr_wallet/src/application/publish_dns_usecase.rs` (Modify)

*   **Type / Scope**: Application use case & unit tests (`dns_nostr_wallet::application`).
*   **Proposed Changes**:
    *   Add `PublishDnsUsecaseError::TokenPendingSpend { label: Label, outpoint: OutPoint, spending_txid: Txid }`.
    *   Replace `impl From<WalletError> for PublishDnsUsecaseError` with a private mapping helper called via `.map_err(...)` in `execute()` that binds the already-validated `dns_nostr_token::Label` for `TokenNotFound`, `TokenPendingConfirmation`, `TokenSpent`, `TokenEvicted`, and `TokenPendingSpend`.
    *   Add unit test verifying `PublishDnsUsecase` returns `TokenPendingSpend` when an unconfirmed transfer spends the global root token.

#### 10. `dns_nostr_wallet/src/application/mod.rs` (Modify)

*   **Type / Scope**: Application module declarations (`dns_nostr_wallet::application`).
*   **Proposed Changes**:
    *   Export `pub mod get_token_address_usecase;` and `pub mod send_token_usecase;`.

#### 11. `dns_nostr_wallet/src/adapters/cli_controller.rs` (Modify)

*   **Type / Scope**: CLI adapter & unit tests (`dns_nostr_wallet::adapters`).
*   **Proposed Changes**:
    *   Introduce `pub struct WalletUsecases` grouping all wallet use cases; change `CliController::new(usecases: WalletUsecases)` and remove `#[allow(clippy::too_many_arguments)]`.
    *   Add `WalletCommand::TokenAddress` and `WalletCommand::TokenSend { recipient: String, label: String }` with help text warning that transferring a DNS-Nostr Token clears its DNS/Nostr binding (including on self-transfers) until `token-update` is implemented.
    *   Add `CliControllerError::GetTokenAddress(GetTokenAddressUsecaseError)` and `CliControllerError::SendToken(SendTokenUsecaseError)` and command dispatch formatting (`name-token:<p2pkh-address>` and bare `<txid>`).
    *   Update existing `test_cli_controller` tests for `WalletUsecases` and add tests for `wallet token-address` and `wallet token-send`.

#### 12. `dns_nostr_wallet/src/adapters/rpc_blockchain_adapter.rs` (Modify)

*   **Type / Scope**: Bitcoin Core RPC adapter & unit tests (`dns_nostr_wallet::adapters`).
*   **Proposed Changes**:
    *   Extend `format_broadcast_error` to match Bitcoin Core 28.1's exact `-26` rejection message for non-standard bare-inscription inputs (verified on regtest during implementation) in addition to `scriptpubkey`, appending the `-acceptnonstdtxn=1` hint.
    *   Add unit test in `test_rpc_blockchain_adapter` covering the input-rejection error string.

#### 13. `dns_nostr_wallet/src/main.rs` (Modify)

*   **Type / Scope**: Composition root (`dns_nostr_wallet`).
*   **Proposed Changes**:
    *   Instantiate `GetTokenAddressUsecase` and `SendTokenUsecase` and pass `WalletUsecases` into `CliController::new`.

*   **Phase 2 Checkpoint**: `just check && just test` (all workspace unit tests pass).

### Phase 3: End-to-End Suites (`end_to_end`)

#### 14. `end_to_end/src/dns_nostr_wallet_e2e/token_address_e2e/` (Create exact files)

*   **Type / Scope**: Black-box regtest E2E suite (`end_to_end`).
*   **Exact Files to Create**:
    *   `end_to_end/src/dns_nostr_wallet_e2e/token_address_e2e/mod.rs`
    *   `end_to_end/src/dns_nostr_wallet_e2e/token_address_e2e/returns_same_address_without_advancing_index.rs`
    *   `end_to_end/src/dns_nostr_wallet_e2e/token_address_e2e/advances_after_confirmed_receive_and_mint.rs`
    *   `end_to_end/src/dns_nostr_wallet_e2e/token_address_e2e/rejects_uninitialized_wallet_and_unknown_flags.rs`

#### 15. `end_to_end/src/dns_nostr_wallet_e2e/token_send_e2e/` (Create exact files)

*   **Type / Scope**: Black-box regtest E2E suite (`end_to_end`).
*   **Exact Files to Create**:
    *   `end_to_end/src/dns_nostr_wallet_e2e/token_send_e2e/mod.rs`
    *   `end_to_end/src/dns_nostr_wallet_e2e/token_send_e2e/transfers_confirmed_token_and_blocks_pending_spend.rs` (normal BIP 84-funded transfer, hidden from sender `token-list` while unconfirmed, repeat `token-send` and `dns-publish` fail with `TokenPendingSpend`, recipient discovers via `token-list` and fresh `wallet import` as `valid` with `nostr_pubkey: null`, sender marks `Spent`)
    *   `end_to_end/src/dns_nostr_wallet_e2e/token_send_e2e/transfers_overfunded_token_without_bdk_inputs.rs` (0-BDK-input transfer both with BIP 84 change and without change)
    *   `end_to_end/src/dns_nostr_wallet_e2e/token_send_e2e/transfers_generic_empty_and_max_length_labels.rs` (non-DNS, empty `""`, and 520-byte UTF-8 labels)
    *   `end_to_end/src/dns_nostr_wallet_e2e/token_send_e2e/selects_oldest_duplicate_by_first_position.rs` (owns root + `non_root`; owns multiple `non_root` duplicates)
    *   `end_to_end/src/dns_nostr_wallet_e2e/token_send_e2e/self_transfer_rediscovers_protocol_free_token.rs`
    *   `end_to_end/src/dns_nostr_wallet_e2e/token_send_e2e/recovers_from_reorg_and_eviction.rs` (`invalidateblock` restores token availability)
    *   `end_to_end/src/dns_nostr_wallet_e2e/token_send_e2e/rejects_invalid_recipient_and_label_inputs.rs` (missing/uppercase prefix, bare address, SegWit/P2SH, wrong network, `> 520`-byte label)

#### 16. `end_to_end/src/dns_nostr_wallet_e2e/mod.rs` & `end_to_end/src/dns_nostr_wallet_e2e/utils/wallet_cli.rs` (Modify)

*   **Type / Scope**: Wallet E2E suite runner & CLI helpers (`end_to_end`).
*   **Proposed Changes**:
    *   Add `token_address` and `token_send` helper methods to `end_to_end/src/dns_nostr_wallet_e2e/utils/wallet_cli.rs` (if not already generic).
    *   Register and invoke `token_address_e2e::run_all` and `token_send_e2e::run_all` in `end_to_end/src/dns_nostr_wallet_e2e/mod.rs`.

#### 17. `end_to_end/src/wallet_server_e2e/transfer_revokes_dns_and_resolves_nxdomain.rs` (Create) & `end_to_end/src/wallet_server_e2e/mod.rs` (Modify)

*   **Type / Scope**: Full-stack wallet + server E2E scenario (`end_to_end`).
*   **Proposed Changes**:
    *   Mint DNS-Nostr Token -> publish zone -> verify `dns_nostr_server` resolves TXT -> run `wallet token-send` to recipient -> mine block -> assert `dns_nostr_server` returns `NXDomain` and recipient owns the valid protocol-free token.
    *   Register scenario in `end_to_end/src/wallet_server_e2e/mod.rs`.

*   **Phase 3 Checkpoint**: `just test-e2e` (full-stack regtest E2E suite passes).

### Phase 4: Documentation & Directory Contracts

#### 18. Documentation & Directory Contracts (Modify)

*   **Type / Scope**: Project & directory contract documentation (per `AGENTS.md`).
*   **Proposed Changes**:
    *   `docs/domain.md`: Add `NameTokenAddress`, `NameTokenService::get_name_tokens`, `NameToken::verify_update_transaction`, `GetTokenAddressUsecase`, `SendTokenUsecase`, and `DnsNostrWallet` transfer/pending-spend behavior.
    *   `AGENTS.md`: Update header summary, architecture description, and `just wallet` command list with `token-address` and `token-send <recipient> <label>`.
    *   Update directory `README.md` contracts in the same change for altered public symbols, invariants, and side effects:
        *   `name_token/src/README.md`
        *   `dns_nostr_wallet/README.md`
        *   `dns_nostr_wallet/src/README.md`
        *   `dns_nostr_wallet/src/domain/README.md`
        *   `dns_nostr_wallet/src/application/README.md`
        *   `dns_nostr_wallet/src/adapters/README.md`
        *   `end_to_end/src/dns_nostr_wallet_e2e/README.md`
        *   `end_to_end/src/wallet_server_e2e/README.md`

*   **Phase 4 Checkpoint**: `just check && just test && just test-e2e`.

### Verification Plan

*   **Static Analysis & Compilation**: `just check` (`RUSTFLAGS="-D warnings" cargo check --workspace --all-targets`) and `just build` (`cargo build --workspace`).
*   **Offline Unit Tests**: `just test` (`cargo test --workspace`), covering `name_token`, `dns_nostr_token`, `dns_nostr_server`, and `dns_nostr_wallet` (including all new unit tests in `name_token`, `name_token_service`, `name_token_address`, `dns_nostr_wallet`, `get_token_address_usecase`, `send_token_usecase`, `publish_dns_usecase`, `cli_controller`, and `rpc_blockchain_adapter`).
*   **Full-Stack Regtest E2E Suite**: `just test-e2e` (starts Bitcoin Core 28.1 regtest + Nostr relay, builds `dns_nostr_server` and `dns_nostr_wallet`, and runs `end_to_end`, including `token_address_e2e`, `token_send_e2e`, and `wallet_server::transfer_revokes_dns_and_resolves_nxdomain`).
*   **Runtime Checks During Implementation**:
    *   Confirm `bdk_wallet 2.4.0` 0-BDK-input `add_foreign_utxo` + `apply_unconfirmed_txs` behavior (with and without change) in unit and regtest E2E tests (applying the Open Question 1 fallback if rejected).
    *   Confirm `output_0_script.minimal_non_dust()` for a 520-byte label passes Bitcoin Core 28.1 regtest relay policy (applying the Open Question 2 dust formula fallback if rejected).
    *   Capture Bitcoin Core 28.1's exact `-26` error string for non-standard bare-inscription inputs and align `RpcBlockchainAdapter::format_broadcast_error` and its unit test.

--------------------------------------------------------------------------------

*Drafted with EGM (Engineering Guidance Method)*
