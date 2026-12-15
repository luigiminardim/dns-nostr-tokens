use crate::domain::blockchain_port::BlockchainPort;
use crate::domain::name_token_output::OwnedNameToken;
use crate::domain::name_token_wallet_repository::{
    NameTokenWalletRepository, WalletRepositoryError,
};
use crate::domain::sync_service::{SyncService, SyncServiceError};
use bitcoin::Network;
use std::fmt;
use std::sync::Arc;

/// Use case: load wallet, verify configured network, sync Bitcoin state, persist updates,
/// and return all active (`Pending` and `Confirmed`) owned Name-Tokens.
pub struct ListTokensUsecase {
    network: Network,
    repository: Arc<dyn NameTokenWalletRepository>,
    blockchain: Arc<dyn BlockchainPort>,
    sync_service: Arc<SyncService>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListTokensUsecaseError {
    WalletNotFound,
    NetworkMismatch {
        configured: Network,
        stored: Network,
    },
    Sync(SyncServiceError),
    Wallet(String),
}

impl ListTokensUsecase {
    pub fn new(
        network: Network,
        repository: Arc<dyn NameTokenWalletRepository>,
        blockchain: Arc<dyn BlockchainPort>,
        sync_service: Arc<SyncService>,
    ) -> Self {
        Self {
            network,
            repository,
            blockchain,
            sync_service,
        }
    }

    pub fn execute(&self) -> Result<Vec<OwnedNameToken>, ListTokensUsecaseError> {
        let mut wallet = self
            .repository
            .load()?
            .ok_or(ListTokensUsecaseError::WalletNotFound)?;
        if wallet.network() != self.network {
            return Err(ListTokensUsecaseError::NetworkMismatch {
                configured: self.network,
                stored: wallet.network(),
            });
        }

        self.sync_service.sync(&mut wallet, &*self.blockchain)?;
        self.repository.save(&mut wallet)?;

        Ok(wallet.active_tokens())
    }
}

impl From<WalletRepositoryError> for ListTokensUsecaseError {
    fn from(error: WalletRepositoryError) -> Self {
        Self::Wallet(error.to_string())
    }
}

impl From<SyncServiceError> for ListTokensUsecaseError {
    fn from(error: SyncServiceError) -> Self {
        Self::Sync(error)
    }
}

impl fmt::Display for ListTokensUsecaseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WalletNotFound => write!(
                formatter,
                "no wallet found; run `wallet create` or `wallet import` first"
            ),
            Self::NetworkMismatch { configured, stored } => write!(
                formatter,
                "configured network ({configured}) does not match stored wallet network ({stored})"
            ),
            Self::Sync(error) => write!(formatter, "{error}"),
            Self::Wallet(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for ListTokensUsecaseError {}

#[cfg(test)]
mod test_list_tokens_usecase {
    use super::*;
    use crate::adapters::sqlite_name_token_wallet_repository::SqliteNameTokenWalletRepository;
    use crate::domain::blockchain_port::{BlockchainError, FakeBlockchain};
    use crate::domain::dns_nostr_wallet::DnsNostrWallet;
    use crate::domain::key_derivation_policy::KeyDerivationPolicy;
    use crate::domain::name_token_output::ActiveTokenStatus;
    use bip39::Mnemonic;
    use bitcoin::absolute::LockTime;
    use bitcoin::bip32::Xpriv;
    use bitcoin::block::{Header, Version as BlockVersion};
    use bitcoin::hashes::Hash;
    use bitcoin::secp256k1::Secp256k1;
    use bitcoin::transaction::Version as TxVersion;
    use bitcoin::{
        Block, BlockHash, CompactTarget, CompressedPublicKey, OutPoint, ScriptBuf, Sequence,
        Transaction, TxIn, TxMerkleNode, TxOut, Txid, Witness,
    };
    use dns_nostr_token::dns_nostr_token::DnsNostrToken;
    use dns_nostr_token::label::Label;
    use name_token::inscription::Inscription;
    use name_token::label::Label as NameLabel;

    const MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
                            abandon abandon abandon abandon abandon about";

    fn init_wallet(network: Network) -> Arc<SqliteNameTokenWalletRepository> {
        let mnemonic = Mnemonic::parse(MNEMONIC).unwrap();
        let mut wallet = DnsNostrWallet::new(&mnemonic, network).unwrap();
        let repo = Arc::new(SqliteNameTokenWalletRepository::in_memory().unwrap());
        repo.create(&mnemonic, &mut wallet).unwrap();
        repo
    }

    fn token_p2pkh(network: Network, index: u32) -> ScriptBuf {
        let mnemonic = Mnemonic::parse(MNEMONIC).unwrap();
        let master = Xpriv::new_master(network, &mnemonic.to_seed("")).unwrap();
        let privkey = KeyDerivationPolicy::name_token_utxo_key(&master, index).unwrap();
        let pubkey = CompressedPublicKey(privkey.to_priv().public_key(&Secp256k1::new()).inner);
        ScriptBuf::new_p2pkh(&pubkey.pubkey_hash())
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

    struct CorruptedRepository;

    impl NameTokenWalletRepository for CorruptedRepository {
        fn create(
            &self,
            _mnemonic: &Mnemonic,
            _wallet: &mut DnsNostrWallet,
        ) -> Result<(), WalletRepositoryError> {
            unreachable!()
        }

        fn save(&self, _wallet: &mut DnsNostrWallet) -> Result<(), WalletRepositoryError> {
            unreachable!()
        }

        fn load(&self) -> Result<Option<DnsNostrWallet>, WalletRepositoryError> {
            Err(WalletRepositoryError::CorruptedState(
                "corrupted token script".to_owned(),
            ))
        }
    }

    #[test]
    fn missing_wallet_network_mismatch_and_corrupted_state_fail_before_any_rpc() {
        let missing_repo = Arc::new(SqliteNameTokenWalletRepository::in_memory().unwrap());
        let blockchain = Arc::new(FakeBlockchain::new());
        let uc = ListTokensUsecase::new(
            Network::Regtest,
            missing_repo,
            Arc::clone(&blockchain) as Arc<dyn BlockchainPort>,
            Arc::new(SyncService),
        );
        assert_eq!(uc.execute().unwrap_err(), ListTokensUsecaseError::WalletNotFound);
        assert_eq!(blockchain.sync_calls(), 0);

        let regtest_repo = init_wallet(Network::Regtest);
        let mismatch_uc = ListTokensUsecase::new(
            Network::Bitcoin,
            regtest_repo,
            Arc::clone(&blockchain) as Arc<dyn BlockchainPort>,
            Arc::new(SyncService),
        );
        assert_eq!(
            mismatch_uc.execute().unwrap_err(),
            ListTokensUsecaseError::NetworkMismatch {
                configured: Network::Bitcoin,
                stored: Network::Regtest,
            }
        );
        assert_eq!(blockchain.sync_calls(), 0);

        let corrupted_uc = ListTokensUsecase::new(
            Network::Regtest,
            Arc::new(CorruptedRepository),
            Arc::clone(&blockchain) as Arc<dyn BlockchainPort>,
            Arc::new(SyncService),
        );
        assert!(matches!(
            corrupted_uc.execute().unwrap_err(),
            ListTokensUsecaseError::Wallet(_)
        ));
        assert_eq!(blockchain.sync_calls(), 0);
    }

    #[test]
    fn sync_failure_propagates_and_empty_wallet_returns_empty_vec() {
        let repo = init_wallet(Network::Regtest);
        let blockchain = Arc::new(FakeBlockchain::new());
        blockchain.set_sync_hook(|_| Err(BlockchainError::Rpc("connection refused".to_owned())));
        let uc = ListTokensUsecase::new(
            Network::Regtest,
            Arc::clone(&repo) as Arc<dyn NameTokenWalletRepository>,
            Arc::clone(&blockchain) as Arc<dyn BlockchainPort>,
            Arc::new(SyncService),
        );
        assert!(matches!(
            uc.execute().unwrap_err(),
            ListTokensUsecaseError::Sync(_)
        ));

        blockchain.set_sync_hook(|_| Ok(()));
        assert_eq!(uc.execute().unwrap(), Vec::new());
    }

    #[test]
    fn syncs_persists_active_generic_and_dns_tokens_and_omits_spent() {
        let repo = init_wallet(Network::Regtest);
        let blockchain = Arc::new(FakeBlockchain::new());
        let uc = ListTokensUsecase::new(
            Network::Regtest,
            Arc::clone(&repo) as Arc<dyn NameTokenWalletRepository>,
            Arc::clone(&blockchain) as Arc<dyn BlockchainPort>,
            Arc::new(SyncService),
        );

        let mnemonic = Mnemonic::parse(MNEMONIC).unwrap();
        let master = Xpriv::new_master(Network::Regtest, &mnemonic.to_seed("")).unwrap();
        let alice = Label::new("alice").unwrap();
        let alice_pubkey = KeyDerivationPolicy::nostr_key(&master, &alice)
            .unwrap()
            .public_key();
        let dns_script = DnsNostrToken::new(alice, alice_pubkey)
            .to_script_pubkey(&token_p2pkh(Network::Regtest, 0))
            .unwrap();
        let generic_script = Inscription {
            label: NameLabel::try_new(b"nameonly".to_vec()).unwrap(),
            sections: vec![],
        }
        .to_script_pubkey(&token_p2pkh(Network::Regtest, 1))
        .unwrap();

        let tx_tokens = Transaction {
            version: TxVersion::TWO,
            lock_time: LockTime::ZERO,
            input: vec![TxIn {
                previous_output: OutPoint {
                    txid: Txid::from_byte_array([1; 32]),
                    vout: 0,
                },
                script_sig: ScriptBuf::new(),
                sequence: Sequence::MAX,
                witness: Witness::new(),
            }],
            output: vec![
                TxOut {
                    value: dns_script.minimal_non_dust(),
                    script_pubkey: dns_script,
                },
                TxOut {
                    value: generic_script.minimal_non_dust(),
                    script_pubkey: generic_script,
                },
            ],
        };
        let tokens_txid = tx_tokens.compute_txid();

        blockchain.set_sync_hook(move |wallet| {
            let tip = wallet.latest_checkpoint().block_id();
            let block1 = make_block(tip.hash, 1, vec![tx_tokens.clone()]);
            wallet
                .apply_block_connected_to(&block1, 1, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))
        });

        let listed = uc.execute().unwrap();
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].label.as_bytes(), b"alice");
        assert_eq!(listed[0].nostr_pubkey, Some(alice_pubkey));
        assert_eq!(
            listed[0].status,
            ActiveTokenStatus::Confirmed {
                block_height: 1,
                confirmations: 1
            }
        );
        assert_eq!(listed[1].label.as_bytes(), b"nameonly");
        assert_eq!(listed[1].nostr_pubkey, None);

        // Spend alice in block 2 -> omitted from active tokens and persisted.
        let spend_tx = Transaction {
            version: TxVersion::TWO,
            lock_time: LockTime::ZERO,
            input: vec![TxIn {
                previous_output: OutPoint {
                    txid: tokens_txid,
                    vout: 0,
                },
                script_sig: ScriptBuf::new(),
                sequence: Sequence::MAX,
                witness: Witness::new(),
            }],
            output: vec![TxOut {
                value: bitcoin::Amount::from_sat(500),
                script_pubkey: ScriptBuf::new(),
            }],
        };
        blockchain.set_sync_hook(move |wallet| {
            let tip = wallet.latest_checkpoint().block_id();
            let block2 = make_block(tip.hash, 2, vec![spend_tx.clone()]);
            wallet
                .apply_block_connected_to(&block2, 2, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))
        });

        let after_spend = uc.execute().unwrap();
        assert_eq!(after_spend.len(), 1);
        assert_eq!(after_spend[0].label.as_bytes(), b"nameonly");
        assert_eq!(
            after_spend[0].status,
            ActiveTokenStatus::Confirmed {
                block_height: 1,
                confirmations: 2
            }
        );

        let reloaded = repo.load().unwrap().unwrap();
        assert_eq!(reloaded.active_tokens(), after_spend);
    }
}
