use super::super::utils::{temp_wallet_dir::TempWalletDir, wallet_cli::WalletCli};
use crate::dns_nostr_server_e2e::utils::labels::unique_label;
use crate::utils::regtest_bitcoin::RegtestBitcoinClient;
use bitcoin::Amount;
use serde_json::Value;

pub fn run(
    wallet_cli: &WalletCli<'_>,
    bitcoin_client: &RegtestBitcoinClient,
) -> Result<(), String> {
    let wallet_dir = TempWalletDir::new("token_revoke_reorg")?;
    wallet_cli.run_ok(wallet_dir.path(), &["wallet", "create"], None)?;

    let btc_addr = RegtestBitcoinClient::parse_regtest_address(&wallet_cli.run_ok(
        wallet_dir.path(),
        &["wallet", "address"],
        None,
    )?)?;
    bitcoin_client.fund_address(&btc_addr, Amount::from_btc(0.1).unwrap())?;

    let label = unique_label("reorgrev");
    wallet_cli.run_ok(
        wallet_dir.path(),
        &["wallet", "token-mint", label.as_str()],
        None,
    )?;
    bitcoin_client.mine_one_block()?;

    let revoke_txid = wallet_cli.token_revoke(wallet_dir.path(), label.as_str())?;
    let (revoke_block, _) = bitcoin_client.mine_one_block()?;

    // Confirm token is hidden after revocation confirms.
    let after: Value = serde_json::from_str(&wallet_cli.run_ok(
        wallet_dir.path(),
        &["wallet", "token-list"],
        None,
    )?)
    .map_err(|e| format!("json: {e}"))?;
    if after
        .as_array()
        .is_some_and(|arr| arr.iter().any(|item| item["label"] == label.as_str()))
    {
        return Err(format!("expected `{label}` revoked after confirmation: {after}"));
    }

    // Reorg out the revocation block; tx returns to mempool then re-mines cleanly.
    bitcoin_client.invalidate_block(&revoke_block)?;
    bitcoin_client.mine_one_block()?;

    let after_remine: Value = serde_json::from_str(&wallet_cli.run_ok(
        wallet_dir.path(),
        &["wallet", "token-list"],
        None,
    )?)
    .map_err(|e| format!("json: {e}"))?;
    if after_remine
        .as_array()
        .is_some_and(|arr| arr.iter().any(|item| item["label"] == label.as_str()))
    {
        return Err(format!(
            "expected `{label}` revoked after reorg re-mine of {revoke_txid}: {after_remine}"
        ));
    }
    Ok(())
}
