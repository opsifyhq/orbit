//! The mock harness's scripted tool use.
//!
//! With `"script": "notes"` in its config the mock harness does what an agent with tools
//! does, in a fixed order and without a model: it asks the worker's tool broker which
//! tools it may call, reads the notes, proposes one note and asks the broker to create
//! it. Whether that write runs, waits for a person or is refused is the broker's
//! decision. The script only reports what the broker answered.

use std::time::Duration;

use orbit_contracts::{ExecutionRequest, HarnessError, HarnessErrorKind, HarnessEvent, ToolBridge};
use orbit_domain::LogLevel;
use serde_json::{json, Value};

/// The harness setting that selects a script.
pub(crate) const SCRIPT_SETTING: &str = "script";
/// The one script there is.
pub(crate) const NOTES_SCRIPT: &str = "notes";

const LIST_TOOL: &str = "mock_notes_list";
const CREATE_TOOL: &str = "mock_notes_create";

/// A write can wait for a person. The broker ends that wait itself (15 minutes for one
/// request); this only keeps a lost connection from holding the run for ever.
const CALL_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// The script a harness config asks for, if any.
pub(crate) fn requested(config: &Value) -> Option<&str> {
    config.get(SCRIPT_SETTING).and_then(Value::as_str)
}

/// What the script did: the summary a person reads and the fields added to the output.
pub(crate) struct ScriptResult {
    pub summary: String,
    pub output: Value,
}

/// How the broker answered one tool call.
enum Answer {
    /// The tool ran. The value is its result.
    Done(Value),
    /// The broker answered, and the answer is no: a person rejected it, nobody decided
    /// in time, policy forbids it, or the tool itself failed.
    Refused(String),
}

fn failure(kind: HarnessErrorKind, message: impl Into<String>) -> HarnessError {
    HarnessError::new(kind, message)
}

async fn emit(request: &ExecutionRequest, message: impl Into<String>) {
    if let Some(events) = &request.events {
        let _ = events
            .send(HarnessEvent::log(LogLevel::Info, message))
            .await;
    }
}

struct Broker {
    http: reqwest::Client,
    bridge: ToolBridge,
}

impl Broker {
    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.bridge.url.trim_end_matches('/'))
    }

    async fn tools(&self) -> Result<Vec<String>, HarnessError> {
        let response = self
            .http
            .get(self.url("/tools"))
            .bearer_auth(&self.bridge.token)
            .send()
            .await
            .map_err(|_| unreachable_broker())?;
        if !response.status().is_success() {
            return Err(failure(
                HarnessErrorKind::Unauthorized,
                format!(
                    "the tool broker refused to list tools (HTTP {})",
                    response.status().as_u16()
                ),
            ));
        }
        let body: Value = response.json().await.map_err(|_| bad_answer())?;
        Ok(body["tools"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|tool| tool["name"].as_str().map(str::to_string))
            .collect())
    }

    async fn call(&self, name: &str, arguments: Value) -> Result<Answer, HarnessError> {
        let response = self
            .http
            .post(self.url("/tools/call"))
            .bearer_auth(&self.bridge.token)
            .json(&json!({ "name": name, "arguments": arguments }))
            .send()
            .await
            .map_err(|_| unreachable_broker())?;
        let status = response.status();
        let body: Value = response.json().await.map_err(|_| bad_answer())?;
        if !status.is_success() {
            // A refusal by policy: the capability is not allowed at this autonomy level,
            // or the tool is not on the agent's list.
            return Ok(Answer::Refused(
                body["error"]
                    .as_str()
                    .unwrap_or("the tool broker refused the call")
                    .to_string(),
            ));
        }
        // An MCP tool result: one text item that holds JSON.
        let text = body["content"][0]["text"].as_str().unwrap_or_default();
        let value: Value = serde_json::from_str(text).unwrap_or_else(|_| json!(text));
        if body["isError"].as_bool().unwrap_or(false) {
            return Ok(Answer::Refused(
                value["error"]
                    .as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| text.to_string()),
            ));
        }
        Ok(Answer::Done(value))
    }
}

fn unreachable_broker() -> HarnessError {
    failure(
        HarnessErrorKind::Unavailable,
        "the worker's tool broker did not answer",
    )
}

fn bad_answer() -> HarnessError {
    failure(
        HarnessErrorKind::Protocol,
        "the worker's tool broker sent an answer that is not JSON",
    )
}

/// Why a refused write was refused, as one word for the output and a sentence for people.
fn refusal(reason: &str) -> (&'static str, String) {
    if reason.contains("request rejected") {
        (
            "rejected",
            "A person rejected it, so nothing was written.".into(),
        )
    } else if reason.contains("request expired") {
        (
            "expired",
            "Nobody decided in time, so nothing was written.".into(),
        )
    } else {
        (
            "refused",
            format!("The platform refused the write, so nothing was written. Reason: {reason}"),
        )
    }
}

/// Read the notes, propose one and ask for it to be created.
pub(crate) async fn run_notes(request: &ExecutionRequest) -> Result<ScriptResult, HarnessError> {
    let Some(bridge) = ToolBridge::from_harness_config(&request.harness_config) else {
        return Err(failure(
            HarnessErrorKind::InvalidConfig,
            "The notes script needs the worker's tool broker, and this run has none. \
             Give the agent a mock connection with notes.list and notes.create.",
        ));
    };
    let http = reqwest::Client::builder()
        // The broker listens on loopback. A proxy must never see its token.
        .no_proxy()
        .timeout(CALL_TIMEOUT)
        .build()
        .map_err(|_| failure(HarnessErrorKind::Internal, "could not build an HTTP client"))?;
    let broker = Broker { http, bridge };

    let tools = broker.tools().await?;
    if !tools.iter().any(|tool| tool == LIST_TOOL) {
        return Err(failure(
            HarnessErrorKind::InvalidConfig,
            "The notes script may not read notes. Allow notes.list on the agent's mock connection.",
        ));
    }

    emit(request, "1. Reading the notes").await;
    let notes = match broker.call(LIST_TOOL, json!({})).await? {
        Answer::Done(value) => value["notes"].as_array().cloned().unwrap_or_default(),
        Answer::Refused(reason) => {
            return Err(failure(
                HarnessErrorKind::ExecutionFailed,
                format!("reading the notes was refused: {reason}"),
            ));
        }
    };
    let titles: Vec<&str> = notes
        .iter()
        .filter_map(|note| note["title"].as_str())
        .collect();
    let read = format!(
        "Read {} {}.",
        notes.len(),
        if notes.len() == 1 { "note" } else { "notes" }
    );

    // The proposal depends only on what was read, so the same notes give the same note.
    let title = format!("Summary of {} notes", notes.len());
    let body = if titles.is_empty() {
        "There are no notes yet.".to_string()
    } else {
        format!("Open items: {}.", titles.join("; "))
    };
    let proposed = json!({ "title": title, "body": body });
    emit(request, format!("2. Proposing the note \"{title}\"")).await;

    if !tools.iter().any(|tool| tool == CREATE_TOOL) {
        return Ok(ScriptResult {
            summary: format!(
                "{read} Proposed the note \"{title}\". This agent may not create notes \
                 (notes.create is not allowed), so nothing was written."
            ),
            output: json!({
                "script": NOTES_SCRIPT,
                "notesRead": notes.len(),
                "proposed": proposed,
                "decision": "not_allowed",
            }),
        });
    }

    emit(
        request,
        "3. Asking the platform to create it. A write can wait for a person in Approvals",
    )
    .await;
    let (decision, sentence, note) = match broker.call(CREATE_TOOL, proposed.clone()).await? {
        Answer::Done(value) => {
            let note = value.get("note").cloned().unwrap_or(Value::Null);
            (
                "written",
                "The platform allowed the write and the note was created.".to_string(),
                note,
            )
        }
        Answer::Refused(reason) => {
            let (decision, sentence) = refusal(&reason);
            (decision, sentence, Value::Null)
        }
    };
    emit(request, format!("4. {sentence}")).await;

    Ok(ScriptResult {
        summary: format!("{read} Proposed the note \"{title}\". {sentence}"),
        output: json!({
            "script": NOTES_SCRIPT,
            "notesRead": notes.len(),
            "proposed": proposed,
            "decision": decision,
            "note": note,
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::refusal;

    #[test]
    fn a_refusal_is_named_after_what_the_broker_said() {
        let rejected = refusal("capability 'notes.create' requires approval; request rejected");
        assert_eq!(rejected.0, "rejected");
        let expired = refusal("capability 'notes.create' requires approval; request expired");
        assert_eq!(expired.0, "expired");
        let policy = refusal("capability 'notes.create' is not allowed by policy");
        assert_eq!(policy.0, "refused");
        assert!(policy.1.contains("not allowed by policy"));
    }
}
