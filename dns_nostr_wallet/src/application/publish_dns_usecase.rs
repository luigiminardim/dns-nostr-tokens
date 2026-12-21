use crate::domain::blockchain_port::{BlockchainError, BlockchainPort};
use crate::domain::dns_nostr_wallet::WalletError;
use crate::domain::name_token_wallet_repository::{
    NameTokenWalletRepository, WalletRepositoryError,
};
use crate::domain::nostr_relay_port::{NostrRelayError, NostrRelayPort};
use crate::domain::zone_file::{ZoneFile, ZoneFileError};
use bitcoin::Network;
use dns_nostr_token::label::{InvalidLabel, Label};
use name_token::{NameTokenService, NameTokenServiceError};
use nostr_sdk::{EventId, PublicKey};
use std::fmt;
use std::sync::Arc;

/// Use case: validate a DNS label and zone file locally, sync and persist Bitcoin state and
/// global Name-Token index, verify global First-is-Root ownership and matching Nostr pubkey,
/// sign a Nostr kind 1 event, and publish it.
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
    TokenMissingDnsNostrSection(Label),
    TokenPendingConfirmation(Label),
    TokenSpent(Label),
    TokenEvicted(Label),
    TokenPendingSpend {
        label: Label,
        outpoint: bitcoin::OutPoint,
        spending_txid: bitcoin::Txid,
    },
    TokenNotGlobalRoot {
        label: Label,
        root_outpoint: bitcoin::OutPoint,
    },
    TokenPubkeyMismatch {
        label: Label,
        expected: PublicKey,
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
    ) -> Result<EventId, PublishDnsUsecaseError> {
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
        self.repository.save(&mut wallet)?;

        let global_root = self.name_token_service.get_name_token(label.as_bytes())?;
        let event = wallet
            .sign_dns_zone_event(&label, &zone_file, global_root.as_ref())
            .map_err(|error| Self::map_wallet_error(&label, error))?;
        let event_id = self.nostr_relay.publish_event(&event)?;
        Ok(event_id)
    }

    fn map_wallet_error(label: &Label, error: WalletError) -> PublishDnsUsecaseError {
        match error {
            WalletError::TokenNotFound(_) => PublishDnsUsecaseError::TokenNotFound(label.clone()),
            WalletError::TokenMissingDnsNostrSection(lbl) => {
                PublishDnsUsecaseError::TokenMissingDnsNostrSection(lbl)
            }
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
            WalletError::TokenPubkeyMismatch {
                label: lbl,
                expected,
            } => PublishDnsUsecaseError::TokenPubkeyMismatch {
                label: lbl,
                expected,
            },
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
            Self::TokenMissingDnsNostrSection(label) => write!(
                formatter,
                "active token for label `{label}` does not contain a valid `dns-nostr` section"
            ),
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
                "mint transaction for label `{label}` was evicted from the mempool"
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
            Self::TokenPubkeyMismatch { label, expected } => write!(
                formatter,
                "confirmed token for label `{label}` does not match this wallet's derived Nostr public key ({expected})"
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
    }

    impl CountingRepository {
        fn new(inner: Arc<dyn NameTokenWalletRepository>) -> Self {
            Self {
                inner,
                load_calls: AtomicUsize::new(0),
                save_calls: AtomicUsize::new(0),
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
            self.save_calls.fetch_add(1, Ordering::SeqCst);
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

        let event_id = PublishDnsUsecase::new(
            Network::Regtest,
            Arc::clone(&repo) as Arc<dyn NameTokenWalletRepository>,
            Arc::clone(&blockchain) as Arc<dyn BlockchainPort>,
            in_memory_name_token_service(),
            Arc::clone(&relay) as Arc<dyn NostrRelayPort>,
        )
        .execute("alice", VALID_ZONE)
        .unwrap();

        assert_eq!(repo.save_calls(), 1);
        assert_eq!(relay.call_count(), 1);
        let published = relay.published_events();
        assert_eq!(published.len(), 1);
        assert_eq!(published[0].id, event_id);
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

    #[test]
    fn propagates_all_five_token_ownership_errors_and_relay_errors() {
        let alice = Label::new("alice").unwrap();
        let expected_pk = alice_pubkey();
        let foreign_pk = nostr_sdk::Keys::generate().public_key();

        // TokenNotFound
        let repo = init_wallet();
        let blockchain = Arc::new(FakeBlockchain::new());
        let relay = Arc::new(FakeNostrRelay::new());
        let uc = PublishDnsUsecase::new(
            Network::Regtest,
            Arc::clone(&repo),
            Arc::clone(&blockchain) as Arc<dyn BlockchainPort>,
            in_memory_name_token_service(),
            Arc::clone(&relay) as Arc<dyn NostrRelayPort>,
        );
        assert_eq!(
            uc.execute("alice", VALID_ZONE).unwrap_err(),
            PublishDnsUsecaseError::TokenNotFound(alice.clone())
        );

        // TokenPubkeyMismatch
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
        assert_eq!(
            uc.execute("alice", VALID_ZONE).unwrap_err(),
            PublishDnsUsecaseError::TokenPubkeyMismatch {
                label: alice.clone(),
                expected: expected_pk,
            }
        );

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

        // TokenPendingConfirmation & TokenEvicted via map_wallet_error
        let alice_name_label = name_token::Label::try_from(alice.as_bytes()).unwrap();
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

        // Confirmed and pending name-only tokens return TokenMissingDnsNostrSection without calling NostrRelayPort,
        // while a coexisting confirmed matching DNS-Nostr token still publishes.
        let mnemonic = Mnemonic::parse(MNEMONIC).unwrap();
        let master = Xpriv::new_master(Network::Regtest, &mnemonic.to_seed("")).unwrap();
        let derived = KeyDerivationPolicy::name_token_utxo_key(&master, 0).unwrap();
        let p2pkh_0 = ScriptBuf::new_p2pkh(
            &CompressedPublicKey(derived.private_key.public_key(&Secp256k1::new())).pubkey_hash(),
        );
        let name_only_script = name_token::inscription::Inscription {
            label: name_token::label::Label::try_new(b"alice".to_vec()).unwrap(),
            sections: vec![],
        }
        .to_script_pubkey(&p2pkh_0)
        .unwrap();
        let tx_name_only = Transaction {
            version: TxVersion::TWO,
            lock_time: LockTime::ZERO,
            input: vec![TxIn {
                previous_output: OutPoint {
                    txid: Txid::from_byte_array([0x77; 32]),
                    vout: 0,
                },
                script_sig: ScriptBuf::new(),
                sequence: Sequence::MAX,
                witness: Witness::new(),
            }],
            output: vec![TxOut {
                value: name_only_script.minimal_non_dust(),
                script_pubkey: name_only_script,
            }],
        };

        let repo_name_only = init_wallet();
        let bc_name_only = Arc::new(FakeBlockchain::new());
        let tx_name_only_clone = tx_name_only.clone();
        bc_name_only.set_sync_hook(move |wallet, nts| {
            let tip = wallet.latest_checkpoint().block_id();
            let block1 = make_block(tip.hash, 1, vec![tx_name_only_clone.clone()]);
            wallet
                .apply_block_connected_to(&block1, 1, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))?;
            nts.apply_block_connected_to(&block1, 1, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))
        });
        let relay_name_only = Arc::new(FakeNostrRelay::new());
        let uc_name_only = PublishDnsUsecase::new(
            Network::Regtest,
            repo_name_only,
            bc_name_only,
            in_memory_name_token_service(),
            Arc::clone(&relay_name_only) as Arc<dyn NostrRelayPort>,
        );
        assert_eq!(
            uc_name_only.execute("alice", VALID_ZONE).unwrap_err(),
            PublishDnsUsecaseError::TokenMissingDnsNostrSection(alice)
        );
        assert!(relay_name_only.published_events().is_empty());

        // Name-only root at blockindex 0 blocks coexisting DNS-Nostr duplicate at blockindex 1.
        let tx_matching = make_token_tx("alice", expected_pk, 1, 0x88);
        let repo_coexist = init_wallet();
        let bc_coexist = Arc::new(FakeBlockchain::new());
        bc_coexist.set_sync_hook(move |wallet, nts| {
            let tip = wallet.latest_checkpoint().block_id();
            let block1 = make_block(tip.hash, 1, vec![tx_name_only.clone(), tx_matching.clone()]);
            wallet
                .apply_block_connected_to(&block1, 1, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))?;
            nts.apply_block_connected_to(&block1, 1, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))
        });
        let relay_coexist = Arc::new(FakeNostrRelay::new());
        let uc_coexist = PublishDnsUsecase::new(
            Network::Regtest,
            repo_coexist,
            bc_coexist,
            in_memory_name_token_service(),
            Arc::clone(&relay_coexist) as Arc<dyn NostrRelayPort>,
        );
        assert_eq!(
            uc_coexist.execute("alice", VALID_ZONE).unwrap_err(),
            PublishDnsUsecaseError::TokenMissingDnsNostrSection(Label::new("alice").unwrap())
        );
        assert_eq!(relay_coexist.published_events().len(), 0);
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
