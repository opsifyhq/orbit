//! Bounded YAML parsing for user-supplied documents.
//!
//! `serde_yaml`/`unsafe-libyaml` are unmaintained; the workspace uses the maintained
//! `serde_norway` fork under the same dependency name. This module also rejects anchors
//! and aliases before parsing, so a small document cannot expand into a large value.

use serde::de::{Deserialize, DeserializeOwned};

/// Larger imports are rejected before the parser sees them.
pub const MAX_YAML_BYTES: usize = 1024 * 1024;

/// Parse a YAML document with the import limits. Errors are safe to return to a user: they
/// do not include the document body.
pub fn from_str<T: DeserializeOwned>(input: &str) -> Result<T, String> {
    validate(input)?;
    serde_yaml::from_str(input).map_err(|error| format!("invalid YAML: {error}"))
}

/// Parse a YAML value with the same limits.
pub fn value_from_str(input: &str) -> Result<serde_yaml::Value, String> {
    from_str(input)
}

/// Validate the size and reject anchors/aliases.
pub fn validate(input: &str) -> Result<(), String> {
    if input.len() > MAX_YAML_BYTES {
        return Err(format!(
            "YAML input is {} bytes; the limit is {} bytes",
            input.len(),
            MAX_YAML_BYTES
        ));
    }
    refuse_aliases(input)
}

/// Refuse a document with an anchor or an alias. Whether `*name` is one or plain text only
/// the parser knows, so it reads a copy with `*` for every `&`: an anchor is then an alias
/// too, every alias is unknown, and text stays text. Nothing can expand in that copy.
fn refuse_aliases(input: &str) -> Result<(), String> {
    if !input.contains(['&', '*']) {
        return Ok(());
    }
    for document in serde_yaml::Deserializer::from_str(&input.replace('&', "*")) {
        if let Err(error) = serde::de::IgnoredAny::deserialize(document) {
            let error = error.to_string();
            return Err(if error.contains("unknown anchor") {
                "YAML anchors and aliases are not allowed in imports".into()
            } else {
                format!("could not be read without YAML anchors and aliases: {error}")
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_large_documents_and_aliases() {
        assert!(validate(&"x".repeat(MAX_YAML_BYTES + 1)).is_err());
        assert!(validate("base: &base\n  a: 1\ncopy: *base\n").is_err());
        assert!(validate("task: report *all* results\n").is_ok());
    }

    #[test]
    fn text_that_looks_like_an_alias_is_accepted() {
        for text in [
            "instructions: |\n  Use the tools, *never* guess.\n  - *bold* text\n",
            "instructions: |\n  char *p = &buf; use(&buf, *buf);\n",
            "a: \"&x\"\nb: \"*x\"\n",
            "url: http://h/?a=1&b=2\nglob: '*b'\n",
            "a: 1 # &x and *x\n",
            "one: '&x'\n---\ntwo: '*x'\n",
        ] {
            assert_eq!(validate(text), Ok(()), "{text}");
        }
    }

    #[test]
    fn an_alias_is_refused_wherever_it_stands() {
        for text in [
            "a: !!seq &a [x, x]\nb:\n- # c\n  *a\n",
            "a: &a [x, x]\nb: [*a,*a]\n",
            "\u{feff}&a x: *a\n",
            "a: &a x\n*a : b\n",
            "one: 1\n---\na: &a x\nb: *a\n",
            "a: &a [x]\r\nb: !!seq *a\r\n",
            "metadata: &unused\n  name: x\n",
        ] {
            let error = validate(text).unwrap_err();
            assert!(error.contains("aliases"), "{error}: {text}");
        }
    }

    #[test]
    fn parses_a_normal_document() {
        let value: serde_yaml::Value = value_from_str("name: orbit\nsteps:\n  - one\n").unwrap();
        assert_eq!(value["name"], "orbit");
    }
}
