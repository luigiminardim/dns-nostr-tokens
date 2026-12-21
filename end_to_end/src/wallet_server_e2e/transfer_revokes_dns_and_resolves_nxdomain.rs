use crate::dns_nostr_server_e2e::utils::{dns_client::DnsClient, labels::unique_label};
use crate::dns_nostr_wallet_e2e::utils::{temp_wallet_dir::TempWalletDir, wallet_cli::WalletCli};
use crate::utils::{config::E2eConfig, regtest_bitcoin::RegtestBitcoinClient};
use bitcoin::Amount;
use hickory_proto::op::ResponseCode;
use serde_json::Value;
use std::path::Path;

pub async fn run(
    config: &E2eConfig,
    dns_client: &DnsClient,
    wallet_cli: &WalletCli<'_>,
    bitcoin_client: &RegtestBitcoinClient,
) -> Result<(), String> {
    let sender_dir = TempWalletDir::new("wallet_server_xfer_sender")?;
    let recipient_dir = TempWalletDir::new("wallet_server_xfer_recipient")?;
    wallet_cli.run_ok(sender_dir.path(), &["wallet", "create"], None)?;
    wallet_cli.run_ok(recipient_dir.path(), &["wallet", "create"], None)?;

    let sender_addr = RegtestBitcoinClient::parse_regtest_address(&wallet_cli.run_ok(
        sender_dir.path(),
        &["wallet", "address"],
        None,
    )?)?;
    bitcoin_client.fund_address(&sender_addr, Amount::from_btc(0.5).unwrap())?;

    let label = unique_label("walletxfer");
    wallet_cli.run_ok(
        sender_dir.path(),
        &["wallet", "token-mint", label.as_str()],
        None,
    )?;
    bitcoin_client.mine_one_block()?;

    let example_zone = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .ok_or_else(|| "missing workspace root".to_string())?
        .join("data/zone-files/example.zone");
    let zone_str = example_zone.to_string_lossy().to_string();

    wallet_cli.run_ok(
        sender_dir.path(),
        &["wallet", "dns-publish", label.as_str(), "--zone-file", &zone_str],
        None,
    )?;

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

    let recipient_token_addr = wallet_cli.token_address(recipient_dir.path())?;
    wallet_cli.token_send(sender_dir.path(), &recipient_token_addr, label.as_str())?;
    bitcoin_client.mine_one_block()?;

    dns_client
        .poll_txt_until(&fqdn, config, |response| {
            response.response_code == ResponseCode::NXDomain
        })
        .await
        .map_err(|last| format!("DNS query for `{fqdn}` did not return NXDomain after transfer: {last:?}"))?;

    let recipient_list: Value = serde_json::from_str(&wallet_cli.run_ok(
        recipient_dir.path(),
        &["wallet", "token-list"],
        None,
    )?)
    .map_err(|e| format!("invalid json: {e}"))?;
    let found = recipient_list
        .as_array()
        .and_then(|arr| arr.iter().find(|item| item["label"] == label.as_str()))
        .ok_or_else(|| format!("expected `{label}` in recipient list: {recipient_list}"))?;
    if found["validity"] != "valid" || !found["nostr_pubkey"].is_null() {
        return Err(format!("expected valid protocol-free token in recipient list: {found}"));
    }

    Ok(())
}
