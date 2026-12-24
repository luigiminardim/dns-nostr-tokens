# Domain Model — DNS-Nostr Tokens

> **This is the canonical reference for the ubiquitous language and high-level
> domain model.** Every domain term used in code, tests, and conversation must
> be defined here. If a term is missing or wrong, update this file first.

---

## Ubiquitous Language

| Term | Definition |
|------|------------|
| **Name-Token** | ([`name_token.rs`](../name_token/src/name_token.rs)) A Bitcoin UTXO whose `scriptPubKey` contains an `OP_FALSE OP_IF … OP_ENDIF` inscription with a `"name"` header and a **Label**. Represents ownership of a unique name on the blockchain, modeled as an event-sourced sequence of `NameTokenEvent`s. |
| **ScriptPush** | ([`script_push.rs`](../name_token/src/script_push.rs)) A validated byte vector enforcing Bitcoin's `<= 520`-byte script-push limit (`MAX_SCRIPT_ELEMENT_SIZE`) at construction and deserialization while preserving `Vec<u8>` JSON integer-array `serde` encoding. Used by `name_token::Label` and `InscriptionSection`. |
| **Label** | ([`name_token/src/label.rs`](../name_token/src/label.rs), [`dns_nostr_token/src/label.rs`](../dns_nostr_token/src/label.rs)) The name inscribed inside a Name-Token (e.g., `blog`). A `ScriptPush`-backed byte sequence (`<= 520` bytes) in `name_token`; validated RFC-1034 lowercase ASCII string (`<= 63` bytes) in `dns_nostr_token`. Labels are unique within the system — **First-is-Root Uniqueness** resolves conflicts. |
| **Position** | ([`position.rs`](../name_token/src/position.rs)) The on-chain location of a Name-Token event: `(BlockId { height, hash }, blockindex, OutPoint { txid, vout })`, ordered field-wise. |
| **NameTokenEvent** | ([`name_token.rs`](../name_token/src/name_token.rs)) A lifecycle event recorded on a `NameToken`: `Minted { position, inscription }`, `Updated { position, inscription }`, or `Revoked { position }`. |
| **Inscription** | ([`inscription.rs`](../name_token/src/inscription.rs)) The `OP_FALSE OP_IF … OP_ENDIF` data envelope embedded in a UTXO's `scriptPubKey`. Validated for a `"name"` header, carrying a `Label` and zero or more **Inscription Sections**. Parses via `Inscription::from_txout` / `Inscription::from_txout_with_locking_script` (returning the exact trailing `&Script` after `OP_ENDIF` and ignoring `> 520`-byte script pushes) and serializes ahead of any caller-chosen locking script (including empty) via `Inscription::to_script_pubkey` (enforcing Bitcoin consensus script limits). |
| **Inscription Section** | ([`inscription.rs`](../name_token/src/inscription.rs)) A typed segment (`InscriptionSection`) within an Inscription, separated by `OP_NOP`. Each section has a `protocol: ScriptPush` identifier (e.g., `b"dns-nostr"`) and protocol-specific `arguments: Vec<ScriptPush>`. |
| **DNS-Nostr Token** | ([`dns_nostr_token.rs`](../dns_nostr_token/src/dns_nostr_token.rs)) A Name-Token (`DnsNostrToken`) whose Label conforms to DNS rules and that contains a `"dns-nostr"` Inscription Section whose first argument is a 32-byte raw Nostr public key (`nostr_sdk::PublicKey`). Converts to/from `Inscription` and `TxOut` (`try_from_txout`, `try_from_txout_with_locking_script`), applies section-preserving `dns-nostr` updates (`apply_to_inscription`), builds `<inscription> <locking_script>` via `to_script_pubkey`, and verifies Same-Index Chain mint layouts via `verify_mint_transaction`. |
| **First-is-Root Uniqueness** | ([`NameToken::select_root_token`](../name_token/src/name_token.rs)) The conflict-resolution rule (also called **First Confirmed Rule**): among competing non-revoked Name-Tokens for the same Label, the earliest confirmed one (smallest `first_position()`) wins. |
| **Update** | ([`NameToken::update`](../name_token/src/name_token.rs)) Spending a Name-Token's UTXO and creating a new UTXO with the same Label in the same transaction. Continuity via Same-Index Chain (`process_same_index_chain`): the Nth input must correspond to the Nth output. |
| **Revocation** | ([`NameToken::revoke`](../name_token/src/name_token.rs)) Spending a Name-Token's UTXO without creating a new inscription for that Label at the same output index. Appends `NameTokenEvent::Revoked`; under First-is-Root Uniqueness the next earliest competing non-revoked token is promoted to root if one exists, otherwise the Label becomes unowned. |
| **Valid Name-Token** | The Name-Token selected by the First-is-Root Uniqueness rule for a given Label — the one the system treats as authoritative. |
| **Zone** | ([`nostr_authority.rs`](../dns_nostr_server/src/nostr_authority.rs)) The DNS domain under which subdomains are resolved (e.g., `nostr.dns.name.`). Labels become subdomains of this zone. |
| **Name-Token Service** | ([`name_token_service.rs`](../name_token/src/name_token_service.rs)) Synchronous, fallible domain service (`NameTokenService`) that applies confirmed blocks and handles reorgs (`apply_block_connected_to`), tracks the chain tip (`tip`) and genesis hash (`genesis_hash`), resolves a Label to its Valid Name-Token (`get_name_token`), and lists all indexed Name-Tokens for a validated `Label` (`get_name_tokens`). |
| **Name-Token Repository** | ([`name_token_repository.rs`](../name_token/src/name_token_repository.rs)) Synchronous, fallible port (`NameTokenRepository` trait, returning `Result<_, NameTokenRepositoryError>`) defined by the domain and implemented by outer layers ([`InMemoryNameTokenRepository`](../name_token/src/in_memory_name_token_repository.rs), [`SqliteNameTokenRepository`](../name_token/src/sqlite/sqlite_name_token_repository.rs)); stores Name-Tokens and chain checkpoints (`Vec<BlockId>`), supporting atomic block updates (`save_block_updates`) and reorg rollbacks (`undo_block_updates`). |
| **NameTokenRepositoryError** | ([`name_token_repository.rs`](../name_token/src/name_token_repository.rs)) Domain error enum (`CorruptedState(String)`, `Storage(String)`) returned by `NameTokenRepository` implementations. |
| **DNS-Nostr Service** | ([`dns_nostr_service.rs`](../dns_nostr_token/src/dns_nostr_service.rs)) Synchronous, fallible domain service (`DnsNostrService`) wrapping `NameTokenService` that resolves a validated `Label` into a `DnsNostrToken` (`get_token`). |
| **NameTokenAddress** | ([`name_token_address.rs`](../dns_nostr_wallet/src/domain/name_token_address.rs)) Network-validated value object representing a Name-Token receive address (`name-token:<p2pkh-address>`), rejecting whitespace, missing/non-lowercase prefixes, wrong-network addresses, and non-`P2PKH` types. |
| **DnsNostrWallet** | ([`dns_nostr_wallet.rs`](../dns_nostr_wallet/src/domain/dns_nostr_wallet.rs)) An in-memory wallet aggregate root wrapping `bdk_wallet::Wallet` for BIP 84 address management (`reveal_next_bitcoin_address`), non-incrementing Name-Token receive address derivation (`current_token_address`), confirmed-block generic `Inscription` discovery/spend/reorg reconciliation (`apply_block_connected_to` with lazy gap-limit `TokenScriptLookahead` and `local_chain()` reconciliation), evicted-tx updates (`apply_evicted_txs`), broadcast recording (`record_broadcasted_transaction`, `record_broadcasted_mint`), spendable balance queries (`spendable_balance` unified with `unspendable_outpoints` to trust wallet-authored unconfirmed `Internal` change outputs), transaction signing (`build_and_sign_transaction`, `build_and_sign_mint_transaction` accepting `global_root: Option<&NameToken>`, `build_and_sign_transfer_transaction` selecting oldest confirmed owned token by global `first_position` and stripping protocol sections, `build_and_sign_revoke_transaction` selecting oldest confirmed owned token by global `first_position` and spending into a single mandatory non-dust BIP 84 `Internal` change output without advancing `next_token_derivation_index`, `build_and_sign_self_update_transaction` repairing `dns-nostr` while preserving other sections and keeping `next_token_derivation_index` unchanged), DNS publish planning (`prepare_dns_publish` accepting `global_root: Option<&NameToken>` and returning `DnsPublishPlan::{Ready, NeedsTokenUpdate}` with an opaque `PreparedTokenSelfUpdate`, enforcing global First-is-Root authority via `root.last_outpoint()`, blocking dynamic pending spends with `TokenPendingSpend`, and returning `TokenPendingConfirmation` for pending name-only tokens when `global_root` is `None`), owned Token UTXOs (`token_outputs`, pure `active_tokens` hiding dynamic pending spends, `next_token_derivation_index`, `has_pending_token_for_label`), and unified BDK + token staged tracking alongside `master_key: Xpriv`. Master keys and descriptors remain strictly private. |
| **TokenOutputStatus** | ([`name_token_output.rs`](../dns_nostr_wallet/src/domain/name_token_output.rs)) Algebraic lifecycle status of a wallet-owned Token UTXO: `Pending`, `Confirmed { block_id, blockindex }`, `Spent { confirmed_block_id, confirmed_blockindex, spent_block_id }`, or `Evicted { evicted_at }`. |
| **NameTokenOutput** | ([`name_token_output.rs`](../dns_nostr_wallet/src/domain/name_token_output.rs)) A wallet-owned Name-Token UTXO pairing `outpoint`, `txout`, non-hardened `derivation_index` (`m/44'/coin'/0'/0x6E616D65/i`), and `TokenOutputStatus` (`is_unspent_active`, `is_confirmed_unspent`, `inscription`, `dns_nostr_token`). |
| **ActiveTokenStatus** | ([`name_token_output.rs`](../dns_nostr_wallet/src/domain/name_token_output.rs)) Confirmation status of an active owned Name-Token in read projections: `Pending` or `Confirmed { block_height, confirmations }`. |
| **TokenValidityStatus** | ([`name_token_output.rs`](../dns_nostr_wallet/src/domain/name_token_output.rs)) Global First-is-Root validity status of an active owned Name-Token: `Valid` (matches global root `last_outpoint()`), `NonRoot` (confirmed, but another token holds the global root), or `Pending` (unconfirmed local mint). |
| **OwnedNameToken** | ([`name_token_output.rs`](../dns_nostr_wallet/src/domain/name_token_output.rs)) Pure domain read projection of an active owned Name-Token UTXO (`label: name_token::Label`, `outpoint`, `status: ActiveTokenStatus`, `nostr_pubkey: Option<PublicKey>`). |
| **ListedNameToken** | ([`name_token_output.rs`](../dns_nostr_wallet/src/domain/name_token_output.rs)) Application/read projection pairing `token: OwnedNameToken` with `validity: TokenValidityStatus`. |
| **ZoneFile** | ([`zone_file.rs`](../dns_nostr_wallet/src/domain/zone_file.rs)) Immutable validated RFC 1035 primary zone text value object (`<= 32 KiB`, `IN` class, single apex `SOA`, no `$INCLUDE`, no `CNAME` conflicts, origin-agnostic via RFC 6761 `<label>.nostr.dns.invalid.`). |
| **NostrRelayPort** | ([`nostr_relay_port.rs`](../dns_nostr_wallet/src/domain/nostr_relay_port.rs)) Synchronous outbound domain port implemented by [`NostrSdkRelayAdapter`](../dns_nostr_wallet/src/adapters/nostr_sdk_relay_adapter.rs) for publishing pre-signed Nostr events to a configured relay. |
| **BlockchainPort** | ([`blockchain_port.rs`](../dns_nostr_wallet/src/domain/blockchain_port.rs)) Synchronous domain port implemented by [`RpcBlockchainAdapter`](../dns_nostr_wallet/src/adapters/rpc_blockchain_adapter.rs) for dual-store confirmed-block + self-tx eviction sync (`sync(&self, wallet: &mut DnsNostrWallet, name_token_service: &NameTokenService)`), fee estimation (`estimate_fee_rate`), and transaction broadcast (`broadcast`). |
| **KeyDerivationPolicy** | ([`key_derivation_policy.rs`](../dns_nostr_wallet/src/domain/key_derivation_policy.rs)) Stateless domain policy encapsulating BIP 32 / BIP 44 / BIP 84 key derivation rules operating on `master_key: &Xpriv`: BIP 84 external/internal descriptors and child keys (`bitcoin_external_descriptor`, `bitcoin_internal_descriptor`, `bitcoin_key`), Name-Token UTXO chain and child keys (`name_token_utxo_chain_key`, `name_token_utxo_key` on chain `0x6E616D65`), and per-label Nostr keys (`nostr_key` via `hash31`). |
| **NameTokenWalletRepository** | ([`name_token_wallet_repository.rs`](../dns_nostr_wallet/src/domain/name_token_wallet_repository.rs)) Synchronous persistence port (`NameTokenWalletRepository` trait) defined in the wallet domain and implemented by [`SqliteNameTokenWalletRepository`](../dns_nostr_wallet/src/adapters/sqlite_name_token_wallet_repository.rs); lazily opens/creates `wallet.sqlite` (`0600` on Unix), validates stored `name_token_outputs` scripts via `Inscription::from_txout` on load, and atomically persists `dns_nostr_wallet` (`Mnemonic` + `next_token_derivation_index`), BDK `ChangeSet`, and `name_token_outputs` (including `spent_block_height` and `spent_block_hash`) inside a single SQLite transaction (`create`, `save`, `load`), clearing all staged changes only after commit succeeds. |
| **Mnemonic** | The BIP39 seed phrase (12 words when generated; 12–24 accepted on import) with an empty passphrase. Used to initialize `DnsNostrWallet` and persisted in `wallet.sqlite` (mode `0600`); never logged or printed except when generated by `wallet create`. |
| **Standard UTXO** | A wallet UTXO at a BIP 84 path (`m/84'/coin'/0'/{0,1}/i`, P2WPKH) used for ordinary funds and fees. |
| **Token UTXO** | A Name-Token UTXO owned by the wallet (P2PKH), at the custom chain `0x6E616D65` (ASCII `"name"`) under the BIP 44 purpose: `m/44'/coin'/0'/0x6E616D65/i`. Standard wallets do not scan this chain, so Token UTXOs are never spent by accident. |
| **Derivation Path** | A BIP 32 path. Bitcoin coin type is `0'` on mainnet and `1'` on testnet/signet/regtest. Nostr keys use SLIP-0044 coin type `1237'` (`m/44'/1237'/0'/0x6E616D65/hash31(label)`). |
| **hash31** | ([`key_derivation_policy.rs`](../dns_nostr_wallet/src/domain/key_derivation_policy.rs)) The per-label derivation index: first 4 bytes (big-endian) of the double SHA-256 of the Label, masked with `0x7FFFFFFF` (non-hardened). `hash31("alice") = 0x3D306425` (`1_026_581_541`). |
| **Wallet use cases** | Application-layer interactors, one per file: [`CreateWalletUsecase`](../dns_nostr_wallet/src/application/create_wallet_usecase.rs), [`ImportWalletUsecase`](../dns_nostr_wallet/src/application/import_wallet_usecase.rs), [`GetReceiveAddressUsecase`](../dns_nostr_wallet/src/application/get_receive_address_usecase.rs), [`GetTokenAddressUsecase`](../dns_nostr_wallet/src/application/get_token_address_usecase.rs), [`GetBalanceUsecase`](../dns_nostr_wallet/src/application/get_balance_usecase.rs), [`SendBitcoinUsecase`](../dns_nostr_wallet/src/application/send_bitcoin_usecase.rs), [`MintTokenUsecase`](../dns_nostr_wallet/src/application/mint_token_usecase.rs), [`SendTokenUsecase`](../dns_nostr_wallet/src/application/send_token_usecase.rs), [`RevokeTokenUsecase`](../dns_nostr_wallet/src/application/revoke_token_usecase.rs), [`ListTokensUsecase`](../dns_nostr_wallet/src/application/list_tokens_usecase.rs), [`PublishDnsUsecase`](../dns_nostr_wallet/src/application/publish_dns_usecase.rs). |

---

## High-Level Domain Model

```
┌─────────────────────────────────────────────────────────────┐
│                        Inscription                          │
│  (parsed from OP_FALSE OP_IF "name" <label> … OP_ENDIF;     │
│   each script push <= 520 bytes via ScriptPush)             │
│  label: Label(ScriptPush)                                   │
│  sections: Vec<InscriptionSection>                          │
│    ├── protocol: ScriptPush  (e.g., b"dns-nostr")           │
│    └── arguments: Vec<ScriptPush>                           │
└─────────────────────────────────────────────────────────────┘
                          │
                    recorded in
                          ▼
┌─────────────────────────────────────────────────────────────┐
│                       Name-Token                            │
│  label: Label                                               │
│  events: Vec<NameTokenEvent>                                │
│    ├── Minted  { position: Position, inscription }          │
│    ├── Updated { position: Position, inscription }          │
│    └── Revoked { position: Position }                       │
│  (Position = { block_id: BlockId, blockindex, outpoint })   │
└─────────────────────────────────────────────────────────────┘
                          │
                   specialized as
                          ▼
┌─────────────────────────────────────────────────────────────┐
│                    DNS-Nostr Token                          │
│  (a Name-Token with a valid DNS Label & "dns-nostr" arg)    │
│  label: Label  (RFC-1034 lowercase ASCII)                   │
│  nostr_pubkey: PublicKey  (32 raw bytes)                    │
│    └── used to fetch DNS records from Nostr relays          │
└─────────────────────────────────────────────────────────────┘
```

### Lifecycle

1. **Minting** — A transaction inscribes a new Name-Token UTXO with a Label (`NameTokenEvent::Minted`).
2. **Conflict Resolution** — If multiple inscriptions claim the same Label, the
   First-is-Root Uniqueness rule (`NameToken::select_root_token`) picks the valid one.
3. **Update** — The owner spends the UTXO and reinscribes the same Label in a
   new output (`NameTokenEvent::Updated` via Continuity via Same-Index Chain: Nth input ↔ Nth output).
4. **Revocation** — The owner spends the UTXO without reinscribing the same Label at the same index (`NameTokenEvent::Revoked`). Under First-is-Root Uniqueness, the next earliest competing non-revoked token is promoted to global root if one exists; otherwise the Label becomes unowned.
5. **Reorganization** — If a block is disconnected during a chain reorg, events from that block are removed (`NameToken::undo_block_events`).

### Resolution Flow (DNS-Nostr)

```
DNS query for <label>.nostr.dns.name.
        │
        ▼
  Find valid Name-Token for <label>  (First-is-Root Uniqueness)
        │
        ▼
  Extract nostr_pubkey from "dns-nostr" section
        │
        ▼
  Fetch DNS records from Nostr relay using pubkey
        │
        ▼
  Return DNS response
```
