use crate::domain::blockchain_port::{BlockchainError, BlockchainPort};
use crate::domain::dns_nostr_wallet::WalletError;
use crate::domain::name_token_wallet_repository::{
    NameTokenWalletRepository, WalletRepositoryError,
};
use bitcoin::{Amount, Network, Txid};
use dns_nostr_token::label::{InvalidLabel, Label};
use name_token::{NameTokenService, NameTokenServiceError};
use std::fmt;
use std::sync::Arc;

/// Use case: validate a DNS label, sync the wallet and global Name-Token index, check global
/// and local duplicate labels, estimate fee rate, build/verify/sign/broadcast a DNS-Nostr Token
/// mint transaction, and atomically persist both pre-broadcast sync state and post-broadcast token state.
pub struct MintTokenUsecase {
    network: Network,
    repository: Arc<dyn NameTokenWalletRepository>,
    blockchain: Arc<dyn BlockchainPort>,
    name_token_service: Arc<NameTokenService>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MintTokenUsecaseError {
    InvalidLabel(InvalidLabel),
    WalletNotFound,
    NetworkMismatch {
        configured: Network,
        stored: Network,
    },
    LabelAlreadyRegistered {
        label: Label,
        root_outpoint: bitcoin::OutPoint,
    },
    LabelAlreadyPending(Label),
    InsufficientFunds {
        needed: Amount,
        available: Amount,
        immature: Amount,
    },
    Blockchain(BlockchainError),
    GlobalTokenIndex(NameTokenServiceError),
    Wallet(String),
    BroadcastSucceededButPersistFailed {
        txid: Txid,
        reason: String,
    },
}

impl MintTokenUsecase {
    pub fn new(
        network: Network,
        repository: Arc<dyn NameTokenWalletRepository>,
        blockchain: Arc<dyn BlockchainPort>,
        name_token_service: Arc<NameTokenService>,
    ) -> Self {
        Self {
            network,
            repository,
            blockchain,
            name_token_service,
        }
    }

    pub fn execute(&self, label: &str) -> Result<Txid, MintTokenUsecaseError> {
        let label = Label::new(label).map_err(MintTokenUsecaseError::InvalidLabel)?;

        let mut wallet = self
            .repository
            .load()?
            .ok_or(MintTokenUsecaseError::WalletNotFound)?;
        if wallet.network() != self.network {
            return Err(MintTokenUsecaseError::NetworkMismatch {
                configured: self.network,
                stored: wallet.network(),
            });
        }

        self.blockchain.sync(&mut wallet, &self.name_token_service)?;
        // Save #1 preserves sync progress (including confirmations and mempool evictions)
        // before fee estimation, transaction building, or broadcast.
        self.repository.save(&mut wallet)?;

        let global_root = self.name_token_service.get_name_token(label.as_bytes())?;
        if let Some(root) = global_root {
            return Err(MintTokenUsecaseError::LabelAlreadyRegistered {
                label,
                root_outpoint: root.last_outpoint(),
            });
        }
        if wallet.has_pending_token_for_label(&label) {
            return Err(MintTokenUsecaseError::LabelAlreadyPending(label));
        }

        let fee_rate = self.blockchain.estimate_fee_rate()?;
        let prepared =
            wallet.build_and_sign_mint_transaction(label, global_root.as_ref(), fee_rate)?;
        let txid = self.blockchain.broadcast(&prepared.transaction)?;

        wallet.record_broadcasted_mint(prepared, crate::application::unix_timestamp_now());
        self.repository.save(&mut wallet).map_err(|error| {
            MintTokenUsecaseError::BroadcastSucceededButPersistFailed {
                txid,
                reason: error.to_string(),
            }
        })?;
        Ok(txid)
    }
}

impl From<BlockchainError> for MintTokenUsecaseError {
    fn from(error: BlockchainError) -> Self {
        Self::Blockchain(error)
    }
}

impl From<NameTokenServiceError> for MintTokenUsecaseError {
    fn from(error: NameTokenServiceError) -> Self {
        Self::GlobalTokenIndex(error)
    }
}

impl From<WalletRepositoryError> for MintTokenUsecaseError {
    fn from(error: WalletRepositoryError) -> Self {
        Self::Wallet(error.to_string())
    }
}

impl From<WalletError> for MintTokenUsecaseError {
    fn from(error: WalletError) -> Self {
        match error {
            WalletError::InsufficientFunds {
                needed,
                available,
                immature,
            } => Self::InsufficientFunds {
                needed,
                available,
                immature,
            },
            WalletError::LabelAlreadyRegistered {
                label,
                root_outpoint,
            } => Self::LabelAlreadyRegistered {
                label,
                root_outpoint,
            },
            WalletError::LabelAlreadyPending(label) => Self::LabelAlreadyPending(label),
            other => Self::Wallet(other.to_string()),
        }
    }
}

impl fmt::Display for MintTokenUsecaseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidLabel(error) => write!(formatter, "invalid DNS label: {error}"),
            Self::WalletNotFound => write!(
                formatter,
                "no wallet found; run `wallet create` or `wallet import` first"
            ),
            Self::NetworkMismatch { configured, stored } => write!(
                formatter,
                "configured network ({configured}) does not match stored wallet network ({stored})"
            ),
            Self::LabelAlreadyRegistered {
                label,
                root_outpoint,
            } => write!(
                formatter,
                "label `{label}` is already globally registered on-chain (root outpoint: {root_outpoint})"
            ),
            Self::LabelAlreadyPending(label) => write!(
                formatter,
                "wallet already has a pending mint transaction for label `{label}`"
            ),
            Self::InsufficientFunds {
                needed,
                available,
                immature,
            } => write!(
                formatter,
                "insufficient funds: needed {needed}, available {available}, immature {immature}"
            ),
            Self::Blockchain(error) => write!(formatter, "{error}"),
            Self::GlobalTokenIndex(error) => write!(formatter, "global Name-Token index error: {error}"),
            Self::Wallet(error) => write!(formatter, "{error}"),
            Self::BroadcastSucceededButPersistFailed { txid, reason } => write!(
                formatter,
                "transaction {txid} was broadcast, but persisting local wallet state failed: {reason}"
            ),
        }
    }
}

impl std::error::Error for MintTokenUsecaseError {}

#[cfg(test)]
mod test_mint_token_usecase {
    use super::*;
    use crate::adapters::sqlite_name_token_wallet_repository::SqliteNameTokenWalletRepository;
    use crate::domain::blockchain_port::FakeBlockchain;
    use crate::domain::name_token_output::TokenOutputStatus;
    use crate::domain::dns_nostr_wallet::DnsNostrWallet;
    use bip39::Mnemonic;
    use bitcoin::absolute::LockTime;
    use bitcoin::block::{Header, Version as BlockVersion};
    use bitcoin::hashes::Hash;
    use bitcoin::transaction::Version as TxVersion;
    use bitcoin::{
        Block, CompactTarget, OutPoint, ScriptBuf, Sequence, Transaction, TxIn, TxMerkleNode,
        TxOut, Witness,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};

    const MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
                            abandon abandon abandon abandon abandon about";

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

    struct FailOnNthSaveRepository {
        inner: Arc<dyn NameTokenWalletRepository>,
        fail_on_call: usize,
        save_calls: AtomicUsize,
    }

    impl FailOnNthSaveRepository {
        fn new(inner: Arc<dyn NameTokenWalletRepository>, fail_on_call: usize) -> Self {
            Self {
                inner,
                fail_on_call,
                save_calls: AtomicUsize::new(0),
            }
        }
    }

    impl NameTokenWalletRepository for FailOnNthSaveRepository {
        fn create(
            &self,
            mnemonic: &Mnemonic,
            wallet: &mut DnsNostrWallet,
        ) -> Result<(), WalletRepositoryError> {
            self.inner.create(mnemonic, wallet)
        }

        fn save(&self, wallet: &mut DnsNostrWallet) -> Result<(), WalletRepositoryError> {
            let call = self.save_calls.fetch_add(1, Ordering::SeqCst) + 1;
            if call == self.fail_on_call {
                return Err(WalletRepositoryError::Storage("simulated disk full".into()));
            }
            self.inner.save(wallet)
        }

        fn load(&self) -> Result<Option<DnsNostrWallet>, WalletRepositoryError> {
            self.inner.load()
        }
    }

    fn init_wallet(funding_amount: Option<Amount>) -> Arc<dyn NameTokenWalletRepository> {
        let repo = SqliteNameTokenWalletRepository::in_memory().unwrap();
        let mnemonic = Mnemonic::parse(MNEMONIC).unwrap();
        let mut wallet = DnsNostrWallet::new(&mnemonic, Network::Regtest).unwrap();
        repo.create(&mnemonic, &mut wallet).unwrap();

        if let Some(amount) = funding_amount {
            let addr = wallet.reveal_next_bitcoin_address().address;
            let genesis = wallet.latest_checkpoint().block_id();
            let tx = Transaction {
                version: TxVersion::TWO,
                lock_time: LockTime::ZERO,
                input: vec![TxIn {
                    previous_output: OutPoint {
                        txid: Txid::from_byte_array([0x33; 32]),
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
            };
            let block = Block {
                header: Header {
                    version: BlockVersion::TWO,
                    prev_blockhash: genesis.hash,
                    merkle_root: TxMerkleNode::all_zeros(),
                    time: 1_700_000_001,
                    bits: CompactTarget::from_consensus(0x207f_ffff),
                    nonce: 1,
                },
                txdata: vec![tx],
            };
            wallet.apply_block_connected_to(&block, 1, genesis).unwrap();
            repo.save(&mut wallet).unwrap();
        }

        Arc::new(repo)
    }

    #[test]
    fn invalid_label_fails_fast_with_zero_db_or_rpc_calls() {
        let repo = Arc::new(CountingRepository::new(init_wallet(None)));
        let blockchain = Arc::new(FakeBlockchain::new());
        let use_case = MintTokenUsecase::new(
            Network::Regtest,
            Arc::clone(&repo) as Arc<dyn NameTokenWalletRepository>,
            Arc::clone(&blockchain) as Arc<dyn BlockchainPort>,
            Arc::new(
                NameTokenService::new(Box::new(name_token::InMemoryNameTokenRepository::default()))
                    .unwrap(),
            ),
        );

        let err = use_case.execute("Bad_Label").unwrap_err();
        assert_eq!(
            err,
            MintTokenUsecaseError::InvalidLabel(InvalidLabel::InvalidCharacter)
        );
        assert_eq!(repo.load_calls(), 0);
        assert_eq!(repo.save_calls(), 0);
        assert_eq!(blockchain.sync_calls(), 0);
        assert_eq!(blockchain.estimate_fee_rate_calls(), 0);
        assert_eq!(blockchain.broadcast_calls(), 0);
    }

    #[test]
    fn fails_without_wallet_or_on_network_mismatch() {
        let empty_repo: Arc<dyn NameTokenWalletRepository> =
            Arc::new(SqliteNameTokenWalletRepository::in_memory().unwrap());
        let blockchain = Arc::new(FakeBlockchain::new());
        let nts = Arc::new(
            NameTokenService::new(Box::new(name_token::InMemoryNameTokenRepository::default()))
                .unwrap(),
        );
        let err = MintTokenUsecase::new(
            Network::Regtest,
            empty_repo,
            Arc::clone(&blockchain) as Arc<dyn BlockchainPort>,
            Arc::clone(&nts),
        )
        .execute("alice")
        .unwrap_err();
        assert_eq!(err, MintTokenUsecaseError::WalletNotFound);

        let regtest_repo = init_wallet(Some(Amount::from_btc(1.0).unwrap()));
        let err = MintTokenUsecase::new(
            Network::Bitcoin,
            regtest_repo,
            Arc::clone(&blockchain) as Arc<dyn BlockchainPort>,
            nts,
        )
        .execute("alice")
        .unwrap_err();
        assert_eq!(
            err,
            MintTokenUsecaseError::NetworkMismatch {
                configured: Network::Bitcoin,
                stored: Network::Regtest,
            }
        );
        assert_eq!(blockchain.sync_calls(), 0);
    }

    #[test]
    fn insufficient_funds_leaves_derivation_index_and_token_outputs_unchanged() {
        let repo = init_wallet(None);
        let blockchain = Arc::new(FakeBlockchain::new());
        let err = MintTokenUsecase::new(
            Network::Regtest,
            Arc::clone(&repo),
            Arc::clone(&blockchain) as Arc<dyn BlockchainPort>,
            Arc::new(
                NameTokenService::new(Box::new(name_token::InMemoryNameTokenRepository::default()))
                    .unwrap(),
            ),
        )
        .execute("alice")
        .unwrap_err();
        assert!(matches!(err, MintTokenUsecaseError::InsufficientFunds { .. }));
        assert_eq!(blockchain.broadcast_calls(), 0);

        let reloaded = repo.load().unwrap().unwrap();
        assert_eq!(reloaded.next_token_derivation_index(), 0);
        assert!(reloaded.token_outputs().is_empty());
    }

    #[test]
    fn rejects_local_duplicate_before_fee_estimation_and_allows_remint_after_eviction() {
        let repo = init_wallet(Some(Amount::from_btc(1.0).unwrap()));
        let blockchain = Arc::new(FakeBlockchain::new());
        let use_case = MintTokenUsecase::new(
            Network::Regtest,
            Arc::clone(&repo),
            Arc::clone(&blockchain) as Arc<dyn BlockchainPort>,
            Arc::new(
                NameTokenService::new(Box::new(name_token::InMemoryNameTokenRepository::default()))
                    .unwrap(),
            ),
        );

        let tx1 = use_case.execute("alice").unwrap();
        assert_eq!(blockchain.estimate_fee_rate_calls(), 1);
        assert_eq!(blockchain.broadcast_calls(), 1);

        // Duplicate mint fails before estimate_fee_rate!
        let err = use_case.execute("alice").unwrap_err();
        assert_eq!(
            err,
            MintTokenUsecaseError::LabelAlreadyPending(Label::new("alice").unwrap())
        );
        assert_eq!(blockchain.estimate_fee_rate_calls(), 1);
        assert_eq!(blockchain.broadcast_calls(), 1);

        // Simulate mempool eviction during next sync -> remint succeeds at index 1.
        blockchain.set_sync_hook(move |wallet, _| {
            wallet.apply_evicted_txs(vec![(tx1, 1_700_000_500)]);
            Ok(())
        });
        let tx2 = use_case.execute("alice").unwrap();
        assert_ne!(tx1, tx2);
        assert_eq!(blockchain.broadcast_calls(), 2);

        let reloaded = repo.load().unwrap().unwrap();
        assert_eq!(reloaded.next_token_derivation_index(), 2);
        assert_eq!(reloaded.token_outputs().len(), 2);
        assert!(matches!(
            reloaded.token_outputs()[0].status,
            TokenOutputStatus::Evicted { .. }
        ));
        assert_eq!(reloaded.token_outputs()[1].status, TokenOutputStatus::Pending);
        assert_eq!(reloaded.token_outputs()[1].derivation_index, 1);
    }

    #[test]
    fn failed_broadcast_preserves_sync_progress_without_advancing_token_index_or_change() {
        let repo = init_wallet(Some(Amount::from_btc(1.0).unwrap()));
        let blockchain = Arc::new(FakeBlockchain::new());
        blockchain.set_sync_hook(|wallet, _| {
            let tip = wallet.latest_checkpoint().block_id();
            let block2 = Block {
                header: Header {
                    version: BlockVersion::TWO,
                    prev_blockhash: tip.hash,
                    merkle_root: TxMerkleNode::all_zeros(),
                    time: 1_700_000_002,
                    bits: CompactTarget::from_consensus(0x207f_ffff),
                    nonce: 2,
                },
                txdata: vec![],
            };
            wallet
                .apply_block_connected_to(&block2, 2, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))
        });
        blockchain.set_broadcast_error(Some(BlockchainError::Broadcast("scriptpubkey".into())));

        let err = MintTokenUsecase::new(
            Network::Regtest,
            Arc::clone(&repo),
            Arc::clone(&blockchain) as Arc<dyn BlockchainPort>,
            Arc::new(
                NameTokenService::new(Box::new(name_token::InMemoryNameTokenRepository::default()))
                    .unwrap(),
            ),
        )
        .execute("alice")
        .unwrap_err();
        assert_eq!(
            err,
            MintTokenUsecaseError::Blockchain(BlockchainError::Broadcast("scriptpubkey".into()))
        );

        let reloaded = repo.load().unwrap().unwrap();
        assert_eq!(reloaded.latest_checkpoint().height(), 2);
        assert_eq!(reloaded.next_token_derivation_index(), 0);
        assert!(reloaded.token_outputs().is_empty());
        assert!(reloaded.unconfirmed_txids().is_empty());
        assert_eq!(reloaded.spendable_balance(), Amount::from_btc(1.0).unwrap());
    }

    #[test]
    fn post_broadcast_save_failure_returns_broadcast_succeeded_but_persist_failed() {
        let inner_repo = init_wallet(Some(Amount::from_btc(1.0).unwrap()));
        let failing_repo: Arc<dyn NameTokenWalletRepository> =
            Arc::new(FailOnNthSaveRepository::new(inner_repo, 2));
        let blockchain = Arc::new(FakeBlockchain::new());

        let err = MintTokenUsecase::new(
            Network::Regtest,
            failing_repo,
            Arc::clone(&blockchain) as Arc<dyn BlockchainPort>,
            Arc::new(
                NameTokenService::new(Box::new(name_token::InMemoryNameTokenRepository::default()))
                    .unwrap(),
            ),
        )
        .execute("alice")
        .unwrap_err();

        let broadcasted = blockchain.broadcasted_txs();
        assert_eq!(broadcasted.len(), 1);
        let expected_txid = broadcasted[0].compute_txid();
        match err {
            MintTokenUsecaseError::BroadcastSucceededButPersistFailed { txid, reason } => {
                assert_eq!(txid, expected_txid);
                assert!(reason.contains("simulated disk full"), "{reason}");
            }
            other => panic!("expected BroadcastSucceededButPersistFailed, got {other:?}"),
        }
    }

    #[test]
    fn sequential_mints_spend_trusted_pending_change_and_persist_both_tokens() {
        let repo = init_wallet(Some(Amount::from_btc(1.0).unwrap()));
        let blockchain = Arc::new(FakeBlockchain::new());
        let use_case = MintTokenUsecase::new(
            Network::Regtest,
            Arc::clone(&repo),
            Arc::clone(&blockchain) as Arc<dyn BlockchainPort>,
            Arc::new(
                NameTokenService::new(Box::new(name_token::InMemoryNameTokenRepository::default()))
                    .unwrap(),
            ),
        );

        let tx1 = use_case.execute("alice").unwrap();
        let tx2 = use_case.execute("bob").unwrap();
        assert_ne!(tx1, tx2);

        let broadcasted = blockchain.broadcasted_txs();
        assert_eq!(broadcasted.len(), 2);
        assert_eq!(
            broadcasted[1].input[0].previous_output,
            OutPoint { txid: tx1, vout: 1 }
        );

        let reloaded = repo.load().unwrap().unwrap();
        assert_eq!(reloaded.next_token_derivation_index(), 2);
        assert_eq!(reloaded.token_outputs().len(), 2);
        assert_eq!(reloaded.token_outputs()[0].derivation_index, 0);
        assert_eq!(reloaded.token_outputs()[1].derivation_index, 1);
    }

    #[test]
    fn allows_reminting_after_confirmed_token_is_spent() {
        let repo = init_wallet(Some(Amount::from_btc(1.0).unwrap()));
        let blockchain = Arc::new(FakeBlockchain::new());
        let use_case = MintTokenUsecase::new(
            Network::Regtest,
            Arc::clone(&repo),
            Arc::clone(&blockchain) as Arc<dyn BlockchainPort>,
            Arc::new(
                NameTokenService::new(Box::new(name_token::InMemoryNameTokenRepository::default()))
                    .unwrap(),
            ),
        );

        let tx1 = use_case.execute("alice").unwrap();
        let mint_tx = blockchain.broadcasted_txs()[0].clone();

        // Confirm the mint in block 2.
        blockchain.set_sync_hook(move |wallet, nts| {
            let tip = wallet.latest_checkpoint().block_id();
            let block2 = Block {
                header: Header {
                    version: BlockVersion::TWO,
                    prev_blockhash: tip.hash,
                    merkle_root: TxMerkleNode::all_zeros(),
                    time: 1_700_000_002,
                    bits: CompactTarget::from_consensus(0x207f_ffff),
                    nonce: 2,
                },
                txdata: vec![mint_tx.clone()],
            };
            wallet
                .apply_block_connected_to(&block2, 2, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))?;
            nts.apply_block_connected_to(&block2, 2, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))
        });
        // While Confirmed, re-minting is still blocked.
        let err = use_case.execute("alice").unwrap_err();
        assert!(matches!(
            err,
            MintTokenUsecaseError::LabelAlreadyRegistered { label, .. }
                if label == Label::new("alice").unwrap()
        ));

        // Spend the confirmed token in block 3 -> re-mint succeeds at index 1.
        let spend_tx = Transaction {
            version: TxVersion::TWO,
            lock_time: LockTime::ZERO,
            input: vec![TxIn {
                previous_output: OutPoint { txid: tx1, vout: 0 },
                script_sig: ScriptBuf::new(),
                sequence: Sequence::MAX,
                witness: Witness::new(),
            }],
            output: vec![TxOut {
                value: Amount::from_sat(500),
                script_pubkey: ScriptBuf::new(),
            }],
        };
        blockchain.set_sync_hook(move |wallet, nts| {
            let tip = wallet.latest_checkpoint().block_id();
            let block3 = Block {
                header: Header {
                    version: BlockVersion::TWO,
                    prev_blockhash: tip.hash,
                    merkle_root: TxMerkleNode::all_zeros(),
                    time: 1_700_000_003,
                    bits: CompactTarget::from_consensus(0x207f_ffff),
                    nonce: 3,
                },
                txdata: vec![spend_tx.clone()],
            };
            wallet
                .apply_block_connected_to(&block3, 3, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))?;
            nts.apply_block_connected_to(&block3, 3, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))
        });
        let tx2 = use_case.execute("alice").unwrap();
        assert_ne!(tx1, tx2);

        let reloaded = repo.load().unwrap().unwrap();
        assert_eq!(reloaded.next_token_derivation_index(), 2);
        assert_eq!(reloaded.token_outputs().len(), 2);
        assert!(matches!(
            reloaded.token_outputs()[0].status,
            TokenOutputStatus::Spent { .. }
        ));
        assert_eq!(reloaded.token_outputs()[1].status, TokenOutputStatus::Pending);
        assert_eq!(reloaded.token_outputs()[1].derivation_index, 1);
    }

    #[test]
    fn execute_blocks_active_name_only_raw_bytes_and_allows_case_distinct_label() {
        let repo = init_wallet(Some(Amount::from_btc(1.0).unwrap()));
        let blockchain = Arc::new(FakeBlockchain::new());
        let use_case = MintTokenUsecase::new(
            Network::Regtest,
            Arc::clone(&repo),
            Arc::clone(&blockchain) as Arc<dyn BlockchainPort>,
            Arc::new(
                NameTokenService::new(Box::new(name_token::InMemoryNameTokenRepository::default()))
                    .unwrap(),
            ),
        );

        let master_key = bitcoin::bip32::Xpriv::new_master(
            Network::Regtest,
            &Mnemonic::parse(MNEMONIC).unwrap().to_seed(""),
        )
        .unwrap();
        let secp = bitcoin::secp256k1::Secp256k1::new();
        let key0 = crate::domain::key_derivation_policy::KeyDerivationPolicy::name_token_utxo_key(
            &master_key,
            0,
        )
        .unwrap()
        .to_priv()
        .public_key(&secp);
        let key1 = crate::domain::key_derivation_policy::KeyDerivationPolicy::name_token_utxo_key(
            &master_key,
            1,
        )
        .unwrap()
        .to_priv()
        .public_key(&secp);
        let p2pkh0 = ScriptBuf::new_p2pkh(&key0.pubkey_hash());
        let p2pkh1 = ScriptBuf::new_p2pkh(&key1.pubkey_hash());

        let alice_name_only = name_token::inscription::Inscription {
            label: name_token::label::Label::try_new(b"alice".to_vec()).unwrap(),
            sections: vec![],
        };
        let upper_bob = name_token::inscription::Inscription {
            label: name_token::label::Label::try_new(b"BOB".to_vec()).unwrap(),
            sections: vec![],
        };
        let s0 = alice_name_only.to_script_pubkey(&p2pkh0).unwrap();
        let s1 = upper_bob.to_script_pubkey(&p2pkh1).unwrap();
        let tx_generic = Transaction {
            version: TxVersion::TWO,
            lock_time: LockTime::ZERO,
            input: vec![],
            output: vec![
                TxOut {
                    value: s0.minimal_non_dust(),
                    script_pubkey: s0,
                },
                TxOut {
                    value: s1.minimal_non_dust(),
                    script_pubkey: s1,
                },
            ],
        };

        blockchain.set_sync_hook(move |wallet, nts| {
            let tip = wallet.latest_checkpoint().block_id();
            let block2 = Block {
                header: Header {
                    version: BlockVersion::TWO,
                    prev_blockhash: tip.hash,
                    merkle_root: TxMerkleNode::all_zeros(),
                    time: 1_700_000_002,
                    bits: CompactTarget::from_consensus(0x207f_ffff),
                    nonce: 2,
                },
                txdata: vec![tx_generic.clone()],
            };
            wallet
                .apply_block_connected_to(&block2, 2, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))?;
            nts.apply_block_connected_to(&block2, 2, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))
        });

        let err = use_case.execute("alice").unwrap_err();
        assert!(matches!(
            err,
            MintTokenUsecaseError::LabelAlreadyRegistered { label, .. }
                if label == Label::new("alice").unwrap()
        ));
        assert!(blockchain.broadcasted_txs().is_empty());

        // Clear sync hook after first sync and verify case-distinct "bob" succeeds.
        blockchain.set_sync_hook(|_, _| Ok(()));
        let tx_bob = use_case.execute("bob").unwrap();
        assert_eq!(blockchain.broadcasted_txs().len(), 1);
        assert_eq!(blockchain.broadcasted_txs()[0].compute_txid(), tx_bob);
    }

    #[test]
    fn rejects_label_globally_registered_by_another_wallet() {
        let repo = init_wallet(Some(Amount::from_btc(1.0).unwrap()));
        let blockchain = Arc::new(FakeBlockchain::new());
        let use_case = MintTokenUsecase::new(
            Network::Regtest,
            Arc::clone(&repo),
            Arc::clone(&blockchain) as Arc<dyn BlockchainPort>,
            Arc::new(
                NameTokenService::new(Box::new(name_token::InMemoryNameTokenRepository::default()))
                    .unwrap(),
            ),
        );

        let foreign_script = dns_nostr_token::dns_nostr_token::DnsNostrToken::new(
            Label::new("charlie").unwrap(),
            nostr_sdk::Keys::generate().public_key(),
        )
        .to_script_pubkey(&ScriptBuf::new_p2pkh(&bitcoin::PubkeyHash::from_byte_array(
            [0x44; 20],
        )))
        .unwrap();
        let foreign_tx = Transaction {
            version: TxVersion::TWO,
            lock_time: LockTime::ZERO,
            input: vec![],
            output: vec![TxOut {
                value: foreign_script.minimal_non_dust(),
                script_pubkey: foreign_script,
            }],
        };
        let expected_outpoint = OutPoint {
            txid: foreign_tx.compute_txid(),
            vout: 0,
        };

        blockchain.set_sync_hook(move |wallet, nts| {
            let tip = wallet.latest_checkpoint().block_id();
            let block2 = Block {
                header: Header {
                    version: BlockVersion::TWO,
                    prev_blockhash: tip.hash,
                    merkle_root: TxMerkleNode::all_zeros(),
                    time: 1_700_000_002,
                    bits: CompactTarget::from_consensus(0x207f_ffff),
                    nonce: 2,
                },
                txdata: vec![foreign_tx.clone()],
            };
            wallet
                .apply_block_connected_to(&block2, 2, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))?;
            nts.apply_block_connected_to(&block2, 2, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))
        });

        let err = use_case.execute("charlie").unwrap_err();
        assert_eq!(
            err,
            MintTokenUsecaseError::LabelAlreadyRegistered {
                label: Label::new("charlie").unwrap(),
                root_outpoint: expected_outpoint,
            }
        );
        assert_eq!(blockchain.estimate_fee_rate_calls(), 0);
        assert_eq!(blockchain.broadcast_calls(), 0);
    }
}
