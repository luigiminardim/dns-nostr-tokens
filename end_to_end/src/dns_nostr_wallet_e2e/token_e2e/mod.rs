mod mints_sequentially_and_isolates_token_utxos;
mod rejects_globally_registered_label;
mod rejects_insufficient_funds;
mod rejects_invalid_label;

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
        "dns_nostr_wallet::token::mints_sequentially_and_isolates_token_utxos",
        mints_sequentially_and_isolates_token_utxos::run(wallet_cli, bitcoin_client),
    )?;
    passed += report_step(
        "dns_nostr_wallet::token::rejects_invalid_label",
        rejects_invalid_label::run(wallet_cli),
    )?;
    passed += report_step(
        "dns_nostr_wallet::token::rejects_globally_registered_label",
        rejects_globally_registered_label::run(wallet_cli, bitcoin_client),
    )?;
    passed += report_step(
        "dns_nostr_wallet::token::rejects_insufficient_funds",
        rejects_insufficient_funds::run(wallet_cli),
    )?;
    Ok(passed)
}
