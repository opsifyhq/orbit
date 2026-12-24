//! The mock connector's client: a list of notes this worker keeps in memory.
//!
//! It is the local target of the demo. An agent can read something and ask to change
//! something without a service, an account or a credential. Every mock connection
//! starts with the same three notes. A note that is created stays until this worker
//! process ends: nothing is written to disk or sent anywhere. A worker started for one
//! run (Kubernetes Jobs mode) therefore starts with the three notes each time.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use orbit_contracts::CallError;
use serde_json::{json, Value};
use uuid::Uuid;

/// Notes per connection. The demo never needs more, and memory stays bounded.
const MAX_NOTES: usize = 100;
const MAX_TITLE_CHARS: usize = 200;
const MAX_BODY_CHARS: usize = 2000;

#[derive(Clone)]
struct Note {
    id: u64,
    title: String,
    body: String,
}

impl Note {
    fn json(&self) -> Value {
        json!({ "id": self.id, "title": self.title, "body": self.body })
    }
}

fn initial() -> Vec<Note> {
    [
        (
            "Renew the staging certificate",
            "It expires at the end of the month.",
        ),
        (
            "Order a spare disk for the backup server",
            "The last spare was used in March.",
        ),
        (
            "Update the on-call list",
            "Two people changed teams this quarter.",
        ),
    ]
    .into_iter()
    .zip(1..)
    .map(|((title, body), id)| Note {
        id,
        title: title.into(),
        body: body.into(),
    })
    .collect()
}

fn store() -> &'static Mutex<HashMap<Uuid, Vec<Note>>> {
    static STORE: OnceLock<Mutex<HashMap<Uuid, Vec<Note>>>> = OnceLock::new();
    STORE.get_or_init(Default::default)
}

/// The notes of one mock connection.
pub struct MockNotes {
    connection_id: Uuid,
}

impl MockNotes {
    pub fn for_connection(connection_id: Uuid) -> Self {
        Self { connection_id }
    }

    /// Run one capability. Policy and approval were decided by the broker before this.
    pub fn invoke(&self, capability: &str, arguments: &Value) -> Result<Value, CallError> {
        let mut store = store().lock().unwrap_or_else(|e| e.into_inner());
        let notes = store.entry(self.connection_id).or_insert_with(initial);
        match capability {
            "notes.list" => Ok(json!({
                "notes": notes.iter().map(Note::json).collect::<Vec<_>>()
            })),
            "notes.create" => {
                let title = arguments
                    .get("title")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|title| !title.is_empty())
                    .ok_or("title is required")?;
                let body = arguments
                    .get("body")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim();
                if title.chars().count() > MAX_TITLE_CHARS {
                    return Err(format!("title is longer than {MAX_TITLE_CHARS} characters").into());
                }
                if body.chars().count() > MAX_BODY_CHARS {
                    return Err(format!("body is longer than {MAX_BODY_CHARS} characters").into());
                }
                if notes.len() >= MAX_NOTES {
                    return Err(format!(
                        "the demo keeps at most {MAX_NOTES} notes; restart the worker to start again"
                    )
                    .into());
                }
                let note = Note {
                    id: notes.last().map_or(1, |last| last.id + 1),
                    title: title.to_string(),
                    body: body.to_string(),
                };
                notes.push(note.clone());
                Ok(json!({ "note": note.json() }))
            }
            other => Err(format!("unsupported mock capability '{other}'").into()),
        }
    }
}

/// JSON Schema of a capability's arguments.
pub fn input_schema(capability: &str) -> Value {
    match capability {
        "notes.create" => json!({
            "type": "object",
            "required": ["title"],
            "additionalProperties": false,
            "properties": {
                "title": { "type": "string", "minLength": 1, "maxLength": MAX_TITLE_CHARS },
                "body": { "type": "string", "maxLength": MAX_BODY_CHARS }
            }
        }),
        _ => json!({ "type": "object", "additionalProperties": false, "properties": {} }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_connection_starts_with_the_same_notes_and_keeps_its_own() {
        let first = MockNotes::for_connection(Uuid::now_v7());
        let second = MockNotes::for_connection(Uuid::now_v7());
        let listed = first.invoke("notes.list", &json!({})).unwrap();
        assert_eq!(listed["notes"].as_array().unwrap().len(), 3);
        assert_eq!(listed["notes"][0]["id"], 1);
        assert_eq!(listed["notes"][0]["title"], "Renew the staging certificate");
        assert_eq!(listed, second.invoke("notes.list", &json!({})).unwrap());

        let created = first
            .invoke(
                "notes.create",
                &json!({ "title": " Call the supplier ", "body": "Monday" }),
            )
            .unwrap();
        assert_eq!(
            created["note"],
            json!({ "id": 4, "title": "Call the supplier", "body": "Monday" })
        );
        // The note is there on the next read of this connection, and only there.
        let again = first.invoke("notes.list", &json!({})).unwrap();
        assert_eq!(again["notes"].as_array().unwrap().len(), 4);
        assert_eq!(again["notes"][3], created["note"]);
        let other = second.invoke("notes.list", &json!({})).unwrap();
        assert_eq!(other["notes"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn a_note_needs_a_title_and_the_list_is_bounded() {
        let notes = MockNotes::for_connection(Uuid::now_v7());
        for arguments in [json!({}), json!({ "title": "  " }), json!({ "title": 7 })] {
            assert_eq!(
                notes.invoke("notes.create", &arguments).unwrap_err(),
                "title is required".into()
            );
        }
        let long = "x".repeat(MAX_TITLE_CHARS + 1);
        assert!(notes
            .invoke("notes.create", &json!({ "title": long }))
            .unwrap_err()
            .message
            .contains("longer than"));
        let long = "x".repeat(MAX_BODY_CHARS + 1);
        assert!(notes
            .invoke("notes.create", &json!({ "title": "ok", "body": long }))
            .unwrap_err()
            .message
            .contains("longer than"));
        assert!(notes
            .invoke("notes.delete", &json!({}))
            .unwrap_err()
            .message
            .contains("unsupported"));

        for index in 3..MAX_NOTES {
            notes
                .invoke("notes.create", &json!({ "title": format!("note {index}") }))
                .unwrap();
        }
        assert!(notes
            .invoke("notes.create", &json!({ "title": "one too many" }))
            .unwrap_err()
            .message
            .contains("at most"));
        let listed = notes.invoke("notes.list", &json!({})).unwrap();
        assert_eq!(listed["notes"].as_array().unwrap().len(), MAX_NOTES);
    }
}
