pub mod create_wallet_usecase;
pub mod get_balance_usecase;
pub mod get_receive_address_usecase;
pub mod get_token_address_usecase;
pub mod import_wallet_usecase;
pub mod list_tokens_usecase;
pub mod mint_token_usecase;
pub mod publish_dns_usecase;
pub mod revoke_token_usecase;
pub mod send_bitcoin_usecase;
pub mod send_token_usecase;

use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) fn unix_timestamp_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
