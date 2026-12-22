use crate::label::{InvalidLabel, Label};
use bitcoin::{Script, ScriptBuf, Transaction, TxOut};
use name_token::{
    Inscription, InscriptionScriptError, InscriptionSection, MintTransactionError, NameToken,
    ScriptPush,
};
use nostr_sdk::PublicKey;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DnsNostrToken {
    pub label: Label,
    pub nostr_pubkey: PublicKey,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DnsNostrTokenFromNameTokenError {
    InvalidLabel(InvalidLabel),
    MissingProtocolArgs,
    InvalidPublicKey,
    InvalidUtf8Label,
}

impl DnsNostrToken {
    const PROTOCOL: &'static [u8] = b"dns-nostr";

    pub fn new(label: Label, nostr_pubkey: PublicKey) -> Self {
        Self {
            label,
            nostr_pubkey,
        }
    }

    pub fn try_from_inscription(
        inscription: &Inscription,
    ) -> Result<Self, DnsNostrTokenFromNameTokenError> {
        let label = Self::parse_label(inscription.label.as_bytes())?;
        let protocol_args = inscription
            .sections
            .iter()
            .find_map(|section| {
                if section.protocol == Self::PROTOCOL {
                    Some(section.arguments.as_slice())
                } else {
                    None
                }
            })
            .ok_or(DnsNostrTokenFromNameTokenError::MissingProtocolArgs)?;
        let nostr_pubkey = Self::extract_nostr_pubkey(protocol_args)?;
        Ok(Self {
            label,
            nostr_pubkey,
        })
    }

    pub fn try_from_txout_with_locking_script(txout: &TxOut) -> Option<(Self, &Script)> {
        let (inscription, locking_script) = Inscription::from_txout_with_locking_script(txout)?;
        let token = Self::try_from_inscription(&inscription).ok()?;
        Some((token, locking_script))
    }

    pub fn try_from_txout(txout: &TxOut) -> Option<Self> {
        Self::try_from_txout_with_locking_script(txout).map(|(token, _)| token)
    }

    pub fn to_inscription(&self) -> Inscription {
        let label = name_token::Label::try_from(self.label.as_bytes())
            .expect("valid DNS label is at most 63 bytes");
        Inscription {
            label,
            sections: vec![self.dns_nostr_section()],
        }
    }

    pub fn apply_to_inscription(&self, base: &Inscription) -> Inscription {
        let label = name_token::Label::try_from(self.label.as_bytes())
            .expect("valid DNS label is at most 63 bytes");
        let canonical_section = self.dns_nostr_section();
        let mut sections = Vec::with_capacity(base.sections.len().max(1));
        let mut replaced = false;

        for section in &base.sections {
            if section.protocol == Self::PROTOCOL {
                if !replaced {
                    sections.push(canonical_section.clone());
                    replaced = true;
                }
            } else {
                sections.push(section.clone());
            }
        }

        if !replaced {
            sections.push(canonical_section);
        }

        Inscription { label, sections }
    }

    pub fn to_script_pubkey(
        &self,
        locking_script: &Script,
    ) -> Result<ScriptBuf, InscriptionScriptError> {
        self.to_inscription().to_script_pubkey(locking_script)
    }

    pub fn verify_mint_transaction(
        &self,
        spent_prevouts: &[TxOut],
        tx: &Transaction,
    ) -> Result<(), MintTransactionError> {
        NameToken::verify_mint_transaction(&self.to_inscription(), spent_prevouts, tx)
    }

    fn dns_nostr_section(&self) -> InscriptionSection {
        let protocol = ScriptPush::try_from(Self::PROTOCOL)
            .expect("dns-nostr protocol identifier is 9 bytes");
        let pubkey = ScriptPush::try_from(self.nostr_pubkey.to_bytes().as_slice())
            .expect("Nostr public key is 32 bytes");
        InscriptionSection::new(protocol, vec![pubkey])
    }

    fn parse_label(bytes: &[u8]) -> Result<Label, DnsNostrTokenFromNameTokenError> {
        let label_str = std::str::from_utf8(bytes)
            .map_err(|_| DnsNostrTokenFromNameTokenError::InvalidUtf8Label)?;
        Label::new(label_str).map_err(DnsNostrTokenFromNameTokenError::InvalidLabel)
    }

    fn extract_nostr_pubkey(
        args: &[ScriptPush],
    ) -> Result<PublicKey, DnsNostrTokenFromNameTokenError> {
        let first = args
            .first()
            .ok_or(DnsNostrTokenFromNameTokenError::InvalidPublicKey)?;
        PublicKey::from_slice(first.as_bytes())
            .map_err(|_| DnsNostrTokenFromNameTokenError::InvalidPublicKey)
    }
}

impl From<&DnsNostrToken> for Inscription {
    fn from(token: &DnsNostrToken) -> Self {
        token.to_inscription()
    }
}

impl TryFrom<NameToken> for DnsNostrToken {
    type Error = DnsNostrTokenFromNameTokenError;

    fn try_from(value: NameToken) -> Result<Self, Self::Error> {
        let label = Self::parse_label(value.label().as_ref())?;
        let protocol_args = value
            .protocol_args(Self::PROTOCOL)
            .ok_or(DnsNostrTokenFromNameTokenError::MissingProtocolArgs)?;
        let nostr_pubkey = Self::extract_nostr_pubkey(protocol_args)?;
        Ok(DnsNostrToken {
            label,
            nostr_pubkey,
        })
    }
}

#[cfg(test)]
mod test_dns_nostr_token {
    use super::*;
    use bdk_chain::BlockId;
    use bitcoin::{
        absolute::LockTime, hashes::Hash, transaction, Amount, BlockHash, OutPoint, PubkeyHash,
        Sequence, TxIn, Txid, Witness,
    };
    use name_token::{Inscription, InscriptionSection, NameToken, Position, ScriptPush};

    fn p2pkh_locking_script() -> ScriptBuf {
        ScriptBuf::new_p2pkh(&PubkeyHash::all_zeros())
    }

    fn plain_output() -> TxOut {
        TxOut {
            value: Amount::from_sat(1_000),
            script_pubkey: p2pkh_locking_script(),
        }
    }

    #[test]
    fn test_try_from_name_token() {
        let nostr_pubkey = PublicKey::from_slice(&[0; 32]).unwrap();
        let position = Position::new(
            BlockId {
                height: 0,
                hash: BlockHash::all_zeros(),
            },
            0,
            OutPoint {
                txid: Txid::all_zeros(),
                vout: 0,
            },
        );
        let name_token = NameToken::new(
            name_token::Label::try_from(b"domain".as_slice()).unwrap(),
            vec![name_token::NameTokenEvent::Minted {
                position: position.clone(),
                inscription: Inscription {
                    label: name_token::Label::try_from(b"domain".as_slice()).unwrap(),
                    sections: vec![InscriptionSection::new(
                        ScriptPush::try_from(b"dns-nostr".as_slice()).unwrap(),
                        vec![ScriptPush::try_from(nostr_pubkey.to_bytes().as_slice()).unwrap()],
                    )],
                },
            }],
        );
        let dns_nostr_token = DnsNostrToken::try_from(name_token).unwrap();
        assert_eq!(dns_nostr_token.label.as_str(), "domain");
        assert_eq!(dns_nostr_token.nostr_pubkey, nostr_pubkey);
    }

    #[test]
    fn test_try_from_invalid_label() {
        let nostr_pubkey = PublicKey::from_slice(&[0; 32]).unwrap();
        let position = Position::new(
            BlockId {
                height: 0,
                hash: BlockHash::all_zeros(),
            },
            0,
            OutPoint {
                txid: Txid::all_zeros(),
                vout: 0,
            },
        );
        let name_token = NameToken::new(
            name_token::Label::try_from(b"1domain".as_slice()).unwrap(),
            vec![name_token::NameTokenEvent::Minted {
                position: position.clone(),
                inscription: Inscription {
                    label: name_token::Label::try_from(b"1domain".as_slice()).unwrap(),
                    sections: vec![InscriptionSection::new(
                        ScriptPush::try_from(b"dns-nostr".as_slice()).unwrap(),
                        vec![ScriptPush::try_from(nostr_pubkey.to_bytes().as_slice()).unwrap()],
                    )],
                },
            }],
        );
        let err = DnsNostrToken::try_from(name_token).unwrap_err();
        assert_eq!(
            err,
            DnsNostrTokenFromNameTokenError::InvalidLabel(InvalidLabel::InvalidStartCharacter)
        );
    }

    #[test]
    fn test_try_from_revoked_name_token_preserves_label_first_precedence() {
        let position = Position::new(
            BlockId {
                height: 0,
                hash: BlockHash::all_zeros(),
            },
            0,
            OutPoint {
                txid: Txid::all_zeros(),
                vout: 0,
            },
        );
        let revoked_invalid_label = NameToken::new(
            name_token::Label::try_from(b"1domain".as_slice()).unwrap(),
            vec![name_token::NameTokenEvent::Revoked { position }],
        );
        assert_eq!(
            DnsNostrToken::try_from(revoked_invalid_label),
            Err(DnsNostrTokenFromNameTokenError::InvalidLabel(
                InvalidLabel::InvalidStartCharacter
            ))
        );
    }

    #[test]
    fn test_to_inscription_to_script_pubkey_and_try_from_txout_round_trip() {
        let label = Label::new("alice").unwrap();
        let nostr_pubkey = nostr_sdk::Keys::generate().public_key();
        let token = DnsNostrToken::new(label.clone(), nostr_pubkey);

        let inscription = Inscription::from(&token);
        assert_eq!(inscription, token.to_inscription());
        assert_eq!(
            DnsNostrToken::try_from_inscription(&inscription),
            Ok(token.clone())
        );

        let script_pubkey = token.to_script_pubkey(&p2pkh_locking_script()).unwrap();
        let txout = TxOut {
            value: script_pubkey.minimal_non_dust(),
            script_pubkey,
        };
        assert_eq!(DnsNostrToken::try_from_txout(&txout), Some(token));
        assert_eq!(DnsNostrToken::try_from_txout(&plain_output()), None);
    }

    #[test]
    fn test_verify_mint_transaction() {
        let token = DnsNostrToken::new(
            Label::new("alice").unwrap(),
            nostr_sdk::Keys::generate().public_key(),
        );
        let token_script = token.to_script_pubkey(&p2pkh_locking_script()).unwrap();
        let token_txout = TxOut {
            value: token_script.minimal_non_dust(),
            script_pubkey: token_script,
        };
        let tx = Transaction {
            version: transaction::Version::TWO,
            lock_time: LockTime::ZERO,
            input: vec![TxIn {
                previous_output: OutPoint {
                    txid: Txid::from_byte_array([1; 32]),
                    vout: 0,
                },
                script_sig: ScriptBuf::new(),
                sequence: Sequence::MAX,
                witness: Witness::new(),
            }],
            output: vec![token_txout.clone(), plain_output()],
        };

        assert_eq!(token.verify_mint_transaction(&[plain_output()], &tx), Ok(()));
        assert_eq!(
            token.verify_mint_transaction(&[token_txout], &tx),
            Err(MintTransactionError::InscribedInput { index: 0 })
        );
    }

    #[test]
    fn test_try_from_txout_with_locking_script_round_trip_and_op_return_rejection() {
        use bitcoin::opcodes::all::OP_RETURN;

        let p2pkh = p2pkh_locking_script();
        let token = DnsNostrToken::new(
            Label::new("alice").unwrap(),
            nostr_sdk::Keys::generate().public_key(),
        );

        let valid_txout = TxOut {
            value: Amount::from_sat(1_000),
            script_pubkey: token.to_script_pubkey(&p2pkh).unwrap(),
        };
        let (parsed, locking_script) =
            DnsNostrToken::try_from_txout_with_locking_script(&valid_txout)
                .expect("valid token txout should parse");
        assert_eq!(parsed, token);
        assert_eq!(locking_script.as_bytes(), p2pkh.as_bytes());

        let mut forged_locking = vec![OP_RETURN.to_u8()];
        forged_locking.extend_from_slice(p2pkh.as_bytes());
        let forged_txout = TxOut {
            value: Amount::from_sat(1_000),
            script_pubkey: token
                .to_script_pubkey(&ScriptBuf::from_bytes(forged_locking))
                .unwrap(),
        };
        let (_, forged_script) = DnsNostrToken::try_from_txout_with_locking_script(&forged_txout)
            .expect("inscription before OP_RETURN still parses");
        assert_ne!(forged_script.as_bytes(), p2pkh.as_bytes());
    }

    fn section(protocol: &[u8], args: &[&[u8]]) -> InscriptionSection {
        InscriptionSection::new(
            ScriptPush::try_from(protocol).unwrap(),
            args.iter()
                .map(|arg| ScriptPush::try_from(*arg).unwrap())
                .collect(),
        )
    }

    #[test]
    fn test_apply_to_inscription_appends_when_empty() {
        let label = Label::new("alice").unwrap();
        let pubkey = nostr_sdk::Keys::generate().public_key();
        let token = DnsNostrToken::new(label, pubkey);
        let base = Inscription {
            label: name_token::Label::try_from(b"alice".as_slice()).unwrap(),
            sections: vec![],
        };

        let updated = token.apply_to_inscription(&base);
        assert_eq!(updated, token.to_inscription());
    }

    #[test]
    fn test_apply_to_inscription_preserves_other_sections_and_appends() {
        let label = Label::new("alice").unwrap();
        let pubkey = nostr_sdk::Keys::generate().public_key();
        let token = DnsNostrToken::new(label, pubkey);
        let first = section(b"other-a", &[b"1"]);
        let second = section(b"other-b", &[b"2", b"3"]);
        let base = Inscription {
            label: name_token::Label::try_from(b"alice".as_slice()).unwrap(),
            sections: vec![first.clone(), second.clone()],
        };

        let updated = token.apply_to_inscription(&base);
        assert_eq!(
            updated.sections,
            vec![first, second, token.dns_nostr_section()]
        );
    }

    #[test]
    fn test_apply_to_inscription_replaces_existing_in_place() {
        let label = Label::new("alice").unwrap();
        let old_pubkey = nostr_sdk::Keys::generate().public_key();
        let new_pubkey = nostr_sdk::Keys::generate().public_key();
        let token = DnsNostrToken::new(label, new_pubkey);
        let before = section(b"before", &[b"a"]);
        let existing = section(b"dns-nostr", &[old_pubkey.to_bytes().as_slice()]);
        let after = section(b"after", &[b"b"]);
        let base = Inscription {
            label: name_token::Label::try_from(b"alice".as_slice()).unwrap(),
            sections: vec![before.clone(), existing, after.clone()],
        };

        let updated = token.apply_to_inscription(&base);
        assert_eq!(
            updated.sections,
            vec![before, token.dns_nostr_section(), after]
        );
    }

    #[test]
    fn test_apply_to_inscription_replaces_malformed_dns_nostr_section() {
        let label = Label::new("alice").unwrap();
        let new_pubkey = nostr_sdk::Keys::generate().public_key();
        let token = DnsNostrToken::new(label, new_pubkey);
        let other = section(b"other", &[b"x"]);

        for malformed in [
            section(b"dns-nostr", &[]),
            section(b"dns-nostr", &[b"too-short"]),
        ] {
            let base = Inscription {
                label: name_token::Label::try_from(b"alice".as_slice()).unwrap(),
                sections: vec![malformed, other.clone()],
            };
            let updated = token.apply_to_inscription(&base);
            assert_eq!(
                updated.sections,
                vec![token.dns_nostr_section(), other.clone()]
            );
            assert_eq!(DnsNostrToken::try_from_inscription(&updated), Ok(token.clone()));
        }
    }

    #[test]
    fn test_apply_to_inscription_replaces_first_and_drops_duplicate_dns_nostr_sections() {
        let label = Label::new("alice").unwrap();
        let old_pubkey_1 = nostr_sdk::Keys::generate().public_key();
        let old_pubkey_2 = nostr_sdk::Keys::generate().public_key();
        let new_pubkey = nostr_sdk::Keys::generate().public_key();
        let token = DnsNostrToken::new(label, new_pubkey);
        let other_a = section(b"other-a", &[b"1"]);
        let other_b = section(b"other-b", &[b"2"]);
        let base = Inscription {
            label: name_token::Label::try_from(b"alice".as_slice()).unwrap(),
            sections: vec![
                other_a.clone(),
                section(b"dns-nostr", &[old_pubkey_1.to_bytes().as_slice()]),
                other_b.clone(),
                section(b"dns-nostr", &[old_pubkey_2.to_bytes().as_slice()]),
                section(b"dns-nostr", &[]),
            ],
        };

        let updated = token.apply_to_inscription(&base);
        assert_eq!(
            updated.sections,
            vec![other_a, token.dns_nostr_section(), other_b]
        );
    }
}
