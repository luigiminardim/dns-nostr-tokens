# end_to_end/src/dns_nostr_wallet_e2e

## Overview
Black-box end-to-end CLI test suite for `dns_nostr_wallet`, organized by CLI feature (`create_e2e/`, `import_e2e/`, `address_e2e/`, `balance_e2e/`, `send_e2e/`, `token_e2e/`, `token_address_e2e/`, `token_send_e2e/`, `token_revoke_e2e/`, `token_list_e2e/`, `dns_publish_e2e/`) with wallet-local harness helpers under `utils/`.

## Interface
- [`mod.rs`](./mod.rs): `pub fn run_all(config: &E2eConfig, bitcoin_client: &RegtestBitcoinClient) -> Result<usize, ScenarioError>` — runs all 11 feature suites sequentially (39 atomic scenarios total).
- `pub(crate) mod utils`: `TempWalletDir` (`temp_wallet_dir.rs`), `WalletCli` (including `run_with_relay_override`), `BIP39_VECTOR`, `REGTEST_EXTERNAL_0` (`wallet_cli.rs`).
- `create_e2e/`: `generates_seed_and_sets_0600_permissions`, `rejects_duplicate_wallet`, `rejects_genesis_mismatch_network`, `rejects_invalid_network`.
- `import_e2e/`: `import_from_cli_args`, `import_from_stdin`, `rejects_invalid_mnemonic_without_leaking_seed`, `recovers_historical_balance`.
- `address_e2e/`: `auto_advances_external_addresses`, `rejects_uninitialized_wallet`, `rejects_unknown_flag`.
- `balance_e2e/`: `tracks_unconfirmed_and_confirmed_receive`.
- `send_e2e/`: `sends_and_spends_consecutive_unconfirmed_change`.
- `token_e2e/`: `mints_sequentially_and_isolates_token_utxos`, `rejects_invalid_label`, `rejects_globally_registered_label`, `rejects_insufficient_funds`.
- `token_address_e2e/`: `returns_same_address_without_advancing_index`, `advances_after_confirmed_receive_and_mint`, `rejects_uninitialized_wallet_and_unknown_flags`.
- `token_send_e2e/`: `transfers_confirmed_token_and_blocks_pending_spend`, `transfers_overfunded_token_without_bdk_inputs`, `transfers_generic_empty_and_max_length_labels`, `selects_oldest_duplicate_by_first_position`, `self_transfer_rediscovers_protocol_free_token`, `recovers_from_reorg_and_eviction`, `rejects_invalid_recipient_and_label_inputs`.
- `token_revoke_e2e/`: `revokes_confirmed_token_self_funded_and_trusts_change`, `co_funds_sub_dust_token_and_rejects_insufficient_funds`, `revokes_generic_empty_and_max_length_labels_and_rejects_errors`, `selects_oldest_duplicate_and_blocks_pending_spend_fallthrough`, `recovers_from_reorg_and_eviction`.
- `token_list_e2e/`: `lists_empty_pending_confirmed_and_imported_tokens`, `tracks_generic_name_only_tokens_and_auto_updates_on_publish`, `reports_non_root_validity_and_rejects_non_root_publish`, `rejects_uninitialized_wallet_and_unknown_flag`.
- `dns_publish_e2e/`: `rejects_invalid_inputs_and_unowned_or_pending_tokens`, `rejects_unreachable_relay`, `auto_updates_multi_section_and_reports_relay_failure`.

## Invariants
- Depends only on `crate::utils`, `bitcoin`, `name_token`, `dns_nostr_token`, and `serde_json`; zero dependency on `dns_nostr_server_e2e`.
- Every scenario isolates state in a fresh `TempWalletDir` auto-cleaned on `Drop`.

## Side Effects
- Runtime execution spawns the compiled `dns_nostr_wallet` binary, creates and deletes temporary wallet directories under the OS temp directory, and funds/mines regtest transactions via `RegtestBitcoinClient`.

## Verification
- Offline build & unit tests: `cargo test -p end_to_end` (included in `just test`)
- Full E2E runner: `just test-e2e`
