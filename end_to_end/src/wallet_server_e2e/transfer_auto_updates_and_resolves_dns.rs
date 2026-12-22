use crate::dns_nostr_server_e2e::utils::{dns_client::DnsClient, labels::unique_label};
use crate::dns_nostr_wallet_e2e::utils::{temp_wallet_dir::TempWalletDir, wallet_cli::WalletCli};
use crate::utils::{config::E2eConfig, regtest_bitcoin::RegtestBitcoinClient};
use bitcoin::Amount;
use hickory_proto::op::ResponseCode;
use serde_json::Value;
use std::fs;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const ZONE_V1: &str = "\
@ IN SOA . admin.example.com. 1 3600 600 86400 300
text IN TXT \"wallet-a-v1\"
";

const ZONE_V2: &str = "\
@ IN SOA . admin.example.com. 2 3600 600 86400 300
text IN TXT \"wallet-b-v2\"
";

pub async fn run(
    config: &E2eConfig,
    dns_client: &DnsClient,
    wallet_cli: &WalletCli<'_>,
    bitcoin_client: &RegtestBitcoinClient,
) -> Result<(), String> {
    let wallet_a = TempWalletDir::new("wallet_server_autoupd_a")?;
    let wallet_b = TempWalletDir::new("wallet_server_autoupd_b")?;
    wallet_cli.run_ok(wallet_a.path(), &["wallet", "create"], None)?;
    wallet_cli.run_ok(wallet_b.path(), &["wallet", "create"], None)?;

    let addr_a = RegtestBitcoinClient::parse_regtest_address(&wallet_cli.run_ok(
        wallet_a.path(),
        &["wallet", "address"],
        None,
    )?)?;
    bitcoin_client.fund_address(&addr_a, Amount::from_btc(0.5).unwrap())?;

    let label = unique_label("autoupd");
    wallet_cli.run_ok(wallet_a.path(), &["wallet", "token-mint", label.as_str()], None)?;
    bitcoin_client.mine_one_block()?;

    let zone_v1 = wallet_a.path().join("v1.zone");
    fs::write(&zone_v1, ZONE_V1).map_err(|e| format!("failed to write v1.zone: {e}"))?;
    let pub_v1 = wallet_cli.run_ok(
        wallet_a.path(),
        &[
            "wallet",
            "dns-publish",
            label.as_str(),
            "--zone-file",
            &zone_v1.to_string_lossy(),
        ],
        None,
    )?;
    assert_publish_json(&pub_v1, false)?;

    let fqdn = format!("text.{label}.{}", config.zone_origin);
    dns_client
        .poll_txt_until(&fqdn, config, |response| {
            response.response_code == ResponseCode::NoError
                && response.txt_records.iter().any(|r| r == "wallet-a-v1")
        })
        .await
        .map_err(|last| format!("DNS did not resolve wallet-a-v1 for `{fqdn}`: {last:?}"))?;

    // Transfer to Wallet B (strips protocol sections) -> NXDOMAIN.
    let token_addr_b = wallet_cli.token_address(wallet_b.path())?;
    wallet_cli.token_send(wallet_a.path(), &token_addr_b, label.as_str())?;
    bitcoin_client.mine_one_block()?;

    dns_client
        .poll_txt_until(&fqdn, config, |response| {
            response.response_code == ResponseCode::NXDomain
        })
        .await
        .map_err(|last| format!("expected NXDOMAIN after transfer for `{fqdn}`: {last:?}"))?;

    // Wallet B with 0 BTC fails dns-publish with insufficient funds.
    let zone_v2 = wallet_b.path().join("v2.zone");
    fs::write(&zone_v2, ZONE_V2).map_err(|e| format!("failed to write v2.zone: {e}"))?;
    let fail_out = wallet_cli.run(
        wallet_b.path(),
        None,
        &[
            "wallet",
            "dns-publish",
            label.as_str(),
            "--zone-file",
            &zone_v2.to_string_lossy(),
        ],
        None,
    )?;
    if fail_out.status.success() {
        return Err("expected Wallet B dns-publish with 0 BTC to fail".into());
    }
    let fail_err = String::from_utf8_lossy(&fail_out.stderr);
    if !fail_err.to_lowercase().contains("insufficient funds") {
        return Err(format!("expected insufficient funds stderr, got: {fail_err}"));
    }

    // Fund Wallet B -> dns-publish auto-updates and broadcasts self-update tx.
    let addr_b = RegtestBitcoinClient::parse_regtest_address(&wallet_cli.run_ok(
        wallet_b.path(),
        &["wallet", "address"],
        None,
    )?)?;
    bitcoin_client.fund_address(&addr_b, Amount::from_btc(0.5).unwrap())?;

    let pub_v2 = wallet_cli.run_ok(
        wallet_b.path(),
        &[
            "wallet",
            "dns-publish",
            label.as_str(),
            "--zone-file",
            &zone_v2.to_string_lossy(),
        ],
        None,
    )?;
    let (event_v2, txid_v2) = assert_publish_json(&pub_v2, true)?;
    let txid_v2 = txid_v2.expect("expected bitcoin_txid");

    // Pre-confirmation: retry fails with pending spend and DNS still returns NXDOMAIN.
    let retry_out = wallet_cli.run(
        wallet_b.path(),
        None,
        &[
            "wallet",
            "dns-publish",
            label.as_str(),
            "--zone-file",
            &zone_v2.to_string_lossy(),
        ],
        None,
    )?;
    if retry_out.status.success() {
        return Err("expected pre-confirmation retry to fail".into());
    }
    let retry_err = String::from_utf8_lossy(&retry_out.stderr);
    if !retry_err.contains(&txid_v2) || !retry_err.contains("pending unconfirmed spend") {
        return Err(format!("unexpected pending-spend stderr: {retry_err}"));
    }

    // Mine 1 block -> server resolves Wallet B's v2 zone.
    bitcoin_client.mine_one_block()?;
    dns_client
        .poll_txt_until(&fqdn, config, |response| {
            response.response_code == ResponseCode::NoError
                && response.txt_records.iter().any(|r| r == "wallet-b-v2")
        })
        .await
        .map_err(|last| format!("DNS did not resolve wallet-b-v2 for `{fqdn}`: {last:?}"))?;

    // token-list shows updated nostr_pubkey and validity=valid.
    let list_raw = wallet_cli.run_ok(wallet_b.path(), &["wallet", "token-list"], None)?;
    let list: Value = serde_json::from_str(&list_raw).map_err(|e| format!("bad JSON: {e}"))?;
    let items = list
        .as_array()
        .ok_or_else(|| format!("expected array: {list_raw}"))?;
    let item = items
        .iter()
        .find(|entry| entry["label"] == label.as_str())
        .ok_or_else(|| format!("label `{label}` missing from token-list: {list_raw}"))?;
    if item["validity"] != "valid" || item["nostr_pubkey"].is_null() {
        return Err(format!("expected valid updated token, got {item}"));
    }

    // Subsequent publish takes the no-transaction fast path (bitcoin_txid: null).
    wait_for_next_unix_second().await;
    let pub_v3 = wallet_cli.run_ok(
        wallet_b.path(),
        &[
            "wallet",
            "dns-publish",
            label.as_str(),
            "--zone-file",
            &zone_v2.to_string_lossy(),
        ],
        None,
    )?;
    let (event_v3, _) = assert_publish_json(&pub_v3, false)?;
    if event_v3 == event_v2 {
        return Err(format!("expected distinct event ID on re-publish, got {event_v3}"));
    }

    Ok(())
}

fn assert_publish_json(output: &str, expect_txid: bool) -> Result<(String, Option<String>), String> {
    if output.contains('\n') || output.contains('\r') {
        return Err(format!("expected single-line JSON, got `{output}`"));
    }
    let parsed: Value =
        serde_json::from_str(output).map_err(|e| format!("invalid JSON `{output}`: {e}"))?;
    let event_id = parsed["nostr_event_id"]
        .as_str()
        .ok_or_else(|| format!("missing nostr_event_id in `{output}`"))?
        .to_string();
    assert_hex_64(&event_id)?;
    let txid = if expect_txid {
        let value = parsed["bitcoin_txid"]
            .as_str()
            .ok_or_else(|| format!("expected bitcoin_txid in `{output}`"))?
            .to_string();
        assert_hex_64(&value)?;
        Some(value)
    } else {
        if !parsed["bitcoin_txid"].is_null() {
            return Err(format!("expected null bitcoin_txid in `{output}`"));
        }
        None
    };
    Ok((event_id, txid))
}

fn assert_hex_64(value: &str) -> Result<(), String> {
    if value.len() != 64 || !value.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')) {
        return Err(format!("expected 64-char lowercase hex, got `{value}`"));
    }
    Ok(())
}

async fn wait_for_next_unix_second() {
    let start_sec = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    while SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        <= start_sec
    {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}
