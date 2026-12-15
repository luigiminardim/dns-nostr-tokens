use super::super::utils::{temp_wallet_dir::TempWalletDir, wallet_cli::WalletCli};

pub fn run(wallet_cli: &WalletCli<'_>) -> Result<(), String> {
    // 1. Missing wallet fails without creating wallet.sqlite, empty stdout, non-empty stderr
    let missing_dir = TempWalletDir::new("token_list_missing")?;
    let missing_out = wallet_cli.run(missing_dir.path(), None, &["wallet", "token-list"], None)?;
    if missing_out.status.success() {
        return Err("expected token-list on missing wallet to fail".to_string());
    }
    if !missing_out.stdout.is_empty() {
        return Err(format!(
            "expected empty stdout on failure, got: {}",
            String::from_utf8_lossy(&missing_out.stdout)
        ));
    }
    let missing_err = String::from_utf8_lossy(&missing_out.stderr);
    if !missing_err.contains("no wallet found") {
        return Err(format!("unexpected missing wallet stderr: {missing_err}"));
    }
    if missing_dir.path().join("wallet.sqlite").exists() {
        return Err("token-list must not create wallet.sqlite on missing wallet".to_string());
    }

    // 2. Unknown flags and extra positional args fail
    for args in [
        &["wallet", "token-list", "--json"][..],
        &["wallet", "token-list", "extra"][..],
    ] {
        let out = wallet_cli.run(missing_dir.path(), None, args, None)?;
        if out.status.success() || !out.stdout.is_empty() {
            return Err(format!("expected {args:?} to fail with empty stdout"));
        }
    }

    // 3. Network mismatch fails with empty stdout and stderr error
    let mismatch_dir = TempWalletDir::new("token_list_mismatch")?;
    wallet_cli.run_ok(mismatch_dir.path(), &["wallet", "create"], None)?;
    let mismatch_out = wallet_cli.run(
        mismatch_dir.path(),
        Some("mainnet"),
        &["wallet", "token-list"],
        None,
    )?;
    if mismatch_out.status.success() || !mismatch_out.stdout.is_empty() {
        return Err("expected network mismatch token-list to fail with empty stdout".to_string());
    }
    let mismatch_err = String::from_utf8_lossy(&mismatch_out.stderr);
    if !mismatch_err.contains("does not match stored wallet network") {
        return Err(format!(
            "unexpected network mismatch stderr: {mismatch_err}"
        ));
    }

    Ok(())
}
