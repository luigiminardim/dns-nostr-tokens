# domain

## Overview
Pure in-memory wallet aggregate root, Token UTXO value objects, synchronization domain service, stateless key derivation policy, and synchronous domain ports. `DnsNostrWallet` wraps an in-memory `bdk_wallet::Wallet` (BIP 84 receive/change keychains), `master_key: Xpriv`, owned `DnsNostrTokenOutput`s, and monotonic `next_token_derivation_index`, staging state changes across BDK `ChangeSet` and `StagedTokenChanges` without any SQL or RPC crate dependency. `SyncService` coordinates tip anchoring and incremental sync between `DnsNostrWallet` and `BlockchainPort`. `KeyDerivationPolicy` encapsulates all BIP 32 / BIP 44 / BIP 84 key derivation rules operating on `master_key: &Xpriv`. `NameTokenWalletRepository` and `BlockchainPort` define the synchronous outer-layer contracts.

## Interface
- [`mod.rs`](./mod.rs): declares `pub mod blockchain_port`, `pub mod dns_nostr_token_output`, `pub mod dns_nostr_wallet`, `pub mod key_derivation_policy`, `pub mod name_token_wallet_repository`, `pub mod sync_service`.
- [`dns_nostr_token_output.rs`](./dns_nostr_token_output.rs):
  - `TokenOutputStatus { Pending, Confirmed { block_id: BlockId, blockindex: usize }, Evicted { evicted_at: u64 } }`
  - `DnsNostrTokenOutput { outpoint: OutPoint, txout: TxOut, derivation_index: u32, status: TokenOutputStatus }` (`is_canonical`, `dns_nostr_token`)
  - `StagedTokenChanges { next_derivation_index: Option<u32>, upserted_outputs: Vec<DnsNostrTokenOutput> }` (`is_empty`, deduplicating `stage_upsert`)
- [`dns_nostr_wallet.rs`](./dns_nostr_wallet.rs):
  - `DnsNostrWallet::new(&Mnemonic, Network) -> Result<Self, WalletError>`, `from_loaded(bdk_wallet::Wallet, Xpriv, Vec<DnsNostrTokenOutput>, u32) -> Self`
  - Accessors: `network() -> Network`, `genesis_hash() -> BlockHash`, `latest_checkpoint() -> CheckPoint`, `token_outputs() -> &[DnsNostrTokenOutput]`, `next_token_derivation_index() -> u32`, `has_active_token_for_label(&Label) -> bool`, `unconfirmed_txids() -> Vec<Txid>`, `spendable_balance() -> Amount`
  - Mutations: `reveal_next_bitcoin_address(&mut self) -> AddressInfo`, `apply_tip_anchor(&mut self, Vec<BlockId>) -> Result<(), WalletError>`, `apply_block_connected_to(&mut self, &Block, u32, BlockId) -> Result<(), WalletError>`, `apply_evicted_txs(&mut self, Vec<(Txid, u64)>)`, `record_broadcasted_transaction(&mut self, Transaction, u64)`, `build_and_sign_transaction(&mut self, Address, Amount, FeeRate) -> Result<Transaction, WalletError>`, `build_and_sign_mint_transaction(&mut self, Label, FeeRate) -> Result<PreparedMint, WalletError>`, `record_broadcasted_mint(&mut self, PreparedMint, u64)`
  - Staging: `has_staged_changes(&self) -> bool`, `staged_token_changes(&self) -> &StagedTokenChanges`, `clear_staged_changes(&mut self)`, `staged(&self) -> Option<&ChangeSet>`, `take_staged(&mut self) -> Option<ChangeSet>`
  - `PreparedMint { transaction: Transaction, token_output: DnsNostrTokenOutput }`
  - `WalletError { BdkCreate, Bip32, ChainUpdate, InsufficientFunds { needed, available, immature }, TxBuild, Signing, Finalization, LabelAlreadyMinted(Label), KeyDerivation(KeyDerivationError), InscriptionScript(InscriptionScriptError), MintLayout(MintTransactionError) }`
- [`blockchain_port.rs`](./blockchain_port.rs):
  - `BlockchainPort` trait: `fetch_tip_anchor`, `sync`, `estimate_fee_rate`, `broadcast`
  - `BlockchainError { GenesisMismatch { expected, actual }, Rpc(String), ChainUpdate(String), Broadcast(String) }`
  - `#[cfg(test)] pub struct FakeBlockchain`
- [`sync_service.rs`](./sync_service.rs):
  - `SyncService`: `tip_anchor(&self, &mut DnsNostrWallet, &dyn BlockchainPort) -> Result<(), SyncServiceError>`, `sync(&self, &mut DnsNostrWallet, &dyn BlockchainPort) -> Result<(), SyncServiceError>`
  - `SyncServiceError { Blockchain(BlockchainError), Wallet(String) }`
- [`key_derivation_policy.rs`](./key_derivation_policy.rs):
  - `KeyDerivationPolicy::bitcoin_external_descriptor`, `bitcoin_internal_descriptor`, `name_token_utxo_key`, `nostr_key`
  - `KeyDerivationError { InvalidChildIndex(u32), Bip32(bitcoin::bip32::Error), InvalidNostrSecretKey }`
- [`name_token_wallet_repository.rs`](./name_token_wallet_repository.rs):
  - `NameTokenWalletRepository` trait: `create`, `save`, `load`
  - `WalletRepositoryError { WalletAlreadyExists, CorruptedState(String), Storage(String) }`

## Invariants
- Standard Bitcoin addresses use BIP 84 descriptors (`Bip84<Xpriv>`, `KeychainKind::External`/`Internal`).
- `spendable_balance`, `build_and_sign_transaction`, and `build_and_sign_mint_transaction` include `confirmed` and wallet-originated `trusted_pending` (change) outputs while excluding unconfirmed external outputs, immature coinbase outputs (`< 100` confirmations), and Token UTXOs on chain `0x6E616D65`.
- `build_and_sign_mint_transaction` rejects local duplicate active (`Pending` or `Confirmed`) labels, locks `output[0]` to `m/44'/coin'/0'/0x6E616D65/i` P2PKH carrying `<label>`'s `1237'` Nostr pubkey funded at `ScriptBuf::minimal_non_dust()`, uses `TxOrdering::Untouched`, verifies all spent prevouts via `DnsNostrToken::verify_mint_transaction` before signing, and leaves `next_token_derivation_index` unconsumed until `record_broadcasted_mint` is called.
- `unconfirmed_txids()` returns the deduplicated union of BDK unconfirmed txids and `Pending` Token UTXO txids so conflicted mints remain probed for mempool eviction.
- `apply_block_connected_to` applies to BDK first (preventing token-state mutation on BDK error), rolls back reorged `Confirmed` Token UTXOs above `connected_to.height` to `Pending`, and scans `block.txdata` only when non-`Confirmed` Token UTXOs exist.
- `apply_evicted_txs` transitions matching `Pending` Token UTXOs to `Evicted` idempotently while leaving `Confirmed` and already-`Evicted` outputs untouched.
- `from_loaded` clamps `next_token_derivation_index` to at least `max(output.derivation_index).saturating_add(1)`.
- Name-Token UTXO keys use `m/44'/coin'/0'/0x6E616D65/index` (`index < 2^31`); Nostr keys use `m/44'/1237'/0'/0x6E616D65/hash31(label)`.
- The master key, descriptors, and seed are private; `Debug` for `DnsNostrWallet` never prints secrets.

## Side Effects
- None. All operations in `domain` are pure and in-memory.

## Verification
- Run: `cargo test -p dns_nostr_wallet`
