use bdk_wallet::chain::BlockId;
use bitcoin::{OutPoint, TxOut};
use dns_nostr_token::dns_nostr_token::DnsNostrToken;
use name_token::inscription::Inscription;

/// Lifecycle status of a wallet-owned Name-Token UTXO.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenOutputStatus {
    Pending,
    Confirmed {
        block_id: BlockId,
        blockindex: usize,
    },
    Spent {
        confirmed_block_id: BlockId,
        confirmed_blockindex: usize,
        spent_block_id: BlockId,
    },
    Evicted {
        evicted_at: u64,
    },
}

/// Persisted Name-Token UTXO owned by `DnsNostrWallet` on chain `m/44'/coin'/0'/0x6E616D65/i`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NameTokenOutput {
    pub outpoint: OutPoint,
    pub txout: TxOut,
    pub derivation_index: u32,
    pub status: TokenOutputStatus,
}

impl NameTokenOutput {
    pub fn is_unspent_active(&self) -> bool {
        matches!(
            self.status,
            TokenOutputStatus::Pending | TokenOutputStatus::Confirmed { .. }
        )
    }

    pub fn is_confirmed_unspent(&self) -> bool {
        matches!(self.status, TokenOutputStatus::Confirmed { .. })
    }

    pub fn inscription(&self) -> Option<Inscription> {
        Inscription::from_txout(&self.txout)
    }

    pub fn dns_nostr_token(&self) -> Option<DnsNostrToken> {
        self.inscription()
            .and_then(|inscription| DnsNostrToken::try_from_inscription(&inscription).ok())
    }
}

/// Pending token-table mutations staged on `DnsNostrWallet` for atomic persistence.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct StagedTokenChanges {
    pub next_derivation_index: Option<u32>,
    pub upserted_outputs: Vec<NameTokenOutput>,
}

impl StagedTokenChanges {
    pub fn is_empty(&self) -> bool {
        self.next_derivation_index.is_none() && self.upserted_outputs.is_empty()
    }

    pub fn stage_upsert(&mut self, output: NameTokenOutput) {
        if let Some(existing) = self
            .upserted_outputs
            .iter_mut()
            .find(|existing| existing.outpoint == output.outpoint)
        {
            *existing = output;
        } else {
            self.upserted_outputs.push(output);
        }
    }
}

/// Confirmation status of an active owned Name-Token in read projections.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveTokenStatus {
    Pending,
    Confirmed { block_height: u32, confirmations: u32 },
}

/// Global First-is-Root validity status of an active owned Name-Token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenValidityStatus {
    Valid,
    NonRoot,
    Pending,
}

/// Pure domain read projection of an active owned Name-Token UTXO.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnedNameToken {
    pub label: name_token::label::Label,
    pub outpoint: OutPoint,
    pub status: ActiveTokenStatus,
    pub nostr_pubkey: Option<nostr_sdk::PublicKey>,
}

/// Owned Name-Token enriched with global First-is-Root validity status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedNameToken {
    pub token: OwnedNameToken,
    pub validity: TokenValidityStatus,
}

#[cfg(test)]
mod test_name_token_output {
    use super::*;
    use bitcoin::hashes::Hash;
    use bitcoin::{Amount, BlockHash, PubkeyHash, ScriptBuf, Txid};
    use dns_nostr_token::label::Label as DnsLabel;
    use name_token::inscription::InscriptionSection;
    use name_token::label::Label as NameLabel;
    use name_token::script_push::ScriptPush;

    fn sample_token_output(seed: u8, status: TokenOutputStatus) -> (NameTokenOutput, DnsNostrToken) {
        let token = DnsNostrToken::new(
            DnsLabel::new("alice").unwrap(),
            nostr_sdk::Keys::generate().public_key(),
        );
        let locking_script = ScriptBuf::new_p2pkh(&PubkeyHash::from_byte_array([seed; 20]));
        let script_pubkey = token.to_script_pubkey(&locking_script).unwrap();
        let output = NameTokenOutput {
            outpoint: OutPoint {
                txid: Txid::from_byte_array([seed; 32]),
                vout: 0,
            },
            txout: TxOut {
                value: script_pubkey.minimal_non_dust(),
                script_pubkey,
            },
            derivation_index: u32::from(seed),
            status,
        };
        (output, token)
    }

    fn output_with_inscription(seed: u8, inscription: &Inscription) -> NameTokenOutput {
        let locking_script = ScriptBuf::new_p2pkh(&PubkeyHash::from_byte_array([seed; 20]));
        let script_pubkey = inscription.to_script_pubkey(&locking_script).unwrap();
        NameTokenOutput {
            outpoint: OutPoint {
                txid: Txid::from_byte_array([seed; 32]),
                vout: 0,
            },
            txout: TxOut {
                value: script_pubkey.minimal_non_dust(),
                script_pubkey,
            },
            derivation_index: u32::from(seed),
            status: TokenOutputStatus::Pending,
        }
    }

    #[test]
    fn status_predicates_reflect_pending_confirmed_spent_and_evicted_statuses() {
        let (pending, _) = sample_token_output(1, TokenOutputStatus::Pending);
        assert!(pending.is_unspent_active());
        assert!(!pending.is_confirmed_unspent());

        let confirmed_block = BlockId {
            height: 10,
            hash: BlockHash::from_byte_array([2; 32]),
        };
        let (confirmed, _) = sample_token_output(
            2,
            TokenOutputStatus::Confirmed {
                block_id: confirmed_block,
                blockindex: 1,
            },
        );
        assert!(confirmed.is_unspent_active());
        assert!(confirmed.is_confirmed_unspent());

        let (spent, _) = sample_token_output(
            3,
            TokenOutputStatus::Spent {
                confirmed_block_id: confirmed_block,
                confirmed_blockindex: 1,
                spent_block_id: BlockId {
                    height: 11,
                    hash: BlockHash::from_byte_array([3; 32]),
                },
            },
        );
        assert!(!spent.is_unspent_active());
        assert!(!spent.is_confirmed_unspent());

        let (evicted, _) = sample_token_output(4, TokenOutputStatus::Evicted { evicted_at: 1234 });
        assert!(!evicted.is_unspent_active());
        assert!(!evicted.is_confirmed_unspent());
    }

    #[test]
    fn inscription_and_dns_nostr_token_handle_dns_name_only_non_dns_and_plain_scripts() {
        let (dns_output, expected_token) = sample_token_output(4, TokenOutputStatus::Pending);
        assert_eq!(dns_output.dns_nostr_token(), Some(expected_token.clone()));
        assert_eq!(
            dns_output.inscription().unwrap().label.as_bytes(),
            expected_token.label.as_bytes()
        );

        let name_only_inscription = Inscription {
            label: NameLabel::try_new(b"bob".to_vec()).unwrap(),
            sections: vec![],
        };
        let name_only_output = output_with_inscription(5, &name_only_inscription);
        assert_eq!(name_only_output.inscription(), Some(name_only_inscription));
        assert_eq!(name_only_output.dns_nostr_token(), None);

        let non_dns_with_section = Inscription {
            label: NameLabel::try_new(b"ALICE".to_vec()).unwrap(),
            sections: vec![InscriptionSection::new(
                ScriptPush::try_from_bytes(b"dns-nostr".to_vec()).unwrap(),
                vec![ScriptPush::try_from_bytes(
                    nostr_sdk::Keys::generate().public_key().to_bytes().to_vec(),
                )
                .unwrap()],
            )],
        };
        let non_dns_output = output_with_inscription(6, &non_dns_with_section);
        assert_eq!(non_dns_output.inscription(), Some(non_dns_with_section));
        assert_eq!(non_dns_output.dns_nostr_token(), None);

        let plain = NameTokenOutput {
            outpoint: OutPoint {
                txid: Txid::from_byte_array([7; 32]),
                vout: 0,
            },
            txout: TxOut {
                value: Amount::from_sat(1_000),
                script_pubkey: ScriptBuf::new_p2pkh(&PubkeyHash::all_zeros()),
            },
            derivation_index: 0,
            status: TokenOutputStatus::Pending,
        };
        assert_eq!(plain.inscription(), None);
        assert_eq!(plain.dns_nostr_token(), None);
    }

    #[test]
    fn stage_upsert_deduplicates_by_outpoint_and_updates_in_place() {
        let mut staged = StagedTokenChanges::default();
        assert!(staged.is_empty());

        let (first, _) = sample_token_output(1, TokenOutputStatus::Pending);
        let (second, _) = sample_token_output(2, TokenOutputStatus::Pending);
        staged.stage_upsert(first.clone());
        staged.stage_upsert(second.clone());
        assert!(!staged.is_empty());
        assert_eq!(staged.upserted_outputs.len(), 2);

        let mut updated_first = first;
        updated_first.status = TokenOutputStatus::Confirmed {
            block_id: BlockId {
                height: 42,
                hash: BlockHash::from_byte_array([0x42; 32]),
            },
            blockindex: 3,
        };
        staged.stage_upsert(updated_first.clone());

        assert_eq!(staged.upserted_outputs.len(), 2);
        assert_eq!(staged.upserted_outputs[0], updated_first);
        assert_eq!(staged.upserted_outputs[1], second);
    }
}
