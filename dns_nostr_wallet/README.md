# dns_nostr_wallet Blueprint

## System Overview
CLI wallet crate (library + binary) for DNS-Nostr. Connects to a local Bitcoin Core JSON-RPC node across all `wallet` subcommands (`create`, `import`, `address`, `balance`, `send`, `token-mint <label>`, `token-address`, `token-send <recipient> <label>`, `token-revoke <label>`, `token-list`, `dns-publish <label> --zone-file <path>`), persisting private wallet state atomically in `<wallet_dir>/wallet.sqlite` via `SqliteNameTokenWalletRepository` and public global Name-Token state in `<wallet_dir>/name-tokens.sqlite` via `name_token::sqlite::SqliteNameTokenRepository` + `NameTokenService`. Supports BIP39 seed creation and import (both syncing from block `0` with historical generic Name-Token UTXO discovery), incremental BIP 84 Standard UTXO sync with targeted self-tx mempool eviction checks, spendable balance reporting, automatic fee estimation, PSBT signing/broadcast, Name-Token UTXO key and per-label Nostr key derivation in `KeyDerivationPolicy`, DNS-Nostr Token minting with global First-is-Root conflict rejection and persistent Token UTXO lifecycle tracking (`Pending` / `Confirmed` / `Spent` / `Evicted`), Name-Token transfers (protocol-free), Name-Token revocation (returning remaining satoshis to standard BIP 84 change), active owned Name-Token JSON listing with global `validity` (`"valid" | "non_root" | "pending"`), and origin-agnostic RFC 1035 zone file validation + Nostr kind 1 publishing restricted to the confirmed global valid root token (automatically self-updating missing/malformed/mismatched `dns-nostr` sections while preserving non-`dns-nostr` sections, and emitting compact JSON `{"nostr_event_id":"<64-hex>","bitcoin_txid":"<64-hex>"|null}`). Standalone `wallet token-update` is not built yet. Usage: `cargo run -p dns_nostr_wallet -- wallet create | import [WORDS...] | address | balance | send <address> <btc> | token-mint <label> | token-address | token-send <recipient> <label> | token-revoke <label> | token-list | dns-publish <label> --zone-file <path>`.

Dependencies (`Cargo.toml`): `bdk_bitcoind_rpc` (workspace), `bdk_wallet` (`2.3`, `rusqlite`), `bip39`, `bitcoin` (workspace), `clap`, `dns_nostr_token` (for `Label`, `DnsNostrToken`, and protocol errors), `hickory-proto` (workspace, confined to `domain/zone_file.rs`), `name_token` (`features = ["sqlite"]`, for `NameTokenService`, `SqliteNameTokenRepository`, `Inscription`, and `Label`), `nostr-sdk`, `serde` / `serde_json` (workspace, confined to `adapters/cli_controller.rs`), `tokio` (workspace, confined to `adapters/nostr_sdk_relay_adapter.rs`).

## Subdirectories & System Boundaries
- src: [./src/README.md](./src/README.md) - crate root, `main` composition root and layer declarations.
- src/adapters: [./src/adapters/README.md](./src/adapters/README.md) - `EnvironmentConfig`, `RpcBlockchainAdapter`, `NostrSdkRelayAdapter`, `SqliteNameTokenWalletRepository`, and clap `CliController`.
- src/application: [./src/application/README.md](./src/application/README.md) - `CreateWalletUsecase`, `ImportWalletUsecase`, `GetReceiveAddressUsecase`, `GetTokenAddressUsecase`, `GetBalanceUsecase`, `SendBitcoinUsecase`, `MintTokenUsecase`, `SendTokenUsecase`, `ListTokensUsecase`, `PublishDnsUsecase`.
- src/domain: [./src/domain/README.md](./src/domain/README.md) - `DnsNostrWallet` aggregate root, `NameTokenAddress`, `NameTokenOutput` / `TokenOutputStatus` / `OwnedNameToken` / `ListedNameToken` / `TokenValidityStatus` / `ActiveTokenStatus`, `ZoneFile`, `KeyDerivationPolicy`, `BlockchainPort`, `NostrRelayPort`, and `NameTokenWalletRepository`.

## Global Invariants
- Dependency direction: `adapters` → `application` → `domain`.
- At most one wallet per database; create/import never overwrite an existing wallet and leave no `wallet.sqlite` on failed RPC initialization.
- Network is `regtest` by default; genesis hash is verified against the connected Bitcoin Core node on every command, and stored wallet network is verified against `DNS_NOSTR_NETWORK` on `address`/`balance`/`send`/`token-mint`.
- BIP 44/84 coin type is `0'` on mainnet and `1'` otherwise; Token UTXOs live on chain `m/44'/coin'/0'/0x6E616D65/i` and are never included in BIP 84 `wallet balance` or `wallet send`.

## Global Side Effects
- Lazily creates and persists private wallet state in `<DNS_NOSTR_WALLET_DIR>/wallet.sqlite` (rollback journal mode, `0600` on Unix), and persists public global Name-Token state in `<DNS_NOSTR_WALLET_DIR>/name-tokens.sqlite` (WAL mode).
- Communicates with Bitcoin Core over JSON-RPC using `DNS_NOSTR_BITCOIN_RPC_URL`, `DNS_NOSTR_BITCOIN_RPC_USER`, and `DNS_NOSTR_BITCOIN_RPC_PASSWORD`.
- Reads `DNS_NOSTR_NETWORK`, `DNS_NOSTR_WALLET_DIR`, `DNS_NOSTR_BITCOIN_RPC_*`, and `DNS_NOSTR_NOSTR_RELAY_URL`.
- Publishes signed Nostr kind 1 events to `DNS_NOSTR_NOSTR_RELAY_URL` on `wallet dns-publish`.

## System Verification
- Run: `cargo test -p dns_nostr_wallet`
