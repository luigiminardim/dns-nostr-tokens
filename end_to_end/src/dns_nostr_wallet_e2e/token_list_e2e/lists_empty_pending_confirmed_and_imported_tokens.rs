use super::super::utils::{temp_wallet_dir::TempWalletDir, wallet_cli::WalletCli};
use crate::dns_nostr_server_e2e::utils::labels::unique_label;
use crate::utils::regtest_bitcoin::RegtestBitcoinClient;
use bitcoin::Amount;
use serde_json::Value;

pub fn run(
    wallet_cli: &WalletCli<'_>,
    bitcoin_client: &RegtestBitcoinClient,
) -> Result<(), String> {
    let dir = TempWalletDir::new("token_list_lifecycle")?;
    let create_out = wallet_cli.run_ok(dir.path(), &["wallet", "create"], None)?;
    let mnemonic = create_out
        .lines()
        .last()
        .ok_or_else(|| "missing mnemonic line from wallet create".to_string())?
        .trim()
        .to_string();

    // 1. Empty wallet -> exact "[]"
    let empty_out = wallet_cli.run_ok(dir.path(), &["wallet", "token-list"], None)?;
    if empty_out != "[]" {
        return Err(format!("expected empty `[]`, got `{empty_out}`"));
    }

    // 2. Fund wallet and mint a token (pending in mempool)
    let addr_raw = wallet_cli.run_ok(dir.path(), &["wallet", "address"], None)?;
    let addr = RegtestBitcoinClient::parse_regtest_address(&addr_raw)?;
    bitcoin_client.fund_address(&addr, Amount::from_btc(0.05).unwrap())?;

    let label = unique_label("tl");
    let mint_txid =
        wallet_cli.run_ok(dir.path(), &["wallet", "token-mint", label.as_str()], None)?;

    let pending_raw = wallet_cli.run_ok(dir.path(), &["wallet", "token-list"], None)?;
    assert_single_line(&pending_raw)?;
    let pending_items = parse_json_array(&pending_raw)?;
    if pending_items.len() != 1 {
        return Err(format!(
            "expected 1 pending token, got {}: {pending_raw}",
            pending_items.len()
        ));
    }
    let pending_entry = &pending_items[0];
    assert_eight_keys(pending_entry)?;
    if pending_entry.get("validity").and_then(Value::as_str) != Some("pending") {
        return Err(format!("expected validity `pending`, got: {pending_entry}"));
    }
    if pending_entry["label"] != label.as_str()
        || pending_entry["outpoint"] != format!("{mint_txid}:0")
        || pending_entry["status"] != "pending"
        || !pending_entry["block_height"].is_null()
        || pending_entry["confirmations"] != 0
    {
        return Err(format!("unexpected pending entry: {pending_entry}"));
    }
    let nostr_pubkey = pending_entry["nostr_pubkey"]
        .as_str()
        .ok_or_else(|| format!("expected non-null nostr_pubkey: {pending_entry}"))?
        .to_string();
    if nostr_pubkey.len() != 64 || !nostr_pubkey.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(format!("invalid nostr_pubkey hex: {nostr_pubkey}"));
    }

    // 3. Mine 1 block -> confirmed with 1 confirmation
    let (_, height_1) = bitcoin_client.mine_one_block()?;
    let conf1_raw = wallet_cli.run_ok(dir.path(), &["wallet", "token-list"], None)?;
    assert_single_line(&conf1_raw)?;
    let conf1_items = parse_json_array(&conf1_raw)?;
    if conf1_items.len() != 1
        || conf1_items[0]["status"] != "confirmed"
        || conf1_items[0]["block_height"] != height_1
        || conf1_items[0]["confirmations"] != 1
        || conf1_items[0]["nostr_pubkey"] != nostr_pubkey
    {
        return Err(format!("unexpected 1-conf entry: {conf1_raw}"));
    }

    // 4. Mine 1 more block -> confirmations: 2
    bitcoin_client.mine_one_block()?;
    let conf2_raw = wallet_cli.run_ok(dir.path(), &["wallet", "token-list"], None)?;
    let conf2_items = parse_json_array(&conf2_raw)?;
    if conf2_items.len() != 1
        || conf2_items[0]["block_height"] != height_1
        || conf2_items[0]["confirmations"] != 2
    {
        return Err(format!("unexpected 2-conf entry: {conf2_raw}"));
    }

    // 5. Import same mnemonic into fresh TempWalletDir -> identical token-list output
    let import_dir = TempWalletDir::new("token_list_imported")?;
    let words: Vec<&str> = mnemonic.split_whitespace().collect();
    let mut import_args = vec!["wallet", "import"];
    import_args.extend(words);
    wallet_cli.run_ok(import_dir.path(), &import_args, None)?;

    let imported_raw = wallet_cli.run_ok(import_dir.path(), &["wallet", "token-list"], None)?;
    if imported_raw != conf2_raw {
        return Err(format!(
            "imported wallet token-list `{imported_raw}` != original `{conf2_raw}`"
        ));
    }
    Ok(())
}

fn assert_single_line(raw: &str) -> Result<(), String> {
    if raw.contains('\n') || raw.contains('\r') {
        return Err(format!("expected single-line JSON output, got: {raw}"));
    }
    Ok(())
}

fn parse_json_array(raw: &str) -> Result<Vec<Value>, String> {
    let value: Value =
        serde_json::from_str(raw).map_err(|error| format!("invalid JSON `{raw}`: {error}"))?;
    value
        .as_array()
        .cloned()
        .ok_or_else(|| format!("expected JSON array, got: {raw}"))
}

fn assert_eight_keys(entry: &Value) -> Result<(), String> {
    let obj = entry
        .as_object()
        .ok_or_else(|| format!("expected JSON object, got: {entry}"))?;
    if obj.len() != 8 {
        return Err(format!("expected 8 keys in {entry}, found {}", obj.len()));
    }
    if obj.contains_key("derivation_index") {
        return Err(format!("derivation_index must not be exposed: {entry}"));
    }
    for key in [
        "label",
        "label_hex",
        "outpoint",
        "status",
        "validity",
        "block_height",
        "confirmations",
        "nostr_pubkey",
    ] {
        if !obj.contains_key(key) {
            return Err(format!("missing key `{key}` in {entry}"));
        }
    }
    Ok(())
}
