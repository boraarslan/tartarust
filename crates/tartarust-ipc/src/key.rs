use std::fmt;
use std::str::FromStr;

use evdev::KeyCode;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

/// A key or a mouse button of the virtual keyboard. Its text form is the kernel's name, which some
/// keys have several of.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct OutputKey(KeyCode);

impl OutputKey {
    pub fn is_mouse_button(self) -> bool {
        (KeyCode::BTN_LEFT..=KeyCode::BTN_TASK).contains(&self.0)
    }

    pub const fn new(code: KeyCode) -> Self {
        Self(code)
    }

    pub fn code(self) -> KeyCode {
        self.0
    }
}

impl From<KeyCode> for OutputKey {
    fn from(code: KeyCode) -> Self {
        Self(code)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownKey(String);

impl fmt::Display for UnknownKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "there is no key “{}”", self.0)
    }
}

impl std::error::Error for UnknownKey {}

impl FromStr for OutputKey {
    type Err = UnknownKey;

    fn from_str(name: &str) -> Result<Self, UnknownKey> {
        let code = name.parse().map_err(|_| UnknownKey(name.into()))?;
        Ok(Self(code))
    }
}

impl fmt::Display for OutputKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{:?}", self.0)
    }
}

impl fmt::Debug for OutputKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, formatter)
    }
}

impl Serialize for OutputKey {
    fn serialize<Target: Serializer>(&self, target: Target) -> Result<Target::Ok, Target::Error> {
        target.collect_str(self)
    }
}

impl<'text> Deserialize<'text> for OutputKey {
    fn deserialize<Source: Deserializer<'text>>(source: Source) -> Result<Self, Source::Error> {
        let name = String::deserialize(source)?;
        name.parse().map_err(de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_name_of_a_key_is_read_and_one_is_written() {
        let key: OutputKey = serde_json::from_str("\"KEY_ZOOM\"").unwrap();
        assert_eq!(key, KeyCode::KEY_FULL_SCREEN.into());
        assert_eq!(key.to_string().parse(), Ok(key));

        let error = serde_json::from_str::<OutputKey>("\"KEY_TPYO\"").unwrap_err();
        assert!(error.to_string().contains("KEY_TPYO"), "{error}");
        // evdev writes a code without a name in a form that it does not read.
        assert!(
            format!("{:?}", KeyCode(0x2F0))
                .parse::<OutputKey>()
                .is_err()
        );
    }
}
