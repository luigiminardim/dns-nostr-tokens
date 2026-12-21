mod recovers_from_reorg_and_eviction;
mod rejects_invalid_recipient_and_label_inputs;
mod selects_oldest_duplicate_by_first_position;
mod self_transfer_rediscovers_protocol_free_token;
mod transfers_confirmed_token_and_blocks_pending_spend;
mod transfers_generic_empty_and_max_length_labels;
mod transfers_overfunded_token_without_bdk_inputs;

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
        "dns_nostr_wallet::token_send::transfers_confirmed_token_and_blocks_pending_spend",
        transfers_confirmed_token_and_blocks_pending_spend::run(wallet_cli, bitcoin_client),
    )?;
    passed += report_step(
        "dns_nostr_wallet::token_send::transfers_overfunded_token_without_bdk_inputs",
        transfers_overfunded_token_without_bdk_inputs::run(wallet_cli, bitcoin_client),
    )?;
    passed += report_step(
        "dns_nostr_wallet::token_send::transfers_generic_empty_and_max_length_labels",
        transfers_generic_empty_and_max_length_labels::run(wallet_cli, bitcoin_client),
    )?;
    passed += report_step(
        "dns_nostr_wallet::token_send::selects_oldest_duplicate_by_first_position",
        selects_oldest_duplicate_by_first_position::run(wallet_cli, bitcoin_client),
    )?;
    passed += report_step(
        "dns_nostr_wallet::token_send::self_transfer_rediscovers_protocol_free_token",
        self_transfer_rediscovers_protocol_free_token::run(wallet_cli, bitcoin_client),
    )?;
    passed += report_step(
        "dns_nostr_wallet::token_send::recovers_from_reorg_and_eviction",
        recovers_from_reorg_and_eviction::run(wallet_cli, bitcoin_client),
    )?;
    passed += report_step(
        "dns_nostr_wallet::token_send::rejects_invalid_recipient_and_label_inputs",
        rejects_invalid_recipient_and_label_inputs::run(wallet_cli),
    )?;
    Ok(passed)
}
