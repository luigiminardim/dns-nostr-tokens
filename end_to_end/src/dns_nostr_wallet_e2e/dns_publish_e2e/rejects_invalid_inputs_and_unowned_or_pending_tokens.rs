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
    let dir = TempWalletDir::new("dns_publish_invalid")?;
    let valid_zone_path = dir.path().join("valid.zone");
    fs::write(&valid_zone_path, VALID_ZONE)
        .map_err(|error| format!("failed to write valid.zone: {error}"))?;
    let valid_zone_str = valid_zone_path.to_string_lossy().to_string();

    // 1. Invalid label fails before wallet load
    assert_fails_with(
        wallet_cli,
        dir.path(),
        &["wallet", "dns-publish", "Bad_Label", "--zone-file", &valid_zone_str],
        "invalid DNS label",
    )?;

    // 2. Missing zone file
    let missing_path = dir.path().join("does-not-exist.zone");
    assert_fails_with(
        wallet_cli,
        dir.path(),
        &[
            "wallet",
            "dns-publish",
            "alice",
            "--zone-file",
            &missing_path.to_string_lossy(),
        ],
        "could not read zone file",
    )?;

    // 3. Oversized zone file (> 32 KiB)
    let oversized_path = dir.path().join("oversized.zone");
    fs::write(&oversized_path, vec![b'a'; 32_769])
        .map_err(|error| format!("failed to write oversized.zone: {error}"))?;
    assert_fails_with(
        wallet_cli,
        dir.path(),
        &[
            "wallet",
            "dns-publish",
            "alice",
            "--zone-file",
            &oversized_path.to_string_lossy(),
        ],
        "exceeds maximum allowed size",
    )?;

    // 4. Malformed / non-IN / out-of-zone / $INCLUDE zone files
    let bad_zones = [
        ("malformed.zone", "@ IN SOA\n", "invalid zone file syntax"),
        (
            "non_in.zone",
            "@ IN SOA . admin.example.com. 1 3600 600 86400 300\ntext CH TXT \"x\"\n",
            "unsupported DNS class",
        ),
        (
            "out_of_zone.zone",
            "@ IN SOA . admin.example.com. 1 3600 600 86400 300\nexample.com. IN TXT \"x\"\n",
            "outside the token zone",
        ),
        (
            "include.zone",
            "@ IN SOA . admin.example.com. 1 3600 600 86400 300\n$INCLUDE /etc/passwd\n",
            "$INCLUDE directives are not allowed",
        ),
    ];
    for (filename, content, expected_err) in bad_zones {
        let path = dir.path().join(filename);
        fs::write(&path, content)
            .map_err(|error| format!("failed to write {filename}: {error}"))?;
        assert_fails_with(
            wallet_cli,
            dir.path(),
            &[
                "wallet",
                "dns-publish",
                "alice",
                "--zone-file",
                &path.to_string_lossy(),
            ],
            expected_err,
        )?;
    }

    // 5. Unowned label on initialized wallet
    wallet_cli.run_ok(dir.path(), &["wallet", "create"], None)?;
    let label = unique_label("pubpend");
    assert_fails_with(
        wallet_cli,
        dir.path(),
        &["wallet", "dns-publish", label.as_str(), "--zone-file", &valid_zone_str],
        "no token found",
    )?;

    // 6. Pending (0-confirmation) minted token is rejected
    let addr = RegtestBitcoinClient::parse_regtest_address(&wallet_cli.run_ok(
        dir.path(),
        &["wallet", "address"],
        None,
    )?)?;
    bitcoin_client.fund_address(&addr, Amount::from_btc(0.5).unwrap())?;
    wallet_cli.run_ok(dir.path(), &["wallet", "token-mint", label.as_str()], None)?;
    assert_fails_with(
        wallet_cli,
        dir.path(),
        &["wallet", "dns-publish", label.as_str(), "--zone-file", &valid_zone_str],
        "pending confirmation",
    )?;

    Ok(())
}

fn assert_fails_with(
    wallet_cli: &WalletCli<'_>,
    wallet_dir: &std::path::Path,
    args: &[&str],
    expected_stderr: &str,
) -> Result<(), String> {
    let output = wallet_cli.run(wallet_dir, None, args, None)?;
    if output.status.success() {
        return Err(format!(
            "expected wallet {:?} to fail with `{expected_stderr}`, but it succeeded with stdout={}",
            args,
            String::from_utf8_lossy(&output.stdout)
        ));
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !stderr.contains(expected_stderr) {
        return Err(format!(
            "expected stderr of {:?} to contain `{expected_stderr}`, got `{stderr}`",
            args
        ));
    }
    Ok(())
}
