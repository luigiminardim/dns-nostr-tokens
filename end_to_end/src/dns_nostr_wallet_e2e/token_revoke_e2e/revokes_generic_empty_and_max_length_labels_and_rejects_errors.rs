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
    let empty_dir = TempWalletDir::new("token_revoke_uninit")?;
    let uninit = wallet_cli.run(empty_dir.path(), None, &["wallet", "token-revoke", "alice"], None)?;
    if uninit.status.success() {
        return Err("expected uninitialized wallet revoke to fail".to_string());
    }

    let wallet_dir = TempWalletDir::new("token_revoke_generic")?;
    wallet_cli.run_ok(wallet_dir.path(), &["wallet", "create"], None)?;

    let oversized = "x".repeat(521);
    let oversized_out = wallet_cli.run(
        wallet_dir.path(),
        None,
        &["wallet", "token-revoke", &oversized],
        None,
    )?;
    if oversized_out.status.success() {
        return Err("expected >520-byte label revoke to fail".to_string());
    }

    let flag_out = wallet_cli.run(
        wallet_dir.path(),
        None,
        &["wallet", "token-revoke", "alice", "--yes"],
        None,
    )?;
    if flag_out.status.success() {
        return Err("expected unknown flag --yes to be rejected".to_string());
    }

    let unowned_out = wallet_cli.run(
        wallet_dir.path(),
        None,
        &["wallet", "token-revoke", "doesnotexist"],
        None,
    )?;
    if unowned_out.status.success() {
        return Err("expected unowned label revoke to fail".to_string());
    }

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

    let max_label = "r".repeat(520);
    let labels = ["My Label!".to_string(), String::new(), max_label];
    for (idx, label) in labels.iter().enumerate() {
        let ins = Inscription {
            label: NameLabel::try_new(label.as_bytes().to_vec())
                .map_err(|e| format!("label: {e}"))?,
            sections: vec![],
        };
        let script = ins.to_script_pubkey(&p2pkh).map_err(|e| format!("script: {e}"))?;
        let value = script.minimal_non_dust().max(Amount::from_sat(10_000));
        fund_inscribed_output(bitcoin_client, 0xa1 + idx as u8, script, value)?;
    }
    bitcoin_client.mine_one_block()?;

    for label in &labels {
        wallet_cli.token_revoke(wallet_dir.path(), label)?;
    }
    bitcoin_client.mine_one_block()?;

    let after: Value = serde_json::from_str(&wallet_cli.run_ok(
        wallet_dir.path(),
        &["wallet", "token-list"],
        None,
    )?)
    .map_err(|e| format!("json: {e}"))?;
    let arr = after.as_array().ok_or_else(|| "expected array".to_string())?;
    for label in &labels {
        if arr.iter().any(|item| item["label"] == label.as_str()) {
            return Err(format!("expected revoked label (len={}) absent: {after}", label.len()));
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
