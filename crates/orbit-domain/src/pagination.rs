use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use chrono::{DateTime, Utc};
use uuid::Uuid;

/// Opaque keyset cursor: `(created_at, id)` base64url-encoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cursor {
    pub created_at: DateTime<Utc>,
    pub id: Uuid,
}

impl Cursor {
    pub fn new(created_at: DateTime<Utc>, id: Uuid) -> Self {
        Self { created_at, id }
    }

    pub fn encode(&self) -> String {
        let raw = format!("{}|{}", self.created_at.timestamp_micros(), self.id);
        URL_SAFE_NO_PAD.encode(raw)
    }

    pub fn decode(value: &str) -> Option<Self> {
        let decoded = URL_SAFE_NO_PAD.decode(value).ok()?;
        let raw = String::from_utf8(decoded).ok()?;
        let (ts, id) = raw.split_once('|')?;
        let micros: i64 = ts.parse().ok()?;
        let created_at = DateTime::<Utc>::from_timestamp_micros(micros)?;
        Some(Self {
            created_at,
            id: Uuid::parse_str(id).ok()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_roundtrip() {
        let now = Utc::now();
        let cursor = Cursor::new(
            DateTime::<Utc>::from_timestamp_micros(now.timestamp_micros()).unwrap(),
            Uuid::now_v7(),
        );
        let encoded = cursor.encode();
        let decoded = Cursor::decode(&encoded).expect("decodable");
        assert_eq!(decoded.id, cursor.id);
        assert_eq!(decoded.created_at, cursor.created_at);
        assert!(Cursor::decode("not-base64!").is_none());
    }
}
