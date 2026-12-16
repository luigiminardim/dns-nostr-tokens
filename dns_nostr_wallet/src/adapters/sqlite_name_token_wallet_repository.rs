use crate::domain::name_token_output::{NameTokenOutput, TokenOutputStatus};
use crate::domain::dns_nostr_wallet::DnsNostrWallet;
use crate::domain::key_derivation_policy::KeyDerivationPolicy;
use crate::domain::name_token_wallet_repository::{
    NameTokenWalletRepository, WalletRepositoryError,
};
use bdk_wallet::chain::{BlockId, Merge};
use bdk_wallet::rusqlite::{
    params, Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior,
};
use bdk_wallet::{ChangeSet, KeychainKind};
use bip39::Mnemonic;
use bitcoin::bip32::Xpriv;
use bitcoin::{Amount, BlockHash, OutPoint, ScriptBuf, TxOut, Txid};
use name_token::inscription::Inscription;
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Mutex;

enum Storage {
    Path(PathBuf),
    Connection(Mutex<Connection>),
}

/// SQLite-backed implementation of `NameTokenWalletRepository`.
///
/// Supports lazy path-backed operation (`open`) and injected-connection testing (`new`, `in_memory`).
/// Executes all writes across `dns_nostr_wallet`, `name_token_outputs`, and BDK's `bdk_*`
/// `ChangeSet` tables inside a single `rusqlite::Transaction`, and clears staged changes on
/// `DnsNostrWallet` only after `Transaction::commit()` succeeds.
pub struct SqliteNameTokenWalletRepository {
    storage: Storage,
}

impl SqliteNameTokenWalletRepository {
    const HARDENED_INDEX_BOUND: u32 = 0x8000_0000;

    pub fn open(db_path: PathBuf) -> Self {
        Self {
            storage: Storage::Path(db_path),
        }
    }

    pub fn new(connection: Connection) -> Self {
        Self {
            storage: Storage::Connection(Mutex::new(connection)),
        }
    }

    pub fn in_memory() -> Result<Self, bdk_wallet::rusqlite::Error> {
        let mut conn = Connection::open_in_memory()?;
        {
            let tx = conn.transaction()?;
            Self::init_tables_raw(&tx)?;
            tx.commit()?;
        }
        Ok(Self::new(conn))
    }

    fn init_tables_raw(tx: &Transaction<'_>) -> Result<(), bdk_wallet::rusqlite::Error> {
        tx.execute(
            "CREATE TABLE IF NOT EXISTS dns_nostr_wallet (
                id INTEGER PRIMARY KEY CHECK (id = 0),
                mnemonic TEXT NOT NULL,
                next_token_derivation_index INTEGER NOT NULL DEFAULT 0
                    CHECK (next_token_derivation_index >= 0 AND next_token_derivation_index <= 2147483648)
            )",
            [],
        )?;
        tx.execute(
            "CREATE TABLE IF NOT EXISTS name_token_outputs (
                txid CHAR(64) NOT NULL,
                vout INTEGER NOT NULL CHECK (vout >= 0),
                value_sat INTEGER NOT NULL CHECK (value_sat >= 0),
                script_pubkey BLOB NOT NULL,
                derivation_index INTEGER NOT NULL
                    CHECK (derivation_index >= 0 AND derivation_index < 2147483648),
                block_height INTEGER NULL CHECK (block_height IS NULL OR block_height >= 0),
                block_hash CHAR(64) NULL,
                blockindex INTEGER NULL CHECK (blockindex IS NULL OR blockindex >= 0),
                spent_block_height INTEGER NULL CHECK (spent_block_height IS NULL OR spent_block_height >= 0),
                spent_block_hash CHAR(64) NULL,
                evicted_at INTEGER NULL CHECK (evicted_at IS NULL OR evicted_at >= 0),
                PRIMARY KEY (txid, vout),
                CHECK ((block_height IS NULL) = (block_hash IS NULL)
                   AND (block_height IS NULL) = (blockindex IS NULL)),
                CHECK ((spent_block_height IS NULL) = (spent_block_hash IS NULL)),
                CHECK (spent_block_height IS NULL
                   OR (block_height IS NOT NULL
                       AND (spent_block_height > block_height
                            OR (spent_block_height = block_height
                                AND spent_block_hash = block_hash)))),
                CHECK (block_height IS NULL OR evicted_at IS NULL)
            )",
            [],
        )?;
        tx.execute(
            "CREATE TABLE IF NOT EXISTS name_tokens (
                first_txid TEXT NOT NULL,
                first_vout INTEGER NOT NULL CHECK (first_vout >= 0),
                label_hex TEXT NOT NULL,
                events_json TEXT NOT NULL,
                PRIMARY KEY (first_txid, first_vout)
            )",
            [],
        )?;
        ChangeSet::init_sqlite_tables(tx)?;
        tx.execute_batch("PRAGMA user_version = 1;")?;
        Ok(())
    }

    fn init_tables(tx: &Transaction<'_>) -> Result<(), WalletRepositoryError> {
        Self::init_tables_raw(tx)
            .map_err(|error| WalletRepositoryError::Storage(error.to_string()))
    }

    fn map_read_error(error: bdk_wallet::rusqlite::Error) -> WalletRepositoryError {
        let message = error.to_string();
        if message.contains("no such table") || message.contains("no such column") {
            WalletRepositoryError::CorruptedState(message)
        } else {
            WalletRepositoryError::Storage(message)
        }
    }

    fn select_wallet_row(
        tx: &Transaction<'_>,
    ) -> Result<Option<(String, i64)>, WalletRepositoryError> {
        tx.query_row(
            "SELECT mnemonic, next_token_derivation_index FROM dns_nostr_wallet WHERE id = 0",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(Self::map_read_error)
    }

    fn upsert_token_output(
        tx: &Transaction<'_>,
        output: &NameTokenOutput,
    ) -> Result<(), WalletRepositoryError> {
        let (
            block_height,
            block_hash,
            blockindex,
            spent_block_height,
            spent_block_hash,
            evicted_at,
        ) = match output.status {
            TokenOutputStatus::Pending => (None, None, None, None, None, None),
            TokenOutputStatus::Confirmed {
                block_id,
                blockindex,
            } => (
                Some(i64::from(block_id.height)),
                Some(block_id.hash.to_string()),
                Some(i64::try_from(blockindex).map_err(|error| {
                    WalletRepositoryError::Storage(format!(
                        "blockindex {blockindex} overflows SQLite INTEGER: {error}"
                    ))
                })?),
                None,
                None,
                None,
            ),
            TokenOutputStatus::Spent {
                confirmed_block_id,
                confirmed_blockindex,
                spent_block_id,
            } => (
                Some(i64::from(confirmed_block_id.height)),
                Some(confirmed_block_id.hash.to_string()),
                Some(i64::try_from(confirmed_blockindex).map_err(|error| {
                    WalletRepositoryError::Storage(format!(
                        "blockindex {confirmed_blockindex} overflows SQLite INTEGER: {error}"
                    ))
                })?),
                Some(i64::from(spent_block_id.height)),
                Some(spent_block_id.hash.to_string()),
                None,
            ),
            TokenOutputStatus::Evicted { evicted_at } => (
                None,
                None,
                None,
                None,
                None,
                Some(i64::try_from(evicted_at).map_err(|error| {
                    WalletRepositoryError::Storage(format!(
                        "evicted_at {evicted_at} overflows SQLite INTEGER: {error}"
                    ))
                })?),
            ),
        };
        let value_sat = i64::try_from(output.txout.value.to_sat()).map_err(|error| {
            WalletRepositoryError::Storage(format!(
                "output value {} overflows SQLite INTEGER: {error}",
                output.txout.value
            ))
        })?;

        tx.execute(
            "INSERT INTO name_token_outputs (
                txid,
                vout,
                value_sat,
                script_pubkey,
                derivation_index,
                block_height,
                block_hash,
                blockindex,
                spent_block_height,
                spent_block_hash,
                evicted_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
            ON CONFLICT(txid, vout) DO UPDATE SET
                block_height = excluded.block_height,
                block_hash = excluded.block_hash,
                blockindex = excluded.blockindex,
                spent_block_height = excluded.spent_block_height,
                spent_block_hash = excluded.spent_block_hash,
                evicted_at = excluded.evicted_at",
            params![
                output.outpoint.txid.to_string(),
                i64::from(output.outpoint.vout),
                value_sat,
                output.txout.script_pubkey.as_bytes(),
                i64::from(output.derivation_index),
                block_height,
                block_hash,
                blockindex,
                spent_block_height,
                spent_block_hash,
                evicted_at,
            ],
        )
        .map_err(|error| WalletRepositoryError::Storage(error.to_string()))?;
        Ok(())
    }

    fn select_token_outputs(
        tx: &Transaction<'_>,
    ) -> Result<Vec<NameTokenOutput>, WalletRepositoryError> {
        let mut statement = tx
            .prepare(
                "SELECT
                    txid,
                    vout,
                    value_sat,
                    script_pubkey,
                    derivation_index,
                    block_height,
                    block_hash,
                    blockindex,
                    spent_block_height,
                    spent_block_hash,
                    evicted_at
                 FROM name_token_outputs
                 ORDER BY rowid ASC",
            )
            .map_err(Self::map_read_error)?;

        let mut rows = statement.query([]).map_err(Self::map_read_error)?;
        let mut outputs = Vec::new();
        while let Some(row) = rows.next().map_err(Self::map_read_error)? {
            outputs.push(Self::decode_token_output_row(row)?);
        }
        Ok(outputs)
    }

    fn decode_token_output_row(
        row: &bdk_wallet::rusqlite::Row<'_>,
    ) -> Result<NameTokenOutput, WalletRepositoryError> {
        let txid_str: String = row.get(0).map_err(Self::map_read_error)?;
        let raw_vout: i64 = row.get(1).map_err(Self::map_read_error)?;
        let raw_value_sat: i64 = row.get(2).map_err(Self::map_read_error)?;
        let script_bytes: Vec<u8> = row.get(3).map_err(Self::map_read_error)?;
        let raw_derivation_index: i64 = row.get(4).map_err(Self::map_read_error)?;
        let raw_block_height: Option<i64> = row.get(5).map_err(Self::map_read_error)?;
        let raw_block_hash: Option<String> = row.get(6).map_err(Self::map_read_error)?;
        let raw_blockindex: Option<i64> = row.get(7).map_err(Self::map_read_error)?;
        let raw_spent_block_height: Option<i64> = row.get(8).map_err(Self::map_read_error)?;
        let raw_spent_block_hash: Option<String> = row.get(9).map_err(Self::map_read_error)?;
        let raw_evicted_at: Option<i64> = row.get(10).map_err(Self::map_read_error)?;

        let txid = Txid::from_str(&txid_str).map_err(|error| {
            WalletRepositoryError::CorruptedState(format!("invalid token txid `{txid_str}`: {error}"))
        })?;
        let vout = u32::try_from(raw_vout).map_err(|_| {
            WalletRepositoryError::CorruptedState(format!("invalid token vout `{raw_vout}`"))
        })?;
        let value_sat = u64::try_from(raw_value_sat).map_err(|_| {
            WalletRepositoryError::CorruptedState(format!(
                "invalid token value_sat `{raw_value_sat}`"
            ))
        })?;
        let derivation_index = u32::try_from(raw_derivation_index)
            .ok()
            .filter(|&idx| idx < Self::HARDENED_INDEX_BOUND)
            .ok_or_else(|| {
                WalletRepositoryError::CorruptedState(format!(
                    "invalid token derivation_index `{raw_derivation_index}`"
                ))
            })?;

        let status = match (
            raw_block_height,
            raw_block_hash,
            raw_blockindex,
            raw_spent_block_height,
            raw_spent_block_hash,
            raw_evicted_at,
        ) {
            (None, None, None, None, None, None) => TokenOutputStatus::Pending,
            (Some(height), Some(hash_str), Some(blockindex), None, None, None) => {
                let block_id = Self::decode_block_id(height, &hash_str, "block")?;
                let blockindex = usize::try_from(blockindex).map_err(|_| {
                    WalletRepositoryError::CorruptedState(format!(
                        "invalid token blockindex `{blockindex}`"
                    ))
                })?;
                TokenOutputStatus::Confirmed {
                    block_id,
                    blockindex,
                }
            }
            (
                Some(height),
                Some(hash_str),
                Some(blockindex),
                Some(spent_height),
                Some(spent_hash_str),
                None,
            ) => {
                let confirmed_block_id = Self::decode_block_id(height, &hash_str, "block")?;
                let confirmed_blockindex = usize::try_from(blockindex).map_err(|_| {
                    WalletRepositoryError::CorruptedState(format!(
                        "invalid token blockindex `{blockindex}`"
                    ))
                })?;
                let spent_block_id =
                    Self::decode_block_id(spent_height, &spent_hash_str, "spent_block")?;
                if spent_block_id.height < confirmed_block_id.height
                    || (spent_block_id.height == confirmed_block_id.height
                        && spent_block_id.hash != confirmed_block_id.hash)
                {
                    return Err(WalletRepositoryError::CorruptedState(format!(
                        "invalid spend block coordinates for token output `{txid}:{vout}`"
                    )));
                }
                TokenOutputStatus::Spent {
                    confirmed_block_id,
                    confirmed_blockindex,
                    spent_block_id,
                }
            }
            (None, None, None, None, None, Some(evicted_at)) => {
                let evicted_at = u64::try_from(evicted_at).map_err(|_| {
                    WalletRepositoryError::CorruptedState(format!(
                        "invalid token evicted_at `{evicted_at}`"
                    ))
                })?;
                TokenOutputStatus::Evicted { evicted_at }
            }
            _ => {
                return Err(WalletRepositoryError::CorruptedState(format!(
                    "inconsistent confirmation/spend/eviction columns for token output `{txid}:{vout}`"
                )));
            }
        };

        let txout = TxOut {
            value: Amount::from_sat(value_sat),
            script_pubkey: ScriptBuf::from_bytes(script_bytes),
        };
        if Inscription::from_txout(&txout).is_none() {
            return Err(WalletRepositoryError::CorruptedState(format!(
                "invalid token inscription script for token output `{txid}:{vout}`"
            )));
        }

        Ok(NameTokenOutput {
            outpoint: OutPoint { txid, vout },
            txout,
            derivation_index,
            status,
        })
    }

    fn decode_block_id(
        raw_height: i64,
        hash_str: &str,
        field_prefix: &str,
    ) -> Result<BlockId, WalletRepositoryError> {
        let height = u32::try_from(raw_height).map_err(|_| {
            WalletRepositoryError::CorruptedState(format!(
                "invalid token {field_prefix}_height `{raw_height}`"
            ))
        })?;
        let hash = BlockHash::from_str(hash_str).map_err(|error| {
            WalletRepositoryError::CorruptedState(format!(
                "invalid token {field_prefix}_hash `{hash_str}`: {error}"
            ))
        })?;
        Ok(BlockId { height, hash })
    }

    fn create_db_file(db_path: &Path) -> Result<Connection, WalletRepositoryError> {
        if let Some(parent) = db_path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent).map_err(|error| {
                WalletRepositoryError::Storage(format!(
                    "could not create wallet directory `{}`: {error}",
                    parent.display()
                ))
            })?;
        }

        let mut options = OpenOptions::new();
        options.create(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options.open(db_path).map_err(|error| {
            WalletRepositoryError::Storage(format!(
                "could not create wallet database `{}`: {error}",
                db_path.display()
            ))
        })?;

        let conn = Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_WRITE)
            .map_err(|error| {
                WalletRepositoryError::Storage(format!(
                    "could not open wallet database `{}`: {error}",
                    db_path.display()
                ))
            })?;
        Self::configure_connection(&conn)?;
        Ok(conn)
    }

    fn open_existing_rw(db_path: &Path) -> Result<Connection, WalletRepositoryError> {
        let conn = Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_WRITE)
            .map_err(|error| {
                WalletRepositoryError::Storage(format!(
                    "could not open wallet database `{}`: {error}",
                    db_path.display()
                ))
            })?;
        Self::configure_connection(&conn)?;
        Ok(conn)
    }

    fn open_existing_ro(db_path: &Path) -> Result<Connection, WalletRepositoryError> {
        let conn = Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|error| {
                WalletRepositoryError::Storage(format!(
                    "could not open wallet database `{}`: {error}",
                    db_path.display()
                ))
            })?;
        Self::configure_connection(&conn)?;
        Ok(conn)
    }

    fn configure_connection(conn: &Connection) -> Result<(), WalletRepositoryError> {
        conn.busy_timeout(std::time::Duration::from_millis(5000))
            .map_err(|error| WalletRepositoryError::Storage(error.to_string()))
    }

    fn flush_staged_global_tokens(
        tx: &Transaction<'_>,
        wallet: &DnsNostrWallet,
    ) -> Result<(), WalletRepositoryError> {
        use bitcoin::hex::{Case, DisplayHex};
        let staged = wallet
            .staged_global_token_changes()
            .map_err(|error| WalletRepositoryError::Storage(error.to_string()))?;

        for first_outpoint in &staged.deleted_first_outpoints {
            tx.execute(
                "DELETE FROM name_tokens WHERE first_txid = ?1 AND first_vout = ?2",
                params![first_outpoint.txid.to_string(), first_outpoint.vout],
            )
            .map_err(|error| WalletRepositoryError::Storage(error.to_string()))?;
        }

        for token in &staged.upserted_tokens {
            let events_json = serde_json::to_string(token.events()).map_err(|error| {
                WalletRepositoryError::Storage(format!("failed to serialize name_token events: {error}"))
            })?;
            tx.execute(
                "INSERT INTO name_tokens (first_txid, first_vout, label_hex, events_json)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(first_txid, first_vout) DO UPDATE SET
                     label_hex = excluded.label_hex,
                     events_json = excluded.events_json",
                params![
                    token.first_position().txid().to_string(),
                    token.first_position().vout(),
                    token.label().as_ref().to_vec().to_hex_string(Case::Lower),
                    events_json,
                ],
            )
            .map_err(|error| WalletRepositoryError::Storage(error.to_string()))?;
        }
        Ok(())
    }

    fn select_global_name_tokens(
        tx: &Transaction<'_>,
    ) -> Result<Vec<name_token::NameToken>, WalletRepositoryError> {
        use bitcoin::hex::FromHex;
        let mut stmt = tx
            .prepare("SELECT first_txid, first_vout, label_hex, events_json FROM name_tokens")
            .map_err(|error| WalletRepositoryError::Storage(error.to_string()))?;
        let mut rows = stmt
            .query([])
            .map_err(|error| WalletRepositoryError::Storage(error.to_string()))?;

        let mut tokens = Vec::new();
        while let Some(row) = rows
            .next()
            .map_err(|error| WalletRepositoryError::Storage(error.to_string()))?
        {
            let first_txid_str: String = row
                .get(0)
                .map_err(|error| WalletRepositoryError::Storage(error.to_string()))?;
            let raw_first_vout: i64 = row
                .get(1)
                .map_err(|error| WalletRepositoryError::Storage(error.to_string()))?;
            let label_hex: String = row
                .get(2)
                .map_err(|error| WalletRepositoryError::Storage(error.to_string()))?;
            let events_json: String = row
                .get(3)
                .map_err(|error| WalletRepositoryError::Storage(error.to_string()))?;

            let first_txid = Txid::from_str(&first_txid_str).map_err(|error| {
                WalletRepositoryError::CorruptedState(format!(
                    "invalid name_tokens.first_txid `{first_txid_str}`: {error}"
                ))
            })?;
            let first_vout = u32::try_from(raw_first_vout).map_err(|_| {
                WalletRepositoryError::CorruptedState(format!(
                    "invalid name_tokens.first_vout `{raw_first_vout}`"
                ))
            })?;
            let label_bytes = Vec::<u8>::from_hex(&label_hex).map_err(|error| {
                WalletRepositoryError::CorruptedState(format!(
                    "invalid name_tokens.label_hex `{label_hex}`: {error}"
                ))
            })?;
            let label = name_token::Label::try_from(label_bytes).map_err(|error| {
                WalletRepositoryError::CorruptedState(format!(
                    "invalid name_tokens.label: {error}"
                ))
            })?;
            let events: Vec<name_token::NameTokenEvent> =
                serde_json::from_str(&events_json).map_err(|error| {
                    WalletRepositoryError::CorruptedState(format!(
                        "invalid name_tokens.events_json: {error}"
                    ))
                })?;
            if events.is_empty() {
                return Err(WalletRepositoryError::CorruptedState(
                    "persisted name_token has empty events".into(),
                ));
            }
            let token = name_token::NameToken::new(label, events);
            let expected_first = token.first_position().outpoint();
            if expected_first.txid != first_txid || expected_first.vout != first_vout {
                return Err(WalletRepositoryError::CorruptedState(format!(
                    "name_tokens primary key ({first_txid}:{first_vout}) does not match first event outpoint ({expected_first})"
                )));
            }
            tokens.push(token);
        }
        Ok(tokens)
    }

    fn create_in_conn(
        conn: &mut Connection,
        mnemonic: &Mnemonic,
        wallet: &mut DnsNostrWallet,
    ) -> Result<(), WalletRepositoryError> {
        let tx = conn
            .transaction()
            .map_err(|error| WalletRepositoryError::Storage(error.to_string()))?;

        Self::init_tables(&tx)?;

        let existing_wallet = Self::select_wallet_row(&tx)?;
        let existing_changeset = ChangeSet::from_sqlite(&tx)
            .map_err(|error| WalletRepositoryError::Storage(error.to_string()))?;
        if existing_wallet.is_some() || !existing_changeset.is_empty() {
            return Err(WalletRepositoryError::WalletAlreadyExists);
        }

        tx.execute(
            "INSERT INTO dns_nostr_wallet (id, mnemonic, next_token_derivation_index) VALUES (0, ?1, ?2)",
            params![
                mnemonic.to_string(),
                i64::from(wallet.next_token_derivation_index()),
            ],
        )
        .map_err(|error| WalletRepositoryError::Storage(error.to_string()))?;

        if let Some(changeset) = wallet.staged() {
            changeset
                .persist_to_sqlite(&tx)
                .map_err(|error| WalletRepositoryError::Storage(error.to_string()))?;
        }

        for output in &wallet.staged_token_changes().upserted_outputs {
            Self::upsert_token_output(&tx, output)?;
        }
        Self::flush_staged_global_tokens(&tx, wallet)?;

        tx.commit()
            .map_err(|error| WalletRepositoryError::Storage(error.to_string()))?;
        wallet.clear_staged_changes();
        Ok(())
    }

    fn save_in_conn(
        conn: &mut Connection,
        wallet: &mut DnsNostrWallet,
    ) -> Result<(), WalletRepositoryError> {
        if !wallet.has_staged_changes() {
            return Ok(());
        }

        let tx = conn
            .transaction()
            .map_err(|error| WalletRepositoryError::Storage(error.to_string()))?;

        if Self::select_wallet_row(&tx)?.is_none() {
            return Err(WalletRepositoryError::CorruptedState(
                "cannot save changeset: wallet mnemonic row is missing".into(),
            ));
        }

        if let Some(changeset) = wallet.staged().filter(|cs| !cs.is_empty()) {
            changeset
                .persist_to_sqlite(&tx)
                .map_err(|error| WalletRepositoryError::Storage(error.to_string()))?;
        }

        let token_changes = wallet.staged_token_changes();
        if let Some(next_index) = token_changes.next_derivation_index {
            tx.execute(
                "UPDATE dns_nostr_wallet SET next_token_derivation_index = ?1 WHERE id = 0",
                params![i64::from(next_index)],
            )
            .map_err(|error| WalletRepositoryError::Storage(error.to_string()))?;
        }
        for output in &token_changes.upserted_outputs {
            Self::upsert_token_output(&tx, output)?;
        }
        Self::flush_staged_global_tokens(&tx, wallet)?;

        tx.commit()
            .map_err(|error| WalletRepositoryError::Storage(error.to_string()))?;
        wallet.clear_staged_changes();
        Ok(())
    }

    fn load_from_conn(conn: &mut Connection) -> Result<Option<DnsNostrWallet>, WalletRepositoryError> {
        const NO_PASSPHRASE: &str = "";
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Deferred)
            .map_err(|error| WalletRepositoryError::Storage(error.to_string()))?;

        let wallet_table_exists: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='dns_nostr_wallet')",
                [],
                |row| row.get(0),
            )
            .map_err(|error| WalletRepositoryError::Storage(error.to_string()))?;
        if wallet_table_exists {
            let user_version: i64 = tx
                .query_row("PRAGMA user_version", [], |row| row.get(0))
                .map_err(|error| WalletRepositoryError::Storage(error.to_string()))?;
            if user_version != 1 {
                return Err(WalletRepositoryError::CorruptedState(format!(
                    "incompatible wallet.sqlite schema version ({user_version}, expected 1); \
                     re-import your seed phrase with `wallet import` or reset local state with `just containers-reset`"
                )));
            }
        }

        let wallet_row = Self::select_wallet_row(&tx)?;
        let changeset = ChangeSet::from_sqlite(&tx).map_err(Self::map_read_error)?;

        match (wallet_row, changeset.is_empty()) {
            (None, true) => Ok(None),
            (Some(_), true) => Err(WalletRepositoryError::CorruptedState(
                "mnemonic row exists without BDK changeset".into(),
            )),
            (None, false) => Err(WalletRepositoryError::CorruptedState(
                "BDK changeset exists without mnemonic row".into(),
            )),
            (Some((mnemonic_str, raw_next_index)), false) => {
                let next_token_derivation_index = u32::try_from(raw_next_index)
                    .ok()
                    .filter(|&idx| idx <= Self::HARDENED_INDEX_BOUND)
                    .ok_or_else(|| {
                        WalletRepositoryError::CorruptedState(format!(
                            "invalid next_token_derivation_index `{raw_next_index}`"
                        ))
                    })?;

                let token_outputs = Self::select_token_outputs(&tx)?;
                let global_name_tokens = Self::select_global_name_tokens(&tx)?;

                let mnemonic = Mnemonic::parse(&mnemonic_str).map_err(|error| {
                    WalletRepositoryError::CorruptedState(format!(
                        "invalid stored mnemonic: {error}"
                    ))
                })?;

                let network = changeset.network.ok_or_else(|| {
                    WalletRepositoryError::CorruptedState("BDK changeset is missing network".into())
                })?;

                let seed = mnemonic.to_seed(NO_PASSPHRASE);
                let master_key = Xpriv::new_master(network, &seed).map_err(|error| {
                    WalletRepositoryError::CorruptedState(format!(
                        "failed to derive master key: {error}"
                    ))
                })?;

                let bdk_wallet = bdk_wallet::Wallet::load()
                    .descriptor(
                        KeychainKind::External,
                        Some(KeyDerivationPolicy::bitcoin_external_descriptor(
                            &master_key,
                        )),
                    )
                    .descriptor(
                        KeychainKind::Internal,
                        Some(KeyDerivationPolicy::bitcoin_internal_descriptor(
                            &master_key,
                        )),
                    )
                    .extract_keys()
                    .load_wallet_no_persist(changeset)
                    .map_err(|error| {
                        WalletRepositoryError::CorruptedState(format!(
                            "failed to load BDK wallet: {error}"
                        ))
                    })?
                    .ok_or_else(|| {
                        WalletRepositoryError::CorruptedState(
                            "BDK changeset did not produce a wallet".into(),
                        )
                    })?;

                let wallet = DnsNostrWallet::from_loaded(
                    bdk_wallet,
                    master_key,
                    token_outputs,
                    next_token_derivation_index,
                    global_name_tokens,
                )
                .map_err(|error| WalletRepositoryError::CorruptedState(error.to_string()))?;
                Ok(Some(wallet))
            }
        }
    }
}

impl NameTokenWalletRepository for SqliteNameTokenWalletRepository {
    fn create(
        &self,
        mnemonic: &Mnemonic,
        wallet: &mut DnsNostrWallet,
    ) -> Result<(), WalletRepositoryError> {
        match &self.storage {
            Storage::Path(db_path) => {
                let mut conn = Self::create_db_file(db_path)?;
                Self::create_in_conn(&mut conn, mnemonic, wallet)
            }
            Storage::Connection(mutex) => {
                let mut conn = mutex
                    .lock()
                    .map_err(|_| WalletRepositoryError::Storage("connection mutex poisoned".into()))?;
                Self::create_in_conn(&mut conn, mnemonic, wallet)
            }
        }
    }

    fn save(&self, wallet: &mut DnsNostrWallet) -> Result<(), WalletRepositoryError> {
        if !wallet.has_staged_changes() {
            return Ok(());
        }

        match &self.storage {
            Storage::Path(db_path) => {
                if !db_path.exists() {
                    return Err(WalletRepositoryError::CorruptedState(format!(
                        "cannot save changeset: wallet database `{}` does not exist",
                        db_path.display()
                    )));
                }
                let mut conn = Self::open_existing_rw(db_path)?;
                Self::save_in_conn(&mut conn, wallet)
            }
            Storage::Connection(mutex) => {
                let mut conn = mutex
                    .lock()
                    .map_err(|_| WalletRepositoryError::Storage("connection mutex poisoned".into()))?;
                Self::save_in_conn(&mut conn, wallet)
            }
        }
    }

    fn load(&self) -> Result<Option<DnsNostrWallet>, WalletRepositoryError> {
        match &self.storage {
            Storage::Path(db_path) => {
                if !db_path.exists() {
                    return Ok(None);
                }
                let mut conn = Self::open_existing_ro(db_path)?;
                Self::load_from_conn(&mut conn)
            }
            Storage::Connection(mutex) => {
                let mut conn = mutex
                    .lock()
                    .map_err(|_| WalletRepositoryError::Storage("connection mutex poisoned".into()))?;
                Self::load_from_conn(&mut conn)
            }
        }
    }
}

#[cfg(test)]
mod test_sqlite_name_token_wallet_repository {
    use super::*;
    use bitcoin::absolute::LockTime;
    use bitcoin::block::{Header, Version as BlockVersion};
    use bitcoin::hashes::Hash;
    use bitcoin::transaction::Version as TxVersion;
    use bitcoin::{
        Block, CompactTarget, FeeRate, Network, Sequence, Transaction, TxIn, TxMerkleNode, Witness,
    };
    use dns_nostr_token::label::Label;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    const MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
                            abandon abandon abandon abandon abandon about";
    const MAINNET_EXTERNAL_0: &str = "bc1qcr8te4kr609gcawutmrza0j4xv80jy8z306fyu";
    const MAINNET_EXTERNAL_1: &str = "bc1qnjg0jd8228aq7egyzacy8cys3knf9xvrerkf9g";
    const MAINNET_EXTERNAL_2: &str = "bc1qp59yckz4ae5c4efgw2s5wfyvrz0ala7rgvuz8z";

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "dns_nostr_wallet_repo_test_{label}_{}_{}_{}",
                std::process::id(),
                nanos,
                seq
            ));
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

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

    #[test]
    fn load_returns_none_when_empty() {
        let repo = SqliteNameTokenWalletRepository::in_memory().unwrap();
        assert!(repo.load().unwrap().is_none());
    }

    #[test]
    fn create_persists_wallet_clears_staged_and_rejects_duplicate() {
        let repo = SqliteNameTokenWalletRepository::in_memory().unwrap();
        let mnemonic = sample_mnemonic();
        let mut wallet = DnsNostrWallet::new(&mnemonic, Network::Bitcoin).unwrap();
        assert!(wallet.has_staged_changes());

        repo.create(&mnemonic, &mut wallet).unwrap();
        assert!(!wallet.has_staged_changes());

        let mut duplicate = DnsNostrWallet::new(&mnemonic, Network::Bitcoin).unwrap();
        let err = repo.create(&mnemonic, &mut duplicate).unwrap_err();
        assert_eq!(err, WalletRepositoryError::WalletAlreadyExists);
        assert!(duplicate.has_staged_changes());
    }

    #[test]
    fn save_persists_revealed_addresses_across_loads_and_clears_staged() {
        let repo = SqliteNameTokenWalletRepository::in_memory().unwrap();
        let mnemonic = sample_mnemonic();
        let mut wallet = DnsNostrWallet::new(&mnemonic, Network::Bitcoin).unwrap();
        repo.create(&mnemonic, &mut wallet).unwrap();

        let addr0 = wallet.reveal_next_bitcoin_address();
        assert_eq!(addr0.index, 0);
        assert_eq!(addr0.address.to_string(), MAINNET_EXTERNAL_0);
        assert!(wallet.has_staged_changes());
        repo.save(&mut wallet).unwrap();
        assert!(!wallet.has_staged_changes());

        let addr1 = wallet.reveal_next_bitcoin_address();
        assert_eq!(addr1.index, 1);
        assert_eq!(addr1.address.to_string(), MAINNET_EXTERNAL_1);
        repo.save(&mut wallet).unwrap();

        let mut loaded = repo.load().unwrap().expect("wallet should load");
        let addr2 = loaded.reveal_next_bitcoin_address();
        assert_eq!(addr2.index, 2);
        assert_eq!(addr2.address.to_string(), MAINNET_EXTERNAL_2);
    }

    #[test]
    fn save_fails_when_uninitialized_and_preserves_staged_changeset() {
        let repo = SqliteNameTokenWalletRepository::in_memory().unwrap();
        let mnemonic = sample_mnemonic();
        let mut wallet = DnsNostrWallet::new(&mnemonic, Network::Bitcoin).unwrap();

        let err = repo.save(&mut wallet).unwrap_err();
        assert!(matches!(err, WalletRepositoryError::CorruptedState(_)));
        assert!(wallet.has_staged_changes());
        assert!(repo.load().unwrap().is_none());
    }

    #[test]
    fn load_detects_corrupted_state_when_mnemonic_exists_without_bdk_changeset() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute(
            "CREATE TABLE dns_nostr_wallet (
                id INTEGER PRIMARY KEY CHECK (id = 0),
                mnemonic TEXT NOT NULL
            )",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO dns_nostr_wallet (id, mnemonic) VALUES (0, ?1)",
            params![MNEMONIC],
        )
        .unwrap();

        let repo = SqliteNameTokenWalletRepository::new(conn);
        let err = repo.load().unwrap_err();
        assert!(matches!(err, WalletRepositoryError::CorruptedState(_)));
    }

    #[test]
    fn load_detects_corrupted_state_when_bdk_changeset_exists_without_mnemonic() {
        let mnemonic = sample_mnemonic();
        let wallet = DnsNostrWallet::new(&mnemonic, Network::Bitcoin).unwrap();
        let mut conn = Connection::open_in_memory().unwrap();
        {
            let tx = conn.transaction().unwrap();
            ChangeSet::init_sqlite_tables(&tx).unwrap();
            wallet.staged().unwrap().persist_to_sqlite(&tx).unwrap();
            tx.commit().unwrap();
        }

        let repo = SqliteNameTokenWalletRepository::new(conn);
        let err = repo.load().unwrap_err();
        assert!(matches!(err, WalletRepositoryError::CorruptedState(_)));
    }

    #[test]
    fn load_detects_corrupted_state_when_stored_mnemonic_is_invalid() {
        let repo = SqliteNameTokenWalletRepository::in_memory().unwrap();
        let mnemonic = sample_mnemonic();
        let mut wallet = DnsNostrWallet::new(&mnemonic, Network::Bitcoin).unwrap();
        repo.create(&mnemonic, &mut wallet).unwrap();

        if let Storage::Connection(ref mutex) = repo.storage {
            let conn = mutex.lock().unwrap();
            conn.execute(
                "UPDATE dns_nostr_wallet SET mnemonic = 'not a valid mnemonic' WHERE id = 0",
                [],
            )
            .unwrap();
        } else {
            panic!("expected in-memory connection storage");
        }

        let err = repo.load().unwrap_err();
        assert!(matches!(err, WalletRepositoryError::CorruptedState(_)));
    }

    #[test]
    fn path_backed_load_on_missing_path_returns_none_without_creating_files() {
        let dir = TempDir::new("missing_load");
        let db_path = dir.path().join("wallet.sqlite");
        let repo = SqliteNameTokenWalletRepository::open(db_path.clone());

        assert!(repo.load().unwrap().is_none());
        assert!(!dir.path().exists(), "wallet_dir must not be created on load");
        assert!(!db_path.exists(), "wallet.sqlite must not be created on load");
    }

    #[test]
    fn path_backed_load_on_clean_wallet_leaves_file_unchanged() {
        let dir = TempDir::new("clean_load");
        let db_path = dir.path().join("wallet.sqlite");
        let repo = SqliteNameTokenWalletRepository::open(db_path.clone());
        let mnemonic = sample_mnemonic();
        let mut wallet = DnsNostrWallet::new(&mnemonic, Network::Bitcoin).unwrap();
        repo.create(&mnemonic, &mut wallet).unwrap();

        let bytes_before = fs::read(&db_path).unwrap();
        let loaded = repo.load().unwrap();
        assert!(loaded.is_some());
        let bytes_after = fs::read(&db_path).unwrap();
        assert_eq!(bytes_before, bytes_after);
    }

    #[test]
    fn path_backed_create_sets_0600_and_rejects_duplicate_without_altering_file() {
        let dir = TempDir::new("create_0600");
        let db_path = dir.path().join("wallet.sqlite");
        let repo = SqliteNameTokenWalletRepository::open(db_path.clone());
        let mnemonic = sample_mnemonic();
        let mut wallet = DnsNostrWallet::new(&mnemonic, Network::Bitcoin).unwrap();

        repo.create(&mnemonic, &mut wallet).unwrap();
        assert!(db_path.is_file());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&db_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        let bytes_before = fs::read(&db_path).unwrap();
        let mut duplicate = DnsNostrWallet::new(&mnemonic, Network::Bitcoin).unwrap();
        let err = repo.create(&mnemonic, &mut duplicate).unwrap_err();
        assert_eq!(err, WalletRepositoryError::WalletAlreadyExists);
        let bytes_after = fs::read(&db_path).unwrap();
        assert_eq!(bytes_before, bytes_after);
    }

    #[test]
    fn reloaded_wallet_restores_signers_and_signs_transaction() {
        let repo = SqliteNameTokenWalletRepository::in_memory().unwrap();
        let mnemonic = sample_mnemonic();
        let mut wallet = DnsNostrWallet::new(&mnemonic, Network::Regtest).unwrap();
        repo.create(&mnemonic, &mut wallet).unwrap();

        let addr = wallet.reveal_next_bitcoin_address().address;
        let genesis = wallet.latest_checkpoint().block_id();
        let fund_tx = Transaction {
            version: TxVersion::TWO,
            lock_time: LockTime::ZERO,
            input: vec![TxIn {
                previous_output: OutPoint {
                    txid: Txid::from_byte_array([0x11; 32]),
                    vout: 0,
                },
                script_sig: ScriptBuf::new(),
                sequence: Sequence::MAX,
                witness: Witness::new(),
            }],
            output: vec![TxOut {
                value: Amount::from_btc(1.0).unwrap(),
                script_pubkey: addr.script_pubkey(),
            }],
        };
        let block1 = make_block(genesis.hash, 1, vec![fund_tx]);
        wallet.apply_block_connected_to(&block1, 1, genesis).unwrap();
        repo.save(&mut wallet).unwrap();

        let mut reloaded = repo.load().unwrap().expect("wallet should reload");
        let recipient = reloaded.reveal_next_bitcoin_address().address;
        let signed = reloaded
            .build_and_sign_transaction(
                recipient,
                Amount::from_btc(0.25).unwrap(),
                FeeRate::from_sat_per_kwu(250),
            )
            .unwrap();
        assert!(!signed.input[0].witness.is_empty());
    }

    #[test]
    fn load_detects_corrupted_state_when_descriptors_do_not_match_mnemonic() {
        let repo = SqliteNameTokenWalletRepository::in_memory().unwrap();
        let mnemonic = sample_mnemonic();
        let mut wallet = DnsNostrWallet::new(&mnemonic, Network::Bitcoin).unwrap();
        repo.create(&mnemonic, &mut wallet).unwrap();

        let other_mnemonic = "zoo zoo zoo zoo zoo zoo zoo zoo zoo zoo zoo wrong";
        if let Storage::Connection(ref mutex) = repo.storage {
            let conn = mutex.lock().unwrap();
            conn.execute(
                "UPDATE dns_nostr_wallet SET mnemonic = ?1 WHERE id = 0",
                params![other_mnemonic],
            )
            .unwrap();
        } else {
            panic!("expected in-memory connection storage");
        }

        let err = repo.load().unwrap_err();
        assert!(matches!(err, WalletRepositoryError::CorruptedState(_)));
    }

    #[test]
    fn persists_token_lifecycle_across_pending_confirmed_reorg_and_evicted_reloads() {
        let repo = SqliteNameTokenWalletRepository::in_memory().unwrap();
        let mnemonic = sample_mnemonic();
        let mut wallet = DnsNostrWallet::new(&mnemonic, Network::Regtest).unwrap();
        repo.create(&mnemonic, &mut wallet).unwrap();

        let addr = wallet.reveal_next_bitcoin_address().address;
        let genesis = wallet.latest_checkpoint().block_id();
        let fund_tx = Transaction {
            version: TxVersion::TWO,
            lock_time: LockTime::ZERO,
            input: vec![TxIn {
                previous_output: OutPoint {
                    txid: Txid::from_byte_array([0x22; 32]),
                    vout: 0,
                },
                script_sig: ScriptBuf::new(),
                sequence: Sequence::MAX,
                witness: Witness::new(),
            }],
            output: vec![TxOut {
                value: Amount::from_btc(1.0).unwrap(),
                script_pubkey: addr.script_pubkey(),
            }],
        };
        let block1 = make_block(genesis.hash, 1, vec![fund_tx]);
        wallet.apply_block_connected_to(&block1, 1, genesis).unwrap();
        repo.save(&mut wallet).unwrap();
        let tip1 = wallet.latest_checkpoint().block_id();

        // Mint -> Pending persisted
        let prepared = wallet
            .build_and_sign_mint_transaction(
                Label::new("alice").unwrap(),
                FeeRate::from_sat_per_kwu(250),
            )
            .unwrap();
        let mint_tx = prepared.transaction.clone();
        let mint_txid = mint_tx.compute_txid();
        wallet.record_broadcasted_mint(prepared, 1_700_000_100);
        repo.save(&mut wallet).unwrap();
        assert!(!wallet.has_staged_changes());

        let mut loaded = repo.load().unwrap().unwrap();
        assert_eq!(loaded.next_token_derivation_index(), 1);
        assert_eq!(loaded.token_outputs().len(), 1);
        assert_eq!(loaded.token_outputs()[0].status, TokenOutputStatus::Pending);

        // Confirm -> Confirmed persisted
        let block2 = make_block(tip1.hash, 2, vec![mint_tx]);
        loaded.apply_block_connected_to(&block2, 2, tip1).unwrap();
        repo.save(&mut loaded).unwrap();

        let mut loaded = repo.load().unwrap().unwrap();
        assert_eq!(
            loaded.token_outputs()[0].status,
            TokenOutputStatus::Confirmed {
                block_id: BlockId {
                    height: 2,
                    hash: block2.block_hash(),
                },
                blockindex: 0,
            }
        );

        // Reorg -> Pending persisted
        let alt_block2 = make_block(tip1.hash, 99, vec![]);
        loaded.apply_block_connected_to(&alt_block2, 2, tip1).unwrap();
        repo.save(&mut loaded).unwrap();
        let mut loaded = repo.load().unwrap().unwrap();
        assert_eq!(loaded.token_outputs()[0].status, TokenOutputStatus::Pending);

        // Evict (token-only staged change when BDK already evicted or unchanged) -> Evicted persisted
        loaded.apply_evicted_txs(vec![(mint_txid, 1_700_000_500)]);
        // Drain BDK staged changes manually to verify save() still runs for token-only staged changes!
        loaded.take_staged();
        assert!(loaded.staged().is_none());
        assert!(loaded.has_staged_changes());
        repo.save(&mut loaded).unwrap();
        assert!(!loaded.has_staged_changes());

        let reloaded = repo.load().unwrap().unwrap();
        assert_eq!(
            reloaded.token_outputs()[0].status,
            TokenOutputStatus::Evicted {
                evicted_at: 1_700_000_500
            }
        );
    }

    #[test]
    fn loads_boundary_next_token_derivation_index_at_2_pow_31() {
        let repo = SqliteNameTokenWalletRepository::in_memory().unwrap();
        let mnemonic = sample_mnemonic();
        let mut wallet = DnsNostrWallet::new(&mnemonic, Network::Regtest).unwrap();
        repo.create(&mnemonic, &mut wallet).unwrap();

        if let Storage::Connection(ref mutex) = repo.storage {
            let conn = mutex.lock().unwrap();
            conn.execute(
                "UPDATE dns_nostr_wallet SET next_token_derivation_index = 2147483648 WHERE id = 0",
                [],
            )
            .unwrap();
        } else {
            panic!("expected in-memory connection storage");
        }

        let loaded = repo.load().unwrap().expect("wallet should load at 2^31");
        assert_eq!(loaded.next_token_derivation_index(), 0x8000_0000);
    }

    #[test]
    fn load_detects_corrupted_state_on_missing_token_table_or_malformed_token_row() {
        let repo = SqliteNameTokenWalletRepository::in_memory().unwrap();
        let mnemonic = sample_mnemonic();
        let mut wallet = DnsNostrWallet::new(&mnemonic, Network::Regtest).unwrap();
        repo.create(&mnemonic, &mut wallet).unwrap();

        if let Storage::Connection(ref mutex) = repo.storage {
            let conn = mutex.lock().unwrap();
            conn.execute(
                "INSERT INTO name_token_outputs (
                    txid, vout, value_sat, script_pubkey, derivation_index
                ) VALUES ('not-a-txid', 0, 720, X'00', 0)",
                [],
            )
            .unwrap();
        } else {
            panic!("expected in-memory connection storage");
        }
        assert!(matches!(
            repo.load().unwrap_err(),
            WalletRepositoryError::CorruptedState(_)
        ));

        // Dropping name_token_outputs also maps to CorruptedState.
        if let Storage::Connection(ref mutex) = repo.storage {
            let conn = mutex.lock().unwrap();
            conn.execute("DROP TABLE name_token_outputs", [])
                .unwrap();
        }
        assert!(matches!(
            repo.load().unwrap_err(),
            WalletRepositoryError::CorruptedState(_)
        ));
    }

    #[test]
    fn persists_and_reloads_spent_status_and_shallow_reorg_back_to_confirmed() {
        let repo = SqliteNameTokenWalletRepository::in_memory().unwrap();
        let mnemonic = sample_mnemonic();
        let mut wallet = DnsNostrWallet::new(&mnemonic, Network::Regtest).unwrap();
        repo.create(&mnemonic, &mut wallet).unwrap();

        let addr = wallet.reveal_next_bitcoin_address().address;
        let genesis = wallet.latest_checkpoint().block_id();
        let fund_tx = Transaction {
            version: TxVersion::TWO,
            lock_time: LockTime::ZERO,
            input: vec![TxIn {
                previous_output: OutPoint {
                    txid: Txid::from_byte_array([0x44; 32]),
                    vout: 0,
                },
                script_sig: ScriptBuf::new(),
                sequence: Sequence::MAX,
                witness: Witness::new(),
            }],
            output: vec![TxOut {
                value: Amount::from_btc(1.0).unwrap(),
                script_pubkey: addr.script_pubkey(),
            }],
        };
        let block1 = make_block(genesis.hash, 1, vec![fund_tx]);
        wallet.apply_block_connected_to(&block1, 1, genesis).unwrap();
        repo.save(&mut wallet).unwrap();
        let tip1 = wallet.latest_checkpoint().block_id();

        let prepared = wallet
            .build_and_sign_mint_transaction(
                Label::new("alice").unwrap(),
                FeeRate::from_sat_per_kwu(250),
            )
            .unwrap();
        let mint_tx = prepared.transaction.clone();
        let token_outpoint = prepared.token_output.outpoint;
        wallet.record_broadcasted_mint(prepared, 1_700_000_100);
        let block2 = make_block(tip1.hash, 2, vec![mint_tx]);
        wallet.apply_block_connected_to(&block2, 2, tip1).unwrap();
        let tip2 = wallet.latest_checkpoint().block_id();

        let spend_tx = Transaction {
            version: TxVersion::TWO,
            lock_time: LockTime::ZERO,
            input: vec![TxIn {
                previous_output: token_outpoint,
                script_sig: ScriptBuf::new(),
                sequence: Sequence::MAX,
                witness: Witness::new(),
            }],
            output: vec![TxOut {
                value: Amount::from_sat(500),
                script_pubkey: ScriptBuf::new(),
            }],
        };
        let block3 = make_block(tip2.hash, 3, vec![spend_tx]);
        wallet.apply_block_connected_to(&block3, 3, tip2).unwrap();
        let tip3 = wallet.latest_checkpoint().block_id();
        repo.save(&mut wallet).unwrap();

        let mut reloaded = repo.load().unwrap().unwrap();
        assert_eq!(
            reloaded.token_outputs()[0].status,
            TokenOutputStatus::Spent {
                confirmed_block_id: tip2,
                confirmed_blockindex: 0,
                spent_block_id: tip3,
            }
        );

        // Shallow reorg disconnects block 3 -> restored Confirmed persisted and reloaded.
        let alt_block3 = make_block(tip2.hash, 300, vec![]);
        reloaded
            .apply_block_connected_to(&alt_block3, 3, tip2)
            .unwrap();
        repo.save(&mut reloaded).unwrap();

        let reloaded_after_reorg = repo.load().unwrap().unwrap();
        assert_eq!(
            reloaded_after_reorg.token_outputs()[0].status,
            TokenOutputStatus::Confirmed {
                block_id: tip2,
                blockindex: 0,
            }
        );
    }

    #[test]
    fn rejects_corrupted_spent_height_below_creation_or_same_height_hash_mismatch() {
        let txid = Txid::from_byte_array([0x55; 32]).to_string();
        let hash_a = BlockHash::from_byte_array([0x11; 32]).to_string();
        let hash_b = BlockHash::from_byte_array([0x22; 32]).to_string();
        let valid_script = Inscription {
            label: name_token::label::Label::try_new(b"alice".to_vec()).unwrap(),
            sections: vec![],
        }
        .to_script_pubkey(&ScriptBuf::new())
        .unwrap()
        .into_bytes();

        for (spent_h, spent_hash) in [(1i64, hash_a.as_str()), (2i64, hash_b.as_str())] {
            let repo = SqliteNameTokenWalletRepository::in_memory().unwrap();
            let mnemonic = sample_mnemonic();
            let mut wallet = DnsNostrWallet::new(&mnemonic, Network::Regtest).unwrap();
            repo.create(&mnemonic, &mut wallet).unwrap();

            if let Storage::Connection(ref mutex) = repo.storage {
                let conn = mutex.lock().unwrap();
                conn.execute("DROP TABLE name_token_outputs", [])
                    .unwrap();
                conn.execute(
                    "CREATE TABLE name_token_outputs (
                        txid CHAR(64) NOT NULL,
                        vout INTEGER NOT NULL,
                        value_sat INTEGER NOT NULL,
                        script_pubkey BLOB NOT NULL,
                        derivation_index INTEGER NOT NULL,
                        block_height INTEGER NULL,
                        block_hash CHAR(64) NULL,
                        blockindex INTEGER NULL,
                        spent_block_height INTEGER NULL,
                        spent_block_hash CHAR(64) NULL,
                        evicted_at INTEGER NULL
                    )",
                    [],
                )
                .unwrap();
                conn.execute(
                    "INSERT INTO name_token_outputs VALUES (
                        ?1, 0, 720, ?2, 0, 2, ?3, 0, ?4, ?5, NULL
                    )",
                    params![txid, valid_script, hash_a, spent_h, spent_hash],
                )
                .unwrap();
            }

            assert!(matches!(
                repo.load().unwrap_err(),
                WalletRepositoryError::CorruptedState(_)
            ));
        }
    }

    #[test]
    fn rejects_legacy_schema_missing_spent_columns_without_mutating_file() {
        let dir = TempDir::new("legacy_schema");
        fs::create_dir_all(dir.path()).unwrap();
        let db_path = dir.path().join("wallet.sqlite");
        {
            let mut conn = Connection::open(&db_path).unwrap();
            let tx = conn.transaction().unwrap();
            SqliteNameTokenWalletRepository::init_tables_raw(&tx).unwrap();
            tx.execute("DROP TABLE name_token_outputs", [])
                .unwrap();
            tx.execute(
                "CREATE TABLE name_token_outputs (
                    txid CHAR(64) NOT NULL,
                    vout INTEGER NOT NULL,
                    value_sat INTEGER NOT NULL,
                    script_pubkey BLOB NOT NULL,
                    derivation_index INTEGER NOT NULL,
                    block_height INTEGER NULL,
                    block_hash CHAR(64) NULL,
                    blockindex INTEGER NULL,
                    evicted_at INTEGER NULL,
                    PRIMARY KEY (txid, vout)
                )",
                [],
            )
            .unwrap();
            let mnemonic = sample_mnemonic();
            let wallet = DnsNostrWallet::new(&mnemonic, Network::Regtest).unwrap();
            tx.execute(
                "INSERT INTO dns_nostr_wallet (id, mnemonic, next_token_derivation_index) VALUES (0, ?1, 0)",
                params![mnemonic.to_string()],
            )
            .unwrap();
            wallet.staged().unwrap().persist_to_sqlite(&tx).unwrap();
            tx.commit().unwrap();
        }

        let bytes_before = fs::read(&db_path).unwrap();
        let repo = SqliteNameTokenWalletRepository::open(db_path.clone());
        assert!(matches!(
            repo.load().unwrap_err(),
            WalletRepositoryError::CorruptedState(_)
        ));
        let bytes_after = fs::read(&db_path).unwrap();
        assert_eq!(bytes_before, bytes_after);
    }

    #[test]
    fn preserves_staged_token_changes_when_commit_fails() {
        let repo = SqliteNameTokenWalletRepository::in_memory().unwrap();
        let mnemonic = sample_mnemonic();
        let mut wallet = DnsNostrWallet::new(&mnemonic, Network::Regtest).unwrap();
        repo.create(&mnemonic, &mut wallet).unwrap();

        let addr = wallet.reveal_next_bitcoin_address().address;
        let genesis = wallet.latest_checkpoint().block_id();
        let fund_tx = Transaction {
            version: TxVersion::TWO,
            lock_time: LockTime::ZERO,
            input: vec![TxIn {
                previous_output: OutPoint {
                    txid: Txid::from_byte_array([0x66; 32]),
                    vout: 0,
                },
                script_sig: ScriptBuf::new(),
                sequence: Sequence::MAX,
                witness: Witness::new(),
            }],
            output: vec![TxOut {
                value: Amount::from_btc(1.0).unwrap(),
                script_pubkey: addr.script_pubkey(),
            }],
        };
        let block1 = make_block(genesis.hash, 1, vec![fund_tx]);
        wallet.apply_block_connected_to(&block1, 1, genesis).unwrap();
        repo.save(&mut wallet).unwrap();

        let prepared = wallet
            .build_and_sign_mint_transaction(
                Label::new("alice").unwrap(),
                FeeRate::from_sat_per_kwu(250),
            )
            .unwrap();
        wallet.record_broadcasted_mint(prepared, 1_700_000_100);
        assert!(!wallet.staged_token_changes().is_empty());

        // Drop name_token_outputs to force save() to fail before commit.
        if let Storage::Connection(ref mutex) = repo.storage {
            let conn = mutex.lock().unwrap();
            conn.execute("DROP TABLE name_token_outputs", [])
                .unwrap();
        }
        assert!(repo.save(&mut wallet).is_err());
        assert!(!wallet.staged_token_changes().is_empty());
    }

    #[test]
    fn round_trips_generic_name_only_and_non_utf8_token_outputs() {
        let repo = SqliteNameTokenWalletRepository::in_memory().unwrap();
        let mnemonic = sample_mnemonic();
        let mut wallet = DnsNostrWallet::new(&mnemonic, Network::Regtest).unwrap();
        repo.create(&mnemonic, &mut wallet).unwrap();

        let genesis = wallet.genesis_hash();
        let locking_script = ScriptBuf::new_p2pkh(&bitcoin::PubkeyHash::from_byte_array([0x11; 20]));

        let name_only = Inscription {
            label: name_token::label::Label::try_new(b"nameonly".to_vec()).unwrap(),
            sections: vec![],
        };
        let non_utf8 = Inscription {
            label: name_token::label::Label::try_new(vec![0xFF, 0xFE]).unwrap(),
            sections: vec![],
        };
        let script_1 = name_only.to_script_pubkey(&locking_script).unwrap();
        let script_2 = non_utf8.to_script_pubkey(&locking_script).unwrap();

        if let Storage::Connection(ref mutex) = repo.storage {
            let conn = mutex.lock().unwrap();
            conn.execute(
                "INSERT INTO name_token_outputs (
                    txid, vout, value_sat, script_pubkey, derivation_index,
                    block_height, block_hash, blockindex, spent_block_height, spent_block_hash, evicted_at
                ) VALUES (?1, 0, ?2, ?3, 0, NULL, NULL, NULL, NULL, NULL, NULL)",
                params![
                    Txid::from_byte_array([0x10; 32]).to_string(),
                    i64::try_from(script_1.minimal_non_dust().to_sat()).unwrap(),
                    script_1.as_bytes(),
                ],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO name_token_outputs (
                    txid, vout, value_sat, script_pubkey, derivation_index,
                    block_height, block_hash, blockindex, spent_block_height, spent_block_hash, evicted_at
                ) VALUES (?1, 1, ?2, ?3, 1, 0, ?4, 0, NULL, NULL, NULL)",
                params![
                    Txid::from_byte_array([0x20; 32]).to_string(),
                    i64::try_from(script_2.minimal_non_dust().to_sat()).unwrap(),
                    script_2.as_bytes(),
                    genesis.to_string(),
                ],
            )
            .unwrap();
        }

        let reloaded = repo.load().unwrap().unwrap();
        let active = reloaded.active_tokens().unwrap();
        assert_eq!(active.len(), 2);
        assert_eq!(active[0].label.as_bytes(), b"nameonly");
        assert_eq!(active[0].nostr_pubkey, None);
        assert_eq!(active[1].label.as_bytes(), &[0xFF, 0xFE]);
        assert_eq!(active[1].nostr_pubkey, None);
    }

    #[test]
    fn rejects_corrupted_non_inscription_script_pubkey_with_corrupted_state() {
        let repo = SqliteNameTokenWalletRepository::in_memory().unwrap();
        let mnemonic = sample_mnemonic();
        let mut wallet = DnsNostrWallet::new(&mnemonic, Network::Regtest).unwrap();
        repo.create(&mnemonic, &mut wallet).unwrap();

        if let Storage::Connection(ref mutex) = repo.storage {
            let conn = mutex.lock().unwrap();
            conn.execute(
                "INSERT INTO name_token_outputs (
                    txid, vout, value_sat, script_pubkey, derivation_index,
                    block_height, block_hash, blockindex, spent_block_height, spent_block_hash, evicted_at
                ) VALUES (?1, 0, 720, X'00', 0, NULL, NULL, NULL, NULL, NULL, NULL)",
                params![Txid::from_byte_array([0x33; 32]).to_string()],
            )
            .unwrap();
        }

        let err = repo.load().unwrap_err();
        assert!(matches!(err, WalletRepositoryError::CorruptedState(_)));
    }

    #[test]
    fn rejects_legacy_dns_nostr_token_outputs_table_without_mutating_file() {
        let dir = TempDir::new("legacy_table_name");
        fs::create_dir_all(dir.path()).unwrap();
        let db_path = dir.path().join("wallet.sqlite");
        {
            let mut conn = Connection::open(&db_path).unwrap();
            let tx = conn.transaction().unwrap();
            SqliteNameTokenWalletRepository::init_tables_raw(&tx).unwrap();
            tx.execute(
                "ALTER TABLE name_token_outputs RENAME TO dns_nostr_token_outputs",
                [],
            )
            .unwrap();
            let mnemonic = sample_mnemonic();
            let wallet = DnsNostrWallet::new(&mnemonic, Network::Regtest).unwrap();
            tx.execute(
                "INSERT INTO dns_nostr_wallet (id, mnemonic, next_token_derivation_index) VALUES (0, ?1, 0)",
                params![mnemonic.to_string()],
            )
            .unwrap();
            wallet.staged().unwrap().persist_to_sqlite(&tx).unwrap();
            tx.commit().unwrap();
        }
        let before = fs::read(&db_path).unwrap();
        let repo = SqliteNameTokenWalletRepository::open(db_path);
        assert!(matches!(
            repo.load().unwrap_err(),
            WalletRepositoryError::CorruptedState(_)
        ));
        let after = fs::read(dir.path().join("wallet.sqlite")).unwrap();
        assert_eq!(before, after);
    }
}
