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
    let sender_dir = TempWalletDir::new("token_send_overfunded_sender")?;
    let recipient_dir = TempWalletDir::new("token_send_overfunded_recipient")?;
    wallet_cli.run_ok(sender_dir.path(), &["wallet", "create"], None)?;
    wallet_cli.run_ok(recipient_dir.path(), &["wallet", "create"], None)?;

    let sender_token_addr = wallet_cli.token_address(sender_dir.path())?;
    let recipient_token_addr = wallet_cli.token_address(recipient_dir.path())?;
    let sender_p2pkh = p2pkh_script_from_name_token_addr(&sender_token_addr)?;

    let label_change = unique_label("ovfchg");
    let label_exact = unique_label("ovfexc");
    let ins_change = Inscription {
        label: NameLabel::try_new(label_change.as_bytes().to_vec())
            .map_err(|e| format!("invalid label: {e}"))?,
        sections: vec![],
    };
    let ins_exact = Inscription {
        label: NameLabel::try_new(label_exact.as_bytes().to_vec())
            .map_err(|e| format!("invalid label: {e}"))?,
        sections: vec![],
    };

    // Sender has ZERO BIP 84 funds; send two over-funded tokens directly to sender's P2PKH.
    let s_change = ins_change
        .to_script_pubkey(&sender_p2pkh)
        .map_err(|e| format!("script error: {e}"))?;
    let s_exact = ins_exact
        .to_script_pubkey(&sender_p2pkh)
        .map_err(|e| format!("script error: {e}"))?;
    let out0_script_exact = ins_exact
        .to_script_pubkey(&p2pkh_script_from_name_token_addr(&recipient_token_addr)?)
        .map_err(|e| format!("script error: {e}"))?;
    let out0_dust = out0_script_exact.minimal_non_dust();
    let fee_rate = bitcoin_client.estimate_fee_rate()?;
    // Exact 1-in 1-out legacy P2PKH transfer weight:
    // version(4) + in_count(1) + out_count(1) + locktime(4) + p2pkh_in(149) + (8 + varint(len) + len)
    let out0_len = out0_script_exact.len() as u64;
    let out0_varint = if out0_len <= 0xFC { 1 } else { 3 };
    let vbytes_1_1 = 10 + 149 + 8 + out0_varint + out0_len;
    let fee_1_1 = fee_rate
        .fee_wu(bitcoin::Weight::from_non_witness_data_size(vbytes_1_1))
        .unwrap_or(Amount::from_sat(250));

    fund_inscribed_output(bitcoin_client, 0x51, s_change, Amount::from_sat(50_000))?;
    fund_inscribed_output(bitcoin_client, 0x52, s_exact, out0_dust + fee_1_1)?;
    bitcoin_client.mine_one_block()?;

    // Run exact (no-change) transfer FIRST while sender still has zero BIP 84 UTXOs.
    let txid_exact = wallet_cli.token_send(
        sender_dir.path(),
        &recipient_token_addr,
        label_exact.as_str(),
    )?;
    let (block_exact, _) = bitcoin_client.mine_one_block()?;
    let tx_exact = bitcoin_client.get_raw_transaction(
        &txid_exact.parse().map_err(|e| format!("txid: {e}"))?,
        &block_exact,
    )?;
    if tx_exact.input.len() != 1 || tx_exact.output.len() != 1 {
        return Err(format!(
            "expected 1-in 1-out overfunded transfer without change, got {} in / {} out",
            tx_exact.input.len(),
            tx_exact.output.len()
        ));
    }

    let txid_change = wallet_cli.token_send(
        sender_dir.path(),
        &recipient_token_addr,
        label_change.as_str(),
    )?;
    let (block_change, _) = bitcoin_client.mine_one_block()?;
    let tx_change = bitcoin_client.get_raw_transaction(
        &txid_change.parse().map_err(|e| format!("txid: {e}"))?,
        &block_change,
    )?;
    if tx_change.input.len() != 1 || tx_change.output.len() != 2 {
        return Err(format!(
            "expected 1-in 2-out overfunded transfer with change, got {} in / {} out",
            tx_change.input.len(),
            tx_change.output.len()
        ));
    }

    let list: Value = serde_json::from_str(&wallet_cli.run_ok(
        recipient_dir.path(),
        &["wallet", "token-list"],
        None,
    )?)
    .map_err(|e| format!("invalid json: {e}"))?;
    let arr = list.as_array().ok_or_else(|| "expected array".to_string())?;
    for expected in [label_change.as_str(), label_exact.as_str()] {
        if !arr.iter().any(|item| item["label"] == expected && item["validity"] == "valid") {
            return Err(format!("expected `{expected}` valid in recipient list: {list}"));
        }
    }
    Ok(())
}

fn p2pkh_script_from_name_token_addr(raw: &str) -> Result<ScriptBuf, String> {
    let encoded = raw
        .strip_prefix("name-token:")
        .ok_or_else(|| format!("missing prefix in `{raw}`"))?;
    let addr = encoded
        .parse::<Address<_>>()
        .map_err(|e| format!("invalid address: {e}"))?
        .require_network(Network::Regtest)
        .map_err(|e| format!("wrong network: {e}"))?;
    Ok(addr.script_pubkey())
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
