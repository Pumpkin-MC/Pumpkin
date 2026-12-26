use pumpkin_macros::api;

pub const API_SINCE: &str = "0.1.0";

/// A 128-bit UUID represented as two 64-bit integers.
#[api]
#[derive(Clone, Copy)]
pub struct Uuid {
    pub high: u64,
    pub low: u64,
}

impl From<uuid::Uuid> for Uuid {
    fn from(value: uuid::Uuid) -> Self {
        let (high, low) = value.as_u64_pair();
        Self { high, low }
    }
}

impl From<Uuid> for uuid::Uuid {
    fn from(value: Uuid) -> Self {
        Self::from_u64_pair(value.high, value.low)
    }
}

/// Generates a new random v4 UUID.
#[api]
#[must_use]
pub fn generate() -> Uuid {
    uuid::Uuid::new_v4().into()
}

/// Parses a UUID from a string. Returns none if the string is not a valid UUID.
#[api]
#[must_use]
pub fn parse(s: &str) -> Option<Uuid> {
    uuid::Uuid::parse_str(s).ok().map(Uuid::from)
}

/// Converts a UUID to its standard string representation.
#[api]
#[must_use]
pub fn to_string(id: Uuid) -> String {
    uuid::Uuid::from(id).to_string()
}
