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
    let sender_dir = TempWalletDir::new("token_send_sender")?;
    let recipient_dir = TempWalletDir::new("token_send_recipient")?;
    let imported_dir = TempWalletDir::new("token_send_recipient_import")?;

    wallet_cli.run_ok(sender_dir.path(), &["wallet", "create"], None)?;
    let recipient_mnemonic = wallet_cli
        .run_ok(recipient_dir.path(), &["wallet", "create"], None)?
        .lines()
        .last()
        .ok_or_else(|| "missing recipient mnemonic".to_string())?
        .to_string();

    let sender_btc_addr = RegtestBitcoinClient::parse_regtest_address(&wallet_cli.run_ok(
        sender_dir.path(),
        &["wallet", "address"],
        None,
    )?)?;
    bitcoin_client.fund_address(&sender_btc_addr, Amount::from_btc(0.1).unwrap())?;

    let label = unique_label("sendtx");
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
    if transfer_txid.len() != 64 || !transfer_txid.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(format!("expected bare 64-hex txid, got `{transfer_txid}`"));
    }

    // While unconfirmed, sender hides the token from token-list.
    let pending_list: Value = serde_json::from_str(&wallet_cli.run_ok(
        sender_dir.path(),
        &["wallet", "token-list"],
        None,
    )?)
    .map_err(|error| format!("invalid json: {error}"))?;
    if pending_list
        .as_array()
        .is_some_and(|arr| arr.iter().any(|item| item["label"] == label.as_str()))
    {
        return Err(format!(
            "expected `{label}` to be hidden from sender token-list while unconfirmed: {pending_list}"
        ));
    }

    // Repeat token-send fails with pending spend error.
    let retry_out = wallet_cli.run(
        sender_dir.path(),
        None,
        &["wallet", "token-send", &recipient_token_addr, label.as_str()],
        None,
    )?;
    if retry_out.status.success() {
        return Err("expected repeat token-send to fail while pending spend".to_string());
    }
    let retry_err = String::from_utf8_lossy(&retry_out.stderr);
    if !retry_err.contains("pending unconfirmed spend") {
        return Err(format!("unexpected repeat token-send stderr: {retry_err}"));
    }

    // dns-publish fails with pending spend error.
    let zone_path = sender_dir.path().join("valid.zone");
    fs::write(
        &zone_path,
        "@ IN SOA . admin.example.com. 1 3600 600 86400 300\ntext IN TXT \"hi\"\n",
    )
    .map_err(|error| format!("failed to write zone file: {error}"))?;
    let pub_out = wallet_cli.run(
        sender_dir.path(),
        None,
        &[
            "wallet",
            "dns-publish",
            label.as_str(),
            "--zone-file",
            &zone_path.to_string_lossy(),
        ],
        None,
    )?;
    if pub_out.status.success() {
        return Err("expected dns-publish to fail while pending spend".to_string());
    }
    let pub_err = String::from_utf8_lossy(&pub_out.stderr);
    if !pub_err.contains("pending unconfirmed spend") {
        return Err(format!("unexpected dns-publish stderr: {pub_err}"));
    }

    // Mine confirmation block.
    bitcoin_client.mine_one_block()?;

    // Sender no longer lists the token.
    let sender_after: Value = serde_json::from_str(&wallet_cli.run_ok(
        sender_dir.path(),
        &["wallet", "token-list"],
        None,
    )?)
    .map_err(|error| format!("invalid json: {error}"))?;
    if sender_after
        .as_array()
        .is_some_and(|arr| arr.iter().any(|item| item["label"] == label.as_str()))
    {
        return Err(format!(
            "expected `{label}` to be absent from sender token-list after confirmation: {sender_after}"
        ));
    }

    // Recipient lists token as valid with nostr_pubkey: null.
    let expected_outpoint = format!("{transfer_txid}:0");
    let check_recipient = |dir_path: &std::path::Path| -> Result<(), String> {
        let list: Value = serde_json::from_str(&wallet_cli.run_ok(
            dir_path,
            &["wallet", "token-list"],
            None,
        )?)
        .map_err(|error| format!("invalid json: {error}"))?;
        let found = list
            .as_array()
            .and_then(|arr| arr.iter().find(|item| item["outpoint"] == expected_outpoint))
            .ok_or_else(|| format!("expected outpoint {expected_outpoint} in {list}"))?;
        if found["label"] != label.as_str()
            || found["validity"] != "valid"
            || !found["nostr_pubkey"].is_null()
        {
            return Err(format!("unexpected recipient token entry: {found}"));
        }
        Ok(())
    };
    check_recipient(recipient_dir.path())?;

    // Fresh wallet import of recipient seed also discovers it.
    wallet_cli.run_ok(
        imported_dir.path(),
        &["wallet", "import"],
        Some(&recipient_mnemonic),
    )?;
    check_recipient(imported_dir.path())?;

    Ok(())
}
