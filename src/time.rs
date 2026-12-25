//! UTC timestamps built on the maintained `jiff` crate.
//!
//! Session files are JSON with RFC 3339 timestamps. The wire format is kept
//! byte-for-byte identical to the previous `chrono::DateTime<Utc>`
//! serialization (`to_rfc3339_opts(SecondsFormat::AutoSi, true)`), so existing
//! sessions keep loading and new timestamps keep their full precision.

use jiff::Timestamp;
use serde::{Deserialize, Deserializer, Serializer};

/// Returns the current wall-clock time in UTC with nanosecond precision.
pub fn now() -> Timestamp {
    Timestamp::now()
}

/// Whole seconds elapsed between `time` and now, truncated toward zero.
pub fn seconds_since(time: Timestamp) -> i64 {
    (Timestamp::now() - time).as_secs()
}

/// Renders a timestamp exactly like chrono's `DateTime<Utc>` serde output.
///
/// Fractional seconds use 0, 3, 6 or 9 digits, whichever preserves the
/// nanosecond value exactly, and the offset is always the `Z` suffix.
pub fn to_rfc3339(timestamp: Timestamp) -> String {
    let base = timestamp.strftime("%Y-%m-%dT%H:%M:%S").to_string();
    let nanos = timestamp.subsec_nanosecond().rem_euclid(1_000_000_000);
    if nanos == 0 {
        format!("{base}Z")
    } else if nanos % 1_000_000 == 0 {
        format!("{base}.{:03}Z", nanos / 1_000_000)
    } else if nanos % 1_000 == 0 {
        format!("{base}.{:06}Z", nanos / 1_000)
    } else {
        format!("{base}.{nanos:09}Z")
    }
}

/// Serde adapter for RFC 3339 fields using the chrono-compatible wire format.
///
/// Deserialization accepts any RFC 3339 offset and normalizes it to UTC, which
/// matches the previous `DateTime<Utc>` behavior.
pub mod rfc3339 {
    use super::*;

    pub fn serialize<S>(timestamp: &Timestamp, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&to_rfc3339(*timestamp))
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Timestamp, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        raw.parse::<Timestamp>().map_err(serde::de::Error::custom)
    }
}

/// Serde adapter for optional RFC 3339 fields using the chrono-compatible wire format.
pub mod rfc3339_opt {
    use super::*;

    pub fn serialize<S>(timestamp: &Option<Timestamp>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match timestamp {
            Some(ts) => serializer.serialize_some(&to_rfc3339(*ts)),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Option<Timestamp>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = Option::<String>::deserialize(deserializer)?;
        raw.map(|s| s.parse::<Timestamp>().map_err(serde::de::Error::custom))
            .transpose()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn timestamp(seconds: i64, nanos: i32) -> Timestamp {
        Timestamp::new(seconds, nanos).unwrap()
    }

    #[test]
    fn formats_like_chrono_autosi() {
        assert_eq!(to_rfc3339(timestamp(0, 0)), "1970-01-01T00:00:00Z");
        assert_eq!(
            to_rfc3339(timestamp(1_788_652_800, 123_000_000)),
            "2026-09-06T00:00:00.123Z"
        );
        assert_eq!(
            to_rfc3339(timestamp(1_788_652_800, 123_400_000)),
            "2026-09-06T00:00:00.123400Z"
        );
        assert_eq!(
            to_rfc3339(timestamp(1_788_652_800, 123_456_789)),
            "2026-09-06T00:00:00.123456789Z"
        );
    }

    #[test]
    fn parses_legacy_chrono_payloads() {
        for (raw, expected) in [
            ("1969-12-31T23:59:59.750Z", "1969-12-31T23:59:59.750Z"),
            ("2026-09-06T00:00:00Z", "2026-09-06T00:00:00Z"),
            ("2026-09-06T00:00:00.123Z", "2026-09-06T00:00:00.123Z"),
            ("2026-09-06T00:00:00.123400Z", "2026-09-06T00:00:00.123400Z"),
            (
                "2026-09-06T00:00:00.123456789Z",
                "2026-09-06T00:00:00.123456789Z",
            ),
            ("2026-09-06T02:00:00+02:00", "2026-09-06T00:00:00Z"),
        ] {
            let parsed: Timestamp = raw.parse().unwrap();
            assert_eq!(to_rfc3339(parsed), expected, "input {raw}");
        }
    }

    #[test]
    fn round_trips_full_precision_through_json() {
        #[derive(Debug, serde::Serialize, serde::Deserialize)]
        struct Holder {
            #[serde(with = "crate::time::rfc3339")]
            at: Timestamp,
        }

        let at = timestamp(1_788_652_800, 123_456_789);
        let json = serde_json::to_string(&Holder { at }).unwrap();
        assert_eq!(json, r#"{"at":"2026-09-06T00:00:00.123456789Z"}"#);

        let decoded: Holder = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.at, at);
    }
}
