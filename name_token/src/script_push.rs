use bitcoin::script::PushBytes;
use serde::{Deserialize, Serialize};
use std::fmt;

pub const MAX_SCRIPT_ELEMENT_SIZE: usize = 520;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScriptPushError {
    ExceedsMaxElementSize { len: usize, max: usize },
}

impl fmt::Display for ScriptPushError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ExceedsMaxElementSize { len, max } => {
                write!(
                    formatter,
                    "script push of {len} bytes exceeds maximum element size of {max} bytes"
                )
            }
        }
    }
}

impl std::error::Error for ScriptPushError {}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "Vec<u8>")]
pub struct ScriptPush(Vec<u8>);

impl ScriptPush {
    pub fn try_from_bytes(bytes: impl Into<Vec<u8>>) -> Result<Self, ScriptPushError> {
        let bytes = bytes.into();
        if bytes.len() > MAX_SCRIPT_ELEMENT_SIZE {
            return Err(ScriptPushError::ExceedsMaxElementSize {
                len: bytes.len(),
                max: MAX_SCRIPT_ELEMENT_SIZE,
            });
        }
        Ok(Self(bytes))
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    pub fn as_push_bytes(&self) -> &PushBytes {
        <&PushBytes>::try_from(self.0.as_slice())
            .expect("ScriptPush length is guaranteed to be <= 520 bytes")
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl TryFrom<Vec<u8>> for ScriptPush {
    type Error = ScriptPushError;

    fn try_from(bytes: Vec<u8>) -> Result<Self, Self::Error> {
        Self::try_from_bytes(bytes)
    }
}

impl TryFrom<&[u8]> for ScriptPush {
    type Error = ScriptPushError;

    fn try_from(bytes: &[u8]) -> Result<Self, Self::Error> {
        Self::try_from_bytes(bytes)
    }
}

impl AsRef<[u8]> for ScriptPush {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

impl PartialEq<[u8]> for ScriptPush {
    fn eq(&self, other: &[u8]) -> bool {
        self.0.as_slice() == other
    }
}

impl PartialEq<&[u8]> for ScriptPush {
    fn eq(&self, other: &&[u8]) -> bool {
        self.0.as_slice() == *other
    }
}

impl<const N: usize> PartialEq<[u8; N]> for ScriptPush {
    fn eq(&self, other: &[u8; N]) -> bool {
        self.0.as_slice() == other.as_slice()
    }
}

impl<const N: usize> PartialEq<&[u8; N]> for ScriptPush {
    fn eq(&self, other: &&[u8; N]) -> bool {
        self.0.as_slice() == other.as_slice()
    }
}

#[cfg(test)]
mod test_script_push {
    use super::*;

    #[test]
    fn should_accept_boundary_sizes_up_to_520_bytes() {
        for size in [0, 1, 75, 76, 255, 256, 520] {
            let bytes = vec![0xab; size];
            let push = ScriptPush::try_from_bytes(bytes.clone()).unwrap();
            assert_eq!(push.len(), size);
            assert_eq!(push.is_empty(), size == 0);
            assert_eq!(push.as_bytes(), bytes.as_slice());
            assert_eq!(push.as_push_bytes().as_bytes(), bytes.as_slice());
        }
    }

    #[test]
    fn should_reject_521_byte_push() {
        let err = ScriptPush::try_from_bytes(vec![0xab; 521]).unwrap_err();
        assert_eq!(
            err,
            ScriptPushError::ExceedsMaxElementSize {
                len: 521,
                max: MAX_SCRIPT_ELEMENT_SIZE,
            }
        );
        assert!(err.to_string().contains("521"));
        assert!(err.to_string().contains("520"));
    }

    #[test]
    fn should_order_lexicographically_and_compare_with_byte_slices() {
        let a = ScriptPush::try_from(b"alpha".as_slice()).unwrap();
        let b = ScriptPush::try_from(b"beta".as_slice()).unwrap();
        assert!(a < b);
        assert_eq!(a, b"alpha");
        assert_eq!(a, *b"alpha");
        assert_eq!(a, b"alpha".as_slice());
    }

    #[test]
    fn should_round_trip_serde_json_as_integer_array_and_reject_oversized_json() {
        let push = ScriptPush::try_from(b"name".as_slice()).unwrap();
        let json = serde_json::to_string(&push).unwrap();
        assert_eq!(json, "[110,97,109,101]");

        let decoded: ScriptPush = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, push);

        let oversized_json = serde_json::to_string(&vec![1u8; 521]).unwrap();
        let err = serde_json::from_str::<ScriptPush>(&oversized_json).unwrap_err();
        assert!(err.to_string().contains("521"));
    }
}
