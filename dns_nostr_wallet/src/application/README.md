# application

## Overview
Use cases, one per file (`*_usecase.rs`), each with its own error enum. They orchestrate `DnsNostrWallet`, `NameTokenService`, `NameTokenWalletRepository`, and `BlockchainPort`.

## Interface
- [`create_wallet_usecase.rs`](./create_wallet_usecase.rs): `CreateWalletUsecase::new(Network, Arc<dyn NameTokenWalletRepository>, Arc<dyn BlockchainPort>, Arc<NameTokenService>)`, `execute(&self) -> Result<Mnemonic, CreateWalletUsecaseError>`; `CreateWalletUsecaseError { Blockchain, WalletAlreadyExists, Wallet }`.
- [`import_wallet_usecase.rs`](./import_wallet_usecase.rs): `ImportWalletUsecase::new(...)`, `execute(&self, &str) -> Result<(), ImportWalletUsecaseError>`; `ImportWalletUsecaseError { Blockchain, InvalidMnemonic, WalletAlreadyExists, Wallet }`.
- [`get_receive_address_usecase.rs`](./get_receive_address_usecase.rs): `GetReceiveAddressUsecase::new(...)`, `execute(&self) -> Result<AddressInfo, GetReceiveAddressUsecaseError>`; `GetReceiveAddressUsecaseError { WalletNotFound, NetworkMismatch, Blockchain, Wallet }`.
- [`get_token_address_usecase.rs`](./get_token_address_usecase.rs): `GetTokenAddressUsecase::new(...)`, `execute(&self) -> Result<NameTokenAddress, GetTokenAddressUsecaseError>`; `GetTokenAddressUsecaseError { WalletNotFound, NetworkMismatch, Blockchain, Wallet }`.
- [`get_balance_usecase.rs`](./get_balance_usecase.rs): `GetBalanceUsecase::new(...)`, `execute(&self) -> Result<Amount, GetBalanceUsecaseError>`; `GetBalanceUsecaseError { WalletNotFound, NetworkMismatch, Blockchain, Wallet }`.
- [`send_bitcoin_usecase.rs`](./send_bitcoin_usecase.rs): `SendBitcoinUsecase::new(...)`, `execute(&self, address: &str, amount_btc: &str) -> Result<Txid, SendBitcoinUsecaseError>`; `SendBitcoinUsecaseError { InvalidAddress, AddressNetworkMismatch, InvalidAmount, DustAmount, WalletNotFound, NetworkMismatch, InsufficientFunds, Blockchain, Wallet, BroadcastSucceededButPersistFailed }`.
- [`mint_token_usecase.rs`](./mint_token_usecase.rs): `MintTokenUsecase::new(...)`, `execute(&self, label: &str) -> Result<Txid, MintTokenUsecaseError>`; `MintTokenUsecaseError { InvalidLabel, WalletNotFound, NetworkMismatch, LabelAlreadyRegistered { label, root_outpoint }, LabelAlreadyPending, InsufficientFunds, Blockchain, GlobalTokenIndex, Wallet, BroadcastSucceededButPersistFailed }`.
- [`send_token_usecase.rs`](./send_token_usecase.rs): `SendTokenUsecase::new(...)`, `execute(&self, recipient: &str, label: &str) -> Result<Txid, SendTokenUsecaseError>`; `SendTokenUsecaseError { InvalidRecipient, InvalidLabel, WalletNotFound, NetworkMismatch, TokenNotFound, TokenPendingConfirmation, TokenSpent, TokenEvicted, TokenPendingSpend, GlobalTokenIndexInconsistent, InsufficientFunds, Blockchain, GlobalTokenIndex, Wallet, BroadcastSucceededButPersistFailed }`.
- [`list_tokens_usecase.rs`](./list_tokens_usecase.rs): `ListTokensUsecase::new(...)`, `execute(&self) -> Result<Vec<ListedNameToken>, ListTokensUsecaseError>`; `ListTokensUsecaseError { WalletNotFound, NetworkMismatch, Blockchain, GlobalTokenIndex, Wallet }`.
- [`publish_dns_usecase.rs`](./publish_dns_usecase.rs): `PublishDnsUsecase::new(Network, Arc<dyn NameTokenWalletRepository>, Arc<dyn BlockchainPort>, Arc<NameTokenService>, Arc<dyn NostrRelayPort>)`, `execute(&self, label: &str, raw_zone_file: &str) -> Result<EventId, PublishDnsUsecaseError>`; `PublishDnsUsecaseError { InvalidLabel, InvalidZoneFile, WalletNotFound, NetworkMismatch, Blockchain, GlobalTokenIndex, TokenNotFound, TokenMissingDnsNostrSection, TokenPendingConfirmation, TokenSpent, TokenEvicted, TokenPendingSpend, TokenNotGlobalRoot { label, root_outpoint }, TokenPubkeyMismatch, NostrRelay, Wallet }`.
- [`mod.rs`](./mod.rs) declares all ten use-case modules and provides `pub(crate) fn unix_timestamp_now() -> u64`.

## Invariants
- `CreateWalletUsecase` and `ImportWalletUsecase` verify no wallet exists before making any RPC calls, and only call `repository.create` after height-`0` sync succeeds.
- `GetReceiveAddressUsecase`, `GetBalanceUsecase`, `SendBitcoinUsecase`, `MintTokenUsecase`, `ListTokensUsecase`, and `PublishDnsUsecase` verify `wallet.network() == self.network` before making any RPC calls.
- `SendBitcoinUsecase` and `MintTokenUsecase` validate CLI inputs before loading the wallet or calling RPC (zero DB/RPC I/O on invalid input), perform a pre-broadcast `save` (Save #1) to preserve sync progress, and perform a post-broadcast `save` (Save #2) to persist spent inputs, change, and (for minting) `next_token_derivation_index` + `NameTokenOutput` — reporting `BroadcastSucceededButPersistFailed { txid, reason }` if Save #2 fails.
- `MintTokenUsecase` rejects labels already globally registered on-chain (`NameTokenService::get_name_token`) or pending locally before calling `estimate_fee_rate()`.
- `ListTokensUsecase` loads the wallet, checks `wallet.network() == self.network` before RPC, syncs and persists updated state, and enriches `wallet.active_tokens()` with `TokenValidityStatus` (`Valid`, `NonRoot`, `Pending`) into `Vec<ListedNameToken>`.
- `PublishDnsUsecase` validates `label` and `raw_zone_file` before any DB/RPC/Nostr I/O, verifies `wallet.network() == self.network`, syncs and persists once, queries `NameTokenService::get_name_token`, verifies ownership of the confirmed global valid root via `wallet.sign_dns_zone_event`, and publishes the signed kind 1 event via `NostrRelayPort`.

## Side Effects
- Delegates persistence to `NameTokenWalletRepository` (`wallet.sqlite`) and Bitcoin Core RPC / global Name-Token indexing (`name-tokens.sqlite`) to `BlockchainPort`.
- `CreateWalletUsecase` consumes OS randomness (`Mnemonic::generate`); `SendBitcoinUsecase` and `MintTokenUsecase` read wall-clock Unix time (`unix_timestamp_now`) and broadcast signed transactions.

## Verification
- Run: `cargo test -p dns_nostr_wallet`
