use super::super::utils::{temp_wallet_dir::TempWalletDir, wallet_cli::WalletCli};

pub fn run(wallet_cli: &WalletCli<'_>) -> Result<(), String> {
    let dir = TempWalletDir::new("token_addr_reject")?;

    let uninit = wallet_cli.run(dir.path(), None, &["wallet", "token-address"], None)?;
    if uninit.status.success() {
        return Err("expected token-address to fail on uninitialized wallet".to_string());
    }
    let stderr = String::from_utf8_lossy(&uninit.stderr);
    if !stderr.contains("no wallet found") {
        return Err(format!("unexpected uninitialized stderr: {stderr}"));
    }

    let unknown_flag = wallet_cli.run(
        dir.path(),
        None,
        &["wallet", "token-address", "--index", "0"],
        None,
    )?;
    if unknown_flag.status.success() {
        return Err("expected token-address --index to be rejected".to_string());
    }
    Ok(())
}
