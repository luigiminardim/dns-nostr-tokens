mod co_funds_sub_dust_token_and_rejects_insufficient_funds;
mod recovers_from_reorg_and_eviction;
mod revokes_confirmed_token_self_funded_and_trusts_change;
mod revokes_generic_empty_and_max_length_labels_and_rejects_errors;
mod selects_oldest_duplicate_and_blocks_pending_spend_fallthrough;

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
        "dns_nostr_wallet::token_revoke::revokes_confirmed_token_self_funded_and_trusts_change",
        revokes_confirmed_token_self_funded_and_trusts_change::run(wallet_cli, bitcoin_client),
    )?;
    passed += report_step(
        "dns_nostr_wallet::token_revoke::co_funds_sub_dust_token_and_rejects_insufficient_funds",
        co_funds_sub_dust_token_and_rejects_insufficient_funds::run(wallet_cli, bitcoin_client),
    )?;
    passed += report_step(
        "dns_nostr_wallet::token_revoke::revokes_generic_empty_and_max_length_labels_and_rejects_errors",
        revokes_generic_empty_and_max_length_labels_and_rejects_errors::run(
            wallet_cli,
            bitcoin_client,
        ),
    )?;
    passed += report_step(
        "dns_nostr_wallet::token_revoke::selects_oldest_duplicate_and_blocks_pending_spend_fallthrough",
        selects_oldest_duplicate_and_blocks_pending_spend_fallthrough::run(
            wallet_cli,
            bitcoin_client,
        ),
    )?;
    passed += report_step(
        "dns_nostr_wallet::token_revoke::recovers_from_reorg_and_eviction",
        recovers_from_reorg_and_eviction::run(wallet_cli, bitcoin_client),
    )?;
    Ok(passed)
}
