use super::super::utils::{temp_wallet_dir::TempWalletDir, wallet_cli::WalletCli};
use crate::dns_nostr_server_e2e::utils::labels::unique_label;
use crate::utils::regtest_bitcoin::RegtestBitcoinClient;
use bitcoin::Amount;
use serde_json::Value;

pub fn run(
    wallet_cli: &WalletCli<'_>,
    bitcoin_client: &RegtestBitcoinClient,
) -> Result<(), String> {
    let dir = TempWalletDir::new("token_send_self")?;
    wallet_cli.run_ok(dir.path(), &["wallet", "create"], None)?;

    let btc_addr = RegtestBitcoinClient::parse_regtest_address(&wallet_cli.run_ok(
        dir.path(),
        &["wallet", "address"],
        None,
    )?)?;
    bitcoin_client.fund_address(&btc_addr, Amount::from_btc(0.1).unwrap())?;

    let label = unique_label("selfxfer");
    wallet_cli.run_ok(dir.path(), &["wallet", "token-mint", label.as_str()], None)?;
    bitcoin_client.mine_one_block()?;

    let self_token_addr = wallet_cli.token_address(dir.path())?;
    let transfer_txid = wallet_cli.token_send(dir.path(), &self_token_addr, label.as_str())?;
    bitcoin_client.mine_one_block()?;

    let list: Value = serde_json::from_str(&wallet_cli.run_ok(
        dir.path(),
        &["wallet", "token-list"],
        None,
    )?)
    .map_err(|e| format!("json: {e}"))?;
    let expected_outpoint = format!("{transfer_txid}:0");
    let found = list
        .as_array()
        .and_then(|arr| arr.iter().find(|item| item["outpoint"] == expected_outpoint))
        .ok_or_else(|| format!("expected self-transfer outpoint {expected_outpoint} in {list}"))?;
    if found["label"] != label.as_str()
        || found["validity"] != "valid"
        || !found["nostr_pubkey"].is_null()
    {
        return Err(format!("expected protocol-free valid self-transfer: {found}"));
    }
    Ok(())
}
