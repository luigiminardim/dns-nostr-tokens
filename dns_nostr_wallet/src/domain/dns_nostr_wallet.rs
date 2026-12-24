use crate::domain::key_derivation_policy::{KeyDerivationError, KeyDerivationPolicy};
use crate::domain::name_token_address::NameTokenAddress;
use crate::domain::name_token_output::{
    ActiveTokenStatus, NameTokenOutput, OwnedNameToken, StagedTokenChanges, TokenOutputStatus,
};
use crate::domain::zone_file::ZoneFile;
use bdk_wallet::chain::{BlockId, ChainPosition, CheckPoint, Merge};
use bdk_wallet::error::CreateTxError;
use bdk_wallet::{AddressInfo, ChangeSet, KeychainKind, SignOptions, TxOrdering};
use bip39::Mnemonic;
use bitcoin::bip32::{ChildNumber, Xpriv};
use bitcoin::ecdsa::Signature as EcdsaSignature;
use bitcoin::hashes::Hash;
use bitcoin::hex::DisplayHex;
use bitcoin::script::Builder as ScriptBuilder;
use bitcoin::secp256k1::{All, Message, Secp256k1};
use bitcoin::sighash::{EcdsaSighashType, SighashCache};
use bitcoin::{
    Address, Amount, Block, BlockHash, CompressedPublicKey, FeeRate, Network, OutPoint, Psbt,
    PublicKey as BitcoinPublicKey, ScriptBuf, Transaction, TxOut, Txid, WPubkeyHash, Weight,
};
use dns_nostr_token::dns_nostr_token::DnsNostrToken;
use dns_nostr_token::label::Label;
use dns_nostr_token::{InscriptionScriptError, MintTransactionError};
use name_token::inscription::Inscription;
use name_token::{NameToken, RevokeTransactionError, UpdateTransactionError};
use nostr_sdk::EventBuilder;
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
    LabelAlreadyRegistered {
        label: Label,
        root_outpoint: OutPoint,
    },
    LabelAlreadyPending(Label),
    TokenNotGlobalRoot {
        label: Label,
        root_outpoint: OutPoint,
    },
    KeyDerivation(KeyDerivationError),
    InscriptionScript(InscriptionScriptError),
    MintLayout(MintTransactionError),
    UpdateLayout(UpdateTransactionError),
    RevokeLayout(RevokeTransactionError),
    TokenNotFound(name_token::Label),
    TokenPendingConfirmation(name_token::Label),
    TokenSpent(name_token::Label),
    TokenEvicted(name_token::Label),
    TokenPendingSpend {
        label: name_token::Label,
        outpoint: OutPoint,
        spending_txid: Txid,
    },
    GlobalTokenIndexInconsistent {
        label: name_token::Label,
        outpoint: OutPoint,
    },
    EventSigning(String),
}

impl WalletError {
    pub(crate) fn format_label(label: &name_token::Label) -> String {
        match std::str::from_utf8(label.as_bytes()) {
            Ok(text) if !text.chars().any(char::is_control) => text.to_owned(),
            _ => format!("0x{}", label.as_bytes().to_lower_hex_string()),
        }
    }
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

impl From<UpdateTransactionError> for WalletError {
    fn from(error: UpdateTransactionError) -> Self {
        Self::UpdateLayout(error)
    }
}

impl From<RevokeTransactionError> for WalletError {
    fn from(error: RevokeTransactionError) -> Self {
        Self::RevokeLayout(error)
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
            Self::LabelAlreadyRegistered {
                label,
                root_outpoint,
            } => write!(
                formatter,
                "label `{label}` is already globally registered on-chain (root outpoint: {root_outpoint})"
            ),
            Self::LabelAlreadyPending(label) => write!(
                formatter,
                "wallet already has a pending mint transaction for label `{label}`"
            ),
            Self::TokenNotGlobalRoot {
                label,
                root_outpoint,
            } => write!(
                formatter,
                "this wallet does not hold the confirmed global valid root token for label `{label}` (global root outpoint: {root_outpoint})"
            ),
            Self::KeyDerivation(error) => write!(formatter, "key derivation error: {error}"),
            Self::InscriptionScript(error) => {
                write!(formatter, "invalid inscription script: {error}")
            }
            Self::MintLayout(error) => {
                write!(formatter, "mint transaction layout check failed: {error}")
            }
            Self::UpdateLayout(error) => {
                write!(formatter, "update transaction layout check failed: {error}")
            }
            Self::RevokeLayout(error) => {
                write!(formatter, "revoke transaction layout check failed: {error}")
            }
            Self::TokenNotFound(label) => {
                let label = Self::format_label(label);
                write!(formatter, "no token found in this wallet for label `{label}`")
            }
            Self::TokenPendingConfirmation(label) => {
                let label = Self::format_label(label);
                write!(
                    formatter,
                    "token for label `{label}` is pending confirmation; wait for at least 1 Bitcoin confirmation"
                )
            }
            Self::TokenSpent(label) => {
                let label = Self::format_label(label);
                write!(
                    formatter,
                    "token for label `{label}` has been spent (transferred or revoked)"
                )
            }
            Self::TokenEvicted(label) => {
                let label = Self::format_label(label);
                write!(
                    formatter,
                    "unconfirmed token transaction for label `{label}` was evicted from the mempool"
                )
            }
            Self::TokenPendingSpend {
                label,
                outpoint,
                spending_txid,
            } => {
                let label = Self::format_label(label);
                write!(
                    formatter,
                    "token for label `{label}` (outpoint {outpoint}) has a pending unconfirmed spend ({spending_txid}); wait for confirmation or mempool eviction"
                )
            }
            Self::GlobalTokenIndexInconsistent { label, outpoint } => {
                let label = Self::format_label(label);
                write!(
                    formatter,
                    "local wallet token for label `{label}` (outpoint {outpoint}) is missing from the global Name-Token index; delete `name-tokens.sqlite*` and re-sync"
                )
            }
            Self::EventSigning(reason) => {
                write!(formatter, "failed to sign Nostr event: {reason}")
            }
        }
    }
}

impl std::error::Error for WalletError {}

/// A signed mint transaction paired with its pending Token UTXO metadata, ready to broadcast.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedMint {
    pub transaction: Transaction,
    pub token_output: NameTokenOutput,
}

/// Opaque plan payload for a Same-Index Chain self-update that repairs a token's `dns-nostr`
/// section while preserving all non-`dns-nostr` inscription sections.
#[derive(Debug, Clone)]
pub struct PreparedTokenSelfUpdate {
    source: NameTokenOutput,
    target_inscription: Inscription,
}

/// Result of classifying a `wallet dns-publish` request against the wallet and global root.
#[derive(Debug, Clone)]
pub enum DnsPublishPlan {
    Ready {
        event: nostr_sdk::Event,
    },
    NeedsTokenUpdate {
        event: nostr_sdk::Event,
        update: PreparedTokenSelfUpdate,
    },
}

/// Lazy in-memory gap-limit lookahead index for wallet Token UTXO `P2PKH` scripts.
struct TokenScriptLookahead {
    chain_key: Xpriv,
    secp: Secp256k1<All>,
    derived_up_to: u32,
    p2pkh_to_index: HashMap<[u8; 25], u32>,
}

impl TokenScriptLookahead {
    fn new(master_key: &Xpriv) -> Result<Self, WalletError> {
        let chain_key = KeyDerivationPolicy::name_token_utxo_chain_key(master_key)?;
        Ok(Self {
            chain_key,
            secp: Secp256k1::new(),
            derived_up_to: 0,
            p2pkh_to_index: HashMap::new(),
        })
    }

    fn ensure_window(&mut self, next_index: u32) -> Result<(), WalletError> {
        const TOKEN_DISCOVERY_GAP_LIMIT: u32 = 20;
        const HARDENED_INDEX_BOUND: u32 = 0x8000_0000;

        let target = next_index
            .saturating_add(TOKEN_DISCOVERY_GAP_LIMIT)
            .min(HARDENED_INDEX_BOUND);
        while self.derived_up_to < target {
            let index = self.derived_up_to;
            let p2pkh = self.derive_p2pkh_bytes(index)?;
            self.p2pkh_to_index.insert(p2pkh, index);
            self.derived_up_to += 1;
        }
        Ok(())
    }

    fn derive_p2pkh_bytes(&self, index: u32) -> Result<[u8; 25], WalletError> {
        let child_index = ChildNumber::from_normal_idx(index)
            .map_err(|_| KeyDerivationError::InvalidChildIndex(index))?;
        let derived = self.chain_key.derive_priv(&self.secp, &[child_index])?;
        let pubkey_hash =
            CompressedPublicKey(derived.private_key.public_key(&self.secp)).pubkey_hash();
        let script = ScriptBuf::new_p2pkh(&pubkey_hash);
        let bytes: [u8; 25] = script
            .as_bytes()
            .try_into()
            .expect("P2PKH scriptPubKey is always 25 bytes");
        Ok(bytes)
    }

    fn lookup_p2pkh(&self, tail_25: &[u8; 25]) -> Option<u32> {
        self.p2pkh_to_index.get(tail_25).copied()
    }
}

impl fmt::Debug for TokenScriptLookahead {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("TokenScriptLookahead")
            .field("derived_up_to", &self.derived_up_to)
            .field("entries_len", &self.p2pkh_to_index.len())
            .finish_non_exhaustive()
    }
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
    token_outputs: Vec<NameTokenOutput>,
    next_token_derivation_index: u32,
    staged_token_changes: StagedTokenChanges,
    token_script_lookahead: Option<TokenScriptLookahead>,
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
            token_script_lookahead: None,
        })
    }

    /// Reconstructs a wallet entity from a persisted BDK wallet, `master_key`,
    /// owned `token_outputs`, and `next_token_derivation_index`.
    pub fn from_loaded(
        bdk_wallet: bdk_wallet::Wallet,
        master_key: Xpriv,
        token_outputs: Vec<NameTokenOutput>,
        next_token_derivation_index: u32,
    ) -> Result<Self, WalletError> {
        let clamped_next_index = token_outputs
            .iter()
            .map(|output| output.derivation_index.saturating_add(1))
            .max()
            .unwrap_or(0)
            .max(next_token_derivation_index);

        Ok(Self {
            bdk_wallet,
            master_key,
            token_outputs,
            next_token_derivation_index: clamped_next_index,
            staged_token_changes: StagedTokenChanges::default(),
            token_script_lookahead: None,
        })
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
    pub fn token_outputs(&self) -> &[NameTokenOutput] {
        &self.token_outputs
    }

    /// Returns all active (`Pending` and `Confirmed`) owned Name-Tokens sorted deterministically
    /// by `(derivation_index, outpoint.txid.to_string(), outpoint.vout)`.
    pub fn active_tokens(&self) -> Vec<OwnedNameToken> {
        let tip_height = self.bdk_wallet.latest_checkpoint().height();
        let mut entries: Vec<(u32, String, u32, OwnedNameToken)> = Vec::new();
        for output in &self.token_outputs {
            if !output.is_unspent_active() {
                continue;
            }
            let Some(inscription) = output.inscription() else {
                continue;
            };
            let nostr_pubkey = DnsNostrToken::try_from_inscription(&inscription)
                .ok()
                .map(|token| token.nostr_pubkey);
            let status = match output.status {
                TokenOutputStatus::Pending => ActiveTokenStatus::Pending,
                TokenOutputStatus::Confirmed { block_id, .. } => {
                    if self.pending_spend_txid(output.outpoint).is_some() {
                        continue;
                    }
                    let confirmations = tip_height
                        .checked_sub(block_id.height)
                        .map_or(0, |delta| delta.saturating_add(1));
                    ActiveTokenStatus::Confirmed {
                        block_height: block_id.height,
                        confirmations,
                    }
                }
                TokenOutputStatus::Spent { .. } | TokenOutputStatus::Evicted { .. } => {
                    continue;
                }
            };
            entries.push((
                output.derivation_index,
                output.outpoint.txid.to_string(),
                output.outpoint.vout,
                OwnedNameToken {
                    label: inscription.label,
                    outpoint: output.outpoint,
                    status,
                    nostr_pubkey,
                },
            ));
        }

        entries.sort_by(|left, right| {
            left.0
                .cmp(&right.0)
                .then_with(|| left.1.cmp(&right.1))
                .then_with(|| left.2.cmp(&right.2))
        });

        entries.into_iter().map(|(_, _, _, token)| token).collect()
    }

    /// Returns the next monotonic derivation index on chain `m/44'/coin'/0'/0x6E616D65/i`.
    pub fn next_token_derivation_index(&self) -> u32 {
        self.next_token_derivation_index
    }

    /// Derives the Name-Token receive address (`name-token:<p2pkh-address>`) at the current
    /// unused `next_token_derivation_index` without incrementing the index or staging changes.
    pub fn current_token_address(&self) -> Result<NameTokenAddress, WalletError> {
        let utxo_xpriv = KeyDerivationPolicy::name_token_utxo_key(
            &self.master_key,
            self.next_token_derivation_index,
        )?;
        let secp = Secp256k1::new();
        let pubkey_hash =
            CompressedPublicKey(utxo_xpriv.private_key.public_key(&secp)).pubkey_hash();
        Ok(NameTokenAddress::from_pubkey_hash(
            pubkey_hash,
            self.network(),
        ))
    }

    /// Verifies that this wallet holds the confirmed global valid root Token UTXO for `label`
    /// (`root.last_outpoint()`), pre-signs a Nostr kind 1 (`TextNote`) event carrying `zone_file`,
    /// and classifies whether publishing can proceed immediately (`Ready`) or requires a
    /// section-preserving Same-Index Chain self-update first (`NeedsTokenUpdate`).
    pub fn prepare_dns_publish(
        &self,
        label: &Label,
        zone_file: &ZoneFile,
        global_root: Option<&NameToken>,
    ) -> Result<DnsPublishPlan, WalletError> {
        let nostr_keys = KeyDerivationPolicy::nostr_key(&self.master_key, label)?;
        let expected_pubkey = nostr_keys.public_key();
        let name_label = name_token::Label::try_from(label.as_bytes())
            .expect("DNS label is always <= 63 bytes");

        if let Some(root) = global_root {
            let root_outpoint = root.last_outpoint();
            let Some(root_output) = self.token_outputs.iter().find(|output| {
                matches!(output.status, TokenOutputStatus::Confirmed { .. })
                    && output.outpoint == root_outpoint
            }) else {
                return Err(WalletError::TokenNotGlobalRoot {
                    label: label.clone(),
                    root_outpoint,
                });
            };
            if let Some(spending_txid) = self.pending_spend_txid(root_output.outpoint) {
                return Err(WalletError::TokenPendingSpend {
                    label: name_label,
                    outpoint: root_output.outpoint,
                    spending_txid,
                });
            }
            let event = EventBuilder::text_note(zone_file.as_str())
                .sign_with_keys(&nostr_keys)
                .map_err(|error| WalletError::EventSigning(error.to_string()))?;
            let inscription = root_output
                .inscription()
                .ok_or(WalletError::UpdateLayout(
                    UpdateTransactionError::MissingSourceInscription,
                ))?;
            if DnsNostrToken::try_from_inscription(&inscription)
                .is_ok_and(|token| token.nostr_pubkey == expected_pubkey)
            {
                return Ok(DnsPublishPlan::Ready { event });
            }
            let target_inscription =
                DnsNostrToken::new(label.clone(), expected_pubkey).apply_to_inscription(&inscription);
            return Ok(DnsPublishPlan::NeedsTokenUpdate {
                event,
                update: PreparedTokenSelfUpdate {
                    source: root_output.clone(),
                    target_inscription,
                },
            });
        }

        let mut confirmed_outpoint = None;
        let mut has_pending = false;
        let mut has_spent = false;
        let mut has_evicted = false;

        for output in &self.token_outputs {
            let Some(inscription) = output.inscription() else {
                continue;
            };
            if inscription.label.as_bytes() != label.as_bytes() {
                continue;
            }
            match output.status {
                TokenOutputStatus::Confirmed { .. } => {
                    confirmed_outpoint.get_or_insert(output.outpoint);
                }
                TokenOutputStatus::Pending => has_pending = true,
                TokenOutputStatus::Spent { .. } => has_spent = true,
                TokenOutputStatus::Evicted { .. } => has_evicted = true,
            }
        }

        if let Some(outpoint) = confirmed_outpoint {
            return Err(WalletError::GlobalTokenIndexInconsistent {
                label: name_label,
                outpoint,
            });
        }
        if has_pending {
            return Err(WalletError::TokenPendingConfirmation(name_label));
        }
        if has_spent {
            return Err(WalletError::TokenSpent(name_label));
        }
        if has_evicted {
            return Err(WalletError::TokenEvicted(name_label));
        }
        Err(WalletError::TokenNotFound(name_label))
    }

    /// Returns `true` if any `Pending` local Token UTXO carries `label`.
    pub fn has_pending_token_for_label(&self, label: &Label) -> bool {
        self.token_outputs
            .iter()
            .filter(|output| matches!(output.status, TokenOutputStatus::Pending))
            .any(|output| {
                output
                    .inscription()
                    .is_some_and(|inscription| inscription.label.as_bytes() == label.as_bytes())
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

    /// Returns the trusted spendable balance across confirmed non-coinbase outputs,
    /// mature coinbase outputs, and wallet-authored unconfirmed `Internal` change outputs.
    pub fn spendable_balance(&self) -> Amount {
        self.bdk_wallet
            .list_unspent()
            .filter(|utxo| self.is_trusted_spendable_utxo(utxo))
            .map(|utxo| utxo.txout.value)
            .sum()
    }

    /// Reveals the next external BIP 84 receive address and stages the keychain index update.
    pub fn reveal_next_bitcoin_address(&mut self) -> AddressInfo {
        self.bdk_wallet.reveal_next_address(KeychainKind::External)
    }

    /// Applies a confirmed block connected to `connected_to` at `height`, reconciling
    /// reorged Token UTXOs against `local_chain()`, discovering wallet Token UTXOs via
    /// gap-limit lookahead, and marking spent Token UTXOs.
    pub fn apply_block_connected_to(
        &mut self,
        block: &Block,
        height: u32,
        connected_to: BlockId,
    ) -> Result<(), WalletError> {
        self.bdk_wallet
            .apply_block_connected_to(block, height, connected_to)
            .map_err(|error| WalletError::ChainUpdate(error.to_string()))?;

        let block_id = BlockId {
            height,
            hash: block.block_hash(),
        };

        self.reconcile_token_outputs_with_local_chain();
        self.discover_block_token_outputs(block, block_id)?;
        self.mark_block_spent_token_outputs(block, block_id);
        Ok(())
    }

    fn reconcile_token_outputs_with_local_chain(&mut self) {
        let local_chain = self.bdk_wallet.local_chain();
        let in_chain = |id: BlockId| {
            local_chain
                .get(id.height)
                .is_some_and(|checkpoint| checkpoint.hash() == id.hash)
        };

        for output in &mut self.token_outputs {
            let next_status = match output.status {
                TokenOutputStatus::Pending | TokenOutputStatus::Evicted { .. } => None,
                TokenOutputStatus::Confirmed { block_id, .. } => {
                    if in_chain(block_id) {
                        None
                    } else {
                        Some(TokenOutputStatus::Pending)
                    }
                }
                TokenOutputStatus::Spent {
                    confirmed_block_id,
                    confirmed_blockindex,
                    spent_block_id,
                } => {
                    if !in_chain(confirmed_block_id) {
                        Some(TokenOutputStatus::Pending)
                    } else if !in_chain(spent_block_id) {
                        Some(TokenOutputStatus::Confirmed {
                            block_id: confirmed_block_id,
                            blockindex: confirmed_blockindex,
                        })
                    } else {
                        None
                    }
                }
            };

            if let Some(status) = next_status {
                output.status = status;
                self.staged_token_changes.stage_upsert(output.clone());
            }
        }
    }

    fn discover_block_token_outputs(
        &mut self,
        block: &Block,
        block_id: BlockId,
    ) -> Result<(), WalletError> {
        const HARDENED_INDEX_BOUND: u32 = 0x8000_0000;

        if self.token_script_lookahead.is_none() {
            self.token_script_lookahead = Some(TokenScriptLookahead::new(&self.master_key)?);
        }

        let mut seen_in_block: HashSet<(usize, usize)> = HashSet::new();
        loop {
            self.token_script_lookahead
                .as_mut()
                .expect("lookahead initialized")
                .ensure_window(self.next_token_derivation_index)?;

            let mut window_expanded = false;
            for (blockindex, tx) in block.txdata.iter().enumerate() {
                for (vout, txout) in tx.output.iter().enumerate() {
                    if seen_in_block.contains(&(blockindex, vout)) {
                        continue;
                    }
                    let script_bytes = txout.script_pubkey.as_bytes();
                    if script_bytes.len() <= 25 {
                        continue;
                    }
                    let tail_25: &[u8; 25] = &script_bytes[script_bytes.len() - 25..]
                        .try_into()
                        .expect("slice length is 25");
                    let Some(derivation_index) = self
                        .token_script_lookahead
                        .as_ref()
                        .expect("lookahead initialized")
                        .lookup_p2pkh(tail_25)
                    else {
                        continue;
                    };

                    let Some((_, locking_script)) =
                        Inscription::from_txout_with_locking_script(txout)
                    else {
                        continue;
                    };
                    if locking_script.as_bytes() != tail_25 {
                        continue;
                    }

                    seen_in_block.insert((blockindex, vout));
                    let outpoint = OutPoint {
                        txid: tx.compute_txid(),
                        vout: vout as u32,
                    };
                    self.upsert_confirmed_token_output(
                        outpoint,
                        txout,
                        derivation_index,
                        block_id,
                        blockindex,
                    );

                    let candidate_next = derivation_index
                        .saturating_add(1)
                        .min(HARDENED_INDEX_BOUND);
                    if candidate_next > self.next_token_derivation_index {
                        self.next_token_derivation_index = candidate_next;
                        self.staged_token_changes.next_derivation_index = Some(candidate_next);
                        window_expanded = true;
                    }
                }
            }

            if !window_expanded {
                break;
            }
        }
        Ok(())
    }

    fn upsert_confirmed_token_output(
        &mut self,
        outpoint: OutPoint,
        txout: &TxOut,
        derivation_index: u32,
        block_id: BlockId,
        blockindex: usize,
    ) {
        if let Some(existing) = self
            .token_outputs
            .iter_mut()
            .find(|output| output.outpoint == outpoint)
        {
            match existing.status {
                TokenOutputStatus::Confirmed {
                    block_id: existing_id,
                    blockindex: existing_idx,
                } if existing_id == block_id && existing_idx == blockindex => {}
                TokenOutputStatus::Spent {
                    confirmed_block_id, ..
                } if confirmed_block_id == block_id => {}
                _ => {
                    existing.status = TokenOutputStatus::Confirmed {
                        block_id,
                        blockindex,
                    };
                    self.staged_token_changes.stage_upsert(existing.clone());
                }
            }
        } else {
            let output = NameTokenOutput {
                outpoint,
                txout: txout.clone(),
                derivation_index,
                status: TokenOutputStatus::Confirmed {
                    block_id,
                    blockindex,
                },
            };
            self.token_outputs.push(output.clone());
            self.staged_token_changes.stage_upsert(output);
        }
    }

    fn mark_block_spent_token_outputs(&mut self, block: &Block, block_id: BlockId) {
        if !self
            .token_outputs
            .iter()
            .any(NameTokenOutput::is_confirmed_unspent)
        {
            return;
        }

        let confirmed_outpoints: HashSet<OutPoint> = self
            .token_outputs
            .iter()
            .filter(|output| output.is_confirmed_unspent())
            .map(|output| output.outpoint)
            .collect();

        let mut spent_in_block: HashSet<OutPoint> = HashSet::new();
        for tx in &block.txdata {
            for txin in &tx.input {
                if confirmed_outpoints.contains(&txin.previous_output) {
                    spent_in_block.insert(txin.previous_output);
                }
            }
        }
        if spent_in_block.is_empty() {
            return;
        }

        for output in &mut self.token_outputs {
            if !spent_in_block.contains(&output.outpoint) {
                continue;
            }
            if let TokenOutputStatus::Confirmed {
                block_id: confirmed_block_id,
                blockindex: confirmed_blockindex,
            } = output.status
            {
                output.status = TokenOutputStatus::Spent {
                    confirmed_block_id,
                    confirmed_blockindex,
                    spent_block_id: block_id,
                };
                self.staged_token_changes.stage_upsert(output.clone());
            }
        }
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
        global_root: Option<&NameToken>,
        fee_rate: FeeRate,
    ) -> Result<PreparedMint, WalletError> {
        if let Some(root) = global_root {
            return Err(WalletError::LabelAlreadyRegistered {
                label,
                root_outpoint: root.last_outpoint(),
            });
        }
        if self.has_pending_token_for_label(&label) {
            return Err(WalletError::LabelAlreadyPending(label));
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
            token_output: NameTokenOutput {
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

    /// Builds, verifies, hybrid-signs, and finalizes a Same-Index Chain transfer transaction
    /// spending the oldest confirmed owned Name-Token for `label` (by global `first_position`)
    /// at Input 0 and inscribing a protocol-free Output 0 locked to `recipient`.
    pub fn build_and_sign_transfer_transaction(
        &mut self,
        recipient: &NameTokenAddress,
        label: &name_token::Label,
        global_tokens: &[NameToken],
        fee_rate: FeeRate,
    ) -> Result<Transaction, WalletError> {
        let source = self.select_oldest_confirmed_token(label, global_tokens)?;
        if let Some(spending_txid) = self.pending_spend_txid(source.outpoint) {
            return Err(WalletError::TokenPendingSpend {
                label: label.clone(),
                outpoint: source.outpoint,
                spending_txid,
            });
        }

        let expected_inscription = Inscription {
            label: label.clone(),
            sections: vec![],
        };
        self.build_and_sign_update_transaction(&source, recipient, &expected_inscription, fee_rate)
    }

    /// Builds, verifies, hybrid-signs, and finalizes a revocation transaction spending the
    /// oldest confirmed owned Name-Token for `label` (by global `first_position`) at Input 0
    /// into a single non-dust BIP 84 `Internal` change output with no Name-Token inscriptions,
    /// without advancing `next_token_derivation_index`.
    pub fn build_and_sign_revoke_transaction(
        &mut self,
        label: &name_token::Label,
        global_tokens: &[NameToken],
        fee_rate: FeeRate,
    ) -> Result<Transaction, WalletError> {
        let source = self.select_oldest_confirmed_token(label, global_tokens)?;
        if let Some(spending_txid) = self.pending_spend_txid(source.outpoint) {
            return Err(WalletError::TokenPendingSpend {
                label: label.clone(),
                outpoint: source.outpoint,
                spending_txid,
            });
        }

        let (psbt, change_info, bip84_inputs) =
            self.build_token_spend_psbt(&source, TokenSpendOutputs::MandatoryChangeOnly, fee_rate)?;
        let (change_script, change_dust) = change_info.ok_or_else(|| {
            WalletError::TxBuild("revoke transaction missing mandatory internal change output".into())
        })?;
        let spent_prevouts = Self::extract_spent_prevouts(&psbt)?;
        NameToken::verify_revoke_transaction(
            source.outpoint,
            label,
            &spent_prevouts,
            &psbt.unsigned_tx,
        )?;
        if psbt.unsigned_tx.output.len() != 1 {
            return Err(WalletError::TxBuild(format!(
                "revoke transaction must have exactly 1 output, got {}",
                psbt.unsigned_tx.output.len()
            )));
        }
        let output_0 = &psbt.unsigned_tx.output[0];
        if output_0.script_pubkey != change_script {
            return Err(WalletError::TxBuild(
                "revoke output 0 script_pubkey does not match revealed internal change script"
                    .into(),
            ));
        }
        if output_0.value < change_dust {
            return Err(WalletError::TxBuild(format!(
                "revoke output 0 value {} is below dust threshold {change_dust}",
                output_0.value
            )));
        }

        self.hybrid_sign_token_spend_psbt(psbt, &source, &bip84_inputs)
    }

    /// Builds, verifies, hybrid-signs, and finalizes a Same-Index Chain self-update transaction
    /// locking Output 0 to `current_token_address()` without advancing `next_token_derivation_index`.
    pub fn build_and_sign_self_update_transaction(
        &mut self,
        prepared: &PreparedTokenSelfUpdate,
        fee_rate: FeeRate,
    ) -> Result<Transaction, WalletError> {
        let destination = self.current_token_address()?;
        self.build_and_sign_update_transaction(
            &prepared.source,
            &destination,
            &prepared.target_inscription,
            fee_rate,
        )
    }

    fn build_and_sign_update_transaction(
        &mut self,
        source: &NameTokenOutput,
        destination: &NameTokenAddress,
        expected_inscription: &Inscription,
        fee_rate: FeeRate,
    ) -> Result<Transaction, WalletError> {
        let destination_script = destination.script_pubkey();
        let output_0_script = expected_inscription.to_script_pubkey(&destination_script)?;
        let output_0_value = output_0_script.minimal_non_dust();

        let (psbt, _, bip84_inputs) = self.build_token_spend_psbt(
            source,
            TokenSpendOutputs::InscribedWithOptionalChange {
                script_pubkey: output_0_script.clone(),
                value: output_0_value,
            },
            fee_rate,
        )?;
        let spent_prevouts = Self::extract_spent_prevouts(&psbt)?;
        NameToken::verify_update_transaction(
            source.outpoint,
            expected_inscription,
            &spent_prevouts,
            &psbt.unsigned_tx,
        )?;
        let output_0 = psbt
            .unsigned_tx
            .output
            .first()
            .ok_or(UpdateTransactionError::MissingTokenOutput)?;
        if output_0.script_pubkey != output_0_script {
            return Err(WalletError::TxBuild(
                "update output 0 script_pubkey does not match expected destination inscription"
                    .into(),
            ));
        }
        if output_0.value != output_0_value {
            return Err(WalletError::TxBuild(
                "update output 0 value does not match expected minimal non-dust amount".into(),
            ));
        }

        self.hybrid_sign_token_spend_psbt(psbt, source, &bip84_inputs)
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

    /// Returns `true` if BDK's staged `ChangeSet` or staged token mutations are non-empty.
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

    /// Clears all staged mutations across BDK and owned token outputs.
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

    fn pending_spend_txid(&self, outpoint: OutPoint) -> Option<Txid> {
        self.bdk_wallet
            .transactions()
            .filter(|tx| tx.chain_position.is_unconfirmed())
            .find(|tx| {
                tx.tx_node
                    .tx
                    .input
                    .iter()
                    .any(|txin| txin.previous_output == outpoint)
            })
            .map(|tx| tx.tx_node.txid)
    }

    fn select_oldest_confirmed_token(
        &self,
        label: &name_token::Label,
        global_tokens: &[NameToken],
    ) -> Result<NameTokenOutput, WalletError> {
        let mut confirmed_matches: Vec<NameTokenOutput> = Vec::new();
        let mut has_pending = false;
        let mut has_spent = false;
        let mut has_evicted = false;

        for output in &self.token_outputs {
            let Some(inscription) = output.inscription() else {
                continue;
            };
            if inscription.label != *label {
                continue;
            }
            match output.status {
                TokenOutputStatus::Confirmed { .. } => confirmed_matches.push(output.clone()),
                TokenOutputStatus::Pending => has_pending = true,
                TokenOutputStatus::Spent { .. } => has_spent = true,
                TokenOutputStatus::Evicted { .. } => has_evicted = true,
            }
        }

        if confirmed_matches.is_empty() {
            if has_pending {
                return Err(WalletError::TokenPendingConfirmation(label.clone()));
            }
            if has_spent {
                return Err(WalletError::TokenSpent(label.clone()));
            }
            if has_evicted {
                return Err(WalletError::TokenEvicted(label.clone()));
            }
            return Err(WalletError::TokenNotFound(label.clone()));
        }

        let mut best: Option<(&name_token::Position, NameTokenOutput)> = None;
        for output in confirmed_matches {
            let Some(global_token) = global_tokens.iter().find(|token| {
                token.label() == label
                    && !token.is_revoked()
                    && token.last_outpoint() == output.outpoint
            }) else {
                return Err(WalletError::GlobalTokenIndexInconsistent {
                    label: label.clone(),
                    outpoint: output.outpoint,
                });
            };
            let first_pos = global_token.first_position();
            if best
                .as_ref()
                .is_none_or(|(best_pos, _)| first_pos < *best_pos)
            {
                best = Some((first_pos, output));
            }
        }

        Ok(best
            .expect("confirmed_matches is non-empty and all matched global index")
            .1)
    }

    fn build_token_spend_psbt(
        &mut self,
        source: &NameTokenOutput,
        target: TokenSpendOutputs,
        fee_rate: FeeRate,
    ) -> Result<(Psbt, Option<(ScriptBuf, Amount)>, Vec<(KeychainKind, u32, TxOut)>), WalletError>
    {
        // Worst-case un-grinded RFC 6979 ECDSA legacy P2PKH input:
        // outpoint (36) + scriptSig len (1) + scriptSig (108) + sequence (4) = 149 bytes
        const LEGACY_P2PKH_INPUT_BYTES: u64 = 149;
        // P2WPKH input weight: base (36 + 1 + 4 = 41) * 4 + witness (1 + 1 + 73 + 1 + 33 = 109) = 273 wu (~68.25 vB)
        const P2WPKH_INPUT_WEIGHT: Weight = Weight::from_wu(41 * 4 + 109);
        // P2WPKH output serialized size: value (8) + script len varint (1) + OP_0 <20-byte hash> (22) = 31 bytes
        const P2WPKH_TXOUT_BYTES: u64 = 31;

        let change_dust = ScriptBuf::new_p2wpkh(&WPubkeyHash::all_zeros()).minimal_non_dust();

        let tx_overhead_legacy = |out_count: usize| -> u64 {
            // version (4) + in_count (1) + out_count (varint) + locktime (4)
            4 + 1 + Self::varint_len(out_count) + 4
        };
        let tx_overhead_segwit = |in_count: usize, out_count: usize| -> Weight {
            // Non-witness: version (4) + in_count + out_count + locktime (4)
            let base = 4 + Self::varint_len(in_count) + Self::varint_len(out_count) + 4;
            // Witness marker + flag = 2 weight units
            Weight::from_non_witness_data_size(base) + Weight::from_wu(2)
        };
        let txout_bytes = |script: &ScriptBuf| -> u64 {
            8 + Self::varint_len(script.len()) + script.len() as u64
        };
        let fee_for = |weight: Weight| -> Result<Amount, WalletError> {
            fee_rate
                .fee_wu(weight)
                .ok_or_else(|| WalletError::TxBuild("fee calculation overflow".into()))
        };
        let checked_add = |lhs: Amount, rhs: Amount| -> Result<Amount, WalletError> {
            lhs.checked_add(rhs)
                .ok_or_else(|| WalletError::TxBuild("amount calculation overflow".into()))
        };

        let assemble_psbt =
            |selected: &[(OutPoint, KeychainKind, u32, TxOut)],
             outputs: Vec<TxOut>|
             -> Result<(Psbt, Vec<(KeychainKind, u32, TxOut)>), WalletError> {
                let mut inputs = Vec::with_capacity(1 + selected.len());
                inputs.push(bitcoin::TxIn {
                    previous_output: source.outpoint,
                    script_sig: ScriptBuf::new(),
                    sequence: bitcoin::Sequence::MAX,
                    witness: bitcoin::Witness::new(),
                });
                for (op, _, _, _) in selected {
                    inputs.push(bitcoin::TxIn {
                        previous_output: *op,
                        script_sig: ScriptBuf::new(),
                        sequence: bitcoin::Sequence::MAX,
                        witness: bitcoin::Witness::new(),
                    });
                }
                let unsigned_tx = Transaction {
                    version: bitcoin::transaction::Version::TWO,
                    lock_time: bitcoin::absolute::LockTime::ZERO,
                    input: inputs,
                    output: outputs,
                };
                let mut psbt = Psbt::from_unsigned_tx(unsigned_tx)
                    .map_err(|error| WalletError::TxBuild(error.to_string()))?;
                psbt.inputs[0].witness_utxo = Some(source.txout.clone());
                let mut bip84_inputs = Vec::with_capacity(selected.len());
                for (idx, (_, keychain, derivation_index, prev_txout)) in
                    selected.iter().enumerate()
                {
                    psbt.inputs[idx + 1].witness_utxo = Some(prev_txout.clone());
                    bip84_inputs.push((*keychain, *derivation_index, prev_txout.clone()));
                }
                Ok((psbt, bip84_inputs))
            };

        let output_0_bytes = match &target {
            TokenSpendOutputs::InscribedWithOptionalChange { script_pubkey, .. } => {
                txout_bytes(script_pubkey)
            }
            TokenSpendOutputs::MandatoryChangeOnly => P2WPKH_TXOUT_BYTES,
        };

        // 1. Try 0-BIP-84-input legacy transaction.
        let weight_1_1 = Weight::from_non_witness_data_size(
            tx_overhead_legacy(1) + LEGACY_P2PKH_INPUT_BYTES + output_0_bytes,
        );
        let fee_1_1 = fee_for(weight_1_1)?;
        let legacy_needed = match &target {
            TokenSpendOutputs::InscribedWithOptionalChange { value, .. } => {
                checked_add(*value, fee_1_1)?
            }
            TokenSpendOutputs::MandatoryChangeOnly => checked_add(fee_1_1, change_dust)?,
        };
        if source.txout.value >= legacy_needed {
            match target {
                TokenSpendOutputs::InscribedWithOptionalChange {
                    script_pubkey,
                    value,
                } => {
                    let weight_1_2 = Weight::from_non_witness_data_size(
                        tx_overhead_legacy(2)
                            + LEGACY_P2PKH_INPUT_BYTES
                            + output_0_bytes
                            + P2WPKH_TXOUT_BYTES,
                    );
                    let fee_1_2 = fee_for(weight_1_2)?;
                    let min_with_change = checked_add(checked_add(value, fee_1_2)?, change_dust)?;
                    let mut outputs = vec![TxOut {
                        value,
                        script_pubkey,
                    }];
                    if source.txout.value >= min_with_change {
                        let change_script = self
                            .bdk_wallet
                            .next_unused_address(KeychainKind::Internal)
                            .address
                            .script_pubkey();
                        outputs.push(TxOut {
                            value: source.txout.value - value - fee_1_2,
                            script_pubkey: change_script,
                        });
                    }
                    let (psbt, bip84_inputs) = assemble_psbt(&[], outputs)?;
                    return Ok((psbt, None, bip84_inputs));
                }
                TokenSpendOutputs::MandatoryChangeOnly => {
                    let change_script = self
                        .bdk_wallet
                        .next_unused_address(KeychainKind::Internal)
                        .address
                        .script_pubkey();
                    let outputs = vec![TxOut {
                        value: source.txout.value - fee_1_1,
                        script_pubkey: change_script.clone(),
                    }];
                    let (psbt, bip84_inputs) = assemble_psbt(&[], outputs)?;
                    return Ok((psbt, Some((change_script, change_dust)), bip84_inputs));
                }
            }
        }

        // 2. Select economical spendable BIP 84 UTXOs to co-fund via hybrid SegWit.
        let marginal_input_fee = fee_for(P2WPKH_INPUT_WEIGHT)?;
        let excluded: HashSet<OutPoint> = self.unspendable_outpoints().into_iter().collect();
        let mut candidates: Vec<(OutPoint, KeychainKind, u32, TxOut)> = self
            .bdk_wallet
            .list_unspent()
            .filter(|utxo| !excluded.contains(&utxo.outpoint))
            .filter(|utxo| utxo.txout.value > marginal_input_fee)
            .map(|utxo| {
                (
                    utxo.outpoint,
                    utxo.keychain,
                    utxo.derivation_index,
                    utxo.txout,
                )
            })
            .collect();
        // Deterministic ordering: largest value first, then outpoint.
        candidates.sort_by(|a, b| {
            b.3.value
                .cmp(&a.3.value)
                .then_with(|| a.0.txid.cmp(&b.0.txid))
                .then_with(|| a.0.vout.cmp(&b.0.vout))
        });

        let mut selected: Vec<(OutPoint, KeychainKind, u32, TxOut)> = Vec::new();
        let mut total_in = source.txout.value;
        let mut last_segwit_needed = legacy_needed;

        for (outpoint, keychain, derivation_index, txout) in candidates {
            selected.push((outpoint, keychain, derivation_index, txout.clone()));
            total_in = checked_add(total_in, txout.value)?;
            let in_count = 1 + selected.len();
            // +1 wu accounts for legacy Input 0's 0x00 witness-item-count byte in SegWit serialization.
            let weight_1_out = tx_overhead_segwit(in_count, 1)
                + Weight::from_non_witness_data_size(LEGACY_P2PKH_INPUT_BYTES + output_0_bytes)
                + Weight::from_wu(1)
                + P2WPKH_INPUT_WEIGHT * (selected.len() as u64);
            let fee_1_out = fee_for(weight_1_out)?;
            let needed = match &target {
                TokenSpendOutputs::InscribedWithOptionalChange { value, .. } => {
                    checked_add(*value, fee_1_out)?
                }
                TokenSpendOutputs::MandatoryChangeOnly => checked_add(fee_1_out, change_dust)?,
            };
            last_segwit_needed = needed;

            if total_in >= needed {
                match target {
                    TokenSpendOutputs::InscribedWithOptionalChange {
                        script_pubkey,
                        value,
                    } => {
                        let weight_2_out = tx_overhead_segwit(in_count, 2)
                            + Weight::from_non_witness_data_size(
                                LEGACY_P2PKH_INPUT_BYTES + output_0_bytes + P2WPKH_TXOUT_BYTES,
                            )
                            + Weight::from_wu(1)
                            + P2WPKH_INPUT_WEIGHT * (selected.len() as u64);
                        let fee_2_out = fee_for(weight_2_out)?;
                        let min_with_change =
                            checked_add(checked_add(value, fee_2_out)?, change_dust)?;
                        let mut outputs = vec![TxOut {
                            value,
                            script_pubkey,
                        }];
                        if total_in >= min_with_change {
                            let change_script = self
                                .bdk_wallet
                                .next_unused_address(KeychainKind::Internal)
                                .address
                                .script_pubkey();
                            outputs.push(TxOut {
                                value: total_in - value - fee_2_out,
                                script_pubkey: change_script,
                            });
                        }
                        let (psbt, bip84_inputs) = assemble_psbt(&selected, outputs)?;
                        return Ok((psbt, None, bip84_inputs));
                    }
                    TokenSpendOutputs::MandatoryChangeOnly => {
                        let change_script = self
                            .bdk_wallet
                            .next_unused_address(KeychainKind::Internal)
                            .address
                            .script_pubkey();
                        let outputs = vec![TxOut {
                            value: total_in - fee_1_out,
                            script_pubkey: change_script.clone(),
                        }];
                        let (psbt, bip84_inputs) = assemble_psbt(&selected, outputs)?;
                        return Ok((psbt, Some((change_script, change_dust)), bip84_inputs));
                    }
                }
            }
        }

        let needed = if selected.is_empty() {
            legacy_needed
        } else {
            last_segwit_needed
        };
        Err(WalletError::InsufficientFunds {
            needed,
            available: total_in,
            immature: self.bdk_wallet.balance().immature,
        })
    }

    fn varint_len(value: usize) -> u64 {
        match value {
            0..=0xFC => 1,
            0xFD..=0xFFFF => 3,
            0x1_0000..=0xFFFF_FFFF => 5,
            _ => 9,
        }
    }

    fn hybrid_sign_token_spend_psbt(
        &mut self,
        mut psbt: Psbt,
        source: &NameTokenOutput,
        bip84_inputs: &[(KeychainKind, u32, TxOut)],
    ) -> Result<Transaction, WalletError> {
        let secp = Secp256k1::new();

        // Sign BIP 84 SegWit inputs 1..N directly against the full unsigned transaction.
        let mut sighash_cache = SighashCache::new(&psbt.unsigned_tx);
        for (offset, (keychain, derivation_index, prev_txout)) in bip84_inputs.iter().enumerate() {
            let input_index = offset + 1;
            let child_xpriv = KeyDerivationPolicy::bitcoin_key(
                &self.master_key,
                *keychain,
                *derivation_index,
            )?;
            let pubkey = child_xpriv.private_key.public_key(&secp);
            let sighash = sighash_cache
                .p2wpkh_signature_hash(
                    input_index,
                    &prev_txout.script_pubkey,
                    prev_txout.value,
                    EcdsaSighashType::All,
                )
                .map_err(|error| WalletError::Signing(error.to_string()))?;
            let message = Message::from_digest_slice(sighash.as_ref())
                .map_err(|error| WalletError::Signing(error.to_string()))?;
            let sig = EcdsaSignature::sighash_all(
                secp.sign_ecdsa(&message, &child_xpriv.private_key),
            );
            let mut witness = bitcoin::Witness::new();
            witness.push(sig.serialize());
            witness.push(pubkey.serialize());
            psbt.inputs[input_index].final_script_witness = Some(witness);
        }

        // Sign legacy P2PKH Input 0 directly over the full persisted source scriptPubKey.
        let source_xpriv =
            KeyDerivationPolicy::name_token_utxo_key(&self.master_key, source.derivation_index)?;
        let source_pubkey = BitcoinPublicKey::new(source_xpriv.private_key.public_key(&secp));
        let sighash = sighash_cache
            .legacy_signature_hash(0, &source.txout.script_pubkey, EcdsaSighashType::All.to_u32())
            .map_err(|error| WalletError::Signing(error.to_string()))?;
        let message = Message::from_digest_slice(sighash.as_ref())
            .map_err(|error| WalletError::Signing(error.to_string()))?;
        let sig = secp.sign_ecdsa(&message, &source_xpriv.private_key);
        let serialized_sig = EcdsaSignature::sighash_all(sig).serialize();
        let script_sig = ScriptBuilder::new()
            .push_slice(serialized_sig)
            .push_key(&source_pubkey)
            .into_script();
        psbt.inputs[0].final_script_sig = Some(script_sig);

        psbt.extract_tx()
            .map_err(|error| WalletError::Finalization(error.to_string()))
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

    fn is_trusted_spendable_utxo(&self, utxo: &bdk_wallet::LocalOutput) -> bool {
        const COINBASE_MATURITY: u32 = 100;
        let tip_height = self.bdk_wallet.latest_checkpoint().height();
        let wallet_tx = self.bdk_wallet.get_tx(utxo.outpoint.txid);

        if let Some(ref tx) = wallet_tx {
            if tx.tx_node.tx.is_coinbase() {
                return match utxo.chain_position {
                    ChainPosition::Confirmed { anchor, .. } => {
                        let confirmations = tip_height
                            .checked_sub(anchor.block_id.height)
                            .map_or(0, |delta| delta + 1);
                        confirmations >= COINBASE_MATURITY
                    }
                    ChainPosition::Unconfirmed { .. } => false,
                };
            }
        }

        if matches!(utxo.chain_position, ChainPosition::Confirmed { .. }) {
            return true;
        }

        if utxo.keychain == KeychainKind::External {
            return false;
        }

        // Unconfirmed Internal change output: trust iff the creating transaction is present and
        // spends at least one BDK-owned BIP 84 input or a confirmed wallet-owned NameTokenOutput.
        let Some(tx) = wallet_tx else {
            return false;
        };
        let (sent, _) = self.bdk_wallet.sent_and_received(&tx.tx_node.tx);
        if sent > Amount::ZERO {
            return true;
        }
        self.token_outputs.iter().any(|token| {
            matches!(token.status, TokenOutputStatus::Confirmed { .. })
                && tx
                    .tx_node
                    .tx
                    .input
                    .iter()
                    .any(|txin| txin.previous_output == token.outpoint)
        })
    }

    fn unspendable_outpoints(&self) -> Vec<OutPoint> {
        self.bdk_wallet
            .list_unspent()
            .filter(|utxo| !self.is_trusted_spendable_utxo(utxo))
            .map(|utxo| utxo.outpoint)
            .collect()
    }
}

enum TokenSpendOutputs {
    InscribedWithOptionalChange {
        script_pubkey: ScriptBuf,
        value: Amount,
    },
    MandatoryChangeOnly,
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
    use nostr_sdk::PublicKey;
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
        let existing_token = NameTokenOutput {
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
            DnsNostrWallet::from_loaded(loaded_bdk, master_key, vec![existing_token], 2)
                .unwrap();

        assert_eq!(reloaded.next_token_derivation_index(), 5);
        let next = reloaded.reveal_next_bitcoin_address();
        assert_eq!(next.index, 1);
        assert_eq!(next.address.to_string(), MAINNET_EXTERNAL_1);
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
            .build_and_sign_mint_transaction(alice.clone(), None, fee_rate)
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
        assert!(wallet.has_pending_token_for_label(&alice));
        assert!(wallet.has_staged_changes());

        // Token output at 0x6E616D65/0 is excluded from BIP 84 spendable balance.
        let balance_after_alice = wallet.spendable_balance();
        assert!(balance_after_alice <= initial_balance - Amount::from_sat(720));

        // Second sequential mint advances derivation index to 1 and spends trusted_pending change.
        let bob = Label::new("bob").unwrap();
        let prepared_bob = wallet
            .build_and_sign_mint_transaction(bob.clone(), None, fee_rate)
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
            .build_and_sign_mint_transaction(Label::new("alice").unwrap(), None, fee_rate)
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
            .build_and_sign_mint_transaction(alice.clone(), None, fee_rate)
            .unwrap();
        let txid = prepared.transaction.compute_txid();
        wallet.record_broadcasted_mint(prepared, 1_700_000_100);

        let err = wallet
            .build_and_sign_mint_transaction(alice.clone(), None, fee_rate)
            .unwrap_err();
        assert_eq!(err, WalletError::LabelAlreadyPending(alice.clone()));

        wallet.apply_evicted_txs(vec![(txid, 1_700_000_200)]);
        assert!(!wallet.has_pending_token_for_label(&alice));

        let remint = wallet
            .build_and_sign_mint_transaction(alice.clone(), None, fee_rate)
            .unwrap();
        assert_eq!(remint.token_output.derivation_index, 1);
    }

    #[test]
    fn unconfirmed_txids_includes_pending_token_even_when_conflicted_in_bdk() {
        let (mut wallet, tip) = funded_regtest_wallet(Amount::from_btc(1.0).unwrap());
        let fee_rate = FeeRate::from_sat_per_kwu(250);

        // Mint alice spending the funded UTXO.
        let prepared = wallet
            .build_and_sign_mint_transaction(Label::new("alice").unwrap(), None, fee_rate)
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
            .build_and_sign_mint_transaction(Label::new("alice").unwrap(), None, fee_rate)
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

    fn make_token_tx(
        network: Network,
        label: &str,
        nostr_pubkey: nostr_sdk::PublicKey,
        derivation_index: u32,
        prev_tag: u8,
    ) -> Transaction {
        let token = DnsNostrToken::new(Label::new(label).unwrap(), nostr_pubkey);
        let locking_script = expected_p2pkh_for_index(network, derivation_index);
        let script_pubkey = token.to_script_pubkey(&locking_script).unwrap();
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
                value: script_pubkey.minimal_non_dust(),
                script_pubkey,
            }],
        }
    }

    fn make_spend_tx(outpoint: OutPoint) -> Transaction {
        Transaction {
            version: TxVersion::TWO,
            lock_time: LockTime::ZERO,
            input: vec![TxIn {
                previous_output: outpoint,
                script_sig: ScriptBuf::new(),
                sequence: Sequence::MAX,
                witness: Witness::new(),
            }],
            output: vec![TxOut {
                value: Amount::from_sat(500),
                script_pubkey: ScriptBuf::new_p2pkh(&bitcoin::PubkeyHash::all_zeros()),
            }],
        }
    }

    #[test]
    fn lookahead_window_bounds_and_hardened_clamp() {
        let master = Xpriv::new_master(Network::Regtest, &sample_mnemonic().to_seed("")).unwrap();
        let mut lookahead = TokenScriptLookahead::new(&master).unwrap();
        lookahead.ensure_window(0).unwrap();
        assert_eq!(lookahead.derived_up_to, 20);
        assert_eq!(lookahead.p2pkh_to_index.len(), 20);
        let debug_str = format!("{lookahead:?}");
        assert!(debug_str.contains("derived_up_to: 20"));
        assert!(!debug_str.contains("xprv"));

        // Clamp near 0x8000_0000 without overflowing or attempting hardened derivation.
        lookahead.derived_up_to = 0x7FFF_FFFB;
        lookahead.ensure_window(0x7FFF_FFFB).unwrap();
        assert_eq!(lookahead.derived_up_to, 0x8000_0000);
    }

    #[test]
    fn discovers_historical_token_outputs_across_gap_limit_and_out_of_order_block() {
        let mut wallet = DnsNostrWallet::new(&sample_mnemonic(), Network::Regtest).unwrap();
        let genesis = wallet.latest_checkpoint().block_id();
        let pubkey = nostr_sdk::Keys::generate().public_key();

        // Out-of-order within one block: index 20 appears BEFORE index 19 and index 0.
        let tx20 = make_token_tx(Network::Regtest, "twenty", pubkey, 20, 20);
        let tx19 = make_token_tx(Network::Regtest, "nineteen", pubkey, 19, 19);
        let tx0 = make_token_tx(Network::Regtest, "zero", pubkey, 0, 1);

        let block1 = make_block(genesis.hash, 1, vec![tx20.clone(), tx19.clone(), tx0.clone()]);
        wallet.apply_block_connected_to(&block1, 1, genesis).unwrap();

        assert_eq!(wallet.token_outputs().len(), 3);
        assert_eq!(wallet.next_token_derivation_index(), 21);
        let active = wallet.active_tokens();
        assert!(active.iter().any(|t| t.label.as_bytes() == b"zero"));
        assert!(active.iter().any(|t| t.label.as_bytes() == b"nineteen"));
        assert!(active.iter().any(|t| t.label.as_bytes() == b"twenty"));
    }

    #[test]
    fn rejects_forged_op_return_before_p2pkh_and_accepts_multi_section_inscription() {
        use bitcoin::opcodes::all::{OP_ENDIF, OP_IF, OP_NOP, OP_RETURN};
        use bitcoin::opcodes::OP_FALSE;

        let mut wallet = DnsNostrWallet::new(&sample_mnemonic(), Network::Regtest).unwrap();
        let genesis = wallet.latest_checkpoint().block_id();
        let p2pkh_0 = expected_p2pkh_for_index(Network::Regtest, 0);
        let p2pkh_1 = expected_p2pkh_for_index(Network::Regtest, 1);
        let pubkey = nostr_sdk::Keys::generate().public_key();

        // Forged: <valid inscription> OP_RETURN <wallet P2PKH at index 0>
        let token = DnsNostrToken::new(Label::new("forged").unwrap(), pubkey);
        let mut forged_lock = vec![OP_RETURN.to_u8()];
        forged_lock.extend_from_slice(p2pkh_0.as_bytes());
        let forged_script = token
            .to_script_pubkey(&ScriptBuf::from_bytes(forged_lock))
            .unwrap();
        let forged_tx = Transaction {
            version: TxVersion::TWO,
            lock_time: LockTime::ZERO,
            input: vec![],
            output: vec![TxOut {
                value: Amount::from_sat(1_000),
                script_pubkey: forged_script,
            }],
        };

        // Valid multi-section inscription at index 1
        let mut raw_multi = vec![OP_FALSE.to_u8(), OP_IF.to_u8(), 4];
        raw_multi.extend_from_slice(b"name");
        raw_multi.push(5);
        raw_multi.extend_from_slice(b"valid");
        raw_multi.push(OP_NOP.to_u8());
        raw_multi.push(5);
        raw_multi.extend_from_slice(b"extra");
        raw_multi.push(4);
        raw_multi.extend_from_slice(b"meta");
        raw_multi.push(OP_NOP.to_u8());
        raw_multi.push(9);
        raw_multi.extend_from_slice(b"dns-nostr");
        raw_multi.push(32);
        raw_multi.extend_from_slice(&pubkey.to_bytes());
        raw_multi.push(OP_ENDIF.to_u8());
        raw_multi.extend_from_slice(p2pkh_1.as_bytes());
        let valid_script = ScriptBuf::from_bytes(raw_multi);
        let valid_tx = Transaction {
            version: TxVersion::TWO,
            lock_time: LockTime::ZERO,
            input: vec![],
            output: vec![TxOut {
                value: Amount::from_sat(1_000),
                script_pubkey: valid_script,
            }],
        };

        let block1 = make_block(genesis.hash, 1, vec![forged_tx, valid_tx.clone()]);
        wallet.apply_block_connected_to(&block1, 1, genesis).unwrap();

        assert_eq!(wallet.token_outputs().len(), 1);
        assert_eq!(wallet.token_outputs()[0].outpoint.txid, valid_tx.compute_txid());
        assert_eq!(wallet.token_outputs()[0].derivation_index, 1);
        assert!(!wallet.has_pending_token_for_label(&Label::new("forged").unwrap()));
        assert!(wallet
            .active_tokens()
            .iter()
            .any(|t| t.label.as_bytes() == b"valid"));
    }

    #[test]
    fn tracks_foreign_pubkey_output_during_sync() {
        let mut wallet = DnsNostrWallet::new(&sample_mnemonic(), Network::Regtest).unwrap();
        let genesis = wallet.latest_checkpoint().block_id();
        let foreign_pubkey = nostr_sdk::Keys::generate().public_key();
        assert_ne!(foreign_pubkey.to_hex(), ALICE_NOSTR_PUBLIC);

        let tx = make_token_tx(Network::Regtest, "alice", foreign_pubkey, 0, 1);
        let block1 = make_block(genesis.hash, 1, vec![tx]);
        wallet.apply_block_connected_to(&block1, 1, genesis).unwrap();

        assert_eq!(wallet.token_outputs().len(), 1);
        assert_eq!(wallet.next_token_derivation_index(), 1);
        assert!(wallet
            .active_tokens()
            .iter()
            .any(|t| t.label.as_bytes() == b"alice"));
    }

    #[test]
    fn marks_confirmed_token_spent_in_later_block_and_same_block() {
        let mut wallet = DnsNostrWallet::new(&sample_mnemonic(), Network::Regtest).unwrap();
        let genesis = wallet.latest_checkpoint().block_id();
        let pubkey = nostr_sdk::Keys::generate().public_key();

        let tx_a = make_token_tx(Network::Regtest, "alice", pubkey, 0, 1);
        let out_a = OutPoint {
            txid: tx_a.compute_txid(),
            vout: 0,
        };
        let block1 = make_block(genesis.hash, 1, vec![tx_a]);
        wallet.apply_block_connected_to(&block1, 1, genesis).unwrap();
        let tip1 = wallet.latest_checkpoint().block_id();

        let tx_b = make_token_tx(Network::Regtest, "bob", pubkey, 1, 2);
        let out_b = OutPoint {
            txid: tx_b.compute_txid(),
            vout: 0,
        };
        let spend_a = make_spend_tx(out_a);
        let spend_b = make_spend_tx(out_b);
        let block2 = make_block(tip1.hash, 2, vec![spend_a, tx_b, spend_b]);
        wallet.apply_block_connected_to(&block2, 2, tip1).unwrap();
        let tip2 = wallet.latest_checkpoint().block_id();

        assert_eq!(
            wallet.token_outputs()[0].status,
            TokenOutputStatus::Spent {
                confirmed_block_id: tip1,
                confirmed_blockindex: 0,
                spent_block_id: tip2,
            }
        );
        assert_eq!(
            wallet.token_outputs()[1].status,
            TokenOutputStatus::Spent {
                confirmed_block_id: tip2,
                confirmed_blockindex: 1,
                spent_block_id: tip2,
            }
        );
    }

    #[test]
    fn shallow_reorg_restores_spent_token_to_confirmed() {
        let mut wallet = DnsNostrWallet::new(&sample_mnemonic(), Network::Regtest).unwrap();
        let genesis = wallet.latest_checkpoint().block_id();
        let pubkey = nostr_sdk::Keys::generate().public_key();

        let tx_a = make_token_tx(Network::Regtest, "alice", pubkey, 0, 1);
        let out_a = OutPoint {
            txid: tx_a.compute_txid(),
            vout: 0,
        };
        let block1 = make_block(genesis.hash, 1, vec![tx_a]);
        wallet.apply_block_connected_to(&block1, 1, genesis).unwrap();
        let tip1 = wallet.latest_checkpoint().block_id();

        let block2 = make_block(tip1.hash, 2, vec![make_spend_tx(out_a)]);
        wallet.apply_block_connected_to(&block2, 2, tip1).unwrap();
        assert!(matches!(
            wallet.token_outputs()[0].status,
            TokenOutputStatus::Spent { .. }
        ));

        // Disconnect block 2 only -> restores Confirmed with original (tip1, 0).
        let alt_block2 = make_block(tip1.hash, 200, vec![]);
        wallet
            .apply_block_connected_to(&alt_block2, 2, tip1)
            .unwrap();
        assert_eq!(
            wallet.token_outputs()[0].status,
            TokenOutputStatus::Confirmed {
                block_id: tip1,
                blockindex: 0,
            }
        );
    }

    #[test]
    fn deep_reorg_demotes_confirmed_and_spent_tokens_to_pending_and_keeps_index_monotonic() {
        let mut wallet = DnsNostrWallet::new(&sample_mnemonic(), Network::Regtest).unwrap();
        let genesis = wallet.latest_checkpoint().block_id();
        let pubkey = nostr_sdk::Keys::generate().public_key();

        let tx_a = make_token_tx(Network::Regtest, "alice", pubkey, 0, 1);
        let tx_b = make_token_tx(Network::Regtest, "bob", pubkey, 1, 2);
        let out_a = OutPoint {
            txid: tx_a.compute_txid(),
            vout: 0,
        };
        let block1 = make_block(genesis.hash, 1, vec![tx_a, tx_b]);
        wallet.apply_block_connected_to(&block1, 1, genesis).unwrap();
        let tip1 = wallet.latest_checkpoint().block_id();

        let block2 = make_block(tip1.hash, 2, vec![make_spend_tx(out_a)]);
        wallet.apply_block_connected_to(&block2, 2, tip1).unwrap();
        assert_eq!(wallet.next_token_derivation_index(), 2);

        // Disconnect block 1 -> both Spent and Confirmed demote to Pending; index stays 2.
        let alt_block1 = make_block(genesis.hash, 100, vec![]);
        wallet
            .apply_block_connected_to(&alt_block1, 1, genesis)
            .unwrap();
        assert_eq!(wallet.token_outputs()[0].status, TokenOutputStatus::Pending);
        assert_eq!(wallet.token_outputs()[1].status, TokenOutputStatus::Pending);
        assert_eq!(wallet.next_token_derivation_index(), 2);
    }

    #[test]
    fn same_block_create_and_spend_reorg_into_create_only_and_empty_replacement_blocks() {
        let mut wallet = DnsNostrWallet::new(&sample_mnemonic(), Network::Regtest).unwrap();
        let genesis = wallet.latest_checkpoint().block_id();
        let pubkey = nostr_sdk::Keys::generate().public_key();

        let tx_a = make_token_tx(Network::Regtest, "alice", pubkey, 0, 1);
        let out_a = OutPoint {
            txid: tx_a.compute_txid(),
            vout: 0,
        };
        let block1 = make_block(genesis.hash, 1, vec![tx_a.clone(), make_spend_tx(out_a)]);
        wallet.apply_block_connected_to(&block1, 1, genesis).unwrap();
        assert!(matches!(
            wallet.token_outputs()[0].status,
            TokenOutputStatus::Spent { .. }
        ));

        // Reorg into a replacement block containing only the creation tx -> Confirmed at new block.
        let alt_create_only = make_block(genesis.hash, 101, vec![tx_a]);
        wallet
            .apply_block_connected_to(&alt_create_only, 1, genesis)
            .unwrap();
        assert_eq!(
            wallet.token_outputs()[0].status,
            TokenOutputStatus::Confirmed {
                block_id: BlockId {
                    height: 1,
                    hash: alt_create_only.block_hash(),
                },
                blockindex: 0,
            }
        );

        // Reorg into an empty replacement block -> Pending.
        let alt_empty = make_block(genesis.hash, 102, vec![]);
        wallet
            .apply_block_connected_to(&alt_empty, 1, genesis)
            .unwrap();
        assert_eq!(wallet.token_outputs()[0].status, TokenOutputStatus::Pending);
    }

    #[test]
    fn idempotent_block_reapplication_does_not_demote_or_restage() {
        let mut wallet = DnsNostrWallet::new(&sample_mnemonic(), Network::Regtest).unwrap();
        let genesis = wallet.latest_checkpoint().block_id();
        let pubkey = nostr_sdk::Keys::generate().public_key();

        let tx_a = make_token_tx(Network::Regtest, "alice", pubkey, 0, 1);
        let out_a = OutPoint {
            txid: tx_a.compute_txid(),
            vout: 0,
        };
        let block1 = make_block(genesis.hash, 1, vec![tx_a]);
        wallet.apply_block_connected_to(&block1, 1, genesis).unwrap();
        let tip1 = wallet.latest_checkpoint().block_id();

        let block2 = make_block(tip1.hash, 2, vec![make_spend_tx(out_a)]);
        wallet.apply_block_connected_to(&block2, 2, tip1).unwrap();
        wallet.clear_staged_changes();

        // Re-applying block 1 and block 2 must preserve Spent and stage nothing.
        wallet.apply_block_connected_to(&block1, 1, genesis).unwrap();
        wallet.apply_block_connected_to(&block2, 2, tip1).unwrap();
        assert!(matches!(
            wallet.token_outputs()[0].status,
            TokenOutputStatus::Spent { .. }
        ));
        assert!(wallet.staged_token_changes().is_empty());
    }

    #[test]
    fn evicted_local_mint_reconfirms_when_mined_later() {
        let (mut wallet, tip1) = funded_regtest_wallet(Amount::from_btc(1.0).unwrap());
        let prepared = wallet
            .build_and_sign_mint_transaction(
                Label::new("alice").unwrap(),
                None,
                FeeRate::from_sat_per_kwu(250),
            )
            .unwrap();
        let mint_tx = prepared.transaction.clone();
        let mint_txid = mint_tx.compute_txid();
        wallet.record_broadcasted_mint(prepared, 1_700_000_100);
        wallet.apply_evicted_txs(vec![(mint_txid, 1_700_000_200)]);
        assert!(matches!(
            wallet.token_outputs()[0].status,
            TokenOutputStatus::Evicted { .. }
        ));

        let block2 = make_block(tip1.hash, 2, vec![mint_tx]);
        wallet.apply_block_connected_to(&block2, 2, tip1).unwrap();
        assert_eq!(
            wallet.token_outputs()[0].status,
            TokenOutputStatus::Confirmed {
                block_id: BlockId {
                    height: 2,
                    hash: block2.block_hash(),
                },
                blockindex: 0,
            }
        );
    }

    fn make_global_root(tx: &Transaction, block_id: BlockId, blockindex: usize) -> NameToken {
        use name_token::{NameTokenEvent, Position};
        let inscription = Inscription::from_txout(&tx.output[0]).unwrap();
        let position = Position::new(
            block_id,
            blockindex,
            OutPoint {
                txid: tx.compute_txid(),
                vout: 0,
            },
        );
        NameToken::new(
            inscription.label.clone(),
            vec![NameTokenEvent::Minted {
                position,
                inscription,
            }],
        )
    }

    #[test]
    fn build_and_sign_mint_rejects_global_root_and_pending_check_ignores_confirmed_spent_evicted() {
        let (mut wallet, tip1) = funded_regtest_wallet(Amount::from_btc(1.0).unwrap());
        let pubkey = nostr_sdk::Keys::generate().public_key();
        let alice = Label::new("alice").unwrap();
        let fee_rate = FeeRate::from_sat_per_kwu(250);

        let tx_a = make_token_tx(Network::Regtest, "alice", pubkey, 0, 1);
        let out_a = OutPoint {
            txid: tx_a.compute_txid(),
            vout: 0,
        };
        let block2 = make_block(tip1.hash, 2, vec![tx_a.clone()]);
        let block2_id = BlockId {
            height: 2,
            hash: block2.block_hash(),
        };
        let global_root = make_global_root(&tx_a, block2_id, 0);

        let err = wallet
            .build_and_sign_mint_transaction(alice.clone(), Some(&global_root), fee_rate)
            .unwrap_err();
        assert_eq!(
            err,
            WalletError::LabelAlreadyRegistered {
                label: alice.clone(),
                root_outpoint: out_a,
            }
        );

        wallet.apply_block_connected_to(&block2, 2, tip1).unwrap();
        assert!(!wallet.has_pending_token_for_label(&alice));

        let block3 = make_block(block2_id.hash, 3, vec![make_spend_tx(out_a)]);
        wallet.apply_block_connected_to(&block3, 3, block2_id).unwrap();
        assert!(!wallet.has_pending_token_for_label(&alice));
    }

    #[test]
    fn prepare_dns_publish_ready_produces_verifiable_kind_1_event() {
        let mut wallet = DnsNostrWallet::new(&sample_mnemonic(), Network::Regtest).unwrap();
        let genesis = wallet.latest_checkpoint().block_id();
        let alice = Label::new("alice").unwrap();
        let alice_pubkey = PublicKey::from_hex(ALICE_NOSTR_PUBLIC).unwrap();
        let zone = ZoneFile::parse(
            &alice,
            "@ IN SOA . admin.example.com. 1 3600 600 86400 300\r\ntext IN TXT \"hi\"\r\n",
        )
        .unwrap();

        let tx = make_token_tx(Network::Regtest, "alice", alice_pubkey, 0, 1);
        let block1 = make_block(genesis.hash, 1, vec![tx.clone()]);
        let block1_id = BlockId {
            height: 1,
            hash: block1.block_hash(),
        };
        wallet.apply_block_connected_to(&block1, 1, genesis).unwrap();
        let global_root = make_global_root(&tx, block1_id, 0);

        let plan = wallet
            .prepare_dns_publish(&alice, &zone, Some(&global_root))
            .unwrap();
        match plan {
            DnsPublishPlan::Ready { event } => assert!(event.verify().is_ok()),
            DnsPublishPlan::NeedsTokenUpdate { .. } => panic!("expected Ready plan"),
        }
    }

    #[test]
    fn prepare_dns_publish_classifies_foreign_malformed_and_duplicate_sections() {
        let mut wallet = DnsNostrWallet::new(&sample_mnemonic(), Network::Regtest).unwrap();
        let genesis = wallet.latest_checkpoint().block_id();
        let alice = Label::new("alice").unwrap();
        let alice_name = name_token::Label::try_from(alice.as_bytes()).unwrap();
        let alice_pubkey = PublicKey::from_hex(ALICE_NOSTR_PUBLIC).unwrap();
        let foreign_pubkey = nostr_sdk::Keys::generate().public_key();
        let zone = ZoneFile::parse(
            &alice,
            "@ IN SOA . admin.example.com. 1 3600 600 86400 300\ntext IN TXT \"hi\"\n",
        )
        .unwrap();

        let sec = |proto: &[u8], args: &[&[u8]]| {
            name_token::inscription::InscriptionSection::new(
                name_token::ScriptPush::try_from(proto).unwrap(),
                args.iter()
                    .map(|a| name_token::ScriptPush::try_from(*a).unwrap())
                    .collect(),
            )
        };

        // 1. Foreign first section -> NeedsTokenUpdate (even when matching duplicate exists at idx 1).
        let tx_foreign = make_token_tx(Network::Regtest, "alice", foreign_pubkey, 0, 1);
        let tx_owned = make_token_tx(Network::Regtest, "alice", alice_pubkey, 1, 2);
        // 2. Duplicate dns-nostr with matching first section -> Ready.
        let dup_matching_ins = Inscription {
            label: alice_name.clone(),
            sections: vec![
                sec(b"dns-nostr", &[alice_pubkey.to_bytes().as_slice()]),
                sec(b"dns-nostr", &[foreign_pubkey.to_bytes().as_slice()]),
            ],
        };
        let tx_dup_matching = make_generic_token_tx(Network::Regtest, &dup_matching_ins, 2, 3);
        // 3. Duplicate dns-nostr with foreign first section -> NeedsTokenUpdate (preserves other-proto).
        let dup_foreign_ins = Inscription {
            label: alice_name.clone(),
            sections: vec![
                sec(b"other-proto", &[b"keep-me"]),
                sec(b"dns-nostr", &[foreign_pubkey.to_bytes().as_slice()]),
                sec(b"dns-nostr", &[alice_pubkey.to_bytes().as_slice()]),
            ],
        };
        let tx_dup_foreign = make_generic_token_tx(Network::Regtest, &dup_foreign_ins, 3, 4);
        // 4. Malformed dns-nostr section -> NeedsTokenUpdate.
        let malformed_ins = Inscription {
            label: alice_name.clone(),
            sections: vec![sec(b"dns-nostr", &[b"short"])],
        };
        let tx_malformed = make_generic_token_tx(Network::Regtest, &malformed_ins, 4, 5);

        let block1 = make_block(
            genesis.hash,
            1,
            vec![
                tx_foreign.clone(),
                tx_owned,
                tx_dup_matching.clone(),
                tx_dup_foreign.clone(),
                tx_malformed.clone(),
            ],
        );
        let block1_id = BlockId {
            height: 1,
            hash: block1.block_hash(),
        };
        wallet.apply_block_connected_to(&block1, 1, genesis).unwrap();

        let foreign_root = make_global_root(&tx_foreign, block1_id, 0);
        assert!(matches!(
            wallet
                .prepare_dns_publish(&alice, &zone, Some(&foreign_root))
                .unwrap(),
            DnsPublishPlan::NeedsTokenUpdate { .. }
        ));

        let dup_matching_root = make_global_root(&tx_dup_matching, block1_id, 2);
        assert!(matches!(
            wallet
                .prepare_dns_publish(&alice, &zone, Some(&dup_matching_root))
                .unwrap(),
            DnsPublishPlan::Ready { .. }
        ));

        let dup_foreign_root = make_global_root(&tx_dup_foreign, block1_id, 3);
        match wallet
            .prepare_dns_publish(&alice, &zone, Some(&dup_foreign_root))
            .unwrap()
        {
            DnsPublishPlan::NeedsTokenUpdate { event, update } => {
                assert!(event.verify().is_ok());
                assert_eq!(update.target_inscription.sections.len(), 2);
                assert_eq!(
                    update.target_inscription.sections[0].protocol.as_bytes(),
                    b"other-proto"
                );
                assert_eq!(
                    DnsNostrToken::try_from_inscription(&update.target_inscription)
                        .unwrap()
                        .nostr_pubkey,
                    alice_pubkey
                );
            }
            DnsPublishPlan::Ready { .. } => panic!("expected NeedsTokenUpdate"),
        }

        let malformed_root = make_global_root(&tx_malformed, block1_id, 4);
        match wallet
            .prepare_dns_publish(&alice, &zone, Some(&malformed_root))
            .unwrap()
        {
            DnsPublishPlan::NeedsTokenUpdate { update, .. } => {
                assert_eq!(
                    DnsNostrToken::try_from_inscription(&update.target_inscription)
                        .unwrap()
                        .nostr_pubkey,
                    alice_pubkey
                );
            }
            DnsPublishPlan::Ready { .. } => panic!("expected NeedsTokenUpdate"),
        }
    }

    #[test]
    fn prepare_dns_publish_enforces_error_precedence_matrix() {
        let mut wallet = DnsNostrWallet::new(&sample_mnemonic(), Network::Regtest).unwrap();
        let genesis = wallet.latest_checkpoint().block_id();
        let alice = Label::new("alice").unwrap();
        let alice_pubkey = PublicKey::from_hex(ALICE_NOSTR_PUBLIC).unwrap();
        let foreign_pubkey = nostr_sdk::Keys::generate().public_key();
        let zone = ZoneFile::parse(
            &alice,
            "@ IN SOA . admin.example.com. 1 3600 600 86400 300\ntext IN TXT \"hi\"\n",
        )
        .unwrap();

        let alice_name_label = name_token::Label::try_from(alice.as_bytes()).unwrap();

        // 1. TokenNotFound
        assert_eq!(
            wallet.prepare_dns_publish(&alice, &zone, None).unwrap_err(),
            WalletError::TokenNotFound(alice_name_label.clone())
        );

        // 2. Evicted
        let tx_evicted = make_token_tx(Network::Regtest, "alice", alice_pubkey, 0, 1);
        wallet.token_outputs.push(NameTokenOutput {
            outpoint: OutPoint {
                txid: tx_evicted.compute_txid(),
                vout: 0,
            },
            txout: tx_evicted.output[0].clone(),
            derivation_index: 0,
            status: TokenOutputStatus::Evicted { evicted_at: 100 },
        });
        assert_eq!(
            wallet.prepare_dns_publish(&alice, &zone, None).unwrap_err(),
            WalletError::TokenEvicted(alice_name_label.clone())
        );

        // 3. Spent > Evicted
        let tx_spent = make_token_tx(Network::Regtest, "alice", alice_pubkey, 1, 2);
        wallet.token_outputs.push(NameTokenOutput {
            outpoint: OutPoint {
                txid: tx_spent.compute_txid(),
                vout: 0,
            },
            txout: tx_spent.output[0].clone(),
            derivation_index: 1,
            status: TokenOutputStatus::Spent {
                confirmed_block_id: genesis,
                confirmed_blockindex: 0,
                spent_block_id: genesis,
            },
        });
        assert_eq!(
            wallet.prepare_dns_publish(&alice, &zone, None).unwrap_err(),
            WalletError::TokenSpent(alice_name_label.clone())
        );

        // 4. Pending name-only token > Spent (fixes misclassification as TokenNotFound).
        let name_only_inscription = Inscription {
            label: name_token::label::Label::try_new(b"alice".to_vec()).unwrap(),
            sections: vec![],
        };
        let locking_script = expected_p2pkh_for_index(Network::Regtest, 4);
        let name_only_script = name_only_inscription
            .to_script_pubkey(&locking_script)
            .unwrap();
        wallet.token_outputs.push(NameTokenOutput {
            outpoint: OutPoint {
                txid: Txid::from_byte_array([0xAA; 32]),
                vout: 0,
            },
            txout: TxOut {
                value: name_only_script.minimal_non_dust(),
                script_pubkey: name_only_script,
            },
            derivation_index: 4,
            status: TokenOutputStatus::Pending,
        });
        assert_eq!(
            wallet.prepare_dns_publish(&alice, &zone, None).unwrap_err(),
            WalletError::TokenPendingConfirmation(alice_name_label.clone())
        );

        // 5. GlobalTokenIndexInconsistent > Pending when global_root is None but local Confirmed exists.
        let tx_foreign = make_token_tx(Network::Regtest, "alice", foreign_pubkey, 3, 4);
        let foreign_outpoint = OutPoint {
            txid: tx_foreign.compute_txid(),
            vout: 0,
        };
        wallet.token_outputs.push(NameTokenOutput {
            outpoint: foreign_outpoint,
            txout: tx_foreign.output[0].clone(),
            derivation_index: 3,
            status: TokenOutputStatus::Confirmed {
                block_id: genesis,
                blockindex: 0,
            },
        });
        assert_eq!(
            wallet.prepare_dns_publish(&alice, &zone, None).unwrap_err(),
            WalletError::GlobalTokenIndexInconsistent {
                label: alice_name_label,
                outpoint: foreign_outpoint,
            }
        );

        // 6. Confirmed mismatch when global_root points to foreign output -> NeedsTokenUpdate.
        let foreign_root = make_global_root(&tx_foreign, genesis, 0);
        assert!(matches!(
            wallet
                .prepare_dns_publish(&alice, &zone, Some(&foreign_root))
                .unwrap(),
            DnsPublishPlan::NeedsTokenUpdate { .. }
        ));

        // 7. Confirmed matching when global_root points to matching output -> Ready.
        let tx_matching = make_token_tx(Network::Regtest, "alice", alice_pubkey, 5, 6);
        wallet.token_outputs.push(NameTokenOutput {
            outpoint: OutPoint {
                txid: tx_matching.compute_txid(),
                vout: 0,
            },
            txout: tx_matching.output[0].clone(),
            derivation_index: 5,
            status: TokenOutputStatus::Confirmed {
                block_id: genesis,
                blockindex: 0,
            },
        });
        let matching_root = make_global_root(&tx_matching, genesis, 0);
        assert!(matches!(
            wallet
                .prepare_dns_publish(&alice, &zone, Some(&matching_root))
                .unwrap(),
            DnsPublishPlan::Ready { .. }
        ));
    }

    #[test]
    fn build_and_sign_self_update_preserves_sections_funds_dust_deficit_and_keeps_index() {
        let (mut wallet, tip) = funded_regtest_wallet(Amount::from_sat(100_000));
        let alice = Label::new("alice").unwrap();
        let alice_name = name_token::Label::try_from(alice.as_bytes()).unwrap();
        let alice_pubkey = PublicKey::from_hex(ALICE_NOSTR_PUBLIC).unwrap();
        let other_section = name_token::inscription::InscriptionSection::new(
            name_token::ScriptPush::try_from(b"other-proto".as_slice()).unwrap(),
            vec![name_token::ScriptPush::try_from(b"payload".as_slice()).unwrap()],
        );
        let source_ins = Inscription {
            label: alice_name.clone(),
            sections: vec![other_section.clone()],
        };
        let tx_source = make_generic_token_tx(Network::Regtest, &source_ins, 0, 0x41);
        let block2 = make_block(tip.hash, 2, vec![tx_source.clone()]);
        let block2_id = BlockId {
            height: 2,
            hash: block2.block_hash(),
        };
        wallet.apply_block_connected_to(&block2, 2, tip).unwrap();
        let global_root = make_global_root(&tx_source, block2_id, 0);

        let index_before = wallet.next_token_derivation_index();
        let expected_dest = wallet.current_token_address().unwrap();
        let zone = ZoneFile::parse(
            &alice,
            "@ IN SOA . admin.example.com. 1 3600 600 86400 300\ntext IN TXT \"hi\"\n",
        )
        .unwrap();

        let plan = wallet
            .prepare_dns_publish(&alice, &zone, Some(&global_root))
            .unwrap();
        let DnsPublishPlan::NeedsTokenUpdate { update, .. } = plan else {
            panic!("expected NeedsTokenUpdate");
        };

        let tx = wallet
            .build_and_sign_self_update_transaction(&update, FeeRate::from_sat_per_kwu(250))
            .unwrap();

        assert_eq!(wallet.next_token_derivation_index(), index_before);
        assert_eq!(tx.input[0].previous_output.txid, tx_source.compute_txid());
        // Adding dns-nostr increases minimal_non_dust above source value, so BIP 84 input must be selected.
        assert!(tx.output[0].value > tx_source.output[0].value);
        assert!(tx.input.len() >= 2);
        assert!(!tx.input[0].script_sig.is_empty());

        let (out0_ins, locking_script) =
            Inscription::from_txout_with_locking_script(&tx.output[0]).unwrap();
        assert_eq!(locking_script, expected_dest.script_pubkey().as_script());
        assert_eq!(out0_ins.sections.len(), 2);
        assert_eq!(out0_ins.sections[0], other_section);
        assert_eq!(
            DnsNostrToken::try_from_inscription(&out0_ins)
                .unwrap()
                .nostr_pubkey,
            alice_pubkey
        );
    }

    #[test]
    fn build_and_sign_self_update_rejects_oversized_inscription_script() {
        let (mut wallet, tip) = funded_regtest_wallet(Amount::from_sat(100_000));
        let alice = Label::new("alice").unwrap();
        let alice_name = name_token::Label::try_from(alice.as_bytes()).unwrap();
        let alice_pubkey = PublicKey::from_hex(ALICE_NOSTR_PUBLIC).unwrap();
        // Pack enough bytes so the source script fits within MAX_SCRIPT_SIZE (10,000 bytes)
        // while adding the canonical dns-nostr section pushes it over 10,000 bytes.
        let big_arg = vec![0x42u8; 520];
        let mut sections: Vec<_> = (0..18)
            .map(|_| {
                name_token::inscription::InscriptionSection::new(
                    name_token::ScriptPush::try_from(b"p".as_slice()).unwrap(),
                    vec![name_token::ScriptPush::try_from(big_arg.as_slice()).unwrap()],
                )
            })
            .collect();
        sections.push(name_token::inscription::InscriptionSection::new(
            name_token::ScriptPush::try_from(b"p".as_slice()).unwrap(),
            vec![name_token::ScriptPush::try_from(vec![0x42u8; 460].as_slice()).unwrap()],
        ));
        let source_ins = Inscription {
            label: alice_name.clone(),
            sections,
        };
        let target_ins = DnsNostrToken::new(alice, alice_pubkey).apply_to_inscription(&source_ins);
        let source_script = source_ins
            .to_script_pubkey(&expected_p2pkh_for_index(Network::Regtest, 0))
            .unwrap();
        let source = NameTokenOutput {
            outpoint: OutPoint {
                txid: Txid::from_byte_array([0x42; 32]),
                vout: 0,
            },
            txout: TxOut {
                value: source_script.minimal_non_dust(),
                script_pubkey: source_script,
            },
            derivation_index: 0,
            status: TokenOutputStatus::Confirmed {
                block_id: tip,
                blockindex: 0,
            },
        };
        let prepared = PreparedTokenSelfUpdate {
            source,
            target_inscription: target_ins,
        };

        let err = wallet
            .build_and_sign_self_update_transaction(&prepared, FeeRate::from_sat_per_kwu(250))
            .unwrap_err();
        assert!(matches!(err, WalletError::InscriptionScript(_)));
    }

    fn make_generic_token_tx(
        network: Network,
        inscription: &Inscription,
        derivation_index: u32,
        prev_tag: u8,
    ) -> Transaction {
        let locking_script = expected_p2pkh_for_index(network, derivation_index);
        let script_pubkey = inscription.to_script_pubkey(&locking_script).unwrap();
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
                value: script_pubkey.minimal_non_dust(),
                script_pubkey,
            }],
        }
    }

    #[test]
    fn discovers_generic_name_only_non_dns_non_utf8_empty_and_multi_section_inscriptions() {
        use name_token::inscription::InscriptionSection;
        use name_token::label::Label as NameLabel;
        use name_token::script_push::ScriptPush;

        let mut wallet = DnsNostrWallet::new(&sample_mnemonic(), Network::Regtest).unwrap();
        let genesis_id = wallet.latest_checkpoint().block_id();

        let name_only = Inscription {
            label: NameLabel::try_new(b"nameonly".to_vec()).unwrap(),
            sections: vec![],
        };
        let non_dns_with_dns_nostr = Inscription {
            label: NameLabel::try_new(b"UPPER".to_vec()).unwrap(),
            sections: vec![InscriptionSection::new(
                ScriptPush::try_from_bytes(b"dns-nostr".to_vec()).unwrap(),
                vec![ScriptPush::try_from_bytes(
                    PublicKey::from_hex(ALICE_NOSTR_PUBLIC).unwrap().to_bytes().to_vec(),
                )
                .unwrap()],
            )],
        };
        let non_utf8 = Inscription {
            label: NameLabel::try_new(vec![0xFF, 0xFE]).unwrap(),
            sections: vec![],
        };
        let empty_label = Inscription {
            label: NameLabel::try_new(vec![]).unwrap(),
            sections: vec![InscriptionSection::new(
                ScriptPush::try_from_bytes(b"custom".to_vec()).unwrap(),
                vec![ScriptPush::try_from_bytes(b"v1".to_vec()).unwrap()],
            )],
        };

        // Forged script: valid inscription followed by OP_RETURN <25-byte P2PKH>
        let forged_inscription = Inscription {
            label: NameLabel::try_new(b"forged".to_vec()).unwrap(),
            sections: vec![],
        };
        let mut forged_bytes = forged_inscription
            .to_script_pubkey(&ScriptBuf::new())
            .unwrap()
            .into_bytes();
        forged_bytes.push(bitcoin::opcodes::all::OP_RETURN.to_u8());
        forged_bytes.extend_from_slice(expected_p2pkh_for_index(Network::Regtest, 4).as_bytes());
        let forged_tx = Transaction {
            version: TxVersion::TWO,
            lock_time: LockTime::ZERO,
            input: vec![],
            output: vec![TxOut {
                value: Amount::from_sat(1_000),
                script_pubkey: ScriptBuf::from_bytes(forged_bytes),
            }],
        };

        let block = make_block(
            genesis_id.hash,
            1,
            vec![
                make_generic_token_tx(Network::Regtest, &name_only, 0, 1),
                make_generic_token_tx(Network::Regtest, &non_dns_with_dns_nostr, 1, 2),
                make_generic_token_tx(Network::Regtest, &non_utf8, 2, 3),
                make_generic_token_tx(Network::Regtest, &empty_label, 3, 4),
                forged_tx,
            ],
        );
        wallet
            .apply_block_connected_to(&block, 1, genesis_id)
            .unwrap();

        let active = wallet.active_tokens();
        assert_eq!(active.len(), 4);
        assert_eq!(active[0].label.as_bytes(), b"nameonly");
        assert_eq!(active[0].nostr_pubkey, None);
        assert_eq!(active[1].label.as_bytes(), b"UPPER");
        assert_eq!(active[1].nostr_pubkey, None);
        assert_eq!(active[2].label.as_bytes(), &[0xFF, 0xFE]);
        assert_eq!(active[2].nostr_pubkey, None);
        assert_eq!(active[3].label.as_bytes(), b"");
        assert_eq!(active[3].nostr_pubkey, None);
    }

    #[test]
    fn active_tokens_projects_pending_confirmed_confirmations_nostr_pubkey_and_reorg_restoration() {
        use name_token::inscription::InscriptionSection;
        use name_token::label::Label as NameLabel;
        use name_token::script_push::ScriptPush;

        let mut wallet = DnsNostrWallet::new(&sample_mnemonic(), Network::Regtest).unwrap();
        let genesis_id = wallet.latest_checkpoint().block_id();
        let alice_pubkey = PublicKey::from_hex(ALICE_NOSTR_PUBLIC).unwrap();

        let tx_confirmed = make_token_tx(Network::Regtest, "alice", alice_pubkey, 0, 1);
        let block_1 = make_block(genesis_id.hash, 1, vec![tx_confirmed.clone()]);
        let block_1_id = BlockId {
            height: 1,
            hash: block_1.block_hash(),
        };
        wallet
            .apply_block_connected_to(&block_1, 1, genesis_id)
            .unwrap();

        // Advance tip to height 2
        let block_2 = make_block(block_1_id.hash, 2, vec![]);
        let block_2_id = BlockId {
            height: 2,
            hash: block_2.block_hash(),
        };
        wallet
            .apply_block_connected_to(&block_2, 2, block_1_id)
            .unwrap();

        // Add pending name-only token and non-DNS token with dns-nostr section
        let pending_ins = Inscription {
            label: NameLabel::try_new(b"pending-name".to_vec()).unwrap(),
            sections: vec![],
        };
        let pending_tx = make_generic_token_tx(Network::Regtest, &pending_ins, 1, 2);
        wallet.token_outputs.push(NameTokenOutput {
            outpoint: OutPoint {
                txid: pending_tx.compute_txid(),
                vout: 0,
            },
            txout: pending_tx.output[0].clone(),
            derivation_index: 1,
            status: TokenOutputStatus::Pending,
        });

        let non_dns_ins = Inscription {
            label: NameLabel::try_new(b"Bad_Label".to_vec()).unwrap(),
            sections: vec![InscriptionSection::new(
                ScriptPush::try_from_bytes(b"dns-nostr".to_vec()).unwrap(),
                vec![ScriptPush::try_from_bytes(alice_pubkey.to_bytes().to_vec()).unwrap()],
            )],
        };
        let non_dns_tx = make_generic_token_tx(Network::Regtest, &non_dns_ins, 2, 3);
        wallet.token_outputs.push(NameTokenOutput {
            outpoint: OutPoint {
                txid: non_dns_tx.compute_txid(),
                vout: 0,
            },
            txout: non_dns_tx.output[0].clone(),
            derivation_index: 2,
            status: TokenOutputStatus::Confirmed {
                block_id: block_2_id,
                blockindex: 0,
            },
        });

        // Future block height > tip_height should clamp confirmations to 0
        let future_ins = Inscription {
            label: NameLabel::try_new(b"future".to_vec()).unwrap(),
            sections: vec![],
        };
        let future_tx = make_generic_token_tx(Network::Regtest, &future_ins, 3, 4);
        wallet.token_outputs.push(NameTokenOutput {
            outpoint: OutPoint {
                txid: future_tx.compute_txid(),
                vout: 0,
            },
            txout: future_tx.output[0].clone(),
            derivation_index: 3,
            status: TokenOutputStatus::Confirmed {
                block_id: BlockId {
                    height: 99,
                    hash: BlockHash::from_byte_array([0x99; 32]),
                },
                blockindex: 0,
            },
        });

        // Evicted token must be omitted
        let evicted_tx = make_token_tx(Network::Regtest, "evicted", alice_pubkey, 4, 5);
        wallet.token_outputs.push(NameTokenOutput {
            outpoint: OutPoint {
                txid: evicted_tx.compute_txid(),
                vout: 0,
            },
            txout: evicted_tx.output[0].clone(),
            derivation_index: 4,
            status: TokenOutputStatus::Evicted { evicted_at: 100 },
        });

        let active = wallet.active_tokens();
        assert_eq!(active.len(), 4);
        assert_eq!(
            active[0].status,
            ActiveTokenStatus::Confirmed {
                block_height: 1,
                confirmations: 2,
            }
        );
        assert_eq!(active[0].nostr_pubkey, Some(alice_pubkey));

        assert_eq!(active[1].status, ActiveTokenStatus::Pending);
        assert_eq!(active[1].nostr_pubkey, None);

        assert_eq!(
            active[2].status,
            ActiveTokenStatus::Confirmed {
                block_height: 2,
                confirmations: 1,
            }
        );
        assert_eq!(active[2].nostr_pubkey, None);

        assert_eq!(
            active[3].status,
            ActiveTokenStatus::Confirmed {
                block_height: 99,
                confirmations: 0,
            }
        );

        // Spend confirmed alice in block 3 -> omitted from active_tokens
        let spend_tx = make_spend_tx(OutPoint {
            txid: tx_confirmed.compute_txid(),
            vout: 0,
        });
        let block_3 = make_block(block_2_id.hash, 3, vec![spend_tx]);
        wallet
            .apply_block_connected_to(&block_3, 3, block_2_id)
            .unwrap();
        assert!(wallet
            .active_tokens()
            .iter()
            .all(|token| token.label.as_bytes() != b"alice"));

        // Shallow reorg replacing block 3 with empty block restores alice
        let reorg_block_3 = make_block(block_2_id.hash, 30, vec![]);
        wallet
            .apply_block_connected_to(&reorg_block_3, 3, block_2_id)
            .unwrap();
        let restored_alice = wallet
            .active_tokens()
            .into_iter()
            .find(|token| token.label.as_bytes() == b"alice")
            .expect("alice should be restored after shallow reorg");
        assert_eq!(
            restored_alice.status,
            ActiveTokenStatus::Confirmed {
                block_height: 1,
                confirmations: 3,
            }
        );
    }

    #[test]
    fn active_tokens_sorts_by_derivation_index_display_txid_and_numeric_vout() {
        use name_token::label::Label as NameLabel;

        let mut wallet = DnsNostrWallet::new(&sample_mnemonic(), Network::Regtest).unwrap();
        let script_0 = expected_p2pkh_for_index(Network::Regtest, 0);
        let script_1 = expected_p2pkh_for_index(Network::Regtest, 1);

        let ins_a = Inscription {
            label: NameLabel::try_new(b"vout10".to_vec()).unwrap(),
            sections: vec![],
        };
        let ins_b = Inscription {
            label: NameLabel::try_new(b"vout2".to_vec()).unwrap(),
            sections: vec![],
        };
        let ins_c = Inscription {
            label: NameLabel::try_new(b"txhigh".to_vec()).unwrap(),
            sections: vec![],
        };
        let ins_d = Inscription {
            label: NameLabel::try_new(b"idx1".to_vec()).unwrap(),
            sections: vec![],
        };

        // Display-order txid strings:
        // [0x01; 32] -> "0101...01" (smaller in display order, larger in little-endian? No, same byte repeated)
        // Use distinct first and last bytes so display-order differs from little-endian OutPoint::cmp:
        // tx_low_display:  bytes [0xFF, 0, ..., 0x01] -> display "0100...ff"
        // tx_high_display: bytes [0x01, 0, ..., 0x02] -> display "0200...01"
        let mut low_display_bytes = [0u8; 32];
        low_display_bytes[0] = 0xFF;
        low_display_bytes[31] = 0x01;
        let tx_low_display = Txid::from_byte_array(low_display_bytes);

        let mut high_display_bytes = [0u8; 32];
        high_display_bytes[0] = 0x01;
        high_display_bytes[31] = 0x02;
        let tx_high_display = Txid::from_byte_array(high_display_bytes);
        assert!(tx_low_display.to_string() < tx_high_display.to_string());

        wallet.token_outputs.push(NameTokenOutput {
            outpoint: OutPoint {
                txid: tx_low_display,
                vout: 0,
            },
            txout: TxOut {
                value: Amount::from_sat(1_000),
                script_pubkey: ins_d.to_script_pubkey(&script_1).unwrap(),
            },
            derivation_index: 1,
            status: TokenOutputStatus::Pending,
        });
        wallet.token_outputs.push(NameTokenOutput {
            outpoint: OutPoint {
                txid: tx_high_display,
                vout: 0,
            },
            txout: TxOut {
                value: Amount::from_sat(1_000),
                script_pubkey: ins_c.to_script_pubkey(&script_0).unwrap(),
            },
            derivation_index: 0,
            status: TokenOutputStatus::Pending,
        });
        wallet.token_outputs.push(NameTokenOutput {
            outpoint: OutPoint {
                txid: tx_low_display,
                vout: 10,
            },
            txout: TxOut {
                value: Amount::from_sat(1_000),
                script_pubkey: ins_a.to_script_pubkey(&script_0).unwrap(),
            },
            derivation_index: 0,
            status: TokenOutputStatus::Pending,
        });
        wallet.token_outputs.push(NameTokenOutput {
            outpoint: OutPoint {
                txid: tx_low_display,
                vout: 2,
            },
            txout: TxOut {
                value: Amount::from_sat(1_000),
                script_pubkey: ins_b.to_script_pubkey(&script_0).unwrap(),
            },
            derivation_index: 0,
            status: TokenOutputStatus::Pending,
        });

        let active = wallet.active_tokens();
        let labels: Vec<&[u8]> = active.iter().map(|token| token.label.as_bytes()).collect();
        assert_eq!(
            labels,
            vec![
                b"vout2".as_slice(),
                b"vout10".as_slice(),
                b"txhigh".as_slice(),
                b"idx1".as_slice(),
            ]
        );
    }

    #[test]
    fn has_active_token_for_label_matches_raw_bytes_across_generic_tokens() {
        use name_token::label::Label as NameLabel;

        let mut wallet = DnsNostrWallet::new(&sample_mnemonic(), Network::Regtest).unwrap();
        let alice_dns = Label::new("alice").unwrap();
        let bob_dns = Label::new("bob").unwrap();

        let upper_alice = Inscription {
            label: NameLabel::try_new(b"ALICE".to_vec()).unwrap(),
            sections: vec![],
        };
        let upper_tx = make_generic_token_tx(Network::Regtest, &upper_alice, 0, 1);
        wallet.token_outputs.push(NameTokenOutput {
            outpoint: OutPoint {
                txid: upper_tx.compute_txid(),
                vout: 0,
            },
            txout: upper_tx.output[0].clone(),
            derivation_index: 0,
            status: TokenOutputStatus::Pending,
        });
        assert!(!wallet.has_pending_token_for_label(&alice_dns));

        let lower_bob = Inscription {
            label: NameLabel::try_new(b"bob".to_vec()).unwrap(),
            sections: vec![],
        };
        let bob_tx = make_generic_token_tx(Network::Regtest, &lower_bob, 1, 2);
        wallet.token_outputs.push(NameTokenOutput {
            outpoint: OutPoint {
                txid: bob_tx.compute_txid(),
                vout: 0,
            },
            txout: bob_tx.output[0].clone(),
            derivation_index: 1,
            status: TokenOutputStatus::Pending,
        });
        assert!(wallet.has_pending_token_for_label(&bob_dns));
    }

    fn make_global_token(
        height: u32,
        blockindex: usize,
        tx: &Transaction,
        inscription: Inscription,
    ) -> NameToken {
        let pos = name_token::Position::new(
            BlockId {
                height,
                hash: BlockHash::from_byte_array([height as u8; 32]),
            },
            blockindex,
            OutPoint {
                txid: tx.compute_txid(),
                vout: 0,
            },
        );
        NameToken::new(
            inscription.label.clone(),
            vec![name_token::NameTokenEvent::Minted {
                position: pos,
                inscription,
            }],
        )
    }

    fn fund_wallet_bdk_utxo(wallet: &mut DnsNostrWallet, value: Amount, tag: u8) {
        let addr = wallet.reveal_next_bitcoin_address().address;
        let tip = wallet.latest_checkpoint().block_id();
        let tx = Transaction {
            version: TxVersion::TWO,
            lock_time: LockTime::ZERO,
            input: vec![TxIn {
                previous_output: OutPoint {
                    txid: Txid::from_byte_array([tag; 32]),
                    vout: 0,
                },
                script_sig: ScriptBuf::new(),
                sequence: Sequence::MAX,
                witness: Witness::new(),
            }],
            output: vec![TxOut {
                value,
                script_pubkey: addr.script_pubkey(),
            }],
        };
        let block = make_block(tip.hash, tag as u32, vec![tx]);
        wallet
            .apply_block_connected_to(&block, tip.height + 1, tip)
            .unwrap();
    }

    fn recipient_addr(tag: u8) -> NameTokenAddress {
        NameTokenAddress::from_pubkey_hash(
            bitcoin::PubkeyHash::from_byte_array([tag; 20]),
            Network::Regtest,
        )
    }

    #[test]
    fn current_token_address_is_idempotent_until_confirmed_receive() {
        let mut wallet = DnsNostrWallet::new(&sample_mnemonic(), Network::Regtest).unwrap();
        wallet.clear_staged_changes();
        let addr0 = wallet.current_token_address().unwrap();
        let addr0_again = wallet.current_token_address().unwrap();
        assert_eq!(addr0, addr0_again);
        assert_eq!(wallet.next_token_derivation_index(), 0);
        assert!(!wallet.has_staged_changes());

        let ins = Inscription {
            label: name_token::Label::try_from(b"alice".as_slice()).unwrap(),
            sections: vec![],
        };
        let tx = make_generic_token_tx(Network::Regtest, &ins, 0, 0x41);
        let tip = wallet.latest_checkpoint().block_id();
        let block = make_block(tip.hash, 1, vec![tx]);
        wallet.apply_block_connected_to(&block, 1, tip).unwrap();

        assert_eq!(wallet.next_token_derivation_index(), 1);
        let addr1 = wallet.current_token_address().unwrap();
        assert_ne!(addr0, addr1);
    }

    #[test]
    fn builds_and_signs_bip84_funded_transfer_and_hides_pending_spend() {
        let mut wallet = DnsNostrWallet::new(&sample_mnemonic(), Network::Regtest).unwrap();
        fund_wallet_bdk_utxo(&mut wallet, Amount::from_sat(100_000), 0x10);

        let alice_dns = Label::new("alice").unwrap();
        let alice_name = name_token::Label::try_from(b"alice".as_slice()).unwrap();
        let alice_pk = KeyDerivationPolicy::nostr_key(&wallet.master_key, &alice_dns)
            .unwrap()
            .public_key();
        let token_tx = make_token_tx(Network::Regtest, "alice", alice_pk, 0, 0x11);
        let token_outpoint = OutPoint {
            txid: token_tx.compute_txid(),
            vout: 0,
        };
        let tip = wallet.latest_checkpoint().block_id();
        let block = make_block(tip.hash, 2, vec![token_tx.clone()]);
        wallet
            .apply_block_connected_to(&block, tip.height + 1, tip)
            .unwrap();

        let token_ins = Inscription::from_txout(&token_tx.output[0]).unwrap();
        let global = make_global_token(tip.height + 1, 0, &token_tx, token_ins);

        let recipient = recipient_addr(0x55);
        let transfer_tx = wallet
            .build_and_sign_transfer_transaction(
                &recipient,
                &alice_name,
                std::slice::from_ref(&global),
                FeeRate::from_sat_per_kwu(250),
            )
            .unwrap();
        assert_eq!(transfer_tx.input[0].previous_output, token_outpoint);
        assert!(!transfer_tx.input[0].script_sig.is_empty());
        assert_eq!(transfer_tx.output.len(), 2);
        let out0_ins = Inscription::from_txout(&transfer_tx.output[0]).unwrap();
        assert_eq!(out0_ins.label, alice_name);
        assert!(out0_ins.sections.is_empty());

        let spending_txid = transfer_tx.compute_txid();
        wallet.record_broadcasted_transaction(transfer_tx, 1_700_000_010);
        // Pending spend hides token from active_tokens().
        assert!(wallet.active_tokens().is_empty());

        // Pending spend blocks prepare_dns_publish().
        let zone = ZoneFile::parse(
            &alice_dns,
            "@ IN SOA . admin.example.com. 1 3600 600 86400 300\ntext IN TXT \"hi\"\n",
        )
        .unwrap();
        assert_eq!(
            wallet
                .prepare_dns_publish(&alice_dns, &zone, Some(&global))
                .unwrap_err(),
            WalletError::TokenPendingSpend {
                label: alice_name.clone(),
                outpoint: token_outpoint,
                spending_txid,
            }
        );

        // Eviction restores availability.
        wallet.apply_evicted_txs(vec![(spending_txid, 1_700_000_020)]);
        assert_eq!(wallet.active_tokens().len(), 1);
        assert!(wallet
            .prepare_dns_publish(&alice_dns, &zone, Some(&global))
            .is_ok());
    }

    #[test]
    fn builds_and_signs_overfunded_zero_bdk_input_transfers_with_and_without_change() {
        let label = name_token::Label::try_from(b"overfunded".as_slice()).unwrap();
        let ins = Inscription {
            label: label.clone(),
            sections: vec![],
        };
        let recipient = recipient_addr(0x66);

        // Case 1: with BIP 84 change (50,000 sat Token UTXO, 0 BDK UTXOs).
        let mut wallet_change = DnsNostrWallet::new(&sample_mnemonic(), Network::Regtest).unwrap();
        let script_0 = ins
            .to_script_pubkey(&expected_p2pkh_for_index(Network::Regtest, 0))
            .unwrap();
        let tx_with_excess = Transaction {
            version: TxVersion::TWO,
            lock_time: LockTime::ZERO,
            input: vec![TxIn {
                previous_output: OutPoint {
                    txid: Txid::from_byte_array([0x71; 32]),
                    vout: 0,
                },
                script_sig: ScriptBuf::new(),
                sequence: Sequence::MAX,
                witness: Witness::new(),
            }],
            output: vec![TxOut {
                value: Amount::from_sat(50_000),
                script_pubkey: script_0.clone(),
            }],
        };
        let tip = wallet_change.latest_checkpoint().block_id();
        let block = make_block(tip.hash, 1, vec![tx_with_excess.clone()]);
        wallet_change
            .apply_block_connected_to(&block, 1, tip)
            .unwrap();
        let global = make_global_token(1, 0, &tx_with_excess, ins.clone());
        let signed_change = wallet_change
            .build_and_sign_transfer_transaction(
                &recipient,
                &label,
                &[global],
                FeeRate::from_sat_per_kwu(250),
            )
            .unwrap();
        assert_eq!(signed_change.input.len(), 1);
        assert_eq!(signed_change.output.len(), 2);

        // Case 2: without change (excess below dust, 0 BDK UTXOs).
        let mut wallet_no_change =
            DnsNostrWallet::new(&sample_mnemonic(), Network::Regtest).unwrap();
        let out0_dust = ins
            .to_script_pubkey(&recipient.script_pubkey())
            .unwrap()
            .minimal_non_dust();
        let exact_value = out0_dust + Amount::from_sat(350);
        let tx_exact = Transaction {
            version: TxVersion::TWO,
            lock_time: LockTime::ZERO,
            input: vec![TxIn {
                previous_output: OutPoint {
                    txid: Txid::from_byte_array([0x72; 32]),
                    vout: 0,
                },
                script_sig: ScriptBuf::new(),
                sequence: Sequence::MAX,
                witness: Witness::new(),
            }],
            output: vec![TxOut {
                value: exact_value,
                script_pubkey: script_0,
            }],
        };
        let tip2 = wallet_no_change.latest_checkpoint().block_id();
        let block2 = make_block(tip2.hash, 1, vec![tx_exact.clone()]);
        wallet_no_change
            .apply_block_connected_to(&block2, 1, tip2)
            .unwrap();
        let global2 = make_global_token(1, 0, &tx_exact, ins);
        let signed_no_change = wallet_no_change
            .build_and_sign_transfer_transaction(
                &recipient,
                &label,
                &[global2],
                FeeRate::from_sat_per_kwu(250),
            )
            .unwrap();
        assert_eq!(signed_no_change.input.len(), 1);
        assert_eq!(signed_no_change.output.len(), 1);
    }

    #[test]
    fn selects_oldest_duplicate_by_first_position_and_blocks_pending_without_fallthrough() {
        let mut wallet = DnsNostrWallet::new(&sample_mnemonic(), Network::Regtest).unwrap();
        fund_wallet_bdk_utxo(&mut wallet, Amount::from_sat(100_000), 0x80);

        let label = name_token::Label::try_from(b"dup".as_slice()).unwrap();
        let ins = Inscription {
            label: label.clone(),
            sections: vec![],
        };
        let older_tx = make_generic_token_tx(Network::Regtest, &ins, 0, 0x81);
        let newer_tx = make_generic_token_tx(Network::Regtest, &ins, 1, 0x82);
        let tip = wallet.latest_checkpoint().block_id();
        let block = make_block(tip.hash, 2, vec![older_tx.clone(), newer_tx.clone()]);
        wallet
            .apply_block_connected_to(&block, tip.height + 1, tip)
            .unwrap();

        let older_global = make_global_token(1, 0, &older_tx, ins.clone());
        let newer_global = make_global_token(5, 0, &newer_tx, ins);
        let global_tokens = vec![newer_global, older_global];
        let recipient = recipient_addr(0x77);

        let tx = wallet
            .build_and_sign_transfer_transaction(
                &recipient,
                &label,
                &global_tokens,
                FeeRate::from_sat_per_kwu(250),
            )
            .unwrap();
        let older_outpoint = OutPoint {
            txid: older_tx.compute_txid(),
            vout: 0,
        };
        assert_eq!(tx.input[0].previous_output, older_outpoint);

        let spending_txid = tx.compute_txid();
        wallet.record_broadcasted_transaction(tx, 1_700_000_010);

        // Retry MUST fail with TokenPendingSpend on older_outpoint, NOT fall through to newer_tx.
        let err = wallet
            .build_and_sign_transfer_transaction(
                &recipient,
                &label,
                &global_tokens,
                FeeRate::from_sat_per_kwu(250),
            )
            .unwrap_err();
        assert_eq!(
            err,
            WalletError::TokenPendingSpend {
                label: label.clone(),
                outpoint: older_outpoint,
                spending_txid,
            }
        );

        // Missing from global index fails closed.
        let err_missing = wallet
            .build_and_sign_transfer_transaction(
                &recipient,
                &label,
                &[],
                FeeRate::from_sat_per_kwu(250),
            )
            .unwrap_err();
        assert_eq!(
            err_missing,
            WalletError::GlobalTokenIndexInconsistent {
                label,
                outpoint: older_outpoint,
            }
        );
    }

    #[test]
    fn transfer_non_confirmed_lifecycle_error_precedence() {
        let mut wallet = DnsNostrWallet::new(&sample_mnemonic(), Network::Regtest).unwrap();
        let label = name_token::Label::try_from(b"life".as_slice()).unwrap();
        let ins = Inscription {
            label: label.clone(),
            sections: vec![],
        };
        let recipient = recipient_addr(0x88);
        let genesis = wallet.latest_checkpoint().block_id();

        assert_eq!(
            wallet
                .build_and_sign_transfer_transaction(&recipient, &label, &[], FeeRate::from_sat_per_kwu(250))
                .unwrap_err(),
            WalletError::TokenNotFound(label.clone())
        );

        let tx_evicted = make_generic_token_tx(Network::Regtest, &ins, 0, 0x91);
        wallet.token_outputs.push(NameTokenOutput {
            outpoint: OutPoint {
                txid: tx_evicted.compute_txid(),
                vout: 0,
            },
            txout: tx_evicted.output[0].clone(),
            derivation_index: 0,
            status: TokenOutputStatus::Evicted { evicted_at: 10 },
        });
        assert_eq!(
            wallet
                .build_and_sign_transfer_transaction(&recipient, &label, &[], FeeRate::from_sat_per_kwu(250))
                .unwrap_err(),
            WalletError::TokenEvicted(label.clone())
        );

        let tx_spent = make_generic_token_tx(Network::Regtest, &ins, 1, 0x92);
        wallet.token_outputs.push(NameTokenOutput {
            outpoint: OutPoint {
                txid: tx_spent.compute_txid(),
                vout: 0,
            },
            txout: tx_spent.output[0].clone(),
            derivation_index: 1,
            status: TokenOutputStatus::Spent {
                confirmed_block_id: genesis,
                confirmed_blockindex: 0,
                spent_block_id: genesis,
            },
        });
        assert_eq!(
            wallet
                .build_and_sign_transfer_transaction(&recipient, &label, &[], FeeRate::from_sat_per_kwu(250))
                .unwrap_err(),
            WalletError::TokenSpent(label.clone())
        );

        let tx_pending = make_generic_token_tx(Network::Regtest, &ins, 2, 0x93);
        wallet.token_outputs.push(NameTokenOutput {
            outpoint: OutPoint {
                txid: tx_pending.compute_txid(),
                vout: 0,
            },
            txout: tx_pending.output[0].clone(),
            derivation_index: 2,
            status: TokenOutputStatus::Pending,
        });
        assert_eq!(
            wallet
                .build_and_sign_transfer_transaction(&recipient, &label, &[], FeeRate::from_sat_per_kwu(250))
                .unwrap_err(),
            WalletError::TokenPendingConfirmation(label)
        );
    }

    #[test]
    fn revokes_confirmed_token_self_funded_trusts_change_and_keeps_index() {
        let mut wallet = DnsNostrWallet::new(&sample_mnemonic(), Network::Regtest).unwrap();
        let label = name_token::Label::try_from(b"alice".as_slice()).unwrap();
        let ins = Inscription {
            label: label.clone(),
            sections: vec![],
        };
        let token_tx = make_generic_token_tx(Network::Regtest, &ins, 0, 0xa1);
        let token_value = token_tx.output[0].value;
        assert!(token_value >= Amount::from_sat(579));
        let token_outpoint = OutPoint {
            txid: token_tx.compute_txid(),
            vout: 0,
        };
        let tip = wallet.latest_checkpoint().block_id();
        let block = make_block(tip.hash, 1, vec![token_tx.clone()]);
        wallet.apply_block_connected_to(&block, 1, tip).unwrap();
        let global = make_global_token(1, 0, &token_tx, ins);
        assert_eq!(wallet.next_token_derivation_index(), 1);
        assert_eq!(wallet.spendable_balance(), Amount::ZERO);

        let fee_rate = FeeRate::from_sat_per_kwu(250); // 1 sat/vB
        let revoke_tx = wallet
            .build_and_sign_revoke_transaction(&label, &[global], fee_rate)
            .unwrap();
        assert_eq!(revoke_tx.input.len(), 1);
        assert_eq!(revoke_tx.input[0].previous_output, token_outpoint);
        assert!(!revoke_tx.input[0].script_sig.is_empty());
        assert_eq!(revoke_tx.output.len(), 1);
        assert!(Inscription::from_txout(&revoke_tx.output[0]).is_none());
        assert!(revoke_tx.output[0].script_pubkey.is_p2wpkh());
        // 1-in/1-out legacy P2PKH->P2WPKH: 10 + 149 + 31 = 190 vB => 190 sats fee at 1 sat/vB
        let expected_change = token_value - Amount::from_sat(190);
        assert_eq!(revoke_tx.output[0].value, expected_change);
        assert_eq!(wallet.next_token_derivation_index(), 1);

        let revoke_txid = revoke_tx.compute_txid();
        wallet.record_broadcasted_transaction(revoke_tx, 1_700_000_010);
        assert!(wallet.active_tokens().is_empty());
        assert_eq!(wallet.pending_spend_txid(token_outpoint), Some(revoke_txid));
        assert_eq!(wallet.spendable_balance(), expected_change);
        assert!(wallet.unspendable_outpoints().is_empty());
        assert!(wallet.unconfirmed_txids().contains(&revoke_txid));
    }

    #[test]
    fn co_funds_low_value_token_and_skips_uneconomical_dust_utxos() {
        let mut wallet = DnsNostrWallet::new(&sample_mnemonic(), Network::Regtest).unwrap();
        // Add an uneconomical dust BIP 84 UTXO (50 sats <= 69 sats marginal fee at 1 sat/vB).
        fund_wallet_bdk_utxo(&mut wallet, Amount::from_sat(50), 0xb1);
        // Add an economical BIP 84 UTXO (500 sats).
        fund_wallet_bdk_utxo(&mut wallet, Amount::from_sat(500), 0xb2);

        let label = name_token::Label::try_from(b"lowval".as_slice()).unwrap();
        let ins = Inscription {
            label: label.clone(),
            sections: vec![],
        };
        let script_0 = ins
            .to_script_pubkey(&expected_p2pkh_for_index(Network::Regtest, 0))
            .unwrap();
        let token_tx = Transaction {
            version: TxVersion::TWO,
            lock_time: LockTime::ZERO,
            input: vec![TxIn {
                previous_output: OutPoint {
                    txid: Txid::from_byte_array([0xb3; 32]),
                    vout: 0,
                },
                script_sig: ScriptBuf::new(),
                sequence: Sequence::MAX,
                witness: Witness::new(),
            }],
            output: vec![TxOut {
                value: Amount::from_sat(400),
                script_pubkey: script_0,
            }],
        };
        let tip = wallet.latest_checkpoint().block_id();
        let block = make_block(tip.hash, 3, vec![token_tx.clone()]);
        wallet
            .apply_block_connected_to(&block, tip.height + 1, tip)
            .unwrap();
        let global = make_global_token(tip.height + 1, 0, &token_tx, ins);

        let fee_rate = FeeRate::from_sat_per_kwu(250); // 1 sat/vB
        let revoke_tx = wallet
            .build_and_sign_revoke_transaction(&label, &[global], fee_rate)
            .unwrap();
        // Must pick only the 500-sat UTXO, skipping the 50-sat dust UTXO.
        assert_eq!(revoke_tx.input.len(), 2);
        assert_eq!(revoke_tx.output.len(), 1);
        // Hybrid SegWit weight:
        // overhead (10 * 4 + 2 = 42) + legacy in + p2wpkh out ((149 + 31) * 4 = 720)
        // + legacy witness byte (1) + P2WPKH input (273) = 1036 wu = 259 vB => 259 sats fee
        let expected_fee = Amount::from_sat(259);
        assert_eq!(
            revoke_tx.output[0].value,
            Amount::from_sat(400 + 500) - expected_fee
        );
    }

    #[test]
    fn revoke_insufficient_funds_reports_exact_shortfall_and_leaves_no_staged_address() {
        // Case 1: 0 BIP 84 candidates -> legacy 1-in/1-out shortfall (190 + 294 = 484 sats).
        let mut wallet_legacy = DnsNostrWallet::new(&sample_mnemonic(), Network::Regtest).unwrap();
        let label = name_token::Label::try_from(b"poor".as_slice()).unwrap();
        let ins = Inscription {
            label: label.clone(),
            sections: vec![],
        };
        let script_0 = ins
            .to_script_pubkey(&expected_p2pkh_for_index(Network::Regtest, 0))
            .unwrap();
        let token_tx = Transaction {
            version: TxVersion::TWO,
            lock_time: LockTime::ZERO,
            input: vec![TxIn {
                previous_output: OutPoint {
                    txid: Txid::from_byte_array([0xc1; 32]),
                    vout: 0,
                },
                script_sig: ScriptBuf::new(),
                sequence: Sequence::MAX,
                witness: Witness::new(),
            }],
            output: vec![TxOut {
                value: Amount::from_sat(400),
                script_pubkey: script_0.clone(),
            }],
        };
        let tip = wallet_legacy.latest_checkpoint().block_id();
        let block = make_block(tip.hash, 1, vec![token_tx.clone()]);
        wallet_legacy
            .apply_block_connected_to(&block, 1, tip)
            .unwrap();
        let global = make_global_token(1, 0, &token_tx, ins.clone());
        wallet_legacy.clear_staged_changes();

        let err = wallet_legacy
            .build_and_sign_revoke_transaction(&label, &[global.clone()], FeeRate::from_sat_per_kwu(250))
            .unwrap_err();
        assert_eq!(
            err,
            WalletError::InsufficientFunds {
                needed: Amount::from_sat(484),
                available: Amount::from_sat(400),
                immature: Amount::ZERO,
            }
        );
        assert!(!wallet_legacy.has_staged_changes());

        // Case 2: 1 economical BIP 84 candidate (100 sats) -> SegWit shortfall (259 + 294 = 553 sats).
        fund_wallet_bdk_utxo(&mut wallet_legacy, Amount::from_sat(100), 0xc2);
        wallet_legacy.clear_staged_changes();
        let err_segwit = wallet_legacy
            .build_and_sign_revoke_transaction(&label, &[global], FeeRate::from_sat_per_kwu(250))
            .unwrap_err();
        assert_eq!(
            err_segwit,
            WalletError::InsufficientFunds {
                needed: Amount::from_sat(553),
                available: Amount::from_sat(500),
                immature: Amount::ZERO,
            }
        );
        assert!(!wallet_legacy.has_staged_changes());
    }

    #[test]
    fn utxo_trust_enforces_coinbase_maturity_and_external_exclusion() {
        let mut wallet = DnsNostrWallet::new(&sample_mnemonic(), Network::Regtest).unwrap();
        let addr = wallet.reveal_next_bitcoin_address().address;
        let genesis = wallet.latest_checkpoint().block_id();

        let coinbase = make_coinbase_tx(&addr, Amount::from_btc(50.0).unwrap());
        let block1 = make_block(genesis.hash, 1, vec![coinbase]);
        wallet.apply_block_connected_to(&block1, 1, genesis).unwrap();
        let mut tip = wallet.latest_checkpoint().block_id();

        // Advance to height 99 (99 confirmations) -> still immature.
        for height in 2..=99 {
            let block = make_block(tip.hash, height, vec![]);
            wallet
                .apply_block_connected_to(&block, height, tip)
                .unwrap();
            tip = wallet.latest_checkpoint().block_id();
        }
        assert_eq!(wallet.spendable_balance(), Amount::ZERO);
        assert_eq!(wallet.unspendable_outpoints().len(), 1);

        // Advance to height 100 (100 confirmations) -> mature & spendable.
        let block100 = make_block(tip.hash, 100, vec![]);
        wallet.apply_block_connected_to(&block100, 100, tip).unwrap();
        assert_eq!(wallet.spendable_balance(), Amount::from_btc(50.0).unwrap());
        assert!(wallet.unspendable_outpoints().is_empty());

        // Unconfirmed external receive is excluded from spendable balance and coin selection.
        let ext_tx = make_funding_tx(&addr, Amount::from_sat(10_000), 0xd1);
        wallet.record_broadcasted_transaction(ext_tx, 1_700_000_500);
        assert_eq!(wallet.spendable_balance(), Amount::from_btc(50.0).unwrap());
        assert_eq!(wallet.unspendable_outpoints().len(), 1);
    }

    #[test]
    fn revoke_selects_oldest_duplicate_and_blocks_pending_spend_without_fallthrough() {
        let mut wallet = DnsNostrWallet::new(&sample_mnemonic(), Network::Regtest).unwrap();
        let label = name_token::Label::try_from(b"dup".as_slice()).unwrap();
        let ins = Inscription {
            label: label.clone(),
            sections: vec![],
        };
        let older_tx = make_generic_token_tx(Network::Regtest, &ins, 0, 0xe1);
        let newer_tx = make_generic_token_tx(Network::Regtest, &ins, 1, 0xe2);
        let tip = wallet.latest_checkpoint().block_id();
        let block = make_block(tip.hash, 1, vec![older_tx.clone(), newer_tx.clone()]);
        wallet.apply_block_connected_to(&block, 1, tip).unwrap();

        let older_global = make_global_token(1, 0, &older_tx, ins.clone());
        let newer_global = make_global_token(5, 0, &newer_tx, ins);
        let global_tokens = vec![newer_global, older_global];

        let tx = wallet
            .build_and_sign_revoke_transaction(&label, &global_tokens, FeeRate::from_sat_per_kwu(250))
            .unwrap();
        let older_outpoint = OutPoint {
            txid: older_tx.compute_txid(),
            vout: 0,
        };
        assert_eq!(tx.input[0].previous_output, older_outpoint);

        let spending_txid = tx.compute_txid();
        wallet.record_broadcasted_transaction(tx, 1_700_000_010);

        let err = wallet
            .build_and_sign_revoke_transaction(&label, &global_tokens, FeeRate::from_sat_per_kwu(250))
            .unwrap_err();
        assert_eq!(
            err,
            WalletError::TokenPendingSpend {
                label: label.clone(),
                outpoint: older_outpoint,
                spending_txid,
            }
        );

        let err_missing = wallet
            .build_and_sign_revoke_transaction(&label, &[], FeeRate::from_sat_per_kwu(250))
            .unwrap_err();
        assert_eq!(
            err_missing,
            WalletError::GlobalTokenIndexInconsistent {
                label,
                outpoint: older_outpoint,
            }
        );
    }
}
