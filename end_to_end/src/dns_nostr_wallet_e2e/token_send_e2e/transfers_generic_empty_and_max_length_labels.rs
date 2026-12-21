use super::super::utils::{temp_wallet_dir::TempWalletDir, wallet_cli::WalletCli};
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
    let sender_dir = TempWalletDir::new("token_send_generic_sender")?;
    let recipient_dir = TempWalletDir::new("token_send_generic_recipient")?;
    wallet_cli.run_ok(sender_dir.path(), &["wallet", "create"], None)?;
    wallet_cli.run_ok(recipient_dir.path(), &["wallet", "create"], None)?;

    let sender_btc_addr = RegtestBitcoinClient::parse_regtest_address(&wallet_cli.run_ok(
        sender_dir.path(),
        &["wallet", "address"],
        None,
    )?)?;
    bitcoin_client.fund_address(&sender_btc_addr, Amount::from_btc(0.1).unwrap())?;

    let sender_token_addr = wallet_cli.token_address(sender_dir.path())?;
    let recipient_token_addr = wallet_cli.token_address(recipient_dir.path())?;
    let encoded = sender_token_addr
        .strip_prefix("name-token:")
        .ok_or_else(|| "missing prefix".to_string())?;
    let sender_p2pkh = encoded
        .parse::<Address<_>>()
        .map_err(|e| format!("addr: {e}"))?
        .require_network(Network::Regtest)
        .map_err(|e| format!("net: {e}"))?
        .script_pubkey();

    let max_label = "m".repeat(520);
    let labels = ["My Label!".to_string(), String::new(), max_label.clone()];
    for (idx, label) in labels.iter().enumerate() {
        let ins = Inscription {
            label: NameLabel::try_new(label.as_bytes().to_vec())
                .map_err(|e| format!("label: {e}"))?,
            sections: vec![],
        };
        let script = ins
            .to_script_pubkey(&sender_p2pkh)
            .map_err(|e| format!("script: {e}"))?;
        let value = script.minimal_non_dust();
        fund_inscribed_output(bitcoin_client, 0x61 + idx as u8, script, value)?;
    }
    bitcoin_client.mine_one_block()?;

    for label in &labels {
        wallet_cli.token_send(sender_dir.path(), &recipient_token_addr, label)?;
    }
    bitcoin_client.mine_one_block()?;

    let list: Value = serde_json::from_str(&wallet_cli.run_ok(
        recipient_dir.path(),
        &["wallet", "token-list"],
        None,
    )?)
    .map_err(|e| format!("json: {e}"))?;
    let arr = list.as_array().ok_or_else(|| "expected array".to_string())?;
    for label in &labels {
        if !arr.iter().any(|item| item["label"] == label.as_str()) {
            return Err(format!(
                "expected transferred label (len={}) in recipient list: {list}",
                label.len()
            ));
        }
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

    let funding_txid = bitcoin_client.fund_address_unconfirmed(&addr, value + Amount::from_sat(5_000))?;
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
        output: vec![TxOut { value, script_pubkey }],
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
