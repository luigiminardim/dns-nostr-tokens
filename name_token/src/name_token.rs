use crate::inscription::Inscription;
use crate::label::Label;
use crate::position::Position;
use crate::script_push::ScriptPush;
use bdk_chain::BlockId;
use bitcoin::{OutPoint, Transaction, TxOut};
use std::cmp::Ordering;
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum NameTokenEvent {
    Minted {
        position: Position,
        inscription: Inscription,
    },
    Updated {
        position: Position,
        inscription: Inscription,
    },
    Revoked {
        position: Position,
    },
}

impl NameTokenEvent {
    pub fn position(&self) -> &Position {
        match self {
            Self::Minted { position, .. } => position,
            Self::Updated { position, .. } => position,
            Self::Revoked { position } => position,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NameToken {
    label: Label,
    events: Vec<NameTokenEvent>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateNameTokenError {
    /// The new inscription has a different label than the last inscription.
    LabelMismatch,

    /// The NameToken is already revoked.
    Revoked,

    /// The new inscription has an older metadata than the last inscription.
    StaleInscription,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MintTransactionError {
    MissingInputs,
    PrevoutCountMismatch { expected: usize, actual: usize },
    InscribedInput { index: usize },
    MissingTokenOutput,
    MissingTokenInscription,
    InscriptionMismatch,
    UnexpectedInscribedOutput { index: usize },
}

impl fmt::Display for MintTransactionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingInputs => write!(formatter, "mint transaction has no inputs"),
            Self::PrevoutCountMismatch { expected, actual } => write!(
                formatter,
                "spent prevout count mismatch: expected {expected}, got {actual}"
            ),
            Self::InscribedInput { index } => write!(
                formatter,
                "mint transaction input {index} spends an inscribed output"
            ),
            Self::MissingTokenOutput => write!(formatter, "mint transaction has no outputs"),
            Self::MissingTokenInscription => {
                write!(formatter, "mint transaction output 0 carries no inscription")
            }
            Self::InscriptionMismatch => write!(
                formatter,
                "mint transaction output 0 inscription does not match expected inscription"
            ),
            Self::UnexpectedInscribedOutput { index } => write!(
                formatter,
                "mint transaction output {index} unexpectedly carries an inscription"
            ),
        }
    }
}

impl std::error::Error for MintTransactionError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateTransactionError {
    MissingInputs,
    PrevoutCountMismatch { expected: usize, actual: usize },
    UnexpectedSourceOutpoint { expected: OutPoint, actual: OutPoint },
    MissingSourceInscription,
    SourceLabelMismatch,
    UnexpectedInscribedInput { index: usize },
    MissingTokenOutput,
    MissingTokenInscription,
    InscriptionMismatch,
    UnexpectedInscribedOutput { index: usize },
}

impl fmt::Display for UpdateTransactionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingInputs => write!(formatter, "update transaction has no inputs"),
            Self::PrevoutCountMismatch { expected, actual } => write!(
                formatter,
                "spent prevout count mismatch: expected {expected}, got {actual}"
            ),
            Self::UnexpectedSourceOutpoint { expected, actual } => write!(
                formatter,
                "update transaction input 0 spends {actual}, expected {expected}"
            ),
            Self::MissingSourceInscription => {
                write!(formatter, "update transaction input 0 prevout carries no inscription")
            }
            Self::SourceLabelMismatch => write!(
                formatter,
                "update transaction input 0 prevout label does not match expected label"
            ),
            Self::UnexpectedInscribedInput { index } => write!(
                formatter,
                "update transaction input {index} unexpectedly spends an inscribed output"
            ),
            Self::MissingTokenOutput => write!(formatter, "update transaction has no outputs"),
            Self::MissingTokenInscription => {
                write!(formatter, "update transaction output 0 carries no inscription")
            }
            Self::InscriptionMismatch => write!(
                formatter,
                "update transaction output 0 inscription does not match expected inscription"
            ),
            Self::UnexpectedInscribedOutput { index } => write!(
                formatter,
                "update transaction output {index} unexpectedly carries an inscription"
            ),
        }
    }
}

impl std::error::Error for UpdateTransactionError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RevokeTransactionError {
    MissingInputs,
    PrevoutCountMismatch { expected: usize, actual: usize },
    UnexpectedSourceOutpoint { expected: OutPoint, actual: OutPoint },
    MissingSourceInscription,
    SourceLabelMismatch,
    UnexpectedInscribedInput { index: usize },
    MissingOutputs,
    UnexpectedInscribedOutput { index: usize },
}

impl fmt::Display for RevokeTransactionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingInputs => write!(formatter, "revoke transaction has no inputs"),
            Self::PrevoutCountMismatch { expected, actual } => write!(
                formatter,
                "spent prevout count mismatch: expected {expected}, got {actual}"
            ),
            Self::UnexpectedSourceOutpoint { expected, actual } => write!(
                formatter,
                "revoke transaction input 0 spends {actual}, expected {expected}"
            ),
            Self::MissingSourceInscription => {
                write!(formatter, "revoke transaction input 0 prevout carries no inscription")
            }
            Self::SourceLabelMismatch => write!(
                formatter,
                "revoke transaction input 0 prevout label does not match expected label"
            ),
            Self::UnexpectedInscribedInput { index } => write!(
                formatter,
                "revoke transaction input {index} unexpectedly spends an inscribed output"
            ),
            Self::MissingOutputs => write!(formatter, "revoke transaction has no outputs"),
            Self::UnexpectedInscribedOutput { index } => write!(
                formatter,
                "revoke transaction output {index} unexpectedly carries an inscription"
            ),
        }
    }
}

impl std::error::Error for RevokeTransactionError {}

impl NameToken {
    pub fn new(label: Label, events: Vec<NameTokenEvent>) -> NameToken {
        NameToken { label, events }
    }

    fn mint(position: Position, inscription: Inscription) -> NameToken {
        NameToken {
            label: inscription.label.clone(),
            events: vec![NameTokenEvent::Minted {
                position,
                inscription,
            }],
        }
    }

    pub fn label(&self) -> &Label {
        &self.label
    }

    pub fn events(&self) -> &[NameTokenEvent] {
        &self.events
    }

    pub fn first_position(&self) -> &Position {
        self.events.first().expect("NameToken has no events").position()
    }

    pub fn last_position(&self) -> &Position {
        self.events.last().expect("NameToken has no events").position()
    }

    pub fn inscription(&self) -> Option<&Inscription> {
        match self.events.last() {
            Some(NameTokenEvent::Minted { inscription, .. }) => Some(inscription),
            Some(NameTokenEvent::Updated { inscription, .. }) => Some(inscription),
            _ => None,
        }
    }

    pub fn is_revoked(&self) -> bool {
        matches!(self.events.last(), Some(NameTokenEvent::Revoked { .. }))
    }

    pub fn has_minted(&self) -> bool {
        !self.events.is_empty()
    }

    pub fn last_outpoint(&self) -> OutPoint {
        let pos = self.last_position();
        OutPoint {
            txid: pos.txid(),
            vout: pos.vout(),
        }
    }

    pub fn protocol_args(&self, protocol: &[u8]) -> Option<&[ScriptPush]> {
        self.inscription().and_then(|inscription| {
            inscription.sections.iter().find_map(|section| {
                if section.protocol == protocol {
                    Some(section.arguments.as_slice())
                } else {
                    None
                }
            })
        })
    }

    pub fn update(
        &self,
        inscription: Inscription,
        position: Position,
    ) -> Result<NameToken, UpdateNameTokenError> {
        if inscription.label != self.label {
            return Err(UpdateNameTokenError::LabelMismatch);
        }
        if self.is_revoked() {
            return Err(UpdateNameTokenError::Revoked);
        }
        if self.last_position().cmp(&position) != Ordering::Less {
            return Err(UpdateNameTokenError::StaleInscription);
        }
        let mut updated = self.clone();
        updated.events.push(NameTokenEvent::Updated {
            position,
            inscription,
        });
        Ok(updated)
    }

    pub fn revoke(&self, position: Position) -> NameToken {
        let mut revoked = self.clone();
        revoked.events.push(NameTokenEvent::Revoked { position });
        revoked
    }

    pub fn process_same_index_chain(
        input_name_token: Option<&NameToken>,
        output: Option<&TxOut>,
        position: &Position,
    ) -> Vec<NameToken> {
        let output_inscription = output.and_then(Inscription::from_txout);
        match (input_name_token, output_inscription) {
            (None, None) => vec![],
            (Some(input_name_token), None) => {
                let revoked_name_token = input_name_token.revoke(position.clone());
                vec![revoked_name_token]
            }
            (None, Some(output_inscription)) => {
                let minted_name_token = NameToken::mint(position.clone(), output_inscription);
                vec![minted_name_token]
            }
            (Some(input_name_token), Some(output_inscription)) => {
                match input_name_token.update(output_inscription.clone(), position.clone()) {
                    Ok(updated_name_token) => vec![updated_name_token],
                    Err(UpdateNameTokenError::LabelMismatch) => {
                        let revoked_name_token = input_name_token.revoke(position.clone());
                        let minted_name_token =
                            NameToken::mint(position.clone(), output_inscription);
                        vec![revoked_name_token, minted_name_token]
                    }
                    Err(UpdateNameTokenError::Revoked) => {
                        let minted_name_token =
                            NameToken::mint(position.clone(), output_inscription);
                        vec![minted_name_token]
                    }
                    Err(UpdateNameTokenError::StaleInscription) => {
                        vec![]
                    }
                }
            }
        }
    }

    pub fn verify_mint_transaction(
        expected: &Inscription,
        spent_prevouts: &[TxOut],
        tx: &Transaction,
    ) -> Result<(), MintTransactionError> {
        if tx.input.is_empty() {
            return Err(MintTransactionError::MissingInputs);
        }
        if spent_prevouts.len() != tx.input.len() {
            return Err(MintTransactionError::PrevoutCountMismatch {
                expected: tx.input.len(),
                actual: spent_prevouts.len(),
            });
        }
        for (index, prevout) in spent_prevouts.iter().enumerate() {
            if Inscription::from_txout(prevout).is_some() {
                return Err(MintTransactionError::InscribedInput { index });
            }
        }
        Self::verify_token_output_and_tail(expected, tx).map_err(|err| match err {
            TokenOutputValidationError::MissingTokenOutput => {
                MintTransactionError::MissingTokenOutput
            }
            TokenOutputValidationError::MissingTokenInscription => {
                MintTransactionError::MissingTokenInscription
            }
            TokenOutputValidationError::InscriptionMismatch => {
                MintTransactionError::InscriptionMismatch
            }
            TokenOutputValidationError::UnexpectedInscribedOutput { index } => {
                MintTransactionError::UnexpectedInscribedOutput { index }
            }
        })
    }

    pub fn verify_update_transaction(
        expected_source_outpoint: OutPoint,
        expected: &Inscription,
        spent_prevouts: &[TxOut],
        tx: &Transaction,
    ) -> Result<(), UpdateTransactionError> {
        Self::verify_source_and_tail_inputs(
            expected_source_outpoint,
            &expected.label,
            spent_prevouts,
            tx,
        )
        .map_err(|err| match err {
            TokenSourceInputValidationError::MissingInputs => {
                UpdateTransactionError::MissingInputs
            }
            TokenSourceInputValidationError::PrevoutCountMismatch { expected, actual } => {
                UpdateTransactionError::PrevoutCountMismatch { expected, actual }
            }
            TokenSourceInputValidationError::UnexpectedSourceOutpoint { expected, actual } => {
                UpdateTransactionError::UnexpectedSourceOutpoint { expected, actual }
            }
            TokenSourceInputValidationError::MissingSourceInscription => {
                UpdateTransactionError::MissingSourceInscription
            }
            TokenSourceInputValidationError::SourceLabelMismatch => {
                UpdateTransactionError::SourceLabelMismatch
            }
            TokenSourceInputValidationError::UnexpectedInscribedInput { index } => {
                UpdateTransactionError::UnexpectedInscribedInput { index }
            }
        })?;
        Self::verify_token_output_and_tail(expected, tx).map_err(|err| match err {
            TokenOutputValidationError::MissingTokenOutput => {
                UpdateTransactionError::MissingTokenOutput
            }
            TokenOutputValidationError::MissingTokenInscription => {
                UpdateTransactionError::MissingTokenInscription
            }
            TokenOutputValidationError::InscriptionMismatch => {
                UpdateTransactionError::InscriptionMismatch
            }
            TokenOutputValidationError::UnexpectedInscribedOutput { index } => {
                UpdateTransactionError::UnexpectedInscribedOutput { index }
            }
        })
    }

    pub fn verify_revoke_transaction(
        expected_source_outpoint: OutPoint,
        expected_label: &Label,
        spent_prevouts: &[TxOut],
        tx: &Transaction,
    ) -> Result<(), RevokeTransactionError> {
        Self::verify_source_and_tail_inputs(
            expected_source_outpoint,
            expected_label,
            spent_prevouts,
            tx,
        )
        .map_err(|err| match err {
            TokenSourceInputValidationError::MissingInputs => {
                RevokeTransactionError::MissingInputs
            }
            TokenSourceInputValidationError::PrevoutCountMismatch { expected, actual } => {
                RevokeTransactionError::PrevoutCountMismatch { expected, actual }
            }
            TokenSourceInputValidationError::UnexpectedSourceOutpoint { expected, actual } => {
                RevokeTransactionError::UnexpectedSourceOutpoint { expected, actual }
            }
            TokenSourceInputValidationError::MissingSourceInscription => {
                RevokeTransactionError::MissingSourceInscription
            }
            TokenSourceInputValidationError::SourceLabelMismatch => {
                RevokeTransactionError::SourceLabelMismatch
            }
            TokenSourceInputValidationError::UnexpectedInscribedInput { index } => {
                RevokeTransactionError::UnexpectedInscribedInput { index }
            }
        })?;
        if tx.output.is_empty() {
            return Err(RevokeTransactionError::MissingOutputs);
        }
        for (index, output) in tx.output.iter().enumerate() {
            if Inscription::from_txout(output).is_some() {
                return Err(RevokeTransactionError::UnexpectedInscribedOutput { index });
            }
        }
        Ok(())
    }

    fn verify_source_and_tail_inputs(
        expected_source_outpoint: OutPoint,
        expected_label: &Label,
        spent_prevouts: &[TxOut],
        tx: &Transaction,
    ) -> Result<(), TokenSourceInputValidationError> {
        let Some(source_input) = tx.input.first() else {
            return Err(TokenSourceInputValidationError::MissingInputs);
        };
        if spent_prevouts.len() != tx.input.len() {
            return Err(TokenSourceInputValidationError::PrevoutCountMismatch {
                expected: tx.input.len(),
                actual: spent_prevouts.len(),
            });
        }
        if source_input.previous_output != expected_source_outpoint {
            return Err(TokenSourceInputValidationError::UnexpectedSourceOutpoint {
                expected: expected_source_outpoint,
                actual: source_input.previous_output,
            });
        }
        let Some(source_inscription) = Inscription::from_txout(&spent_prevouts[0]) else {
            return Err(TokenSourceInputValidationError::MissingSourceInscription);
        };
        if &source_inscription.label != expected_label {
            return Err(TokenSourceInputValidationError::SourceLabelMismatch);
        }
        for (offset, prevout) in spent_prevouts[1..].iter().enumerate() {
            if Inscription::from_txout(prevout).is_some() {
                return Err(TokenSourceInputValidationError::UnexpectedInscribedInput {
                    index: offset + 1,
                });
            }
        }
        Ok(())
    }

    fn verify_token_output_and_tail(
        expected: &Inscription,
        tx: &Transaction,
    ) -> Result<(), TokenOutputValidationError> {
        let Some(token_output) = tx.output.first() else {
            return Err(TokenOutputValidationError::MissingTokenOutput);
        };
        let Some(parsed) = Inscription::from_txout(token_output) else {
            return Err(TokenOutputValidationError::MissingTokenInscription);
        };
        if &parsed != expected {
            return Err(TokenOutputValidationError::InscriptionMismatch);
        }
        for (offset, output) in tx.output[1..].iter().enumerate() {
            if Inscription::from_txout(output).is_some() {
                return Err(TokenOutputValidationError::UnexpectedInscribedOutput {
                    index: offset + 1,
                });
            }
        }
        Ok(())
    }

    pub fn select_root_token<'a>(
        label: &Label,
        name_tokens: impl IntoIterator<Item = &'a NameToken>,
    ) -> Option<&'a NameToken> {
        name_tokens
            .into_iter()
            .filter(|nt| &nt.label == label)
            .filter(|nt| !nt.is_revoked())
            .min_by(|a, b| Position::cmp(a.first_position(), b.first_position()))
    }

    pub fn undo_block_events(&mut self, block_id: BlockId) {
        self.events.retain(|event| event.position().block_id() != block_id);
    }
}

enum TokenSourceInputValidationError {
    MissingInputs,
    PrevoutCountMismatch { expected: usize, actual: usize },
    UnexpectedSourceOutpoint { expected: OutPoint, actual: OutPoint },
    MissingSourceInscription,
    SourceLabelMismatch,
    UnexpectedInscribedInput { index: usize },
}

enum TokenOutputValidationError {
    MissingTokenOutput,
    MissingTokenInscription,
    InscriptionMismatch,
    UnexpectedInscribedOutput { index: usize },
}

#[cfg(test)]
mod test_name_token {
    use super::*;
    use crate::inscription::InscriptionSection;
    use bitcoin::{
        absolute::LockTime, hashes::Hash, transaction, Amount, BlockHash, PubkeyHash, ScriptBuf,
        Sequence, TxIn, Txid, Witness,
    };

    fn position(height: u32, index: usize, vout: u32) -> Position {
        Position::new(
            BlockId {
                height,
                hash: BlockHash::all_zeros(),
            },
            index,
            bitcoin::OutPoint {
                txid: Txid::all_zeros(),
                vout,
            },
        )
    }

    fn inscription(label: &[u8], protocols: &[&[u8]]) -> Inscription {
        let sections = protocols
            .iter()
            .map(|&p| {
                InscriptionSection::new(
                    ScriptPush::try_from(p).unwrap(),
                    vec![
                        ScriptPush::try_from(b"arg1".as_slice()).unwrap(),
                        ScriptPush::try_from(b"arg2".as_slice()).unwrap(),
                    ],
                )
            })
            .collect();
        Inscription {
            label: Label::try_from(label).unwrap(),
            sections,
        }
    }

    fn inscribed_output(label: &[u8]) -> bitcoin::TxOut {
        let locking_script = ScriptBuf::new_p2pkh(&PubkeyHash::all_zeros());
        let script_pubkey = Inscription {
            label: Label::try_from(label).unwrap(),
            sections: vec![],
        }
        .to_script_pubkey(&locking_script)
        .unwrap();
        bitcoin::TxOut {
            value: Amount::from_sat(546),
            script_pubkey,
        }
    }

    fn plain_output() -> bitcoin::TxOut {
        bitcoin::TxOut {
            value: Amount::from_sat(546),
            script_pubkey: ScriptBuf::new(),
        }
    }

    fn build_tx(input_count: usize, outputs: Vec<TxOut>) -> Transaction {
        Transaction {
            version: transaction::Version::TWO,
            lock_time: LockTime::ZERO,
            input: (0..input_count)
                .map(|index| TxIn {
                    previous_output: OutPoint {
                        txid: Txid::from_byte_array([index as u8 + 1; 32]),
                        vout: 0,
                    },
                    script_sig: ScriptBuf::new(),
                    sequence: Sequence::MAX,
                    witness: Witness::new(),
                })
                .collect(),
            output: outputs,
        }
    }

    #[test]
    fn should_initialize_name_token_with_valid_data() {
        let token = NameToken::mint(position(1, 0, 0), inscription(b"label", &[b"section-0"]));

        assert_eq!(token.label().as_ref(), b"label");
        assert_eq!(token.first_position(), &position(1, 0, 0));
        assert_eq!(token.last_position(), &position(1, 0, 0));
        assert!(!token.is_revoked());
        assert!(token.protocol_args(b"section-0").is_some());
        assert!(token.protocol_args(b"nonexistent").is_none());
    }

    #[test]
    fn should_update_name_token_and_retain_first_position() {
        let token = NameToken::mint(position(1, 0, 0), inscription(b"label", &[b"section-0"]));

        let updated = token
            .update(inscription(b"label", &[b"section-1"]), position(2, 0, 0))
            .unwrap();

        assert_eq!(updated.label().as_ref(), b"label");
        assert_eq!(updated.first_position(), &position(1, 0, 0));
        assert_eq!(updated.last_position(), &position(2, 0, 0));
        assert!(!updated.is_revoked());
        assert!(updated.protocol_args(b"section-0").is_none());
        assert!(updated.protocol_args(b"section-1").is_some());
    }

    #[test]
    fn should_revoke_name_token_and_clear_inscription() {
        let token = NameToken::mint(position(1, 0, 0), inscription(b"label", &[b"section-0"]));

        let revoked = token.revoke(position(2, 0, 0));

        assert_eq!(revoked.label().as_ref(), b"label");
        assert_eq!(revoked.first_position(), &position(1, 0, 0));
        assert_eq!(revoked.last_position(), &position(2, 0, 0));
        assert!(revoked.is_revoked());
        assert!(revoked.protocol_args(b"section-0").is_none());
    }

    #[test]
    fn should_return_true_for_has_minted_if_events_are_present() {
        let mut token = NameToken::new(Label::try_from(b"label".as_slice()).unwrap(), vec![]);
        assert!(!token.has_minted());

        token = NameToken::mint(position(1, 0, 0), inscription(b"label", &[]));
        assert!(token.has_minted());
    }

    #[test]
    fn should_fail_to_update_when_labels_mismatch() {
        let token = NameToken::mint(position(1, 0, 0), inscription(b"label", &[]));

        let result = token.update(inscription(b"other", &[]), position(2, 0, 0));

        assert_eq!(result, Err(UpdateNameTokenError::LabelMismatch));
    }

    #[test]
    fn should_fail_to_update_when_already_revoked() {
        let token = NameToken::mint(position(1, 0, 0), inscription(b"label", &[]))
            .revoke(position(2, 0, 0));

        let result = token.update(inscription(b"label", &[]), position(3, 0, 0));

        assert_eq!(result, Err(UpdateNameTokenError::Revoked));
    }

    #[test]
    fn should_fail_to_update_when_new_position_is_older() {
        let token = NameToken::mint(position(2, 0, 0), inscription(b"label", &[]));

        let result = token.update(
            inscription(b"label", &[]),
            position(1, 0, 0), // Older position
        );

        assert_eq!(result, Err(UpdateNameTokenError::StaleInscription));
    }

    #[test]
    fn should_select_earliest_inscription_as_root() {
        let token1 = NameToken::mint(position(2, 0, 0), inscription(b"label", &[]));
        let token2 = NameToken::mint(position(1, 1, 0), inscription(b"label", &[]));
        let token3 = NameToken::mint(position(1, 0, 0), inscription(b"label", &[])); // Earliest

        let tokens = vec![&token1, &token2, &token3];
        let root = NameToken::select_root_token(&Label::try_from(b"label".as_slice()).unwrap(), tokens);

        assert_eq!(root, Some(&token3));
    }

    #[test]
    fn should_ignore_revoked_tokens_when_selecting_root() {
        let revoked_earliest = NameToken::mint(position(1, 0, 0), inscription(b"label", &[]))
            .revoke(position(1, 1, 0));
        let valid_later = NameToken::mint(position(2, 0, 0), inscription(b"label", &[]));

        let tokens = vec![&revoked_earliest, &valid_later];
        let root = NameToken::select_root_token(&Label::try_from(b"label".as_slice()).unwrap(), tokens);

        assert_eq!(root, Some(&valid_later));
    }

    #[test]
    fn should_ignore_tokens_with_different_labels_when_selecting_root() {
        let other_label = NameToken::mint(position(1, 0, 0), inscription(b"other", &[]));
        let correct_label = NameToken::mint(position(2, 0, 0), inscription(b"label", &[]));

        let tokens = vec![&other_label, &correct_label];
        let root = NameToken::select_root_token(&Label::try_from(b"label".as_slice()).unwrap(), tokens);

        assert_eq!(root, Some(&correct_label));
    }

    #[test]
    fn should_return_empty_when_processing_chain_with_no_input_and_no_output() {
        let result = NameToken::process_same_index_chain(None, None, &position(1, 0, 0));
        assert!(result.is_empty());
    }

    #[test]
    fn should_revoke_token_when_processing_chain_with_input_but_no_output_inscription() {
        let input = NameToken::mint(position(1, 0, 0), inscription(b"label", &[]));

        let result = NameToken::process_same_index_chain(
            Some(&input),
            Some(&plain_output()),
            &position(2, 0, 0),
        );

        assert_eq!(result.len(), 1);
        assert!(result[0].is_revoked());
        assert_eq!(result[0].last_position(), &position(2, 0, 0));
    }

    #[test]
    fn should_mint_token_when_processing_chain_with_no_input_but_output_is_inscribed() {
        let result = NameToken::process_same_index_chain(
            None,
            Some(&inscribed_output(b"label")),
            &position(2, 0, 0),
        );

        assert_eq!(result.len(), 1);
        assert_eq!(result[0].label().as_ref(), b"label");
        assert_eq!(result[0].first_position(), &position(2, 0, 0));
        assert!(!result[0].is_revoked());
    }

    #[test]
    fn should_update_token_when_processing_chain_with_valid_reinscription() {
        let input = NameToken::mint(position(1, 0, 0), inscription(b"label", &[]));

        let result = NameToken::process_same_index_chain(
            Some(&input),
            Some(&inscribed_output(b"label")),
            &position(2, 0, 0),
        );

        assert_eq!(result.len(), 1);
        assert_eq!(result[0].label().as_ref(), b"label");
        assert_eq!(result[0].first_position(), &position(1, 0, 0));
        assert_eq!(result[0].last_position(), &position(2, 0, 0));
        assert!(!result[0].is_revoked());
    }

    #[test]
    fn should_revoke_old_and_mint_new_when_processing_chain_with_label_mismatch() {
        let input = NameToken::mint(position(1, 0, 0), inscription(b"label", &[]));

        let result = NameToken::process_same_index_chain(
            Some(&input),
            Some(&inscribed_output(b"other")),
            &position(2, 0, 0),
        );

        assert_eq!(result.len(), 2);
        assert_eq!(result[0].label().as_ref(), b"label");
        assert!(result[0].is_revoked());

        assert_eq!(result[1].label().as_ref(), b"other");
        assert!(!result[1].is_revoked());
        assert_eq!(result[1].first_position(), &position(2, 0, 0));
    }

    #[test]
    fn should_mint_new_token_when_processing_chain_with_already_revoked_input() {
        let input = NameToken::mint(position(1, 0, 0), inscription(b"label", &[]))
            .revoke(position(2, 0, 0));

        let result = NameToken::process_same_index_chain(
            Some(&input),
            Some(&inscribed_output(b"label")),
            &position(3, 0, 0),
        );

        assert_eq!(result.len(), 1);
        assert_eq!(result[0].label().as_ref(), b"label");
        assert_eq!(result[0].first_position(), &position(3, 0, 0));
        assert!(!result[0].is_revoked());
    }

    #[test]
    fn should_undo_block_events() {
        let mut token = NameToken::mint(position(1, 0, 0), inscription(b"label", &[]))
            .revoke(position(2, 0, 0));

        token.undo_block_events(position(2, 0, 0).block_id());

        assert!(!token.is_revoked());
        assert_eq!(token.last_position(), &position(1, 0, 0));
    }

    #[test]
    fn should_accept_valid_one_output_and_two_output_mint_transactions() {
        let expected = Inscription {
            label: Label::try_from(b"alice".as_slice()).unwrap(),
            sections: vec![],
        };
        let one_output_tx = build_tx(1, vec![inscribed_output(b"alice")]);
        assert_eq!(
            NameToken::verify_mint_transaction(&expected, &[plain_output()], &one_output_tx),
            Ok(())
        );

        let two_output_tx = build_tx(2, vec![inscribed_output(b"alice"), plain_output()]);
        assert_eq!(
            NameToken::verify_mint_transaction(
                &expected,
                &[plain_output(), plain_output()],
                &two_output_tx
            ),
            Ok(())
        );
    }

    #[test]
    fn should_reject_invalid_mint_transaction_layouts() {
        let expected = Inscription {
            label: Label::try_from(b"alice".as_slice()).unwrap(),
            sections: vec![],
        };

        // Empty inputs
        let no_inputs = build_tx(0, vec![inscribed_output(b"alice")]);
        assert_eq!(
            NameToken::verify_mint_transaction(&expected, &[], &no_inputs),
            Err(MintTransactionError::MissingInputs)
        );

        // Prevout count mismatch
        let two_inputs = build_tx(2, vec![inscribed_output(b"alice")]);
        assert_eq!(
            NameToken::verify_mint_transaction(&expected, &[plain_output()], &two_inputs),
            Err(MintTransactionError::PrevoutCountMismatch {
                expected: 2,
                actual: 1,
            })
        );

        // Inscribed input[0]
        assert_eq!(
            NameToken::verify_mint_transaction(
                &expected,
                &[inscribed_output(b"alice"), plain_output()],
                &two_inputs
            ),
            Err(MintTransactionError::InscribedInput { index: 0 })
        );

        // Inscribed input[1]
        assert_eq!(
            NameToken::verify_mint_transaction(
                &expected,
                &[plain_output(), inscribed_output(b"other")],
                &two_inputs
            ),
            Err(MintTransactionError::InscribedInput { index: 1 })
        );

        // Empty outputs
        let no_outputs = build_tx(1, vec![]);
        assert_eq!(
            NameToken::verify_mint_transaction(&expected, &[plain_output()], &no_outputs),
            Err(MintTransactionError::MissingTokenOutput)
        );

        // Uninscribed output[0]
        let uninscribed_out0 = build_tx(1, vec![plain_output()]);
        assert_eq!(
            NameToken::verify_mint_transaction(&expected, &[plain_output()], &uninscribed_out0),
            Err(MintTransactionError::MissingTokenInscription)
        );

        // Mismatched output[0] inscription
        let mismatched_out0 = build_tx(1, vec![inscribed_output(b"bob")]);
        assert_eq!(
            NameToken::verify_mint_transaction(&expected, &[plain_output()], &mismatched_out0),
            Err(MintTransactionError::InscriptionMismatch)
        );

        // Inscribed output[1]
        let inscribed_out1 = build_tx(
            1,
            vec![inscribed_output(b"alice"), inscribed_output(b"bob")],
        );
        assert_eq!(
            NameToken::verify_mint_transaction(&expected, &[plain_output()], &inscribed_out1),
            Err(MintTransactionError::UnexpectedInscribedOutput { index: 1 })
        );
    }

    #[test]
    fn should_accept_valid_update_transactions_including_empty_max_label_and_stripped_sections() {
        let source_outpoint = OutPoint {
            txid: Txid::from_byte_array([1; 32]),
            vout: 0,
        };
        let expected_alice = Inscription {
            label: Label::try_from(b"alice".as_slice()).unwrap(),
            sections: vec![],
        };
        let source_with_protocol = TxOut {
            value: Amount::from_sat(546),
            script_pubkey: inscription(b"alice", &[b"dns-nostr"])
                .to_script_pubkey(&ScriptBuf::new_p2pkh(&PubkeyHash::all_zeros()))
                .unwrap(),
        };

        // 1 input, 1 output (over-funded, no change, protocol sections stripped)
        let one_to_one = build_tx(1, vec![inscribed_output(b"alice")]);
        assert_eq!(
            NameToken::verify_update_transaction(
                source_outpoint,
                &expected_alice,
                &[source_with_protocol.clone()],
                &one_to_one
            ),
            Ok(())
        );

        // 2 inputs, 2 outputs (BIP 84 fee input + change)
        let two_to_two = build_tx(2, vec![inscribed_output(b"alice"), plain_output()]);
        assert_eq!(
            NameToken::verify_update_transaction(
                source_outpoint,
                &expected_alice,
                &[source_with_protocol, plain_output()],
                &two_to_two
            ),
            Ok(())
        );

        // Empty label
        let expected_empty = Inscription {
            label: Label::try_from(b"".as_slice()).unwrap(),
            sections: vec![],
        };
        let empty_tx = build_tx(1, vec![inscribed_output(b"")]);
        assert_eq!(
            NameToken::verify_update_transaction(
                source_outpoint,
                &expected_empty,
                &[inscribed_output(b"")],
                &empty_tx
            ),
            Ok(())
        );

        // 520-byte UTF-8 label
        let max_bytes = vec![b'a'; 520];
        let expected_max = Inscription {
            label: Label::try_from(max_bytes.as_slice()).unwrap(),
            sections: vec![],
        };
        let max_tx = build_tx(1, vec![inscribed_output(&max_bytes)]);
        assert_eq!(
            NameToken::verify_update_transaction(
                source_outpoint,
                &expected_max,
                &[inscribed_output(&max_bytes)],
                &max_tx
            ),
            Ok(())
        );
    }

    #[test]
    fn should_reject_invalid_update_transaction_layouts() {
        let source_outpoint = OutPoint {
            txid: Txid::from_byte_array([1; 32]),
            vout: 0,
        };
        let wrong_outpoint = OutPoint {
            txid: Txid::from_byte_array([9; 32]),
            vout: 0,
        };
        let expected = Inscription {
            label: Label::try_from(b"alice".as_slice()).unwrap(),
            sections: vec![],
        };

        let no_inputs = build_tx(0, vec![inscribed_output(b"alice")]);
        assert_eq!(
            NameToken::verify_update_transaction(source_outpoint, &expected, &[], &no_inputs),
            Err(UpdateTransactionError::MissingInputs)
        );

        let two_inputs = build_tx(2, vec![inscribed_output(b"alice")]);
        assert_eq!(
            NameToken::verify_update_transaction(
                source_outpoint,
                &expected,
                &[inscribed_output(b"alice")],
                &two_inputs
            ),
            Err(UpdateTransactionError::PrevoutCountMismatch {
                expected: 2,
                actual: 1,
            })
        );

        assert_eq!(
            NameToken::verify_update_transaction(
                wrong_outpoint,
                &expected,
                &[inscribed_output(b"alice"), plain_output()],
                &two_inputs
            ),
            Err(UpdateTransactionError::UnexpectedSourceOutpoint {
                expected: wrong_outpoint,
                actual: source_outpoint,
            })
        );

        assert_eq!(
            NameToken::verify_update_transaction(
                source_outpoint,
                &expected,
                &[plain_output(), plain_output()],
                &two_inputs
            ),
            Err(UpdateTransactionError::MissingSourceInscription)
        );

        assert_eq!(
            NameToken::verify_update_transaction(
                source_outpoint,
                &expected,
                &[inscribed_output(b"bob"), plain_output()],
                &two_inputs
            ),
            Err(UpdateTransactionError::SourceLabelMismatch)
        );

        assert_eq!(
            NameToken::verify_update_transaction(
                source_outpoint,
                &expected,
                &[inscribed_output(b"alice"), inscribed_output(b"bob")],
                &two_inputs
            ),
            Err(UpdateTransactionError::UnexpectedInscribedInput { index: 1 })
        );

        let no_outputs = build_tx(1, vec![]);
        assert_eq!(
            NameToken::verify_update_transaction(
                source_outpoint,
                &expected,
                &[inscribed_output(b"alice")],
                &no_outputs
            ),
            Err(UpdateTransactionError::MissingTokenOutput)
        );

        let uninscribed_out0 = build_tx(1, vec![plain_output()]);
        assert_eq!(
            NameToken::verify_update_transaction(
                source_outpoint,
                &expected,
                &[inscribed_output(b"alice")],
                &uninscribed_out0
            ),
            Err(UpdateTransactionError::MissingTokenInscription)
        );

        let mismatched_out0 = build_tx(1, vec![inscribed_output(b"bob")]);
        assert_eq!(
            NameToken::verify_update_transaction(
                source_outpoint,
                &expected,
                &[inscribed_output(b"alice")],
                &mismatched_out0
            ),
            Err(UpdateTransactionError::InscriptionMismatch)
        );

        let inscribed_out1 = build_tx(
            1,
            vec![inscribed_output(b"alice"), inscribed_output(b"bob")],
        );
        assert_eq!(
            NameToken::verify_update_transaction(
                source_outpoint,
                &expected,
                &[inscribed_output(b"alice")],
                &inscribed_out1
            ),
            Err(UpdateTransactionError::UnexpectedInscribedOutput { index: 1 })
        );
    }

    #[test]
    fn should_accept_valid_one_input_and_multi_input_revoke_transactions() {
        let source_outpoint = OutPoint {
            txid: Txid::from_byte_array([1; 32]),
            vout: 0,
        };
        let label = Label::try_from(b"alice".as_slice()).unwrap();
        let source_with_protocol = TxOut {
            value: Amount::from_sat(579),
            script_pubkey: inscription(b"alice", &[b"dns-nostr"])
                .to_script_pubkey(&ScriptBuf::new_p2pkh(&PubkeyHash::all_zeros()))
                .unwrap(),
        };

        let one_to_one = build_tx(1, vec![plain_output()]);
        assert_eq!(
            NameToken::verify_revoke_transaction(
                source_outpoint,
                &label,
                &[source_with_protocol.clone()],
                &one_to_one,
            ),
            Ok(())
        );

        let two_to_one = build_tx(2, vec![plain_output()]);
        assert_eq!(
            NameToken::verify_revoke_transaction(
                source_outpoint,
                &label,
                &[source_with_protocol, plain_output()],
                &two_to_one,
            ),
            Ok(())
        );
    }

    #[test]
    fn should_reject_invalid_revoke_transaction_layouts() {
        let source_outpoint = OutPoint {
            txid: Txid::from_byte_array([1; 32]),
            vout: 0,
        };
        let wrong_outpoint = OutPoint {
            txid: Txid::from_byte_array([9; 32]),
            vout: 0,
        };
        let label = Label::try_from(b"alice".as_slice()).unwrap();

        let no_inputs = build_tx(0, vec![plain_output()]);
        assert_eq!(
            NameToken::verify_revoke_transaction(source_outpoint, &label, &[], &no_inputs),
            Err(RevokeTransactionError::MissingInputs)
        );

        let two_inputs = build_tx(2, vec![plain_output()]);
        assert_eq!(
            NameToken::verify_revoke_transaction(
                source_outpoint,
                &label,
                &[inscribed_output(b"alice")],
                &two_inputs,
            ),
            Err(RevokeTransactionError::PrevoutCountMismatch {
                expected: 2,
                actual: 1,
            })
        );

        assert_eq!(
            NameToken::verify_revoke_transaction(
                wrong_outpoint,
                &label,
                &[inscribed_output(b"alice"), plain_output()],
                &two_inputs,
            ),
            Err(RevokeTransactionError::UnexpectedSourceOutpoint {
                expected: wrong_outpoint,
                actual: source_outpoint,
            })
        );

        assert_eq!(
            NameToken::verify_revoke_transaction(
                source_outpoint,
                &label,
                &[plain_output(), plain_output()],
                &two_inputs,
            ),
            Err(RevokeTransactionError::MissingSourceInscription)
        );

        assert_eq!(
            NameToken::verify_revoke_transaction(
                source_outpoint,
                &label,
                &[inscribed_output(b"bob"), plain_output()],
                &two_inputs,
            ),
            Err(RevokeTransactionError::SourceLabelMismatch)
        );

        assert_eq!(
            NameToken::verify_revoke_transaction(
                source_outpoint,
                &label,
                &[inscribed_output(b"alice"), inscribed_output(b"bob")],
                &two_inputs,
            ),
            Err(RevokeTransactionError::UnexpectedInscribedInput { index: 1 })
        );

        let no_outputs = build_tx(1, vec![]);
        assert_eq!(
            NameToken::verify_revoke_transaction(
                source_outpoint,
                &label,
                &[inscribed_output(b"alice")],
                &no_outputs,
            ),
            Err(RevokeTransactionError::MissingOutputs)
        );

        let inscribed_out0 = build_tx(1, vec![inscribed_output(b"alice")]);
        assert_eq!(
            NameToken::verify_revoke_transaction(
                source_outpoint,
                &label,
                &[inscribed_output(b"alice")],
                &inscribed_out0,
            ),
            Err(RevokeTransactionError::UnexpectedInscribedOutput { index: 0 })
        );

        let inscribed_out1 = build_tx(1, vec![plain_output(), inscribed_output(b"alice")]);
        assert_eq!(
            NameToken::verify_revoke_transaction(
                source_outpoint,
                &label,
                &[inscribed_output(b"alice")],
                &inscribed_out1,
            ),
            Err(RevokeTransactionError::UnexpectedInscribedOutput { index: 1 })
        );
    }
}
