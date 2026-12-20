use super::super::utils::{temp_wallet_dir::TempWalletDir, wallet_cli::WalletCli};
use crate::utils::regtest_bitcoin::RegtestBitcoinClient;
use bitcoin::hashes::Hash;
use bitcoin::{Amount, OutPoint, PubkeyHash, Script, ScriptBuf, TxOut, Txid};
use dns_nostr_token::dns_nostr_token::DnsNostrToken;
use std::str::FromStr;

pub fn run(
    wallet_cli: &WalletCli<'_>,
    bitcoin_client: &RegtestBitcoinClient,
) -> Result<(), String> {
    let minter_dir = TempWalletDir::new("token_mint_minter")?;
    let recipient_dir = TempWalletDir::new("token_mint_recipient")?;

    wallet_cli.run_ok(minter_dir.path(), &["wallet", "create"], None)?;
    wallet_cli.run_ok(recipient_dir.path(), &["wallet", "create"], None)?;

    let minter_addr = RegtestBitcoinClient::parse_regtest_address(&wallet_cli.run_ok(
        minter_dir.path(),
        &["wallet", "address"],
        None,
    )?)?;
    let initial_funding = Amount::from_btc(1.0).unwrap();
    bitcoin_client.fund_address(&minter_addr, initial_funding)?;

    let alice_label = crate::dns_nostr_server_e2e::utils::labels::unique_label("alice").to_string();
    let tx1_str = wallet_cli.run_ok(minter_dir.path(), &["wallet", "token-mint", &alice_label], None)?;
    let tx1_id = parse_bare_txid(&tx1_str)?;

    let bob_label = crate::dns_nostr_server_e2e::utils::labels::unique_label("bob").to_string();
    let tx2_str = wallet_cli.run_ok(minter_dir.path(), &["wallet", "token-mint", &bob_label], None)?;
    let tx2_id = parse_bare_txid(&tx2_str)?;
    if tx2_id == tx1_id {
        return Err(format!("expected distinct mint txids, both were `{tx1_id}`"));
    }

    let balance_after_mints_str =
        wallet_cli.run_ok(minter_dir.path(), &["wallet", "balance"], None)?;
    let balance_after_mints = RegtestBitcoinClient::parse_btc_amount(&balance_after_mints_str)?;

    let recipient_addr = wallet_cli.run_ok(recipient_dir.path(), &["wallet", "address"], None)?;
    let send_tx_str = wallet_cli.run_ok(
        minter_dir.path(),
        &["wallet", "send", &recipient_addr, "0.25"],
        None,
    )?;
    let send_tx_id = parse_bare_txid(&send_tx_str)?;

    let (block_hash, _) = bitcoin_client.mine_one_block()?;

    let tx1 = bitcoin_client.get_raw_transaction(&tx1_id, &block_hash)?;
    let tx2 = bitcoin_client.get_raw_transaction(&tx2_id, &block_hash)?;
    let send_tx = bitcoin_client.get_raw_transaction(&send_tx_id, &block_hash)?;

    let expected_tx1_change = OutPoint {
        txid: tx1_id,
        vout: 1,
    };
    if !tx2
        .input
        .iter()
        .any(|input| input.previous_output == expected_tx1_change)
    {
        return Err(format!(
            "expected second mint `{tx2_id}` to spend first mint change `{expected_tx1_change}`"
        ));
    }

    let alice_outpoint = OutPoint {
        txid: tx1_id,
        vout: 0,
    };
    let bob_outpoint = OutPoint {
        txid: tx2_id,
        vout: 0,
    };
    for input in &send_tx.input {
        if input.previous_output == alice_outpoint || input.previous_output == bob_outpoint {
            return Err(format!(
                "wallet send `{send_tx_id}` unexpectedly spent Token UTXO `{}`",
                input.previous_output
            ));
        }
    }

    let alice_out0 = tx1
        .output
        .first()
        .ok_or_else(|| format!("mint tx `{tx1_id}` has no output 0"))?;
    let bob_out0 = tx2
        .output
        .first()
        .ok_or_else(|| format!("mint tx `{tx2_id}` has no output 0"))?;

    let alice_p2pkh = verify_minted_output(alice_out0, &alice_label)?;
    let bob_p2pkh = verify_minted_output(bob_out0, &bob_label)?;
    if alice_p2pkh == bob_p2pkh {
        return Err(
            "expected sequential mints to lock output[0] with distinct P2PKH scripts".to_string(),
        );
    }

    let max_expected_balance_after_mints = initial_funding
        .checked_sub(alice_out0.value)
        .and_then(|remaining| remaining.checked_sub(bob_out0.value))
        .ok_or_else(|| "token output values exceeded initial funding".to_string())?;
    if balance_after_mints >= max_expected_balance_after_mints {
        return Err(format!(
            "expected wallet balance after mints ({balance_after_mints}) to exclude both token outputs ({} + {}) and fees",
            alice_out0.value, bob_out0.value
        ));
    }

    let confirmed_balance_str =
        wallet_cli.run_ok(minter_dir.path(), &["wallet", "balance"], None)?;
    let confirmed_balance = RegtestBitcoinClient::parse_btc_amount(&confirmed_balance_str)?;
    let max_expected_final_balance = max_expected_balance_after_mints
        .checked_sub(Amount::from_btc(0.25).unwrap())
        .ok_or_else(|| "sent amount exceeded remaining balance".to_string())?;
    if confirmed_balance >= max_expected_final_balance {
        return Err(format!(
            "expected confirmed balance ({confirmed_balance}) to exclude token outputs, 0.25 BTC send, and fees"
        ));
    }

    Ok(())
}

fn parse_bare_txid(raw: &str) -> Result<Txid, String> {
    if raw.len() != 64 || !raw.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(format!("expected bare 64-hex txid, got `{raw}`"));
    }
    Txid::from_str(raw).map_err(|error| format!("invalid txid `{raw}`: {error}"))
}

fn verify_minted_output(output: &TxOut, expected_label: &str) -> Result<Vec<u8>, String> {
    let token = DnsNostrToken::try_from_txout(output).ok_or_else(|| {
        format!("mint output[0] for `{expected_label}` did not parse as a DnsNostrToken")
    })?;
    if token.label.as_str() != expected_label {
        return Err(format!(
            "expected minted label `{expected_label}`, got `{}`",
            token.label
        ));
    }

    let expected_dust = output.script_pubkey.minimal_non_dust();
    if output.value != expected_dust {
        return Err(format!(
            "expected output[0] value `{expected_dust}` for `{expected_label}`, got `{}`",
            output.value
        ));
    }

    let script_bytes = output.script_pubkey.as_bytes();
    const P2PKH_LEN: usize = 25;
    if script_bytes.len() <= P2PKH_LEN {
        return Err(format!(
            "output[0] script for `{expected_label}` is too short ({} bytes)",
            script_bytes.len()
        ));
    }

    let reference_script = token
        .to_script_pubkey(&ScriptBuf::new_p2pkh(&PubkeyHash::all_zeros()))
        .map_err(|error| format!("failed to build reference token script: {error}"))?;
    let envelope_len = reference_script.len() - P2PKH_LEN;
    if script_bytes.len() != reference_script.len()
        || script_bytes[..envelope_len] != reference_script.as_bytes()[..envelope_len]
    {
        return Err(format!(
            "output[0] envelope prefix for `{expected_label}` did not match domain serialization"
        ));
    }

    let trailing = &script_bytes[script_bytes.len() - P2PKH_LEN..];
    if !Script::from_bytes(trailing).is_p2pkh() {
        return Err(format!(
            "output[0] trailing 25 bytes for `{expected_label}` are not a valid P2PKH script"
        ));
    }

    Ok(trailing.to_vec())
}
