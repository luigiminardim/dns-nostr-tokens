mod lists_empty_pending_confirmed_and_imported_tokens;
mod rejects_uninitialized_wallet_and_unknown_flag;
mod reports_non_root_validity_and_rejects_non_root_publish;
mod tracks_generic_name_only_tokens_and_rejects_mint_and_publish;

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
        "dns_nostr_wallet::token_list::lists_empty_pending_confirmed_and_imported_tokens",
        lists_empty_pending_confirmed_and_imported_tokens::run(wallet_cli, bitcoin_client),
    )?;
    passed += report_step(
        "dns_nostr_wallet::token_list::tracks_generic_name_only_tokens_and_rejects_mint_and_publish",
        tracks_generic_name_only_tokens_and_rejects_mint_and_publish::run(
            wallet_cli,
            bitcoin_client,
        ),
    )?;
    passed += report_step(
        "dns_nostr_wallet::token_list::reports_non_root_validity_and_rejects_non_root_publish",
        reports_non_root_validity_and_rejects_non_root_publish::run(wallet_cli, bitcoin_client),
    )?;
    passed += report_step(
        "dns_nostr_wallet::token_list::rejects_uninitialized_wallet_and_unknown_flag",
        rejects_uninitialized_wallet_and_unknown_flag::run(wallet_cli),
    )?;
    Ok(passed)
}
