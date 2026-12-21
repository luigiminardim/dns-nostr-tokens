use super::super::utils::{temp_wallet_dir::TempWalletDir, wallet_cli::WalletCli};

pub fn run(wallet_cli: &WalletCli<'_>) -> Result<(), String> {
    let dir = TempWalletDir::new("token_send_reject")?;
    let oversized = "x".repeat(521);

    let invalid_cases = [
        ("mtZEqSJy671ckaEjDptKD6xu6yzRsxcZsH", "alice"), // missing prefix
        ("NAME-TOKEN:mtZEqSJy671ckaEjDptKD6xu6yzRsxcZsH", "alice"), // uppercase prefix
        ("name-token:bcrt1q6rz28mcfaxtmd6v789l9rrlrusdprr9pz3cppk", "alice"), // SegWit
        ("name-token:1M9PnNAN8XcKsrVtGPGSh8wi6n3eJyTXqe", "alice"), // wrong network (mainnet)
        ("name-token:mtZEqSJy671ckaEjDptKD6xu6yzRsxcZsH", oversized.as_str()), // > 520 bytes
    ];

    for (recipient, label) in invalid_cases {
        let out = wallet_cli.run(dir.path(), None, &["wallet", "token-send", recipient, label], None)?;
        if out.status.success() {
            return Err(format!(
                "expected token-send to reject recipient=`{recipient}` label_len={}",
                label.len()
            ));
        }
    }
    Ok(())
}
