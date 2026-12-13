use crate::{
    script_push::{ScriptPush, MAX_SCRIPT_ELEMENT_SIZE},
    Label,
};
use bitcoin::{
    opcodes::{
        all::{OP_ENDIF, OP_IF, OP_NOP, OP_PUSHNUM_16},
        OP_FALSE,
    },
    script::{Instruction, Instructions},
    Script, ScriptBuf, TxOut,
};
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InscriptionScriptError {
    MalformedLockingScript,
    ExceedsMaxElementSize { len: usize, max: usize },
    ExceedsMaxScriptSize { len: usize, max: usize },
    ExceedsMaxOps { count: usize, max: usize },
}

impl fmt::Display for InscriptionScriptError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MalformedLockingScript => write!(formatter, "locking script is malformed"),
            Self::ExceedsMaxElementSize { len, max } => write!(
                formatter,
                "locking script push of {len} bytes exceeds maximum element size of {max} bytes"
            ),
            Self::ExceedsMaxScriptSize { len, max } => write!(
                formatter,
                "combined script of {len} bytes exceeds maximum script size of {max} bytes"
            ),
            Self::ExceedsMaxOps { count, max } => write!(
                formatter,
                "combined script has {count} non-push opcodes, exceeding maximum of {max}"
            ),
        }
    }
}

impl std::error::Error for InscriptionScriptError {}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct InscriptionSection {
    pub protocol: ScriptPush,
    pub arguments: Vec<ScriptPush>,
}

impl InscriptionSection {
    pub fn new(protocol: ScriptPush, arguments: Vec<ScriptPush>) -> Self {
        Self {
            protocol,
            arguments,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Inscription {
    pub label: Label,
    pub sections: Vec<InscriptionSection>,
}

impl Inscription {
    pub fn from_txout_with_locking_script(txout: &TxOut) -> Option<(Inscription, &Script)> {
        let mut instructions = txout.script_pubkey.instructions();
        let (label, sections) = Self::parse_inscription(&mut instructions)?;
        Some((Inscription { label, sections }, instructions.as_script()))
    }

    pub fn from_txout(txout: &TxOut) -> Option<Inscription> {
        Self::from_txout_with_locking_script(txout).map(|(inscription, _)| inscription)
    }

    pub fn to_script_pubkey(
        &self,
        locking_script: &Script,
    ) -> Result<ScriptBuf, InscriptionScriptError> {
        const MAX_SCRIPT_SIZE: usize = 10_000;
        const MAX_OPS_PER_SCRIPT: usize = 201;

        let locking_ops = Self::validate_locking_script(locking_script)?;
        let combined = self.assemble_script(locking_script);

        if combined.len() > MAX_SCRIPT_SIZE {
            return Err(InscriptionScriptError::ExceedsMaxScriptSize {
                len: combined.len(),
                max: MAX_SCRIPT_SIZE,
            });
        }

        // Envelope non-push opcodes: OP_IF + OP_ENDIF + one OP_NOP per section.
        let total_ops = 2 + self.sections.len() + locking_ops;
        if total_ops > MAX_OPS_PER_SCRIPT {
            return Err(InscriptionScriptError::ExceedsMaxOps {
                count: total_ops,
                max: MAX_OPS_PER_SCRIPT,
            });
        }

        Ok(combined)
    }

    fn validate_locking_script(locking_script: &Script) -> Result<usize, InscriptionScriptError> {
        let mut non_push_ops = 0usize;
        for instruction in locking_script.instructions() {
            match instruction {
                Ok(Instruction::PushBytes(push_bytes)) => {
                    if push_bytes.len() > MAX_SCRIPT_ELEMENT_SIZE {
                        return Err(InscriptionScriptError::ExceedsMaxElementSize {
                            len: push_bytes.len(),
                            max: MAX_SCRIPT_ELEMENT_SIZE,
                        });
                    }
                }
                Ok(Instruction::Op(opcode)) => {
                    if opcode.to_u8() > OP_PUSHNUM_16.to_u8() {
                        non_push_ops += 1;
                    }
                }
                Err(_) => return Err(InscriptionScriptError::MalformedLockingScript),
            }
        }
        Ok(non_push_ops)
    }

    fn assemble_script(&self, locking_script: &Script) -> ScriptBuf {
        let mut envelope = ScriptBuf::new();
        envelope.push_opcode(OP_FALSE);
        envelope.push_opcode(OP_IF);
        envelope.push_slice(b"name");
        envelope.push_slice(self.label.as_push_bytes());

        for section in &self.sections {
            envelope.push_opcode(OP_NOP);
            envelope.push_slice(section.protocol.as_push_bytes());
            for argument in &section.arguments {
                envelope.push_slice(argument.as_push_bytes());
            }
        }
        envelope.push_opcode(OP_ENDIF);

        let mut bytes = envelope.into_bytes();
        bytes.extend_from_slice(locking_script.as_bytes());
        ScriptBuf::from_bytes(bytes)
    }

    fn parse_inscription(
        instructions: &mut Instructions,
    ) -> Option<(Label, Vec<InscriptionSection>)> {
        let (label, has_more) = Self::parse_header(instructions)?;
        let mut sections: Vec<InscriptionSection> = Vec::new();
        if !has_more {
            return Some((label, sections));
        }
        loop {
            let (section, has_more) = Self::parse_section(instructions)?;
            sections.push(section);
            if !has_more {
                break;
            }
        }
        Some((label, sections))
    }

    /// Parse the inscription header.
    /// If the header is not valid, return `None`.
    /// If the header is valid, return the label and a boolean indicating if there is more to parse.
    fn parse_header(instructions: &mut Instructions) -> Option<(Label, bool)> {
        match instructions.next()? {
            Ok(Instruction::PushBytes(push_bytes)) if push_bytes.is_empty() => {}
            _ => return None,
        }
        match instructions.next()? {
            Ok(Instruction::Op(OP_IF)) => {}
            _ => return None,
        }
        let (header_section, has_more) = Self::parse_section(instructions)?;
        if header_section.protocol != b"name" {
            return None;
        }
        let label = header_section.arguments.first()?;
        Some((Label::from(label.clone()), has_more))
    }

    /// Parse a section from the instructions.
    /// If the section is not valid, return `None`.
    /// If the section is valid, return the section and a boolean indicating if there is more to parse.
    fn parse_section(instructions: &mut Instructions) -> Option<(InscriptionSection, bool)> {
        let protocol = match instructions.next()? {
            Ok(Instruction::PushBytes(push_bytes)) => {
                ScriptPush::try_from(push_bytes.as_bytes()).ok()?
            }
            _ => return None,
        };
        let mut arguments: Vec<ScriptPush> = Vec::new();
        for instruction in instructions {
            match instruction {
                Ok(Instruction::PushBytes(push_bytes)) => {
                    arguments.push(ScriptPush::try_from(push_bytes.as_bytes()).ok()?);
                }
                Ok(Instruction::Op(op)) if op == OP_NOP || op == OP_ENDIF => {
                    let has_more = op == OP_NOP;
                    return Some((InscriptionSection::new(protocol, arguments), has_more));
                }
                _ => {
                    return None;
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod test_inscription {
    use super::*;
    use bitcoin::{
        hashes::{hash160, Hash},
        opcodes::all::{OP_CHECKSIG, OP_DUP, OP_EQUALVERIFY, OP_HASH160, OP_NOP},
        Amount, PubkeyHash, ScriptHash, WPubkeyHash,
    };

    fn p2pkh_locking_script() -> ScriptBuf {
        ScriptBuf::new_p2pkh(&PubkeyHash::from_raw_hash(hash160::Hash::all_zeros()))
    }

    #[test]
    fn should_round_trip_multi_section_inscription_via_to_script_pubkey() {
        let p2pkh_script = p2pkh_locking_script();
        let pubkey_bytes: [u8; 32] = [
            0xff, 0xf7, 0x9a, 0xc1, 0xea, 0x96, 0x51, 0x30, 0x4e, 0xd4, 0xb7, 0x1a, 0x05, 0x43,
            0x72, 0xad, 0x5a, 0x26, 0x2b, 0xe6, 0x12, 0xdd, 0xa0, 0x58, 0x8a, 0xeb, 0x84, 0x61,
            0x77, 0xbd, 0x29, 0xe2,
        ];
        let expected = Inscription {
            label: Label::try_from(b"label".as_slice()).unwrap(),
            sections: vec![
                InscriptionSection::new(
                    ScriptPush::try_from(b"protocol-0".as_slice()).unwrap(),
                    vec![
                        ScriptPush::try_from(b"arg1".as_slice()).unwrap(),
                        ScriptPush::try_from(b"arg2".as_slice()).unwrap(),
                    ],
                ),
                InscriptionSection::new(
                    ScriptPush::try_from(b"dns-nostr".as_slice()).unwrap(),
                    vec![ScriptPush::try_from(pubkey_bytes.as_slice()).unwrap()],
                ),
            ],
        };

        let script_pubkey = expected.to_script_pubkey(&p2pkh_script).unwrap();
        assert!(script_pubkey
            .as_bytes()
            .ends_with(p2pkh_script.as_bytes()));

        let txout = TxOut {
            value: Amount::from_sat(0),
            script_pubkey,
        };
        let parsed = Inscription::from_txout(&txout).unwrap();
        assert_eq!(parsed, expected);
    }

    #[test]
    fn should_round_trip_boundary_payload_sizes_and_single_byte_numeric_values() {
        let locking_script = p2pkh_locking_script();
        let mut payloads: Vec<Vec<u8>> = vec![
            vec![],
            vec![0x00],
            vec![0x81],
            vec![0x42; 76],
            vec![0x43; 256],
            vec![0x44; MAX_SCRIPT_ELEMENT_SIZE],
        ];
        for byte in 0x01u8..=0x10 {
            payloads.push(vec![byte]);
        }

        for payload in payloads {
            let expected = Inscription {
                label: Label::try_from(payload.as_slice()).unwrap(),
                sections: vec![InscriptionSection::new(
                    ScriptPush::try_from(payload.as_slice()).unwrap(),
                    vec![ScriptPush::try_from(payload.as_slice()).unwrap()],
                )],
            };
            let script_pubkey = expected.to_script_pubkey(&locking_script).unwrap();
            let parsed = Inscription::from_txout(&TxOut {
                value: Amount::from_sat(1_000),
                script_pubkey,
            })
            .expect("boundary payload must round-trip cleanly");
            assert_eq!(parsed, expected);
        }
    }

    #[test]
    fn should_ignore_on_chain_inscription_with_oversized_push() {
        // Manually construct OP_FALSE OP_IF "name" <521-byte OP_PUSHDATA2 push> OP_ENDIF
        let mut bytes = vec![OP_FALSE.to_u8(), OP_IF.to_u8(), 4];
        bytes.extend_from_slice(b"name");
        bytes.push(0x4d); // OP_PUSHDATA2
        bytes.extend_from_slice(&(521u16).to_le_bytes());
        bytes.extend(std::iter::repeat(0xaa).take(521));
        bytes.push(OP_ENDIF.to_u8());

        let txout = TxOut {
            value: Amount::from_sat(1_000),
            script_pubkey: ScriptBuf::from_bytes(bytes),
        };
        assert_eq!(Inscription::from_txout(&txout), None);
    }

    #[test]
    fn should_accept_empty_and_arbitrary_locking_scripts() {
        let inscription = Inscription {
            label: Label::try_from(b"alice".as_slice()).unwrap(),
            sections: vec![],
        };

        let p2tr_script = {
            let mut b = vec![0x51, 0x20];
            b.extend_from_slice(&[0x11; 32]);
            ScriptBuf::from_bytes(b)
        };
        let locking_scripts = [
            ScriptBuf::new(),
            p2pkh_locking_script(),
            ScriptBuf::new_p2wpkh(&WPubkeyHash::all_zeros()),
            p2tr_script,
            ScriptBuf::new_p2sh(&ScriptHash::all_zeros()),
        ];

        for locking_script in locking_scripts {
            let combined = inscription
                .to_script_pubkey(&locking_script)
                .expect("any well-formed locking script should be allowed");
            assert!(combined.as_bytes().ends_with(locking_script.as_bytes()));
            let parsed = Inscription::from_txout(&TxOut {
                value: Amount::from_sat(1_000),
                script_pubkey: combined,
            });
            assert_eq!(parsed, Some(inscription.clone()));
        }
    }

    #[test]
    fn should_reject_malformed_and_oversized_locking_script_pushes() {
        let inscription = Inscription {
            label: Label::try_from(b"alice".as_slice()).unwrap(),
            sections: vec![],
        };

        // Truncated push claiming 10 bytes with only 2 present
        let malformed = ScriptBuf::from_bytes(vec![0x0a, 0x01, 0x02]);
        assert_eq!(
            inscription.to_script_pubkey(&malformed),
            Err(InscriptionScriptError::MalformedLockingScript)
        );

        // Locking script with a 521-byte OP_PUSHDATA2 element
        let mut oversized_lock = vec![0x4d];
        oversized_lock.extend_from_slice(&(521u16).to_le_bytes());
        oversized_lock.extend(std::iter::repeat(0xbb).take(521));
        oversized_lock.push(OP_CHECKSIG.to_u8());
        assert_eq!(
            inscription.to_script_pubkey(&ScriptBuf::from_bytes(oversized_lock)),
            Err(InscriptionScriptError::ExceedsMaxElementSize {
                len: 521,
                max: MAX_SCRIPT_ELEMENT_SIZE,
            })
        );
    }

    #[test]
    fn should_reject_scripts_exceeding_max_size_or_max_ops() {
        let locking_script = p2pkh_locking_script();

        // > 10,000 bytes: 20 arguments of 520 bytes = 10,400+ bytes
        let oversized_inscription = Inscription {
            label: Label::try_from(b"alice".as_slice()).unwrap(),
            sections: vec![InscriptionSection::new(
                ScriptPush::try_from(b"blob".as_slice()).unwrap(),
                vec![ScriptPush::try_from(vec![0x11; 520]).unwrap(); 20],
            )],
        };
        assert!(matches!(
            oversized_inscription.to_script_pubkey(&locking_script),
            Err(InscriptionScriptError::ExceedsMaxScriptSize { max: 10_000, .. })
        ));

        // > 201 static non-push opcodes: envelope has 2 (OP_IF, OP_ENDIF) + 198 sections (198 OP_NOP)
        // + P2PKH has 4 (OP_DUP, OP_HASH160, OP_EQUALVERIFY, OP_CHECKSIG) = 204 > 201.
        let many_sections = Inscription {
            label: Label::try_from(b"alice".as_slice()).unwrap(),
            sections: vec![
                InscriptionSection::new(
                    ScriptPush::try_from(b"p".as_slice()).unwrap(),
                    vec![],
                );
                198
            ],
        };
        assert_eq!(
            many_sections.to_script_pubkey(&locking_script),
            Err(InscriptionScriptError::ExceedsMaxOps {
                count: 204,
                max: 201,
            })
        );

        // Also check non-push ops inside locking script count toward the 201 cap.
        let mut nop_heavy_lock = vec![OP_NOP.to_u8(); 198];
        nop_heavy_lock.extend_from_slice(&[
            OP_DUP.to_u8(),
            OP_HASH160.to_u8(),
            OP_EQUALVERIFY.to_u8(),
            OP_CHECKSIG.to_u8(),
        ]);
        let simple = Inscription {
            label: Label::try_from(b"alice".as_slice()).unwrap(),
            sections: vec![],
        };
        assert_eq!(
            simple.to_script_pubkey(&ScriptBuf::from_bytes(nop_heavy_lock)),
            Err(InscriptionScriptError::ExceedsMaxOps {
                count: 204,
                max: 201,
            })
        );
    }

    #[test]
    fn from_txout_with_locking_script_returns_exact_post_endif_slice() {
        let p2pkh = p2pkh_locking_script();
        let inscription = Inscription {
            label: Label::try_from(b"alice".as_slice()).unwrap(),
            sections: vec![],
        };
        let txout = TxOut {
            value: Amount::from_sat(1_000),
            script_pubkey: inscription.to_script_pubkey(&p2pkh).unwrap(),
        };

        let (parsed, locking_script) = Inscription::from_txout_with_locking_script(&txout)
            .expect("valid inscription should parse");
        assert_eq!(parsed, inscription);
        assert_eq!(locking_script.as_bytes(), p2pkh.as_bytes());
    }

    #[test]
    fn from_txout_with_locking_script_preserves_intervening_op_return() {
        use bitcoin::opcodes::all::OP_RETURN;

        let p2pkh = p2pkh_locking_script();
        let inscription = Inscription {
            label: Label::try_from(b"alice".as_slice()).unwrap(),
            sections: vec![],
        };
        let mut forged_locking = vec![OP_RETURN.to_u8()];
        forged_locking.extend_from_slice(p2pkh.as_bytes());
        let txout = TxOut {
            value: Amount::from_sat(1_000),
            script_pubkey: inscription
                .to_script_pubkey(&ScriptBuf::from_bytes(forged_locking.clone()))
                .unwrap(),
        };

        let (parsed, locking_script) = Inscription::from_txout_with_locking_script(&txout)
            .expect("inscription before OP_RETURN should still parse");
        assert_eq!(parsed, inscription);
        assert_eq!(locking_script.as_bytes(), forged_locking.as_slice());
        assert_eq!(locking_script.len(), 26);
        assert_eq!(locking_script.as_bytes()[0], OP_RETURN.to_u8());
    }

    #[test]
    fn from_txout_with_locking_script_handles_multi_section_and_non_minimal_push() {
        let p2pkh = p2pkh_locking_script();
        let mut raw = vec![
            OP_FALSE.to_u8(),
            OP_IF.to_u8(),
            0x4c, // OP_PUSHDATA1 (non-minimal for 4-byte push)
            4,
        ];
        raw.extend_from_slice(b"name");
        raw.extend_from_slice(&[0x4c, 5]); // OP_PUSHDATA1 for "alice"
        raw.extend_from_slice(b"alice");
        raw.push(OP_NOP.to_u8());
        raw.push(6);
        raw.extend_from_slice(b"custom");
        raw.push(3);
        raw.extend_from_slice(b"arg");
        raw.push(OP_ENDIF.to_u8());
        raw.extend_from_slice(p2pkh.as_bytes());

        let txout = TxOut {
            value: Amount::from_sat(1_000),
            script_pubkey: ScriptBuf::from_bytes(raw),
        };
        let (parsed, locking_script) = Inscription::from_txout_with_locking_script(&txout)
            .expect("multi-section non-minimal inscription should parse");
        assert_eq!(parsed.label.as_bytes(), b"alice");
        assert_eq!(parsed.sections.len(), 1);
        assert_eq!(parsed.sections[0].protocol.as_bytes(), b"custom");
        assert_eq!(locking_script.as_bytes(), p2pkh.as_bytes());
    }
}
