use super::super::utils::{temp_wallet_dir::TempWalletDir, wallet_cli::WalletCli};
use crate::dns_nostr_server_e2e::utils::labels::unique_label;
use crate::utils::regtest_bitcoin::RegtestBitcoinClient;
use bitcoin::Amount;
use serde_json::Value;
use std::fs;

pub fn run(
    wallet_cli: &WalletCli<'_>,
    bitcoin_client: &RegtestBitcoinClient,
) -> Result<(), String> {
    let wallet_a = TempWalletDir::new("non_root_a")?;
    wallet_cli.run_ok(wallet_a.path(), &["wallet", "create"], None)?;
    let addr_a = RegtestBitcoinClient::parse_regtest_address(&wallet_cli.run_ok(
        wallet_a.path(),
        &["wallet", "address"],
        None,
    )?)?;
    bitcoin_client.fund_address(&addr_a, Amount::from_btc(0.1).unwrap())?;

    let wallet_b = TempWalletDir::new("non_root_b")?;
    wallet_cli.run_ok(wallet_b.path(), &["wallet", "create"], None)?;
    let addr_b = RegtestBitcoinClient::parse_regtest_address(&wallet_cli.run_ok(
        wallet_b.path(),
        &["wallet", "address"],
        None,
    )?)?;
    bitcoin_client.fund_address(&addr_b, Amount::from_btc(0.1).unwrap())?;

    let label = unique_label("non-root").to_string();
    // Both wallets mint in the same mempool before confirmation; one wins First-is-Root and the other is non_root.
    let txid_a = wallet_cli
        .run_ok(wallet_a.path(), &["wallet", "token-mint", &label], None)?
        .trim()
        .to_string();
    let txid_b = wallet_cli
        .run_ok(wallet_b.path(), &["wallet", "token-mint", &label], None)?
        .trim()
        .to_string();
    bitcoin_client.mine_one_block()?;

    let list_a_raw = wallet_cli.run_ok(wallet_a.path(), &["wallet", "token-list"], None)?;
    let items_a: Vec<Value> = serde_json::from_str(&list_a_raw)
        .map_err(|e| format!("failed to parse wallet A token-list JSON: {e}"))?;
    let entry_a = items_a
        .iter()
        .find(|item| item.get("label").and_then(Value::as_str) == Some(label.as_str()))
        .ok_or_else(|| format!("expected `{label}` in wallet A token-list: {list_a_raw}"))?;
    let (root_txid, loser_dir) = if entry_a.get("validity").and_then(Value::as_str) == Some("valid") {
        (txid_a.as_str(), wallet_b.path())
    } else {
        (txid_b.as_str(), wallet_a.path())
    };

    // Loser wallet's token-list must report "validity": "non_root"
    let list_json = wallet_cli.run_ok(loser_dir, &["wallet", "token-list"], None)?;
    let items: Vec<Value> = serde_json::from_str(&list_json)
        .map_err(|e| format!("failed to parse token-list JSON: {e}"))?;
    let entry = items
        .iter()
        .find(|item| item.get("label").and_then(Value::as_str) == Some(label.as_str()))
        .ok_or_else(|| format!("expected `{label}` in loser wallet token-list: {list_json}"))?;
    if entry.get("validity").and_then(Value::as_str) != Some("non_root") {
        return Err(format!("expected validity `non_root`, got: {entry}"));
    }

    // Loser wallet's dns-publish must fail citing winner's root outpoint
    let zone_path = loser_dir.join("valid.zone");
    fs::write(
        &zone_path,
        "@ IN SOA . admin.example.com. 1 3600 600 86400 300\ntext IN TXT \"hi\"\n",
    )
    .map_err(|e| format!("failed to write zone file: {e}"))?;

    let pub_out = wallet_cli.run(
        loser_dir,
        None,
        &[
            "wallet",
            "dns-publish",
            &label,
            "--zone-file",
            zone_path.to_str().unwrap(),
        ],
        None,
    )?;
    if pub_out.status.success() {
        return Err("expected dns-publish on non-root token to fail".to_string());
    }
    let stderr = String::from_utf8_lossy(&pub_out.stderr);
    let expected_outpoint = format!("{root_txid}:0");
    if !stderr.contains("does not hold the confirmed global valid root")
        || !stderr.contains(&expected_outpoint)
    {
        return Err(format!(
            "expected non-root publish error citing `{expected_outpoint}`, got: {stderr}"
        ));
    }
    Ok(())
}
