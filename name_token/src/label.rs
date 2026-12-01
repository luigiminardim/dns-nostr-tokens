use crate::script_push::{ScriptPush, ScriptPushError};
use bitcoin::script::PushBytes;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Label(ScriptPush);

impl Label {
    pub fn try_new(bytes: impl Into<Vec<u8>>) -> Result<Self, ScriptPushError> {
        Ok(Self(ScriptPush::try_from_bytes(bytes)?))
    }

    pub fn as_bytes(&self) -> &[u8] {
        self.0.as_bytes()
    }

    pub fn as_push_bytes(&self) -> &PushBytes {
        self.0.as_push_bytes()
    }
}

impl From<ScriptPush> for Label {
    fn from(push: ScriptPush) -> Self {
        Self(push)
    }
}

impl TryFrom<Vec<u8>> for Label {
    type Error = ScriptPushError;

    fn try_from(bytes: Vec<u8>) -> Result<Self, Self::Error> {
        Self::try_new(bytes)
    }
}

impl TryFrom<&[u8]> for Label {
    type Error = ScriptPushError;

    fn try_from(bytes: &[u8]) -> Result<Self, Self::Error> {
        Self::try_new(bytes)
    }
}

impl AsRef<[u8]> for Label {
    fn as_ref(&self) -> &[u8] {
        self.0.as_bytes()
    }
}

impl PartialEq<[u8]> for Label {
    fn eq(&self, other: &[u8]) -> bool {
        self.0 == other
    }
}

impl PartialEq<&[u8]> for Label {
    fn eq(&self, other: &&[u8]) -> bool {
        self.0 == *other
    }
}

#[cfg(test)]
mod test_label {
    use super::*;
    use crate::script_push::MAX_SCRIPT_ELEMENT_SIZE;

    #[test]
    fn should_accept_labels_up_to_520_bytes() {
        let empty = Label::try_new(Vec::new()).unwrap();
        assert_eq!(empty.as_bytes(), b"");

        let max_bytes = vec![b'a'; MAX_SCRIPT_ELEMENT_SIZE];
        let max_label = Label::try_from(max_bytes.as_slice()).unwrap();
        assert_eq!(max_label.as_bytes(), max_bytes.as_slice());
        assert_eq!(max_label.as_push_bytes().as_bytes(), max_bytes.as_slice());
    }

    #[test]
    fn should_reject_label_exceeding_520_bytes() {
        let err = Label::try_new(vec![b'a'; 521]).unwrap_err();
        assert_eq!(
            err,
            ScriptPushError::ExceedsMaxElementSize {
                len: 521,
                max: MAX_SCRIPT_ELEMENT_SIZE,
            }
        );
    }

    #[test]
    fn should_preserve_vec_u8_json_array_serialization() {
        let label = Label::try_from(b"alice".as_slice()).unwrap();
        let json = serde_json::to_string(&label).unwrap();
        assert_eq!(json, "[97,108,105,99,101]");

        let decoded: Label = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, label);

        let oversized_json = serde_json::to_string(&vec![b'x'; 521]).unwrap();
        assert!(serde_json::from_str::<Label>(&oversized_json).is_err());
    }
}
