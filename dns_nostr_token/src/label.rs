use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Label(String);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InvalidLabel {
    Empty,
    TooLong,
    InvalidStartCharacter,
    TrailingHyphen,
    InvalidCharacter,
}

impl fmt::Display for InvalidLabel {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(formatter, "label must not be empty"),
            Self::TooLong => write!(formatter, "label must be at most 63 characters"),
            Self::InvalidStartCharacter => {
                write!(formatter, "label must start with a lowercase ASCII letter")
            }
            Self::TrailingHyphen => write!(formatter, "label must not end with a hyphen"),
            Self::InvalidCharacter => write!(
                formatter,
                "label must contain only lowercase ASCII letters, digits, or hyphens"
            ),
        }
    }
}

impl std::error::Error for InvalidLabel {}

impl Label {
    pub fn new(s: &str) -> Result<Self, InvalidLabel> {
        if s.is_empty() {
            return Err(InvalidLabel::Empty);
        }
        if s.len() > 63 {
            return Err(InvalidLabel::TooLong);
        }

        let mut chars = s.chars();
        let first = chars.next().unwrap();

        if !first.is_ascii_alphabetic() {
            return Err(InvalidLabel::InvalidStartCharacter);
        }
        if !first.is_ascii_lowercase() {
            return Err(InvalidLabel::InvalidCharacter);
        }
        if s.ends_with('-') {
            return Err(InvalidLabel::TrailingHyphen);
        }
        for c in chars {
            if !c.is_ascii_lowercase() && !c.is_ascii_digit() && c != '-' {
                return Err(InvalidLabel::InvalidCharacter);
            }
        }
        Ok(Label(s.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn as_bytes(&self) -> &[u8] {
        self.0.as_bytes()
    }
}

impl fmt::Display for Label {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[cfg(test)]
mod test_label {
    use super::*;

    #[test]
    fn test_valid_labels() {
        assert!(Label::new("blog").is_ok());
        assert!(Label::new("blog-123").is_ok());
        assert!(Label::new("a").is_ok());
        assert!(Label::new("a1").is_ok());
    }

    #[test]
    fn test_invalid_labels() {
        assert_eq!(Label::new(""), Err(InvalidLabel::Empty));
        assert_eq!(
            Label::new("1blog"),
            Err(InvalidLabel::InvalidStartCharacter)
        );
        assert_eq!(
            Label::new("-blog"),
            Err(InvalidLabel::InvalidStartCharacter)
        );
        assert_eq!(Label::new("blog-"), Err(InvalidLabel::TrailingHyphen));
        assert_eq!(Label::new("Blog"), Err(InvalidLabel::InvalidCharacter));
        assert_eq!(Label::new("blOg"), Err(InvalidLabel::InvalidCharacter));
        assert_eq!(Label::new("blog_123"), Err(InvalidLabel::InvalidCharacter));

        let long_label = "a".repeat(64);
        assert_eq!(Label::new(&long_label), Err(InvalidLabel::TooLong));
    }

    #[test]
    fn test_invalid_label_display_all_variants() {
        assert_eq!(InvalidLabel::Empty.to_string(), "label must not be empty");
        assert_eq!(
            InvalidLabel::TooLong.to_string(),
            "label must be at most 63 characters"
        );
        assert_eq!(
            InvalidLabel::InvalidStartCharacter.to_string(),
            "label must start with a lowercase ASCII letter"
        );
        assert_eq!(
            InvalidLabel::TrailingHyphen.to_string(),
            "label must not end with a hyphen"
        );
        assert_eq!(
            InvalidLabel::InvalidCharacter.to_string(),
            "label must contain only lowercase ASCII letters, digits, or hyphens"
        );
    }
}
