//! The identification of a processor model.

use std::borrow::Cow;
use std::fmt::{self, Debug, Display, Formatter};

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

/// The value of `MIDR_EL1`: the implementer, the model and the revision of a processor. Linux shows
/// it in `/sys/devices/system/cpu/cpu0/regs/identification/midr_el1`.
#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub struct MainId(u32);

impl MainId {
    /// Returns the ID with this value.
    #[must_use]
    pub const fn new(value: u32) -> Self {
        Self(value)
    }

    /// Returns the ID in a value of `MIDR_EL1`. The upper half of the register is reserved.
    #[must_use]
    pub fn of_register(value: u64) -> Self {
        Self(u32::try_from(value & u64::from(u32::MAX)).unwrap_or(0))
    }
}

impl Display for MainId {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        write!(formatter, "{:#010x}", self.0)
    }
}

impl Debug for MainId {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        Display::fmt(self, formatter)
    }
}

/// The JSON representation is a string in hexadecimal notation, as in Linux.
impl Serialize for MainId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for MainId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        let digits = text.strip_prefix("0x").filter(|digits| {
            // The parser of the standard library also accepts a sign. Linux shows 16 digits.
            digits.len() <= 16 && digits.bytes().all(|digit| digit.is_ascii_hexdigit())
        });
        let value = digits.and_then(|digits| u64::from_str_radix(digits, 16).ok());
        let value = value.and_then(|value| u32::try_from(value).ok());
        value.map(Self).ok_or_else(|| {
            de::Error::custom("must be a 32-bit number in hexadecimal notation, such as 0x413fd0c1")
        })
    }
}

impl JsonSchema for MainId {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("MainId")
    }

    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "string",
            "pattern": "^0x[0-9a-fA-F]{1,16}$",
        })
    }
}
