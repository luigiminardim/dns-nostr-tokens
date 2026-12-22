use crate::dns_nostr_server_e2e::utils::{dns_client::DnsClient, labels::unique_label};
use crate::dns_nostr_wallet_e2e::utils::{temp_wallet_dir::TempWalletDir, wallet_cli::WalletCli};
use crate::utils::{config::E2eConfig, regtest_bitcoin::RegtestBitcoinClient};
use bitcoin::Amount;
use hickory_proto::op::ResponseCode;
use std::path::Path;

pub async fn run(
    config: &E2eConfig,
    dns_client: &DnsClient,
    wallet_cli: &WalletCli<'_>,
    bitcoin_client: &RegtestBitcoinClient,
) -> Result<(), String> {
    let dir = TempWalletDir::new("wallet_server_mint_pub")?;
    wallet_cli.run_ok(dir.path(), &["wallet", "create"], None)?;

    let addr = RegtestBitcoinClient::parse_regtest_address(&wallet_cli.run_ok(
        dir.path(),
        &["wallet", "address"],
        None,
    )?)?;
    bitcoin_client.fund_address(&addr, Amount::from_btc(0.5).unwrap())?;

    let label = unique_label("walletpub");
    wallet_cli.run_ok(dir.path(), &["wallet", "token-mint", label.as_str()], None)?;
    bitcoin_client.mine_one_block()?;

    let example_zone = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .ok_or_else(|| "missing workspace root".to_string())?
        .join("data/zone-files/example.zone");
    let zone_str = example_zone.to_string_lossy().to_string();

    let publish_out = wallet_cli.run_ok(
        dir.path(),
        &["wallet", "dns-publish", label.as_str(), "--zone-file", &zone_str],
        None,
    )?;
    let event_id = assert_dns_publish_json(&publish_out, false)?;
    assert_bare_64_lowercase_hex(&event_id)?;

    let fqdn = format!("text.{label}.{}", config.zone_origin);
    dns_client
        .poll_txt_until(&fqdn, config, |response| {
            response.response_code == ResponseCode::NoError
                && response
                    .txt_records
                    .iter()
                    .any(|record| record == "bitcoin is the future")
        })
        .await
        .map_err(|last| format!("DNS query for `{fqdn}` did not resolve expected TXT: {last:?}"))?;

    Ok(())
}

fn assert_dns_publish_json(output: &str, expect_txid: bool) -> Result<String, String> {
    if output.contains('\n') || output.contains('\r') {
        return Err(format!("expected compact single-line JSON, got `{output}`"));
    }
    let parsed: serde_json::Value =
        serde_json::from_str(output).map_err(|e| format!("invalid JSON `{output}`: {e}"))?;
    let event_id = parsed["nostr_event_id"]
        .as_str()
        .ok_or_else(|| format!("missing nostr_event_id in `{output}`"))?
        .to_string();
    if expect_txid {
        let txid = parsed["bitcoin_txid"]
            .as_str()
            .ok_or_else(|| format!("expected non-null bitcoin_txid in `{output}`"))?;
        assert_bare_64_lowercase_hex(txid)?;
    } else if !parsed["bitcoin_txid"].is_null() {
        return Err(format!("expected null bitcoin_txid in `{output}`"));
    }
    Ok(event_id)
}

fn assert_bare_64_lowercase_hex(value: &str) -> Result<(), String> {
    if value.len() != 64 || !value.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')) {
        return Err(format!(
            "expected bare 64-character lowercase hex event ID, got `{value}`"
        ));
    }
    Ok(())
}
