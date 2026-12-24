use crate::application::create_wallet_usecase::{CreateWalletUsecase, CreateWalletUsecaseError};
use crate::application::get_balance_usecase::{GetBalanceUsecase, GetBalanceUsecaseError};
use crate::application::get_receive_address_usecase::{
    GetReceiveAddressUsecase, GetReceiveAddressUsecaseError,
};
use crate::application::get_token_address_usecase::{
    GetTokenAddressUsecase, GetTokenAddressUsecaseError,
};
use crate::application::import_wallet_usecase::{ImportWalletUsecase, ImportWalletUsecaseError};
use crate::application::list_tokens_usecase::{ListTokensUsecase, ListTokensUsecaseError};
use crate::application::mint_token_usecase::{MintTokenUsecase, MintTokenUsecaseError};
use crate::application::publish_dns_usecase::{PublishDnsUsecase, PublishDnsUsecaseError};
use crate::application::revoke_token_usecase::{RevokeTokenUsecase, RevokeTokenUsecaseError};
use crate::application::send_bitcoin_usecase::{SendBitcoinUsecase, SendBitcoinUsecaseError};
use crate::application::send_token_usecase::{SendTokenUsecase, SendTokenUsecaseError};
use crate::domain::name_token_output::{ActiveTokenStatus, ListedNameToken, TokenValidityStatus};
use crate::domain::zone_file::MAX_ZONE_FILE_BYTES;
use bitcoin::hex::DisplayHex;
use bitcoin::Denomination;
use clap::{Parser, Subcommand};
use serde::Serialize;
use std::fmt;
use std::fs::File;
use std::io::{self, Read};
use std::path::PathBuf;

/// `dns_nostr_wallet` command line.
#[derive(Debug, Parser)]
#[command(name = "dns_nostr_wallet", about = "DNS-Nostr Wallet")]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum Command {
    /// Manage the wallet seed, addresses, balance, and Bitcoin transfers
    Wallet {
        #[command(subcommand)]
        command: WalletCommand,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum WalletCommand {
    /// Generate a new 12-word BIP39 seed phrase and store it
    Create,
    /// Import an existing BIP39 seed phrase (words as arguments, or from stdin when omitted)
    Import { mnemonic: Vec<String> },
    /// Print the next receive address for the selected network
    Address,
    /// Print the spendable wallet balance in BTC
    Balance,
    /// Send Bitcoin to a recipient address
    Send {
        /// Recipient Bitcoin address
        address: String,
        /// Amount to send in BTC (decimal, up to 8 decimal places)
        amount_btc: String,
    },
    /// Mint a new DNS-Nostr Token for a DNS label.
    /// Rejects labels already globally registered on-chain or pending in this wallet;
    /// concurrent mempool races between wallets resolve via First-is-Root upon confirmation.
    TokenMint {
        /// DNS label to mint (RFC-1034 lowercase ASCII)
        label: String,
    },
    /// Sync with Bitcoin Core and print the current unused Name-Token receive address
    /// (`name-token:<p2pkh-address>`) without incrementing the derivation index
    TokenAddress,
    /// Transfer a confirmed wallet-owned Name-Token to a `name-token:<p2pkh-address>` recipient.
    /// Transferring strips all protocol sections (including the `dns-nostr` binding), even on
    /// self-transfers; recipients can rebind their `dns-nostr` section via `wallet dns-publish`.
    TokenSend {
        /// Recipient Name-Token address (`name-token:<p2pkh-address>`)
        recipient: String,
        /// UTF-8 Name-Token label to transfer (0..=520 bytes)
        label: String,
    },
    /// Permanently revoke the oldest confirmed owned Name-Token for `<label>` (by global
    /// `first_position`). If this wallet owns both a `valid` root token and a `non_root` duplicate
    /// for the same label, the root token is revoked first; if a competing third-party `non_root`
    /// token exists, revoking the root may promote it to global root. Remaining satoshis are
    /// returned to a standard BIP 84 change output (never burned via `OP_RETURN`). Does not delete
    /// Nostr relay events: re-minting the same label in the same wallet later resumes serving
    /// prior relay zone files upon confirmation. Prints only `<txid>`.
    TokenRevoke {
        /// UTF-8 Name-Token label to revoke (0..=520 bytes)
        label: String,
    },
    /// Sync with Bitcoin Core and print active wallet-owned Name-Token UTXOs on the `0x6E616D65` chain as compact JSON,
    /// including each token's global First-is-Root `validity` (`"valid"`, `"non_root"`, or `"pending"`).
    TokenList,
    /// Publish an RFC 1035 DNS zone file to Nostr for the confirmed global valid root Name-Token.
    /// Automatically builds, signs, and broadcasts a fee-paying Bitcoin self-update transaction
    /// when the token's first `dns-nostr` section is missing, malformed, or bound to a different
    /// Nostr public key, preserving all non-`dns-nostr` inscription sections. Outputs compact
    /// single-line JSON `{"nostr_event_id":"<64-hex>","bitcoin_txid":"<64-hex>"|null}`.
    /// When a self-update is broadcast, `dns_nostr_server` serves the updated binding after
    /// 1 Bitcoin confirmation. Nostr kind 1 events have 1-second `created_at` resolution, so two
    /// publishes within the same second may not replace each other.
    DnsPublish {
        /// DNS label to publish records for (RFC-1034 lowercase ASCII)
        label: String,
        /// Path to the RFC 1035 primary zone file to publish
        #[arg(long = "zone-file")]
        zone_file: PathBuf,
    },
}

#[derive(Debug)]
pub enum CliControllerError {
    CreateWallet(CreateWalletUsecaseError),
    ImportWallet(ImportWalletUsecaseError),
    GetReceiveAddress(GetReceiveAddressUsecaseError),
    GetTokenAddress(GetTokenAddressUsecaseError),
    GetBalance(GetBalanceUsecaseError),
    SendBitcoin(SendBitcoinUsecaseError),
    MintToken(MintTokenUsecaseError),
    SendToken(SendTokenUsecaseError),
    RevokeToken(RevokeTokenUsecaseError),
    ListTokens(ListTokensUsecaseError),
    PublishDns(PublishDnsUsecaseError),
    Serialization(String),
    ReadingStdin(io::ErrorKind),
    ReadingZoneFile { path: PathBuf, kind: io::ErrorKind },
    ZoneFileTooLarge { path: PathBuf, max: usize },
    InvalidZoneFileUtf8 { path: PathBuf },
}

/// Application use cases wired into `CliController`.
pub struct WalletUsecases {
    pub create_wallet: CreateWalletUsecase,
    pub import_wallet: ImportWalletUsecase,
    pub get_receive_address: GetReceiveAddressUsecase,
    pub get_token_address: GetTokenAddressUsecase,
    pub get_balance: GetBalanceUsecase,
    pub send_bitcoin: SendBitcoinUsecase,
    pub mint_token: MintTokenUsecase,
    pub send_token: SendTokenUsecase,
    pub revoke_token: RevokeTokenUsecase,
    pub list_tokens: ListTokensUsecase,
    pub publish_dns: PublishDnsUsecase,
}

/// Translates parsed commands into use-case calls and use-case results into output text.
pub struct CliController {
    usecases: WalletUsecases,
}

impl CliController {
    pub fn new(usecases: WalletUsecases) -> Self {
        Self { usecases }
    }

    pub fn execute(
        &self,
        command: Command,
        stdin: &mut dyn Read,
    ) -> Result<String, CliControllerError> {
        match command {
            Command::Wallet { command } => self.execute_wallet_command(command, stdin),
        }
    }

    fn execute_wallet_command(
        &self,
        command: WalletCommand,
        stdin: &mut dyn Read,
    ) -> Result<String, CliControllerError> {
        match command {
            WalletCommand::Create => self.create(),
            WalletCommand::Import { mnemonic } => self.import(mnemonic, stdin),
            WalletCommand::Address => self.address(),
            WalletCommand::Balance => self.balance(),
            WalletCommand::Send {
                address,
                amount_btc,
            } => self.send(&address, &amount_btc),
            WalletCommand::TokenMint { label } => self.mint_token(&label),
            WalletCommand::TokenAddress => self.token_address(),
            WalletCommand::TokenSend { recipient, label } => self.token_send(&recipient, &label),
            WalletCommand::TokenRevoke { label } => self.token_revoke(&label),
            WalletCommand::TokenList => self.token_list(),
            WalletCommand::DnsPublish { label, zone_file } => {
                self.dns_publish(&label, zone_file)
            }
        }
    }

    fn create(&self) -> Result<String, CliControllerError> {
        let mnemonic = self.usecases.create_wallet.execute()?;
        Ok(format!(
            "Wallet created. Write down this seed phrase and keep it safe:\n{mnemonic}"
        ))
    }

    fn import(
        &self,
        words: Vec<String>,
        stdin: &mut dyn Read,
    ) -> Result<String, CliControllerError> {
        let phrase = if words.is_empty() {
            Self::read_all(stdin)?
        } else {
            words.join(" ")
        };
        self.usecases.import_wallet.execute(&phrase)?;
        Ok("Wallet imported.".to_string())
    }

    fn address(&self) -> Result<String, CliControllerError> {
        let info = self.usecases.get_receive_address.execute()?;
        Ok(info.address.to_string())
    }

    fn token_address(&self) -> Result<String, CliControllerError> {
        let address = self.usecases.get_token_address.execute()?;
        Ok(address.to_string())
    }

    fn balance(&self) -> Result<String, CliControllerError> {
        let amount = self.usecases.get_balance.execute()?;
        Ok(amount.to_string_in(Denomination::Bitcoin))
    }

    fn send(&self, address: &str, amount_btc: &str) -> Result<String, CliControllerError> {
        let txid = self.usecases.send_bitcoin.execute(address, amount_btc)?;
        Ok(txid.to_string())
    }

    fn mint_token(&self, label: &str) -> Result<String, CliControllerError> {
        let txid = self.usecases.mint_token.execute(label)?;
        Ok(txid.to_string())
    }

    fn token_send(&self, recipient: &str, label: &str) -> Result<String, CliControllerError> {
        let txid = self.usecases.send_token.execute(recipient, label)?;
        Ok(txid.to_string())
    }

    fn token_revoke(&self, label: &str) -> Result<String, CliControllerError> {
        let txid = self.usecases.revoke_token.execute(label)?;
        Ok(txid.to_string())
    }

    fn token_list(&self) -> Result<String, CliControllerError> {
        let tokens = self.usecases.list_tokens.execute()?;
        let entries: Vec<TokenListEntryDto> =
            tokens.into_iter().map(TokenListEntryDto::from).collect();
        serde_json::to_string(&entries)
            .map_err(|error| CliControllerError::Serialization(error.to_string()))
    }

    fn dns_publish(&self, label: &str, path: PathBuf) -> Result<String, CliControllerError> {
        let file = File::open(&path).map_err(|error| CliControllerError::ReadingZoneFile {
            path: path.clone(),
            kind: error.kind(),
        })?;
        let mut bytes = Vec::new();
        file.take((MAX_ZONE_FILE_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|error| CliControllerError::ReadingZoneFile {
                path: path.clone(),
                kind: error.kind(),
            })?;
        if bytes.len() > MAX_ZONE_FILE_BYTES {
            return Err(CliControllerError::ZoneFileTooLarge {
                path,
                max: MAX_ZONE_FILE_BYTES,
            });
        }
        let raw_zone = String::from_utf8(bytes)
            .map_err(|_| CliControllerError::InvalidZoneFileUtf8 { path })?;
        let result = self.usecases.publish_dns.execute(label, &raw_zone)?;
        let output = DnsPublishOutputDto {
            nostr_event_id: result.nostr_event_id.to_hex(),
            bitcoin_txid: result.bitcoin_txid.map(|txid| txid.to_string()),
        };
        serde_json::to_string(&output)
            .map_err(|error| CliControllerError::Serialization(error.to_string()))
    }

    fn read_all(stdin: &mut dyn Read) -> Result<String, CliControllerError> {
        let mut text = String::new();
        stdin
            .read_to_string(&mut text)
            .map_err(|error| CliControllerError::ReadingStdin(error.kind()))?;
        Ok(text)
    }
}

impl From<CreateWalletUsecaseError> for CliControllerError {
    fn from(error: CreateWalletUsecaseError) -> Self {
        Self::CreateWallet(error)
    }
}

impl From<ImportWalletUsecaseError> for CliControllerError {
    fn from(error: ImportWalletUsecaseError) -> Self {
        Self::ImportWallet(error)
    }
}

impl From<GetReceiveAddressUsecaseError> for CliControllerError {
    fn from(error: GetReceiveAddressUsecaseError) -> Self {
        Self::GetReceiveAddress(error)
    }
}

impl From<GetTokenAddressUsecaseError> for CliControllerError {
    fn from(error: GetTokenAddressUsecaseError) -> Self {
        Self::GetTokenAddress(error)
    }
}

impl From<GetBalanceUsecaseError> for CliControllerError {
    fn from(error: GetBalanceUsecaseError) -> Self {
        Self::GetBalance(error)
    }
}

impl From<SendBitcoinUsecaseError> for CliControllerError {
    fn from(error: SendBitcoinUsecaseError) -> Self {
        Self::SendBitcoin(error)
    }
}

impl From<MintTokenUsecaseError> for CliControllerError {
    fn from(error: MintTokenUsecaseError) -> Self {
        Self::MintToken(error)
    }
}

impl From<SendTokenUsecaseError> for CliControllerError {
    fn from(error: SendTokenUsecaseError) -> Self {
        Self::SendToken(error)
    }
}

impl From<RevokeTokenUsecaseError> for CliControllerError {
    fn from(error: RevokeTokenUsecaseError) -> Self {
        Self::RevokeToken(error)
    }
}

impl From<ListTokensUsecaseError> for CliControllerError {
    fn from(error: ListTokensUsecaseError) -> Self {
        Self::ListTokens(error)
    }
}

impl From<PublishDnsUsecaseError> for CliControllerError {
    fn from(error: PublishDnsUsecaseError) -> Self {
        Self::PublishDns(error)
    }
}

impl fmt::Display for CliControllerError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CreateWallet(error) => write!(formatter, "{error}"),
            Self::ImportWallet(error) => write!(formatter, "{error}"),
            Self::GetReceiveAddress(error) => write!(formatter, "{error}"),
            Self::GetTokenAddress(error) => write!(formatter, "{error}"),
            Self::GetBalance(error) => write!(formatter, "{error}"),
            Self::SendBitcoin(error) => write!(formatter, "{error}"),
            Self::MintToken(error) => write!(formatter, "{error}"),
            Self::SendToken(error) => write!(formatter, "{error}"),
            Self::RevokeToken(error) => write!(formatter, "{error}"),
            Self::ListTokens(error) => write!(formatter, "{error}"),
            Self::PublishDns(error) => write!(formatter, "{error}"),
            Self::Serialization(error) => write!(formatter, "failed to serialize JSON output: {error}"),
            Self::ReadingStdin(kind) => write!(formatter, "could not read stdin: {kind}"),
            Self::ReadingZoneFile { path, kind } => write!(
                formatter,
                "could not read zone file `{}`: {kind}",
                path.display()
            ),
            Self::ZoneFileTooLarge { path, max } => write!(
                formatter,
                "zone file `{}` exceeds maximum allowed size of {max} bytes",
                path.display()
            ),
            Self::InvalidZoneFileUtf8 { path } => write!(
                formatter,
                "zone file `{}` is not valid UTF-8",
                path.display()
            ),
        }
    }
}

impl std::error::Error for CliControllerError {}

#[derive(Serialize)]
struct DnsPublishOutputDto {
    nostr_event_id: String,
    bitcoin_txid: Option<String>,
}

#[derive(Serialize)]
struct TokenListEntryDto {
    label: Option<String>,
    label_hex: String,
    outpoint: String,
    status: &'static str,
    validity: &'static str,
    block_height: Option<u32>,
    confirmations: u32,
    nostr_pubkey: Option<String>,
}

impl From<ListedNameToken> for TokenListEntryDto {
    fn from(entry: ListedNameToken) -> Self {
        let token = entry.token;
        let bytes = token.label.as_bytes();
        let label = std::str::from_utf8(bytes)
            .ok()
            .filter(|s| !s.chars().any(char::is_control))
            .map(str::to_owned);
        let label_hex = bytes.to_lower_hex_string();
        let (status, block_height, confirmations) = match token.status {
            ActiveTokenStatus::Pending => ("pending", None, 0),
            ActiveTokenStatus::Confirmed {
                block_height,
                confirmations,
            } => ("confirmed", Some(block_height), confirmations),
        };
        let validity = match entry.validity {
            TokenValidityStatus::Valid => "valid",
            TokenValidityStatus::NonRoot => "non_root",
            TokenValidityStatus::Pending => "pending",
        };
        Self {
            label,
            label_hex,
            outpoint: token.outpoint.to_string(),
            status,
            validity,
            block_height,
            confirmations,
            nostr_pubkey: token.nostr_pubkey.map(|pk| pk.to_hex()),
        }
    }
}

#[cfg(test)]
mod test_cli_controller {
    use super::*;
    use crate::adapters::sqlite_name_token_wallet_repository::SqliteNameTokenWalletRepository;
    use crate::domain::blockchain_port::{BlockchainError, BlockchainPort, FakeBlockchain};
    use crate::domain::name_token_wallet_repository::NameTokenWalletRepository;
    use crate::domain::nostr_relay_port::{FakeNostrRelay, NostrRelayPort};
    use bitcoin::absolute::LockTime;
    use bitcoin::block::{Header, Version as BlockVersion};
    use bitcoin::hashes::Hash;
    use bitcoin::transaction::Version as TxVersion;
    use bitcoin::{
        Amount, Block, CompactTarget, Network, OutPoint, ScriptBuf, Sequence, Transaction, TxIn,
        TxMerkleNode, TxOut, Txid, Witness,
    };
    use std::sync::Arc;

    const MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
                            abandon abandon abandon abandon abandon about";
    const REGTEST_EXTERNAL_0: &str = "bcrt1q6rz28mcfaxtmd6v789l9rrlrusdprr9pz3cppk";
    const REGTEST_EXTERNAL_1: &str = "bcrt1qd7spv5q28348xl4myc8zmh983w5jx32cs707jh";

    fn in_memory_repository() -> Arc<dyn NameTokenWalletRepository> {
        Arc::new(SqliteNameTokenWalletRepository::in_memory().unwrap())
    }

    fn parse(arguments: &[&str]) -> Result<Command, clap::Error> {
        let program = ["dns_nostr_wallet"];
        Cli::try_parse_from(program.iter().chain(arguments)).map(|cli| cli.command)
    }

    fn wallet_command(command: WalletCommand) -> Command {
        Command::Wallet { command }
    }

    fn controller_with_relay(
        network: Network,
        repository: Arc<dyn NameTokenWalletRepository>,
        blockchain: Arc<dyn BlockchainPort>,
        nostr_relay: Arc<dyn NostrRelayPort>,
    ) -> CliController {
        let name_token_service = std::sync::Arc::new(
            name_token::NameTokenService::new(Box::new(
                name_token::InMemoryNameTokenRepository::default(),
            ))
            .unwrap(),
        );
        CliController::new(WalletUsecases {
            create_wallet: CreateWalletUsecase::new(
                network,
                Arc::clone(&repository),
                Arc::clone(&blockchain),
                Arc::clone(&name_token_service),
            ),
            import_wallet: ImportWalletUsecase::new(
                network,
                Arc::clone(&repository),
                Arc::clone(&blockchain),
                Arc::clone(&name_token_service),
            ),
            get_receive_address: GetReceiveAddressUsecase::new(
                network,
                Arc::clone(&repository),
                Arc::clone(&blockchain),
                Arc::clone(&name_token_service),
            ),
            get_token_address: GetTokenAddressUsecase::new(
                network,
                Arc::clone(&repository),
                Arc::clone(&blockchain),
                Arc::clone(&name_token_service),
            ),
            get_balance: GetBalanceUsecase::new(
                network,
                Arc::clone(&repository),
                Arc::clone(&blockchain),
                Arc::clone(&name_token_service),
            ),
            send_bitcoin: SendBitcoinUsecase::new(
                network,
                Arc::clone(&repository),
                Arc::clone(&blockchain),
                Arc::clone(&name_token_service),
            ),
            mint_token: MintTokenUsecase::new(
                network,
                Arc::clone(&repository),
                Arc::clone(&blockchain),
                Arc::clone(&name_token_service),
            ),
            send_token: SendTokenUsecase::new(
                network,
                Arc::clone(&repository),
                Arc::clone(&blockchain),
                Arc::clone(&name_token_service),
            ),
            revoke_token: RevokeTokenUsecase::new(
                network,
                Arc::clone(&repository),
                Arc::clone(&blockchain),
                Arc::clone(&name_token_service),
            ),
            list_tokens: ListTokensUsecase::new(
                network,
                Arc::clone(&repository),
                Arc::clone(&blockchain),
                Arc::clone(&name_token_service),
            ),
            publish_dns: PublishDnsUsecase::new(
                network,
                repository,
                blockchain,
                name_token_service,
                nostr_relay,
            ),
        })
    }

    fn controller_for(
        network: Network,
        repository: Arc<dyn NameTokenWalletRepository>,
        blockchain: Arc<dyn BlockchainPort>,
    ) -> CliController {
        controller_with_relay(network, repository, blockchain, Arc::new(FakeNostrRelay::new()))
    }

    fn controller(repository: Arc<dyn NameTokenWalletRepository>) -> CliController {
        controller_for(Network::Regtest, repository, Arc::new(FakeBlockchain::new()))
    }

    fn run(
        controller: &CliController,
        command: Command,
        stdin: &str,
    ) -> Result<String, CliControllerError> {
        controller.execute(command, &mut stdin.as_bytes())
    }

    #[test]
    fn parses_all_wallet_subcommands() {
        assert_eq!(
            parse(&["wallet", "create"]).unwrap(),
            wallet_command(WalletCommand::Create)
        );
        assert_eq!(
            parse(&["wallet", "import", "abandon", "about"]).unwrap(),
            wallet_command(WalletCommand::Import {
                mnemonic: vec!["abandon".into(), "about".into()],
            })
        );
        assert_eq!(
            parse(&["wallet", "import"]).unwrap(),
            wallet_command(WalletCommand::Import { mnemonic: vec![] })
        );
        assert_eq!(
            parse(&["wallet", "address"]).unwrap(),
            wallet_command(WalletCommand::Address)
        );
        assert_eq!(
            parse(&["wallet", "balance"]).unwrap(),
            wallet_command(WalletCommand::Balance)
        );
        assert_eq!(
            parse(&["wallet", "send", REGTEST_EXTERNAL_0, "0.25"]).unwrap(),
            wallet_command(WalletCommand::Send {
                address: REGTEST_EXTERNAL_0.into(),
                amount_btc: "0.25".into(),
            })
        );
        assert_eq!(
            parse(&["wallet", "token-mint", "alice"]).unwrap(),
            wallet_command(WalletCommand::TokenMint {
                label: "alice".into(),
            })
        );
        assert_eq!(
            parse(&["wallet", "token-list"]).unwrap(),
            wallet_command(WalletCommand::TokenList)
        );
        assert_eq!(
            parse(&["wallet", "token-address"]).unwrap(),
            wallet_command(WalletCommand::TokenAddress)
        );
        assert_eq!(
            parse(&[
                "wallet",
                "token-send",
                "name-token:mtZEqSJy671ckaEjDptKD6xu6yzRsxcZsH",
                "alice"
            ])
            .unwrap(),
            wallet_command(WalletCommand::TokenSend {
                recipient: "name-token:mtZEqSJy671ckaEjDptKD6xu6yzRsxcZsH".into(),
                label: "alice".into(),
            })
        );
        assert_eq!(
            parse(&["wallet", "token-revoke", "alice"]).unwrap(),
            wallet_command(WalletCommand::TokenRevoke {
                label: "alice".into(),
            })
        );
    }

    #[test]
    fn rejects_unknown_subcommand_or_flag() {
        assert!(parse(&["wallet", "explode"]).is_err());
        assert!(parse(&["wallet", "address", "--index", "0"]).is_err());
        assert!(parse(&["wallet", "send", REGTEST_EXTERNAL_0, "0.25", "--yes"]).is_err());
        assert!(parse(&["wallet", "send", REGTEST_EXTERNAL_0, "0.25", "--fee-rate", "2"]).is_err());
        assert!(parse(&["wallet", "token", "mint", "alice"]).is_err());
        assert!(parse(&["wallet", "token", "list"]).is_err());
        assert!(parse(&["wallet", "token-mint", "alice", "--yes"]).is_err());
        assert!(parse(&["wallet", "token-mint", "alice", "--fee-rate", "2"]).is_err());
        assert!(parse(&["wallet", "token-list", "--json"]).is_err());
        assert!(parse(&["wallet", "token-list", "--all"]).is_err());
        assert!(parse(&["wallet", "token-list", "--offline"]).is_err());
        assert!(parse(&["wallet", "token-list", "extra"]).is_err());
        assert!(parse(&["wallet", "token-address", "--index", "0"]).is_err());
        assert!(parse(&[
            "wallet",
            "token-send",
            "name-token:mtZEqSJy671ckaEjDptKD6xu6yzRsxcZsH",
            "alice",
            "--yes"
        ])
        .is_err());
        assert!(parse(&[
            "wallet",
            "token-send",
            "name-token:mtZEqSJy671ckaEjDptKD6xu6yzRsxcZsH",
            "alice",
            "--dry-run"
        ])
        .is_err());
        assert!(parse(&["wallet", "token-revoke", "alice", "--yes"]).is_err());
        assert!(parse(&["wallet", "token-revoke", "alice", "--force"]).is_err());
        assert!(parse(&["wallet", "token-revoke", "alice", "--dry-run"]).is_err());
        assert!(parse(&["nonsense"]).is_err());
    }

    #[test]
    fn create_prints_a_12_word_seed_phrase() {
        let repository = in_memory_repository();
        let output = run(
            &controller(Arc::clone(&repository)),
            wallet_command(WalletCommand::Create),
            "",
        )
        .unwrap();
        let phrase = output.lines().last().unwrap();
        assert_eq!(phrase.split(' ').count(), 12);

        let wallet = repository.load().unwrap();
        assert!(wallet.is_some());
    }

    #[test]
    fn second_create_fails() {
        let repository = in_memory_repository();
        let ctrl = controller(repository);
        run(&ctrl, wallet_command(WalletCommand::Create), "").unwrap();
        let result = run(&ctrl, wallet_command(WalletCommand::Create), "");
        assert!(matches!(
            result,
            Err(CliControllerError::CreateWallet(
                CreateWalletUsecaseError::WalletAlreadyExists
            ))
        ));
    }

    #[test]
    fn import_from_words_then_address_auto_advances() {
        let repository = in_memory_repository();
        let ctrl = controller(repository);
        let words = MNEMONIC.split_whitespace().map(String::from).collect();
        run(
            &ctrl,
            wallet_command(WalletCommand::Import { mnemonic: words }),
            "",
        )
        .unwrap();

        let addr0 = run(&ctrl, wallet_command(WalletCommand::Address), "").unwrap();
        assert_eq!(addr0, REGTEST_EXTERNAL_0);

        let addr1 = run(&ctrl, wallet_command(WalletCommand::Address), "").unwrap();
        assert_eq!(addr1, REGTEST_EXTERNAL_1);

        let addr2 = run(&ctrl, wallet_command(WalletCommand::Address), "").unwrap();
        assert_ne!(addr2, addr0);
        assert_ne!(addr2, addr1);
    }

    #[test]
    fn address_uses_testnet_and_mainnet_prefixes() {
        for (network, prefix) in [(Network::Testnet, "tb1q"), (Network::Bitcoin, "bc1q")] {
            let repo = in_memory_repository();
            let ctrl = controller_for(network, repo, Arc::new(FakeBlockchain::new()));
            let import = wallet_command(WalletCommand::Import { mnemonic: vec![] });
            run(&ctrl, import, MNEMONIC).unwrap();
            let address = run(&ctrl, wallet_command(WalletCommand::Address), "").unwrap();
            assert!(address.starts_with(prefix), "got {address}");
        }
    }

    #[test]
    fn import_reads_stdin_when_no_words_are_given() {
        let repository = in_memory_repository();
        let ctrl = controller(Arc::clone(&repository));
        let import = wallet_command(WalletCommand::Import { mnemonic: vec![] });
        run(&ctrl, import, MNEMONIC).unwrap();

        assert!(repository.load().unwrap().is_some());
    }

    #[test]
    fn invalid_import_fails_without_echoing_the_phrase() {
        let repository = in_memory_repository();
        let import = wallet_command(WalletCommand::Import {
            mnemonic: vec!["zebra".into(), "zebra".into()],
        });
        let error = run(&controller(Arc::clone(&repository)), import, "").unwrap_err();
        assert!(!error.to_string().contains("zebra"), "{error}");

        assert!(repository.load().unwrap().is_none());
    }

    #[test]
    fn address_fails_without_wallet() {
        let repository = in_memory_repository();
        let result = run(
            &controller(repository),
            wallet_command(WalletCommand::Address),
            "",
        );
        assert!(matches!(
            result,
            Err(CliControllerError::GetReceiveAddress(
                GetReceiveAddressUsecaseError::WalletNotFound
            ))
        ));
    }

    #[test]
    fn balance_and_send_format_bare_btc_and_txid() {
        let repository = in_memory_repository();
        let blockchain = Arc::new(FakeBlockchain::new());
        let ctrl = controller_for(
            Network::Regtest,
            Arc::clone(&repository),
            Arc::clone(&blockchain) as Arc<dyn BlockchainPort>,
        );

        run(
            &ctrl,
            wallet_command(WalletCommand::Import { mnemonic: vec![] }),
            MNEMONIC,
        )
        .unwrap();
        assert_eq!(
            run(&ctrl, wallet_command(WalletCommand::Balance), "").unwrap(),
            "0"
        );

        // Fund wallet during next sync.
        blockchain.set_sync_hook(|wallet, _| {
            let addr = wallet.reveal_next_bitcoin_address().address;
            let genesis = wallet.latest_checkpoint().block_id();
            let fund_tx = Transaction {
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
                    value: Amount::from_btc(1.5).unwrap(),
                    script_pubkey: addr.script_pubkey(),
                }],
            };
            let block1 = Block {
                header: Header {
                    version: BlockVersion::TWO,
                    prev_blockhash: genesis.hash,
                    merkle_root: TxMerkleNode::all_zeros(),
                    time: 1_700_000_001,
                    bits: CompactTarget::from_consensus(0x207f_ffff),
                    nonce: 1,
                },
                txdata: vec![fund_tx],
            };
            wallet
                .apply_block_connected_to(&block1, 1, genesis)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))
        });
        assert_eq!(
            run(&ctrl, wallet_command(WalletCommand::Balance), "").unwrap(),
            "1.5"
        );

        // Clear sync hook and send 0.25 BTC.
        blockchain.set_sync_hook(|_, _| Ok(()));
        let txid = run(
            &ctrl,
            wallet_command(WalletCommand::Send {
                address: REGTEST_EXTERNAL_1.into(),
                amount_btc: "0.25".into(),
            }),
            "",
        )
        .unwrap();
        assert_eq!(txid.len(), 64);
        assert!(txid.chars().all(|c| c.is_ascii_hexdigit()), "{txid}");
    }

    #[test]
    fn address_output_never_contains_seed_words() {
        let repository = in_memory_repository();
        let ctrl = controller(repository);
        let import = wallet_command(WalletCommand::Import {
            mnemonic: MNEMONIC.split(' ').map(String::from).collect(),
        });
        let imported = run(&ctrl, import, "").unwrap();
        let address = run(&ctrl, wallet_command(WalletCommand::Address), "").unwrap();
        for output in [imported, address] {
            assert!(!output.contains("abandon"), "{output}");
        }
    }

    #[test]
    fn token_mint_formats_bare_txid_and_propagates_errors() {
        let repository = in_memory_repository();
        let blockchain = Arc::new(FakeBlockchain::new());
        let ctrl = controller_for(
            Network::Regtest,
            Arc::clone(&repository),
            Arc::clone(&blockchain) as Arc<dyn BlockchainPort>,
        );

        let invalid_err = run(
            &ctrl,
            wallet_command(WalletCommand::TokenMint {
                label: "Bad_Label".into(),
            }),
            "",
        )
        .unwrap_err();
        assert!(matches!(
            invalid_err,
            CliControllerError::MintToken(MintTokenUsecaseError::InvalidLabel(_))
        ));

        run(
            &ctrl,
            wallet_command(WalletCommand::Import { mnemonic: vec![] }),
            MNEMONIC,
        )
        .unwrap();

        blockchain.set_sync_hook(|wallet, _| {
            let addr = wallet.reveal_next_bitcoin_address().address;
            let genesis = wallet.latest_checkpoint().block_id();
            let fund_tx = Transaction {
                version: TxVersion::TWO,
                lock_time: LockTime::ZERO,
                input: vec![TxIn {
                    previous_output: OutPoint {
                        txid: Txid::from_byte_array([0x88; 32]),
                        vout: 0,
                    },
                    script_sig: ScriptBuf::new(),
                    sequence: Sequence::MAX,
                    witness: Witness::new(),
                }],
                output: vec![TxOut {
                    value: Amount::from_btc(1.0).unwrap(),
                    script_pubkey: addr.script_pubkey(),
                }],
            };
            let block1 = Block {
                header: Header {
                    version: BlockVersion::TWO,
                    prev_blockhash: genesis.hash,
                    merkle_root: TxMerkleNode::all_zeros(),
                    time: 1_700_000_001,
                    bits: CompactTarget::from_consensus(0x207f_ffff),
                    nonce: 1,
                },
                txdata: vec![fund_tx],
            };
            wallet
                .apply_block_connected_to(&block1, 1, genesis)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))
        });
        assert_eq!(
            run(&ctrl, wallet_command(WalletCommand::Balance), "").unwrap(),
            "1"
        );
        blockchain.set_sync_hook(|_, _| Ok(()));

        let txid = run(
            &ctrl,
            wallet_command(WalletCommand::TokenMint {
                label: "alice".into(),
            }),
            "",
        )
        .unwrap();
        assert_eq!(txid.len(), 64);
        assert!(txid.chars().all(|c| c.is_ascii_hexdigit()), "{txid}");
    }

    #[test]
    fn parses_wallet_dns_publish_args() {
        assert_eq!(
            parse(&["wallet", "dns-publish", "alice", "--zone-file", "zone.txt"]).unwrap(),
            wallet_command(WalletCommand::DnsPublish {
                label: "alice".into(),
                zone_file: PathBuf::from("zone.txt"),
            })
        );
    }

    #[test]
    fn rejects_missing_zone_file_flag_and_unknown_flags() {
        assert!(parse(&["wallet", "dns-publish", "alice"]).is_err());
        assert!(parse(&["wallet", "dns-publish", "alice", "--zone-file", "z.txt", "--relay", "ws://x"]).is_err());
    }

    #[test]
    fn rejects_missing_oversized_and_non_utf8_zone_files() {
        let ctrl = controller(in_memory_repository());

        let missing = std::env::temp_dir().join("dns_nostr_nonexistent_zone_file_12345.zone");
        let err = run(
            &ctrl,
            wallet_command(WalletCommand::DnsPublish {
                label: "alice".into(),
                zone_file: missing,
            }),
            "",
        )
        .unwrap_err();
        assert!(matches!(err, CliControllerError::ReadingZoneFile { .. }));

        let oversized = std::env::temp_dir().join(format!(
            "dns_nostr_oversized_{}.zone",
            std::process::id()
        ));
        std::fs::write(&oversized, vec![b'a'; MAX_ZONE_FILE_BYTES + 1]).unwrap();
        let err = run(
            &ctrl,
            wallet_command(WalletCommand::DnsPublish {
                label: "alice".into(),
                zone_file: oversized.clone(),
            }),
            "",
        )
        .unwrap_err();
        let _ = std::fs::remove_file(&oversized);
        assert!(matches!(err, CliControllerError::ZoneFileTooLarge { .. }));

        let bad_utf8 = std::env::temp_dir().join(format!(
            "dns_nostr_bad_utf8_{}.zone",
            std::process::id()
        ));
        std::fs::write(&bad_utf8, [0xFFu8, 0xFE, 0xFD]).unwrap();
        let err = run(
            &ctrl,
            wallet_command(WalletCommand::DnsPublish {
                label: "alice".into(),
                zone_file: bad_utf8.clone(),
            }),
            "",
        )
        .unwrap_err();
        let _ = std::fs::remove_file(&bad_utf8);
        assert!(matches!(err, CliControllerError::InvalidZoneFileUtf8 { .. }));
    }

    #[test]
    fn dns_publish_prints_compact_json_for_fast_path_and_auto_update() {
        let repository = in_memory_repository();
        let blockchain = Arc::new(FakeBlockchain::new());
        let relay = Arc::new(FakeNostrRelay::new());
        let ctrl = controller_with_relay(
            Network::Regtest,
            Arc::clone(&repository),
            Arc::clone(&blockchain) as Arc<dyn BlockchainPort>,
            Arc::clone(&relay) as Arc<dyn NostrRelayPort>,
        );

        run(
            &ctrl,
            wallet_command(WalletCommand::Import { mnemonic: vec![] }),
            MNEMONIC,
        )
        .unwrap();

        // Fund, mint, and confirm alice in block 2 (fast path).
        blockchain.set_sync_hook(|wallet, _| {
            let addr = wallet.reveal_next_bitcoin_address().address;
            let genesis = wallet.latest_checkpoint().block_id();
            let fund_tx = Transaction {
                version: TxVersion::TWO,
                lock_time: LockTime::ZERO,
                input: vec![TxIn {
                    previous_output: OutPoint {
                        txid: Txid::from_byte_array([0x99; 32]),
                        vout: 0,
                    },
                    script_sig: ScriptBuf::new(),
                    sequence: Sequence::MAX,
                    witness: Witness::new(),
                }],
                output: vec![TxOut {
                    value: Amount::from_btc(1.0).unwrap(),
                    script_pubkey: addr.script_pubkey(),
                }],
            };
            let block1 = Block {
                header: Header {
                    version: BlockVersion::TWO,
                    prev_blockhash: genesis.hash,
                    merkle_root: TxMerkleNode::all_zeros(),
                    time: 1_700_000_001,
                    bits: CompactTarget::from_consensus(0x207f_ffff),
                    nonce: 1,
                },
                txdata: vec![fund_tx],
            };
            wallet
                .apply_block_connected_to(&block1, 1, genesis)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))
        });
        run(&ctrl, wallet_command(WalletCommand::Balance), "").unwrap();
        blockchain.set_sync_hook(|_, _| Ok(()));
        run(
            &ctrl,
            wallet_command(WalletCommand::TokenMint {
                label: "alice".into(),
            }),
            "",
        )
        .unwrap();
        let mint_tx = blockchain.broadcasted_txs()[0].clone();
        blockchain.set_sync_hook(move |wallet, name_token_service| {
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
            name_token_service
                .apply_block_connected_to(&block2, 2, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))
        });

        let zone_path = std::env::temp_dir().join(format!(
            "dns_nostr_valid_zone_{}.zone",
            std::process::id()
        ));
        std::fs::write(
            &zone_path,
            "@ IN SOA . admin.example.com. 1 3600 600 86400 300\ntext IN TXT \"ok\"\n",
        )
        .unwrap();

        let fast_output = run(
            &ctrl,
            wallet_command(WalletCommand::DnsPublish {
                label: "alice".into(),
                zone_file: zone_path.clone(),
            }),
            "",
        )
        .unwrap();
        assert!(!fast_output.contains('\n'));
        let fast_json: serde_json::Value = serde_json::from_str(&fast_output).unwrap();
        let event_id = fast_json["nostr_event_id"].as_str().unwrap();
        assert_eq!(event_id.len(), 64);
        assert!(event_id.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')));
        assert_eq!(fast_json["bitcoin_txid"], serde_json::Value::Null);
        assert_eq!(relay.published_events().len(), 1);
        assert_eq!(relay.published_events()[0].id.to_hex(), event_id);

        // Add a confirmed name-only token for `bob` to exercise auto-update JSON output.
        let bob_ins = name_token::inscription::Inscription {
            label: name_token::label::Label::try_new(b"bob".to_vec()).unwrap(),
            sections: vec![],
        };
        let mnemonic = bip39::Mnemonic::parse(MNEMONIC).unwrap();
        let master =
            bitcoin::bip32::Xpriv::new_master(Network::Regtest, &mnemonic.to_seed("")).unwrap();
        let bob_key =
            crate::domain::key_derivation_policy::KeyDerivationPolicy::name_token_utxo_key(
                &master, 1,
            )
            .unwrap();
        let bob_p2pkh = ScriptBuf::new_p2pkh(
            &bitcoin::CompressedPublicKey(
                bob_key.private_key.public_key(&bitcoin::secp256k1::Secp256k1::new()),
            )
            .pubkey_hash(),
        );
        let bob_script = bob_ins.to_script_pubkey(&bob_p2pkh).unwrap();
        let bob_tx = Transaction {
            version: TxVersion::TWO,
            lock_time: LockTime::ZERO,
            input: vec![TxIn {
                previous_output: OutPoint {
                    txid: Txid::from_byte_array([0xAA; 32]),
                    vout: 0,
                },
                script_sig: ScriptBuf::new(),
                sequence: Sequence::MAX,
                witness: Witness::new(),
            }],
            output: vec![TxOut {
                value: bob_script.minimal_non_dust(),
                script_pubkey: bob_script,
            }],
        };
        blockchain.set_sync_hook(move |wallet, name_token_service| {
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
                txdata: vec![bob_tx.clone()],
            };
            wallet
                .apply_block_connected_to(&block3, 3, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))?;
            name_token_service
                .apply_block_connected_to(&block3, 3, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))
        });

        let update_output = run(
            &ctrl,
            wallet_command(WalletCommand::DnsPublish {
                label: "bob".into(),
                zone_file: zone_path.clone(),
            }),
            "",
        )
        .unwrap();
        let _ = std::fs::remove_file(&zone_path);

        assert!(!update_output.contains('\n'));
        let update_json: serde_json::Value = serde_json::from_str(&update_output).unwrap();
        let update_event_id = update_json["nostr_event_id"].as_str().unwrap();
        let update_txid = update_json["bitcoin_txid"].as_str().unwrap();
        assert_eq!(update_event_id.len(), 64);
        assert!(update_event_id
            .chars()
            .all(|c| matches!(c, '0'..='9' | 'a'..='f')));
        assert_eq!(update_txid.len(), 64);
        assert!(update_txid
            .chars()
            .all(|c| matches!(c, '0'..='9' | 'a'..='f')));
        assert_eq!(relay.published_events().len(), 2);
        assert_eq!(relay.published_events()[1].id.to_hex(), update_event_id);
        assert_eq!(
            blockchain.broadcasted_txs()[1].compute_txid().to_string(),
            update_txid
        );
    }

    #[test]
    fn token_list_returns_empty_json_array_and_propagates_missing_or_mismatched_wallet() {
        let missing_repo = in_memory_repository();
        let ctrl_missing = controller(missing_repo);
        assert!(matches!(
            run(&ctrl_missing, wallet_command(WalletCommand::TokenList), ""),
            Err(CliControllerError::ListTokens(
                ListTokensUsecaseError::WalletNotFound
            ))
        ));

        let repo = in_memory_repository();
        let ctrl_regtest = controller(Arc::clone(&repo));
        run(&ctrl_regtest, wallet_command(WalletCommand::Create), "").unwrap();
        assert_eq!(
            run(&ctrl_regtest, wallet_command(WalletCommand::TokenList), "").unwrap(),
            "[]"
        );

        let ctrl_mainnet = controller_for(
            Network::Bitcoin,
            repo,
            Arc::new(FakeBlockchain::new()),
        );
        assert!(matches!(
            run(&ctrl_mainnet, wallet_command(WalletCommand::TokenList), ""),
            Err(CliControllerError::ListTokens(
                ListTokensUsecaseError::NetworkMismatch { .. }
            ))
        ));
    }

    #[test]
    fn token_list_serializes_mixed_tokens_as_single_line_seven_key_json() {
        use crate::domain::key_derivation_policy::KeyDerivationPolicy;
        use bitcoin::bip32::Xpriv;
        use bitcoin::secp256k1::Secp256k1;
        use bitcoin::CompressedPublicKey;
        use dns_nostr_token::dns_nostr_token::DnsNostrToken;
        use dns_nostr_token::label::Label as DnsLabel;
        use name_token::inscription::{Inscription, InscriptionSection};
        use name_token::label::Label as NameLabel;
        use name_token::script_push::ScriptPush;

        let repo = in_memory_repository();
        let blockchain = Arc::new(FakeBlockchain::new());
        let ctrl = controller_for(
            Network::Regtest,
            Arc::clone(&repo),
            Arc::clone(&blockchain) as Arc<dyn BlockchainPort>,
        );
        let words: Vec<String> = MNEMONIC.split_whitespace().map(String::from).collect();
        run(&ctrl, wallet_command(WalletCommand::Import { mnemonic: words }), "").unwrap();

        let mnemonic = bip39::Mnemonic::parse(MNEMONIC).unwrap();
        let master = Xpriv::new_master(Network::Regtest, &mnemonic.to_seed("")).unwrap();
        let secp = Secp256k1::new();
        let p2pkh = |idx: u32| -> ScriptBuf {
            let key = KeyDerivationPolicy::name_token_utxo_key(&master, idx).unwrap();
            let pk = CompressedPublicKey(key.to_priv().public_key(&secp).inner);
            ScriptBuf::new_p2pkh(&pk.pubkey_hash())
        };

        let alice_label = DnsLabel::new("alice").unwrap();
        let alice_pk = KeyDerivationPolicy::nostr_key(&master, &alice_label)
            .unwrap()
            .public_key();
        let s_alice = DnsNostrToken::new(alice_label, alice_pk)
            .to_script_pubkey(&p2pkh(0))
            .unwrap();
        let s_name_only = Inscription {
            label: NameLabel::try_new(b"nameonly".to_vec()).unwrap(),
            sections: vec![],
        }
        .to_script_pubkey(&p2pkh(1))
        .unwrap();
        let s_non_dns = Inscription {
            label: NameLabel::try_new(b"UPPER".to_vec()).unwrap(),
            sections: vec![InscriptionSection::new(
                ScriptPush::try_from_bytes(b"dns-nostr".to_vec()).unwrap(),
                vec![ScriptPush::try_from_bytes(alice_pk.to_bytes().to_vec()).unwrap()],
            )],
        }
        .to_script_pubkey(&p2pkh(2))
        .unwrap();
        let s_non_utf8 = Inscription {
            label: NameLabel::try_new(vec![0xFF, 0xFE]).unwrap(),
            sections: vec![],
        }
        .to_script_pubkey(&p2pkh(3))
        .unwrap();
        let s_ctrl_nl = Inscription {
            label: NameLabel::try_new(b"bad\nlabel".to_vec()).unwrap(),
            sections: vec![],
        }
        .to_script_pubkey(&p2pkh(4))
        .unwrap();
        let s_ctrl_esc = Inscription {
            label: NameLabel::try_new(b"esc\x1b[31m".to_vec()).unwrap(),
            sections: vec![],
        }
        .to_script_pubkey(&p2pkh(5))
        .unwrap();
        let s_ctrl_c1 = Inscription {
            label: NameLabel::try_new("c1\u{0085}x".as_bytes().to_vec()).unwrap(),
            sections: vec![],
        }
        .to_script_pubkey(&p2pkh(6))
        .unwrap();
        let s_empty = Inscription {
            label: NameLabel::try_new(vec![]).unwrap(),
            sections: vec![],
        }
        .to_script_pubkey(&p2pkh(7))
        .unwrap();
        let s_hex_prefix = Inscription {
            label: NameLabel::try_new(b"0xdeadbeef".to_vec()).unwrap(),
            sections: vec![],
        }
        .to_script_pubkey(&p2pkh(8))
        .unwrap();

        let tx_confirmed = Transaction {
            version: TxVersion::TWO,
            lock_time: LockTime::ZERO,
            input: vec![TxIn {
                previous_output: OutPoint {
                    txid: Txid::from_byte_array([9; 32]),
                    vout: 0,
                },
                script_sig: ScriptBuf::new(),
                sequence: Sequence::MAX,
                witness: Witness::new(),
            }],
            output: [
                s_alice,
                s_name_only,
                s_non_dns,
                s_non_utf8,
                s_ctrl_nl,
                s_ctrl_esc,
                s_ctrl_c1,
                s_empty,
                s_hex_prefix,
            ]
            .into_iter()
            .map(|script_pubkey| TxOut {
                value: script_pubkey.minimal_non_dust(),
                script_pubkey,
            })
            .collect(),
        };

        blockchain.set_sync_hook(move |wallet, name_token_service| {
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
                txdata: vec![tx_confirmed.clone()],
            };
            wallet
                .apply_block_connected_to(&block1, 1, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))?;
            name_token_service
                .apply_block_connected_to(&block1, 1, tip)
                .map_err(|error| BlockchainError::ChainUpdate(error.to_string()))
        });

        let json_line = run(&ctrl, wallet_command(WalletCommand::TokenList), "").unwrap();
        assert!(!json_line.contains('\n'));
        assert!(!json_line.contains('\r'));

        let parsed: serde_json::Value = serde_json::from_str(&json_line).unwrap();
        let items = parsed.as_array().unwrap();
        assert_eq!(items.len(), 9);
        for item in items {
            let obj = item.as_object().unwrap();
            assert_eq!(obj.len(), 8);
            assert!(!obj.contains_key("derivation_index"));
            for key in [
                "label",
                "label_hex",
                "outpoint",
                "status",
                "validity",
                "block_height",
                "confirmations",
                "nostr_pubkey",
            ] {
                assert!(obj.contains_key(key), "missing key {key}");
            }
        }

        assert_eq!(items[0]["label"], "alice");
        assert_eq!(items[0]["label_hex"], "616c696365");
        assert_eq!(items[0]["status"], "confirmed");
        assert_eq!(items[0]["block_height"], 1);
        assert_eq!(items[0]["confirmations"], 1);
        assert_eq!(items[0]["nostr_pubkey"], alice_pk.to_hex());

        assert_eq!(items[1]["label"], "nameonly");
        assert_eq!(items[1]["nostr_pubkey"], serde_json::Value::Null);

        assert_eq!(items[2]["label"], "UPPER");
        assert_eq!(items[2]["nostr_pubkey"], serde_json::Value::Null);

        assert_eq!(items[3]["label"], serde_json::Value::Null);
        assert_eq!(items[3]["label_hex"], "fffe");

        assert_eq!(items[4]["label"], serde_json::Value::Null);
        assert_eq!(items[5]["label"], serde_json::Value::Null);
        assert_eq!(items[6]["label"], serde_json::Value::Null);

        assert_eq!(items[7]["label"], "");
        assert_eq!(items[7]["label_hex"], "");

        assert_eq!(items[8]["label"], "0xdeadbeef");
        assert_eq!(items[8]["label_hex"], "30786465616462656566");
    }

    #[test]
    fn token_address_and_token_send_format_outputs_and_propagate_errors() {
        let repository = in_memory_repository();
        let blockchain = Arc::new(FakeBlockchain::new());
        let ctrl = controller_for(
            Network::Regtest,
            Arc::clone(&repository),
            Arc::clone(&blockchain) as Arc<dyn BlockchainPort>,
        );

        let err = run(&ctrl, wallet_command(WalletCommand::TokenAddress), "").unwrap_err();
        assert!(matches!(
            err,
            CliControllerError::GetTokenAddress(GetTokenAddressUsecaseError::WalletNotFound)
        ));

        let send_err = run(
            &ctrl,
            wallet_command(WalletCommand::TokenSend {
                recipient: "bcrt1qinvalid".into(),
                label: "alice".into(),
            }),
            "",
        )
        .unwrap_err();
        assert!(matches!(
            send_err,
            CliControllerError::SendToken(SendTokenUsecaseError::InvalidRecipient(_))
        ));

        run(
            &ctrl,
            wallet_command(WalletCommand::Import { mnemonic: vec![] }),
            MNEMONIC,
        )
        .unwrap();

        let token_addr = run(&ctrl, wallet_command(WalletCommand::TokenAddress), "").unwrap();
        assert!(token_addr.starts_with("name-token:"), "{token_addr}");
        let token_addr_2 = run(&ctrl, wallet_command(WalletCommand::TokenAddress), "").unwrap();
        assert_eq!(token_addr, token_addr_2);
    }

    #[test]
    fn token_revoke_help_documents_semantics_and_propagates_errors() {
        use clap::CommandFactory;
        let mut cmd = Cli::command();
        let wallet_cmd = cmd.find_subcommand_mut("wallet").unwrap();
        let revoke_cmd = wallet_cmd.find_subcommand_mut("token-revoke").unwrap();
        let help = revoke_cmd.render_long_help().to_string();
        assert!(help.contains("first_position"), "{help}");
        assert!(help.contains("OP_RETURN"), "{help}");
        assert!(help.contains("Nostr"), "{help}");

        let repository = in_memory_repository();
        let ctrl = controller(repository);
        let err = run(
            &ctrl,
            wallet_command(WalletCommand::TokenRevoke {
                label: "a".repeat(521),
            }),
            "",
        )
        .unwrap_err();
        assert!(matches!(
            err,
            CliControllerError::RevokeToken(RevokeTokenUsecaseError::InvalidLabel(_))
        ));

        let err_missing = run(
            &ctrl,
            wallet_command(WalletCommand::TokenRevoke {
                label: "alice".into(),
            }),
            "",
        )
        .unwrap_err();
        assert!(matches!(
            err_missing,
            CliControllerError::RevokeToken(RevokeTokenUsecaseError::WalletNotFound)
        ));
    }
}
