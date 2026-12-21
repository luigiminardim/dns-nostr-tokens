mod advances_after_confirmed_receive_and_mint;
mod rejects_uninitialized_wallet_and_unknown_flags;
mod returns_same_address_without_advancing_index;

use super::utils::wallet_cli::WalletCli;
use crate::utils::{
    regtest_bitcoin::RegtestBitcoinClient,
    scenario_runner::{report_step, ScenarioError},
};

pub fn run_all(
    wallet_cli: &WalletCli<'_>,
    bitcoin_client: &RegtestBitcoinClient,
) -> Result<usize, ScenarioError> {
    let mut passed = 0;
    passed += report_step(
        "dns_nostr_wallet::token_address::returns_same_address_without_advancing_index",
        returns_same_address_without_advancing_index::run(wallet_cli),
    )?;
    passed += report_step(
        "dns_nostr_wallet::token_address::advances_after_confirmed_receive_and_mint",
        advances_after_confirmed_receive_and_mint::run(wallet_cli, bitcoin_client),
    )?;
    passed += report_step(
        "dns_nostr_wallet::token_address::rejects_uninitialized_wallet_and_unknown_flags",
        rejects_uninitialized_wallet_and_unknown_flags::run(wallet_cli),
    )?;
    Ok(passed)
}
