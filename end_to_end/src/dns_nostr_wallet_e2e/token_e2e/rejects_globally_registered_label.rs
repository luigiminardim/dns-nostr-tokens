use super::super::utils::{temp_wallet_dir::TempWalletDir, wallet_cli::WalletCli};
use crate::dns_nostr_server_e2e::utils::labels::unique_label;
use crate::utils::regtest_bitcoin::RegtestBitcoinClient;
use bitcoin::Amount;

pub fn run(
    wallet_cli: &WalletCli<'_>,
    bitcoin_client: &RegtestBitcoinClient,
) -> Result<(), String> {
    let wallet_a = TempWalletDir::new("global_dup_a")?;
    wallet_cli.run_ok(wallet_a.path(), &["wallet", "create"], None)?;
    let addr_a = RegtestBitcoinClient::parse_regtest_address(&wallet_cli.run_ok(
        wallet_a.path(),
        &["wallet", "address"],
        None,
    )?)?;
    bitcoin_client.fund_address(&addr_a, Amount::from_btc(0.1).unwrap())?;

    let label = unique_label("global-dup").to_string();
    let root_txid = wallet_cli.run_ok(wallet_a.path(), &["wallet", "token-mint", &label], None)?;
    let root_txid = root_txid.trim();
    bitcoin_client.mine_one_block()?;

    // Wallet B is created *after* Wallet A's mint is confirmed; genesis sync must discover it.
    let wallet_b = TempWalletDir::new("global_dup_b")?;
    wallet_cli.run_ok(wallet_b.path(), &["wallet", "create"], None)?;
    let addr_b = RegtestBitcoinClient::parse_regtest_address(&wallet_cli.run_ok(
        wallet_b.path(),
        &["wallet", "address"],
        None,
    )?)?;
    bitcoin_client.fund_address(&addr_b, Amount::from_btc(0.1).unwrap())?;

    let out = wallet_cli.run(wallet_b.path(), None, &["wallet", "token-mint", &label], None)?;
    if out.status.success() {
        return Err("expected wallet B token-mint to fail for globally registered label".to_string());
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    let expected_outpoint = format!("{root_txid}:0");
    if !stderr.contains("already globally registered on-chain") || !stderr.contains(&expected_outpoint)
    {
        return Err(format!(
            "expected global registration error citing `{expected_outpoint}`, got: {stderr}"
        ));
    }
    Ok(())
}
