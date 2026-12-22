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
use dns_nostr_token::dns_nostr_token::DnsNostrToken;
use name_token::inscription::{Inscription, InscriptionSection};
use name_token::label::Label as NameLabel;
use name_token::ScriptPush;
use serde_json::Value;
use std::fs;
use std::net::TcpListener;
use std::str::FromStr;

pub fn run(
    wallet_cli: &WalletCli<'_>,
    bitcoin_client: &RegtestBitcoinClient,
) -> Result<(), String> {
    let dir = TempWalletDir::new("dns_publish_multisec")?;
    wallet_cli.run_ok(dir.path(), &["wallet", "create"], None)?;

    let addr = RegtestBitcoinClient::parse_regtest_address(&wallet_cli.run_ok(
        dir.path(),
        &["wallet", "address"],
        None,
    )?)?;
    bitcoin_client.fund_address(&addr, Amount::from_btc(0.2).unwrap())?;

    // Mint a seed token to obtain the wallet's 0x6E616D65/0 P2PKH locking script.
    let seed_label = unique_label("seedms");
    let seed_txid_str = wallet_cli.run_ok(
        dir.path(),
        &["wallet", "token-mint", seed_label.as_str()],
        None,
    )?;
    let seed_txid = Txid::from_str(&seed_txid_str)
        .map_err(|e| format!("invalid seed txid `{seed_txid_str}`: {e}"))?;
    let (seed_block_hash, _) = bitcoin_client.mine_one_block()?;
    let seed_tx = bitcoin_client.get_raw_transaction(&seed_txid, &seed_block_hash)?;
    let (_, locking_script) = Inscription::from_txout_with_locking_script(&seed_tx.output[0])
        .ok_or_else(|| "seed output 0 is not an inscription".to_string())?;
    let wallet_p2pkh_0 = locking_script.to_owned();

    // Create two confirmed tokens carrying a foreign dns-nostr pubkey and an unrelated other-proto section.
    let foreign_pk_a = nostr_sdk::Keys::generate().public_key();
    let foreign_pk_b = nostr_sdk::Keys::generate().public_key();
    let label_a = unique_label("multisec");
    let label_b = unique_label("relayfail");
    let other_section = InscriptionSection::new(
        ScriptPush::try_from(b"other-proto".as_slice()).unwrap(),
        vec![ScriptPush::try_from(b"keep-this-payload".as_slice()).unwrap()],
    );
    let ins_a = Inscription {
        label: NameLabel::try_new(label_a.as_bytes().to_vec()).unwrap(),
        sections: vec![
            other_section.clone(),
            InscriptionSection::new(
                ScriptPush::try_from(b"dns-nostr".as_slice()).unwrap(),
                vec![ScriptPush::try_from(foreign_pk_a.to_bytes().as_slice()).unwrap()],
            ),
        ],
    };
    let ins_b = Inscription {
        label: NameLabel::try_new(label_b.as_bytes().to_vec()).unwrap(),
        sections: vec![InscriptionSection::new(
            ScriptPush::try_from(b"dns-nostr".as_slice()).unwrap(),
            vec![ScriptPush::try_from(foreign_pk_b.to_bytes().as_slice()).unwrap()],
        )],
    };
    let s_a = ins_a.to_script_pubkey(&wallet_p2pkh_0).unwrap();
    let s_b = ins_b.to_script_pubkey(&wallet_p2pkh_0).unwrap();

    let secp = Secp256k1::new();
    let ephemeral_sk = SecretKey::from_slice(&[0x53; 32]).unwrap();
    let ephemeral_pk = CompressedPublicKey(ephemeral_sk.public_key(&secp));
    let ephemeral_addr = Address::p2pkh(ephemeral_pk, Network::Regtest);
    let ephemeral_p2pkh = ScriptBuf::new_p2pkh(&ephemeral_pk.pubkey_hash());

    let funding_txid =
        bitcoin_client.fund_address_unconfirmed(&ephemeral_addr, Amount::from_sat(50_000))?;
    let (funding_block_hash, _) = bitcoin_client.mine_one_block()?;
    let funding_tx = bitcoin_client.get_raw_transaction(&funding_txid, &funding_block_hash)?;
    let funding_vout = funding_tx
        .output
        .iter()
        .position(|out| out.script_pubkey == ephemeral_p2pkh)
        .ok_or_else(|| "ephemeral funding output not found".to_string())? as u32;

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
                script_pubkey: s_a,
            },
            TxOut {
                value: Amount::from_sat(10_000),
                script_pubkey: s_b,
            },
        ],
    };
    let sighash = SighashCache::new(&tx)
        .legacy_signature_hash(0, &ephemeral_p2pkh, EcdsaSighashType::All.to_u32())
        .unwrap();
    let sig = secp.sign_ecdsa(
        &Message::from_digest(sighash.to_byte_array()),
        &ephemeral_sk,
    );
    let mut sig_bytes = sig.serialize_der().to_vec();
    sig_bytes.push(EcdsaSighashType::All.to_u32() as u8);
    tx.input[0].script_sig = bitcoin::script::Builder::new()
        .push_slice(bitcoin::script::PushBytesBuf::try_from(sig_bytes).unwrap())
        .push_slice(ephemeral_pk.to_bytes())
        .into_script();
    bitcoin_client.send_raw_transaction(&tx)?;
    bitcoin_client.mine_one_block()?;

    let zone_path = dir.path().join("valid.zone");
    fs::write(
        &zone_path,
        "@ IN SOA . admin.example.com. 1 3600 600 86400 300\ntext IN TXT \"ok\"\n",
    )
    .map_err(|e| format!("failed to write zone file: {e}"))?;
    let zone_str = zone_path.to_string_lossy().to_string();

    // (a) Auto-update multi-section token and verify other-proto is preserved & dns-nostr updated.
    let pub_a_raw = wallet_cli.run_ok(
        dir.path(),
        &["wallet", "dns-publish", label_a.as_str(), "--zone-file", &zone_str],
        None,
    )?;
    let pub_a_json: Value =
        serde_json::from_str(&pub_a_raw).map_err(|e| format!("invalid json `{pub_a_raw}`: {e}"))?;
    let txid_a_str = pub_a_json["bitcoin_txid"]
        .as_str()
        .ok_or_else(|| format!("expected non-null bitcoin_txid in `{pub_a_raw}`"))?;
    let txid_a =
        Txid::from_str(txid_a_str).map_err(|e| format!("invalid txid `{txid_a_str}`: {e}"))?;
    let (block_a, _) = bitcoin_client.mine_one_block()?;
    let mined_a = bitcoin_client.get_raw_transaction(&txid_a, &block_a)?;
    let out0_ins = Inscription::from_txout(&mined_a.output[0])
        .ok_or_else(|| "mined self-update output 0 is not an inscription".to_string())?;
    if out0_ins.sections.len() != 2 || out0_ins.sections[0] != other_section {
        return Err(format!(
            "expected other-proto section preserved at index 0, got {:?}",
            out0_ins.sections
        ));
    }
    let updated_token = DnsNostrToken::try_from_inscription(&out0_ins)
        .map_err(|e| format!("updated inscription failed DnsNostrToken parse: {e:?}"))?;
    if updated_token.nostr_pubkey == foreign_pk_a {
        return Err("expected dns-nostr pubkey to be replaced with wallet key".into());
    }

    // (b) Auto-update against a closed local port reports bitcoin_txid & recovery guidance.
    let listener =
        TcpListener::bind("127.0.0.1:0").map_err(|e| format!("bind ephemeral port: {e}"))?;
    let closed_port = listener
        .local_addr()
        .map_err(|e| format!("local_addr: {e}"))?
        .port();
    drop(listener);
    let dead_relay = format!("ws://127.0.0.1:{closed_port}");
    let fail_out = wallet_cli.run_with_relay_override(
        dir.path(),
        &dead_relay,
        &["wallet", "dns-publish", label_b.as_str(), "--zone-file", &zone_str],
    )?;
    if fail_out.status.success() {
        return Err("expected dns-publish against closed relay port to fail".into());
    }
    let stderr = String::from_utf8_lossy(&fail_out.stderr);
    if !stderr.contains("was broadcast and saved, but publishing the DNS zone event to Nostr failed")
        || !stderr.contains("Wait for 1 Bitcoin confirmation and re-run")
    {
        return Err(format!("unexpected relay-failure stderr: {stderr}"));
    }

    bitcoin_client.mine_one_block()?;
    let recovery_raw = wallet_cli.run_ok(
        dir.path(),
        &["wallet", "dns-publish", label_b.as_str(), "--zone-file", &zone_str],
        None,
    )?;
    let recovery_json: Value = serde_json::from_str(&recovery_raw)
        .map_err(|e| format!("invalid json `{recovery_raw}`: {e}"))?;
    if !recovery_json["bitcoin_txid"].is_null() {
        return Err(format!(
            "expected no-transaction fast path after recovery, got `{recovery_raw}`"
        ));
    }

    Ok(())
}
