use crate::domain::blockchain_port::{BlockchainError, BlockchainPort};
use crate::domain::dns_nostr_wallet::WalletError;
use crate::domain::name_token_address::NameTokenAddress;
use crate::domain::name_token_wallet_repository::{
    NameTokenWalletRepository, WalletRepositoryError,
};
use bitcoin::Network;
use name_token::NameTokenService;
use std::fmt;
use std::sync::Arc;

/// Use case: sync the wallet with Bitcoin Core, persist sync progress, and return the current
/// unused Name-Token receive address (`name-token:<p2pkh-address>`) without incrementing the index.
pub struct GetTokenAddressUsecase {
    network: Network,
    repository: Arc<dyn NameTokenWalletRepository>,
    blockchain: Arc<dyn BlockchainPort>,
    name_token_service: Arc<NameTokenService>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GetTokenAddressUsecaseError {
    WalletNotFound,
    NetworkMismatch {
        configured: Network,
        stored: Network,
    },
    Blockchain(BlockchainError),
    Wallet(String),
}

impl GetTokenAddressUsecase {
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

    pub fn execute(&self) -> Result<NameTokenAddress, GetTokenAddressUsecaseError> {
        let mut wallet = self
            .repository
            .load()?
            .ok_or(GetTokenAddressUsecaseError::WalletNotFound)?;
        if wallet.network() != self.network {
            return Err(GetTokenAddressUsecaseError::NetworkMismatch {
                configured: self.network,
                stored: wallet.network(),
            });
        }

        self.blockchain.sync(&mut wallet, &self.name_token_service)?;
        self.repository.save(&mut wallet)?;

        Ok(wallet.current_token_address()?)
    }
}

impl From<WalletRepositoryError> for GetTokenAddressUsecaseError {
    fn from(error: WalletRepositoryError) -> Self {
        Self::Wallet(error.to_string())
    }
}

impl From<BlockchainError> for GetTokenAddressUsecaseError {
    fn from(error: BlockchainError) -> Self {
        Self::Blockchain(error)
    }
}

impl From<WalletError> for GetTokenAddressUsecaseError {
    fn from(error: WalletError) -> Self {
        Self::Wallet(error.to_string())
    }
}

impl fmt::Display for GetTokenAddressUsecaseError {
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
            Self::Wallet(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for GetTokenAddressUsecaseError {}

#[cfg(test)]
mod test_get_token_address_usecase {
    use super::*;
    use crate::adapters::sqlite_name_token_wallet_repository::SqliteNameTokenWalletRepository;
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
        Block, CompactTarget, CompressedPublicKey, OutPoint, ScriptBuf, Sequence, Transaction,
        TxIn, TxMerkleNode, TxOut, Txid, Witness,
    };
    use name_token::inscription::Inscription;

    const MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
                            abandon abandon abandon abandon abandon about";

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
    fn returns_same_address_across_repeated_calls_without_incrementing_index() {
        let repo = init_wallet();
        let blockchain = Arc::new(crate::domain::blockchain_port::FakeBlockchain::new());
        let uc = GetTokenAddressUsecase::new(
            Network::Regtest,
            Arc::clone(&repo),
            blockchain,
            in_memory_name_token_service(),
        );

        let first = uc.execute().unwrap();
        let second = uc.execute().unwrap();
        assert_eq!(first, second);
        assert!(first.to_string().starts_with("name-token:m") || first.to_string().starts_with("name-token:n"));
        assert_eq!(repo.load().unwrap().unwrap().next_token_derivation_index(), 0);
    }

    #[test]
    fn advances_address_and_persists_sync_after_confirmed_receive() {
        let repo = init_wallet();
        let blockchain = Arc::new(crate::domain::blockchain_port::FakeBlockchain::new());
        let uc = GetTokenAddressUsecase::new(
            Network::Regtest,
            Arc::clone(&repo),
            Arc::clone(&blockchain) as Arc<dyn BlockchainPort>,
            in_memory_name_token_service(),
        );

        let initial = uc.execute().unwrap();

        let mnemonic = Mnemonic::parse(MNEMONIC).unwrap();
        let master = Xpriv::new_master(Network::Regtest, &mnemonic.to_seed("")).unwrap();
        let key0 = KeyDerivationPolicy::name_token_utxo_key(&master, 0).unwrap();
        let pkh0 = CompressedPublicKey(key0.private_key.public_key(&Secp256k1::new())).pubkey_hash();
        let script = Inscription {
            label: name_token::Label::try_from(b"alice".as_slice()).unwrap(),
            sections: vec![],
        }
        .to_script_pubkey(&ScriptBuf::new_p2pkh(&pkh0))
        .unwrap();
        let receive_tx = Transaction {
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
                value: script.minimal_non_dust(),
                script_pubkey: script,
            }],
        };

        blockchain.set_sync_hook(move |wallet, nts| {
            let tip = wallet.latest_checkpoint().block_id();
            let block1 = Block {
                header: Header {
                    version: BlockVersion::TWO,
                    prev_blockhash: tip.hash,
                    merkle_root: TxMerkleNode::all_zeros(),
                    time: 1_700_000_001,
                    bits: CompactTarget::from_consensus(0x207f_ffff),
                    nonce: 1,
                },
                txdata: vec![receive_tx.clone()],
            };
            wallet
                .apply_block_connected_to(&block1, 1, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))?;
            nts.apply_block_connected_to(&block1, 1, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))
        });

        let after_receive = uc.execute().unwrap();
        assert_ne!(after_receive, initial);
        let reloaded = repo.load().unwrap().unwrap();
        assert_eq!(reloaded.latest_checkpoint().height(), 1);
        assert_eq!(reloaded.next_token_derivation_index(), 1);
    }

    #[test]
    fn returns_wallet_not_found_and_network_mismatch() {
        let empty_repo: Arc<dyn NameTokenWalletRepository> =
            Arc::new(SqliteNameTokenWalletRepository::in_memory().unwrap());
        let blockchain = Arc::new(crate::domain::blockchain_port::FakeBlockchain::new());
        let err = GetTokenAddressUsecase::new(
            Network::Regtest,
            empty_repo,
            Arc::clone(&blockchain) as Arc<dyn BlockchainPort>,
            in_memory_name_token_service(),
        )
        .execute()
        .unwrap_err();
        assert_eq!(err, GetTokenAddressUsecaseError::WalletNotFound);

        let regtest_repo = init_wallet();
        let err = GetTokenAddressUsecase::new(
            Network::Bitcoin,
            regtest_repo,
            Arc::clone(&blockchain) as Arc<dyn BlockchainPort>,
            in_memory_name_token_service(),
        )
        .execute()
        .unwrap_err();
        assert_eq!(
            err,
            GetTokenAddressUsecaseError::NetworkMismatch {
                configured: Network::Bitcoin,
                stored: Network::Regtest,
            }
        );
        assert_eq!(blockchain.sync_calls(), 0);
    }
}
