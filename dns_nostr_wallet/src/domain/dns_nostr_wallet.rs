use crate::domain::dns_nostr_token_output::{
    DnsNostrTokenOutput, StagedTokenChanges, TokenOutputStatus,
};
use crate::domain::key_derivation_policy::{KeyDerivationError, KeyDerivationPolicy};
use bdk_wallet::chain::{BlockId, ChainPosition, CheckPoint, Merge};
use bdk_wallet::error::CreateTxError;
use bdk_wallet::{AddressInfo, ChangeSet, KeychainKind, SignOptions, TxOrdering, Update};
use bip39::Mnemonic;
use bitcoin::bip32::Xpriv;
use bitcoin::secp256k1::Secp256k1;
use bitcoin::{
    Address, Amount, Block, BlockHash, CompressedPublicKey, FeeRate, Network, OutPoint, Psbt,
    ScriptBuf, Transaction, TxOut, Txid,
};
use dns_nostr_token::dns_nostr_token::DnsNostrToken;
use dns_nostr_token::label::Label;
use dns_nostr_token::{InscriptionScriptError, MintTransactionError};
use std::collections::{HashMap, HashSet};
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WalletError {
    BdkCreate(String),
    Bip32(bitcoin::bip32::Error),
    ChainUpdate(String),
    InsufficientFunds {
        needed: Amount,
        available: Amount,
        immature: Amount,
    },
    TxBuild(String),
    Signing(String),
    Finalization(String),
    LabelAlreadyMinted(Label),
    KeyDerivation(KeyDerivationError),
    InscriptionScript(InscriptionScriptError),
    MintLayout(MintTransactionError),
}

impl From<bitcoin::bip32::Error> for WalletError {
    fn from(error: bitcoin::bip32::Error) -> Self {
        Self::Bip32(error)
    }
}

impl From<KeyDerivationError> for WalletError {
    fn from(error: KeyDerivationError) -> Self {
        Self::KeyDerivation(error)
    }
}

impl From<InscriptionScriptError> for WalletError {
    fn from(error: InscriptionScriptError) -> Self {
        Self::InscriptionScript(error)
    }
}

impl From<MintTransactionError> for WalletError {
    fn from(error: MintTransactionError) -> Self {
        Self::MintLayout(error)
    }
}

impl fmt::Display for WalletError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BdkCreate(error) => write!(formatter, "failed to initialize BDK wallet: {error}"),
            Self::Bip32(error) => write!(formatter, "BIP32 key derivation error: {error}"),
            Self::ChainUpdate(error) => write!(formatter, "failed to update wallet chain: {error}"),
            Self::InsufficientFunds {
                needed,
                available,
                immature,
            } => write!(
                formatter,
                "insufficient funds: needed {needed}, available {available}, immature {immature}"
            ),
            Self::TxBuild(error) => write!(formatter, "failed to build transaction: {error}"),
            Self::Signing(error) => write!(formatter, "failed to sign transaction: {error}"),
            Self::Finalization(error) => {
                write!(formatter, "failed to finalize transaction: {error}")
            }
            Self::LabelAlreadyMinted(label) => {
                write!(formatter, "label `{label}` is already minted in this wallet")
            }
            Self::KeyDerivation(error) => write!(formatter, "key derivation error: {error}"),
            Self::InscriptionScript(error) => {
                write!(formatter, "invalid inscription script: {error}")
            }
            Self::MintLayout(error) => {
                write!(formatter, "mint transaction layout check failed: {error}")
            }
        }
    }
}

impl std::error::Error for WalletError {}

/// A signed mint transaction paired with its pending Token UTXO metadata, ready to broadcast.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedMint {
    pub transaction: Transaction,
    pub token_output: DnsNostrTokenOutput,
}

/// The DNS-Nostr Wallet aggregate root.
///
/// Wraps an in-memory `bdk_wallet::Wallet` for BIP 84 address management, chain sync,
/// balance queries, transaction signing, and staged `ChangeSet` tracking alongside
/// the wallet's `master_key: Xpriv` and owned DNS-Nostr Token UTXOs.
///
/// Master keys and descriptors remain strictly private.
pub struct DnsNostrWallet {
    bdk_wallet: bdk_wallet::Wallet,
    master_key: Xpriv,
    token_outputs: Vec<DnsNostrTokenOutput>,
    next_token_derivation_index: u32,
    staged_token_changes: StagedTokenChanges,
}

impl DnsNostrWallet {
    /// Initializes a new in-memory wallet with BIP 84 descriptors from `KeyDerivationPolicy`,
    /// staging the initial creation `ChangeSet` inside `bdk_wallet`.
    pub fn new(mnemonic: &Mnemonic, network: Network) -> Result<Self, WalletError> {
        const NO_PASSPHRASE: &str = "";
        let seed = mnemonic.to_seed(NO_PASSPHRASE);
        let master_key = Xpriv::new_master(network, &seed)?;

        let bdk_wallet = bdk_wallet::Wallet::create(
            KeyDerivationPolicy::bitcoin_external_descriptor(&master_key),
            KeyDerivationPolicy::bitcoin_internal_descriptor(&master_key),
        )
        .network(network)
        .create_wallet_no_persist()
        .map_err(|error| WalletError::BdkCreate(error.to_string()))?;

        Ok(Self {
            bdk_wallet,
            master_key,
            token_outputs: Vec::new(),
            next_token_derivation_index: 0,
            staged_token_changes: StagedTokenChanges::default(),
        })
    }

    /// Reconstructs a wallet entity from a persisted BDK wallet, `master_key`,
    /// owned `token_outputs`, and `next_token_derivation_index`.
    pub fn from_loaded(
        bdk_wallet: bdk_wallet::Wallet,
        master_key: Xpriv,
        token_outputs: Vec<DnsNostrTokenOutput>,
        next_token_derivation_index: u32,
    ) -> Self {
        let clamped_next_index = token_outputs
            .iter()
            .map(|output| output.derivation_index.saturating_add(1))
            .max()
            .unwrap_or(0)
            .max(next_token_derivation_index);

        Self {
            bdk_wallet,
            master_key,
            token_outputs,
            next_token_derivation_index: clamped_next_index,
            staged_token_changes: StagedTokenChanges::default(),
        }
    }

    /// Returns the Bitcoin network this wallet is configured for.
    pub fn network(&self) -> Network {
        self.bdk_wallet.network()
    }

    /// Returns the genesis block hash of this wallet's local chain.
    pub fn genesis_hash(&self) -> BlockHash {
        self.bdk_wallet.local_chain().genesis_hash()
    }

    /// Returns the wallet's latest chain checkpoint.
    pub fn latest_checkpoint(&self) -> CheckPoint {
        self.bdk_wallet.latest_checkpoint()
    }

    /// Returns all persisted and newly staged Token UTXOs tracked by this wallet.
    pub fn token_outputs(&self) -> &[DnsNostrTokenOutput] {
        &self.token_outputs
    }

    /// Returns the next monotonic derivation index on chain `m/44'/coin'/0'/0x6E616D65/i`.
    pub fn next_token_derivation_index(&self) -> u32 {
        self.next_token_derivation_index
    }

    /// Returns `true` if any canonical (`Pending` or `Confirmed`) local Token UTXO carries `label`.
    pub fn has_active_token_for_label(&self, label: &Label) -> bool {
        self.token_outputs
            .iter()
            .filter(|output| output.is_canonical())
            .any(|output| {
                output
                    .dns_nostr_token()
                    .is_some_and(|token| &token.label == label)
            })
    }

    /// Returns the deduplicated union of BDK unconfirmed txids and `Pending` Token UTXO txids.
    pub fn unconfirmed_txids(&self) -> Vec<Txid> {
        let mut seen = HashSet::new();
        let mut txids = Vec::new();
        for tx in self
            .bdk_wallet
            .transactions()
            .filter(|tx| tx.chain_position.is_unconfirmed())
        {
            if seen.insert(tx.tx_node.txid) {
                txids.push(tx.tx_node.txid);
            }
        }
        for output in &self.token_outputs {
            if matches!(output.status, TokenOutputStatus::Pending)
                && seen.insert(output.outpoint.txid)
            {
                txids.push(output.outpoint.txid);
            }
        }
        txids
    }

    /// Returns the trusted spendable balance (`confirmed + trusted_pending`).
    pub fn spendable_balance(&self) -> Amount {
        self.bdk_wallet.balance().trusted_spendable()
    }

    /// Reveals the next external BIP 84 receive address and stages the keychain index update.
    pub fn reveal_next_bitcoin_address(&mut self) -> AddressInfo {
        self.bdk_wallet.reveal_next_address(KeychainKind::External)
    }

    /// Anchors the wallet's local chain to the given ascending `BlockId` window without
    /// downloading historical blocks.
    pub fn apply_tip_anchor(&mut self, block_ids: Vec<BlockId>) -> Result<(), WalletError> {
        if block_ids.is_empty() {
            return Ok(());
        }

        let expected_genesis = self.genesis_hash();
        let mut checkpoint = self.bdk_wallet.latest_checkpoint();
        for block_id in block_ids {
            if block_id.height == 0 {
                if block_id.hash != expected_genesis {
                    return Err(WalletError::ChainUpdate(format!(
                        "tip anchor genesis hash ({}) does not match wallet genesis ({expected_genesis})",
                        block_id.hash
                    )));
                }
                continue;
            }
            checkpoint = checkpoint.insert(block_id);
        }

        self.bdk_wallet
            .apply_update(Update {
                chain: Some(checkpoint),
                ..Default::default()
            })
            .map_err(|error| WalletError::ChainUpdate(error.to_string()))
    }

    /// Applies a confirmed block connected to `connected_to` at `height`, rolling back
    /// reorged Token UTXOs and promoting confirmed Token UTXOs atomically after BDK succeeds.
    pub fn apply_block_connected_to(
        &mut self,
        block: &Block,
        height: u32,
        connected_to: BlockId,
    ) -> Result<(), WalletError> {
        let is_reorg = self.bdk_wallet.latest_checkpoint().block_id() != connected_to;
        self.bdk_wallet
            .apply_block_connected_to(block, height, connected_to)
            .map_err(|error| WalletError::ChainUpdate(error.to_string()))?;

        if is_reorg {
            for output in &mut self.token_outputs {
                if matches!(
                    output.status,
                    TokenOutputStatus::Confirmed { block_id, .. }
                        if block_id.height > connected_to.height
                ) {
                    output.status = TokenOutputStatus::Pending;
                    self.staged_token_changes.stage_upsert(output.clone());
                }
            }
        }

        let has_unconfirmed_tokens = self
            .token_outputs
            .iter()
            .any(|output| !matches!(output.status, TokenOutputStatus::Confirmed { .. }));
        if !has_unconfirmed_tokens {
            return Ok(());
        }

        let block_id = BlockId {
            height,
            hash: block.block_hash(),
        };
        let tx_positions: HashMap<Txid, usize> = block
            .txdata
            .iter()
            .enumerate()
            .map(|(blockindex, tx)| (tx.compute_txid(), blockindex))
            .collect();

        for output in &mut self.token_outputs {
            if matches!(output.status, TokenOutputStatus::Confirmed { .. }) {
                continue;
            }
            if let Some(&blockindex) = tx_positions.get(&output.outpoint.txid) {
                output.status = TokenOutputStatus::Confirmed {
                    block_id,
                    blockindex,
                };
                self.staged_token_changes.stage_upsert(output.clone());
            }
        }
        Ok(())
    }

    /// Records evicted unconfirmed transactions with their eviction Unix timestamps (seconds).
    pub fn apply_evicted_txs(&mut self, evicted: Vec<(Txid, u64)>) {
        let evicted_by_txid: HashMap<Txid, u64> = evicted.iter().copied().collect();
        self.bdk_wallet.apply_evicted_txs(evicted);

        for output in &mut self.token_outputs {
            if !matches!(output.status, TokenOutputStatus::Pending) {
                continue;
            }
            if let Some(&evicted_at) = evicted_by_txid.get(&output.outpoint.txid) {
                output.status = TokenOutputStatus::Evicted { evicted_at };
                self.staged_token_changes.stage_upsert(output.clone());
            }
        }
    }

    /// Records a freshly broadcast wallet transaction as unconfirmed at `seen_at` (Unix seconds).
    pub fn record_broadcasted_transaction(&mut self, tx: Transaction, seen_at: u64) {
        self.bdk_wallet.apply_unconfirmed_txs([(tx, seen_at)]);
    }

    /// Builds, verifies, signs, and finalizes a DNS-Nostr Token mint transaction without
    /// advancing `next_token_derivation_index` until `record_broadcasted_mint` is called.
    pub fn build_and_sign_mint_transaction(
        &mut self,
        label: Label,
        fee_rate: FeeRate,
    ) -> Result<PreparedMint, WalletError> {
        if self.has_active_token_for_label(&label) {
            return Err(WalletError::LabelAlreadyMinted(label));
        }

        let derivation_index = self.next_token_derivation_index;
        let utxo_xpriv = KeyDerivationPolicy::name_token_utxo_key(&self.master_key, derivation_index)?;
        let nostr_keys = KeyDerivationPolicy::nostr_key(&self.master_key, &label)?;

        let secp = Secp256k1::new();
        let owner_pubkey_hash =
            CompressedPublicKey(utxo_xpriv.private_key.public_key(&secp)).pubkey_hash();
        let locking_script = ScriptBuf::new_p2pkh(&owner_pubkey_hash);

        let token = DnsNostrToken::new(label, nostr_keys.public_key());
        let token_script_pubkey = token.to_script_pubkey(&locking_script)?;
        let token_value = token_script_pubkey.minimal_non_dust();

        let psbt = self.build_psbt(
            token_script_pubkey,
            token_value,
            fee_rate,
            TxOrdering::Untouched,
        )?;
        let spent_prevouts = Self::extract_spent_prevouts(&psbt)?;
        token.verify_mint_transaction(&spent_prevouts, &psbt.unsigned_tx)?;

        let transaction = self.sign_and_extract_psbt(psbt)?;
        let txout = transaction.output[0].clone();
        let outpoint = OutPoint {
            txid: transaction.compute_txid(),
            vout: 0,
        };

        Ok(PreparedMint {
            transaction,
            token_output: DnsNostrTokenOutput {
                outpoint,
                txout,
                derivation_index,
                status: TokenOutputStatus::Pending,
            },
        })
    }

    /// Records a broadcast mint transaction, advances `next_token_derivation_index`,
    /// and stages both the new index and pending Token UTXO for atomic persistence.
    pub fn record_broadcasted_mint(&mut self, prepared: PreparedMint, seen_at: u64) {
        self.bdk_wallet
            .apply_unconfirmed_txs([(prepared.transaction, seen_at)]);
        let next_index = prepared
            .token_output
            .derivation_index
            .checked_add(1)
            .expect("token derivation index overflow");
        if next_index > self.next_token_derivation_index {
            self.next_token_derivation_index = next_index;
            self.staged_token_changes.next_derivation_index = Some(next_index);
        }
        self.token_outputs.push(prepared.token_output.clone());
        self.staged_token_changes.stage_upsert(prepared.token_output);
    }

    /// Builds, signs, and finalizes a transaction paying `amount` to `recipient` at `fee_rate`,
    /// spending only confirmed and wallet-originated `trusted_pending` (change) mature UTXOs.
    pub fn build_and_sign_transaction(
        &mut self,
        recipient: Address,
        amount: Amount,
        fee_rate: FeeRate,
    ) -> Result<Transaction, WalletError> {
        let psbt = self.build_psbt(
            recipient.script_pubkey(),
            amount,
            fee_rate,
            TxOrdering::default(),
        )?;
        self.sign_and_extract_psbt(psbt)
    }

    /// Returns `true` if either BDK's staged `ChangeSet` or staged token mutations are non-empty.
    pub fn has_staged_changes(&self) -> bool {
        self.bdk_wallet
            .staged()
            .is_some_and(|changeset| !changeset.is_empty())
            || !self.staged_token_changes.is_empty()
    }

    /// Returns an immutable reference to pending token-table mutations.
    pub fn staged_token_changes(&self) -> &StagedTokenChanges {
        &self.staged_token_changes
    }

    /// Clears both BDK's staged `ChangeSet` and staged token mutations after a commit succeeds.
    pub fn clear_staged_changes(&mut self) {
        self.bdk_wallet.take_staged();
        self.staged_token_changes = StagedTokenChanges::default();
    }

    /// Returns an immutable reference to the staged `ChangeSet`, if any, without draining it.
    pub fn staged(&self) -> Option<&ChangeSet> {
        self.bdk_wallet.staged()
    }

    /// Takes and clears the staged `ChangeSet` after a repository transaction commits.
    pub fn take_staged(&mut self) -> Option<ChangeSet> {
        self.bdk_wallet.take_staged()
    }

    fn build_psbt(
        &mut self,
        recipient_script: ScriptBuf,
        amount: Amount,
        fee_rate: FeeRate,
        ordering: TxOrdering,
    ) -> Result<Psbt, WalletError> {
        let excluded = self.unspendable_outpoints();
        let mut builder = self.bdk_wallet.build_tx();
        builder
            .add_recipient(recipient_script, amount)
            .fee_rate(fee_rate)
            .ordering(ordering)
            .unspendable(excluded);

        builder.finish().map_err(|error| match error {
            CreateTxError::CoinSelection(insufficient) => WalletError::InsufficientFunds {
                needed: insufficient.needed,
                available: insufficient.available,
                immature: self.bdk_wallet.balance().immature,
            },
            other => WalletError::TxBuild(other.to_string()),
        })
    }

    fn sign_and_extract_psbt(&mut self, mut psbt: Psbt) -> Result<Transaction, WalletError> {
        let finalized = self
            .bdk_wallet
            .sign(&mut psbt, SignOptions::default())
            .map_err(|error| WalletError::Signing(error.to_string()))?;
        if !finalized {
            return Err(WalletError::Signing(
                "PSBT was not fully finalized after signing".into(),
            ));
        }

        psbt.extract_tx()
            .map_err(|error| WalletError::Finalization(error.to_string()))
    }

    fn extract_spent_prevouts(psbt: &Psbt) -> Result<Vec<TxOut>, WalletError> {
        psbt.inputs
            .iter()
            .enumerate()
            .map(|(index, psbt_input)| {
                if let Some(utxo) = &psbt_input.witness_utxo {
                    return Ok(utxo.clone());
                }
                if let Some(prev_tx) = &psbt_input.non_witness_utxo {
                    let vout = psbt.unsigned_tx.input[index].previous_output.vout as usize;
                    return prev_tx.output.get(vout).cloned().ok_or_else(|| {
                        WalletError::TxBuild(format!(
                            "PSBT input {index} non_witness_utxo missing output {vout}"
                        ))
                    });
                }
                Err(WalletError::TxBuild(format!(
                    "PSBT input {index} is missing prevout metadata"
                )))
            })
            .collect()
    }

    fn unspendable_outpoints(&self) -> Vec<OutPoint> {
        const COINBASE_MATURITY: u32 = 100;
        let tip_height = self.bdk_wallet.latest_checkpoint().height();

        self.bdk_wallet
            .list_unspent()
            .filter(|utxo| {
                let is_unconfirmed_external = utxo.keychain == KeychainKind::External
                    && utxo.chain_position.is_unconfirmed();
                let is_immature_coinbase = self
                    .bdk_wallet
                    .get_tx(utxo.outpoint.txid)
                    .is_some_and(|wallet_tx| {
                        if !wallet_tx.tx_node.tx.is_coinbase() {
                            return false;
                        }
                        match utxo.chain_position {
                            ChainPosition::Confirmed { anchor, .. } => {
                                let confirmations = tip_height
                                    .checked_sub(anchor.block_id.height)
                                    .map_or(0, |delta| delta + 1);
                                confirmations < COINBASE_MATURITY
                            }
                            ChainPosition::Unconfirmed { .. } => true,
                        }
                    });
                is_unconfirmed_external || is_immature_coinbase
            })
            .map(|utxo| utxo.outpoint)
            .collect()
    }
}

impl fmt::Debug for DnsNostrWallet {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DnsNostrWallet")
            .field("network", &self.bdk_wallet.network())
            .field("token_outputs_len", &self.token_outputs.len())
            .field(
                "next_token_derivation_index",
                &self.next_token_derivation_index,
            )
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod test_dns_nostr_wallet {
    use super::*;
    use bitcoin::absolute::LockTime;
    use bitcoin::block::{Header, Version as BlockVersion};
    use bitcoin::hashes::Hash;
    use bitcoin::transaction::Version as TxVersion;
    use bitcoin::{CompactTarget, Script, Sequence, TxIn, TxMerkleNode, Witness};

    const MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
                            abandon abandon abandon abandon abandon about";

    const MAINNET_EXTERNAL_0: &str = "bc1qcr8te4kr609gcawutmrza0j4xv80jy8z306fyu";
    const MAINNET_EXTERNAL_1: &str = "bc1qnjg0jd8228aq7egyzacy8cys3knf9xvrerkf9g";
    const REGTEST_EXTERNAL_0: &str = "bcrt1q6rz28mcfaxtmd6v789l9rrlrusdprr9pz3cppk";
    const ALICE_NOSTR_PUBLIC: &str =
        "c1d71f9bb7fcff517470d27828cf92182b57444636f117dd6a65a00b0a181f25";

    fn sample_mnemonic() -> Mnemonic {
        Mnemonic::parse(MNEMONIC).unwrap()
    }

    fn make_block(prev_blockhash: BlockHash, nonce: u32, txdata: Vec<Transaction>) -> Block {
        Block {
            header: Header {
                version: BlockVersion::TWO,
                prev_blockhash,
                merkle_root: TxMerkleNode::all_zeros(),
                time: 1_700_000_000 + nonce,
                bits: CompactTarget::from_consensus(0x207f_ffff),
                nonce,
            },
            txdata,
        }
    }

    fn make_funding_tx(recipient: &Address, amount: Amount, prev_tag: u8) -> Transaction {
        Transaction {
            version: TxVersion::TWO,
            lock_time: LockTime::ZERO,
            input: vec![TxIn {
                previous_output: OutPoint {
                    txid: Txid::from_byte_array([prev_tag; 32]),
                    vout: 0,
                },
                script_sig: ScriptBuf::new(),
                sequence: Sequence::MAX,
                witness: Witness::new(),
            }],
            output: vec![TxOut {
                value: amount,
                script_pubkey: recipient.script_pubkey(),
            }],
        }
    }

    fn make_coinbase_tx(recipient: &Address, amount: Amount) -> Transaction {
        Transaction {
            version: TxVersion::TWO,
            lock_time: LockTime::ZERO,
            input: vec![TxIn {
                previous_output: OutPoint::null(),
                script_sig: ScriptBuf::from_bytes(vec![0x01, 0x01]),
                sequence: Sequence::MAX,
                witness: Witness::new(),
            }],
            output: vec![TxOut {
                value: amount,
                script_pubkey: recipient.script_pubkey(),
            }],
        }
    }

    fn funded_regtest_wallet(amount: Amount) -> (DnsNostrWallet, BlockId) {
        let mut wallet = DnsNostrWallet::new(&sample_mnemonic(), Network::Regtest).unwrap();
        let addr = wallet.reveal_next_bitcoin_address().address;
        let genesis = wallet.latest_checkpoint().block_id();
        let fund_tx = make_funding_tx(&addr, amount, 7);
        let block1 = make_block(genesis.hash, 1, vec![fund_tx]);
        wallet.apply_block_connected_to(&block1, 1, genesis).unwrap();
        wallet.clear_staged_changes();
        let tip = wallet.latest_checkpoint().block_id();
        (wallet, tip)
    }

    fn expected_p2pkh_for_index(network: Network, index: u32) -> ScriptBuf {
        let master = Xpriv::new_master(network, &sample_mnemonic().to_seed("")).unwrap();
        let derived = KeyDerivationPolicy::name_token_utxo_key(&master, index).unwrap();
        let secp = Secp256k1::new();
        let pubkey_hash =
            CompressedPublicKey(derived.private_key.public_key(&secp)).pubkey_hash();
        ScriptBuf::new_p2pkh(&pubkey_hash)
    }

    #[test]
    fn debug_does_not_leak_mnemonic_or_keys() {
        let wallet = DnsNostrWallet::new(&sample_mnemonic(), Network::Bitcoin).unwrap();
        let printed = format!("{:?}", wallet);
        assert!(printed.contains("Bitcoin"), "expected network in {printed}");
        assert!(!printed.contains("abandon"), "leaked: {printed}");
        assert!(!printed.contains("about"), "leaked: {printed}");
        assert!(!printed.contains("xprv"), "leaked: {printed}");
        assert!(!printed.contains("xpub"), "leaked: {printed}");
    }

    #[test]
    fn new_stages_initial_changeset_until_take_staged() {
        let mut wallet = DnsNostrWallet::new(&sample_mnemonic(), Network::Bitcoin).unwrap();
        assert!(wallet.staged().is_some());
        assert!(!wallet.staged().unwrap().is_empty());

        let taken = wallet.take_staged();
        assert!(taken.is_some());
        assert!(wallet.staged().is_none());
    }

    #[test]
    fn reveal_next_bitcoin_address_advances_indices_and_stages_changeset() {
        let mut wallet = DnsNostrWallet::new(&sample_mnemonic(), Network::Bitcoin).unwrap();
        wallet.take_staged();
        assert!(wallet.staged().is_none());

        let addr0 = wallet.reveal_next_bitcoin_address();
        assert_eq!(addr0.index, 0);
        assert_eq!(addr0.address.to_string(), MAINNET_EXTERNAL_0);
        assert_eq!(addr0.keychain, KeychainKind::External);
        assert!(wallet.staged().is_some());

        wallet.take_staged();
        let addr1 = wallet.reveal_next_bitcoin_address();
        assert_eq!(addr1.index, 1);
        assert_eq!(addr1.address.to_string(), MAINNET_EXTERNAL_1);
        assert!(wallet.staged().is_some());
    }

    #[test]
    fn reveal_next_bitcoin_address_matches_regtest_vector() {
        let mut wallet = DnsNostrWallet::new(&sample_mnemonic(), Network::Regtest).unwrap();
        let addr = wallet.reveal_next_bitcoin_address();
        assert_eq!(addr.index, 0);
        assert_eq!(addr.address.to_string(), REGTEST_EXTERNAL_0);
    }

    #[test]
    fn from_loaded_preserves_revealed_index_and_clamps_token_derivation_index() {
        let mnemonic = sample_mnemonic();
        let mut wallet = DnsNostrWallet::new(&mnemonic, Network::Bitcoin).unwrap();
        let _ = wallet.reveal_next_bitcoin_address();
        let changeset = wallet.take_staged().unwrap();

        let loaded_bdk = bdk_wallet::Wallet::load()
            .load_wallet_no_persist(changeset)
            .unwrap()
            .expect("wallet should load from changeset");
        let master_key = Xpriv::new_master(Network::Bitcoin, &mnemonic.to_seed("")).unwrap();
        let existing_token = DnsNostrTokenOutput {
            outpoint: OutPoint {
                txid: Txid::from_byte_array([1; 32]),
                vout: 0,
            },
            txout: TxOut {
                value: Amount::from_sat(1_000),
                script_pubkey: ScriptBuf::new(),
            },
            derivation_index: 4,
            status: TokenOutputStatus::Pending,
        };
        let mut reloaded =
            DnsNostrWallet::from_loaded(loaded_bdk, master_key, vec![existing_token], 2);

        assert_eq!(reloaded.next_token_derivation_index(), 5);
        let next = reloaded.reveal_next_bitcoin_address();
        assert_eq!(next.index, 1);
        assert_eq!(next.address.to_string(), MAINNET_EXTERNAL_1);
    }

    #[test]
    fn apply_tip_anchor_handles_empty_zero_short_high_and_genesis_mismatch() {
        let mut wallet = DnsNostrWallet::new(&sample_mnemonic(), Network::Regtest).unwrap();
        let genesis = wallet.genesis_hash();

        wallet.apply_tip_anchor(vec![]).unwrap();
        assert_eq!(wallet.latest_checkpoint().height(), 0);

        wallet
            .apply_tip_anchor(vec![BlockId {
                height: 0,
                hash: genesis,
            }])
            .unwrap();
        assert_eq!(wallet.latest_checkpoint().height(), 0);

        let short_window = vec![
            BlockId {
                height: 0,
                hash: genesis,
            },
            BlockId {
                height: 1,
                hash: BlockHash::from_byte_array([1; 32]),
            },
            BlockId {
                height: 2,
                hash: BlockHash::from_byte_array([2; 32]),
            },
        ];
        wallet.apply_tip_anchor(short_window).unwrap();
        assert_eq!(wallet.latest_checkpoint().height(), 2);

        let mut high_wallet = DnsNostrWallet::new(&sample_mnemonic(), Network::Regtest).unwrap();
        let high_window: Vec<BlockId> = (100..=109)
            .map(|height| BlockId {
                height,
                hash: BlockHash::from_byte_array([height as u8; 32]),
            })
            .collect();
        high_wallet.apply_tip_anchor(high_window).unwrap();
        assert_eq!(high_wallet.latest_checkpoint().height(), 109);

        let err = high_wallet
            .apply_tip_anchor(vec![BlockId {
                height: 0,
                hash: BlockHash::from_byte_array([0xFF; 32]),
            }])
            .unwrap_err();
        assert!(matches!(err, WalletError::ChainUpdate(_)));
    }

    #[test]
    fn apply_block_connected_to_syncs_balance_and_handles_reorg_rollback() {
        let mut wallet = DnsNostrWallet::new(&sample_mnemonic(), Network::Regtest).unwrap();
        let addr = wallet.reveal_next_bitcoin_address().address;
        let genesis = wallet.latest_checkpoint().block_id();

        let tx = make_funding_tx(&addr, Amount::from_sat(150_000), 1);
        let block1 = make_block(genesis.hash, 1, vec![tx]);
        wallet.apply_block_connected_to(&block1, 1, genesis).unwrap();
        assert_eq!(wallet.spendable_balance(), Amount::from_sat(150_000));

        let reorg_block1 = make_block(genesis.hash, 99, vec![]);
        wallet
            .apply_block_connected_to(&reorg_block1, 1, genesis)
            .unwrap();
        assert_eq!(wallet.spendable_balance(), Amount::ZERO);
    }

    #[test]
    fn build_sign_record_and_evict_unconfirmed_spend_and_spend_trusted_pending_change() {
        let mut wallet = DnsNostrWallet::new(&sample_mnemonic(), Network::Regtest).unwrap();
        let recv_addr = wallet.reveal_next_bitcoin_address().address;
        let genesis = wallet.latest_checkpoint().block_id();

        let fund_tx = make_funding_tx(&recv_addr, Amount::from_btc(1.0).unwrap(), 7);
        let block1 = make_block(genesis.hash, 1, vec![fund_tx]);
        wallet.apply_block_connected_to(&block1, 1, genesis).unwrap();
        assert_eq!(wallet.spendable_balance(), Amount::from_btc(1.0).unwrap());

        let other_wallet_mnemonic =
            Mnemonic::parse("zoo zoo zoo zoo zoo zoo zoo zoo zoo zoo zoo wrong").unwrap();
        let mut other_wallet =
            DnsNostrWallet::new(&other_wallet_mnemonic, Network::Regtest).unwrap();
        let external_recipient = other_wallet.reveal_next_bitcoin_address().address;

        let fee_rate = FeeRate::from_sat_per_kwu(250);
        let tx1 = wallet
            .build_and_sign_transaction(
                external_recipient.clone(),
                Amount::from_btc(0.25).unwrap(),
                fee_rate,
            )
            .unwrap();
        assert!(!tx1.input[0].witness.is_empty(), "P2WPKH input must be signed");

        let tx1_id = tx1.compute_txid();
        wallet.record_broadcasted_transaction(tx1, 1_700_000_100);
        assert_eq!(wallet.unconfirmed_txids(), vec![tx1_id]);

        let after_tx1 = wallet.spendable_balance();
        assert!(after_tx1 > Amount::from_btc(0.74).unwrap());
        assert!(after_tx1 < Amount::from_btc(0.75).unwrap());

        let tx2 = wallet
            .build_and_sign_transaction(
                external_recipient,
                Amount::from_btc(0.1).unwrap(),
                fee_rate,
            )
            .unwrap();
        assert!(!tx2.input[0].witness.is_empty());

        wallet.apply_evicted_txs(vec![(tx1_id, 1_700_000_200)]);
        assert!(wallet.unconfirmed_txids().is_empty());
        assert_eq!(wallet.spendable_balance(), Amount::from_btc(1.0).unwrap());
    }

    #[test]
    fn immature_coinbase_is_excluded_from_spendable_balance_and_coin_selection() {
        let mut wallet = DnsNostrWallet::new(&sample_mnemonic(), Network::Regtest).unwrap();
        let addr = wallet.reveal_next_bitcoin_address().address;
        let genesis = wallet.latest_checkpoint().block_id();

        let coinbase = make_coinbase_tx(&addr, Amount::from_btc(50.0).unwrap());
        let block1 = make_block(genesis.hash, 1, vec![coinbase]);
        wallet.apply_block_connected_to(&block1, 1, genesis).unwrap();

        assert_eq!(wallet.spendable_balance(), Amount::ZERO);

        let err = wallet
            .build_and_sign_transaction(
                addr,
                Amount::from_btc(1.0).unwrap(),
                FeeRate::from_sat_per_kwu(250),
            )
            .unwrap_err();
        match err {
            WalletError::InsufficientFunds {
                available,
                immature,
                ..
            } => {
                assert_eq!(available, Amount::ZERO);
                assert_eq!(immature, Amount::from_btc(50.0).unwrap());
            }
            other => panic!("expected InsufficientFunds, got {other:?}"),
        }
    }

    #[test]
    fn build_and_sign_mint_matches_known_vectors_uses_untouched_ordering_and_isolates_balance() {
        let initial_balance = Amount::from_btc(1.0).unwrap();
        let (mut wallet, _) = funded_regtest_wallet(initial_balance);
        let fee_rate = FeeRate::from_sat_per_kwu(250);

        let alice = Label::new("alice").unwrap();
        let prepared_alice = wallet
            .build_and_sign_mint_transaction(alice.clone(), fee_rate)
            .unwrap();

        // Building does not advance next_token_derivation_index before record_broadcasted_mint.
        assert_eq!(wallet.next_token_derivation_index(), 0);
        assert!(wallet.token_outputs().is_empty());

        let alice_out0 = &prepared_alice.transaction.output[0];
        let parsed_alice = DnsNostrToken::try_from_txout(alice_out0).unwrap();
        assert_eq!(parsed_alice.label, alice);
        assert_eq!(parsed_alice.nostr_pubkey.to_hex(), ALICE_NOSTR_PUBLIC);
        assert_eq!(alice_out0.value, alice_out0.script_pubkey.minimal_non_dust());
        assert_eq!(alice_out0.value, Amount::from_sat(720));
        assert_eq!(prepared_alice.transaction.output.len(), 2);

        let expected_p2pkh_0 = expected_p2pkh_for_index(Network::Regtest, 0);
        let alice_script_bytes = alice_out0.script_pubkey.as_bytes();
        assert_eq!(
            &alice_script_bytes[alice_script_bytes.len() - 25..],
            expected_p2pkh_0.as_bytes()
        );
        assert!(Script::from_bytes(&alice_script_bytes[alice_script_bytes.len() - 25..]).is_p2pkh());

        let tx1_id = prepared_alice.transaction.compute_txid();
        wallet.record_broadcasted_mint(prepared_alice, 1_700_000_100);
        assert_eq!(wallet.next_token_derivation_index(), 1);
        assert!(wallet.has_active_token_for_label(&alice));
        assert!(wallet.has_staged_changes());

        // Token output at 0x6E616D65/0 is excluded from BIP 84 spendable balance.
        let balance_after_alice = wallet.spendable_balance();
        assert!(balance_after_alice <= initial_balance - Amount::from_sat(720));

        // Second sequential mint advances derivation index to 1 and spends trusted_pending change.
        let bob = Label::new("bob").unwrap();
        let prepared_bob = wallet
            .build_and_sign_mint_transaction(bob.clone(), fee_rate)
            .unwrap();
        assert_eq!(prepared_bob.token_output.derivation_index, 1);
        assert_eq!(
            prepared_bob.transaction.input[0].previous_output,
            OutPoint {
                txid: tx1_id,
                vout: 1
            }
        );
        let bob_script_bytes = prepared_bob.transaction.output[0].script_pubkey.as_bytes();
        let expected_p2pkh_1 = expected_p2pkh_for_index(Network::Regtest, 1);
        assert_eq!(
            &bob_script_bytes[bob_script_bytes.len() - 25..],
            expected_p2pkh_1.as_bytes()
        );

        wallet.record_broadcasted_mint(prepared_bob, 1_700_000_101);
        assert_eq!(wallet.next_token_derivation_index(), 2);
        assert_eq!(wallet.token_outputs().len(), 2);
    }

    #[test]
    fn build_and_sign_mint_supports_one_output_exact_match_without_change() {
        // Fund just enough to cover alice's 720-sat output + 1-in/1-out fee (~170 sats)
        // while remaining below BDK's P2WPKH change dust threshold (~294 sats).
        let (mut wallet, _) = funded_regtest_wallet(Amount::from_sat(1_050));
        let fee_rate = FeeRate::from_sat_per_kwu(250);

        let prepared = wallet
            .build_and_sign_mint_transaction(Label::new("alice").unwrap(), fee_rate)
            .unwrap();
        assert_eq!(prepared.transaction.output.len(), 1);
        assert!(DnsNostrToken::try_from_txout(&prepared.transaction.output[0]).is_some());
    }

    #[test]
    fn rejects_local_duplicate_label_and_allows_remint_after_eviction() {
        let (mut wallet, _) = funded_regtest_wallet(Amount::from_btc(1.0).unwrap());
        let fee_rate = FeeRate::from_sat_per_kwu(250);
        let alice = Label::new("alice").unwrap();

        let prepared = wallet
            .build_and_sign_mint_transaction(alice.clone(), fee_rate)
            .unwrap();
        let txid = prepared.transaction.compute_txid();
        wallet.record_broadcasted_mint(prepared, 1_700_000_100);

        let err = wallet
            .build_and_sign_mint_transaction(alice.clone(), fee_rate)
            .unwrap_err();
        assert_eq!(err, WalletError::LabelAlreadyMinted(alice.clone()));

        wallet.apply_evicted_txs(vec![(txid, 1_700_000_200)]);
        assert!(!wallet.has_active_token_for_label(&alice));

        let remint = wallet
            .build_and_sign_mint_transaction(alice.clone(), fee_rate)
            .unwrap();
        assert_eq!(remint.token_output.derivation_index, 1);
    }

    #[test]
    fn unconfirmed_txids_includes_pending_token_even_when_conflicted_in_bdk() {
        let (mut wallet, tip) = funded_regtest_wallet(Amount::from_btc(1.0).unwrap());
        let fee_rate = FeeRate::from_sat_per_kwu(250);

        // Mint alice spending the funded UTXO.
        let prepared = wallet
            .build_and_sign_mint_transaction(Label::new("alice").unwrap(), fee_rate)
            .unwrap();
        let mint_txid = prepared.transaction.compute_txid();
        let funded_outpoint = prepared.transaction.input[0].previous_output;
        wallet.record_broadcasted_mint(prepared, 1_700_000_100);

        // Confirm a conflicting transaction spending the same funded UTXO.
        let conflict_tx = Transaction {
            version: TxVersion::TWO,
            lock_time: LockTime::ZERO,
            input: vec![TxIn {
                previous_output: funded_outpoint,
                script_sig: ScriptBuf::new(),
                sequence: Sequence::MAX,
                witness: Witness::new(),
            }],
            output: vec![TxOut {
                value: Amount::from_sat(50_000),
                script_pubkey: ScriptBuf::new_p2pkh(&bitcoin::PubkeyHash::all_zeros()),
            }],
        };
        let block2 = make_block(tip.hash, 2, vec![conflict_tx]);
        wallet.apply_block_connected_to(&block2, 2, tip).unwrap();

        // BDK dropped mint_txid from canonical unconfirmed txs, but wallet.unconfirmed_txids()
        // still includes it because the token output is Pending!
        assert!(wallet.unconfirmed_txids().contains(&mint_txid));
    }

    #[test]
    fn apply_block_connected_to_handles_confirm_reorg_evict_and_bdk_error_atomicity() {
        let (mut wallet, tip1) = funded_regtest_wallet(Amount::from_btc(1.0).unwrap());
        let fee_rate = FeeRate::from_sat_per_kwu(250);

        let prepared = wallet
            .build_and_sign_mint_transaction(Label::new("alice").unwrap(), fee_rate)
            .unwrap();
        let mint_tx = prepared.transaction.clone();
        let mint_txid = mint_tx.compute_txid();
        wallet.record_broadcasted_mint(prepared, 1_700_000_100);
        wallet.clear_staged_changes();

        // Confirm in block 2 at blockindex 1 (after a dummy tx at index 0).
        let dummy_tx = make_funding_tx(
            &wallet.reveal_next_bitcoin_address().address,
            Amount::from_sat(1_000),
            99,
        );
        let block2 = make_block(tip1.hash, 2, vec![dummy_tx, mint_tx]);
        wallet.apply_block_connected_to(&block2, 2, tip1).unwrap();
        assert_eq!(
            wallet.token_outputs()[0].status,
            TokenOutputStatus::Confirmed {
                block_id: BlockId {
                    height: 2,
                    hash: block2.block_hash(),
                },
                blockindex: 1,
            }
        );
        assert!(wallet.has_staged_changes());
        wallet.clear_staged_changes();

        // Calling apply_block_connected_to with a conflicting genesis fails in BDK and must NOT mutate token state.
        let bad_connected_to = BlockId {
            height: 0,
            hash: BlockHash::from_byte_array([0xee; 32]),
        };
        let bad_block = make_block(bad_connected_to.hash, 3, vec![]);
        assert!(wallet
            .apply_block_connected_to(&bad_block, 0, bad_connected_to)
            .is_err());
        assert!(matches!(
            wallet.token_outputs()[0].status,
            TokenOutputStatus::Confirmed { .. }
        ));
        assert!(!wallet.has_staged_changes());

        // Eviction ignores Confirmed outputs.
        wallet.apply_evicted_txs(vec![(mint_txid, 1_700_000_200)]);
        assert!(matches!(
            wallet.token_outputs()[0].status,
            TokenOutputStatus::Confirmed { .. }
        ));

        // Reorg block 2 out -> status rolls back to Pending.
        let alt_block2 = make_block(tip1.hash, 200, vec![]);
        wallet
            .apply_block_connected_to(&alt_block2, 2, tip1)
            .unwrap();
        assert_eq!(wallet.token_outputs()[0].status, TokenOutputStatus::Pending);

        // Evict the now-Pending mint -> status transitions to Evicted, idempotently.
        wallet.apply_evicted_txs(vec![(mint_txid, 1_700_000_300)]);
        assert_eq!(
            wallet.token_outputs()[0].status,
            TokenOutputStatus::Evicted {
                evicted_at: 1_700_000_300
            }
        );
        wallet.clear_staged_changes();
        wallet.apply_evicted_txs(vec![(mint_txid, 1_700_000_999)]);
        assert_eq!(
            wallet.token_outputs()[0].status,
            TokenOutputStatus::Evicted {
                evicted_at: 1_700_000_300
            }
        );
        assert!(wallet.staged_token_changes().is_empty());
    }
}
