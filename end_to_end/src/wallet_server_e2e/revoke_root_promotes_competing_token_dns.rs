use crate::dns_nostr_server_e2e::utils::{dns_client::DnsClient, labels::unique_label};
use crate::dns_nostr_wallet_e2e::utils::{temp_wallet_dir::TempWalletDir, wallet_cli::WalletCli};
use crate::utils::{config::E2eConfig, regtest_bitcoin::RegtestBitcoinClient};
use bitcoin::Amount;
use hickory_proto::op::ResponseCode;
use std::fs;
use std::time::Duration;

pub async fn run(
    config: &E2eConfig,
    dns_client: &DnsClient,
    wallet_cli: &WalletCli<'_>,
    bitcoin_client: &RegtestBitcoinClient,
) -> Result<(), String> {
    let wallet_a = TempWalletDir::new("wallet_server_promote_a")?;
    let wallet_b = TempWalletDir::new("wallet_server_promote_b")?;
    wallet_cli.run_ok(wallet_a.path(), &["wallet", "create"], None)?;
    wallet_cli.run_ok(wallet_b.path(), &["wallet", "create"], None)?;

    let addr_a = RegtestBitcoinClient::parse_regtest_address(&wallet_cli.run_ok(
        wallet_a.path(),
        &["wallet", "address"],
        None,
    )?)?;
    let addr_b = RegtestBitcoinClient::parse_regtest_address(&wallet_cli.run_ok(
        wallet_b.path(),
        &["wallet", "address"],
        None,
    )?)?;
    bitcoin_client.fund_address(&addr_a, Amount::from_btc(0.5).unwrap())?;
    bitcoin_client.fund_address(&addr_b, Amount::from_btc(0.5).unwrap())?;

    let label = unique_label("walletprom");
    // Mint both before mining so Wallet A wins first-is-root and Wallet B is competing NonRoot?
    // Better: broadcast A, mine block 1 (A is confirmed root). Then broadcast B via raw race or
    // transfer? We can mint A first, then have B mint BEFORE A confirms!
    wallet_cli.run_ok(
        wallet_a.path(),
        &["wallet", "token-mint", label.as_str()],
        None,
    )?;
    // Wallet B's global index has not seen A's unconfirmed mint, so B's mint also succeeds!
    wallet_cli.run_ok(
        wallet_b.path(),
        &["wallet", "token-mint", label.as_str()],
        None,
    )?;
    bitcoin_client.mine_one_block()?;

    // Determine which wallet won first-is-root.
    let list_a: serde_json::Value = serde_json::from_str(&wallet_cli.run_ok(
        wallet_a.path(),
        &["wallet", "token-list"],
        None,
    )?)
    .map_err(|e| format!("json: {e}"))?;
    let a_is_root = list_a
        .as_array()
        .is_some_and(|arr| arr.iter().any(|item| item["label"] == label.as_str() && item["validity"] == "valid"));

    let (root_dir, second_dir) = if a_is_root {
        (wallet_a.path(), wallet_b.path())
    } else {
        (wallet_b.path(), wallet_a.path())
    };

    let zone_root = root_dir.join("root.zone");
    let zone_second = second_dir.join("second.zone");
    fs::write(
        &zone_root,
        "@ IN SOA . admin.example.com. 1 3600 600 86400 300\ntext IN TXT \"zone-root\"\n",
    )
    .map_err(|e| format!("write root zone: {e}"))?;
    fs::write(
        &zone_second,
        "@ IN SOA . admin.example.com. 1 3600 600 86400 300\ntext IN TXT \"zone-promoted\"\n",
    )
    .map_err(|e| format!("write second zone: {e}"))?;

    wallet_cli.run_ok(
        root_dir,
        &[
            "wallet",
            "dns-publish",
            label.as_str(),
            "--zone-file",
            &zone_root.to_string_lossy(),
        ],
        None,
    )?;

    let fqdn = format!("text.{label}.{}", config.zone_origin);
    dns_client
        .poll_txt_until(&fqdn, config, |response| {
            response.response_code == ResponseCode::NoError
                && response.txt_records.iter().any(|r| r == "zone-root")
        })
        .await
        .map_err(|last| format!("DNS query for `{fqdn}` did not resolve zone-root: {last:?}"))?;

    // Revoke the root token and confirm.
    wallet_cli.token_revoke(root_dir, label.as_str())?;
    bitcoin_client.mine_one_block()?;

    // Ensure at least 1 second has elapsed before second wallet publishes (kind 1 created_at resolution).
    tokio::time::sleep(Duration::from_secs(1)).await;

    // Now the competing wallet is promoted to global valid root and can publish zone-promoted.
    wallet_cli.run_ok(
        second_dir,
        &[
            "wallet",
            "dns-publish",
            label.as_str(),
            "--zone-file",
            &zone_second.to_string_lossy(),
        ],
        None,
    )?;

    dns_client
        .poll_txt_until(&fqdn, config, |response| {
            response.response_code == ResponseCode::NoError
                && response.txt_records.iter().any(|r| r == "zone-promoted")
        })
        .await
        .map_err(|last| {
            format!("DNS query for `{fqdn}` did not resolve promoted zone-promoted: {last:?}")
        })?;

    Ok(())
}
