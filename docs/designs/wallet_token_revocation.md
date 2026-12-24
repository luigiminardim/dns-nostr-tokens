# Wallet Name-Token Revocation (`wallet token-revoke <label>`)

*   **Author:** Luigi Minardi
*   **Status:** Implemented
*   **Date:** 2026-12-21

--------------------------------------------------------------------------------

## Overview

This design adds Name-Token revocation to `dns_nostr_wallet`, tracking [GitHub issue #40](https://github.com/luigiminardim/dns-nostr-tokens/issues/40). It introduces a single non-interactive CLI command:

*   `wallet token-revoke <label>` validates a generic UTF-8 `name_token::Label` (`0..=520` bytes), syncs the wallet with Bitcoin Core, selects the oldest confirmed wallet-owned Name-Token for `<label>` by global `first_position` (the `(block_height, tx_index, vout)` mint-order tuple defined in [docs/domain.md](../domain.md)), builds and broadcasts a Bitcoin transaction that spends the Token UTXO at Input 0 into a single non-dust standard BIP 84 `Internal` change output (with zero Name-Token inscriptions), records the broadcast transaction in `bdk_wallet`, and prints the bare `<txid>` to stdout.

Revocation operates purely on-chain against Bitcoin Core with zero Nostr relay I/O and zero SQLite schema migrations. Because Name-Token inscriptions are embedded as data pushes followed by `OP_DROP` before a standard `P2PKH` lock in the Token UTXO's `scriptPubKey` ("bare-inscription" outputs), a freshly minted Token UTXO carries `minimal_non_dust()` (`>= 579` sats), whereas a 1-input legacy to 1-output `P2WPKH` revocation costs `484` sats total (`190` sats fee + `294` sats `P2WPKH` dust at `1 sat/vB`). Ordinary regtest revocations therefore self-fund with zero BIP 84 inputs. When the Token UTXO alone cannot cover fees plus a non-dust change output, the wallet adds economical BIP 84 inputs; it never burns funds via `OP_RETURN`.

Upon broadcast, `wallet token-list` hides the revoked token immediately and `wallet balance` trusts the wallet-authored BIP 84 internal change output. After 1 Bitcoin confirmation, `NameTokenService` appends `NameTokenEvent::Revoked`: under First-is-Root Uniqueness (where multiple confirmed tokens for the same label can coexist on-chain, the earliest non-revoked token is `Valid` / global root, and later ones are `NonRoot`), `NameTokenService` promotes the next earliest competing non-revoked token if one exists. Once synced, `dns_nostr_server` either resolves that promoted token (if it carries a valid `dns-nostr` payload section and published Nostr zone) or returns `NXDomain` if no competing token exists.

## The Problem

Today, `dns_nostr_wallet` can mint DNS-Nostr Tokens (`wallet token-mint`), transfer Name-Tokens (`wallet token-send`), list owned Name-Tokens (`wallet token-list`), and publish DNS zones (`wallet dns-publish`), but users have no way to terminate a Name-Token's on-chain lineage or reclaim satoshis locked inside an unwanted or `NonRoot` Token UTXO.

Existing commands cannot fill this gap for four reasons:

1.  **Isolated token key chain**: Token UTXOs live on `m/44'/coin'/0'/0x6E616D65/i` (bare-inscription `P2PKH` outputs), separate from BIP 84 Standard UTXOs (`m/84'/coin'/0'/{0,1}/i`, `P2WPKH`), so `wallet send` cannot see or spend them.
2.  **`token-send` preserves lineage**: Under the Same-Index Chain rule, spending a Token UTXO at Input `i` with a replacement Name-Token inscription at Output `i` updates the token's lineage rather than revoking it. `wallet token-send` always constructs a Same-Index Chain update at Output 0, so it cannot terminate a token or return its satoshis to the wallet's spendable Bitcoin balance.
3.  **BDK unconfirmed-change trust split on 0-BIP-84-input revocations**: Delegating spendable balance solely to `bdk_wallet.balance().trusted_spendable()` treats an unconfirmed `Internal` change output from a 0-BIP-84-input revocation as `untrusted_pending` (hiding the returned sats from `wallet balance`), while `unspendable_outpoints()` allows spending it. Without unifying wallet-authored change trust in `DnsNostrWallet`, `wallet balance` and coin selection disagree after every self-funded revocation.
4.  **Defects in existing token-spend PSBT construction**: The existing `DnsNostrWallet::build_update_psbt` reveals an internal change address before coin selection succeeds (dirtying BDK state on failure), falls back silently on fee overflow, omits `+1 wu` for legacy Input 0's `0x00` witness-item-count byte on SegWit co-funded transactions, includes uneconomical dust BIP 84 candidates, permits dropping sub-dust change outputs, and computes `InsufficientFunds.needed` with SegWit overhead even when no SegWit inputs are selected.

## Goals

*   **Protocol pre-sign verification (`name_token`)**: Add `NameToken::verify_revoke_transaction` and `RevokeTransactionError` (sharing source-input checks with `verify_update_transaction`) so no wallet can sign a revocation that spends a second inscribed input, produces zero outputs, or emits any inscribed output.
*   **Unified, structurally sound token-spend PSBT construction (`DnsNostrWallet`)**:
    *   Unify `build_update_psbt` and revocation construction into a single parameterized token-spend PSBT builder that fixes deferred internal change-address reveal, checked fee arithmetic, economical BIP 84 candidate filtering, SegWit legacy-input witness weight accounting, and empty-selection `InsufficientFunds` reporting across `token-send`, `dns-publish`, and `token-revoke`.
    *   Enforce a mandatory single non-dust BIP 84 `Internal` change output for revocation (self-funding with 0 BIP 84 inputs when possible, co-funding with economical BIP 84 inputs otherwise, never burning via `OP_RETURN`), without advancing `next_token_derivation_index`.
*   **Unified wallet-authored unconfirmed change trust**: Route both `spendable_balance()` and `unspendable_outpoints()` through a single trust predicate so unconfirmed `Internal` change from 0-BIP-84-input revocations is immediately visible in `wallet balance` and spendable.
*   **Purely on-chain application & CLI flow**: Add `RevokeTokenUsecase` (no `NostrRelayPort` dependency) and `wallet token-revoke <label>`, validating generic UTF-8 `name_token::Label` (`0..=520` bytes) before any DB or RPC I/O, printing bare `<txid>` to stdout, and extending Bitcoin Core RPC `-26` broadcast diagnostics to explain bare-inscription input rejection when `-acceptnonstdtxn=1` is not enabled.
*   **Zero schema migrations**: Reuse `TokenOutputStatus::Spent` in `wallet.sqlite` (updating `TokenSpent` error copy to note transfer or revocation) and leave `name-tokens.sqlite`, `dns_nostr_token`, and `dns_nostr_server` unchanged.
*   **Verification & documentation**: Cover the feature with unit tests and regtest E2E suites (`token_revoke_e2e` and `wallet_server_e2e`), and update `AGENTS.md`, `README.md`, `docs/domain.md`, and affected per-directory `README.md` contracts.

## Non-Goals

*   Interactive confirmation prompts or `--yes`, `--force`, `--dry-run`, `--fee-rate`, or `--outpoint` CLI flags.
*   Publishing Nostr NIP-09 deletion events or modifying Nostr relay state.
*   Burning Token UTXO satoshis via `OP_RETURN` or permitting 0-output or sub-dust revocations.
*   Non-UTF-8 hex label targeting (`--label-hex`), batch revoking multiple tokens, RBF/CPFP fee bumping, or standalone `wallet token-update`.
*   Any `wallet.sqlite` or `name-tokens.sqlite` schema migration (no `TokenOutputStatus::Revoked` variant).
*   Write-ahead pre-broadcast persistence, cross-process wallet lockfile, global fee-rate ceiling policy, or `dns_nostr_server` telemetry changes.

## Critical User Journeys (CUJs)

### CUJ 1: Revoking a Confirmed DNS-Nostr Token (Self-Funded, 0 BIP 84 Inputs)

*   **Given**: A user owns a confirmed DNS-Nostr Token for `alice` (carrying `minimal_non_dust()`, `>= 579` sats) with an active DNS zone published on Nostr, and `dns_nostr_server` resolves `alice.nostr.dns.name.`. The user may hold zero BIP 84 funds.
*   **When**: The user runs `wallet token-revoke alice`.
*   **Then**: The wallet validates `alice`, syncs with Bitcoin Core, selects the confirmed Token UTXO, builds a 1-input legacy `P2PKH` to 1-output `P2WPKH` transaction (`190 vB`, 0 BIP 84 inputs) paying `source.txout.value - fee` to a revealed BIP 84 `Internal` change address, verifies it with `NameToken::verify_revoke_transaction`, signs, broadcasts, records the transaction in `bdk_wallet`, and prints `<txid>`.
    *   **Immediately after broadcast**:
        *   `wallet token-list` hides `alice`;
        *   `wallet balance` includes the unconfirmed internal change output in spendable balance (and subsequent sends can spend it).
    *   **Once mined into a block**:
        *   `wallet token-list` permanently omits `alice` (marked `Spent` in `wallet.sqlite`);
        *   `NameTokenService` records `NameTokenEvent::Revoked`;
        *   `dns_nostr_server` returns `NXDomain` for `alice.nostr.dns.name.`;
        *   a fresh `wallet import` of the same seed sees `alice` as revoked and recovers the returned sats in the BIP 84 balance.

### CUJ 2: Revoking a Low-Value or High-Feerate Token Co-Funded by BIP 84 Inputs (and `InsufficientFunds`)

*   **Given**: A user owns a confirmed Token UTXO whose value is less than the 1-in/1-out legacy fee plus `P2WPKH` dust (for example, a 400-sat Token UTXO on regtest where the minimum at `1 sat/vB` is `190 + 294 = 484` sats, or a normal Token UTXO at a high fee rate).
*   **When**: The user runs `wallet token-revoke <label>`.
*   **Then**:
    *   If the wallet holds economical spendable BIP 84 UTXOs (each worth more than the marginal fee to spend it) whose combined value with the Token UTXO covers the hybrid SegWit fee plus `P2WPKH` dust, the wallet builds a hybrid SegWit transaction (legacy Input 0 + BIP 84 inputs -> single BIP 84 `Internal` change output), broadcasts it, and prints `<txid>`.
    *   If total available funds (Token UTXO plus economical BIP 84 UTXOs) cannot cover `fee + change_dust`, the command fails with `InsufficientFunds` explaining that revocation requires enough total funds to cover the mining fee plus a non-dust standard change output (no burning), leaves no dirty staged BDK address state, and broadcasts nothing.

### CUJ 3: Retrying Revocation or Publishing DNS While Unconfirmed (and Mempool Eviction / Reorg Recovery)

*   **Given**: A user has broadcast `wallet token-revoke alice` and the transaction is unconfirmed in the mempool.
*   **When**: The user runs `wallet token-revoke alice`, `wallet token-send <recipient> alice`, or `wallet dns-publish alice --zone-file <path>`.
*   **Then**: Each command fails with `TokenPendingSpend` citing the source `outpoint` and in-flight `spending_txid`, without broadcasting a conflicting transaction or falling through to a younger duplicate token. If the unconfirmed revocation is evicted from the mempool (or its confirming block is reorged out) and the wallet syncs, `alice` returns to `wallet token-list` and becomes revocable/transferable again.

### CUJ 4: Revoking with Duplicate Owned Tokens or a Competing Third-Party Token (First-is-Root Promotion)

*   **Given**: Two confirmed non-revoked tokens exist for `alice`: an earlier global root (`Valid`) token owned by Wallet A, and a later `NonRoot` token owned by Wallet B (or a second `NonRoot` duplicate owned by Wallet A).
*   **When**: Wallet A runs `wallet token-revoke alice` and the transaction confirms.
*   **Then**: Wallet A revokes the token with the smallest global `first_position` (the global root). Once confirmed, `NameTokenService` appends `NameTokenEvent::Revoked` to the earlier token and promotes the next earliest non-revoked token to global root under First-is-Root Uniqueness. Once synced, `dns_nostr_server` resolves `alice.nostr.dns.name.` using Wallet B's promoted token (or Wallet A's remaining duplicate if it carries a valid `dns-nostr` inscription section—a structured JSON section holding the Nostr pubkey for DNS resolution—and a published zone).

### CUJ 5: Revoking a Generic Name-Token or Re-Minting a Previously Revoked Label

*   **Given**: A user owns a confirmed generic Name-Token with a non-DNS label (e.g., `"My Label!"`), empty label (`""`), or 520-byte UTF-8 label; or a user revokes `alice`, waits for confirmation, and later runs `wallet token-mint alice` in the same wallet.
*   **When**: The user runs `wallet token-revoke <label>`, or re-mints `alice` after revocation confirms.
*   **Then**: `wallet token-revoke` accepts any valid UTF-8 `name_token::Label` (`0..=520` bytes) and revokes it identically to a DNS-Nostr Token. If the same wallet later re-mints `alice`, `KeyDerivationPolicy::nostr_key` derives the same deterministic Nostr keypair for `alice`; because revocation does not delete Nostr relay events, any zone file previously published by that wallet for `alice` resumes serving from `dns_nostr_server` as soon as the new mint confirms and the server syncs, without requiring a new `wallet dns-publish`.

## Technical Plan (Architecture)

Dependencies remain strictly inward (`adapters -> application -> domain -> name_token`). `dns_nostr_token`, `dns_nostr_server`, `wallet.sqlite` schema, and `name-tokens.sqlite` schema require no changes. `RevokeTokenUsecase` has no dependency on `NostrRelayPort`.

### Component & Data Flow

```text
CLI: `wallet token-revoke <label>`
  CliController
    └── RevokeTokenUsecase
          ├── name_token::Label::try_from(label.as_bytes())                 # fail-fast 0..=520 B UTF-8, zero I/O
          ├── NameTokenWalletRepository::load() + network check
          ├── BlockchainPort::sync(&mut wallet, &name_token_service)
          ├── NameTokenWalletRepository::save(&mut wallet)                  # Save #1: persist sync progress
          ├── NameTokenService::get_name_tokens(&label)                     # global tokens for first_position
          ├── BlockchainPort::estimate_fee_rate()
          ├── DnsNostrWallet::build_and_sign_revoke_transaction(&label, &global_tokens, fee_rate)
          │     ├── select oldest confirmed token + check pending spend
          │     ├── unified token-spend PSBT builder (0-BIP84 legacy OR economical-BIP84 hybrid SegWit -> 1 Internal P2WPKH)
          │     ├── NameToken::verify_revoke_transaction(source, label, prevouts, tx)
          │     ├── wallet-side single-output, script, and dust checks
          │     └── hybrid_sign_token_spend_psbt (legacy P2PKH Input 0 + SegWit P2WPKH Inputs 1..N)
          ├── BlockchainPort::broadcast(&tx)                                # RPC -26 matches "nonstandard-inputs"
          ├── DnsNostrWallet::record_broadcasted_transaction(tx, seen_at)   # indexes Output 0 in bdk_wallet
          ├── NameTokenWalletRepository::save(&mut wallet)                  # Save #2: persist broadcast tx
          └── stdout: "<txid>"
```

### 1. Protocol Pre-Sign Verification (`name_token`)

`name_token::NameToken` gains `verify_revoke_transaction` alongside `verify_mint_transaction` and `verify_update_transaction`:

```text
NameToken::verify_revoke_transaction(
    expected_source_outpoint: OutPoint,
    expected_label: &Label,
    spent_prevouts: &[TxOut],
    tx: &Transaction,
) -> Result<(), RevokeTransactionError>
```

*   **Shared input validation**: Both `verify_update_transaction` and `verify_revoke_transaction` share source-and-tail input checks enforcing:
    1.  `tx.input` is non-empty (`MissingInputs`).
    2.  `spent_prevouts.len() == tx.input.len()` (`PrevoutCountMismatch`).
    3.  `tx.input[0].previous_output == expected_source_outpoint` (`UnexpectedSourceOutpoint`).
    4.  `spent_prevouts[0]` parses as a Name-Token inscription (`MissingSourceInscription`) whose label equals `expected_label` (`SourceLabelMismatch`).
    5.  Every tail input `spent_prevouts[1..]` parses as non-inscribed (`UnexpectedInscribedInput`), preventing accidental multi-token revocation.
*   **Revocation output validation**: `verify_revoke_transaction` additionally enforces:
    6.  `tx.output` is non-empty (`MissingOutputs`).
    7.  Every output in `tx.output` parses as non-inscribed (`UnexpectedInscribedOutput`), ensuring Output 0 does not preserve lineage under the Same-Index Chain rule and Outputs `1..` do not inadvertently mint a new Name-Token.
*   **Wallet-side post-build checks**: After `verify_revoke_transaction` succeeds, `DnsNostrWallet::build_and_sign_revoke_transaction` checks that `tx.output.len() == 1`, `tx.output[0].script_pubkey` matches the revealed BIP 84 `Internal` change script, and `tx.output[0].value >= change_dust`, returning `Err(WalletError::TxBuild(...))` on any mismatch.

### 2. Revocation Selection, Unified Token-Spend PSBT Construction, and Economics (`DnsNostrWallet`)

Matching `DnsNostrWallet::build_and_sign_transfer_transaction`, revocation exposes a single domain entry point:

```text
DnsNostrWallet::build_and_sign_revoke_transaction(
    &mut self,
    label: &name_token::Label,
    global_tokens: &[NameToken],
    fee_rate: FeeRate,
) -> Result<Transaction, WalletError>
```

*   **Token selection & error precedence**: Shared oldest-confirmed selection picks the confirmed wallet-owned token for `label` with the smallest global `first_position`.
    *   If a local confirmed token is missing from `global_tokens`, selection fails closed with `GlobalTokenIndexInconsistent` (indicating local/global SQLite divergence).
    *   If no confirmed token exists, non-confirmed local states are classified with strict precedence: `TokenPendingConfirmation` (unconfirmed mint) > `TokenSpent` (confirmed spend) > `TokenEvicted` (mint transaction evicted from mempool) > `TokenNotFound`.
    *   If the selected confirmed token already has an in-flight unconfirmed spend in `bdk_wallet`, revocation fails immediately with `TokenPendingSpend` without falling through to a younger duplicate.
*   **Unified token-spend PSBT builder**: `build_update_psbt` (used by `token-send` and `dns-publish` self-updates) and revocation share a single parameterized token-spend PSBT builder (`build_token_spend_psbt`) supporting two output modes: an inscribed Output 0 with optional change (`InscribedWithOptionalChange`), or a mandatory single non-dust BIP 84 `Internal` change output (`MandatoryChangeOnly`). Unifying the builder fixes five structural invariants across all token-spend commands:
    1.  **Post-selection address reveal**: Change-output size and dust threshold are computed before coin selection; `next_unused_address(KeychainKind::Internal)` is revealed only after coin selection succeeds so failed builds never dirty staged BDK keychain state.
    2.  **Checked fee arithmetic**: Weight-to-fee conversion and `fee + change_dust` addition use checked arithmetic, returning `WalletError::TxBuild` on overflow rather than falling back to zero.
    3.  **0-BIP-84 legacy path vs. economical BIP 84 hybrid SegWit path**: Revocation uses a pure legacy 1-in/1-out transaction whenever `source.txout.value >= fee_1_1 + change_dust`. Otherwise it selects from spendable BIP 84 UTXOs filtered to economical candidates (value strictly greater than the marginal fee to spend one `P2WPKH` input), accounting for legacy Input 0's `0x00` witness-item-count byte on SegWit co-funded transactions.
    4.  **Accurate `InsufficientFunds` shortfall**: Reports legacy 1-in/1-out overhead when no economical BIP 84 inputs were selected, and hybrid SegWit overhead when economical inputs were selected.
    5.  **Shared hybrid signing**: Transfer, self-update, and revocation share `hybrid_sign_token_spend_psbt`, and revocation leaves `next_token_derivation_index` unchanged.

### 3. Unified Wallet-Authored Change Trust

In `dns_nostr_wallet`, `pending_spend_txid()`, `active_tokens()` (used by `wallet token-list`), and `unconfirmed_txids()` (used for mempool-eviction probing in `RpcBlockchainAdapter::sync`) all query `bdk_wallet`'s transaction graph. Because `bdk_wallet` only indexes transactions that touch at least one BDK-tracked input or output, paying revocation Output 0 to a revealed `KeychainKind::Internal` script guarantees that `bdk_wallet.apply_unconfirmed_txs` indexes even 0-BIP-84-input revocations automatically with zero SQLite schema changes.

To eliminate the trust split between `wallet balance` and coin selection on those 0-BIP-84-input revocations, `DnsNostrWallet` enforces one spendability policy across both `spendable_balance()` and `unspendable_outpoints()`:

1.  **Immature coinbase outputs are unspendable**: Any output whose creating transaction is a coinbase with fewer than `100` confirmations (or unconfirmed) is excluded (reusing the existing coinbase-maturity check in `unspendable_outpoints()`).
2.  **Confirmed non-coinbase outputs are spendable**: All other confirmed UTXOs are trusted.
3.  **Unconfirmed `Internal` change outputs are spendable only if wallet-authored**: Look up the creating transaction in `bdk_wallet`; if missing (`None`), fail closed (`false`). Otherwise trust the output iff the transaction spends at least one BDK-owned BIP 84 input (`sent > 0`) OR spends at least one confirmed wallet-owned `NameTokenOutput`.
4.  **Unconfirmed `External` outputs are unspendable**: Unconfirmed external receives remain untrusted until 1 confirmation.

`GetBalanceUsecase` already delegates solely to `wallet.spendable_balance()` (single bucket, no `untrusted_pending` display), so unifying `spendable_balance()` and `unspendable_outpoints()` introduces no balance double-counting and requires zero changes to `GetBalanceUsecase`.

### 4. Two-Phase Persistence, Broadcast Diagnostics, and Convergence

*   **Two-phase save**: Identical to `SendTokenUsecase`. Save #1 commits sync progress before building/broadcasting. Save #2 commits `record_broadcasted_transaction(tx, seen_at)` after broadcast. If Save #2 fails, `RevokeTokenUsecaseError::BroadcastSucceededButPersistFailed { txid, source_outpoint, reason }` reports: `"revocation transaction {txid} (spending {source_outpoint}) was broadcast, but saving local wallet state failed: {reason}. DO NOT retry \`wallet token-revoke\`; run \`wallet token-list\` once confirmed to re-sync."`.
*   **Broadcast error hint**: `RpcBlockchainAdapter::format_broadcast_error` checks RPC `-26` messages case-insensitively for either `"scriptpubkey"` or `"nonstandard-inputs"`, appending the `-acceptnonstdtxn=1` hint when a node rejects a bare-inscription Token UTXO input.
*   **Post-confirmation convergence**:
    *   `wallet.sqlite` marks the revoked Token UTXO as `TokenOutputStatus::Spent` (zero schema migration); `TokenSpent` error copy is updated to `"token for label `{label}` has been spent (transferred or revoked)"`.
    *   `NameTokenService` appends `NameTokenEvent::Revoked`. Once synced, `dns_nostr_server` returns `NXDomain` if no competing non-revoked token exists, or resolves the label using the next earliest competing non-revoked token if it carries a valid `dns-nostr` section and published zone.
    *   `wallet import` on a fresh database discovers the Token UTXO as `Spent` and recovers the BIP 84 change output in standard balance.
    *   Mempool eviction (`apply_evicted_txs`) and chain reorgs (`reconcile_token_outputs_with_local_chain`) automatically restore the Token UTXO to confirmed active state.

## Alternatives Considered

### Alternative 1: Restrict Revocation to Global First-is-Root `Valid` Tokens Only

*   **Pros**: Avoids revoking a `NonRoot` duplicate when a user only meant to act on the active root, matching `wallet dns-publish` authority checks.
*   **Cons**: Permanently strands satoshis inside confirmed `NonRoot` Token UTXOs (such as lost mint races where the user does not own the root) with no CLI path to reclaim them, and diverges from `wallet token-send`'s oldest-confirmed `first_position` selection rule.
*   **Reason for Rejection**: Users need a CLI path to reclaim satoshis locked in standalone `NonRoot` tokens, and matching `wallet token-send`'s selection rule keeps CLI semantics consistent. *(Note: reclaiming a `NonRoot` duplicate while also owning the `Valid` root for the same label remains unsupported in v1 without `--outpoint`; see Alternative 6 and Risks & Mitigations.)*

### Alternative 2: Restrict `<label>` to RFC-1034 DNS-Nostr Labels (`dns_nostr_token::Label`)

*   **Pros**: Rejects non-DNS labels early for users who only care about DNS-Nostr subdomains.
*   **Cons**: Prevents revoking generic Name-Tokens (non-DNS UTF-8, empty string `""`, or up to 520 bytes) that `wallet token-list` displays and `wallet token-send` transfers.
*   **Reason for Rejection**: `wallet token-revoke` must cover the same generic `name_token::Label` space (`0..=520` bytes UTF-8) as `wallet token-send` and `wallet token-list`.

### Alternative 3: Burn Token UTXO Value via `OP_RETURN` When Excess Is Below Dust

*   **Pros**: Lets a wallet with zero BIP 84 funds revoke a low-value Token UTXO without needing extra inputs.
*   **Cons**: Destroys user satoshis instead of returning value to spendable balance, and removes the revealed BIP 84 `Internal` Output 0—detaching 0-BIP-84-input revocations from `bdk_wallet`'s unconfirmed transaction graph and breaking `pending_spend_txid()`, immediate `wallet token-list` hiding, and mempool-eviction probing without a schema migration.
*   **Reason for Rejection**: Returning remaining value to a standard BIP 84 `Internal` change output preserves user funds and keeps BDK unconfirmed-transaction tracking intact with zero schema changes.

### Alternative 4: Publish Nostr NIP-09 Deletion Events During Revocation

*   **Pros**: Attempts to remove old DNS zone events from the configured Nostr relay at revocation time.
*   **Cons**: Couples an on-chain Bitcoin operation to Nostr relay availability, creates partial-failure states (revoked on-chain but relay delete failed, or deleted on relay before confirmation/reorg), and adds a `NostrRelayPort` dependency. Bitcoin is already the root of trust for `dns_nostr_server`.
*   **Reason for Rejection**: Keeping revocation purely on-chain makes it atomic and independent of relay availability; same-wallet re-mint behavior is documented in `--help` and Risks & Mitigations.

### Alternative 5: Exclude 0-BIP-84-Input Revocation Change as `untrusted_pending` Until Confirmed

*   **Pros**: Preserves the 1-line `bdk_wallet.balance().trusted_spendable()` delegation and avoids custom balance calculation in `DnsNostrWallet`.
*   **Cons**: Hides returned satoshis from `wallet balance` until confirmation while still allowing coin selection to spend them (or forces both balance and coin selection to block spending the user's own change for 1 block on every ordinary regtest revocation).
*   **Reason for Rejection**: Wallet-authored `Internal` change outputs should be trusted uniformly across `spendable_balance()` and `unspendable_outpoints()`.

### Alternative 6: Add an Optional `--outpoint <txid:vout>` Selector for Duplicate Labels

*   **Pros**: Lets a wallet holding both a `Valid` root and a `NonRoot` duplicate target the `NonRoot` duplicate without revoking the `Valid` root first.
*   **Cons**: Expands CLI surface area and diverges from `wallet token-send`, which has no `--outpoint` flag.
*   **Reason for Rejection**: Keeps v1 CLI minimal and symmetric with `wallet token-send`; `--outpoint` is deferred to Future Improvements alongside `wallet token-send --outpoint`, and oldest-first `first_position` selection is documented in `--help`.

### Alternative 7: Add a `TokenOutputStatus::Revoked` Variant in `wallet.sqlite`

*   **Pros**: Allows `wallet.sqlite` alone to distinguish revoked outputs from transferred outputs in error messages.
*   **Cons**: Requires a SQLite schema/status migration in `wallet.sqlite` for information that `NameTokenService` (`name-tokens.sqlite`) already records authoritatively as `NameTokenEvent::Revoked`.
*   **Reason for Rejection**: Reusing `TokenOutputStatus::Spent` with updated `TokenSpent` error copy (`"has been spent (transferred or revoked)"`) avoids a schema migration with no loss of protocol authority.

## Non-Functional Requirements

*   **Security & Privacy**:
    *   `master_key`, derived BIP 84 private keys, and token `0x6E616D65` private keys remain private inside `DnsNostrWallet` and are never logged or printed.
    *   Pre-sign verification (`NameToken::verify_revoke_transaction` plus wallet-side single-output/script/dust checks) blocks signing any transaction that spends a second inscribed input or emits any inscribed output.
*   **Compatibility & Rollback**:
    *   Zero SQLite schema changes to `wallet.sqlite` or `name-tokens.sqlite`; existing wallets upgrade and downgrade cleanly.
    *   No changes to `dns_nostr_server` or `dns_nostr_token`.

## Risks & Mitigations

*   **Oldest-first duplicate selection destroying an owned `Valid` root (or promoting a third-party `NonRoot` token)**: Selecting strictly by smallest global `first_position` without `--outpoint` means a wallet owning both the `Valid` root and a `NonRoot` duplicate cannot reclaim the `NonRoot` duplicate without revoking its `Valid` root first; if a third-party `NonRoot` token was minted in between, revoking the root promotes that third-party token to global root.
    *   *Mitigation*: Document both behaviors explicitly in `wallet token-revoke --help` and defer targeted `--outpoint` selection to Future Improvements.
*   **Non-standard bare-inscription input relay rejection (RPC `-26` `"nonstandard-inputs"`)**: Bitcoin Core nodes running without `-acceptnonstdtxn=1` reject spending bare-inscription Token UTXOs.
    *   *Mitigation*: Extend `RpcBlockchainAdapter::format_broadcast_error` to match `"nonstandard-inputs"` case-insensitively on RPC `-26` and print the `-acceptnonstdtxn=1` remediation hint.
*   **Post-broadcast Save #2 failure and local/global index divergence**: Disk I/O failure after broadcast (`BroadcastSucceededButPersistFailed`) leaves the transaction on the network without local unconfirmed tracking; local/global SQLite divergence triggers `GlobalTokenIndexInconsistent`.
    *   *Mitigation*: Surface a do-not-retry warning on Save #2 failure directing the user to re-sync via `wallet token-list` once confirmed; fail closed on `GlobalTokenIndexInconsistent` so no conflicting transaction is broadcast until re-synced or re-imported.
*   **Stale DNS zone resurrection on same-wallet re-mint**: Because `KeyDerivationPolicy::nostr_key` is deterministic per `(seed, label)` and revocation emits no NIP-09 deletion event, re-minting a revoked label in the same wallet immediately serves any prior relay zone once confirmed and synced.
    *   *Mitigation*: Document this behavior in `wallet token-revoke --help` so operators know to publish a fresh zone via `wallet dns-publish` after re-minting if prior records are stale.

## Additional Resources

*   [GitHub Issue #40 — Wallet Token Revocation](https://github.com/luigiminardim/dns-nostr-tokens/issues/40)
*   [Domain Model (`docs/domain.md`)](../domain.md)
*   [Wallet Name-Token Transfer Design (`wallet_token_transfer.md`)](./wallet_token_transfer.md)

## Future Improvements

*   **Targeted duplicate revocation (`--outpoint <txid:vout>`)**: Allow users holding both a `Valid` root token and a `NonRoot` duplicate for the same label to revoke a specific outpoint directly (alongside `wallet token-send --outpoint`).
*   **Non-UTF-8 raw-byte labels (`--label-hex`)**: Allow targeting arbitrary non-UTF-8 `name_token::Label` byte sequences across `token-send` and `token-revoke`.
*   **Optional Nostr cleanup command**: Provide a separate explicit command to publish NIP-09 deletion events for relays without coupling on-chain revocation to relay availability.

--------------------------------------------------------------------------------

## Detailed Implementation Plan

The implementation is partitioned into five incremental phases; each phase leaves the workspace buildable and testable.

### Phase 1: Protocol Pre-Sign Verification (`name_token`)

#### 1. `name_token/src/name_token.rs` (Modify)

*   **Type / Scope**: Domain Library (`name_token`) + Unit Tests
*   **Proposed Changes**:
    *   Add `#[derive(Debug, Clone, PartialEq, Eq)] pub enum RevokeTransactionError` with `Display` and `std::error::Error` and variants: `MissingInputs`, `PrevoutCountMismatch { expected: usize, actual: usize }`, `UnexpectedSourceOutpoint { expected: OutPoint, actual: OutPoint }`, `MissingSourceInscription`, `SourceLabelMismatch`, `UnexpectedInscribedInput { index: usize }`, `MissingOutputs`, `UnexpectedInscribedOutput { index: usize }`.
    *   Extract private `TokenSourceInputValidationError` and `NameToken::verify_source_and_tail_inputs(expected_source_outpoint: OutPoint, expected_label: &Label, spent_prevouts: &[TxOut], tx: &Transaction) -> Result<(), TokenSourceInputValidationError>`.
    *   Refactor `NameToken::verify_update_transaction` to delegate input checks to `verify_source_and_tail_inputs`.
    *   Add `pub fn verify_revoke_transaction(expected_source_outpoint: OutPoint, expected_label: &Label, spent_prevouts: &[TxOut], tx: &Transaction) -> Result<(), RevokeTransactionError>` calling `verify_source_and_tail_inputs`, then verifying `!tx.output.is_empty()` and that every output in `tx.output` returns `None` from `Inscription::from_txout`.
    *   Add unit tests in `test_name_token` covering valid 1-input and multi-input revocations plus every `RevokeTransactionError` variant (including an inscribed output at Output 0 and at Output 1).

#### 2. `name_token/src/lib.rs` (Modify)

*   **Type / Scope**: Crate Public Exports
*   **Proposed Changes**:
    *   Re-export `RevokeTransactionError` alongside `MintTransactionError` and `UpdateTransactionError`.

*   **Phase 1 Checkpoint**: `cargo test -p name_token` passes with zero warnings.

---

### Phase 2: Wallet Domain & Application Use Case (`dns_nostr_wallet`)

#### 3. `dns_nostr_wallet/src/domain/dns_nostr_wallet.rs` (Modify)

*   **Type / Scope**: Wallet Aggregate Root (`DnsNostrWallet`) + Unit Tests
*   **Proposed Changes**:
    *   Add `WalletError::RevokeLayout(RevokeTransactionError)` with `From<RevokeTransactionError>` and `Display`; update `WalletError::TokenSpent` display to `"token for label `{label}` has been spent (transferred or revoked)"`; widen existing `WalletError::format_label` to `pub(crate) fn format_label(label: &name_token::Label) -> String` so `SendTokenUsecaseError` and `RevokeTokenUsecaseError` reuse it without adding a free function in `domain/mod.rs`.
    *   Rename `select_transfer_source` -> `select_oldest_confirmed_token` and `hybrid_sign_update_psbt` -> `hybrid_sign_token_spend_psbt`.
    *   Replace `build_update_psbt` with a unified private builder `build_token_spend_psbt(&mut self, source: &NameTokenOutput, target: TokenSpendOutputs, fee_rate: FeeRate) -> Result<(Psbt, Option<(ScriptBuf, Amount)>, Vec<(KeychainKind, u32, TxOut)>), WalletError>`, where private `enum TokenSpendOutputs { InscribedWithOptionalChange { script_pubkey: ScriptBuf, value: Amount }, MandatoryChangeOnly }`:
        *   Compute `P2WPKH` change output size (`31` bytes = `8` value + `1` script-len varint + `22` `OP_0 <20-byte hash>`) and `change_dust` (`294` sats via `ScriptBuf::new_p2wpkh(&WPubkeyHash::all_zeros()).minimal_non_dust()`) before coin selection; call `self.bdk_wallet.next_unused_address(KeychainKind::Internal)` only after coin selection succeeds.
        *   Use checked fee arithmetic (`fee_rate.fee_wu(weight).ok_or_else(|| WalletError::TxBuild(...))?` and `checked_add`), returning `WalletError::TxBuild` on overflow.
        *   Legacy Input 0 serialized size is `149` bytes (`41`-byte input framing + worst-case `108`-byte un-grinded DER `scriptSig`), and legacy 1-in/1-out overhead `tx_overhead_legacy(1, 1)` is `10` bytes (`4` version + `1` in-count + `1` out-count + `4` locktime).
        *   In `MandatoryChangeOnly` mode:
            *   Path A (0 BIP 84 inputs): `weight_1_1 = Weight::from_non_witness_data_size(tx_overhead_legacy(1, 1) + 149 + 31)` (`760 wu` / `190 vB`); succeeds if `source.txout.value >= fee_1_1 + change_dust`, paying `source.txout.value - fee_1_1` to the revealed `KeychainKind::Internal` script.
            *   Path B (BIP 84 co-funded): collect spendable BIP 84 UTXOs from `bdk_wallet.list_unspent()` excluding `unspendable_outpoints()`, filter to economical UTXOs (`utxo.txout.value > fee_for(P2WPKH_INPUT_WEIGHT)` where `P2WPKH_INPUT_WEIGHT = Weight::from_wu(273)` = `41 * 4 + 109`), sort deterministically (value descending, then `txid`, then `vout`), and for `k = 1..=candidates.len()` compute `tx_overhead_segwit(1 + k, 1) + Weight::from_non_witness_data_size(149 + 31) + Weight::from_wu(1) + P2WPKH_INPUT_WEIGHT * k` (`+ Weight::from_wu(1)` accounts for legacy Input 0's `0x00` witness-item-count byte). Succeed at the first `k` where `total_in >= fee_segwit + change_dust`.
            *   On failure, set `needed = fee_1_1 + change_dust` when `selected.is_empty()`, else `fee_segwit + change_dust`, and return `WalletError::InsufficientFunds { needed, available: total_in, immature }`.
        *   In `InscribedWithOptionalChange` mode (used by `build_and_sign_update_transaction` for `token-send` and `dns-publish`): apply the same deferred change-address reveal, checked fee arithmetic, economical BIP 84 candidate filtering, `+ Weight::from_wu(1)` SegWit legacy-input witness byte, and empty-selection `InsufficientFunds.needed` calculation; verify existing transfer/publish unit tests and update any test asserting the prior `-1 wu` SegWit co-funded fee.
    *   Add `pub fn build_and_sign_revoke_transaction(&mut self, label: &name_token::Label, global_tokens: &[NameToken], fee_rate: FeeRate) -> Result<Transaction, WalletError>`:
        *   Call `select_oldest_confirmed_token(label, global_tokens)?` and check `pending_spend_txid(source.outpoint)` (returning `WalletError::TokenPendingSpend` if present).
        *   Call `build_token_spend_psbt(&source, TokenSpendOutputs::MandatoryChangeOnly, fee_rate)?`.
        *   Verify unsigned transaction via `NameToken::verify_revoke_transaction(source.outpoint, label, &spent_prevouts, &psbt.unsigned_tx)?`.
        *   Verify `tx.output.len() == 1`, `tx.output[0].script_pubkey == change_script`, and `tx.output[0].value >= change_dust`, returning `Err(WalletError::TxBuild(...))` if any check fails.
        *   Sign via `hybrid_sign_token_spend_psbt(psbt, &source, &bip84_inputs)` without changing `next_token_derivation_index`.
    *   Add private `fn is_trusted_spendable_utxo(&self, utxo: &bdk_wallet::LocalOutput) -> bool` reusing the existing `COINBASE_MATURITY: u32 = 100` check from `unspendable_outpoints()`, returning `false` when `self.bdk_wallet.get_tx(utxo.outpoint.txid)` is `None` for unconfirmed `Internal` outputs, and trusting unconfirmed `Internal` outputs iff the creating transaction spends a BDK-owned BIP 84 input or a confirmed wallet-owned `NameTokenOutput`. Route both `spendable_balance(&self)` and `unspendable_outpoints(&self)` through `is_trusted_spendable_utxo`.
    *   Add unit tests in `test_dns_nostr_wallet`:
        *   *Self-funded revoke (0 BIP 84 inputs)*: `190 vB` weight, single `Internal` output, immediate `spendable_balance()` and `unspendable_outpoints()` trust, `active_tokens()` hiding, `pending_spend_txid()`, unchanged `next_token_derivation_index`.
        *   *Co-funded revoke (hybrid SegWit)*: high fee rate and low-value Token UTXO, `+1 wu` witness byte accounting, skipping uneconomical dust BIP 84 UTXOs.
        *   *`InsufficientFunds` & zero BDK mutation*: empty-selected legacy shortfall and non-empty SegWit shortfall, asserting zero staged BDK address mutation on failure.
        *   *UTXO trust & maturity boundaries*: coinbase maturity (`99` vs `100` confirmations), unconfirmed external UTXO exclusion, missing-tx fail-closed (`None => false`).
        *   *Duplicates & lifecycle errors*: `TokenPendingSpend` non-fallthrough on duplicates, plus missing/pending/spent/evicted/inconsistent errors.

#### 4. `dns_nostr_wallet/src/application/revoke_token_usecase.rs` (Create)

*   **Type / Scope**: Application Use Case + Unit Tests
*   **Proposed Changes**:
    *   Define `RevokeTokenUsecase` holding `network: Network`, `repository: Arc<dyn NameTokenWalletRepository>`, `blockchain: Arc<dyn BlockchainPort>`, `name_token_service: Arc<NameTokenService>` (no `NostrRelayPort`).
    *   Define `#[derive(Debug, Clone, PartialEq, Eq)] pub enum RevokeTokenUsecaseError` with `Display`, `std::error::Error`, and `From` impls (`From<BlockchainError>`, `From<NameTokenServiceError>`, `From<WalletRepositoryError>`, `From<WalletError>` mapping `WalletError::RevokeLayout` / `TxBuild` / etc. to `Wallet(String)`):
        *   `InvalidLabel(ScriptPushError)`
        *   `WalletNotFound`
        *   `NetworkMismatch { configured: Network, stored: Network }`
        *   `TokenNotFound(name_token::Label)`
        *   `TokenPendingConfirmation(name_token::Label)`
        *   `TokenSpent(name_token::Label)` (display: `"token for label `{}` has been spent (transferred or revoked)"`)
        *   `TokenEvicted(name_token::Label)`
        *   `TokenPendingSpend { label: name_token::Label, outpoint: OutPoint, spending_txid: Txid }`
        *   `GlobalTokenIndexInconsistent { label: name_token::Label, outpoint: OutPoint }`
        *   `InsufficientFunds { needed: Amount, available: Amount, immature: Amount }` (display explaining that revocation requires enough total funds to cover the mining fee plus a non-dust standard change output, with no burning)
        *   `Blockchain(BlockchainError)`
        *   `GlobalTokenIndex(NameTokenServiceError)`
        *   `Wallet(String)`
        *   `BroadcastSucceededButPersistFailed { txid: Txid, source_outpoint: OutPoint, reason: String }` (do-not-retry message directing the user to run `wallet token-list` once confirmed)
        *   Use `WalletError::format_label` for label formatting.
    *   Implement `execute(&self, label: &str) -> Result<Txid, RevokeTokenUsecaseError>`: validate UTF-8 `name_token::Label` before DB/RPC I/O -> load wallet & check network -> `blockchain.sync` -> Save #1 -> `name_token_service.get_name_tokens(&label)` -> `blockchain.estimate_fee_rate()` -> `wallet.build_and_sign_revoke_transaction(&label, &global_tokens, fee_rate)` -> `blockchain.broadcast(&tx)` -> `wallet.record_broadcasted_transaction(tx, seen_at)` -> Save #2 -> return `Ok(txid)`.
    *   Add unit tests in `test_revoke_token_usecase` covering happy path (0-BIP-84-input and co-funded), fail-fast invalid label (`> 520` bytes) with zero DB/RPC calls, uninitialized wallet, network mismatch, ownership/pending-spend rejection, and Save #2 failure returning `BroadcastSucceededButPersistFailed`.

#### 5. `dns_nostr_wallet/src/application/send_token_usecase.rs` (Modify)

*   **Type / Scope**: Application Use Case (shared label formatting & error copy)
*   **Proposed Changes**:
    *   Replace local `SendTokenUsecase::format_label` with `WalletError::format_label`, and remove the now-unused `use bitcoin::hex::DisplayHex;` import.
    *   Update `SendTokenUsecaseError::TokenSpent` display to `"token for label `{}` has been spent (transferred or revoked)"`.

#### 6. `dns_nostr_wallet/src/application/mod.rs` (Modify)

*   **Type / Scope**: Application Module Exports
*   **Proposed Changes**:
    *   Export `pub mod revoke_token_usecase;`.

*   **Phase 2 Checkpoint**: `just check && just test` passes with zero warnings (including all existing `token-send` and `dns-publish` tests).

---

### Phase 3: Adapters & Composition Root (`dns_nostr_wallet`)

#### 7. `dns_nostr_wallet/src/adapters/rpc_blockchain_adapter.rs` (Modify)

*   **Type / Scope**: Blockchain RPC Adapter + Unit Test
*   **Proposed Changes**:
    *   Extend `RpcBlockchainAdapter::format_broadcast_error` so RPC `-26` matches either `"scriptpubkey"` or `"nonstandard-inputs"` (case-insensitive) and appends the `-acceptnonstdtxn=1` hint.
    *   Add a unit test verifying `"nonstandard-inputs"` triggers the hint.

#### 8. `dns_nostr_wallet/src/adapters/cli_controller.rs` (Modify)

*   **Type / Scope**: CLI Adapter + Unit Tests
*   **Proposed Changes**:
    *   Add `WalletCommand::TokenRevoke { label: String }` with clap doc comments stating: permanently revokes the oldest confirmed owned Name-Token for `<label>` (by global `first_position`—warning that owning both a `Valid` root and a `NonRoot` duplicate revokes the root first and may promote a competing third-party `NonRoot` token), returns remaining satoshis to standard BIP 84 change (no `OP_RETURN`), does not delete Nostr relay events (re-minting the same label in the same wallet later resumes serving prior relay zone files on confirmation), and prints only `<txid>`.
    *   Add `CliControllerError::RevokeToken(RevokeTokenUsecaseError)` with `From` and `Display`.
    *   Add `pub revoke_token: RevokeTokenUsecase` to `WalletUsecases`.
    *   Dispatch `WalletCommand::TokenRevoke { label }` to `self.token_revoke(&label)` returning bare `txid.to_string()`.
    *   Add unit tests in `test_cli_controller` for CLI parsing (`wallet token-revoke <label>`), help text, stdout format, and error propagation.

#### 9. `dns_nostr_wallet/src/main.rs` (Modify)

*   **Type / Scope**: Composition Root
*   **Proposed Changes**:
    *   Construct `RevokeTokenUsecase::new(config.network, Arc::clone(&repository), Arc::clone(&blockchain), Arc::clone(&name_token_service))` and pass it into `WalletUsecases`.

*   **Phase 3 Checkpoint**: `just check && just test` passes with zero warnings.

---

### Phase 4: End-to-End Suites (`end_to_end`)

#### 10. `end_to_end/src/dns_nostr_wallet_e2e/utils/wallet_cli.rs` (Modify)

*   **Type / Scope**: E2E Wallet CLI Driver
*   **Proposed Changes**:
    *   Add `pub fn token_revoke(&self, wallet_dir: &Path, label: &str) -> Result<String, String>` delegating to `self.run_ok(wallet_dir, &["wallet", "token-revoke", label], None)`.

#### 11. `end_to_end/src/dns_nostr_wallet_e2e/token_revoke_e2e/` (Create 6 Files)

*   **Type / Scope**: Wallet E2E Test Suite
*   **Proposed Changes**:
    *   `end_to_end/src/dns_nostr_wallet_e2e/token_revoke_e2e/mod.rs` (Create): Expose `pub fn run_all(wallet_cli: &WalletCli<'_>, bitcoin_client: &RegtestBitcoinClient) -> Result<usize, ScenarioError>` running all 5 scenarios.
    *   `end_to_end/src/dns_nostr_wallet_e2e/token_revoke_e2e/revokes_confirmed_token_self_funded_and_trusts_change.rs` (Create): Mint + confirm token, transfer the confirmed token to a fresh 0-BIP-84 wallet, mine 1 block, run `wallet token-revoke`, verify 0-BIP-84-input tx, immediate `token-list` hiding, immediate trusted `balance` increase + spending unconfirmed change, `TokenPendingSpend` blocking repeat `token-revoke` / `token-send` / `dns-publish`, confirmation -> `TokenSpent`, `wallet import` recovery, and re-minting the same label after confirmation.
    *   `end_to_end/src/dns_nostr_wallet_e2e/token_revoke_e2e/co_funds_sub_dust_token_and_rejects_insufficient_funds.rs` (Create): Construct a confirmed Token UTXO below the 0-input minimum (400 sats, below `190 + 294 = 484` sats at `1 sat/vB`) via raw regtest transaction; verify `wallet token-revoke` fails with `InsufficientFunds` (no `OP_RETURN`, nothing broadcast) when BIP 84 balance is zero; fund BIP 84 and verify hybrid SegWit co-funded revocation succeeds and returns change.
    *   `end_to_end/src/dns_nostr_wallet_e2e/token_revoke_e2e/revokes_generic_empty_and_max_length_labels_and_rejects_errors.rs` (Create): Revoke non-DNS UTF-8, `""`, and 520-byte UTF-8 labels; verify `> 520`-byte rejection, uninitialized wallet, unknown flag, and unowned/pending token errors.
    *   `end_to_end/src/dns_nostr_wallet_e2e/token_revoke_e2e/selects_oldest_duplicate_and_blocks_pending_spend_fallthrough.rs` (Create): Own two confirmed tokens for the same label; verify `token-revoke` selects the oldest `first_position`, blocks immediate retry with `TokenPendingSpend` (no fallthrough to second token), and allows revoking the second token after confirmation.
    *   `end_to_end/src/dns_nostr_wallet_e2e/token_revoke_e2e/recovers_from_reorg_and_eviction.rs` (Create): Verify mempool eviction and block invalidation/reorg restore the token in `wallet token-list` and allow subsequent revocation.

#### 12. `end_to_end/src/dns_nostr_wallet_e2e/mod.rs` (Modify)

*   **Type / Scope**: Wallet E2E Suite Registry
*   **Proposed Changes**:
    *   Add private `mod token_revoke_e2e;` (matching sibling feature modules) and invoke `passed += token_revoke_e2e::run_all(&wallet_cli, bitcoin_client)?;` inside `run_all`.

#### 13. `end_to_end/src/wallet_server_e2e/` (Create 2 Files + Modify `mod.rs`)

*   **Type / Scope**: Full-Stack Wallet + Server E2E Scenarios
*   **Proposed Changes**:
    *   `end_to_end/src/wallet_server_e2e/revoke_stops_dns_resolution_and_returns_nxdomain.rs` (Create): Mint + publish + resolve DNS -> `wallet token-revoke` + mine -> assert `dns_nostr_server` returns `NXDomain`.
    *   `end_to_end/src/wallet_server_e2e/revoke_root_promotes_competing_token_dns.rs` (Create): Wallet A mints root + publishes Zone A; Wallet B mints competing `NonRoot` token + publishes Zone B; Wallet A revokes root + mine -> assert `dns_nostr_server` promotes Wallet B's token and resolves Zone B.
    *   `end_to_end/src/wallet_server_e2e/mod.rs` (Modify): Add `mod revoke_stops_dns_resolution_and_returns_nxdomain;` and `mod revoke_root_promotes_competing_token_dns;`, and register both via `passed += report_step("wallet_server::<name>", <name>::run(config, dns_client, wallet_cli, bitcoin_client).await)?;`.

*   **Phase 4 Checkpoint**: `just test-e2e` passes end-to-end (including all existing `token-send`, `dns-publish`, `token_revoke_e2e`, and `wallet_server_e2e` scenarios).

---

### Phase 5: Documentation & Directory Contracts

#### 14. Project Documentation & Directory Contracts (Modify)

*   **Type / Scope**: Documentation & Per-Directory `README.md` Contracts
*   **Proposed Changes**:
    *   `AGENTS.md`: Add `wallet token-revoke <label>` to overview, architecture summary, and `just wallet` command list; note only standalone `wallet token-update` remains unbuilt.
    *   `README.md`: Add Name-Token Revocation under implemented wallet features and CLI examples; update planned management bullet to standalone `wallet token-update`.
    *   `docs/domain.md`: Update `Revocation` (table + Lifecycle step 4) to describe First-is-Root promotion of competing non-revoked tokens (or becoming unowned if none exist); update `DnsNostrWallet` (`build_and_sign_revoke_transaction`, unified `spendable_balance` trust) and `Wallet use cases` (`RevokeTokenUsecase`).
    *   `name_token/README.md`, `name_token/src/README.md`: Document `RevokeTransactionError` and `NameToken::verify_revoke_transaction`.
    *   `dns_nostr_wallet/README.md`, `dns_nostr_wallet/src/README.md`, `dns_nostr_wallet/src/domain/README.md`, `dns_nostr_wallet/src/application/README.md`, `dns_nostr_wallet/src/adapters/README.md`: Update public interfaces, invariants, and side effects.
    *   `end_to_end/src/dns_nostr_wallet_e2e/README.md`, `end_to_end/src/wallet_server_e2e/README.md`: Document the new `token_revoke_e2e` and `wallet_server_e2e` scenarios.

*   **Phase 5 Checkpoint**: `just check && just test` passes with zero warnings.

### Verification Plan

*   **Static Analysis & Compilation**: `just check` (`RUSTFLAGS="-D warnings" cargo check --workspace --all-targets`) — must pass with zero warnings.
*   **Offline Unit Tests**: `just test` (`cargo test --workspace`) — all existing and new unit tests in `name_token` and `dns_nostr_wallet` must pass.
*   **Full-Stack E2E Suite**: `just test-e2e` — starts Bitcoin Core regtest + Nostr relay containers, builds `dns_nostr_server` and `dns_nostr_wallet`, and runs all `end_to_end` scenarios including `token_revoke_e2e` and the two new `wallet_server_e2e` scenarios.
