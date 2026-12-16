use crate::dns_nostr_token::DnsNostrToken;
use crate::label::Label;
use name_token::{NameTokenService, NameTokenServiceError};
use std::sync::Arc;

pub struct DnsNostrService {
    name_token_service: Arc<NameTokenService>,
}

impl DnsNostrService {
    pub fn new(name_token_service: Arc<NameTokenService>) -> Self {
        Self { name_token_service }
    }

    pub fn get_token(&self, label: &Label) -> Result<Option<DnsNostrToken>, NameTokenServiceError> {
        let Some(name_token) = self.name_token_service.get_name_token(label.as_bytes())? else {
            return Ok(None);
        };
        Ok(DnsNostrToken::try_from(name_token).ok())
    }
}
