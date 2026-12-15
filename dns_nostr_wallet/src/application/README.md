# application

## Overview
Use cases, one per file (`*_usecase.rs`), each with its own error enum. They orchestrate `DnsNostrWallet`, `SyncService`, `NameTokenWalletRepository`, and `BlockchainPort`.

## Interface
- [`create_wallet_usecase.rs`](./create_wallet_usecase.rs): `CreateWalletUsecase::new(Network, Arc<dyn NameTokenWalletRepository>, Arc<dyn BlockchainPort>, Arc<SyncService>)`, `execute(&self) -> Result<Mnemonic, CreateWalletUsecaseError>`; `CreateWalletUsecaseError { Blockchain, Sync, WalletAlreadyExists, Wallet }`.
- [`import_wallet_usecase.rs`](./import_wallet_usecase.rs): `ImportWalletUsecase::new(...)`, `execute(&self, &str) -> Result<(), ImportWalletUsecaseError>`; `ImportWalletUsecaseError { Blockchain, Sync, InvalidMnemonic, WalletAlreadyExists, Wallet }`.
- [`get_receive_address_usecase.rs`](./get_receive_address_usecase.rs): `GetReceiveAddressUsecase::new(...)`, `execute(&self) -> Result<AddressInfo, GetReceiveAddressUsecaseError>`; `GetReceiveAddressUsecaseError { WalletNotFound, NetworkMismatch, Blockchain, Sync, Wallet }`.
- [`get_balance_usecase.rs`](./get_balance_usecase.rs): `GetBalanceUsecase::new(...)`, `execute(&self) -> Result<Amount, GetBalanceUsecaseError>`; `GetBalanceUsecaseError { WalletNotFound, NetworkMismatch, Blockchain, Sync, Wallet }`.
- [`send_bitcoin_usecase.rs`](./send_bitcoin_usecase.rs): `SendBitcoinUsecase::new(...)`, `execute(&self, address: &str, amount_btc: &str) -> Result<Txid, SendBitcoinUsecaseError>`; `SendBitcoinUsecaseError { InvalidAddress, AddressNetworkMismatch, InvalidAmount, DustAmount, WalletNotFound, NetworkMismatch, InsufficientFunds, Blockchain, Sync, Wallet, BroadcastSucceededButPersistFailed }`.
- [`mint_token_usecase.rs`](./mint_token_usecase.rs): `MintTokenUsecase::new(...)`, `execute(&self, label: &str) -> Result<Txid, MintTokenUsecaseError>`; `MintTokenUsecaseError { InvalidLabel, WalletNotFound, NetworkMismatch, LabelAlreadyMinted, InsufficientFunds, Blockchain, Sync, Wallet, BroadcastSucceededButPersistFailed }`.
- [`list_tokens_usecase.rs`](./list_tokens_usecase.rs): `ListTokensUsecase::new(...)`, `execute(&self) -> Result<Vec<OwnedNameToken>, ListTokensUsecaseError>`; `ListTokensUsecaseError { WalletNotFound, NetworkMismatch, Sync, Wallet }`.
- [`publish_dns_usecase.rs`](./publish_dns_usecase.rs): `PublishDnsUsecase::new(Network, Arc<dyn NameTokenWalletRepository>, Arc<dyn BlockchainPort>, Arc<SyncService>, Arc<dyn NostrRelayPort>)`, `execute(&self, label: &str, raw_zone_file: &str) -> Result<EventId, PublishDnsUsecaseError>`; `PublishDnsUsecaseError { InvalidLabel, InvalidZoneFile, WalletNotFound, NetworkMismatch, Sync, TokenNotFound, TokenMissingDnsNostrSection, TokenPendingConfirmation, TokenSpent, TokenEvicted, TokenPubkeyMismatch, NostrRelay, Wallet }`.
- [`mod.rs`](./mod.rs) declares all eight use-case modules and provides `pub(crate) fn unix_timestamp_now() -> u64`.

## Invariants
- `CreateWalletUsecase` and `ImportWalletUsecase` verify no wallet exists before making any RPC calls, and only call `repository.create` after tip anchoring or height-`0` sync succeeds.
- `GetReceiveAddressUsecase`, `GetBalanceUsecase`, `SendBitcoinUsecase`, `MintTokenUsecase`, and `ListTokensUsecase` verify `wallet.network() == self.network` before making any RPC calls.
- `SendBitcoinUsecase` and `MintTokenUsecase` validate CLI inputs before loading the wallet or calling RPC (zero DB/RPC I/O on invalid input), perform a pre-broadcast `save` (Save #1) to preserve sync progress, and perform a post-broadcast `save` (Save #2) to persist spent inputs, change, and (for minting) `next_token_derivation_index` + `NameTokenOutput` — reporting `BroadcastSucceededButPersistFailed { txid, reason }` if Save #2 fails.
- `ListTokensUsecase` loads the wallet, checks `wallet.network() == self.network` before RPC, syncs and persists updated state, and returns `wallet.active_tokens()`.
- `PublishDnsUsecase` validates `label` and `raw_zone_file` before any DB/RPC/Nostr I/O, verifies `wallet.network() == self.network`, syncs and persists once, verifies a `Confirmed` matching-pubkey Token UTXO via `wallet.sign_dns_zone_event` (rejecting active generic tokens lacking a valid `dns-nostr` section with `TokenMissingDnsNostrSection`), and publishes the signed kind 1 event via `NostrRelayPort`.

## Side Effects
- Delegates persistence to `NameTokenWalletRepository` and Bitcoin Core RPC calls to `BlockchainPort` / `SyncService`.
- `CreateWalletUsecase` consumes OS randomness (`Mnemonic::generate`); `SendBitcoinUsecase` and `MintTokenUsecase` read wall-clock Unix time (`unix_timestamp_now`) and broadcast signed transactions.

## Verification
- Run: `cargo test -p dns_nostr_wallet`
