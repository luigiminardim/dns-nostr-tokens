use bdk_wallet::chain::BlockId;
use bitcoin::{OutPoint, TxOut};
use dns_nostr_token::dns_nostr_token::DnsNostrToken;

/// Lifecycle status of a wallet-owned DNS-Nostr Token UTXO.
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

/// Persisted Token UTXO owned by `DnsNostrWallet` on chain `m/44'/coin'/0'/0x6E616D65/i`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DnsNostrTokenOutput {
    pub outpoint: OutPoint,
    pub txout: TxOut,
    pub derivation_index: u32,
    pub status: TokenOutputStatus,
}

impl DnsNostrTokenOutput {
    pub fn is_unspent_active(&self) -> bool {
        matches!(
            self.status,
            TokenOutputStatus::Pending | TokenOutputStatus::Confirmed { .. }
        )
    }

    pub fn is_confirmed_unspent(&self) -> bool {
        matches!(self.status, TokenOutputStatus::Confirmed { .. })
    }

    pub fn dns_nostr_token(&self) -> Option<DnsNostrToken> {
        DnsNostrToken::try_from_txout(&self.txout)
    }
}

/// Pending token-table mutations staged on `DnsNostrWallet` for atomic persistence.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct StagedTokenChanges {
    pub next_derivation_index: Option<u32>,
    pub upserted_outputs: Vec<DnsNostrTokenOutput>,
}

impl StagedTokenChanges {
    pub fn is_empty(&self) -> bool {
        self.next_derivation_index.is_none() && self.upserted_outputs.is_empty()
    }

    pub fn stage_upsert(&mut self, output: DnsNostrTokenOutput) {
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

#[cfg(test)]
mod test_dns_nostr_token_output {
    use super::*;
    use bitcoin::hashes::Hash;
    use bitcoin::{Amount, BlockHash, PubkeyHash, ScriptBuf, Txid};
    use dns_nostr_token::label::Label;

    fn sample_token_output(seed: u8, status: TokenOutputStatus) -> (DnsNostrTokenOutput, DnsNostrToken) {
        let token = DnsNostrToken::new(
            Label::new("alice").unwrap(),
            nostr_sdk::Keys::generate().public_key(),
        );
        let locking_script = ScriptBuf::new_p2pkh(&PubkeyHash::from_byte_array([seed; 20]));
        let script_pubkey = token.to_script_pubkey(&locking_script).unwrap();
        let output = DnsNostrTokenOutput {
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
    fn dns_nostr_token_parses_inscribed_txout_and_returns_none_for_plain_script() {
        let (output, expected_token) = sample_token_output(4, TokenOutputStatus::Pending);
        assert_eq!(output.dns_nostr_token(), Some(expected_token));

        let plain = DnsNostrTokenOutput {
            outpoint: OutPoint {
                txid: Txid::from_byte_array([5; 32]),
                vout: 0,
            },
            txout: TxOut {
                value: Amount::from_sat(1_000),
                script_pubkey: ScriptBuf::new_p2pkh(&PubkeyHash::all_zeros()),
            },
            derivation_index: 0,
            status: TokenOutputStatus::Pending,
        };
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
