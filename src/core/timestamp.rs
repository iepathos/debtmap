//! UTC formatting shared by reports and analysis receipts.

use jiff::Timestamp;

/// Retain the explicit UTC offset used by existing report metadata.
pub(crate) fn format_rfc3339(timestamp: Timestamp) -> String {
    timestamp.strftime("%Y-%m-%dT%H:%M:%S%.f%:z").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_timestamp_preserves_explicit_offset_and_fraction() {
        for stamp in [
            "2026-12-30T22:12:34+00:00",
            "2026-12-30T22:12:34.123456789+00:00",
        ] {
            assert_eq!(format_rfc3339(stamp.parse().unwrap()), stamp);
        }
    }
}
