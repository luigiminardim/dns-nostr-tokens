use crate::domain::blockchain_port::{BlockchainError, BlockchainPort};
use crate::domain::dns_nostr_wallet::{DnsPublishPlan, WalletError};
use crate::domain::name_token_wallet_repository::{
    NameTokenWalletRepository, WalletRepositoryError,
};
use crate::domain::nostr_relay_port::{NostrRelayError, NostrRelayPort};
use crate::domain::zone_file::{ZoneFile, ZoneFileError};
use bitcoin::{Amount, Network, OutPoint, Txid};
use dns_nostr_token::label::{InvalidLabel, Label};
use dns_nostr_token::InscriptionScriptError;
use name_token::{NameTokenService, NameTokenServiceError};
use nostr_sdk::EventId;
use std::fmt;
use std::sync::Arc;

/// Output of `PublishDnsUsecase::execute`, capturing the published Nostr event ID and
/// the optional Bitcoin self-update transaction ID when `dns-nostr` was repaired on-chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishDnsResult {
    pub nostr_event_id: EventId,
    pub bitcoin_txid: Option<Txid>,
}

/// Use case: validate a DNS label and zone file locally, sync and persist Bitcoin state and
/// global Name-Token index, verify global First-is-Root ownership, automatically self-update the
/// token's `dns-nostr` section on-chain when missing/malformed/mismatched (preserving other
/// sections), and publish the pre-signed Nostr kind 1 event.
pub struct PublishDnsUsecase {
    network: Network,
    repository: Arc<dyn NameTokenWalletRepository>,
    blockchain: Arc<dyn BlockchainPort>,
    name_token_service: Arc<NameTokenService>,
    nostr_relay: Arc<dyn NostrRelayPort>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PublishDnsUsecaseError {
    InvalidLabel(InvalidLabel),
    InvalidZoneFile(ZoneFileError),
    WalletNotFound,
    NetworkMismatch {
        configured: Network,
        stored: Network,
    },
    Blockchain(BlockchainError),
    GlobalTokenIndex(NameTokenServiceError),
    TokenNotFound(Label),
    TokenPendingConfirmation(Label),
    TokenSpent(Label),
    TokenEvicted(Label),
    TokenPendingSpend {
        label: Label,
        outpoint: OutPoint,
        spending_txid: Txid,
    },
    TokenNotGlobalRoot {
        label: Label,
        root_outpoint: OutPoint,
    },
    InsufficientFunds {
        needed: Amount,
        available: Amount,
        immature: Amount,
    },
    InscriptionScript(InscriptionScriptError),
    BroadcastSucceededButPersistFailed {
        txid: Txid,
        source_outpoint: OutPoint,
        reason: String,
    },
    UpdateBroadcastSucceededButNostrPublishFailed {
        txid: Txid,
        source_outpoint: OutPoint,
        error: NostrRelayError,
    },
    NostrRelay(NostrRelayError),
    Wallet(String),
}

impl PublishDnsUsecase {
    pub fn new(
        network: Network,
        repository: Arc<dyn NameTokenWalletRepository>,
        blockchain: Arc<dyn BlockchainPort>,
        name_token_service: Arc<NameTokenService>,
        nostr_relay: Arc<dyn NostrRelayPort>,
    ) -> Self {
        Self {
            network,
            repository,
            blockchain,
            name_token_service,
            nostr_relay,
        }
    }

    pub fn execute(
        &self,
        label: &str,
        raw_zone_file: &str,
    ) -> Result<PublishDnsResult, PublishDnsUsecaseError> {
        let label = Label::new(label).map_err(PublishDnsUsecaseError::InvalidLabel)?;
        let zone_file =
            ZoneFile::parse(&label, raw_zone_file).map_err(PublishDnsUsecaseError::InvalidZoneFile)?;

        let mut wallet = self
            .repository
            .load()?
            .ok_or(PublishDnsUsecaseError::WalletNotFound)?;
        if wallet.network() != self.network {
            return Err(PublishDnsUsecaseError::NetworkMismatch {
                configured: self.network,
                stored: wallet.network(),
            });
        }

        self.blockchain.sync(&mut wallet, &self.name_token_service)?;
        // Save #1: preserve synced chain progress even if planning, building, broadcasting, or publishing fails.
        self.repository.save(&mut wallet)?;

        let global_root = self.name_token_service.get_name_token(label.as_bytes())?;
        let plan = wallet
            .prepare_dns_publish(&label, &zone_file, global_root.as_ref())
            .map_err(|error| Self::map_wallet_error(&label, error))?;

        match plan {
            DnsPublishPlan::Ready { event } => {
                let nostr_event_id = self.nostr_relay.publish_event(&event)?;
                Ok(PublishDnsResult {
                    nostr_event_id,
                    bitcoin_txid: None,
                })
            }
            DnsPublishPlan::NeedsTokenUpdate { event, update } => {
                let fee_rate = self.blockchain.estimate_fee_rate()?;
                let tx = wallet
                    .build_and_sign_self_update_transaction(&update, fee_rate)
                    .map_err(|error| Self::map_wallet_error(&label, error))?;
                let source_outpoint = tx.input[0].previous_output;
                let bitcoin_txid = self.blockchain.broadcast(&tx)?;

                let seen_at = crate::application::unix_timestamp_now();
                wallet.record_broadcasted_transaction(tx, seen_at);
                // Save #2: persist broadcast self-update tx before publishing to Nostr so disk failures are never masked.
                if let Err(error) = self.repository.save(&mut wallet) {
                    return Err(PublishDnsUsecaseError::BroadcastSucceededButPersistFailed {
                        txid: bitcoin_txid,
                        source_outpoint,
                        reason: error.to_string(),
                    });
                }

                let nostr_event_id = self.nostr_relay.publish_event(&event).map_err(|error| {
                    PublishDnsUsecaseError::UpdateBroadcastSucceededButNostrPublishFailed {
                        txid: bitcoin_txid,
                        source_outpoint,
                        error,
                    }
                })?;

                Ok(PublishDnsResult {
                    nostr_event_id,
                    bitcoin_txid: Some(bitcoin_txid),
                })
            }
        }
    }

    fn map_wallet_error(label: &Label, error: WalletError) -> PublishDnsUsecaseError {
        match error {
            WalletError::TokenNotFound(_) => PublishDnsUsecaseError::TokenNotFound(label.clone()),
            WalletError::TokenPendingConfirmation(_) => {
                PublishDnsUsecaseError::TokenPendingConfirmation(label.clone())
            }
            WalletError::TokenSpent(_) => PublishDnsUsecaseError::TokenSpent(label.clone()),
            WalletError::TokenEvicted(_) => PublishDnsUsecaseError::TokenEvicted(label.clone()),
            WalletError::TokenPendingSpend {
                outpoint,
                spending_txid,
                ..
            } => PublishDnsUsecaseError::TokenPendingSpend {
                label: label.clone(),
                outpoint,
                spending_txid,
            },
            WalletError::TokenNotGlobalRoot {
                label: lbl,
                root_outpoint,
            } => PublishDnsUsecaseError::TokenNotGlobalRoot {
                label: lbl,
                root_outpoint,
            },
            WalletError::InsufficientFunds {
                needed,
                available,
                immature,
            } => PublishDnsUsecaseError::InsufficientFunds {
                needed,
                available,
                immature,
            },
            WalletError::InscriptionScript(err) => PublishDnsUsecaseError::InscriptionScript(err),
            other => PublishDnsUsecaseError::Wallet(other.to_string()),
        }
    }
}

impl From<WalletRepositoryError> for PublishDnsUsecaseError {
    fn from(error: WalletRepositoryError) -> Self {
        Self::Wallet(error.to_string())
    }
}

impl From<BlockchainError> for PublishDnsUsecaseError {
    fn from(error: BlockchainError) -> Self {
        Self::Blockchain(error)
    }
}

impl From<NameTokenServiceError> for PublishDnsUsecaseError {
    fn from(error: NameTokenServiceError) -> Self {
        Self::GlobalTokenIndex(error)
    }
}

impl From<NostrRelayError> for PublishDnsUsecaseError {
    fn from(error: NostrRelayError) -> Self {
        Self::NostrRelay(error)
    }
}

impl fmt::Display for PublishDnsUsecaseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidLabel(error) => write!(formatter, "invalid DNS label: {error}"),
            Self::InvalidZoneFile(error) => write!(formatter, "{error}"),
            Self::WalletNotFound => write!(
                formatter,
                "no wallet found; run `wallet create` or `wallet import` first"
            ),
            Self::NetworkMismatch { configured, stored } => write!(
                formatter,
                "configured network ({configured}) does not match stored wallet network ({stored})"
            ),
            Self::Blockchain(error) => write!(formatter, "{error}"),
            Self::GlobalTokenIndex(error) => write!(formatter, "global Name-Token index error: {error}"),
            Self::TokenNotFound(label) => {
                write!(formatter, "no token found in this wallet for label `{label}`")
            }
            Self::TokenPendingConfirmation(label) => write!(
                formatter,
                "token for label `{label}` is pending confirmation; wait for at least 1 Bitcoin confirmation before publishing"
            ),
            Self::TokenSpent(label) => write!(
                formatter,
                "token for label `{label}` has been spent and can no longer be published"
            ),
            Self::TokenEvicted(label) => write!(
                formatter,
                "unconfirmed token transaction for label `{label}` was evicted from the mempool"
            ),
            Self::TokenPendingSpend {
                label,
                outpoint,
                spending_txid,
            } => write!(
                formatter,
                "token for label `{label}` (outpoint {outpoint}) has a pending unconfirmed spend ({spending_txid}); wait for confirmation or mempool eviction"
            ),
            Self::TokenNotGlobalRoot {
                label,
                root_outpoint,
            } => write!(
                formatter,
                "this wallet does not hold the confirmed global valid root token for label `{label}` (global root outpoint: {root_outpoint})"
            ),
            Self::InsufficientFunds {
                needed,
                available,
                immature,
            } => write!(
                formatter,
                "insufficient funds for the on-chain Bitcoin self-update required to bind this wallet's Nostr public key to the Name-Token (needed {needed}, available {available}, immature {immature}); fund the wallet using `wallet address` and retry"
            ),
            Self::InscriptionScript(error) => write!(
                formatter,
                "preserving existing inscription sections while adding or updating `dns-nostr` exceeds Bitcoin script consensus limits: {error}"
            ),
            Self::BroadcastSucceededButPersistFailed {
                txid,
                source_outpoint,
                reason,
            } => write!(
                formatter,
                "self-update transaction {txid} (spending {source_outpoint}) was broadcast, but saving local wallet state failed: {reason}. DO NOT retry `wallet dns-publish` until confirmed; wait for 1 confirmation and re-run."
            ),
            Self::UpdateBroadcastSucceededButNostrPublishFailed {
                txid,
                source_outpoint,
                error,
            } => write!(
                formatter,
                "self-update transaction {txid} (spending {source_outpoint}) was broadcast and saved, but publishing the DNS zone event to Nostr failed: {error}. Wait for 1 Bitcoin confirmation and re-run `wallet dns-publish` (which will then take the no-transaction fast path)."
            ),
            Self::NostrRelay(error) => write!(formatter, "{error}"),
            Self::Wallet(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for PublishDnsUsecaseError {}

#[cfg(test)]
mod test_publish_dns_usecase {
    use super::*;
    use nostr_sdk::PublicKey;
    use crate::adapters::sqlite_name_token_wallet_repository::SqliteNameTokenWalletRepository;
    use crate::domain::blockchain_port::{BlockchainError, FakeBlockchain};
    use crate::domain::dns_nostr_wallet::DnsNostrWallet;
    use crate::domain::key_derivation_policy::KeyDerivationPolicy;
    use crate::domain::nostr_relay_port::FakeNostrRelay;
    use bip39::Mnemonic;
    use bitcoin::absolute::LockTime;
    use bitcoin::bip32::Xpriv;
    use bitcoin::block::{Header, Version as BlockVersion};
    use bitcoin::hashes::Hash;
    use bitcoin::secp256k1::Secp256k1;
    use bitcoin::transaction::Version as TxVersion;
    use bitcoin::{
        Amount, Block, BlockHash, CompactTarget, CompressedPublicKey, OutPoint, ScriptBuf,
        Sequence, Transaction, TxIn, TxMerkleNode, TxOut, Txid, Witness,
    };
    use dns_nostr_token::dns_nostr_token::DnsNostrToken;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
                            abandon abandon abandon abandon abandon about";
    const VALID_ZONE: &str = "\
@ IN SOA . admin.example.com. 1 3600 600 86400 300
text IN TXT \"hello\"
";

    struct CountingRepository {
        inner: Arc<dyn NameTokenWalletRepository>,
        load_calls: AtomicUsize,
        save_calls: AtomicUsize,
        failing_save_on: Option<usize>,
    }

    impl CountingRepository {
        fn new(inner: Arc<dyn NameTokenWalletRepository>) -> Self {
            Self {
                inner,
                load_calls: AtomicUsize::new(0),
                save_calls: AtomicUsize::new(0),
                failing_save_on: None,
            }
        }

        fn with_failing_save_on(inner: Arc<dyn NameTokenWalletRepository>, call_number: usize) -> Self {
            Self {
                inner,
                load_calls: AtomicUsize::new(0),
                save_calls: AtomicUsize::new(0),
                failing_save_on: Some(call_number),
            }
        }

        fn load_calls(&self) -> usize {
            self.load_calls.load(Ordering::SeqCst)
        }

        fn save_calls(&self) -> usize {
            self.save_calls.load(Ordering::SeqCst)
        }
    }

    impl NameTokenWalletRepository for CountingRepository {
        fn create(
            &self,
            mnemonic: &Mnemonic,
            wallet: &mut DnsNostrWallet,
        ) -> Result<(), WalletRepositoryError> {
            self.inner.create(mnemonic, wallet)
        }

        fn save(&self, wallet: &mut DnsNostrWallet) -> Result<(), WalletRepositoryError> {
            let call = self.save_calls.fetch_add(1, Ordering::SeqCst) + 1;
            if self.failing_save_on == Some(call) {
                return Err(WalletRepositoryError::Storage("disk full".into()));
            }
            self.inner.save(wallet)
        }

        fn load(&self) -> Result<Option<DnsNostrWallet>, WalletRepositoryError> {
            self.load_calls.fetch_add(1, Ordering::SeqCst);
            self.inner.load()
        }
    }

    fn make_block(prev_blockhash: BlockHash, nonce: u32, txdata: Vec<Transaction>) -> Block {
        Block {
            header: Header {
                version: BlockVersion::TWO,
                prev_blockhash,
                merkle_root: TxMerkleNode::all_zeros(),
                time: 1_700_000_000 + nonce,
                bits: CompactTarget::from_consensus(0x207f_ffff),
                nonce,
            },
            txdata,
        }
    }

    fn make_token_tx(label: &str, nostr_pubkey: PublicKey, index: u32, prev_tag: u8) -> Transaction {
        let mnemonic = Mnemonic::parse(MNEMONIC).unwrap();
        let master = Xpriv::new_master(Network::Regtest, &mnemonic.to_seed("")).unwrap();
        let derived = KeyDerivationPolicy::name_token_utxo_key(&master, index).unwrap();
        let secp = Secp256k1::new();
        let pubkey_hash =
            CompressedPublicKey(derived.private_key.public_key(&secp)).pubkey_hash();
        let locking_script = ScriptBuf::new_p2pkh(&pubkey_hash);
        let token = DnsNostrToken::new(Label::new(label).unwrap(), nostr_pubkey);
        let script_pubkey = token.to_script_pubkey(&locking_script).unwrap();
        Transaction {
            version: TxVersion::TWO,
            lock_time: LockTime::ZERO,
            input: vec![TxIn {
                previous_output: OutPoint {
                    txid: Txid::from_byte_array([prev_tag; 32]),
                    vout: 0,
                },
                script_sig: ScriptBuf::new(),
                sequence: Sequence::MAX,
                witness: Witness::new(),
            }],
            output: vec![TxOut {
                value: script_pubkey.minimal_non_dust(),
                script_pubkey,
            }],
        }
    }

    fn alice_pubkey() -> PublicKey {
        let mnemonic = Mnemonic::parse(MNEMONIC).unwrap();
        let master = Xpriv::new_master(Network::Regtest, &mnemonic.to_seed("")).unwrap();
        KeyDerivationPolicy::nostr_key(&master, &Label::new("alice").unwrap())
            .unwrap()
            .public_key()
    }

    fn init_wallet() -> Arc<dyn NameTokenWalletRepository> {
        let repo = SqliteNameTokenWalletRepository::in_memory().unwrap();
        let mnemonic = Mnemonic::parse(MNEMONIC).unwrap();
        let mut wallet = DnsNostrWallet::new(&mnemonic, Network::Regtest).unwrap();
        repo.create(&mnemonic, &mut wallet).unwrap();
        Arc::new(repo)
    }

    fn in_memory_name_token_service() -> Arc<NameTokenService> {
        Arc::new(
            NameTokenService::new(Box::new(name_token::InMemoryNameTokenRepository::default()))
                .unwrap(),
        )
    }

    #[test]
    fn fails_fast_on_invalid_label_and_invalid_zone_with_zero_io() {
        let repo = Arc::new(CountingRepository::new(init_wallet()));
        let blockchain = Arc::new(FakeBlockchain::new());
        let relay = Arc::new(FakeNostrRelay::new());
        let use_case = PublishDnsUsecase::new(
            Network::Regtest,
            Arc::clone(&repo) as Arc<dyn NameTokenWalletRepository>,
            Arc::clone(&blockchain) as Arc<dyn BlockchainPort>,
            in_memory_name_token_service(),
            Arc::clone(&relay) as Arc<dyn NostrRelayPort>,
        );

        assert!(matches!(
            use_case.execute("Bad_Label", VALID_ZONE),
            Err(PublishDnsUsecaseError::InvalidLabel(_))
        ));
        assert!(matches!(
            use_case.execute("alice", ""),
            Err(PublishDnsUsecaseError::InvalidZoneFile(ZoneFileError::Empty))
        ));
        assert_eq!(repo.load_calls(), 0);
        assert_eq!(repo.save_calls(), 0);
        assert_eq!(blockchain.sync_calls(), 0);
        assert_eq!(relay.call_count(), 0);
    }

    #[test]
    fn returns_wallet_not_found_and_network_mismatch() {
        let empty_repo: Arc<dyn NameTokenWalletRepository> =
            Arc::new(SqliteNameTokenWalletRepository::in_memory().unwrap());
        let blockchain = Arc::new(FakeBlockchain::new());
        let relay = Arc::new(FakeNostrRelay::new());

        let err = PublishDnsUsecase::new(
            Network::Regtest,
            empty_repo,
            Arc::clone(&blockchain) as Arc<dyn BlockchainPort>,
            in_memory_name_token_service(),
            Arc::clone(&relay) as Arc<dyn NostrRelayPort>,
        )
        .execute("alice", VALID_ZONE)
        .unwrap_err();
        assert_eq!(err, PublishDnsUsecaseError::WalletNotFound);

        let regtest_repo = init_wallet();
        let err = PublishDnsUsecase::new(
            Network::Bitcoin,
            regtest_repo,
            Arc::clone(&blockchain) as Arc<dyn BlockchainPort>,
            in_memory_name_token_service(),
            Arc::clone(&relay) as Arc<dyn NostrRelayPort>,
        )
        .execute("alice", VALID_ZONE)
        .unwrap_err();
        assert_eq!(
            err,
            PublishDnsUsecaseError::NetworkMismatch {
                configured: Network::Bitcoin,
                stored: Network::Regtest,
            }
        );
        assert_eq!(blockchain.sync_calls(), 0);
        assert_eq!(relay.call_count(), 0);
    }

    #[test]
    fn persists_sync_state_once_on_happy_path_and_publishes_verified_event() {
        let repo = Arc::new(CountingRepository::new(init_wallet()));
        let blockchain = Arc::new(FakeBlockchain::new());
        let relay = Arc::new(FakeNostrRelay::new());

        let tx = make_token_tx("alice", alice_pubkey(), 0, 1);
        blockchain.set_sync_hook(move |wallet, nts| {
            let tip = wallet.latest_checkpoint().block_id();
            let block1 = make_block(tip.hash, 1, vec![tx.clone()]);
            wallet
                .apply_block_connected_to(&block1, 1, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))?;
            nts.apply_block_connected_to(&block1, 1, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))
        });

        let result = PublishDnsUsecase::new(
            Network::Regtest,
            Arc::clone(&repo) as Arc<dyn NameTokenWalletRepository>,
            Arc::clone(&blockchain) as Arc<dyn BlockchainPort>,
            in_memory_name_token_service(),
            Arc::clone(&relay) as Arc<dyn NostrRelayPort>,
        )
        .execute("alice", VALID_ZONE)
        .unwrap();

        assert_eq!(result.bitcoin_txid, None);
        assert_eq!(blockchain.estimate_fee_rate_calls(), 0);
        assert_eq!(blockchain.broadcast_calls(), 0);
        assert_eq!(repo.save_calls(), 1);
        assert_eq!(relay.call_count(), 1);
        let published = relay.published_events();
        assert_eq!(published.len(), 1);
        assert_eq!(published[0].id, result.nostr_event_id);
        assert!(published[0].verify().is_ok());
        assert_eq!(published[0].content, VALID_ZONE);

        let reloaded = repo.load().unwrap().unwrap();
        assert_eq!(reloaded.latest_checkpoint().height(), 1);
        assert_eq!(reloaded.token_outputs().len(), 1);
    }

    #[test]
    fn persists_sync_state_even_when_ownership_check_or_relay_publish_fails() {
        let repo = init_wallet();
        let blockchain = Arc::new(FakeBlockchain::new());
        let relay = Arc::new(FakeNostrRelay::with_error(NostrRelayError::Timeout(
            "timed out".into(),
        )));

        let nts = in_memory_name_token_service();
        // Case 1: ownership check fails (TokenNotFound), sync height 1 still persisted.
        blockchain.set_sync_hook(|wallet, nts| {
            let tip = wallet.latest_checkpoint().block_id();
            let block1 = make_block(tip.hash, 1, vec![]);
            wallet
                .apply_block_connected_to(&block1, 1, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))?;
            nts.apply_block_connected_to(&block1, 1, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))
        });
        let err = PublishDnsUsecase::new(
            Network::Regtest,
            Arc::clone(&repo),
            Arc::clone(&blockchain) as Arc<dyn BlockchainPort>,
            Arc::clone(&nts),
            Arc::clone(&relay) as Arc<dyn NostrRelayPort>,
        )
        .execute("alice", VALID_ZONE)
        .unwrap_err();
        assert_eq!(
            err,
            PublishDnsUsecaseError::TokenNotFound(Label::new("alice").unwrap())
        );
        assert_eq!(repo.load().unwrap().unwrap().latest_checkpoint().height(), 1);

        // Case 2: relay publish fails, sync height 2 still persisted.
        let tx = make_token_tx("alice", alice_pubkey(), 0, 2);
        blockchain.set_sync_hook(move |wallet, nts| {
            let tip = wallet.latest_checkpoint().block_id();
            let block2 = make_block(tip.hash, 2, vec![tx.clone()]);
            wallet
                .apply_block_connected_to(&block2, 2, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))?;
            nts.apply_block_connected_to(&block2, 2, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))
        });
        let err = PublishDnsUsecase::new(
            Network::Regtest,
            Arc::clone(&repo),
            Arc::clone(&blockchain) as Arc<dyn BlockchainPort>,
            nts,
            Arc::clone(&relay) as Arc<dyn NostrRelayPort>,
        )
        .execute("alice", VALID_ZONE)
        .unwrap_err();
        assert_eq!(
            err,
            PublishDnsUsecaseError::NostrRelay(NostrRelayError::Timeout("timed out".into()))
        );
        assert_eq!(repo.load().unwrap().unwrap().latest_checkpoint().height(), 2);
    }

    fn make_funding_tx(wallet: &mut DnsNostrWallet, amount: Amount, prev_tag: u8) -> Transaction {
        let addr = wallet.reveal_next_bitcoin_address().address;
        Transaction {
            version: TxVersion::TWO,
            lock_time: LockTime::ZERO,
            input: vec![TxIn {
                previous_output: OutPoint {
                    txid: Txid::from_byte_array([prev_tag; 32]),
                    vout: 0,
                },
                script_sig: ScriptBuf::new(),
                sequence: Sequence::MAX,
                witness: Witness::new(),
            }],
            output: vec![TxOut {
                value: amount,
                script_pubkey: addr.script_pubkey(),
            }],
        }
    }

    #[test]
    fn auto_updates_token_persists_save_2_blocks_retry_and_keeps_index() {
        let repo = Arc::new(CountingRepository::new(init_wallet()));
        let blockchain = Arc::new(FakeBlockchain::new());
        let relay = Arc::new(FakeNostrRelay::new());
        let nts = in_memory_name_token_service();
        let foreign_pk = nostr_sdk::Keys::generate().public_key();
        let tx_foreign = make_token_tx("alice", foreign_pk, 0, 1);

        blockchain.set_sync_hook(move |wallet, nts| {
            let tip = wallet.latest_checkpoint().block_id();
            let fund_tx = make_funding_tx(wallet, Amount::from_sat(100_000), 0xF1);
            let block1 = make_block(tip.hash, 1, vec![fund_tx, tx_foreign.clone()]);
            wallet
                .apply_block_connected_to(&block1, 1, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))?;
            nts.apply_block_connected_to(&block1, 1, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))
        });

        let uc = PublishDnsUsecase::new(
            Network::Regtest,
            Arc::clone(&repo) as Arc<dyn NameTokenWalletRepository>,
            Arc::clone(&blockchain) as Arc<dyn BlockchainPort>,
            Arc::clone(&nts),
            Arc::clone(&relay) as Arc<dyn NostrRelayPort>,
        );
        let result = uc.execute("alice", VALID_ZONE).unwrap();

        let txid = result.bitcoin_txid.expect("expected auto-update bitcoin_txid");
        assert_eq!(blockchain.estimate_fee_rate_calls(), 1);
        assert_eq!(blockchain.broadcast_calls(), 1);
        assert_eq!(repo.save_calls(), 2);
        assert_eq!(relay.call_count(), 1);
        assert_eq!(relay.published_events()[0].id, result.nostr_event_id);

        let reloaded = repo.load().unwrap().unwrap();
        assert_eq!(reloaded.next_token_derivation_index(), 1);
        assert_eq!(reloaded.token_outputs().len(), 1);
        assert!(matches!(
            reloaded.token_outputs()[0].status,
            crate::domain::name_token_output::TokenOutputStatus::Confirmed { .. }
        ));

        // Retry before confirmation fails with TokenPendingSpend.
        blockchain.set_sync_hook(|_, _| Ok(()));
        let retry_err = uc.execute("alice", VALID_ZONE).unwrap_err();
        assert!(matches!(
            retry_err,
            PublishDnsUsecaseError::TokenPendingSpend {
                spending_txid,
                ..
            } if spending_txid == txid
        ));
    }

    #[test]
    fn returns_insufficient_funds_without_broadcast_or_nostr_publish() {
        let repo = init_wallet();
        let blockchain = Arc::new(FakeBlockchain::new());
        let relay = Arc::new(FakeNostrRelay::new());
        let foreign_pk = nostr_sdk::Keys::generate().public_key();
        let tx_foreign = make_token_tx("alice", foreign_pk, 0, 1);

        blockchain.set_sync_hook(move |wallet, nts| {
            let tip = wallet.latest_checkpoint().block_id();
            let block1 = make_block(tip.hash, 1, vec![tx_foreign.clone()]);
            wallet
                .apply_block_connected_to(&block1, 1, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))?;
            nts.apply_block_connected_to(&block1, 1, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))
        });

        let err = PublishDnsUsecase::new(
            Network::Regtest,
            repo,
            Arc::clone(&blockchain) as Arc<dyn BlockchainPort>,
            in_memory_name_token_service(),
            Arc::clone(&relay) as Arc<dyn NostrRelayPort>,
        )
        .execute("alice", VALID_ZONE)
        .unwrap_err();

        assert!(matches!(err, PublishDnsUsecaseError::InsufficientFunds { .. }));
        assert!(err.to_string().contains("wallet address"));
        assert_eq!(blockchain.broadcast_calls(), 0);
        assert_eq!(relay.call_count(), 0);
    }

    #[test]
    fn returns_broadcast_succeeded_but_persist_failed_and_skips_nostr_publish() {
        let repo = Arc::new(CountingRepository::with_failing_save_on(init_wallet(), 2));
        let blockchain = Arc::new(FakeBlockchain::new());
        let relay = Arc::new(FakeNostrRelay::new());
        let foreign_pk = nostr_sdk::Keys::generate().public_key();
        let tx_foreign = make_token_tx("alice", foreign_pk, 0, 1);
        let source_outpoint = OutPoint {
            txid: tx_foreign.compute_txid(),
            vout: 0,
        };

        blockchain.set_sync_hook(move |wallet, nts| {
            let tip = wallet.latest_checkpoint().block_id();
            let fund_tx = make_funding_tx(wallet, Amount::from_sat(100_000), 0xF2);
            let block1 = make_block(tip.hash, 1, vec![fund_tx, tx_foreign.clone()]);
            wallet
                .apply_block_connected_to(&block1, 1, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))?;
            nts.apply_block_connected_to(&block1, 1, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))
        });

        let err = PublishDnsUsecase::new(
            Network::Regtest,
            Arc::clone(&repo) as Arc<dyn NameTokenWalletRepository>,
            Arc::clone(&blockchain) as Arc<dyn BlockchainPort>,
            in_memory_name_token_service(),
            Arc::clone(&relay) as Arc<dyn NostrRelayPort>,
        )
        .execute("alice", VALID_ZONE)
        .unwrap_err();

        let broadcast_txid = blockchain.broadcasted_txs()[0].compute_txid();
        assert_eq!(
            err,
            PublishDnsUsecaseError::BroadcastSucceededButPersistFailed {
                txid: broadcast_txid,
                source_outpoint,
                reason: "storage error: disk full".into(),
            }
        );
        assert_eq!(relay.call_count(), 0);
    }

    #[test]
    fn returns_update_broadcast_succeeded_but_nostr_publish_failed() {
        let repo = Arc::new(CountingRepository::new(init_wallet()));
        let blockchain = Arc::new(FakeBlockchain::new());
        let relay = Arc::new(FakeNostrRelay::with_error(NostrRelayError::Timeout(
            "relay down".into(),
        )));
        let foreign_pk = nostr_sdk::Keys::generate().public_key();
        let tx_foreign = make_token_tx("alice", foreign_pk, 0, 1);
        let source_outpoint = OutPoint {
            txid: tx_foreign.compute_txid(),
            vout: 0,
        };

        blockchain.set_sync_hook(move |wallet, nts| {
            let tip = wallet.latest_checkpoint().block_id();
            let fund_tx = make_funding_tx(wallet, Amount::from_sat(100_000), 0xF3);
            let block1 = make_block(tip.hash, 1, vec![fund_tx, tx_foreign.clone()]);
            wallet
                .apply_block_connected_to(&block1, 1, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))?;
            nts.apply_block_connected_to(&block1, 1, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))
        });

        let err = PublishDnsUsecase::new(
            Network::Regtest,
            Arc::clone(&repo) as Arc<dyn NameTokenWalletRepository>,
            Arc::clone(&blockchain) as Arc<dyn BlockchainPort>,
            in_memory_name_token_service(),
            Arc::clone(&relay) as Arc<dyn NostrRelayPort>,
        )
        .execute("alice", VALID_ZONE)
        .unwrap_err();

        let broadcast_txid = blockchain.broadcasted_txs()[0].compute_txid();
        assert_eq!(
            err,
            PublishDnsUsecaseError::UpdateBroadcastSucceededButNostrPublishFailed {
                txid: broadcast_txid,
                source_outpoint,
                error: NostrRelayError::Timeout("relay down".into()),
            }
        );
        assert_eq!(repo.save_calls(), 2);
        assert!(err.to_string().contains(&broadcast_txid.to_string()));
        assert!(err.to_string().contains(&source_outpoint.to_string()));
    }

    #[test]
    fn propagates_token_ownership_error_mappings_and_inscription_script_error() {
        let alice = Label::new("alice").unwrap();
        let expected_pk = alice_pubkey();
        let alice_name_label = name_token::Label::try_from(alice.as_bytes()).unwrap();

        // TokenSpent
        let tx_owned = make_token_tx("alice", expected_pk, 1, 2);
        let spend_tx = Transaction {
            version: TxVersion::TWO,
            lock_time: LockTime::ZERO,
            input: vec![TxIn {
                previous_output: OutPoint {
                    txid: tx_owned.compute_txid(),
                    vout: 0,
                },
                script_sig: ScriptBuf::new(),
                sequence: Sequence::MAX,
                witness: Witness::new(),
            }],
            output: vec![TxOut {
                value: Amount::from_sat(500),
                script_pubkey: ScriptBuf::new(),
            }],
        };
        let repo_spent = init_wallet();
        let bc_spent = Arc::new(FakeBlockchain::new());
        bc_spent.set_sync_hook(move |wallet, nts| {
            let tip = wallet.latest_checkpoint().block_id();
            let block1 = make_block(tip.hash, 1, vec![tx_owned.clone(), spend_tx.clone()]);
            wallet
                .apply_block_connected_to(&block1, 1, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))?;
            nts.apply_block_connected_to(&block1, 1, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))
        });
        let uc_spent = PublishDnsUsecase::new(
            Network::Regtest,
            repo_spent,
            bc_spent,
            in_memory_name_token_service(),
            Arc::new(FakeNostrRelay::new()),
        );
        assert_eq!(
            uc_spent.execute("alice", VALID_ZONE).unwrap_err(),
            PublishDnsUsecaseError::TokenSpent(alice.clone())
        );

        // map_wallet_error arms
        assert_eq!(
            PublishDnsUsecase::map_wallet_error(
                &alice,
                WalletError::TokenPendingConfirmation(alice_name_label.clone())
            ),
            PublishDnsUsecaseError::TokenPendingConfirmation(alice.clone())
        );
        assert_eq!(
            PublishDnsUsecase::map_wallet_error(
                &alice,
                WalletError::TokenEvicted(alice_name_label.clone())
            ),
            PublishDnsUsecaseError::TokenEvicted(alice.clone())
        );
        let pending_outpoint = OutPoint {
            txid: Txid::from_byte_array([0x55; 32]),
            vout: 0,
        };
        let pending_spending_txid = Txid::from_byte_array([0x66; 32]);
        assert_eq!(
            PublishDnsUsecase::map_wallet_error(
                &alice,
                WalletError::TokenPendingSpend {
                    label: alice_name_label,
                    outpoint: pending_outpoint,
                    spending_txid: pending_spending_txid,
                }
            ),
            PublishDnsUsecaseError::TokenPendingSpend {
                label: alice.clone(),
                outpoint: pending_outpoint,
                spending_txid: pending_spending_txid,
            }
        );
        assert_eq!(
            PublishDnsUsecase::map_wallet_error(
                &alice,
                WalletError::InscriptionScript(InscriptionScriptError::ExceedsMaxScriptSize {
                    len: 10_001,
                    max: 10_000,
                })
            ),
            PublishDnsUsecaseError::InscriptionScript(
                InscriptionScriptError::ExceedsMaxScriptSize {
                    len: 10_001,
                    max: 10_000,
                }
            )
        );
    }

    #[test]
    fn rejects_confirmed_non_root_duplicate_and_pending_mint_when_another_wallet_holds_root() {
        let alice = Label::new("alice").unwrap();
        let expected_pk = alice_pubkey();
        let foreign_script = ScriptBuf::new_p2pkh(&bitcoin::PubkeyHash::from_byte_array([0x66; 20]));
        let foreign_ins = dns_nostr_token::dns_nostr_token::DnsNostrToken::new(
            alice.clone(),
            nostr_sdk::Keys::generate().public_key(),
        )
        .to_script_pubkey(&foreign_script)
        .unwrap();
        let tx_foreign_root = Transaction {
            version: TxVersion::TWO,
            lock_time: LockTime::ZERO,
            input: vec![TxIn {
                previous_output: OutPoint {
                    txid: Txid::from_byte_array([0x91; 32]),
                    vout: 0,
                },
                script_sig: ScriptBuf::new(),
                sequence: Sequence::MAX,
                witness: Witness::new(),
            }],
            output: vec![TxOut {
                value: foreign_ins.minimal_non_dust(),
                script_pubkey: foreign_ins,
            }],
        };
        let foreign_root_outpoint = OutPoint {
            txid: tx_foreign_root.compute_txid(),
            vout: 0,
        };

        // Case 1: wallet holds confirmed duplicate at blockindex 1 while foreign wallet holds root at blockindex 0.
        let tx_owned_dup = make_token_tx("alice", expected_pk, 0, 0x92);
        let repo_dup = init_wallet();
        let bc_dup = Arc::new(FakeBlockchain::new());
        let tx_foreign_clone = tx_foreign_root.clone();
        bc_dup.set_sync_hook(move |wallet, nts| {
            let tip = wallet.latest_checkpoint().block_id();
            let block1 = make_block(tip.hash, 1, vec![tx_foreign_clone.clone(), tx_owned_dup.clone()]);
            wallet
                .apply_block_connected_to(&block1, 1, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))?;
            nts.apply_block_connected_to(&block1, 1, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))
        });
        let relay_dup = Arc::new(FakeNostrRelay::new());
        let err_dup = PublishDnsUsecase::new(
            Network::Regtest,
            repo_dup,
            bc_dup,
            in_memory_name_token_service(),
            Arc::clone(&relay_dup) as Arc<dyn NostrRelayPort>,
        )
        .execute("alice", VALID_ZONE)
        .unwrap_err();
        assert_eq!(
            err_dup,
            PublishDnsUsecaseError::TokenNotGlobalRoot {
                label: alice.clone(),
                root_outpoint: foreign_root_outpoint,
            }
        );
        assert!(relay_dup.published_events().is_empty());

        // Case 2: wallet holds local pending mint while foreign wallet holds confirmed global root.
        let tx_pending_local = make_token_tx("alice", expected_pk, 0, 0x93);
        let repo_pending = init_wallet();
        let bc_pending = Arc::new(FakeBlockchain::new());
        bc_pending.set_sync_hook(move |wallet, nts| {
            let tip = wallet.latest_checkpoint().block_id();
            let block1 = make_block(tip.hash, 1, vec![tx_foreign_root.clone()]);
            wallet
                .apply_block_connected_to(&block1, 1, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))?;
            nts.apply_block_connected_to(&block1, 1, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))?;
            let out = crate::domain::name_token_output::NameTokenOutput {
                outpoint: OutPoint {
                    txid: tx_pending_local.compute_txid(),
                    vout: 0,
                },
                txout: tx_pending_local.output[0].clone(),
                derivation_index: 0,
                status: crate::domain::name_token_output::TokenOutputStatus::Pending,
            };
            wallet.record_broadcasted_mint(
                crate::domain::dns_nostr_wallet::PreparedMint {
                    transaction: tx_pending_local.clone(),
                    token_output: out,
                },
                1_700_000_001,
            );
            Ok(())
        });
        let relay_pending = Arc::new(FakeNostrRelay::new());
        let err_pending = PublishDnsUsecase::new(
            Network::Regtest,
            repo_pending,
            bc_pending,
            in_memory_name_token_service(),
            Arc::clone(&relay_pending) as Arc<dyn NostrRelayPort>,
        )
        .execute("alice", VALID_ZONE)
        .unwrap_err();
        assert_eq!(
            err_pending,
            PublishDnsUsecaseError::TokenNotGlobalRoot {
                label: alice,
                root_outpoint: foreign_root_outpoint,
            }
        );
        assert!(relay_pending.published_events().is_empty());
    }
}
