use super::super::utils::{temp_wallet_dir::TempWalletDir, wallet_cli::WalletCli};
use crate::dns_nostr_server_e2e::utils::labels::unique_label;
use crate::utils::regtest_bitcoin::RegtestBitcoinClient;
use bitcoin::absolute::LockTime;
use bitcoin::hashes::Hash;
use bitcoin::key::Secp256k1;
use bitcoin::secp256k1::{Message, SecretKey};
use bitcoin::sighash::{EcdsaSighashType, SighashCache};
use bitcoin::transaction::Version;
use bitcoin::{
    Address, Amount, CompressedPublicKey, Network, OutPoint, ScriptBuf, Sequence, Transaction,
    TxIn, TxOut, Witness,
};
use name_token::inscription::Inscription;
use name_token::label::Label as NameLabel;
use serde_json::Value;
use std::fs;

pub fn run(
    wallet_cli: &WalletCli<'_>,
    bitcoin_client: &RegtestBitcoinClient,
) -> Result<(), String> {
    let holder_dir = TempWalletDir::new("token_revoke_holder")?;
    let imported_dir = TempWalletDir::new("token_revoke_holder_import")?;
    let receiver_dir = TempWalletDir::new("token_revoke_receiver")?;

    let holder_mnemonic = wallet_cli
        .run_ok(holder_dir.path(), &["wallet", "create"], None)?
        .lines()
        .last()
        .ok_or_else(|| "missing holder mnemonic".to_string())?
        .to_string();
    wallet_cli.run_ok(receiver_dir.path(), &["wallet", "create"], None)?;

    let label = unique_label("revoketx");
    let holder_token_addr = wallet_cli.token_address(holder_dir.path())?;
    let encoded = holder_token_addr
        .strip_prefix("name-token:")
        .ok_or_else(|| "missing prefix".to_string())?;
    let holder_p2pkh = encoded
        .parse::<Address<_>>()
        .map_err(|e| format!("addr: {e}"))?
        .require_network(Network::Regtest)
        .map_err(|e| format!("net: {e}"))?
        .script_pubkey();

    // Fund a confirmed Token UTXO directly into a 0-BIP-84 wallet with sufficient value to
    // self-fund revocation even if the regtest node's estimatesmartfee exceeds 1 sat/vB.
    let ins = Inscription {
        label: NameLabel::try_new(label.as_bytes().to_vec()).map_err(|e| format!("label: {e}"))?,
        sections: vec![],
    };
    let script = ins
        .to_script_pubkey(&holder_p2pkh)
        .map_err(|e| format!("script: {e}"))?;
    fund_inscribed_output(bitcoin_client, 0x81, script, Amount::from_sat(10_000))?;
    bitcoin_client.mine_one_block()?;

    let balance_before = wallet_cli.run_ok(holder_dir.path(), &["wallet", "balance"], None)?;
    if balance_before != "0" {
        return Err(format!("expected 0 initial holder balance, got `{balance_before}`"));
    }

    // Revoke self-funded (0 BIP 84 inputs).
    let revoke_txid = wallet_cli.token_revoke(holder_dir.path(), label.as_str())?;
    if revoke_txid.len() != 64 || !revoke_txid.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(format!("expected bare 64-hex txid, got `{revoke_txid}`"));
    }

    // Immediately after broadcast: hidden from token-list.
    let pending_list: Value = serde_json::from_str(&wallet_cli.run_ok(
        holder_dir.path(),
        &["wallet", "token-list"],
        None,
    )?)
    .map_err(|error| format!("invalid json: {error}"))?;
    if pending_list
        .as_array()
        .is_some_and(|arr| arr.iter().any(|item| item["label"] == label.as_str()))
    {
        return Err(format!(
            "expected `{label}` to be hidden from token-list while revocation is unconfirmed: {pending_list}"
        ));
    }

    // Immediately after broadcast: internal change is trusted in spendable balance.
    let balance_after = wallet_cli.run_ok(holder_dir.path(), &["wallet", "balance"], None)?;
    let balance_after_amount: Amount = Amount::from_str_in(&balance_after, bitcoin::Denomination::Bitcoin)
        .map_err(|error| format!("invalid balance `{balance_after}`: {error}"))?;
    if balance_after_amount == Amount::ZERO {
        return Err("expected non-zero trusted balance from 0-input revocation change".to_string());
    }

    // Repeat token-revoke, token-send, and dns-publish all fail with pending unconfirmed spend.
    let retry_revoke = wallet_cli.run(
        holder_dir.path(),
        None,
        &["wallet", "token-revoke", label.as_str()],
        None,
    )?;
    if retry_revoke.status.success() {
        return Err("expected repeat token-revoke to fail while pending spend".to_string());
    }
    let retry_revoke_err = String::from_utf8_lossy(&retry_revoke.stderr);
    if !retry_revoke_err.contains("pending unconfirmed spend") {
        return Err(format!("unexpected repeat token-revoke stderr: {retry_revoke_err}"));
    }

    let receiver_token_addr = wallet_cli.token_address(receiver_dir.path())?;
    let retry_send = wallet_cli.run(
        holder_dir.path(),
        None,
        &["wallet", "token-send", &receiver_token_addr, label.as_str()],
        None,
    )?;
    if retry_send.status.success() {
        return Err("expected token-send to fail while revocation is pending".to_string());
    }
    let retry_send_err = String::from_utf8_lossy(&retry_send.stderr);
    if !retry_send_err.contains("pending unconfirmed spend") {
        return Err(format!("unexpected token-send stderr: {retry_send_err}"));
    }

    let zone_path = holder_dir.path().join("valid.zone");
    fs::write(
        &zone_path,
        "@ IN SOA . admin.example.com. 1 3600 600 86400 300\ntext IN TXT \"hi\"\n",
    )
    .map_err(|error| format!("failed to write zone file: {error}"))?;
    let pub_out = wallet_cli.run(
        holder_dir.path(),
        None,
        &[
            "wallet",
            "dns-publish",
            label.as_str(),
            "--zone-file",
            &zone_path.to_string_lossy(),
        ],
        None,
    )?;
    if pub_out.status.success() {
        return Err("expected dns-publish to fail while revocation is pending".to_string());
    }
    let pub_err = String::from_utf8_lossy(&pub_out.stderr);
    if !pub_err.contains("pending unconfirmed spend") {
        return Err(format!("unexpected dns-publish stderr: {pub_err}"));
    }

    // Mine confirmation block.
    bitcoin_client.mine_one_block()?;

    // Confirm token-list omits revoked token.
    let after_confirm: Value = serde_json::from_str(&wallet_cli.run_ok(
        holder_dir.path(),
        &["wallet", "token-list"],
        None,
    )?)
    .map_err(|error| format!("invalid json: {error}"))?;
    if after_confirm
        .as_array()
        .is_some_and(|arr| arr.iter().any(|item| item["label"] == label.as_str()))
    {
        return Err(format!("expected `{label}` absent after confirmation: {after_confirm}"));
    }

    // Confirm retrying revoke reports spent (transferred or revoked).
    let spent_out = wallet_cli.run(
        holder_dir.path(),
        None,
        &["wallet", "token-revoke", label.as_str()],
        None,
    )?;
    if spent_out.status.success() {
        return Err("expected token-revoke on confirmed revoked token to fail".to_string());
    }
    let spent_err = String::from_utf8_lossy(&spent_out.stderr);
    if !spent_err.contains("transferred or revoked") {
        return Err(format!("unexpected spent stderr: {spent_err}"));
    }

    // Fresh wallet import recovers balance and sees token as revoked.
    wallet_cli.run_ok(
        imported_dir.path(),
        &["wallet", "import"],
        Some(&holder_mnemonic),
    )?;
    let imported_balance = wallet_cli.run_ok(imported_dir.path(), &["wallet", "balance"], None)?;
    if imported_balance != balance_after {
        return Err(format!(
            "imported balance `{imported_balance}` != expected `{balance_after}`"
        ));
    }

    // Re-minting the same label after confirmation succeeds once funded.
    let holder_btc_addr = RegtestBitcoinClient::parse_regtest_address(&wallet_cli.run_ok(
        holder_dir.path(),
        &["wallet", "address"],
        None,
    )?)?;
    bitcoin_client.fund_address(&holder_btc_addr, Amount::from_btc(0.01).unwrap())?;
    let remint_txid = wallet_cli.run_ok(
        holder_dir.path(),
        &["wallet", "token-mint", label.as_str()],
        None,
    )?;
    if remint_txid.len() != 64 {
        return Err(format!("expected valid remint txid, got `{remint_txid}`"));
    }
    bitcoin_client.mine_one_block()?;
    Ok(())
}

fn fund_inscribed_output(
    bitcoin_client: &RegtestBitcoinClient,
    key_byte: u8,
    script_pubkey: ScriptBuf,
    value: Amount,
) -> Result<(), String> {
    let secp = Secp256k1::new();
    let sk = SecretKey::from_slice(&[key_byte; 32]).map_err(|e| format!("key: {e}"))?;
    let pk = CompressedPublicKey(sk.public_key(&secp));
    let addr = Address::p2pkh(pk, Network::Regtest);
    let p2pkh = ScriptBuf::new_p2pkh(&pk.pubkey_hash());

    let funding_txid =
        bitcoin_client.fund_address_unconfirmed(&addr, value + Amount::from_sat(5_000))?;
    let (funding_block, _) = bitcoin_client.mine_one_block()?;
    let funding_tx = bitcoin_client.get_raw_transaction(&funding_txid, &funding_block)?;
    let vout = funding_tx
        .output
        .iter()
        .position(|o| o.script_pubkey == p2pkh)
        .ok_or_else(|| "funding output not found".to_string())? as u32;

    let mut tx = Transaction {
        version: Version::TWO,
        lock_time: LockTime::ZERO,
        input: vec![TxIn {
            previous_output: OutPoint {
                txid: funding_txid,
                vout,
            },
            script_sig: ScriptBuf::new(),
            sequence: Sequence::MAX,
            witness: Witness::new(),
        }],
        output: vec![TxOut {
            value,
            script_pubkey,
        }],
    };
    let sighash = SighashCache::new(&tx)
        .legacy_signature_hash(0, &p2pkh, EcdsaSighashType::All.to_u32())
        .map_err(|e| format!("sighash: {e}"))?;
    let sig = secp.sign_ecdsa(&Message::from_digest(sighash.to_byte_array()), &sk);
    let mut sig_bytes = sig.serialize_der().to_vec();
    sig_bytes.push(EcdsaSighashType::All.to_u32() as u8);
    tx.input[0].script_sig = bitcoin::script::Builder::new()
        .push_slice(bitcoin::script::PushBytesBuf::try_from(sig_bytes).unwrap())
        .push_slice(pk.to_bytes())
        .into_script();
    bitcoin_client.send_raw_transaction(&tx)?;
    Ok(())
}
