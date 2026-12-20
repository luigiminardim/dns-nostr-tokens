use crate::label::Label;
use crate::name_token::NameToken;
use crate::name_token_repository::{NameTokenRepository, NameTokenRepositoryError};
use bdk_chain::BlockId;
use bitcoin::{BlockHash, OutPoint};
use std::sync::{Mutex, MutexGuard};

#[derive(Default)]
pub struct InMemoryNameTokenRepository {
    state: Mutex<InMemoryState>,
}

#[derive(Default)]
struct InMemoryState {
    chain: Vec<BlockId>,
    name_tokens: Vec<NameToken>,
}

impl InMemoryNameTokenRepository {
    fn lock_state(&self) -> Result<MutexGuard<'_, InMemoryState>, NameTokenRepositoryError> {
        self.state
            .lock()
            .map_err(|_| NameTokenRepositoryError::CorruptedState("repository mutex poisoned".to_string()))
    }
}

impl NameTokenRepository for InMemoryNameTokenRepository {
    fn get_name_token_by_outpoint(
        &self,
        outpoint: OutPoint,
    ) -> Result<Option<NameToken>, NameTokenRepositoryError> {
        let state = self.lock_state()?;
        Ok(state
            .name_tokens
            .iter()
            .find(|name_token| name_token.last_outpoint() == outpoint)
            .cloned())
    }

    fn get_name_tokens_by_label(
        &self,
        label: &Label,
    ) -> Result<Vec<NameToken>, NameTokenRepositoryError> {
        let state = self.lock_state()?;
        Ok(state
            .name_tokens
            .iter()
            .filter(|nt| nt.label() == label)
            .cloned()
            .collect())
    }

    fn save_block_updates(
        &self,
        block_hash: BlockHash,
        height: u32,
        updated_name_tokens: &[NameToken],
    ) -> Result<(), NameTokenRepositoryError> {
        let mut state = self.lock_state()?;
        for updated in updated_name_tokens {
            let outpoint = updated.first_position().outpoint();
            if let Some(pos) = state
                .name_tokens
                .iter()
                .position(|nt| nt.first_position().outpoint() == outpoint)
            {
                state.name_tokens[pos] = updated.clone();
            } else {
                state.name_tokens.push(updated.clone());
            }
        }
        state.chain.push(BlockId { height, hash: block_hash });
        Ok(())
    }

    fn get_name_tokens_by_block(
        &self,
        block_id: BlockId,
    ) -> Result<Vec<NameToken>, NameTokenRepositoryError> {
        let state = self.lock_state()?;
        Ok(state
            .name_tokens
            .iter()
            .filter(|nt| nt.last_position().block_id() == block_id)
            .cloned()
            .collect())
    }

    fn undo_block_updates(
        &self,
        block_id: BlockId,
        updated_name_tokens: &[NameToken],
    ) -> Result<(), NameTokenRepositoryError> {
        let mut state = self.lock_state()?;

        state.chain.retain(|&id| id != block_id);
        state.name_tokens.retain(|nt| nt.last_position().block_id() != block_id);

        for updated in updated_name_tokens {
            let outpoint = updated.first_position().outpoint();
            if let Some(pos) = state
                .name_tokens
                .iter()
                .position(|nt| nt.first_position().outpoint() == outpoint)
            {
                state.name_tokens[pos] = updated.clone();
            } else {
                state.name_tokens.push(updated.clone());
            }
        }
        Ok(())
    }

    fn get_chain(&self) -> Result<Vec<BlockId>, NameTokenRepositoryError> {
        let state = self.lock_state()?;
        Ok(state.chain.clone())
    }
}
