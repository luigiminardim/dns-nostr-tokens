# adapters

## Overview
Outer-layer adapters: environment configuration, Bitcoin Core JSON-RPC blockchain adapter, lazy SQLite repository adapter, and clap CLI controller.

## Interface
- [`environment_config.rs`](./environment_config.rs): `EnvironmentConfig { network, wallet_dir, bitcoin_rpc_url, bitcoin_rpc_user, bitcoin_rpc_password, nostr_relay_url }`, `from_environment()`, `from_lookup(...)`, `db_path()`, `name_tokens_db_path()`, custom `Debug` redacting password; `ConfigError { UnknownNetwork, EmptyValue, InvalidUrl }`; constants `NETWORK_VARIABLE`, `WALLET_DIR_VARIABLE`, `BITCOIN_RPC_URL_VARIABLE`, `BITCOIN_RPC_USER_VARIABLE`, `BITCOIN_RPC_PASSWORD_VARIABLE`, `NOSTR_RELAY_URL_VARIABLE`.
- [`nostr_sdk_relay_adapter.rs`](./nostr_sdk_relay_adapter.rs): `NostrSdkRelayAdapter::new(relay_url)`, `with_timeouts(relay_url, connect_timeout, send_timeout)`, implements `NostrRelayPort` using a local `current_thread` Tokio runtime constructed on demand, keyless `nostr_sdk::Client::default()`, bounded timeouts, and unconditional `client.shutdown().await`.
- [`rpc_blockchain_adapter.rs`](./rpc_blockchain_adapter.rs): `RpcBlockchainAdapter::new(rpc_url, rpc_user, rpc_password)`, custom `Debug` redacting password, implements `BlockchainPort` using `bdk_bitcoind_rpc` (`Emitter::next_block`, `get_block_hash(0)`, `get_mempool_entry`, `estimate_smart_fee`, `get_mempool_info`, `send_raw_transaction`).
- [`sqlite_name_token_wallet_repository.rs`](./sqlite_name_token_wallet_repository.rs): `SqliteNameTokenWalletRepository::open(PathBuf)`, `new(Connection)`, `in_memory() -> Result<Self, bdk_wallet::rusqlite::Error>`, implements `NameTokenWalletRepository`.
- [`cli_controller.rs`](./cli_controller.rs): clap `Cli`, `Command::Wallet`, `WalletCommand { Create, Import { mnemonic }, Address, Balance, Send { address, amount_btc }, TokenMint { label }, TokenAddress, TokenSend { recipient, label }, TokenRevoke { label }, TokenList, DnsPublish { label, zone_file } }`; `WalletUsecases`, `CliController::new(WalletUsecases)`, `execute(Command, &mut dyn Read) -> Result<String, CliControllerError>`; `CliControllerError`, private `DnsPublishOutputDto`, private `TokenListEntryDto`.
- [`mod.rs`](./mod.rs) declares `cli_controller`, `environment_config`, `nostr_sdk_relay_adapter`, `rpc_blockchain_adapter`, and `sqlite_name_token_wallet_repository`.

## Invariants
- `EnvironmentConfig` defaults to `regtest`, `./.data/dns-nostr-wallet`, `http://127.0.0.1:18443`, `rpcuser`, `rpcpassword`, validates HTTP(S) URLs and non-empty credentials, preserves raw password whitespace, and redacts `bitcoin_rpc_password` in `Debug`.
- `RpcBlockchainAdapter` verifies genesis hash against both `wallet.genesis_hash()` and `name_token_service.genesis_hash()` before syncing, syncs `wallet` and `name_token_service` from their respective checkpoints, verifies tip equality after sync, evicts unconfirmed self-sent txs only on RPC error code `-5`, converts `BTC/kvB` fee estimates to `sat/kwu` with ceiling division (`div_ceil(4)`), enforces a `1 sat/vB` (`250 sat/kwu`) floor, and appends an actionable `-acceptnonstdtxn=1` hint when `send_raw_transaction` fails with RPC `-26` mentioning `scriptpubkey` or `nonstandard-inputs`.
- `SqliteNameTokenWalletRepository::load` never creates directories or files, opens existing files with `SQLITE_OPEN_READ_ONLY`, runs read-only `DEFERRED` queries, configures `PRAGMA busy_timeout = 5000;` (preserving rollback journal mode), restores in-memory signers via `extract_keys()`, validates `next_token_derivation_index` (`0..=0x8000_0000`), `name_token_outputs` rows (`derivation_index < 0x8000_0000`, status tuple integrity), and `name_token::Inscription::from_txout` script integrity, and maps missing tables/columns, mismatched descriptors, or malformed rows/scripts to `CorruptedState`.
- `SqliteNameTokenWalletRepository::create` and `save` commit `dns_nostr_wallet` (mnemonic + `next_token_derivation_index`), BDK `ChangeSet`, and `name_token_outputs` upserts inside a single SQLite transaction, clearing staged changes on `DnsNostrWallet` only after `tx.commit()` succeeds (`create` sets `0600` permissions on Unix).
- `CliController` caps `--zone-file` reads at `MAX_ZONE_FILE_BYTES + 1` bytes before UTF-8 decoding and emits bare values on stdout for `address` (`<address>`), `balance` (`<decimal_btc>`), `send` (`<txid>`), `token-mint` (`<txid>`), `token-list` (compact single-line JSON array with fixed 8-key objects `{label, label_hex, outpoint, status, validity, block_height, confirmations, nostr_pubkey}`), and `dns-publish` (compact single-line JSON `{"nostr_event_id":"<64-hex>","bitcoin_txid":"<64-hex>"|null}`).

## Side Effects
- Reads process environment variables, performs SQLite file/DB I/O, executes Bitcoin Core JSON-RPC requests, and reads stdin / formats stdout.

## Verification
- Run: `cargo test -p dns_nostr_wallet`
