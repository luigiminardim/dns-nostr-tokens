use super::super::utils::{temp_wallet_dir::TempWalletDir, wallet_cli::WalletCli};
use crate::dns_nostr_server_e2e::utils::labels::unique_label;
use crate::utils::regtest_bitcoin::RegtestBitcoinClient;
use bitcoin::Amount;

pub fn run(
    wallet_cli: &WalletCli<'_>,
    bitcoin_client: &RegtestBitcoinClient,
) -> Result<(), String> {
    let sender_dir = TempWalletDir::new("token_addr_adv_sender")?;
    let recipient_dir = TempWalletDir::new("token_addr_adv_recipient")?;
    wallet_cli.run_ok(sender_dir.path(), &["wallet", "create"], None)?;
    wallet_cli.run_ok(recipient_dir.path(), &["wallet", "create"], None)?;

    let sender_btc_addr = RegtestBitcoinClient::parse_regtest_address(&wallet_cli.run_ok(
        sender_dir.path(),
        &["wallet", "address"],
        None,
    )?)?;
    bitcoin_client.fund_address(&sender_btc_addr, Amount::from_btc(0.1).unwrap())?;

    let initial_recipient_token_addr = wallet_cli.token_address(recipient_dir.path())?;
    let initial_sender_token_addr = wallet_cli.token_address(sender_dir.path())?;

    let label = unique_label("addradv");
    wallet_cli.run_ok(
        sender_dir.path(),
        &["wallet", "token-mint", label.as_str()],
        None,
    )?;
    // After local token-mint, sender's token-address advances immediately.
    let after_mint_sender_addr = wallet_cli.token_address(sender_dir.path())?;
    if after_mint_sender_addr == initial_sender_token_addr {
        return Err("expected sender token-address to advance after token-mint".to_string());
    }

    bitcoin_client.mine_one_block()?;
    wallet_cli.token_send(
        sender_dir.path(),
        &initial_recipient_token_addr,
        label.as_str(),
    )?;
    bitcoin_client.mine_one_block()?;

    let after_receive_recipient_addr = wallet_cli.token_address(recipient_dir.path())?;
    if after_receive_recipient_addr == initial_recipient_token_addr {
        return Err(
            "expected recipient token-address to advance after confirmed receive".to_string(),
        );
    }
    Ok(())
}
