use crate::{
    label::Label,
    name_token::NameToken,
    name_token_repository::{NameTokenRepository, NameTokenRepositoryError},
    position::Position,
};
use bdk_chain::{local_chain::LocalChain, BlockId, CheckPoint};
use bitcoin::{Block, BlockHash, OutPoint, Transaction, TxIn, TxOut};
use std::{
    collections::{BTreeMap, HashMap},
    fmt,
    sync::Mutex,
};

/// Name-Tokens changed earlier in the block being applied, keyed by their first outpoint.
type PendingBlockUpdates = HashMap<OutPoint, NameToken>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NameTokenServiceError {
    MissingGenesis,
    Repository(NameTokenRepositoryError),
    ChainUpdate(String),
}

impl From<NameTokenRepositoryError> for NameTokenServiceError {
    fn from(err: NameTokenRepositoryError) -> Self {
        Self::Repository(err)
    }
}

impl fmt::Display for NameTokenServiceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingGenesis => write!(
                formatter,
                "persisted chain checkpoints are missing height 0 (genesis)"
            ),
            Self::Repository(err) => write!(formatter, "{err}"),
            Self::ChainUpdate(msg) => write!(formatter, "chain update failed: {msg}"),
        }
    }
}

impl std::error::Error for NameTokenServiceError {}

pub struct NameTokenService {
    repository: Box<dyn NameTokenRepository>,
    chain: Mutex<Option<LocalChain>>,
}

impl NameTokenService {
    pub fn new(repository: Box<dyn NameTokenRepository>) -> Result<Self, NameTokenServiceError> {
        let chain_points = repository.get_chain()?;
        let chain = if chain_points.is_empty() {
            None
        } else {
            let tree: BTreeMap<u32, BlockHash> = chain_points
                .into_iter()
                .map(|point| (point.height, point.hash))
                .collect();
            let loaded_chain = LocalChain::from_blocks(tree)
                .map_err(|_| NameTokenServiceError::MissingGenesis)?;
            Some(loaded_chain)
        };
        Ok(Self {
            repository,
            chain: Mutex::new(chain),
        })
    }

    /// Applies the Name-Token changes of `block`, handling chain reorganizations if necessary.
    pub fn apply_block_connected_to(
        &self,
        block: &Block,
        height: u32,
        connected_to: BlockId,
    ) -> Result<(), NameTokenServiceError> {
        let mut blocks_to_disconnect = Vec::new();
        {
            let mut chain_opt = self.chain.lock().unwrap();
            if let Some(chain) = chain_opt.as_mut() {
                let current_tip = chain.tip().block_id();
                if current_tip != connected_to {
                    blocks_to_disconnect = chain
                        .iter_checkpoints()
                        .take_while(|cp| cp.height() > connected_to.height)
                        .map(|cp| cp.block_id())
                        .collect();
                }
            }
        }

        for block_id in blocks_to_disconnect {
            let mut affected_tokens = self.repository.get_name_tokens_by_block(block_id)?;
            for token in &mut affected_tokens {
                token.undo_block_events(block_id);
            }
            let updated_tokens: Vec<_> = affected_tokens
                .into_iter()
                .filter(|t| t.has_minted())
                .collect();
            self.repository
                .undo_block_updates(block_id, &updated_tokens)?;
        }

        {
            let mut chain_opt = self.chain.lock().unwrap();
            if let Some(chain) = chain_opt.as_mut() {
                if let Some(cp) = chain.get(connected_to.height + 1) {
                    chain
                        .disconnect_from(cp.block_id())
                        .map_err(|e| NameTokenServiceError::ChainUpdate(e.to_string()))?;
                }
            }
        }

        let block_hash = block.block_hash();
        let block_id = BlockId {
            height,
            hash: block_hash,
        };
        let mut pending_block_updates = PendingBlockUpdates::new();
        for (blockindex, transaction) in block.txdata.iter().enumerate() {
            self.apply_transaction(
                transaction,
                blockindex,
                block_id,
                &mut pending_block_updates,
            )?;
        }
        let updates: Vec<NameToken> = pending_block_updates.into_values().collect();

        let needs_genesis_checkpoint = {
            let chain_opt = self.chain.lock().unwrap();
            chain_opt.is_none() && height > 0 && connected_to.height == 0
        };
        if needs_genesis_checkpoint {
            self.repository
                .save_block_updates(connected_to.hash, 0, &[])?;
        }

        self.repository
            .save_block_updates(block_hash, height, &updates)?;

        {
            let mut chain_opt = self.chain.lock().unwrap();
            if chain_opt.is_none() && height == 0 {
                let (new_chain, _) = LocalChain::from_genesis_hash(block_hash);
                *chain_opt = Some(new_chain);
            } else if chain_opt.is_none() && height > 0 && connected_to.height == 0 {
                let mut blocks = BTreeMap::new();
                blocks.insert(0, connected_to.hash);
                blocks.insert(height, block_hash);
                let new_chain = LocalChain::from_blocks(blocks)
                    .map_err(|e| NameTokenServiceError::ChainUpdate(e.to_string()))?;
                *chain_opt = Some(new_chain);
            } else if let Some(chain) = chain_opt.as_mut() {
                chain
                    .insert_block(block_id)
                    .map_err(|e| NameTokenServiceError::ChainUpdate(e.to_string()))?;
            }
        }
        Ok(())
    }

    /// Returns the Valid Name-Token of `label` according to the First Confirmed Rule.
    pub fn get_name_token(
        &self,
        label_bytes: &[u8],
    ) -> Result<Option<NameToken>, NameTokenServiceError> {
        let Ok(label) = Label::try_from(label_bytes) else {
            return Ok(None);
        };
        let name_tokens_with_label = self.get_name_tokens(&label)?;
        Ok(NameToken::select_root_token(&label, &name_tokens_with_label).cloned())
    }

    /// Returns all indexed Name-Tokens (root, non-root, updated, revoked) for `label`.
    pub fn get_name_tokens(&self, label: &Label) -> Result<Vec<NameToken>, NameTokenServiceError> {
        Ok(self.repository.get_name_tokens_by_label(label)?)
    }

    pub fn tip(&self) -> Option<CheckPoint> {
        let chain_opt = self.chain.lock().unwrap();
        chain_opt.as_ref().map(|chain| chain.tip())
    }

    pub fn genesis_hash(&self) -> Option<BlockHash> {
        let chain_opt = self.chain.lock().unwrap();
        chain_opt
            .as_ref()
            .and_then(|chain| chain.get(0).map(|checkpoint| checkpoint.hash()))
    }

    fn apply_transaction(
        &self,
        transaction: &Transaction,
        blockindex: usize,
        block_id: BlockId,
        pending_block_updates: &mut PendingBlockUpdates,
    ) -> Result<(), NameTokenServiceError> {
        let num_positional_correlations =
            usize::max(transaction.input.len(), transaction.output.len());
        for same_index in 0..num_positional_correlations {
            let position = Position::new(
                block_id,
                blockindex,
                OutPoint {
                    txid: transaction.compute_txid(),
                    vout: same_index as u32,
                },
            );
            self.apply_same_index_chain(
                transaction.input.get(same_index),
                transaction.output.get(same_index),
                position,
                pending_block_updates,
            )?;
        }
        Ok(())
    }

    fn apply_same_index_chain(
        &self,
        txin: Option<&TxIn>,
        txout: Option<&TxOut>,
        position: Position,
        pending_block_updates: &mut PendingBlockUpdates,
    ) -> Result<(), NameTokenServiceError> {
        let input_name_token = match txin {
            None => None,
            Some(txin) => {
                self.find_name_token_by_outpoint(txin.previous_output, pending_block_updates)?
            }
        };
        let updated_name_tokens =
            NameToken::process_same_index_chain(input_name_token.as_ref(), txout, &position);
        for updated_name_token in updated_name_tokens {
            let first_outpoint = updated_name_token.first_position().outpoint();
            pending_block_updates.insert(first_outpoint, updated_name_token);
        }
        Ok(())
    }

    fn find_name_token_by_outpoint(
        &self,
        outpoint: OutPoint,
        pending_block_updates: &PendingBlockUpdates,
    ) -> Result<Option<NameToken>, NameTokenServiceError> {
        match pending_block_updates
            .values()
            .find(|nt| nt.last_outpoint() == outpoint)
        {
            Some(name_token) => Ok(Some(name_token.clone())),
            None => Ok(self.repository.get_name_token_by_outpoint(outpoint)?),
        }
    }
}

#[cfg(test)]
mod test_name_token_service {
    use super::*;
    use crate::{
        inscription::{Inscription, InscriptionSection},
        position::Position,
        script_push::ScriptPush,
    };
    use bitcoin::{
        absolute::LockTime,
        block,
        hashes::Hash,
        transaction, Amount, BlockHash, CompactTarget, OutPoint, PubkeyHash, ScriptBuf, Sequence,
        Transaction, TxIn, TxMerkleNode, TxOut, Txid, Witness,
    };



    fn new_service() -> NameTokenService {
        NameTokenService::new(Box::new(crate::InMemoryNameTokenRepository::default()))
            
            .unwrap()
    }

    struct SharedRepository(std::sync::Arc<crate::InMemoryNameTokenRepository>);

    impl NameTokenRepository for SharedRepository {
        fn get_name_token_by_outpoint(&self, outpoint: OutPoint) -> Result<Option<NameToken>, NameTokenRepositoryError> {
            self.0.get_name_token_by_outpoint(outpoint)
        }

        fn get_name_tokens_by_label(&self, label: &Label) -> Result<Vec<NameToken>, NameTokenRepositoryError> {
            self.0.get_name_tokens_by_label(label)
        }

        fn save_block_updates(
            &self,
            block_hash: BlockHash,
            height: u32,
            updated_name_tokens: &[NameToken],
        ) -> Result<(), NameTokenRepositoryError> {
            self.0
                .save_block_updates(block_hash, height, updated_name_tokens)
                
        }

        fn get_name_tokens_by_block(&self, block_id: BlockId) -> Result<Vec<NameToken>, NameTokenRepositoryError> {
            self.0.get_name_tokens_by_block(block_id)
        }

        fn undo_block_updates(&self, block_id: BlockId, updated_name_tokens: &[NameToken]) -> Result<(), NameTokenRepositoryError> {
            self.0
                .undo_block_updates(block_id, updated_name_tokens)
                
        }

        fn get_chain(&self) -> Result<Vec<BlockId>, NameTokenRepositoryError> {
            self.0.get_chain()
        }
    }

    fn inscription_script(label: &[u8]) -> ScriptBuf {
        let inscription = Inscription {
            label: Label::try_from(label).unwrap(),
            sections: vec![InscriptionSection::new(
                ScriptPush::try_from(b"protocol".as_slice()).unwrap(),
                vec![ScriptPush::try_from(b"argument".as_slice()).unwrap()],
            )],
        };
        let locking_script = ScriptBuf::new_p2pkh(&PubkeyHash::all_zeros());
        inscription.to_script_pubkey(&locking_script).unwrap()
    }

    fn inscribed_output(label: &[u8]) -> TxOut {
        TxOut {
            value: Amount::from_sat(546),
            script_pubkey: inscription_script(label),
        }
    }

    fn plain_output() -> TxOut {
        TxOut {
            value: Amount::from_sat(546),
            script_pubkey: ScriptBuf::new(),
        }
    }

    fn funding_outpoint(seed: u8) -> OutPoint {
        OutPoint {
            txid: Txid::from_byte_array([seed; 32]),
            vout: 0,
        }
    }

    fn transaction(spent_outpoints: Vec<OutPoint>, outputs: Vec<TxOut>) -> Transaction {
        Transaction {
            version: transaction::Version::ONE,
            lock_time: LockTime::ZERO,
            input: spent_outpoints
                .into_iter()
                .map(|previous_output| TxIn {
                    previous_output,
                    script_sig: ScriptBuf::new(),
                    sequence: Sequence::MAX,
                    witness: Witness::new(),
                })
                .collect(),
            output: outputs,
        }
    }

    fn block(transactions: Vec<Transaction>, hash: u8) -> Block {
        Block {
            header: block::Header {
                version: block::Version::ONE,
                prev_blockhash: BlockHash::all_zeros(),
                merkle_root: TxMerkleNode::all_zeros(),
                time: 0,
                bits: CompactTarget::from_consensus(0),
                nonce: hash as u32,
            },
            txdata: transactions,
        }
    }

    fn position(
        blockheight: u32,
        blockhash: BlockHash,
        blockindex: usize,
        vout: u32,
        transaction: &Transaction,
    ) -> Position {
        Position::new(
            BlockId { height: blockheight, hash: blockhash },
            blockindex,
            OutPoint { txid: transaction.compute_txid(), vout },
        )
    }

    fn label() -> Vec<u8> {
        b"label".to_vec()
    }

    #[test]
    fn should_create_name_token_when_output_is_inscribed() {
        let service = new_service();
        let creation = transaction(vec![funding_outpoint(1)], vec![inscribed_output(b"label")]);
        let b10 = block(vec![creation.clone()], 10);

        service
            .apply_block_connected_to(
                &b10,
                10,
                BlockId {
                    height: 9,
                    hash: BlockHash::all_zeros(),
                },
            )
            .unwrap();

        let name_token = service.get_name_token(&label()).unwrap().unwrap();
        assert_eq!(name_token.first_position(), &position(10, b10.block_hash(), 0, 0, &creation));
        assert_eq!(name_token.last_position(), &position(10, b10.block_hash(), 0, 0, &creation));
    }

    #[test]
    fn should_not_create_name_token_when_output_is_not_inscribed() {
        let service = new_service();
        let payment = transaction(vec![funding_outpoint(1)], vec![plain_output()]);
        let b10 = block(vec![payment], 10);

        service
            .apply_block_connected_to(
                &b10,
                10,
                BlockId {
                    height: 9,
                    hash: BlockHash::all_zeros(),
                },
            )
            .unwrap();

        assert_eq!(service.get_name_token(&label()), Ok(None));
    }

    #[test]
    fn should_advance_next_block_height_after_applying_a_block() {
        let service = new_service();
        assert_eq!(service.tip(), None);
        let b10 = block(vec![], 10);

        service
            .apply_block_connected_to(
                &b10,
                0,
                BlockId {
                    height: 0,
                    hash: BlockHash::all_zeros(),
                },
            )
            .unwrap();

        assert_eq!(service.tip().unwrap().height(), 0);
    }

    #[test]
    fn should_update_name_token_when_spent_and_reinscribed_with_same_label() {
        let service = new_service();
        let creation = transaction(vec![funding_outpoint(1)], vec![inscribed_output(b"label")]);
        let b10 = block(vec![creation.clone()], 10);
        service
            .apply_block_connected_to(
                &b10,
                0,
                BlockId {
                    height: 0,
                    hash: BlockHash::all_zeros(),
                },
            )
            .unwrap();
        let update = transaction(
            vec![OutPoint {
                txid: creation.compute_txid(),
                vout: 0,
            }],
            vec![inscribed_output(b"label")],
        );
        let b11 = block(vec![update.clone()], 11);

        service
            .apply_block_connected_to(&b11, 1, service.tip().unwrap().block_id())
            .unwrap();

        let name_token = service.get_name_token(&label()).unwrap().unwrap();
        assert_eq!(name_token.first_position(), &position(0, b10.block_hash(), 0, 0, &creation));
        assert_eq!(name_token.last_position(), &position(1, b11.block_hash(), 0, 0, &update));
    }

    #[test]
    fn should_revoke_old_label_and_create_new_one_when_reinscribed_with_other_label() {
        let service = new_service();
        let creation = transaction(vec![funding_outpoint(1)], vec![inscribed_output(b"label")]);
        let b10 = block(vec![creation.clone()], 10);
        service
            .apply_block_connected_to(
                &b10,
                0,
                BlockId {
                    height: 0,
                    hash: BlockHash::all_zeros(),
                },
            )
            .unwrap();
        let relabel = transaction(
            vec![OutPoint {
                txid: creation.compute_txid(),
                vout: 0,
            }],
            vec![inscribed_output(b"other")],
        );
        let b11 = block(vec![relabel.clone()], 11);

        service
            .apply_block_connected_to(&b11, 1, service.tip().unwrap().block_id())
            .unwrap();

        assert_eq!(service.get_name_token(&label()), Ok(None));
        let other = service.get_name_token(b"other").unwrap();
        assert_eq!(other.unwrap().first_position(), &position(1, b11.block_hash(), 0, 0, &relabel));
    }

    #[test]
    fn should_select_earliest_inscription_when_labels_conflict() {
        let service = new_service();
        let first = transaction(vec![funding_outpoint(1)], vec![inscribed_output(b"label")]);
        let second = transaction(vec![funding_outpoint(2)], vec![inscribed_output(b"label")]);
        let b10 = block(vec![first.clone(), second], 10);

        service
            .apply_block_connected_to(
                &b10,
                10,
                BlockId {
                    height: 9,
                    hash: BlockHash::all_zeros(),
                },
            )
            .unwrap();

        let name_token = service.get_name_token(&label()).unwrap().unwrap();
        assert_eq!(name_token.first_position(), &position(10, b10.block_hash(), 0, 0, &first));
    }

    #[test]
    fn should_undo_block_events_on_reorg() {
        let service = new_service();
        let creation = transaction(vec![funding_outpoint(1)], vec![inscribed_output(b"label")]);
        let b10 = block(vec![creation.clone()], 10);
        service
            .apply_block_connected_to(
                &b10,
                0,
                BlockId {
                    height: 0,
                    hash: BlockHash::all_zeros(),
                },
            )
            .unwrap();

        let name_token = service.get_name_token(&label()).unwrap().unwrap();
        assert_eq!(name_token.first_position(), &position(0, b10.block_hash(), 0, 0, &creation));

        // Emulate reorg where block 1 replaces block 1
        let alt_creation = transaction(vec![funding_outpoint(2)], vec![inscribed_output(b"alt")]);

        let service2 = new_service();
        let b1 = block(vec![creation.clone()], 1);
        service2
            .apply_block_connected_to(
                &b1,
                0,
                BlockId {
                    height: 0,
                    hash: BlockHash::all_zeros(),
                },
            )
            .unwrap();
        let b2 = block(vec![alt_creation.clone()], 2);
        service2
            .apply_block_connected_to(&b2, 1, service2.tip().unwrap().block_id())
            .unwrap();

        // Reorg b2 out by submitting b2_alt connected to b1
        let update_tx = transaction(
            vec![OutPoint {
                txid: b1.txdata[0].compute_txid(),
                vout: 0,
            }],
            vec![inscribed_output(b"label")],
        );
        let b2_alt = block(vec![update_tx.clone()], 3);
        service2
            .apply_block_connected_to(
                &b2_alt,
                1,
                service2.tip().unwrap().prev().unwrap().block_id(),
            )
            .unwrap();

        // "alt" label should no longer exist
        assert_eq!(service2.get_name_token(b"alt"), Ok(None));

        // "label" should have been updated by b2_alt
        let name_token = service2.get_name_token(&label()).unwrap().unwrap();
        // first position is 0, last position is 1
        assert_eq!(
            name_token.last_position(),
            &position(1, b2_alt.block_hash(), 0, 0, &b2_alt.txdata[0])
        );
    }

    #[test]
    fn should_revoke_name_token_when_spent_without_reinscription() {
        let service = new_service();
        let creation = transaction(vec![funding_outpoint(1)], vec![inscribed_output(b"label")]);
        let b10 = block(vec![creation.clone()], 10);
        service
            .apply_block_connected_to(
                &b10,
                0,
                BlockId {
                    height: 0,
                    hash: BlockHash::all_zeros(),
                },
            )
            .unwrap();

        let payment = transaction(
            vec![OutPoint {
                txid: creation.compute_txid(),
                vout: 0,
            }],
            vec![plain_output()],
        );
        let b11 = block(vec![payment.clone()], 11);

        service
            .apply_block_connected_to(&b11, 1, service.tip().unwrap().block_id())
            .unwrap();

        let name_token = service.get_name_token(&label());
        assert_eq!(name_token, Ok(None));
    }

    #[test]
    fn should_initialize_chain_and_persist_genesis_when_first_block_connects_to_height_zero() {
        let shared = std::sync::Arc::new(crate::InMemoryNameTokenRepository::default());
        let service = NameTokenService::new(Box::new(SharedRepository(shared.clone())))
            
            .unwrap();
        let genesis_hash = BlockHash::from_byte_array([7; 32]);
        let b1 = block(vec![], 1);

        service
            .apply_block_connected_to(
                &b1,
                1,
                BlockId {
                    height: 0,
                    hash: genesis_hash,
                },
            )
            .unwrap();

        assert_eq!(
            service.tip().unwrap().block_id(),
            BlockId {
                height: 1,
                hash: b1.block_hash(),
            }
        );
        assert_eq!(service.genesis_hash(), Some(genesis_hash));
        assert_eq!(
            shared.get_chain(),
            Ok(vec![
                BlockId {
                    height: 0,
                    hash: genesis_hash,
                },
                BlockId {
                    height: 1,
                    hash: b1.block_hash(),
                },
            ])
        );
    }

    #[test]
    fn should_reload_tip_and_genesis_hash_from_persisted_checkpoints() {
        let shared = std::sync::Arc::new(crate::InMemoryNameTokenRepository::default());
        let first_service = NameTokenService::new(Box::new(SharedRepository(shared.clone())))
            
            .unwrap();
        let genesis_hash = BlockHash::from_byte_array([9; 32]);
        let b1 = block(vec![], 1);

        first_service
            .apply_block_connected_to(
                &b1,
                1,
                BlockId {
                    height: 0,
                    hash: genesis_hash,
                },
            )
            .unwrap();

        let reloaded_service = NameTokenService::new(Box::new(SharedRepository(shared)))
            
            .unwrap();
        assert_eq!(
            reloaded_service.tip().unwrap().block_id(),
            BlockId {
                height: 1,
                hash: b1.block_hash(),
            }
        );
        assert_eq!(reloaded_service.genesis_hash(), Some(genesis_hash));
    }

    #[test]
    fn should_reject_persisted_chain_missing_genesis_checkpoint() {
        let repository = crate::InMemoryNameTokenRepository::default();
        repository
            .save_block_updates(BlockHash::from_byte_array([3; 32]), 1, &[])
            .unwrap();

        let result = NameTokenService::new(Box::new(repository));
        assert!(matches!(result, Err(NameTokenServiceError::MissingGenesis)));
    }

    #[test]
    fn should_preserve_mint_update_revoke_lifecycle_from_empty_service() {
        let service = new_service();
        let genesis_hash = BlockHash::from_byte_array([5; 32]);

        let mint_tx = transaction(vec![funding_outpoint(1)], vec![inscribed_output(b"label")]);
        let b1 = block(vec![mint_tx.clone()], 1);
        service
            .apply_block_connected_to(
                &b1,
                1,
                BlockId {
                    height: 0,
                    hash: genesis_hash,
                },
            )
            .unwrap();

        let minted = service.get_name_token(&label()).unwrap().unwrap();
        assert_eq!(
            minted.last_position(),
            &position(1, b1.block_hash(), 0, 0, &mint_tx)
        );

        let update_tx = transaction(
            vec![OutPoint {
                txid: mint_tx.compute_txid(),
                vout: 0,
            }],
            vec![inscribed_output(b"label")],
        );
        let b2 = block(vec![update_tx.clone()], 2);
        service
            .apply_block_connected_to(&b2, 2, service.tip().unwrap().block_id())
            .unwrap();

        let updated = service.get_name_token(&label()).unwrap().unwrap();
        assert_eq!(
            updated.first_position(),
            &position(1, b1.block_hash(), 0, 0, &mint_tx)
        );
        assert_eq!(
            updated.last_position(),
            &position(2, b2.block_hash(), 0, 0, &update_tx)
        );

        let revoke_tx = transaction(
            vec![OutPoint {
                txid: update_tx.compute_txid(),
                vout: 0,
            }],
            vec![plain_output()],
        );
        let b3 = block(vec![revoke_tx], 3);
        service
            .apply_block_connected_to(&b3, 3, service.tip().unwrap().block_id())
            .unwrap();

        assert_eq!(service.get_name_token(&label()), Ok(None));
        assert_eq!(service.tip().unwrap().height(), 3);
        assert_eq!(service.genesis_hash(), Some(genesis_hash));
    }

    #[test]
    fn should_return_none_when_looking_up_label_exceeding_520_bytes() {
        let service = new_service();
        let oversized = vec![b'a'; 521];
        assert_eq!(service.get_name_token(&oversized), Ok(None));
    }

    #[test]
    fn should_return_empty_vec_when_no_tokens_exist_for_label() {
        let service = new_service();
        let label = Label::try_from(b"missing".as_slice()).unwrap();
        assert_eq!(service.get_name_tokens(&label), Ok(vec![]));
    }

    #[test]
    fn should_return_all_competing_tokens_including_root_non_root_updated_and_revoked() {
        let service = new_service();
        let label = Label::try_from(b"label".as_slice()).unwrap();
        let first_mint = transaction(vec![funding_outpoint(1)], vec![inscribed_output(b"label")]);
        let second_mint = transaction(vec![funding_outpoint(2)], vec![inscribed_output(b"label")]);
        let third_mint = transaction(vec![funding_outpoint(3)], vec![inscribed_output(b"label")]);
        let b1 = block(
            vec![first_mint.clone(), second_mint.clone(), third_mint.clone()],
            1,
        );
        service
            .apply_block_connected_to(
                &b1,
                1,
                BlockId {
                    height: 0,
                    hash: BlockHash::from_byte_array([1; 32]),
                },
            )
            .unwrap();

        let update_second = transaction(
            vec![OutPoint {
                txid: second_mint.compute_txid(),
                vout: 0,
            }],
            vec![inscribed_output(b"label")],
        );
        let revoke_third = transaction(
            vec![OutPoint {
                txid: third_mint.compute_txid(),
                vout: 0,
            }],
            vec![plain_output()],
        );
        let b2 = block(vec![update_second.clone(), revoke_third], 2);
        service
            .apply_block_connected_to(&b2, 2, service.tip().unwrap().block_id())
            .unwrap();

        let tokens = service.get_name_tokens(&label).unwrap();
        assert_eq!(tokens.len(), 3);
        assert!(tokens.iter().any(|t| {
            t.first_position().txid() == first_mint.compute_txid() && !t.is_revoked()
        }));
        assert!(tokens.iter().any(|t| {
            t.first_position().txid() == second_mint.compute_txid()
                && t.last_position().txid() == update_second.compute_txid()
                && !t.is_revoked()
        }));
        assert!(tokens.iter().any(|t| {
            t.first_position().txid() == third_mint.compute_txid() && t.is_revoked()
        }));
    }

    struct FailingRepository;

    impl NameTokenRepository for FailingRepository {
        fn get_name_token_by_outpoint(
            &self,
            _outpoint: OutPoint,
        ) -> Result<Option<NameToken>, NameTokenRepositoryError> {
            Err(NameTokenRepositoryError::Storage("read failed".to_string()))
        }

        fn get_name_tokens_by_label(
            &self,
            _label: &Label,
        ) -> Result<Vec<NameToken>, NameTokenRepositoryError> {
            Err(NameTokenRepositoryError::Storage("label failed".to_string()))
        }

        fn save_block_updates(
            &self,
            _block_hash: BlockHash,
            _height: u32,
            _updated_name_tokens: &[NameToken],
        ) -> Result<(), NameTokenRepositoryError> {
            Err(NameTokenRepositoryError::Storage("save failed".to_string()))
        }

        fn get_name_tokens_by_block(
            &self,
            _block_id: BlockId,
        ) -> Result<Vec<NameToken>, NameTokenRepositoryError> {
            Err(NameTokenRepositoryError::Storage("block failed".to_string()))
        }

        fn undo_block_updates(
            &self,
            _block_id: BlockId,
            _updated_name_tokens: &[NameToken],
        ) -> Result<(), NameTokenRepositoryError> {
            Err(NameTokenRepositoryError::Storage("undo failed".to_string()))
        }

        fn get_chain(&self) -> Result<Vec<BlockId>, NameTokenRepositoryError> {
            Ok(Vec::new())
        }
    }

    #[test]
    fn should_propagate_repository_errors_from_service_methods() {
        let service = NameTokenService::new(Box::new(FailingRepository)).unwrap();
        assert_eq!(
            service.get_name_token(&label()),
            Err(NameTokenServiceError::Repository(
                NameTokenRepositoryError::Storage("label failed".to_string())
            ))
        );
        let typed_label = Label::try_from(label().as_slice()).unwrap();
        assert_eq!(
            service.get_name_tokens(&typed_label),
            Err(NameTokenServiceError::Repository(
                NameTokenRepositoryError::Storage("label failed".to_string())
            ))
        );

        let b0 = block(vec![transaction(vec![], vec![plain_output()])], 0);
        let err = service
            .apply_block_connected_to(
                &b0,
                0,
                BlockId {
                    height: 0,
                    hash: b0.block_hash(),
                },
            )
            .unwrap_err();
        assert_eq!(
            err,
            NameTokenServiceError::Repository(NameTokenRepositoryError::Storage(
                "save failed".to_string()
            ))
        );
    }

    #[test]
    fn should_propagate_chain_update_error_when_inserting_disconnected_block() {
        let service = new_service();
        let b0 = block(vec![transaction(vec![], vec![plain_output()])], 0);
        service
            .apply_block_connected_to(
                &b0,
                0,
                BlockId {
                    height: 0,
                    hash: b0.block_hash(),
                },
            )
            .unwrap();

        let b2 = block(vec![transaction(vec![], vec![plain_output()])], 2);
        // Connecting height 2 to height 0 without height 1 fails LocalChain::insert_block
        // or connecting height 0 again with a different hash fails.
        let err = service
            .apply_block_connected_to(
                &b2,
                0,
                BlockId {
                    height: 0,
                    hash: b0.block_hash(),
                },
            )
            .unwrap_err();
        assert!(matches!(err, NameTokenServiceError::ChainUpdate(_)));
    }
}
