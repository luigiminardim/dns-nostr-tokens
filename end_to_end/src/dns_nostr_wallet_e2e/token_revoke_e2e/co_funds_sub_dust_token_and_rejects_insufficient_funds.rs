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

pub fn run(
    wallet_cli: &WalletCli<'_>,
    bitcoin_client: &RegtestBitcoinClient,
) -> Result<(), String> {
    let wallet_dir = TempWalletDir::new("token_revoke_cofund")?;
    wallet_cli.run_ok(wallet_dir.path(), &["wallet", "create"], None)?;

    let token_addr = wallet_cli.token_address(wallet_dir.path())?;
    let encoded = token_addr
        .strip_prefix("name-token:")
        .ok_or_else(|| "missing prefix".to_string())?;
    let p2pkh = encoded
        .parse::<Address<_>>()
        .map_err(|e| format!("addr: {e}"))?
        .require_network(Network::Regtest)
        .map_err(|e| format!("net: {e}"))?
        .script_pubkey();

    let label = unique_label("lowval");
    let ins = Inscription {
        label: NameLabel::try_new(label.as_bytes().to_vec()).map_err(|e| format!("label: {e}"))?,
        sections: vec![],
    };
    let script = ins.to_script_pubkey(&p2pkh).map_err(|e| format!("script: {e}"))?;
    // 400 sats is below the 0-input legacy minimum (190 + 294 = 484 sats at 1 sat/vB).
    fund_inscribed_output(bitcoin_client, 0x91, script, Amount::from_sat(400))?;
    bitcoin_client.mine_one_block()?;

    // With 0 BIP 84 balance, revocation fails with InsufficientFunds (no OP_RETURN burn).
    let fail_out = wallet_cli.run(
        wallet_dir.path(),
        None,
        &["wallet", "token-revoke", label.as_str()],
        None,
    )?;
    if fail_out.status.success() {
        return Err("expected low-value revoke with 0 BIP 84 balance to fail".to_string());
    }
    let stderr = String::from_utf8_lossy(&fail_out.stderr);
    if !stderr.contains("insufficient funds") || !stderr.contains("no burning") {
        return Err(format!("unexpected insufficient funds stderr: {stderr}"));
    }

    // Token must still be listed after failed revocation.
    let list_before: Value = serde_json::from_str(&wallet_cli.run_ok(
        wallet_dir.path(),
        &["wallet", "token-list"],
        None,
    )?)
    .map_err(|e| format!("json: {e}"))?;
    if !list_before
        .as_array()
        .is_some_and(|arr| arr.iter().any(|item| item["label"] == label.as_str()))
    {
        return Err(format!("expected `{label}` still active: {list_before}"));
    }

    // Fund BIP 84 balance and verify co-funded hybrid SegWit revocation succeeds.
    let btc_addr = RegtestBitcoinClient::parse_regtest_address(&wallet_cli.run_ok(
        wallet_dir.path(),
        &["wallet", "address"],
        None,
    )?)?;
    bitcoin_client.fund_address(&btc_addr, Amount::from_sat(50_000))?;

    let revoke_txid = wallet_cli.token_revoke(wallet_dir.path(), label.as_str())?;
    let (block_hash, _) = bitcoin_client.mine_one_block()?;
    let txid = revoke_txid
        .parse()
        .map_err(|e| format!("invalid txid `{revoke_txid}`: {e}"))?;
    let raw_tx = bitcoin_client.get_raw_transaction(&txid, &block_hash)?;
    if raw_tx.input.len() != 2 || raw_tx.output.len() != 1 {
        return Err(format!(
            "expected 2-input 1-output co-funded revoke tx, got {} in / {} out",
            raw_tx.input.len(),
            raw_tx.output.len()
        ));
    }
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
