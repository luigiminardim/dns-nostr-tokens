use dns_nostr_token::label::Label;
use hickory_proto::rr::{DNSClass, LowerName, Name, RecordType};
use hickory_proto::serialize::txt::Parser;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Maximum accepted raw RFC 1035 zone file size in bytes (32 KiB).
pub const MAX_ZONE_FILE_BYTES: usize = 32_768;

/// Immutable validated RFC 1035 primary zone file text for a DNS-Nostr Token label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZoneFile(String);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ZoneFileError {
    UnexpectedBom,
    TooLarge { len: usize, max: usize },
    Empty,
    IncludeDirectiveNotAllowed,
    Parse(String),
    UnsupportedDnsClass { owner: String, dns_class: String },
    OutOfZoneRecord { owner: String },
    MissingApexSoa,
    NonApexSoa { owner: String },
    CnameConflict { owner: String },
}

impl fmt::Display for ZoneFileError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnexpectedBom => write!(
                formatter,
                "zone file must not start with a UTF-8 byte order mark (BOM)"
            ),
            Self::TooLarge { len, max } => write!(
                formatter,
                "zone file is {len} bytes, exceeding the maximum allowed size of {max} bytes"
            ),
            Self::Empty => write!(formatter, "zone file is empty"),
            Self::IncludeDirectiveNotAllowed => {
                write!(formatter, "$INCLUDE directives are not allowed in zone files")
            }
            Self::Parse(reason) => write!(formatter, "invalid zone file syntax: {reason}"),
            Self::UnsupportedDnsClass { owner, dns_class } => write!(
                formatter,
                "record at `{owner}` uses unsupported DNS class `{dns_class}`; only `IN` is allowed"
            ),
            Self::OutOfZoneRecord { owner } => write!(
                formatter,
                "record owner `{owner}` is outside the token zone; use relative names or `@`"
            ),
            Self::MissingApexSoa => {
                write!(formatter, "zone file must contain an apex (`@`) SOA record")
            }
            Self::NonApexSoa { owner } => write!(
                formatter,
                "SOA record at `{owner}` is not allowed; SOA must be at the zone apex (`@`)"
            ),
            Self::CnameConflict { owner } => write!(
                formatter,
                "CNAME record at `{owner}` cannot coexist with other record types at the same owner"
            ),
        }
    }
}

impl std::error::Error for ZoneFileError {}

impl ZoneFile {
    /// Validates `raw` as an origin-agnostic RFC 1035 primary zone file for `label`,
    /// preserving the exact input text verbatim on success.
    pub fn parse(label: &Label, raw: &str) -> Result<Self, ZoneFileError> {
        if raw.starts_with('\u{FEFF}') {
            return Err(ZoneFileError::UnexpectedBom);
        }
        if raw.len() > MAX_ZONE_FILE_BYTES {
            return Err(ZoneFileError::TooLarge {
                len: raw.len(),
                max: MAX_ZONE_FILE_BYTES,
            });
        }
        if raw.trim().is_empty() {
            return Err(ZoneFileError::Empty);
        }
        if Self::contains_include_directive(raw) {
            return Err(ZoneFileError::IncludeDirectiveNotAllowed);
        }

        let synthetic_origin_str = format!("{label}.nostr.dns.invalid.");
        let origin = Name::from_ascii(&synthetic_origin_str)
            .map_err(|error| ZoneFileError::Parse(error.to_string()))?;
        let origin_lower = LowerName::from(origin.clone());

        let (_, records) = Parser::new(raw, None, Some(origin))
            .parse()
            .map_err(|error| {
                let message = error
                    .to_string()
                    .replace(&synthetic_origin_str, "<zone>")
                    .replace(".nostr.dns.invalid.", "");
                ZoneFileError::Parse(message)
            })?;

        let mut has_apex_soa = false;
        let mut types_by_owner: BTreeMap<LowerName, BTreeSet<RecordType>> = BTreeMap::new();

        for (rr_key, record_set) in &records {
            if !origin_lower.zone_of(&rr_key.name) {
                return Err(ZoneFileError::OutOfZoneRecord {
                    owner: rr_key.name.to_string(),
                });
            }

            let relative_owner = Self::format_relative_owner(&origin_lower, &rr_key.name);
            if record_set.dns_class() != DNSClass::IN {
                return Err(ZoneFileError::UnsupportedDnsClass {
                    owner: relative_owner,
                    dns_class: record_set.dns_class().to_string(),
                });
            }
            for record in record_set.records_without_rrsigs() {
                if record.dns_class() != DNSClass::IN {
                    return Err(ZoneFileError::UnsupportedDnsClass {
                        owner: relative_owner,
                        dns_class: record.dns_class().to_string(),
                    });
                }
            }

            if rr_key.record_type == RecordType::SOA {
                if rr_key.name == origin_lower {
                    has_apex_soa = true;
                } else {
                    return Err(ZoneFileError::NonApexSoa {
                        owner: relative_owner,
                    });
                }
            }

            types_by_owner
                .entry(rr_key.name.clone())
                .or_default()
                .insert(rr_key.record_type);
        }

        if !has_apex_soa {
            return Err(ZoneFileError::MissingApexSoa);
        }

        for (owner, record_types) in &types_by_owner {
            if record_types.contains(&RecordType::CNAME) && record_types.len() > 1 {
                return Err(ZoneFileError::CnameConflict {
                    owner: Self::format_relative_owner(&origin_lower, owner),
                });
            }
        }

        Ok(Self(raw.to_owned()))
    }

    /// Returns the exact validated raw zone file text verbatim.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn contains_include_directive(raw: &str) -> bool {
        raw.lines().any(|line| {
            let without_comment = line.split(';').next().unwrap_or("");
            without_comment
                .split_whitespace()
                .next()
                .is_some_and(|token| token.eq_ignore_ascii_case("$INCLUDE"))
        })
    }

    fn format_relative_owner(origin: &LowerName, owner: &LowerName) -> String {
        if owner == origin {
            return "@".to_owned();
        }
        let origin_str = origin.to_string();
        let owner_str = owner.to_string();
        let suffix = format!(".{origin_str}");
        owner_str
            .strip_suffix(&suffix)
            .unwrap_or(&owner_str)
            .to_owned()
    }
}

#[cfg(test)]
mod test_zone_file {
    use super::*;

    const MINIMAL_ZONE: &str = "\
@ IN SOA ns1.example.com. admin.example.com. 1 3600 600 86400 300
text IN TXT \"hello\"
";

    fn alice_label() -> Label {
        Label::new("alice").unwrap()
    }

    #[test]
    fn accepts_example_zone_and_minimal_soa_txt_and_crlf() {
        let example_zone = include_str!("../../../data/zone-files/example.zone");
        let parsed_example = ZoneFile::parse(&alice_label(), example_zone).unwrap();
        assert_eq!(parsed_example.as_str(), example_zone);

        let parsed_minimal = ZoneFile::parse(&alice_label(), MINIMAL_ZONE).unwrap();
        assert_eq!(parsed_minimal.as_str(), MINIMAL_ZONE);

        let crlf_zone = "@ IN SOA . admin.example.com. 1 3600 600 86400 300\r\ntext IN TXT \"ok\"\r\n";
        let parsed_crlf = ZoneFile::parse(&alice_label(), crlf_zone).unwrap();
        assert_eq!(parsed_crlf.as_str(), crlf_zone);
    }

    #[test]
    fn rejects_utf8_bom_empty_and_whitespace_only() {
        let with_bom = format!("\u{FEFF}{MINIMAL_ZONE}");
        assert_eq!(
            ZoneFile::parse(&alice_label(), &with_bom),
            Err(ZoneFileError::UnexpectedBom)
        );
        assert_eq!(ZoneFile::parse(&alice_label(), ""), Err(ZoneFileError::Empty));
        assert_eq!(
            ZoneFile::parse(&alice_label(), "   \r\n\t  "),
            Err(ZoneFileError::Empty)
        );
    }

    #[test]
    fn enforces_32768_byte_size_boundary() {
        let mut exact = String::from(MINIMAL_ZONE);
        let comment_line = "; aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n";
        while exact.len() + comment_line.len() <= MAX_ZONE_FILE_BYTES {
            exact.push_str(comment_line);
        }
        let remaining = MAX_ZONE_FILE_BYTES - exact.len();
        if remaining > 0 {
            exact.push(';');
            exact.extend(std::iter::repeat('a').take(remaining - 1));
        }
        assert_eq!(exact.len(), MAX_ZONE_FILE_BYTES);
        assert!(ZoneFile::parse(&alice_label(), &exact).is_ok());

        let mut too_large = exact;
        too_large.push('b');
        assert_eq!(
            ZoneFile::parse(&alice_label(), &too_large),
            Err(ZoneFileError::TooLarge {
                len: MAX_ZONE_FILE_BYTES + 1,
                max: MAX_ZONE_FILE_BYTES,
            })
        );
    }

    #[test]
    fn rejects_relative_and_absolute_include_directives() {
        for directive in [
            "$INCLUDE other.zone",
            "$INCLUDE /etc/passwd",
            "   $include /etc/passwd",
        ] {
            let raw = format!("{MINIMAL_ZONE}{directive}\n");
            assert_eq!(
                ZoneFile::parse(&alice_label(), &raw),
                Err(ZoneFileError::IncludeDirectiveNotAllowed)
            );
        }
    }

    #[test]
    fn rejects_syntax_error_and_duplicate_apex_soa_via_parse_error() {
        let syntax_err = "@ IN SOA\n";
        assert!(matches!(
            ZoneFile::parse(&alice_label(), syntax_err),
            Err(ZoneFileError::Parse(_))
        ));

        let dup_soa = "\
@ IN SOA ns1.example.com. admin.example.com. 1 3600 600 86400 300
@ IN SOA ns2.example.com. admin.example.com. 2 3600 600 86400 300
";
        assert!(matches!(
            ZoneFile::parse(&alice_label(), dup_soa),
            Err(ZoneFileError::Parse(_))
        ));
    }

    #[test]
    fn rejects_missing_and_non_apex_soa() {
        let missing_soa = "text 300 IN TXT \"hello\"\n";
        assert_eq!(
            ZoneFile::parse(&alice_label(), missing_soa),
            Err(ZoneFileError::MissingApexSoa)
        );

        let non_apex_soa = "\
@ IN SOA ns1.example.com. admin.example.com. 1 3600 600 86400 300
sub IN SOA ns1.example.com. admin.example.com. 1 3600 600 86400 300
";
        assert_eq!(
            ZoneFile::parse(&alice_label(), non_apex_soa),
            Err(ZoneFileError::NonApexSoa {
                owner: "sub".to_owned(),
            })
        );
    }

    #[test]
    fn rejects_non_in_and_mixed_dns_classes() {
        let chaos_zone = "\
@ CH SOA ns1.example.com. admin.example.com. 1 3600 600 86400 300
";
        assert_eq!(
            ZoneFile::parse(&alice_label(), chaos_zone),
            Err(ZoneFileError::UnsupportedDnsClass {
                owner: "@".to_owned(),
                dns_class: "CH".to_owned(),
            })
        );

        let mixed_class = "\
@ IN SOA ns1.example.com. admin.example.com. 1 3600 600 86400 300
text CH TXT \"hello\"
";
        assert_eq!(
            ZoneFile::parse(&alice_label(), mixed_class),
            Err(ZoneFileError::UnsupportedDnsClass {
                owner: "text".to_owned(),
                dns_class: "CH".to_owned(),
            })
        );
    }

    #[test]
    fn rejects_out_of_zone_owner_and_hardcoded_origin_directive() {
        let out_of_zone = "\
@ IN SOA ns1.example.com. admin.example.com. 1 3600 600 86400 300
example.com. IN TXT \"outside\"
";
        assert_eq!(
            ZoneFile::parse(&alice_label(), out_of_zone),
            Err(ZoneFileError::OutOfZoneRecord {
                owner: "example.com.".to_owned(),
            })
        );

        let hardcoded_origin = "\
$ORIGIN alice.nostr.dns.name.
@ IN SOA ns1.example.com. admin.example.com. 1 3600 600 86400 300
";
        assert_eq!(
            ZoneFile::parse(&alice_label(), hardcoded_origin),
            Err(ZoneFileError::OutOfZoneRecord {
                owner: "alice.nostr.dns.name.".to_owned(),
            })
        );
    }

    #[test]
    fn rejects_oversized_relative_owner_and_relative_rdata_target() {
        let long_label = "a".repeat(60);
        // 4 labels of 60 chars = 244 wire octets + ".alice.nostr.dns.invalid." (25 octets) > 255
        let long_relative = format!("{long_label}.{long_label}.{long_label}.{long_label}");

        let oversized_owner = format!("{MINIMAL_ZONE}{long_relative} IN TXT \"x\"\n");
        assert!(matches!(
            ZoneFile::parse(&alice_label(), &oversized_owner),
            Err(ZoneFileError::Parse(_))
        ));

        let oversized_rdata = format!("{MINIMAL_ZONE}alias IN CNAME {long_relative}\n");
        assert!(matches!(
            ZoneFile::parse(&alice_label(), &oversized_rdata),
            Err(ZoneFileError::Parse(_))
        ));
    }

    #[test]
    fn rejects_cname_coexisting_with_a_or_apex_soa() {
        let cname_with_a = "\
@ IN SOA ns1.example.com. admin.example.com. 1 3600 600 86400 300
www IN CNAME target.example.com.
www IN A 1.2.3.4
";
        assert_eq!(
            ZoneFile::parse(&alice_label(), cname_with_a),
            Err(ZoneFileError::CnameConflict {
                owner: "www".to_owned(),
            })
        );

        let apex_cname = "\
@ IN SOA ns1.example.com. admin.example.com. 1 3600 600 86400 300
@ IN CNAME target.example.com.
";
        assert_eq!(
            ZoneFile::parse(&alice_label(), apex_cname),
            Err(ZoneFileError::CnameConflict {
                owner: "@".to_owned(),
            })
        );
    }

    #[test]
    fn error_messages_do_not_leak_synthetic_invalid_suffix() {
        let cases = [
            "@ IN SOA ns1.example.com. admin.example.com. 1 3600 600 86400 300\nsub IN SOA ns1.example.com. admin.example.com. 1 3600 600 86400 300\n",
            "@ IN SOA ns1.example.com. admin.example.com. 1 3600 600 86400 300\nsub CH TXT \"x\"\n",
            "@ IN SOA ns1.example.com. admin.example.com. 1 3600 600 86400 300\nsub IN CNAME target.example.com.\nsub IN A 1.2.3.4\n",
        ];

        for raw in cases {
            let err = ZoneFile::parse(&alice_label(), raw).unwrap_err();
            let message = err.to_string();
            assert!(
                !message.contains("nostr.dns.invalid"),
                "error leaked synthetic origin: {message}"
            );
        }
    }
}
