use crate::{label::Label, name_token::NameToken};
use bdk_chain::BlockId;
use bitcoin::{BlockHash, OutPoint};
use std::fmt;

/// Error returned by [`NameTokenRepository`] implementations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NameTokenRepositoryError {
    CorruptedState(String),
    Storage(String),
}

impl fmt::Display for NameTokenRepositoryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NameTokenRepositoryError::CorruptedState(msg) => {
                write!(f, "NameTokenRepository corrupted state: {msg}")
            }
            NameTokenRepositoryError::Storage(msg) => {
                write!(f, "NameTokenRepository storage error: {msg}")
            }
        }
    }
}

impl std::error::Error for NameTokenRepositoryError {}

/// Port through which the domain reads and persists Name-Tokens.
/// Implemented by the outer layers (e.g. a SQLite adapter).
pub trait NameTokenRepository: Send + Sync {
    fn get_name_token_by_outpoint(
        &self,
        outpoint: OutPoint,
    ) -> Result<Option<NameToken>, NameTokenRepositoryError>;

    fn get_name_tokens_by_label(
        &self,
        label: &Label,
    ) -> Result<Vec<NameToken>, NameTokenRepositoryError>;

    /// Atomically stores the updated Name-Tokens of a block and adds it to the chain checkpoints.
    fn save_block_updates(
        &self,
        block_hash: BlockHash,
        height: u32,
        updated_name_tokens: &[NameToken],
    ) -> Result<(), NameTokenRepositoryError>;

    /// Retrieves all Name-Tokens whose last event occurred in `block_id`.
    fn get_name_tokens_by_block(
        &self,
        block_id: BlockId,
    ) -> Result<Vec<NameToken>, NameTokenRepositoryError>;

    /// Atomically un-applies a block's updates by replacing them with `updated_name_tokens` and removes the block from chain checkpoints.
    fn undo_block_updates(
        &self,
        block_id: BlockId,
        updated_name_tokens: &[NameToken],
    ) -> Result<(), NameTokenRepositoryError>;

    /// Retrieves the list of chain checkpoints, ordered by height ascending.
    fn get_chain(&self) -> Result<Vec<BlockId>, NameTokenRepositoryError>;
}
