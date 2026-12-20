use crate::domain::blockchain_port::{BlockchainError, BlockchainPort};
use crate::domain::name_token_output::{ActiveTokenStatus, ListedNameToken, TokenValidityStatus};
use crate::domain::name_token_wallet_repository::{
    NameTokenWalletRepository, WalletRepositoryError,
};
use bitcoin::Network;
use name_token::{NameTokenService, NameTokenServiceError};
use std::fmt;
use std::sync::Arc;

/// Use case: load wallet, verify configured network, sync Bitcoin state and global Name-Token index,
/// persist updates, and return all active (`Pending` and `Confirmed`) owned Name-Tokens with
/// global First-is-Root validity status.
pub struct ListTokensUsecase {
    network: Network,
    repository: Arc<dyn NameTokenWalletRepository>,
    blockchain: Arc<dyn BlockchainPort>,
    name_token_service: Arc<NameTokenService>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListTokensUsecaseError {
    WalletNotFound,
    NetworkMismatch {
        configured: Network,
        stored: Network,
    },
    Blockchain(BlockchainError),
    GlobalTokenIndex(NameTokenServiceError),
    Wallet(String),
}

impl ListTokensUsecase {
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

    pub fn execute(&self) -> Result<Vec<ListedNameToken>, ListTokensUsecaseError> {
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

        self.blockchain.sync(&mut wallet, &self.name_token_service)?;
        self.repository.save(&mut wallet)?;

        let mut listed = Vec::new();
        for token in wallet.active_tokens() {
            let validity = match token.status {
                ActiveTokenStatus::Pending => TokenValidityStatus::Pending,
                ActiveTokenStatus::Confirmed { .. } => {
                    let global_root = self
                        .name_token_service
                        .get_name_token(token.label.as_bytes())?;
                    if global_root.is_some_and(|root| root.last_outpoint() == token.outpoint) {
                        TokenValidityStatus::Valid
                    } else {
                        TokenValidityStatus::NonRoot
                    }
                }
            };
            listed.push(ListedNameToken { token, validity });
        }
        Ok(listed)
    }
}

impl From<WalletRepositoryError> for ListTokensUsecaseError {
    fn from(error: WalletRepositoryError) -> Self {
        Self::Wallet(error.to_string())
    }
}

impl From<BlockchainError> for ListTokensUsecaseError {
    fn from(error: BlockchainError) -> Self {
        Self::Blockchain(error)
    }
}

impl From<NameTokenServiceError> for ListTokensUsecaseError {
    fn from(error: NameTokenServiceError) -> Self {
        Self::GlobalTokenIndex(error)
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
            Self::Blockchain(error) => write!(formatter, "{error}"),
            Self::GlobalTokenIndex(error) => write!(formatter, "global Name-Token index error: {error}"),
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

    fn in_memory_name_token_service() -> Arc<NameTokenService> {
        Arc::new(
            NameTokenService::new(Box::new(name_token::InMemoryNameTokenRepository::default()))
                .unwrap(),
        )
    }

    #[test]
    fn missing_wallet_network_mismatch_and_corrupted_state_fail_before_any_rpc() {
        let missing_repo = Arc::new(SqliteNameTokenWalletRepository::in_memory().unwrap());
        let blockchain = Arc::new(FakeBlockchain::new());
        let uc = ListTokensUsecase::new(
            Network::Regtest,
            missing_repo,
            Arc::clone(&blockchain) as Arc<dyn BlockchainPort>,
            in_memory_name_token_service(),
        );
        assert_eq!(uc.execute().unwrap_err(), ListTokensUsecaseError::WalletNotFound);
        assert_eq!(blockchain.sync_calls(), 0);

        let regtest_repo = init_wallet(Network::Regtest);
        let mismatch_uc = ListTokensUsecase::new(
            Network::Bitcoin,
            regtest_repo,
            Arc::clone(&blockchain) as Arc<dyn BlockchainPort>,
            in_memory_name_token_service(),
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
            in_memory_name_token_service(),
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
        blockchain.set_sync_hook(|_, _| Err(BlockchainError::Rpc("connection refused".to_owned())));
        let uc = ListTokensUsecase::new(
            Network::Regtest,
            Arc::clone(&repo) as Arc<dyn NameTokenWalletRepository>,
            Arc::clone(&blockchain) as Arc<dyn BlockchainPort>,
            in_memory_name_token_service(),
        );
        assert!(matches!(
            uc.execute().unwrap_err(),
            ListTokensUsecaseError::Blockchain(_)
        ));

        blockchain.set_sync_hook(|_, _| Ok(()));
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
            in_memory_name_token_service(),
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

        blockchain.set_sync_hook(move |wallet, nts| {
            let tip = wallet.latest_checkpoint().block_id();
            let block1 = make_block(tip.hash, 1, vec![tx_tokens.clone()]);
            wallet
                .apply_block_connected_to(&block1, 1, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))?;
            nts.apply_block_connected_to(&block1, 1, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))
        });

        let listed = uc.execute().unwrap();
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].token.label.as_bytes(), b"alice");
        assert_eq!(listed[0].token.nostr_pubkey, Some(alice_pubkey));
        assert_eq!(listed[0].validity, TokenValidityStatus::Valid);
        assert_eq!(
            listed[0].token.status,
            ActiveTokenStatus::Confirmed {
                block_height: 1,
                confirmations: 1
            }
        );
        assert_eq!(listed[1].token.label.as_bytes(), b"nameonly");
        assert_eq!(listed[1].token.nostr_pubkey, None);
        assert_eq!(listed[1].validity, TokenValidityStatus::Valid);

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
        blockchain.set_sync_hook(move |wallet, nts| {
            let tip = wallet.latest_checkpoint().block_id();
            let block2 = make_block(tip.hash, 2, vec![spend_tx.clone()]);
            wallet
                .apply_block_connected_to(&block2, 2, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))?;
            nts.apply_block_connected_to(&block2, 2, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))
        });

        let after_spend = uc.execute().unwrap();
        assert_eq!(after_spend.len(), 1);
        assert_eq!(after_spend[0].token.label.as_bytes(), b"nameonly");
        assert_eq!(after_spend[0].validity, TokenValidityStatus::Valid);
        assert_eq!(
            after_spend[0].token.status,
            ActiveTokenStatus::Confirmed {
                block_height: 1,
                confirmations: 2
            }
        );

        let reloaded = repo.load().unwrap().unwrap();
        assert_eq!(reloaded.active_tokens(), vec![after_spend[0].token.clone()]);
    }

    #[test]
    fn reports_valid_non_root_and_pending_statuses() {
        let repo = init_wallet(Network::Regtest);
        let blockchain = Arc::new(FakeBlockchain::new());
        let uc = ListTokensUsecase::new(
            Network::Regtest,
            Arc::clone(&repo) as Arc<dyn NameTokenWalletRepository>,
            Arc::clone(&blockchain) as Arc<dyn BlockchainPort>,
            in_memory_name_token_service(),
        );

        let mnemonic = Mnemonic::parse(MNEMONIC).unwrap();
        let master = Xpriv::new_master(Network::Regtest, &mnemonic.to_seed("")).unwrap();
        let foreign_script = ScriptBuf::new_p2pkh(&bitcoin::PubkeyHash::from_byte_array([0x55; 20]));

        // Block 1: foreign root for "beta" at blockindex 0, owned duplicate for "beta" at blockindex 1,
        // and owned root for "alpha" at blockindex 2.
        let foreign_beta = Inscription {
            label: NameLabel::try_new(b"beta".to_vec()).unwrap(),
            sections: vec![],
        }
        .to_script_pubkey(&foreign_script)
        .unwrap();
        let owned_beta = Inscription {
            label: NameLabel::try_new(b"beta".to_vec()).unwrap(),
            sections: vec![],
        }
        .to_script_pubkey(&token_p2pkh(Network::Regtest, 0))
        .unwrap();
        let owned_alpha = Inscription {
            label: NameLabel::try_new(b"alpha".to_vec()).unwrap(),
            sections: vec![],
        }
        .to_script_pubkey(&token_p2pkh(Network::Regtest, 1))
        .unwrap();

        let make_tx = |tag: u8, script: ScriptBuf| Transaction {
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
                value: script.minimal_non_dust(),
                script_pubkey: script,
            }],
        };

        let tx_foreign_beta = make_tx(10, foreign_beta);
        let tx_owned_beta = make_tx(11, owned_beta);
        let tx_owned_alpha = make_tx(12, owned_alpha);

        // Also stage a pending local token "gamma" at derivation_index 2.
        let gamma_label = Label::new("gamma").unwrap();
        let gamma_pk = KeyDerivationPolicy::nostr_key(&master, &gamma_label)
            .unwrap()
            .public_key();
        let gamma_script = DnsNostrToken::new(gamma_label, gamma_pk)
            .to_script_pubkey(&token_p2pkh(Network::Regtest, 2))
            .unwrap();
        let tx_pending_gamma = make_tx(13, gamma_script);

        blockchain.set_sync_hook(move |wallet, nts| {
            let tip = wallet.latest_checkpoint().block_id();
            let block1 = make_block(
                tip.hash,
                1,
                vec![
                    tx_foreign_beta.clone(),
                    tx_owned_beta.clone(),
                    tx_owned_alpha.clone(),
                ],
            );
            wallet
                .apply_block_connected_to(&block1, 1, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))?;
            nts.apply_block_connected_to(&block1, 1, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))?;
            let prepared_out = crate::domain::name_token_output::NameTokenOutput {
                outpoint: OutPoint {
                    txid: tx_pending_gamma.compute_txid(),
                    vout: 0,
                },
                txout: tx_pending_gamma.output[0].clone(),
                derivation_index: 2,
                status: crate::domain::name_token_output::TokenOutputStatus::Pending,
            };
            wallet.record_broadcasted_mint(
                crate::domain::dns_nostr_wallet::PreparedMint {
                    transaction: tx_pending_gamma.clone(),
                    token_output: prepared_out,
                },
                1_700_000_001,
            );
            Ok(())
        });

        let listed = uc.execute().unwrap();
        assert_eq!(listed.len(), 3);
        assert_eq!(listed[0].token.label.as_bytes(), b"beta");
        assert_eq!(listed[0].validity, TokenValidityStatus::NonRoot);
        assert_eq!(listed[1].token.label.as_bytes(), b"alpha");
        assert_eq!(listed[1].validity, TokenValidityStatus::Valid);
        assert_eq!(listed[2].token.label.as_bytes(), b"gamma");
        assert_eq!(listed[2].validity, TokenValidityStatus::Pending);
    }
}
