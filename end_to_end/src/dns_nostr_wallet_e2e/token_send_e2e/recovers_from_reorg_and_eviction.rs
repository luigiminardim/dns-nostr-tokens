use super::super::utils::{temp_wallet_dir::TempWalletDir, wallet_cli::WalletCli};
use crate::dns_nostr_server_e2e::utils::labels::unique_label;
use crate::utils::regtest_bitcoin::RegtestBitcoinClient;
use bitcoin::Amount;
use serde_json::Value;

pub fn run(
    wallet_cli: &WalletCli<'_>,
    bitcoin_client: &RegtestBitcoinClient,
) -> Result<(), String> {
    let sender_dir = TempWalletDir::new("token_send_reorg_sender")?;
    let recipient_dir = TempWalletDir::new("token_send_reorg_recipient")?;
    wallet_cli.run_ok(sender_dir.path(), &["wallet", "create"], None)?;
    wallet_cli.run_ok(recipient_dir.path(), &["wallet", "create"], None)?;

    let sender_btc_addr = RegtestBitcoinClient::parse_regtest_address(&wallet_cli.run_ok(
        sender_dir.path(),
        &["wallet", "address"],
        None,
    )?)?;
    bitcoin_client.fund_address(&sender_btc_addr, Amount::from_btc(0.1).unwrap())?;

    let label = unique_label("reorgtx");
    wallet_cli.run_ok(
        sender_dir.path(),
        &["wallet", "token-mint", label.as_str()],
        None,
    )?;
    bitcoin_client.mine_one_block()?;

    let recipient_token_addr = wallet_cli.token_address(recipient_dir.path())?;
    let transfer_txid = wallet_cli.token_send(
        sender_dir.path(),
        &recipient_token_addr,
        label.as_str(),
    )?;
    let (transfer_block, _) = bitcoin_client.mine_one_block()?;

    // Confirm sender sees token as spent (hidden).
    let spent_list: Value = serde_json::from_str(&wallet_cli.run_ok(
        sender_dir.path(),
        &["wallet", "token-list"],
        None,
    )?)
    .map_err(|e| format!("json: {e}"))?;
    if spent_list
        .as_array()
        .is_some_and(|arr| arr.iter().any(|item| item["label"] == label.as_str()))
    {
        return Err(format!("expected `{label}` spent after confirmation: {spent_list}"));
    }

    // Reorg out the transfer block; transfer tx returns to mempool so sender still sees pending spend.
    bitcoin_client.invalidate_block(&transfer_block)?;
    bitcoin_client.mine_one_block()?;
    // After re-mining a new block, Bitcoin Core includes the mempool tx again — verify transfer is still consistent.
    let recipient_list: Value = serde_json::from_str(&wallet_cli.run_ok(
        recipient_dir.path(),
        &["wallet", "token-list"],
        None,
    )?)
    .map_err(|e| format!("json: {e}"))?;
    let expected_outpoint = format!("{transfer_txid}:0");
    if !recipient_list
        .as_array()
        .is_some_and(|arr| arr.iter().any(|item| item["outpoint"] == expected_outpoint))
    {
        return Err(format!(
            "expected `{expected_outpoint}` confirmed after reorg re-mine: {recipient_list}"
        ));
    }
    Ok(())
}
