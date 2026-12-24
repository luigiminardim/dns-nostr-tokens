use crate::domain::blockchain_port::{BlockchainError, BlockchainPort};
use crate::domain::dns_nostr_wallet::WalletError;
use crate::domain::name_token_wallet_repository::{
    NameTokenWalletRepository, WalletRepositoryError,
};
use bitcoin::{Amount, Network, OutPoint, Txid};
use name_token::{NameTokenService, NameTokenServiceError, ScriptPushError};
use std::fmt;
use std::sync::Arc;

/// Use case: validate a generic UTF-8 Name-Token label, sync and persist chain state, select the
/// oldest confirmed owned Name-Token for `label` by global `first_position`, build/verify/
/// hybrid-sign a single-change-output revocation transaction, broadcast it, and record it locally.
pub struct RevokeTokenUsecase {
    network: Network,
    repository: Arc<dyn NameTokenWalletRepository>,
    blockchain: Arc<dyn BlockchainPort>,
    name_token_service: Arc<NameTokenService>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RevokeTokenUsecaseError {
    InvalidLabel(ScriptPushError),
    WalletNotFound,
    NetworkMismatch {
        configured: Network,
        stored: Network,
    },
    TokenNotFound(name_token::Label),
    TokenPendingConfirmation(name_token::Label),
    TokenSpent(name_token::Label),
    TokenEvicted(name_token::Label),
    TokenPendingSpend {
        label: name_token::Label,
        outpoint: OutPoint,
        spending_txid: Txid,
    },
    GlobalTokenIndexInconsistent {
        label: name_token::Label,
        outpoint: OutPoint,
    },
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
        source_outpoint: OutPoint,
        reason: String,
    },
}

impl RevokeTokenUsecase {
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

    pub fn execute(&self, label: &str) -> Result<Txid, RevokeTokenUsecaseError> {
        let label = name_token::Label::try_from(label.as_bytes())
            .map_err(RevokeTokenUsecaseError::InvalidLabel)?;

        let mut wallet = self
            .repository
            .load()?
            .ok_or(RevokeTokenUsecaseError::WalletNotFound)?;
        if wallet.network() != self.network {
            return Err(RevokeTokenUsecaseError::NetworkMismatch {
                configured: self.network,
                stored: wallet.network(),
            });
        }

        self.blockchain.sync(&mut wallet, &self.name_token_service)?;
        // Save #1: preserve synced chain progress even if building or broadcasting fails.
        self.repository.save(&mut wallet)?;

        let global_tokens = self.name_token_service.get_name_tokens(&label)?;
        let fee_rate = self.blockchain.estimate_fee_rate()?;
        let tx = wallet.build_and_sign_revoke_transaction(&label, &global_tokens, fee_rate)?;
        let source_outpoint = tx.input[0].previous_output;
        let txid = self.blockchain.broadcast(&tx)?;

        let seen_at = crate::application::unix_timestamp_now();
        wallet.record_broadcasted_transaction(tx, seen_at);
        // Save #2: record broadcast transaction in bdk_wallet.
        if let Err(error) = self.repository.save(&mut wallet) {
            return Err(RevokeTokenUsecaseError::BroadcastSucceededButPersistFailed {
                txid,
                source_outpoint,
                reason: error.to_string(),
            });
        }

        Ok(txid)
    }
}

impl From<WalletRepositoryError> for RevokeTokenUsecaseError {
    fn from(error: WalletRepositoryError) -> Self {
        Self::Wallet(error.to_string())
    }
}

impl From<BlockchainError> for RevokeTokenUsecaseError {
    fn from(error: BlockchainError) -> Self {
        Self::Blockchain(error)
    }
}

impl From<NameTokenServiceError> for RevokeTokenUsecaseError {
    fn from(error: NameTokenServiceError) -> Self {
        Self::GlobalTokenIndex(error)
    }
}

impl From<WalletError> for RevokeTokenUsecaseError {
    fn from(error: WalletError) -> Self {
        match error {
            WalletError::TokenNotFound(label) => Self::TokenNotFound(label),
            WalletError::TokenPendingConfirmation(label) => Self::TokenPendingConfirmation(label),
            WalletError::TokenSpent(label) => Self::TokenSpent(label),
            WalletError::TokenEvicted(label) => Self::TokenEvicted(label),
            WalletError::TokenPendingSpend {
                label,
                outpoint,
                spending_txid,
            } => Self::TokenPendingSpend {
                label,
                outpoint,
                spending_txid,
            },
            WalletError::GlobalTokenIndexInconsistent { label, outpoint } => {
                Self::GlobalTokenIndexInconsistent { label, outpoint }
            }
            WalletError::InsufficientFunds {
                needed,
                available,
                immature,
            } => Self::InsufficientFunds {
                needed,
                available,
                immature,
            },
            other => Self::Wallet(other.to_string()),
        }
    }
}

impl fmt::Display for RevokeTokenUsecaseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidLabel(error) => write!(formatter, "invalid label: {error}"),
            Self::WalletNotFound => write!(
                formatter,
                "no wallet found; run `wallet create` or `wallet import` first"
            ),
            Self::NetworkMismatch { configured, stored } => write!(
                formatter,
                "configured network ({configured}) does not match stored wallet network ({stored})"
            ),
            Self::TokenNotFound(label) => write!(
                formatter,
                "no token found in this wallet for label `{}`",
                WalletError::format_label(label)
            ),
            Self::TokenPendingConfirmation(label) => write!(
                formatter,
                "token for label `{}` is pending confirmation; wait for at least 1 Bitcoin confirmation",
                WalletError::format_label(label)
            ),
            Self::TokenSpent(label) => write!(
                formatter,
                "token for label `{}` has been spent (transferred or revoked)",
                WalletError::format_label(label)
            ),
            Self::TokenEvicted(label) => write!(
                formatter,
                "unconfirmed token transaction for label `{}` was evicted from the mempool",
                WalletError::format_label(label)
            ),
            Self::TokenPendingSpend {
                label,
                outpoint,
                spending_txid,
            } => write!(
                formatter,
                "token for label `{}` (outpoint {outpoint}) has a pending unconfirmed spend ({spending_txid}); wait for confirmation or mempool eviction",
                WalletError::format_label(label)
            ),
            Self::GlobalTokenIndexInconsistent { label, outpoint } => write!(
                formatter,
                "local wallet token for label `{}` (outpoint {outpoint}) is missing from the global Name-Token index; delete `name-tokens.sqlite*` and re-sync",
                WalletError::format_label(label)
            ),
            Self::InsufficientFunds {
                needed,
                available,
                immature,
            } => write!(
                formatter,
                "insufficient funds: revocation requires enough total funds to cover the mining fee plus a non-dust standard change output (no burning); needed {needed}, available {available}, immature {immature}"
            ),
            Self::Blockchain(error) => write!(formatter, "{error}"),
            Self::GlobalTokenIndex(error) => {
                write!(formatter, "global Name-Token index error: {error}")
            }
            Self::Wallet(error) => write!(formatter, "{error}"),
            Self::BroadcastSucceededButPersistFailed {
                txid,
                source_outpoint,
                reason,
            } => write!(
                formatter,
                "revocation transaction {txid} (spending {source_outpoint}) was broadcast, but saving local wallet state failed: {reason}. DO NOT retry `wallet token-revoke`; run `wallet token-list` once confirmed to re-sync."
            ),
        }
    }
}

impl std::error::Error for RevokeTokenUsecaseError {}

#[cfg(test)]
mod test_revoke_token_usecase {
    use super::*;
    use crate::adapters::sqlite_name_token_wallet_repository::SqliteNameTokenWalletRepository;
    use crate::domain::blockchain_port::FakeBlockchain;
    use crate::domain::dns_nostr_wallet::DnsNostrWallet;
    use crate::domain::key_derivation_policy::KeyDerivationPolicy;
    use bip39::Mnemonic;
    use bitcoin::absolute::LockTime;
    use bitcoin::bip32::Xpriv;
    use bitcoin::block::{Header, Version as BlockVersion};
    use bitcoin::hashes::Hash;
    use bitcoin::secp256k1::Secp256k1;
    use bitcoin::transaction::Version as TxVersion;
    use bitcoin::{
        Block, BlockHash, CompactTarget, CompressedPublicKey, ScriptBuf, Sequence, Transaction,
        TxIn, TxMerkleNode, TxOut, Witness,
    };
    use name_token::inscription::Inscription;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
                            abandon abandon abandon abandon abandon about";

    struct CountingRepository {
        inner: Arc<dyn NameTokenWalletRepository>,
        load_calls: AtomicUsize,
        save_calls: AtomicUsize,
        fail_save_on_call: Option<usize>,
    }

    impl CountingRepository {
        fn new(inner: Arc<dyn NameTokenWalletRepository>) -> Self {
            Self {
                inner,
                load_calls: AtomicUsize::new(0),
                save_calls: AtomicUsize::new(0),
                fail_save_on_call: None,
            }
        }

        fn failing_save_on(inner: Arc<dyn NameTokenWalletRepository>, call: usize) -> Self {
            Self {
                inner,
                load_calls: AtomicUsize::new(0),
                save_calls: AtomicUsize::new(0),
                fail_save_on_call: Some(call),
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
            let n = self.save_calls.fetch_add(1, Ordering::SeqCst) + 1;
            if self.fail_save_on_call == Some(n) {
                return Err(WalletRepositoryError::Storage("disk full".into()));
            }
            self.inner.save(wallet)
        }

        fn load(&self) -> Result<Option<DnsNostrWallet>, WalletRepositoryError> {
            self.load_calls.fetch_add(1, Ordering::SeqCst);
            self.inner.load()
        }
    }

    fn init_wallet(network: Network) -> Arc<dyn NameTokenWalletRepository> {
        let repo = SqliteNameTokenWalletRepository::in_memory().unwrap();
        let mnemonic = Mnemonic::parse(MNEMONIC).unwrap();
        let mut wallet = DnsNostrWallet::new(&mnemonic, network).unwrap();
        repo.create(&mnemonic, &mut wallet).unwrap();
        Arc::new(repo)
    }

    fn in_memory_name_token_service() -> Arc<NameTokenService> {
        Arc::new(
            NameTokenService::new(Box::new(name_token::InMemoryNameTokenRepository::default()))
                .unwrap(),
        )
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

    fn make_token_tx(label: &[u8], index: u32, value: Amount, tag: u8) -> Transaction {
        let mnemonic = Mnemonic::parse(MNEMONIC).unwrap();
        let master = Xpriv::new_master(Network::Regtest, &mnemonic.to_seed("")).unwrap();
        let key = KeyDerivationPolicy::name_token_utxo_key(&master, index).unwrap();
        let pkh = CompressedPublicKey(key.private_key.public_key(&Secp256k1::new())).pubkey_hash();
        let script = Inscription {
            label: name_token::Label::try_from(label).unwrap(),
            sections: vec![],
        }
        .to_script_pubkey(&ScriptBuf::new_p2pkh(&pkh))
        .unwrap();
        Transaction {
            version: TxVersion::TWO,
            lock_time: LockTime::ZERO,
            input: vec![TxIn {
                previous_output: OutPoint {
                    txid: Txid::from_byte_array([tag; 32]),
                    vout: 0,
                },
                script_sig: ScriptBuf::new(),
                sequence: Sequence::MAX,
                witness: Witness::new(),
            }],
            output: vec![TxOut {
                value,
                script_pubkey: script,
            }],
        }
    }

    fn attach_funded_token_sync(
        blockchain: &FakeBlockchain,
        label: Vec<u8>,
        token_value: Amount,
        fee_fund_sats: u64,
    ) {
        blockchain.set_sync_hook(move |wallet, nts| {
            let tip = wallet.latest_checkpoint().block_id();
            let token_tx = make_token_tx(&label, 0, token_value, 0x11);
            let mut txdata = vec![token_tx];
            if fee_fund_sats > 0 {
                let addr = wallet.reveal_next_bitcoin_address().address;
                txdata.push(Transaction {
                    version: TxVersion::TWO,
                    lock_time: LockTime::ZERO,
                    input: vec![TxIn {
                        previous_output: OutPoint {
                            txid: Txid::from_byte_array([0x22; 32]),
                            vout: 0,
                        },
                        script_sig: ScriptBuf::new(),
                        sequence: Sequence::MAX,
                        witness: Witness::new(),
                    }],
                    output: vec![TxOut {
                        value: Amount::from_sat(fee_fund_sats),
                        script_pubkey: addr.script_pubkey(),
                    }],
                });
            }
            let block1 = make_block(tip.hash, 1, txdata);
            wallet
                .apply_block_connected_to(&block1, 1, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))?;
            nts.apply_block_connected_to(&block1, 1, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))
        });
    }

    #[test]
    fn fails_fast_on_invalid_label_with_zero_io() {
        let repo = Arc::new(CountingRepository::new(init_wallet(Network::Regtest)));
        let blockchain = Arc::new(FakeBlockchain::new());
        let uc = RevokeTokenUsecase::new(
            Network::Regtest,
            Arc::clone(&repo) as Arc<dyn NameTokenWalletRepository>,
            Arc::clone(&blockchain) as Arc<dyn BlockchainPort>,
            in_memory_name_token_service(),
        );

        let oversized = "a".repeat(521);
        assert!(matches!(
            uc.execute(&oversized),
            Err(RevokeTokenUsecaseError::InvalidLabel(_))
        ));
        assert_eq!(repo.load_calls(), 0);
        assert_eq!(repo.save_calls(), 0);
        assert_eq!(blockchain.sync_calls(), 0);
    }

    #[test]
    fn rejects_uninitialized_wallet_and_network_mismatch() {
        let empty_repo = Arc::new(SqliteNameTokenWalletRepository::in_memory().unwrap());
        let blockchain = Arc::new(FakeBlockchain::new());
        let uc_missing = RevokeTokenUsecase::new(
            Network::Regtest,
            empty_repo,
            Arc::clone(&blockchain) as Arc<dyn BlockchainPort>,
            in_memory_name_token_service(),
        );
        assert_eq!(
            uc_missing.execute("alice"),
            Err(RevokeTokenUsecaseError::WalletNotFound)
        );

        let mismatched_repo = init_wallet(Network::Testnet);
        let uc_mismatch = RevokeTokenUsecase::new(
            Network::Regtest,
            mismatched_repo,
            blockchain,
            in_memory_name_token_service(),
        );
        assert_eq!(
            uc_mismatch.execute("alice"),
            Err(RevokeTokenUsecaseError::NetworkMismatch {
                configured: Network::Regtest,
                stored: Network::Testnet,
            })
        );
    }

    #[test]
    fn performs_self_funded_two_phase_save_and_blocks_pending_retry() {
        let repo = Arc::new(CountingRepository::new(init_wallet(Network::Regtest)));
        let blockchain = Arc::new(FakeBlockchain::new());
        attach_funded_token_sync(&blockchain, b"alice".to_vec(), Amount::from_sat(579), 0);
        let uc = RevokeTokenUsecase::new(
            Network::Regtest,
            Arc::clone(&repo) as Arc<dyn NameTokenWalletRepository>,
            Arc::clone(&blockchain) as Arc<dyn BlockchainPort>,
            in_memory_name_token_service(),
        );

        let txid = uc.execute("alice").unwrap();
        assert_eq!(repo.save_calls(), 2);
        assert_eq!(blockchain.broadcasted_txs().len(), 1);
        assert_eq!(blockchain.broadcasted_txs()[0].input.len(), 1);
        assert_eq!(blockchain.broadcasted_txs()[0].output.len(), 1);
        assert_eq!(blockchain.broadcasted_txs()[0].compute_txid(), txid);

        blockchain.set_sync_hook(|_, _| Ok(()));
        let err = uc.execute("alice").unwrap_err();
        assert!(
            matches!(
                err,
                RevokeTokenUsecaseError::TokenPendingSpend { spending_txid, .. }
                    if spending_txid == txid
            ),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn co_funds_low_value_token_and_maps_second_save_failure() {
        let repo = Arc::new(CountingRepository::failing_save_on(
            init_wallet(Network::Regtest),
            2,
        ));
        let blockchain = Arc::new(FakeBlockchain::new());
        attach_funded_token_sync(
            &blockchain,
            b"alice".to_vec(),
            Amount::from_sat(400),
            50_000,
        );
        let uc = RevokeTokenUsecase::new(
            Network::Regtest,
            Arc::clone(&repo) as Arc<dyn NameTokenWalletRepository>,
            Arc::clone(&blockchain) as Arc<dyn BlockchainPort>,
            in_memory_name_token_service(),
        );

        let err = uc.execute("alice").unwrap_err();
        assert!(matches!(
            err,
            RevokeTokenUsecaseError::BroadcastSucceededButPersistFailed { .. }
        ));
        assert!(err.to_string().contains("DO NOT retry"), "{err}");
        assert_eq!(blockchain.broadcasted_txs()[0].input.len(), 2);
    }
}
