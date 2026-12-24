# `end_to_end/src/wallet_server_e2e/`

Cross-binary end-to-end scenarios verifying `dns_nostr_wallet` minting, historical Token UTXO recovery on `wallet import`, and `wallet dns-publish` against a live `dns_nostr_server`, `bitcoind` (regtest), and `nostr-rs-relay`.

## Interface

- `run_all(config: &E2eConfig, bitcoin_client: &RegtestBitcoinClient) -> Result<usize, ScenarioError>` — starts `ManagedServer`, runs `mint_publish_and_resolve_dns`, `import_recovers_token_and_updates_dns`, `transfer_revokes_dns_and_resolves_nxdomain`, `transfer_auto_updates_and_resolves_dns`, `revoke_stops_dns_resolution_and_returns_nxdomain`, and `revoke_root_promotes_competing_token_dns`, dumps server `stderr` on failure, and stops the server process on exit.

## Invariants

- Every scenario creates a fresh BIP 39 seed via `wallet create` (never `BIP39_VECTOR`) inside an isolated `TempWalletDir` and uses `unique_label(...)` so repeated runs never collide.
- Runs after `dns_nostr_server_e2e` drops its `ManagedServer` so the shared UDP port and SQLite DB are never contended.

## Side Effects

- Spawns `dns_nostr_server` and `dns_nostr_wallet` child processes, mines regtest blocks, publishes Nostr kind 1 events to `config.nostr_relay_url`, and sends UDP DNS queries.

## Verification

- `just test-e2e`
