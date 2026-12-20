use super::super::utils::{temp_wallet_dir::TempWalletDir, wallet_cli::WalletCli};

pub fn run(wallet_cli: &WalletCli<'_>) -> Result<(), String> {
    let dir = TempWalletDir::new("token_mint_insufficient_funds")?;
    wallet_cli.run_ok(dir.path(), &["wallet", "create"], None)?;

    let label = crate::dns_nostr_server_e2e::utils::labels::unique_label("insufficient").to_string();
    let output = wallet_cli.run(dir.path(), None, &["wallet", "token-mint", &label], None)?;
    if output.status.success() {
        return Err("expected `wallet token-mint alice` on unfunded wallet to fail".to_string());
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    if !stdout.trim().is_empty() {
        return Err(format!(
            "expected empty stdout on insufficient funds, got `{}`",
            stdout.trim()
        ));
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !stderr.to_ascii_lowercase().contains("insufficient funds") {
        return Err(format!(
            "expected `insufficient funds` on stderr, got `{}`",
            stderr.trim()
        ));
    }
    Ok(())
}
