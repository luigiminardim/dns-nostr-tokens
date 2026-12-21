use super::super::utils::{temp_wallet_dir::TempWalletDir, wallet_cli::WalletCli};

pub fn run(wallet_cli: &WalletCli<'_>) -> Result<(), String> {
    let dir = TempWalletDir::new("token_addr_idempotent")?;
    wallet_cli.run_ok(dir.path(), &["wallet", "create"], None)?;

    let first = wallet_cli.token_address(dir.path())?;
    let second = wallet_cli.token_address(dir.path())?;
    let third = wallet_cli.token_address(dir.path())?;

    if !first.starts_with("name-token:m") && !first.starts_with("name-token:n") {
        return Err(format!("expected regtest name-token P2PKH address, got `{first}`"));
    }
    if first != second || second != third {
        return Err(format!(
            "expected identical token-address across unused calls, got `{first}`, `{second}`, `{third}`"
        ));
    }
    Ok(())
}
