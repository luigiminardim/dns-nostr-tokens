mod address_e2e;
mod balance_e2e;
mod create_e2e;
mod dns_publish_e2e;
mod import_e2e;
mod send_e2e;
mod token_address_e2e;
mod token_e2e;
mod token_list_e2e;
mod token_revoke_e2e;
mod token_send_e2e;
pub(crate) mod utils;

use crate::utils::{
    config::E2eConfig, regtest_bitcoin::RegtestBitcoinClient, scenario_runner::ScenarioError,
};
use utils::wallet_cli::WalletCli;

pub fn run_all(
    config: &E2eConfig,
    bitcoin_client: &RegtestBitcoinClient,
) -> Result<usize, ScenarioError> {
    let wallet_cli = WalletCli::new(config);
    let mut passed = 0;
    passed += create_e2e::run_all(&wallet_cli)?;
    passed += import_e2e::run_all(&wallet_cli, bitcoin_client)?;
    passed += address_e2e::run_all(&wallet_cli)?;
    passed += balance_e2e::run_all(&wallet_cli, bitcoin_client)?;
    passed += send_e2e::run_all(&wallet_cli, bitcoin_client)?;
    passed += token_e2e::run_all(&wallet_cli, bitcoin_client)?;
    passed += token_address_e2e::run_all(&wallet_cli, bitcoin_client)?;
    passed += token_send_e2e::run_all(&wallet_cli, bitcoin_client)?;
    passed += token_revoke_e2e::run_all(&wallet_cli, bitcoin_client)?;
    passed += token_list_e2e::run_all(&wallet_cli, bitcoin_client)?;
    passed += dns_publish_e2e::run_all(&wallet_cli, bitcoin_client)?;
    Ok(passed)
}
