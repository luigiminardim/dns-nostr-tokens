use super::super::utils::{temp_wallet_dir::TempWalletDir, wallet_cli::WalletCli};
use crate::dns_nostr_server_e2e::utils::labels::unique_label;
use crate::utils::regtest_bitcoin::RegtestBitcoinClient;
use bitcoin::Amount;
use std::fs;

const VALID_ZONE: &str = "\
@ IN SOA . admin.example.com. 1 3600 600 86400 300
text IN TXT \"hello\"
";

pub fn run(
    wallet_cli: &WalletCli<'_>,
    bitcoin_client: &RegtestBitcoinClient,
) -> Result<(), String> {
    let dir = TempWalletDir::new("dns_publish_unreachable")?;
    wallet_cli.run_ok(dir.path(), &["wallet", "create"], None)?;

    let addr = RegtestBitcoinClient::parse_regtest_address(&wallet_cli.run_ok(
        dir.path(),
        &["wallet", "address"],
        None,
    )?)?;
    bitcoin_client.fund_address(&addr, Amount::from_btc(0.5).unwrap())?;

    let label = unique_label("pubrelay");
    wallet_cli.run_ok(dir.path(), &["wallet", "token-mint", label.as_str()], None)?;
    bitcoin_client.mine_one_block()?;

    let zone_path = dir.path().join("valid.zone");
    fs::write(&zone_path, VALID_ZONE)
        .map_err(|error| format!("failed to write valid.zone: {error}"))?;
    let zone_str = zone_path.to_string_lossy().to_string();

    let output = wallet_cli.run_with_relay_override(
        dir.path(),
        "ws://127.0.0.1:1",
        &["wallet", "dns-publish", label.as_str(), "--zone-file", &zone_str],
    )?;
    if output.status.success() {
        return Err(format!(
            "expected dns-publish against unreachable relay to fail, but succeeded with stdout={}",
            String::from_utf8_lossy(&output.stdout)
        ));
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !stderr.contains("Nostr relay") {
        return Err(format!(
            "expected Nostr relay error on stderr, got `{stderr}`"
        ));
    }

    Ok(())
}
