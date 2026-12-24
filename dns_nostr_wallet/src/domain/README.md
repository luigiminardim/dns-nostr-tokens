# domain

## Overview
Pure in-memory wallet aggregate root, Token UTXO value objects, stateless key derivation policy, and synchronous domain ports. `DnsNostrWallet` wraps an in-memory `bdk_wallet::Wallet` (BIP 84 receive/change keychains), `master_key: Xpriv`, owned `NameTokenOutput`s, and monotonic `next_token_derivation_index`, staging state changes across BDK `ChangeSet` and `StagedTokenChanges` without any SQL or RPC crate dependency. `KeyDerivationPolicy` encapsulates all BIP 32 / BIP 44 / BIP 84 key derivation rules operating on `master_key: &Xpriv`. `NameTokenWalletRepository` and `BlockchainPort` define the synchronous outer-layer contracts.

## Interface
- [`mod.rs`](./mod.rs): declares `pub mod blockchain_port`, `pub mod dns_nostr_wallet`, `pub mod key_derivation_policy`, `pub mod name_token_address`, `pub mod name_token_output`, `pub mod name_token_wallet_repository`, `pub mod nostr_relay_port`, `pub mod zone_file`.
- [`name_token_address.rs`](./name_token_address.rs): `NameTokenAddress` (`parse`, `from_pubkey_hash`, `script_pubkey`, `address`, `Display`) and `NameTokenAddressError { MissingPrefix, InvalidAddress, NetworkMismatch, UnsupportedAddressType }`.
- [`name_token_output.rs`](./name_token_output.rs):
  - `TokenOutputStatus { Pending, Confirmed { block_id: BlockId, blockindex: usize }, Spent { confirmed_block_id: BlockId, confirmed_blockindex: usize, spent_block_id: BlockId }, Evicted { evicted_at: u64 } }`
  - `NameTokenOutput { outpoint: OutPoint, txout: TxOut, derivation_index: u32, status: TokenOutputStatus }` (`is_unspent_active`, `is_confirmed_unspent`, `inscription`, `dns_nostr_token`)
  - `StagedTokenChanges { next_derivation_index: Option<u32>, upserted_outputs: Vec<NameTokenOutput> }` (`is_empty`, deduplicating `stage_upsert`)
  - `ActiveTokenStatus { Pending, Confirmed { block_height: u32, confirmations: u32 } }`
  - `TokenValidityStatus { Valid, NonRoot, Pending }`
  - `OwnedNameToken { label: name_token::Label, outpoint: OutPoint, status: ActiveTokenStatus, nostr_pubkey: Option<PublicKey> }`
  - `ListedNameToken { token: OwnedNameToken, validity: TokenValidityStatus }`
- [`dns_nostr_wallet.rs`](./dns_nostr_wallet.rs):
  - `DnsNostrWallet::new(&Mnemonic, Network) -> Result<Self, WalletError>`, `from_loaded(bdk_wallet::Wallet, Xpriv, Vec<NameTokenOutput>, u32) -> Result<Self, WalletError>`
  - Accessors: `network() -> Network`, `genesis_hash() -> BlockHash`, `latest_checkpoint() -> CheckPoint`, `token_outputs() -> &[NameTokenOutput]`, `active_tokens() -> Vec<OwnedNameToken>`, `next_token_derivation_index() -> u32`, `current_token_address() -> Result<NameTokenAddress, WalletError>`, `has_pending_token_for_label(&Label) -> bool`, `unconfirmed_txids() -> Vec<Txid>`, `spendable_balance() -> Amount`
  - Mutations: `reveal_next_bitcoin_address(&mut self) -> AddressInfo`, `apply_block_connected_to(&mut self, &Block, u32, BlockId) -> Result<(), WalletError>`, `apply_evicted_txs(&mut self, Vec<(Txid, u64)>)`, `record_broadcasted_transaction(&mut self, Transaction, u64)`, `build_and_sign_transaction(&mut self, Address, Amount, FeeRate) -> Result<Transaction, WalletError>`, `build_and_sign_mint_transaction(&mut self, Label, Option<&NameToken>, FeeRate) -> Result<PreparedMint, WalletError>`, `build_and_sign_transfer_transaction(&mut self, &NameTokenAddress, &name_token::Label, &[NameToken], FeeRate) -> Result<Transaction, WalletError>`, `build_and_sign_revoke_transaction(&mut self, &name_token::Label, &[NameToken], FeeRate) -> Result<Transaction, WalletError>`, `build_and_sign_self_update_transaction(&mut self, &PreparedTokenSelfUpdate, FeeRate) -> Result<Transaction, WalletError>`, `record_broadcasted_mint(&mut self, PreparedMint, u64)`
  - DNS publish planning: `prepare_dns_publish(&self, &Label, &ZoneFile, Option<&NameToken>) -> Result<DnsPublishPlan, WalletError>`, `DnsPublishPlan { Ready { event }, NeedsTokenUpdate { event, update: PreparedTokenSelfUpdate } }`, opaque `PreparedTokenSelfUpdate`
  - Staging: `has_staged_changes(&self) -> bool`, `staged_token_changes(&self) -> &StagedTokenChanges`, `clear_staged_changes(&mut self)`, `staged(&self) -> Option<&ChangeSet>`, `take_staged(&mut self) -> Option<ChangeSet>`
  - `PreparedMint { transaction: Transaction, token_output: NameTokenOutput }`
  - `WalletError { BdkCreate, Bip32, ChainUpdate, InsufficientFunds { needed, available, immature }, TxBuild, Signing, Finalization, LabelAlreadyRegistered { label, root_outpoint }, LabelAlreadyPending(Label), TokenNotGlobalRoot { label, root_outpoint }, KeyDerivation(KeyDerivationError), InscriptionScript(InscriptionScriptError), MintLayout(MintTransactionError), UpdateLayout(UpdateTransactionError), TokenNotFound(name_token::Label), TokenPendingConfirmation(name_token::Label), TokenSpent(name_token::Label), TokenEvicted(name_token::Label), TokenPendingSpend { label, outpoint, spending_txid }, GlobalTokenIndexInconsistent { label, outpoint }, EventSigning(String) }`
- [`blockchain_port.rs`](./blockchain_port.rs):
  - `BlockchainPort` trait: `sync(&mut DnsNostrWallet, &NameTokenService)`, `estimate_fee_rate`, `broadcast`
  - `BlockchainError { GenesisMismatch { expected, actual }, Rpc(String), ChainUpdate(String), Broadcast(String) }`
  - `#[cfg(test)] pub struct FakeBlockchain`
- [`key_derivation_policy.rs`](./key_derivation_policy.rs):
  - `KeyDerivationPolicy::bitcoin_external_descriptor`, `bitcoin_internal_descriptor`, `bitcoin_key`, `name_token_utxo_chain_key`, `name_token_utxo_key`, `nostr_key`
  - `KeyDerivationError { InvalidChildIndex(u32), Bip32(bitcoin::bip32::Error), InvalidNostrSecretKey }`
- [`name_token_wallet_repository.rs`](./name_token_wallet_repository.rs):
  - `NameTokenWalletRepository` trait: `create`, `save`, `load`
  - `WalletRepositoryError { WalletAlreadyExists, CorruptedState(String), Storage(String) }`
- [`nostr_relay_port.rs`](./nostr_relay_port.rs):
  - `NostrRelayPort` trait: `publish_event(&self, &Event) -> Result<EventId, NostrRelayError>`
  - `NostrRelayError { InvalidRelayUrl, Connection, Timeout, Rejected { event_id, reason }, Publish }`
  - `#[cfg(test)] pub struct FakeNostrRelay`
- [`zone_file.rs`](./zone_file.rs):
  - `MAX_ZONE_FILE_BYTES` (`32_768`), `ZoneFile::parse(&Label, &str) -> Result<ZoneFile, ZoneFileError>`, `ZoneFile::as_str(&self) -> &str`
  - `ZoneFileError { UnexpectedBom, TooLarge, Empty, IncludeDirectiveNotAllowed, Parse, UnsupportedDnsClass, OutOfZoneRecord, MissingApexSoa, NonApexSoa, CnameConflict }`

## Invariants
- Standard Bitcoin addresses use BIP 84 descriptors (`Bip84<Xpriv>`, `KeychainKind::External`/`Internal`).
- `spendable_balance`, `build_and_sign_transaction`, and `build_and_sign_mint_transaction` include `confirmed` and wallet-originated `trusted_pending` (change) outputs while excluding unconfirmed external outputs, immature coinbase outputs (`< 100` confirmations), and Token UTXOs on chain `0x6E616D65`.
- `build_and_sign_mint_transaction` rejects globally registered labels (`global_root: Some(root)`) with `LabelAlreadyRegistered` and local pending mints with `LabelAlreadyPending`, locks `output[0]` to `m/44'/coin'/0'/0x6E616D65/i` P2PKH carrying `<label>`'s `1237'` Nostr pubkey funded at `ScriptBuf::minimal_non_dust()`, uses `TxOrdering::Untouched`, verifies all spent prevouts via `DnsNostrToken::verify_mint_transaction` before signing, and leaves `next_token_derivation_index` unconsumed until `record_broadcasted_mint` is called.
- `active_tokens()` projects active (`Pending` and `Confirmed`) owned `NameTokenOutput`s into `OwnedNameToken` sorted deterministically by `(derivation_index, outpoint.txid.to_string(), outpoint.vout)`, populating `nostr_pubkey` only when the inscription parses as a valid `DnsNostrToken`.
- `prepare_dns_publish` enforces global First-is-Root authority via `global_root: Option<&NameToken>`: when `Some(root)`, it requires the wallet to hold a `Confirmed` output at `root.last_outpoint()`, blocks pending spends with `TokenPendingSpend`, pre-signs the Nostr kind 1 event in memory, and returns `DnsPublishPlan::Ready` if the first `dns-nostr` section already matches `expected_pubkey` or `DnsPublishPlan::NeedsTokenUpdate` carrying a section-preserving `PreparedTokenSelfUpdate` otherwise; when `None`, it reports `GlobalTokenIndexInconsistent`, `TokenPendingConfirmation`, `TokenSpent`, `TokenEvicted`, or `TokenNotFound`.
- `build_and_sign_self_update_transaction` shares the Same-Index Chain update pipeline with `build_and_sign_transfer_transaction`, locking Output 0 to `current_token_address()` without advancing `next_token_derivation_index`, funding dust deficits (`output_0_value > source.txout.value`) with BIP 84 inputs, and rejecting consensus script-limit violations via `WalletError::InscriptionScript`.
- `unconfirmed_txids()` returns the deduplicated union of BDK unconfirmed txids and `Pending` Token UTXO txids so conflicted mints remain probed for mempool eviction.
- `apply_block_connected_to` applies to BDK first (preventing token-state mutation on BDK error), reconciles `Confirmed` and `Spent` outputs against `bdk_wallet.local_chain()`, discovers generic `<inscription> <25-byte P2PKH>` Token UTXOs via `name_token::Inscription::from_txout_with_locking_script` and lazy `TokenScriptLookahead` (`GAP_LIMIT = 20`) with exact `OP_ENDIF` boundary verification, and marks confirmed outputs spent in `block.txdata` as `Spent` while preserving creation confirmation coordinates.
- `apply_evicted_txs` transitions matching `Pending` Token UTXOs to `Evicted` idempotently while leaving `Confirmed` and already-`Evicted` outputs untouched.
- `from_loaded` clamps `next_token_derivation_index` to at least `max(output.derivation_index).saturating_add(1)`.
- Name-Token UTXO keys use `m/44'/coin'/0'/0x6E616D65/index` (`index < 2^31`); Nostr keys use `m/44'/1237'/0'/0x6E616D65/hash31(label)`.
- The master key, descriptors, and seed are private; `Debug` for `DnsNostrWallet` never prints secrets.

## Side Effects
- None. All operations in `domain` are pure and in-memory.

## Verification
- Run: `cargo test -p dns_nostr_wallet`
