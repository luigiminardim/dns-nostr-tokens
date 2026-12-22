use crate::dns_nostr_server_e2e::utils::{dns_client::DnsClient, labels::unique_label};
use crate::dns_nostr_wallet_e2e::utils::{temp_wallet_dir::TempWalletDir, wallet_cli::WalletCli};
use crate::utils::{config::E2eConfig, regtest_bitcoin::RegtestBitcoinClient};
use bitcoin::Amount;
use hickory_proto::op::ResponseCode;
use std::fs;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const ZONE_V1: &str = "\
@ IN SOA . admin.example.com. 1 3600 600 86400 300
text IN TXT \"version one\"
";

const ZONE_V2: &str = "\
@ IN SOA . admin.example.com. 2 3600 600 86400 300
text IN TXT \"version two\"
";

pub async fn run(
    config: &E2eConfig,
    dns_client: &DnsClient,
    wallet_cli: &WalletCli<'_>,
    bitcoin_client: &RegtestBitcoinClient,
) -> Result<(), String> {
    let dir1 = TempWalletDir::new("wallet_server_import_orig")?;
    let create_out = wallet_cli.run_ok(dir1.path(), &["wallet", "create"], None)?;
    let mnemonic = create_out
        .lines()
        .last()
        .ok_or_else(|| format!("missing mnemonic in create output: `{create_out}`"))?
        .trim()
        .to_string();

    let addr = RegtestBitcoinClient::parse_regtest_address(&wallet_cli.run_ok(
        dir1.path(),
        &["wallet", "address"],
        None,
    )?)?;
    bitcoin_client.fund_address(&addr, Amount::from_btc(0.5).unwrap())?;

    let label = unique_label("walletimp");
    wallet_cli.run_ok(dir1.path(), &["wallet", "token-mint", label.as_str()], None)?;
    bitcoin_client.mine_one_block()?;

    let zone_v1_path = dir1.path().join("v1.zone");
    fs::write(&zone_v1_path, ZONE_V1)
        .map_err(|error| format!("failed to write v1.zone: {error}"))?;
    let publish_v1 = wallet_cli.run_ok(
        dir1.path(),
        &[
            "wallet",
            "dns-publish",
            label.as_str(),
            "--zone-file",
            &zone_v1_path.to_string_lossy(),
        ],
        None,
    )?;
    let event_v1 = assert_dns_publish_fast_path_json(&publish_v1)?;
    assert_bare_64_lowercase_hex(&event_v1)?;

    // Import the same seed into a brand-new empty wallet directory.
    let dir2 = TempWalletDir::new("wallet_server_import_recovered")?;
    wallet_cli.run_ok(dir2.path(), &["wallet", "import"], Some(&mnemonic))?;

    // Wait across a 1-second Unix timestamp boundary so v2 has strictly newer created_at.
    wait_for_next_unix_second().await;

    let zone_v2_path = dir2.path().join("v2.zone");
    fs::write(&zone_v2_path, ZONE_V2)
        .map_err(|error| format!("failed to write v2.zone: {error}"))?;
    let publish_v2 = wallet_cli.run_ok(
        dir2.path(),
        &[
            "wallet",
            "dns-publish",
            label.as_str(),
            "--zone-file",
            &zone_v2_path.to_string_lossy(),
        ],
        None,
    )?;
    let event_v2 = assert_dns_publish_fast_path_json(&publish_v2)?;
    assert_bare_64_lowercase_hex(&event_v2)?;
    if event_v2 == event_v1 {
        return Err(format!("expected distinct event IDs, both were `{event_v1}`"));
    }

    let fqdn = format!("text.{label}.{}", config.zone_origin);
    dns_client
        .poll_txt_until(&fqdn, config, |response| {
            response.response_code == ResponseCode::NoError
                && response
                    .txt_records
                    .iter()
                    .any(|record| record == "version two")
        })
        .await
        .map_err(|last| format!("DNS query for `{fqdn}` did not resolve v2 TXT: {last:?}"))?;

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

fn assert_dns_publish_fast_path_json(output: &str) -> Result<String, String> {
    if output.contains('\n') || output.contains('\r') {
        return Err(format!("expected compact single-line JSON, got `{output}`"));
    }
    let parsed: serde_json::Value =
        serde_json::from_str(output).map_err(|e| format!("invalid JSON `{output}`: {e}"))?;
    if !parsed["bitcoin_txid"].is_null() {
        return Err(format!("expected null bitcoin_txid in `{output}`"));
    }
    parsed["nostr_event_id"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("missing nostr_event_id in `{output}`"))
}

fn assert_bare_64_lowercase_hex(value: &str) -> Result<(), String> {
    if value.len() != 64 || !value.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')) {
        return Err(format!(
            "expected bare 64-character lowercase hex event ID, got `{value}`"
        ));
    }
    Ok(())
}
