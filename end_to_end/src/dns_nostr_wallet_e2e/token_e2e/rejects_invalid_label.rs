use super::super::utils::{temp_wallet_dir::TempWalletDir, wallet_cli::WalletCli};

pub fn run(wallet_cli: &WalletCli<'_>) -> Result<(), String> {
    let dir = TempWalletDir::new("token_mint_invalid_label")?;
    let output = wallet_cli.run(
        dir.path(),
        None,
        &["wallet", "token-mint", "Bad_Label"],
        None,
    )?;

    if output.status.success() {
        return Err("expected `wallet token-mint Bad_Label` to fail".to_string());
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    if !stdout.trim().is_empty() {
        return Err(format!(
            "expected empty stdout on invalid label, got `{}`",
            stdout.trim()
        ));
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    if stderr.trim().is_empty() {
        return Err("expected non-empty stderr on invalid label".to_string());
    }
    let db_path = dir.path().join("wallet.sqlite");
    if db_path.exists() {
        return Err(format!(
            "invalid label must fail before touching SQLite, but `{}` was created",
            db_path.display()
        ));
    }
    Ok(())
}
