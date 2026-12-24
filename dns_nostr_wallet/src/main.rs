use clap::Parser;
use dns_nostr_wallet::adapters::cli_controller::{Cli, CliController, WalletUsecases};
use dns_nostr_wallet::adapters::environment_config::EnvironmentConfig;
use dns_nostr_wallet::adapters::nostr_sdk_relay_adapter::NostrSdkRelayAdapter;
use dns_nostr_wallet::adapters::rpc_blockchain_adapter::RpcBlockchainAdapter;
use dns_nostr_wallet::adapters::sqlite_name_token_wallet_repository::SqliteNameTokenWalletRepository;
use dns_nostr_wallet::application::create_wallet_usecase::CreateWalletUsecase;
use dns_nostr_wallet::application::get_balance_usecase::GetBalanceUsecase;
use dns_nostr_wallet::application::get_receive_address_usecase::GetReceiveAddressUsecase;
use dns_nostr_wallet::application::get_token_address_usecase::GetTokenAddressUsecase;
use dns_nostr_wallet::application::import_wallet_usecase::ImportWalletUsecase;
use dns_nostr_wallet::application::list_tokens_usecase::ListTokensUsecase;
use dns_nostr_wallet::application::mint_token_usecase::MintTokenUsecase;
use dns_nostr_wallet::application::publish_dns_usecase::PublishDnsUsecase;
use dns_nostr_wallet::application::revoke_token_usecase::RevokeTokenUsecase;
use dns_nostr_wallet::application::send_bitcoin_usecase::SendBitcoinUsecase;
use dns_nostr_wallet::application::send_token_usecase::SendTokenUsecase;
use dns_nostr_wallet::domain::blockchain_port::BlockchainPort;
use dns_nostr_wallet::domain::name_token_wallet_repository::NameTokenWalletRepository;
use dns_nostr_wallet::domain::nostr_relay_port::NostrRelayPort;
use name_token::{sqlite::SqliteNameTokenRepository, NameTokenService};
use std::process::ExitCode;
use std::sync::Arc;

fn main() -> ExitCode {
    let cli = Cli::parse();
    let config = match EnvironmentConfig::from_environment() {
        Ok(config) => config,
        Err(error) => return fail(error),
    };

    let name_token_repository = match SqliteNameTokenRepository::open(config.name_tokens_db_path()) {
        Ok(repository) => Box::new(repository),
        Err(error) => return fail(error),
    };
    let name_token_service = match NameTokenService::new(name_token_repository) {
        Ok(service) => Arc::new(service),
        Err(error) => return fail(error),
    };

    let repository: Arc<dyn NameTokenWalletRepository> =
        Arc::new(SqliteNameTokenWalletRepository::open(config.db_path()));
    let blockchain: Arc<dyn BlockchainPort> = Arc::new(RpcBlockchainAdapter::new(
        &config.bitcoin_rpc_url,
        &config.bitcoin_rpc_user,
        &config.bitcoin_rpc_password,
    ));
    let nostr_relay: Arc<dyn NostrRelayPort> =
        Arc::new(NostrSdkRelayAdapter::new(config.nostr_relay_url.clone()));

    let controller = CliController::new(WalletUsecases {
        create_wallet: CreateWalletUsecase::new(
            config.network,
            Arc::clone(&repository),
            Arc::clone(&blockchain),
            Arc::clone(&name_token_service),
        ),
        import_wallet: ImportWalletUsecase::new(
            config.network,
            Arc::clone(&repository),
            Arc::clone(&blockchain),
            Arc::clone(&name_token_service),
        ),
        get_receive_address: GetReceiveAddressUsecase::new(
            config.network,
            Arc::clone(&repository),
            Arc::clone(&blockchain),
            Arc::clone(&name_token_service),
        ),
        get_token_address: GetTokenAddressUsecase::new(
            config.network,
            Arc::clone(&repository),
            Arc::clone(&blockchain),
            Arc::clone(&name_token_service),
        ),
        get_balance: GetBalanceUsecase::new(
            config.network,
            Arc::clone(&repository),
            Arc::clone(&blockchain),
            Arc::clone(&name_token_service),
        ),
        send_bitcoin: SendBitcoinUsecase::new(
            config.network,
            Arc::clone(&repository),
            Arc::clone(&blockchain),
            Arc::clone(&name_token_service),
        ),
        mint_token: MintTokenUsecase::new(
            config.network,
            Arc::clone(&repository),
            Arc::clone(&blockchain),
            Arc::clone(&name_token_service),
        ),
        send_token: SendTokenUsecase::new(
            config.network,
            Arc::clone(&repository),
            Arc::clone(&blockchain),
            Arc::clone(&name_token_service),
        ),
        revoke_token: RevokeTokenUsecase::new(
            config.network,
            Arc::clone(&repository),
            Arc::clone(&blockchain),
            Arc::clone(&name_token_service),
        ),
        list_tokens: ListTokensUsecase::new(
            config.network,
            Arc::clone(&repository),
            Arc::clone(&blockchain),
            Arc::clone(&name_token_service),
        ),
        publish_dns: PublishDnsUsecase::new(
            config.network,
            repository,
            blockchain,
            name_token_service,
            nostr_relay,
        ),
    });

    match controller.execute(cli.command, &mut std::io::stdin()) {
        Ok(output) => {
            println!("{output}");
            ExitCode::SUCCESS
        }
        Err(error) => fail(error),
    }
}

fn fail(error: impl std::fmt::Display) -> ExitCode {
    eprintln!("error: {error}");
    ExitCode::FAILURE
}
