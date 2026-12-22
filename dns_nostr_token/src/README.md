# dns_nostr_token/src

## Overview
DNS-Nostr domain layer built on the generic `name_token` crate. It validates DNS labels (RFC-1034 style), converts between `DnsNostrToken`, `name_token::Inscription`, `name_token::NameToken`, and Bitcoin `TxOut` scripts, verifies Same-Index Chain mint transaction layouts, and exposes a lookup service over `NameTokenService`.

## Interface
- [lib.rs](./lib.rs): declares `pub mod label`, `pub mod dns_nostr_token`, `pub mod dns_nostr_service`, and re-exports `name_token::{InscriptionScriptError, MintTransactionError}`.
- [label.rs](./label.rs):
  - `Label` (newtype over `String`; derives `Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash`; implements `Display`).
  - `Label::new(&str) -> Result<Label, InvalidLabel>`, `Label::as_str`, `Label::as_bytes`.
  - `InvalidLabel`: `Empty`, `TooLong`, `InvalidStartCharacter`, `TrailingHyphen`, `InvalidCharacter` (implements `Display` and `std::error::Error`).
- [dns_nostr_token.rs](./dns_nostr_token.rs):
  - `DnsNostrToken { label: Label, nostr_pubkey: nostr_sdk::PublicKey }`.
  - `DnsNostrToken::new(Label, PublicKey) -> Self`.
  - `DnsNostrToken::try_from_inscription(&Inscription) -> Result<Self, DnsNostrTokenFromNameTokenError>`.
  - `DnsNostrToken::try_from_txout(&TxOut) -> Option<Self>` and `try_from_txout_with_locking_script(&TxOut) -> Option<(Self, &Script)>`.
  - `DnsNostrToken::to_inscription(&self) -> Inscription` and `impl From<&DnsNostrToken> for Inscription`.
  - `DnsNostrToken::apply_to_inscription(&self, base: &Inscription) -> Inscription`.
  - `DnsNostrToken::to_script_pubkey(&self, locking_script: &Script) -> Result<ScriptBuf, InscriptionScriptError>`.
  - `DnsNostrToken::verify_mint_transaction(&self, spent_prevouts: &[TxOut], tx: &Transaction) -> Result<(), MintTransactionError>`.
  - `impl TryFrom<name_token::NameToken> for DnsNostrToken`.
  - `DnsNostrTokenFromNameTokenError`: `InvalidLabel(InvalidLabel)`, `MissingProtocolArgs`, `InvalidPublicKey`, `InvalidUtf8Label`.
- [dns_nostr_service.rs](./dns_nostr_service.rs):
  - `DnsNostrService::new(Arc<NameTokenService>)`.
  - `DnsNostrService::get_token(&self, &Label) -> Option<DnsNostrToken>` (async).

## Invariants
- A `Label` built via `Label::new` is non-empty, at most 63 bytes, starts with a lowercase ASCII letter, does not end with `-`, and otherwise contains only `a-z`, `0-9`, `-`. A first character that is not alphabetic yields `InvalidStartCharacter`; an uppercase first letter yields `InvalidCharacter`.
- The `Label` field is private, so a `Label` can only be obtained through `Label::new`.
- `DnsNostrToken::try_from` and `try_from_inscription` validate the label first (UTF-8 then `Label::new`), then require a `dns-nostr` protocol section (`MissingProtocolArgs` otherwise) whose first argument parses with `PublicKey::from_slice` (`InvalidPublicKey` if absent or unparsable).
- `DnsNostrToken::to_inscription` is infallible because valid DNS labels (`<= 63` bytes), `"dns-nostr"` (`9` bytes), and 32-byte Nostr public keys are all well within `ScriptPush`'s 520-byte limit.
- `DnsNostrToken::apply_to_inscription` preserves all non-`dns-nostr` sections in original relative order, replaces the first `dns-nostr` section in place while dropping any duplicates, or appends one canonical `dns-nostr` section if none existed.
- `to_script_pubkey` and `verify_mint_transaction` delegate script consensus limits and Same-Index Chain mint layout checks to `name_token`.
- `DnsNostrService::get_token` returns `None` both when no Name-Token exists for the label and when conversion to `DnsNostrToken` fails (the conversion error is discarded). Token validity/uniqueness rules are delegated to `name_token`.

## Side Effects
- None in this package itself; `DnsNostrService::get_token` awaits `NameTokenService::get_name_token`, which reads through the injected `NameTokenRepository` (storage defined by the caller).

## Verification
- Run: `cargo test -p dns_nostr_token`
