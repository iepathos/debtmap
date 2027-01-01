//! Single-document YAML parsing.
//!
//! Debtmap does not load user configuration from YAML. Configuration files are
//! TOML (`.debtmap.toml`) via [`crate::config`]. This module parses YAML
//! documents the tool itself reads, such as a pre-commit hook manifest.
//! Diagnostic reports are serialized to YAML elsewhere and are not configuration.
//!
//! Parsing uses serde-saphyr, not `serde_yaml`:
//! - duplicate mapping keys use [`serde_saphyr::DuplicateKeyPolicy::Error`]
//!   (serde_yaml's default; not first-wins or last-wins);
//! - a multi-document stream is rejected instead of returning only the first
//!   document.
//!
//! Untyped documents deserialize into [`serde_json::Value`]. serde-saphyr 1.3
//! has no `Value` enum. Do not reintroduce `serde_yaml::Value`. A YAML sequence
//! is [`serde_json::Value::as_array`], not `as_sequence`.

use serde::de::DeserializeOwned;
use serde_saphyr::DuplicateKeyPolicy;

/// Parse one YAML document.
///
/// Duplicate mapping keys are rejected. A second document is also rejected;
/// this does not keep the first document and ignore the rest.
///
/// # Errors
///
/// Returns an error when `yaml` is not a single YAML document, contains a
/// duplicate mapping key, or does not match `T`.
pub fn from_single_document<T>(yaml: &str) -> Result<T, serde_saphyr::Error>
where
    T: DeserializeOwned,
{
    let options = serde_saphyr::options! {
        duplicate_keys: DuplicateKeyPolicy::Error,
    };
    serde_saphyr::from_str_with_options(yaml, options)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Debug, Deserialize, PartialEq)]
    struct Sample {
        name: String,
        enabled: bool,
    }

    #[test]
    fn unique_keys_parse() {
        let sample: Sample = from_single_document("name: debtmap\nenabled: true\n").unwrap();
        assert_eq!(
            sample,
            Sample {
                name: "debtmap".to_string(),
                enabled: true,
            }
        );
    }

    #[test]
    fn leading_document_marker_is_still_one_document() {
        let value: serde_json::Value =
            from_single_document("---\nname: debtmap\nenabled: true\n").unwrap();
        assert_eq!(value["name"], "debtmap");
        assert_eq!(value["enabled"], true);
    }

    #[test]
    fn duplicate_mapping_keys_are_rejected() {
        let documents = [
            "name: first\nname: second\nenabled: true\n",
            "outer:\n  name: first\n  name: second\n",
        ];

        let struct_error = from_single_document::<Sample>(documents[0])
            .expect_err("typed duplicate key")
            .to_string();
        assert!(
            struct_error.contains("duplicate mapping key"),
            "{struct_error}"
        );

        for yaml in documents {
            let error = from_single_document::<serde_json::Value>(yaml)
                .expect_err(yaml)
                .to_string();
            assert!(
                error.contains("duplicate mapping key"),
                "{yaml} produced {error}"
            );
        }
    }

    #[test]
    fn multi_document_stream_is_rejected() {
        let yaml = "---\nname: first\n---\nname: second\n";
        let error = from_single_document::<serde_json::Value>(yaml)
            .expect_err("multi-document stream")
            .to_string();
        assert!(error.contains("multiple YAML documents"), "{error}");
    }
}
