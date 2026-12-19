use axum::body::{Body, Bytes};
use axum::extract::{FromRequest, Request};
use serde::de::DeserializeOwned;

use orbit_domain::ValidationIssue;

use crate::error::ApiError;

/// JSON extractor that converts rejections into the ORBIT error envelope.
///
/// It also refuses a body with a NUL character (`\u0000`) in any string: PostgreSQL text
/// cannot store one, so such a request used to fail with a 500 storage error (#438).
#[derive(Debug, Clone, Copy)]
pub struct ApiJson<T>(pub T);

impl<T, S> FromRequest<S> for ApiJson<T>
where
    T: DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
        let (parts, body) = request.into_parts();
        let bytes = Bytes::from_request(Request::from_parts(parts.clone(), body), state)
            .await
            .map_err(|rejection| {
                ApiError::new(
                    rejection.status(),
                    crate::error::code_for_status(rejection.status()),
                    rejection.body_text(),
                )
            })?;
        if contains_nul_escape(&bytes) {
            return Err(ApiError::validation(vec![ValidationIssue::new(
                "body",
                "text must not contain NUL characters (\\u0000)",
            )]));
        }
        let request = Request::from_parts(parts, Body::from(bytes));
        // Content type and JSON syntax are checked by axum; the typed decoding happens here
        // so a client learns which field is wrong instead of a bare "invalid fields".
        let axum::Json(value) =
            axum::Json::<serde_json::Value>::from_request(request, state).await?;
        decode_body(value).map(Self)
    }
}

/// serde quotes the offending value (`invalid type: string "sk-…", expected u32`,
/// `unknown variant `x``). A client may have put a credential in the wrong field, and
/// rule 4 says such values never come back, so keep the kind of value and drop the value.
pub(crate) fn redact_values(message: &str) -> String {
    static QUOTED: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let quoted = QUOTED.get_or_init(|| {
        regex::Regex::new(r#"^(invalid (?:type|value): [a-z ]+?) (?:"(?:[^"\\]|\\.)*"|`[^`]*`|\S+)(,|$)|^(unknown variant) `[^`]*`"#)
            .expect("valid pattern")
    });
    quoted
        .replace(message, |captures: &regex::Captures| {
            match captures.get(1) {
                Some(head) => format!("{}{}", head.as_str(), &captures[2]),
                None => captures[3].to_string(),
            }
        })
        .into_owned()
}

/// Decode a JSON body into `T`, reporting the failing field path (`spec.connectors[0]`)
/// and serde's reason (`unknown field`, `missing field`, `invalid type`) as a validation
/// issue.
fn decode_body<T: DeserializeOwned>(value: serde_json::Value) -> Result<T, ApiError> {
    serde_path_to_error::deserialize(value).map_err(|error| {
        let path = error.path().to_string();
        let path = if path == "." {
            "body".to_string()
        } else {
            path
        };
        let message = redact_values(&error.inner().to_string());
        ApiError::validation(vec![ValidationIssue::new(path, message)])
    })
}

/// Like [`ApiJson`], but an empty body (no bytes or only whitespace) is the type's
/// default, for actions whose body is optional (restore, approve, reject).
#[derive(Debug, Clone, Copy, Default)]
pub struct OptionalJson<T>(pub T);

impl<T, S> FromRequest<S> for OptionalJson<T>
where
    T: DeserializeOwned + Default,
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
        let (parts, body) = request.into_parts();
        let bytes = Bytes::from_request(Request::from_parts(parts.clone(), body), state)
            .await
            .map_err(|rejection| {
                ApiError::new(
                    rejection.status(),
                    crate::error::code_for_status(rejection.status()),
                    rejection.body_text(),
                )
            })?;
        if bytes.iter().all(u8::is_ascii_whitespace) {
            return Ok(Self(T::default()));
        }
        let ApiJson(value) =
            ApiJson::<T>::from_request(Request::from_parts(parts, Body::from(bytes)), state)
                .await?;
        Ok(Self(value))
    }
}

/// Refuse a request whose path or query string contains an encoded NUL (`%00`).
/// PostgreSQL text cannot store one, so `?q=%00` or a `%00` in a slug used to reach the
/// store and fail with a 500 storage error (#438).
pub async fn reject_nul_in_uri(
    request: Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let uri = request.uri();
    let field = if has_encoded_nul(uri.path()) {
        Some("path")
    } else if uri.query().is_some_and(has_encoded_nul) {
        Some("query")
    } else {
        None
    };
    if let Some(field) = field {
        return ApiError::validation(vec![ValidationIssue::new(
            field,
            "text must not contain NUL characters (%00)",
        )])
        .into_response();
    }
    next.run(request).await
}

/// `%00` is the only encoding of NUL in a URI; a literal NUL byte cannot reach a handler.
/// `%2500` (an encoded "%" followed by "00") is not a NUL.
fn has_encoded_nul(text: &str) -> bool {
    text.contains("%00")
}

/// Whether a JSON text contains the escape `\u0000`. A literal NUL byte is invalid JSON
/// anyway; `\\u0000` (an escaped backslash followed by "u0000") is not a NUL.
fn contains_nul_escape(json: &[u8]) -> bool {
    let mut backslashes = 0usize;
    for (index, byte) in json.iter().enumerate() {
        if *byte == b'\\' {
            backslashes += 1;
            continue;
        }
        if *byte == b'u'
            && backslashes % 2 == 1
            && json.get(index + 1..index + 5) == Some(b"0000".as_slice())
        {
            return true;
        }
        backslashes = 0;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::{contains_nul_escape, decode_body, has_encoded_nul, redact_values};

    #[test]
    fn finds_only_encoded_nul_in_uris() {
        assert!(has_encoded_nul("q=%00"));
        assert!(has_encoded_nul("/api/v1/skills/a%00b"));
        assert!(!has_encoded_nul("q=%2500"));
        assert!(!has_encoded_nul("q=100%25&status=queued"));
    }

    #[test]
    fn finds_only_real_nul_escapes() {
        assert!(contains_nul_escape(br#"{"name":"a\u0000b"}"#));
        assert!(contains_nul_escape(br#"{"name":"\\\u0000"}"#));
        assert!(!contains_nul_escape(br#"{"name":"\\u0000"}"#));
        assert!(contains_nul_escape(br#"{"name":"\u00001"}"#));
        assert!(!contains_nul_escape(br#"{"name":"\u0041"}"#));
        assert!(!contains_nul_escape(b"{\"name\":\"plain\"}"));
    }

    #[derive(Debug, serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    #[allow(dead_code)]
    struct Outer {
        name: String,
        items: Vec<Inner>,
    }

    #[derive(Debug, serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    #[allow(dead_code)]
    struct Inner {
        id: u32,
    }

    #[test]
    fn body_errors_name_the_field() {
        let error = decode_body::<Outer>(serde_json::json!({"name": "a", "items": [{"id": "x"}]}))
            .unwrap_err();
        assert_eq!(error.details[0].path, "items[0].id");
        assert!(error.details[0].message.contains("invalid type"));

        let error = decode_body::<Outer>(serde_json::json!({"items": []})).unwrap_err();
        assert_eq!(error.details[0].path, "body");
        assert!(error.details[0].message.contains("missing field `name`"));

        let error = decode_body::<Outer>(serde_json::json!({"name": "a", "items": [], "extra": 1}))
            .unwrap_err();
        assert!(error.details[0].message.contains("unknown field `extra`"));
    }

    #[test]
    fn body_errors_never_echo_values() {
        let error = decode_body::<Outer>(
            serde_json::json!({"name": "a", "items": [{"id": "sk-live-secret"}]}),
        )
        .unwrap_err();
        let message = &error.details[0].message;
        assert!(!message.contains("sk-live-secret"), "{message}");
        assert!(
            message.starts_with("invalid type: string, expected"),
            "{message}"
        );
        assert!(!error.message.contains("sk-live-secret"));

        #[derive(Debug, serde::Deserialize)]
        #[allow(dead_code)]
        enum Kind {
            A,
        }
        let error = decode_body::<Kind>(serde_json::json!("sk-live-secret")).unwrap_err();
        assert!(
            !error.details[0].message.contains("sk-live-secret"),
            "{}",
            error.details[0].message
        );
        assert!(error.details[0].message.starts_with("unknown variant"));
        assert_eq!(
            redact_values("invalid type: integer `5`, expected a string"),
            "invalid type: integer, expected a string"
        );
        assert_eq!(
            redact_values("missing field `name`"),
            "missing field `name`"
        );
    }
}
