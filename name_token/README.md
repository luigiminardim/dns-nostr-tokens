# name_token

## Overview
Cargo crate (`name_token`, edition 2021) holding the Name-Token domain and an optional SQLite repository adapter (`sqlite` feature). Dependencies (`Cargo.toml`): `bdk_chain` (feature `serde`), `bitcoin`, `serde`, and optional `rusqlite` / `serde_json` behind `[features] sqlite`; dev-dependencies: `serde_json`. It contains only `Cargo.toml` and `src/`.

## Subdirectories & Boundaries
- src: [./src/README.md](./src/README.md) - `ScriptPush`, inscription parsing/serialization, token lifecycle and mint/update/revoke layout verification, synchronous fallible `NameTokenRepository` port, `NameTokenService`, in-memory repository, and feature-gated `sqlite` submodule.

## Verification
- Run: `cargo test -p name_token --all-features` and `cargo check -p name_token --all-targets`
