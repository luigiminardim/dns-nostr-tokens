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
    TxIn, TxOut, Txid, Witness,
};
use name_token::inscription::Inscription;
use name_token::label::Label as NameLabel;
use serde_json::Value;
use std::fs;
use std::str::FromStr;

pub fn run(
    wallet_cli: &WalletCli<'_>,
    bitcoin_client: &RegtestBitcoinClient,
) -> Result<(), String> {
    let dir = TempWalletDir::new("token_list_generic")?;
    wallet_cli.run_ok(dir.path(), &["wallet", "create"], None)?;

    let addr_raw = wallet_cli.run_ok(dir.path(), &["wallet", "address"], None)?;
    let addr = RegtestBitcoinClient::parse_regtest_address(&addr_raw)?;
    bitcoin_client.fund_address(&addr, Amount::from_btc(0.1).unwrap())?;

    // Mint one seed token so we can extract the wallet's 0x6E616D65/0 P2PKH locking script
    // from the confirmed transaction on regtest.
    let seed_label = unique_label("seed");
    let seed_txid_str = wallet_cli.run_ok(
        dir.path(),
        &["wallet", "token-mint", seed_label.as_str()],
        None,
    )?;
    let seed_txid = Txid::from_str(&seed_txid_str)
        .map_err(|error| format!("invalid seed txid `{seed_txid_str}`: {error}"))?;
    let (seed_block_hash, _) = bitcoin_client.mine_one_block()?;
    let seed_tx = bitcoin_client.get_raw_transaction(&seed_txid, &seed_block_hash)?;
    let (_, locking_script) = Inscription::from_txout_with_locking_script(&seed_tx.output[0])
        .ok_or_else(|| "seed mint tx output 0 did not parse as an inscription".to_string())?;
    let wallet_p2pkh_0 = locking_script.to_owned();

    // Fund an ephemeral P2PKH UTXO and spend it into two generic inscriptions locked to wallet_p2pkh_0.
    let secp = Secp256k1::new();
    let ephemeral_sk = SecretKey::from_slice(&[0x42; 32])
        .map_err(|error| format!("invalid ephemeral key: {error}"))?;
    let ephemeral_pk = CompressedPublicKey(ephemeral_sk.public_key(&secp));
    let ephemeral_addr = Address::p2pkh(ephemeral_pk, Network::Regtest);
    let ephemeral_p2pkh = ScriptBuf::new_p2pkh(&ephemeral_pk.pubkey_hash());

    let funding_amount = Amount::from_sat(50_000);
    let funding_txid = bitcoin_client.fund_address_unconfirmed(&ephemeral_addr, funding_amount)?;
    let (funding_block_hash, _) = bitcoin_client.mine_one_block()?;
    let funding_tx = bitcoin_client.get_raw_transaction(&funding_txid, &funding_block_hash)?;
    let funding_vout = funding_tx
        .output
        .iter()
        .position(|out| out.script_pubkey == ephemeral_p2pkh)
        .ok_or_else(|| "ephemeral funding output not found".to_string())?
        as u32;

    let nameonly_label = unique_label("nameonly");
    let ins_name_only = Inscription {
        label: NameLabel::try_new(nameonly_label.as_bytes().to_vec())
            .map_err(|error| format!("invalid name-only label: {error}"))?,
        sections: vec![],
    };
    let ins_non_utf8 = Inscription {
        label: NameLabel::try_new(vec![0xFF, 0xFE])
            .map_err(|error| format!("invalid non-utf8 label: {error}"))?,
        sections: vec![],
    };
    let s0 = ins_name_only
        .to_script_pubkey(&wallet_p2pkh_0)
        .map_err(|error| format!("failed to build name-only script: {error}"))?;
    let s1 = ins_non_utf8
        .to_script_pubkey(&wallet_p2pkh_0)
        .map_err(|error| format!("failed to build non-utf8 script: {error}"))?;

    let mut tx = Transaction {
        version: Version::TWO,
        lock_time: LockTime::ZERO,
        input: vec![TxIn {
            previous_output: OutPoint {
                txid: funding_txid,
                vout: funding_vout,
            },
            script_sig: ScriptBuf::new(),
            sequence: Sequence::MAX,
            witness: Witness::new(),
        }],
        output: vec![
            TxOut {
                value: Amount::from_sat(10_000),
                script_pubkey: s0,
            },
            TxOut {
                value: Amount::from_sat(10_000),
                script_pubkey: s1,
            },
        ],
    };
    let sighash = SighashCache::new(&tx)
        .legacy_signature_hash(0, &ephemeral_p2pkh, EcdsaSighashType::All.to_u32())
        .map_err(|error| format!("failed to compute legacy sighash: {error}"))?;
    let sig = secp.sign_ecdsa(
        &Message::from_digest(sighash.to_byte_array()),
        &ephemeral_sk,
    );
    let mut sig_bytes = sig.serialize_der().to_vec();
    sig_bytes.push(EcdsaSighashType::All.to_u32() as u8);
    let mut script_sig = bitcoin::script::Builder::new();
    script_sig = script_sig
        .push_slice(bitcoin::script::PushBytesBuf::try_from(sig_bytes).unwrap())
        .push_slice(ephemeral_pk.to_bytes());
    tx.input[0].script_sig = script_sig.into_script();

    let generic_txid = bitcoin_client.send_raw_transaction(&tx)?;
    bitcoin_client.mine_one_block()?;

    // 1. Verify wallet token-list discovers all 3 tokens, ordered by (derivation_index, txid, vout).
    let list_raw = wallet_cli.run_ok(dir.path(), &["wallet", "token-list"], None)?;
    let parsed: Value =
        serde_json::from_str(&list_raw).map_err(|error| format!("invalid json: {error}"))?;
    let items = parsed
        .as_array()
        .ok_or_else(|| format!("expected array: {list_raw}"))?;
    if items.len() != 3 {
        return Err(format!(
            "expected 3 active tokens, got {}: {list_raw}",
            items.len()
        ));
    }

    let mut expected_pairs = [
        (seed_txid.to_string(), 0u32, Some(seed_label.as_str())),
        (
            generic_txid.to_string(),
            0u32,
            Some(nameonly_label.as_str()),
        ),
        (generic_txid.to_string(), 1u32, None),
    ];
    expected_pairs.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    for (item, (exp_txid, exp_vout, exp_label)) in items.iter().zip(expected_pairs.iter()) {
        let exp_outpoint = format!("{exp_txid}:{exp_vout}");
        if item["outpoint"] != exp_outpoint {
            return Err(format!(
                "expected outpoint `{exp_outpoint}`, got `{}` in {list_raw}",
                item["outpoint"]
            ));
        }
        match exp_label {
            Some(lbl) if *lbl == nameonly_label.as_str() => {
                if item["label"] != *lbl || !item["nostr_pubkey"].is_null() {
                    return Err(format!("unexpected name-only item: {item}"));
                }
            }
            Some(lbl) => {
                if item["label"] != *lbl || item["nostr_pubkey"].is_null() {
                    return Err(format!("unexpected seed DNS item: {item}"));
                }
            }
            None => {
                if !item["label"].is_null()
                    || item["label_hex"] != "fffe"
                    || !item["nostr_pubkey"].is_null()
                {
                    return Err(format!("unexpected non-utf8 item: {item}"));
                }
            }
        }
    }

    // 2. wallet token-mint <nameonly_label> fails as duplicate active label
    let dup_out = wallet_cli.run(
        dir.path(),
        None,
        &["wallet", "token-mint", nameonly_label.as_str()],
        None,
    )?;
    if dup_out.status.success() {
        return Err("expected duplicate token-mint to fail for active name-only token".to_string());
    }
    let dup_err = String::from_utf8_lossy(&dup_out.stderr);
    if !dup_err.contains("already globally registered on-chain") {
        return Err(format!("unexpected duplicate mint stderr: {dup_err}"));
    }

    // 3. wallet dns-publish <nameonly_label> auto-updates the confirmed name-only root and binds nostr_pubkey.
    let zone_path = dir.path().join("valid.zone");
    fs::write(
        &zone_path,
        "@ IN SOA . admin.example.com. 1 3600 600 86400 300\ntext IN TXT \"hi\"\n",
    )
    .map_err(|error| format!("failed to write zone file: {error}"))?;
    let pub_out = wallet_cli.run_ok(
        dir.path(),
        &[
            "wallet",
            "dns-publish",
            nameonly_label.as_str(),
            "--zone-file",
            &zone_path.to_string_lossy(),
        ],
        None,
    )?;
    let pub_json: Value =
        serde_json::from_str(&pub_out).map_err(|error| format!("invalid json `{pub_out}`: {error}"))?;
    let update_txid = pub_json["bitcoin_txid"]
        .as_str()
        .ok_or_else(|| format!("expected non-null bitcoin_txid in `{pub_out}`"))?;
    if update_txid.len() != 64 {
        return Err(format!("expected 64-char bitcoin_txid, got `{update_txid}`"));
    }

    bitcoin_client.mine_one_block()?;
    let updated_raw = wallet_cli.run_ok(dir.path(), &["wallet", "token-list"], None)?;
    let updated_items: Value =
        serde_json::from_str(&updated_raw).map_err(|error| format!("invalid json: {error}"))?;
    let updated_entry = updated_items
        .as_array()
        .ok_or_else(|| format!("expected array: {updated_raw}"))?
        .iter()
        .find(|item| item["label"] == nameonly_label.as_str())
        .ok_or_else(|| format!("name-only token missing after auto-update: {updated_raw}"))?;
    if updated_entry["nostr_pubkey"].is_null() {
        return Err(format!(
            "expected nostr_pubkey to be bound after auto-update: {updated_entry}"
        ));
    }

    Ok(())
}
