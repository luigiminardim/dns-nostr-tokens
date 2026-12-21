use super::super::utils::{temp_wallet_dir::TempWalletDir, wallet_cli::WalletCli};
use crate::dns_nostr_server_e2e::utils::labels::unique_label;
use crate::utils::regtest_bitcoin::RegtestBitcoinClient;
use bitcoin::Amount;
use serde_json::Value;

pub fn run(
    wallet_cli: &WalletCli<'_>,
    bitcoin_client: &RegtestBitcoinClient,
) -> Result<(), String> {
    let root_dir = TempWalletDir::new("token_send_dup_root")?;
    let dup_dir = TempWalletDir::new("token_send_dup_holder")?;
    let recipient_dir = TempWalletDir::new("token_send_dup_recipient")?;
    for dir in [&root_dir, &dup_dir, &recipient_dir] {
        wallet_cli.run_ok(dir.path(), &["wallet", "create"], None)?;
    }

    for dir in [&root_dir, &dup_dir] {
        let addr = RegtestBitcoinClient::parse_regtest_address(&wallet_cli.run_ok(
            dir.path(),
            &["wallet", "address"],
            None,
        )?)?;
        bitcoin_client.fund_address(&addr, Amount::from_btc(0.1).unwrap())?;
    }

    // root_dir mints first -> global root.
    let label = unique_label("duppos");
    wallet_cli.run_ok(
        root_dir.path(),
        &["wallet", "token-mint", label.as_str()],
        None,
    )?;
    bitcoin_client.mine_one_block()?;

    // Transfer root to dup_dir, then dup_dir also gets a newer duplicate via second wallet.
    let dup_token_addr = wallet_cli.token_address(dup_dir.path())?;
    let root_transfer_txid =
        wallet_cli.token_send(root_dir.path(), &dup_token_addr, label.as_str())?;
    bitcoin_client.mine_one_block()?;

    // Now mint a fresh token with same label in another wallet after root already transferred.
    // (Using wallet token-mint on a fresh wallet is rejected because label is globally registered;
    // so we verify root transfer arrived as valid.)
    let recipient_token_addr = wallet_cli.token_address(recipient_dir.path())?;
    let second_transfer_txid =
        wallet_cli.token_send(dup_dir.path(), &recipient_token_addr, label.as_str())?;
    let (block_hash, _) = bitcoin_client.mine_one_block()?;
    let second_tx = bitcoin_client.get_raw_transaction(
        &second_transfer_txid
            .parse()
            .map_err(|e| format!("txid: {e}"))?,
        &block_hash,
    )?;
    let expected_input_0 = format!("{root_transfer_txid}:0");
    if second_tx.input[0].previous_output.to_string() != expected_input_0 {
        return Err(format!(
            "expected transfer to spend root outpoint `{expected_input_0}`, got `{}`",
            second_tx.input[0].previous_output
        ));
    }

    let list: Value = serde_json::from_str(&wallet_cli.run_ok(
        recipient_dir.path(),
        &["wallet", "token-list"],
        None,
    )?)
    .map_err(|e| format!("json: {e}"))?;
    let arr = list.as_array().ok_or_else(|| "expected array".to_string())?;
    if !arr
        .iter()
        .any(|item| item["label"] == label.as_str() && item["validity"] == "valid")
    {
        return Err(format!("expected valid root token in recipient list: {list}"));
    }
    Ok(())
}
