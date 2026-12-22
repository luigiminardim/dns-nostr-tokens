mod auto_updates_multi_section_and_reports_relay_failure;
mod rejects_invalid_inputs_and_unowned_or_pending_tokens;
mod rejects_unreachable_relay;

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
        "dns_nostr_wallet::dns_publish::rejects_invalid_inputs_and_unowned_or_pending_tokens",
        rejects_invalid_inputs_and_unowned_or_pending_tokens::run(wallet_cli, bitcoin_client),
    )?;
    passed += report_step(
        "dns_nostr_wallet::dns_publish::rejects_unreachable_relay",
        rejects_unreachable_relay::run(wallet_cli, bitcoin_client),
    )?;
    passed += report_step(
        "dns_nostr_wallet::dns_publish::auto_updates_multi_section_and_reports_relay_failure",
        auto_updates_multi_section_and_reports_relay_failure::run(wallet_cli, bitcoin_client),
    )?;
    Ok(passed)
}
