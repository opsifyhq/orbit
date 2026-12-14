//! The small typed object a workflow step may hand to the next steps (#610).
//!
//! A step declares what the object looks like with an `outputSchema`. The schema is
//! written by whoever edits the team and is checked in the control plane and in the
//! worker, so it is a closed subset of JSON Schema that this module evaluates
//! itself: no references, no patterns, no remote documents, nothing that can take
//! long on a hostile input. A keyword outside the subset is refused when the team is
//! saved, never ignored (ADR 0027).
//!
//! The subset:
//!
//! - the root is an object: `type: object`, `properties`, optional `required`;
//! - a property is a `string` (`enum`, `maxLength`), an `integer` or `number`
//!   (`minimum`, `maximum`), a `boolean`, an `array` of scalars (`items`,
//!   `maxItems`) or one nested object of scalars and arrays;
//! - `description` anywhere; `additionalProperties` only as `false`, which is also
//!   what its absence means: a property the schema does not name is refused.

use serde_json::Value;

/// The largest schema, serialized.
pub const MAX_SCHEMA_BYTES: usize = 4 * 1024;
/// The largest reported object, serialized. Anything larger is an artifact (#740).
pub const MAX_DATA_BYTES: usize = 8 * 1024;
pub const MAX_PROPERTIES: usize = 32;
pub const MAX_ENUM_VALUES: usize = 32;
pub const MAX_ITEMS: u64 = 64;
pub const MAX_STRING_CHARS: u64 = 2000;
/// The root object and one object inside it.
const MAX_OBJECT_DEPTH: usize = 2;

fn size(value: &Value) -> usize {
    serde_json::to_vec(value).map_or(usize::MAX, |bytes| bytes.len())
}

/// Whether any string or key in `value` holds a NUL character. PostgreSQL's `jsonb`
/// refuses one, so it is refused here with a reason instead of failing at the store.
fn has_nul(value: &Value) -> bool {
    match value {
        Value::String(text) => text.contains('\0'),
        Value::Array(items) => items.iter().any(has_nul),
        Value::Object(fields) => fields
            .iter()
            .any(|(key, field)| key.contains('\0') || has_nul(field)),
        _ => false,
    }
}

fn keys_allowed(
    schema: &serde_json::Map<String, Value>,
    allowed: &[&str],
    at: &str,
) -> Result<(), String> {
    match schema.keys().find(|key| !allowed.contains(&key.as_str())) {
        Some(key) => Err(format!("{at}: `{key}` is not supported here")),
        None => Ok(()),
    }
}

fn bound(
    schema: &serde_json::Map<String, Value>,
    key: &str,
    most: u64,
    at: &str,
) -> Result<u64, String> {
    match schema.get(key) {
        None => Ok(most),
        Some(value) => match value.as_u64() {
            Some(given) if (1..=most).contains(&given) => Ok(given),
            _ => Err(format!("{at}: `{key}` is a whole number from 1 to {most}")),
        },
    }
}

fn limit(
    schema: &serde_json::Map<String, Value>,
    key: &str,
    at: &str,
) -> Result<Option<f64>, String> {
    match schema.get(key) {
        None => Ok(None),
        Some(value) => value
            .as_f64()
            .filter(|number| number.is_finite())
            .map(Some)
            .ok_or_else(|| format!("{at}: `{key}` is a number")),
    }
}

fn check_scalar(
    schema: &serde_json::Map<String, Value>,
    kind: &str,
    at: &str,
) -> Result<(), String> {
    match kind {
        "string" => {
            keys_allowed(schema, &["type", "description", "enum", "maxLength"], at)?;
            bound(schema, "maxLength", MAX_STRING_CHARS, at)?;
            if let Some(values) = schema.get("enum") {
                let values = values
                    .as_array()
                    .filter(|values| (1..=MAX_ENUM_VALUES).contains(&values.len()))
                    .ok_or_else(|| format!("{at}: `enum` lists 1 to {MAX_ENUM_VALUES} strings"))?;
                for (index, value) in values.iter().enumerate() {
                    let text = value
                        .as_str()
                        .filter(|text| text.chars().count() as u64 <= MAX_STRING_CHARS)
                        .ok_or_else(|| format!("{at}: `enum` lists strings"))?;
                    if values[..index].iter().any(|earlier| earlier.as_str() == Some(text)) {
                        return Err(format!("{at}: `enum` lists `{text}` twice"));
                    }
                }
            }
            Ok(())
        }
        "integer" | "number" => {
            keys_allowed(schema, &["type", "description", "minimum", "maximum"], at)?;
            let (low, high) = (limit(schema, "minimum", at)?, limit(schema, "maximum", at)?);
            if matches!((low, high), (Some(low), Some(high)) if low > high) {
                return Err(format!("{at}: `minimum` is above `maximum`"));
            }
            Ok(())
        }
        "boolean" => keys_allowed(schema, &["type", "description"], at),
        other => Err(format!(
            "{at}: type `{other}` is not supported; use string, integer, number, boolean, array or object"
        )),
    }
}

fn check_property(schema: &Value, at: &str, depth: usize) -> Result<(), String> {
    let schema = schema
        .as_object()
        .ok_or_else(|| format!("{at}: a schema is an object"))?;
    let kind = schema
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{at}: `type` is required and names one type"))?;
    match kind {
        "object" => check_object(schema, at, depth + 1),
        "array" => {
            keys_allowed(schema, &["type", "description", "items", "maxItems"], at)?;
            bound(schema, "maxItems", MAX_ITEMS, at)?;
            let items = schema
                .get("items")
                .and_then(Value::as_object)
                .ok_or_else(|| format!("{at}: `items` is required and is a schema"))?;
            let of = items
                .get("type")
                .and_then(Value::as_str)
                .ok_or_else(|| format!("{at}.items: `type` is required and names one type"))?;
            if matches!(of, "array" | "object") {
                return Err(format!(
                    "{at}.items: a list holds strings, numbers or booleans"
                ));
            }
            check_scalar(items, of, &format!("{at}.items"))
        }
        scalar => check_scalar(schema, scalar, at),
    }
}

fn check_object(
    schema: &serde_json::Map<String, Value>,
    at: &str,
    depth: usize,
) -> Result<(), String> {
    if depth > MAX_OBJECT_DEPTH {
        return Err(format!(
            "{at}: an object inside an object inside the data is too deep"
        ));
    }
    keys_allowed(
        schema,
        &[
            "type",
            "description",
            "properties",
            "required",
            "additionalProperties",
        ],
        at,
    )?;
    if schema
        .get("additionalProperties")
        .is_some_and(|value| value != &Value::Bool(false))
    {
        return Err(format!(
            "{at}: `additionalProperties` can only be false; a property the schema does not name is always refused"
        ));
    }
    let properties = schema
        .get("properties")
        .and_then(Value::as_object)
        .filter(|properties| (1..=MAX_PROPERTIES).contains(&properties.len()))
        .ok_or_else(|| format!("{at}: `properties` names 1 to {MAX_PROPERTIES} properties"))?;
    for (name, property) in properties {
        if name.is_empty() || name.chars().count() > 64 || name.chars().any(char::is_control) {
            return Err(format!("{at}: a property name has 1 to 64 characters"));
        }
        check_property(property, &format!("{at}.{name}"), depth)?;
    }
    if let Some(required) = schema.get("required") {
        let required = required
            .as_array()
            .ok_or_else(|| format!("{at}: `required` lists property names"))?;
        for (index, name) in required.iter().enumerate() {
            let name = name
                .as_str()
                .filter(|name| properties.contains_key(*name))
                .ok_or_else(|| format!("{at}: `required` names a property that is not declared"))?;
            if required[..index]
                .iter()
                .any(|earlier| earlier.as_str() == Some(name))
            {
                return Err(format!("{at}: `required` names `{name}` twice"));
            }
        }
    }
    Ok(())
}

/// Whether `schema` is one a step may declare. The error says where and why not.
pub fn check_schema(schema: &Value) -> Result<(), String> {
    let root = schema
        .as_object()
        .ok_or_else(|| "the schema is an object".to_string())?;
    if size(schema) > MAX_SCHEMA_BYTES {
        return Err(format!("the schema is at most {MAX_SCHEMA_BYTES} bytes"));
    }
    if has_nul(schema) {
        return Err("the schema holds a NUL character".into());
    }
    if root.get("type").and_then(Value::as_str) != Some("object") {
        return Err("the schema's `type` is object: a step hands on one object".into());
    }
    check_object(root, "data", 1)
}

fn data_scalar(
    schema: &serde_json::Map<String, Value>,
    kind: &str,
    value: &Value,
    at: &str,
) -> Result<(), String> {
    match kind {
        "string" => {
            let text = value.as_str().ok_or_else(|| format!("{at} is a string"))?;
            let most = schema
                .get("maxLength")
                .and_then(Value::as_u64)
                .unwrap_or(MAX_STRING_CHARS);
            if text.chars().count() as u64 > most {
                return Err(format!("{at} has at most {most} characters"));
            }
            if let Some(values) = schema.get("enum").and_then(Value::as_array) {
                if !values.iter().any(|allowed| allowed.as_str() == Some(text)) {
                    let listed: Vec<&str> = values.iter().filter_map(Value::as_str).collect();
                    return Err(format!("{at} is one of: {}", listed.join(", ")));
                }
            }
            Ok(())
        }
        "integer" | "number" => {
            let number = if kind == "integer" {
                value
                    .as_i64()
                    .map(|whole| whole as f64)
                    .or_else(|| value.as_u64().map(|whole| whole as f64))
                    .ok_or_else(|| format!("{at} is a whole number"))?
            } else {
                value
                    .as_f64()
                    .filter(|number| number.is_finite())
                    .ok_or_else(|| format!("{at} is a number"))?
            };
            if let Some(low) = schema.get("minimum").and_then(Value::as_f64) {
                if number < low {
                    return Err(format!("{at} is at least {low}"));
                }
            }
            if let Some(high) = schema.get("maximum").and_then(Value::as_f64) {
                if number > high {
                    return Err(format!("{at} is at most {high}"));
                }
            }
            Ok(())
        }
        _ => value
            .as_bool()
            .map(|_| ())
            .ok_or_else(|| format!("{at} is true or false")),
    }
}

fn data_value(schema: &Value, value: &Value, at: &str) -> Result<(), String> {
    let Some(schema) = schema.as_object() else {
        return Err(format!("{at}: its schema does not parse"));
    };
    match schema.get("type").and_then(Value::as_str).unwrap_or("") {
        "object" => data_object(schema, value, at),
        "array" => {
            let items = value.as_array().ok_or_else(|| format!("{at} is a list"))?;
            let most = schema
                .get("maxItems")
                .and_then(Value::as_u64)
                .unwrap_or(MAX_ITEMS);
            if items.len() as u64 > most {
                return Err(format!("{at} has at most {most} entries"));
            }
            let Some(of) = schema.get("items").and_then(Value::as_object) else {
                return Err(format!("{at}: its schema does not parse"));
            };
            let kind = of.get("type").and_then(Value::as_str).unwrap_or("");
            for (index, item) in items.iter().enumerate() {
                data_scalar(of, kind, item, &format!("{at}[{index}]"))?;
            }
            Ok(())
        }
        kind => data_scalar(schema, kind, value, at),
    }
}

fn data_object(
    schema: &serde_json::Map<String, Value>,
    value: &Value,
    at: &str,
) -> Result<(), String> {
    let fields = value
        .as_object()
        .ok_or_else(|| format!("{at} is an object"))?;
    let none = serde_json::Map::new();
    let properties = schema
        .get("properties")
        .and_then(Value::as_object)
        .unwrap_or(&none);
    if let Some(name) = fields.keys().find(|name| !properties.contains_key(*name)) {
        let mut declared: Vec<&str> = properties.keys().map(String::as_str).collect();
        declared.sort_unstable();
        return Err(format!(
            "{at}.{name} is not declared; the properties are: {}",
            declared.join(", ")
        ));
    }
    for name in schema
        .get("required")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        if !fields.contains_key(name) {
            return Err(format!("{at}.{name} is required"));
        }
    }
    for (name, field) in fields {
        data_value(&properties[name], field, &format!("{at}.{name}"))?;
    }
    Ok(())
}

/// Whether `data` is what `schema` describes. `schema` must have passed
/// [`check_schema`]. The error names the first thing that is wrong, in words an agent
/// can act on.
pub fn check_data(schema: &Value, data: &Value) -> Result<(), String> {
    if size(data) > MAX_DATA_BYTES {
        return Err(format!(
            "data is at most {MAX_DATA_BYTES} bytes; hand on a summary, not the material itself"
        ));
    }
    if has_nul(data) {
        return Err("data holds a NUL character (\\u0000), which cannot be stored".into());
    }
    check_schema(schema).map_err(|reason| format!("the step's schema is not usable: {reason}"))?;
    data_value(schema, data, "data")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn review() -> Value {
        json!({
            "type": "object",
            "properties": {
                "verdict": { "type": "string", "enum": ["accept", "revise"] },
                "issue": { "type": "integer", "minimum": 1 },
                "score": { "type": "number", "minimum": 0, "maximum": 1 },
                "blocking": { "type": "boolean" },
                "files": { "type": "array", "items": { "type": "string", "maxLength": 200 }, "maxItems": 3 },
                "change": {
                    "type": "object",
                    "properties": { "branch": { "type": "string" }, "commits": { "type": "integer" } },
                    "required": ["branch"]
                }
            },
            "required": ["verdict", "issue"],
            "additionalProperties": false
        })
    }

    #[test]
    fn a_schema_of_the_subset_is_accepted_and_data_is_checked_against_it() {
        check_schema(&review()).unwrap();
        let good = json!({
            "verdict": "revise", "issue": 42, "score": 0.5, "blocking": true,
            "files": ["a.rs", "b.rs"], "change": { "branch": "fix/add", "commits": 2 }
        });
        check_data(&review(), &good).unwrap();
        check_data(&review(), &json!({ "verdict": "accept", "issue": 1 })).unwrap();

        for (data, says) in [
            (json!({ "verdict": "accept" }), "data.issue is required"),
            (
                json!({ "verdict": "maybe", "issue": 1 }),
                "data.verdict is one of: accept, revise",
            ),
            (
                json!({ "verdict": "accept", "issue": 0 }),
                "data.issue is at least 1",
            ),
            (
                json!({ "verdict": "accept", "issue": 1.5 }),
                "data.issue is a whole number",
            ),
            (
                json!({ "verdict": "accept", "issue": "1" }),
                "data.issue is a whole number",
            ),
            (
                json!({ "verdict": "accept", "issue": 1, "score": 2 }),
                "data.score is at most 1",
            ),
            (
                json!({ "verdict": "accept", "issue": 1, "blocking": "yes" }),
                "data.blocking is true or false",
            ),
            (
                json!({ "verdict": "accept", "issue": 1, "files": "a.rs" }),
                "data.files is a list",
            ),
            (
                json!({ "verdict": "accept", "issue": 1, "files": ["a", "b", "c", "d"] }),
                "data.files has at most 3 entries",
            ),
            (
                json!({ "verdict": "accept", "issue": 1, "files": ["a", 2] }),
                "data.files[1] is a string",
            ),
            (
                json!({ "verdict": "accept", "issue": 1, "change": {} }),
                "data.change.branch is required",
            ),
            (
                json!({ "verdict": "accept", "issue": 1, "change": { "branch": "x", "sha": "y" } }),
                "data.change.sha is not declared",
            ),
            (
                json!({ "verdict": "accept", "issue": 1, "extra": true }),
                "data.extra is not declared",
            ),
            (json!(["accept"]), "data is an object"),
            (json!(null), "data is an object"),
        ] {
            let refused = check_data(&review(), &data).unwrap_err();
            assert!(refused.starts_with(says), "{data}: {refused}");
        }
        let long = json!({ "verdict": "accept", "issue": 1, "files": ["x".repeat(201)] });
        assert!(check_data(&review(), &long)
            .unwrap_err()
            .contains("at most 200 characters"));
        let big = json!({ "verdict": "accept", "issue": 1, "files": ["x".repeat(200), "y".repeat(200), "z".repeat(200)],
            "change": { "branch": "b".repeat(2000) } });
        check_data(&review(), &big).unwrap();
    }

    #[test]
    fn a_keyword_outside_the_subset_is_refused_and_never_ignored() {
        let with = |pointer: &str, key: &str, value: Value| {
            let mut schema = review();
            schema.pointer_mut(pointer).unwrap()[key] = value;
            check_schema(&schema).unwrap_err()
        };
        for (pointer, key, value) in [
            ("", "$ref", json!("https://example.test/schema.json")),
            ("", "oneOf", json!([])),
            ("", "patternProperties", json!({})),
            ("", "additionalProperties", json!(true)),
            ("/properties/verdict", "pattern", json!("^(a+)+$")),
            ("/properties/verdict", "format", json!("uri")),
            ("/properties/verdict", "const", json!("accept")),
            ("/properties/issue", "multipleOf", json!(2)),
            ("/properties/files", "uniqueItems", json!(true)),
            ("/properties/change", "$defs", json!({})),
        ] {
            let refused = with(pointer, key, value);
            assert!(
                refused.contains("not supported") || refused.contains("can only be false"),
                "{key}: {refused}"
            );
        }
        for (schema, says) in [
            (json!("object"), "the schema is an object"),
            (
                json!({ "type": "array", "items": { "type": "string" } }),
                "the schema's `type` is object",
            ),
            (json!({ "type": "object" }), "`properties` names 1 to 32"),
            (
                json!({ "type": "object", "properties": {} }),
                "`properties` names 1 to 32",
            ),
            (
                json!({ "type": "object", "properties": { "a": {} } }),
                "`type` is required",
            ),
            (
                json!({ "type": "object", "properties": { "a": { "type": ["string", "null"] } } }),
                "`type` is required",
            ),
            (
                json!({ "type": "object", "properties": { "a": { "type": "null" } } }),
                "type `null` is not supported",
            ),
            (
                json!({ "type": "object", "properties": { "a": { "type": "string" } }, "required": ["b"] }),
                "names a property that is not declared",
            ),
            (
                json!({ "type": "object", "properties": { "a": { "type": "string", "maxLength": 0 } } }),
                "`maxLength` is a whole number",
            ),
            (
                json!({ "type": "object", "properties": { "a": { "type": "string", "enum": [] } } }),
                "`enum` lists 1 to 32",
            ),
            (
                json!({ "type": "object", "properties": { "a": { "type": "string", "enum": ["x", "x"] } } }),
                "lists `x` twice",
            ),
            (
                json!({ "type": "object", "properties": { "a": { "type": "integer", "minimum": 2, "maximum": 1 } } }),
                "`minimum` is above `maximum`",
            ),
            (
                json!({ "type": "object", "properties": { "a": { "type": "array" } } }),
                "`items` is required",
            ),
            (
                json!({ "type": "object", "properties": { "a": { "type": "array", "items": { "type": "object", "properties": {} } } } }),
                "a list holds strings, numbers or booleans",
            ),
            (
                json!({ "type": "object", "properties": { "a": { "type": "object", "properties": { "b": { "type": "object", "properties": { "c": { "type": "string" } } } } } } }),
                "too deep",
            ),
        ] {
            let refused = check_schema(&schema).unwrap_err();
            assert!(refused.contains(says), "{schema}: {refused}");
        }
        let many: serde_json::Map<String, Value> = (0..33)
            .map(|n| (format!("p{n}"), json!({ "type": "boolean" })))
            .collect();
        assert!(check_schema(&json!({ "type": "object", "properties": many })).is_err());
        let wide = json!({ "type": "object", "properties": { "a": { "type": "string", "description": "d".repeat(MAX_SCHEMA_BYTES) } } });
        assert!(check_schema(&wide)
            .unwrap_err()
            .contains("at most 4096 bytes"));
    }

    #[test]
    fn a_nul_character_is_refused_with_a_reason() {
        let schema = json!({ "type": "object", "properties": { "note": { "type": "string" } } });
        let refused = check_data(&schema, &json!({ "note": "a\u{0}b" })).unwrap_err();
        assert!(
            refused.starts_with("data holds a NUL character"),
            "{refused}"
        );
        check_data(&schema, &json!({ "note": "a\\u0000b" })).unwrap();
        let named = json!({ "type": "object", "properties": {
            "note": { "type": "string", "enum": ["ok", "bad\u{0}"] } } });
        assert_eq!(
            check_schema(&named).unwrap_err(),
            "the schema holds a NUL character"
        );
    }

    #[test]
    fn data_larger_than_the_cap_is_refused_whatever_the_schema_allows() {
        let schema = json!({ "type": "object", "properties": {
            "notes": { "type": "array", "items": { "type": "string" } } } });
        let data = json!({ "notes": vec!["n".repeat(1000); 9] });
        assert!(check_data(&schema, &data)
            .unwrap_err()
            .starts_with("data is at most 8192 bytes"));
    }
}
