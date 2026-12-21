use bitcoin::address::NetworkUnchecked;
use bitcoin::{Address, AddressType, Network, PubkeyHash, ScriptBuf};
use std::fmt;

const NAME_TOKEN_ADDRESS_PREFIX: &str = "name-token:";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NameTokenAddressError {
    MissingPrefix,
    InvalidAddress(String),
    NetworkMismatch { expected: Network },
    UnsupportedAddressType,
}

impl fmt::Display for NameTokenAddressError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingPrefix => write!(
                formatter,
                "recipient must start with lowercase `{NAME_TOKEN_ADDRESS_PREFIX}`"
            ),
            Self::InvalidAddress(reason) => {
                write!(formatter, "invalid Base58Check address: {reason}")
            }
            Self::NetworkMismatch { expected } => write!(
                formatter,
                "recipient address does not match configured network ({expected})"
            ),
            Self::UnsupportedAddressType => write!(
                formatter,
                "recipient address must be a legacy P2PKH address"
            ),
        }
    }
}

impl std::error::Error for NameTokenAddressError {}

/// Network-validated Name-Token receive address (`name-token:<p2pkh-address>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NameTokenAddress {
    address: Address,
}

impl NameTokenAddress {
    /// Parses and validates a `name-token:<p2pkh-address>` string against `expected_network`.
    ///
    /// Rejects leading/trailing whitespace, missing or non-lowercase prefixes, malformed
    /// Base58Check addresses, wrong-network addresses (mainnet `1...` vs. testnet/regtest
    /// `m...`/`n...`), and non-P2PKH address types (SegWit, P2SH, Taproot).
    pub fn parse(raw: &str, expected_network: Network) -> Result<Self, NameTokenAddressError> {
        if raw != raw.trim() {
            return Err(NameTokenAddressError::MissingPrefix);
        }
        let Some(encoded_address) = raw.strip_prefix(NAME_TOKEN_ADDRESS_PREFIX) else {
            return Err(NameTokenAddressError::MissingPrefix);
        };
        if encoded_address.is_empty() || encoded_address != encoded_address.trim() {
            return Err(NameTokenAddressError::InvalidAddress(
                "address body is empty or contains whitespace".to_string(),
            ));
        }

        let unchecked: Address<NetworkUnchecked> = encoded_address
            .parse()
            .map_err(|error: bitcoin::address::ParseError| {
                NameTokenAddressError::InvalidAddress(error.to_string())
            })?;

        if !unchecked.is_valid_for_network(expected_network) {
            return Err(NameTokenAddressError::NetworkMismatch {
                expected: expected_network,
            });
        }

        let address = unchecked
            .require_network(expected_network)
            .map_err(|_| NameTokenAddressError::NetworkMismatch {
                expected: expected_network,
            })?;

        if address.address_type() != Some(AddressType::P2pkh) {
            return Err(NameTokenAddressError::UnsupportedAddressType);
        }

        Ok(Self { address })
    }

    /// Constructs a `NameTokenAddress` from a legacy `P2PKH` pubkey hash and Bitcoin `network`.
    pub fn from_pubkey_hash(pubkey_hash: PubkeyHash, network: Network) -> Self {
        Self {
            address: Address::p2pkh(pubkey_hash, network),
        }
    }

    /// Returns the legacy `P2PKH` locking script (`OP_DUP OP_HASH160 ... OP_EQUALVERIFY OP_CHECKSIG`).
    pub fn script_pubkey(&self) -> ScriptBuf {
        self.address.script_pubkey()
    }

    /// Returns the inner validated Bitcoin `Address`.
    pub fn address(&self) -> &Address {
        &self.address
    }
}

impl fmt::Display for NameTokenAddress {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{NAME_TOKEN_ADDRESS_PREFIX}{}", self.address)
    }
}

#[cfg(test)]
mod test_name_token_address {
    use super::*;
    use bitcoin::hashes::Hash;
    use bitcoin::{CompressedPublicKey, ScriptHash};

    fn sample_pubkey_hash() -> PubkeyHash {
        PubkeyHash::from_byte_array([0x11; 20])
    }

    #[test]
    fn should_round_trip_mainnet_and_testnet_regtest_p2pkh_addresses() {
        let hash = sample_pubkey_hash();

        let mainnet = NameTokenAddress::from_pubkey_hash(hash, Network::Bitcoin);
        let mainnet_str = mainnet.to_string();
        assert!(mainnet_str.starts_with("name-token:1"));
        assert_eq!(NameTokenAddress::parse(&mainnet_str, Network::Bitcoin), Ok(mainnet));

        let regtest = NameTokenAddress::from_pubkey_hash(hash, Network::Regtest);
        let regtest_str = regtest.to_string();
        assert!(regtest_str.starts_with("name-token:m") || regtest_str.starts_with("name-token:n"));
        assert_eq!(NameTokenAddress::parse(&regtest_str, Network::Regtest), Ok(regtest.clone()));
        assert_eq!(NameTokenAddress::parse(&regtest_str, Network::Testnet), Ok(regtest));
    }

    #[test]
    fn should_reject_missing_uppercase_or_whitespace_padded_prefix() {
        let addr = Address::p2pkh(sample_pubkey_hash(), Network::Regtest).to_string();

        assert_eq!(
            NameTokenAddress::parse(&addr, Network::Regtest),
            Err(NameTokenAddressError::MissingPrefix)
        );
        assert_eq!(
            NameTokenAddress::parse(&format!("NAME-TOKEN:{addr}"), Network::Regtest),
            Err(NameTokenAddressError::MissingPrefix)
        );
        assert_eq!(
            NameTokenAddress::parse(&format!("Name-Token:{addr}"), Network::Regtest),
            Err(NameTokenAddressError::MissingPrefix)
        );
        assert_eq!(
            NameTokenAddress::parse(&format!(" name-token:{addr}"), Network::Regtest),
            Err(NameTokenAddressError::MissingPrefix)
        );
        assert_eq!(
            NameTokenAddress::parse(&format!("name-token:{addr} "), Network::Regtest),
            Err(NameTokenAddressError::MissingPrefix)
        );
        assert_eq!(
            NameTokenAddress::parse(&format!("name-token: {addr}"), Network::Regtest),
            Err(NameTokenAddressError::InvalidAddress(
                "address body is empty or contains whitespace".to_string()
            ))
        );
    }

    #[test]
    fn should_reject_malformed_and_wrong_network_addresses() {
        assert!(matches!(
            NameTokenAddress::parse("name-token:not-an-address", Network::Regtest),
            Err(NameTokenAddressError::InvalidAddress(_))
        ));

        let mainnet_addr = Address::p2pkh(sample_pubkey_hash(), Network::Bitcoin).to_string();
        assert_eq!(
            NameTokenAddress::parse(&format!("name-token:{mainnet_addr}"), Network::Regtest),
            Err(NameTokenAddressError::NetworkMismatch {
                expected: Network::Regtest,
            })
        );

        let regtest_addr = Address::p2pkh(sample_pubkey_hash(), Network::Regtest).to_string();
        assert_eq!(
            NameTokenAddress::parse(&format!("name-token:{regtest_addr}"), Network::Bitcoin),
            Err(NameTokenAddressError::NetworkMismatch {
                expected: Network::Bitcoin,
            })
        );
    }

    #[test]
    fn should_reject_segwit_and_p2sh_addresses() {
        let compressed = CompressedPublicKey::from_slice(&[
            0x02, 0x79, 0xbe, 0x66, 0x7e, 0xf9, 0xdc, 0xbb, 0xac, 0x55, 0xa0, 0x62, 0x95, 0xce,
            0x87, 0x0b, 0x07, 0x02, 0x9b, 0xfc, 0xdb, 0x2d, 0xce, 0x28, 0xd9, 0x59, 0xf2, 0x81,
            0x5b, 0x16, 0xf8, 0x17, 0x98,
        ])
        .unwrap();
        let segwit = Address::p2wpkh(&compressed, Network::Regtest);
        assert_eq!(
            NameTokenAddress::parse(&format!("name-token:{segwit}"), Network::Regtest),
            Err(NameTokenAddressError::UnsupportedAddressType)
        );

        let p2sh = Address::p2sh_from_hash(ScriptHash::from_byte_array([0x22; 20]), Network::Regtest);
        assert_eq!(
            NameTokenAddress::parse(&format!("name-token:{p2sh}"), Network::Regtest),
            Err(NameTokenAddressError::UnsupportedAddressType)
        );
    }
}
