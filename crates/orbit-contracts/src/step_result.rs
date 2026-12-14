//! The result a workflow step reports to the platform (#610).
//!
//! A workflow step that declares outcomes chooses one of them when it finishes, and
//! the workflow's lines branch on it. The step reports its choice in one of two ways:
//!
//! - **Through the broker**, by calling the tool [`REPORT_TOOL`]. The call is checked
//!   against the labels of the step as the run froze them, recorded once, and wins.
//! - **In its answer**, as a last line `OUTCOME: <label>`. This is the path of every
//!   harness without the ORBIT tools and of every run before this contract, and it
//!   is unchanged (`orbit_domain::workflow::parse_outcome`).
//!
//! What a report is, and is not:
//!
//! - It **routes the workflow**: which step runs next. Nothing else reads it.
//! - It is **the agent's statement**. It is never evidence that work outside the
//!   workflow succeeded. A delivery result (ADR 0019, 0020) and the evidence of a
//!   work contract (ADR 0023) come from the platform's own observations, and a
//!   reported label changes neither.
//! - It **does not rescue an execution**. A step whose execution failed or was
//!   cancelled is failed, whatever it reported before.
//! - It is **small**. It names a label and, for a step that declares an
//!   `outputSchema`, one object of that shape for the steps after it (at most
//!   [`orbit_domain::step_data::MAX_DATA_BYTES`]). It does not carry artifacts.
//!
//! The object is checked against the schema of the step as the run froze it, with
//! the closed subset of JSON Schema in [`orbit_domain::step_data`] (ADR 0027). Like
//! the label it is the agent's statement: the platform checked its shape, not its
//! truth, and the next step receives it as untrusted input.
//!
//! The record is written by `orbit-api` from the run it stored. The worker sends the
//! label and a call id, never the list of labels: what a step may report is read from
//! the run, not from the worker.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// The tool's name at the broker. A harness sees it as `orbit_report_outcome` or
/// `mcp__orbit__report_outcome`, like every brokered tool.
pub const REPORT_TOOL: &str = "report_outcome";

/// Where a step's execution input carries the labels it may report:
/// `input.team.step.outcomes`. Written by `orbit-api` when the step starts.
pub const STEP_OUTCOMES_FIELD: &str = "outcomes";

/// Where a step's execution input carries the shape of the object it hands on:
/// `input.team.step.outputSchema`. Absent when the step hands on no data.
pub const STEP_SCHEMA_FIELD: &str = "outputSchema";

/// A call id is an idempotency key: the worker's retry of a call whose answer was lost
/// repeats it and is answered as the first one was.
pub const MAX_CALL_ID_CHARS: usize = 128;

/// How the outcome of a finished step was obtained.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReportedVia {
    /// The step called [`REPORT_TOOL`].
    Tool,
    /// Read from the `OUTCOME:` line of the step's answer.
    Text,
    /// Chosen by a person for a step that finished without one (`needs_attention`).
    /// An audited decision, not the agent's report: it carries no data and is no
    /// more evidence of anything outside the workflow than a report is.
    Operator,
}

impl ReportedVia {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tool => "tool",
            Self::Text => "text",
            Self::Operator => "operator",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "tool" => Some(Self::Tool),
            "text" => Some(Self::Text),
            "operator" => Some(Self::Operator),
            _ => None,
        }
    }
}

/// What the worker's broker sends for one call of the tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StepOutcomeReport {
    pub outcome: String,
    /// Chosen by the broker, once per call of the tool. See [`MAX_CALL_ID_CHARS`].
    pub call_id: String,
    /// The object the step hands on. Sent only for a step that declares a schema, so
    /// a report for any other step is what it was before this field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<Object>)]
    pub data: Option<Value>,
}

/// The answer to a report that was accepted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct StepOutcomeRecorded {
    pub outcome: String,
    /// False when this call id was recorded before: the same call, sent again.
    pub recorded: bool,
}

/// Why a report was not recorded. Nothing is stored for any of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReportRefusal {
    /// The execution is not a step of a workflow run.
    NotAStep,
    /// The step declares no outcomes, so there is nothing to choose.
    NoOutcomes,
    /// The label is not one the step declares. The agent can call again.
    UnknownOutcome { declared: Vec<String> },
    /// Another call was recorded before. The first one stands.
    AlreadyReported { outcome: String },
    /// The step or its execution is no longer running, or was asked to stop.
    NotRunning,
    /// The call id is empty or too long.
    InvalidCallId,
    /// The step declares data to hand on and the report has none. A worker from
    /// before the data existed cannot send it: the step then fails, visibly.
    DataRequired,
    /// The report has data and the step declares none.
    DataNotDeclared,
    /// The data is not what the step's schema describes. The agent can call again.
    InvalidData { reason: String },
}

impl ReportRefusal {
    /// Stable code, used as the error code of the API's envelope.
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotAStep => "not_a_workflow_step",
            Self::NoOutcomes => "step_has_no_outcomes",
            Self::UnknownOutcome { .. } => "unknown_outcome",
            Self::AlreadyReported { .. } => "outcome_already_reported",
            Self::NotRunning => "step_not_running",
            Self::InvalidCallId => "invalid_call_id",
            Self::DataRequired => "step_data_required",
            Self::DataNotDeclared => "step_data_not_declared",
            Self::InvalidData { .. } => "invalid_step_data",
        }
    }

    /// Whether the agent can still succeed by calling the tool again in this run.
    pub fn correctable(&self) -> bool {
        matches!(
            self,
            Self::UnknownOutcome { .. }
                | Self::DataRequired
                | Self::DataNotDeclared
                | Self::InvalidData { .. }
        )
    }
}

impl std::fmt::Display for ReportRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotAStep => f.write_str("this execution is not a step of a workflow run"),
            Self::NoOutcomes => f.write_str("this step declares no outcomes to report"),
            Self::UnknownOutcome { declared } => write!(
                f,
                "not an outcome of this step; choose one of: {}",
                declared.join(", ")
            ),
            Self::AlreadyReported { outcome } => write!(
                f,
                "this step already reported the outcome '{outcome}'; the first report stands"
            ),
            Self::NotRunning => {
                f.write_str("the step is not running any more, so its outcome cannot be reported")
            }
            Self::InvalidCallId => write!(
                f,
                "the call id must have 1 to {MAX_CALL_ID_CHARS} characters"
            ),
            Self::DataRequired => f.write_str(
                "this step hands on data: pass `data` with the outcome; nothing was recorded",
            ),
            Self::DataNotDeclared => f.write_str(
                "this step declares no data to hand on: pass only `outcome`; nothing was recorded",
            ),
            Self::InvalidData { reason } => {
                write!(
                    f,
                    "{reason}; nothing was recorded, call again with corrected data"
                )
            }
        }
    }
}

/// The label a report names, if the step declares it. Labels are compared exactly:
/// the tool's input schema lists them, so nothing is guessed from decorated text as
/// the answer line's parser has to.
pub fn declared_label(declared: &[String], outcome: &str) -> Result<String, ReportRefusal> {
    if declared.is_empty() {
        return Err(ReportRefusal::NoOutcomes);
    }
    declared
        .iter()
        .find(|label| label.as_str() == outcome)
        .cloned()
        .ok_or_else(|| ReportRefusal::UnknownOutcome {
            declared: declared.to_vec(),
        })
}

pub fn valid_call_id(call_id: &str) -> Result<(), ReportRefusal> {
    let length = call_id.chars().count();
    if length == 0 || length > MAX_CALL_ID_CHARS || call_id.chars().any(char::is_control) {
        return Err(ReportRefusal::InvalidCallId);
    }
    Ok(())
}

/// The labels a step may report, as its execution input carries them. Empty when the
/// execution is not a workflow step with outcomes.
pub fn step_outcomes(execution_input: &Value) -> Vec<String> {
    execution_input
        .pointer("/team/step")
        .and_then(|step| step.get(STEP_OUTCOMES_FIELD))
        .and_then(Value::as_array)
        .map(|labels| {
            labels
                .iter()
                .filter_map(|label| label.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// The shape of the object a step hands on, as its execution input carries it.
/// `None` when the step hands on no data, and when what is there is not a schema of
/// the subset: a step is never held to a shape this build cannot check.
pub fn step_output_schema(execution_input: &Value) -> Option<Value> {
    execution_input
        .pointer("/team/step")
        .and_then(|step| step.get(STEP_SCHEMA_FIELD))
        .filter(|schema| orbit_domain::step_data::check_schema(schema).is_ok())
        .cloned()
}

/// The data of a report, checked against what the step declares. `Ok(None)` for a
/// step without a schema that sent none.
pub fn checked_data(
    schema: Option<&Value>,
    data: Option<&Value>,
) -> Result<Option<Value>, ReportRefusal> {
    match (schema, data) {
        (None, None) => Ok(None),
        (None, Some(_)) => Err(ReportRefusal::DataNotDeclared),
        (Some(_), None) => Err(ReportRefusal::DataRequired),
        (Some(schema), Some(data)) => orbit_domain::step_data::check_data(schema, data)
            .map(|()| Some(data.clone()))
            .map_err(|reason| ReportRefusal::InvalidData { reason }),
    }
}

/// The tool's input schema for a step: `outcome` is one of the step's labels, and
/// `data` is the step's own schema when it hands on data.
pub fn tool_input_schema(declared: &[String], data: Option<&Value>) -> Value {
    let mut schema = json!({
        "type": "object",
        "properties": {
            "outcome": {
                "type": "string",
                "enum": declared,
                "description": "The outcome of this step.",
            },
        },
        "required": ["outcome"],
        "additionalProperties": false,
    });
    if let Some(data) = data {
        schema["properties"]["data"] = data.clone();
        schema["required"] = json!(["outcome", "data"]);
    }
    schema
}

/// What the tool tells the agent it is for.
pub fn tool_description(declared: &[String], with_data: bool) -> String {
    let data = if with_data {
        " Pass `data` too: the object this step hands to the steps after it. It is \
         checked against the shape in this tool's input; a refused call records nothing \
         and can be corrected."
    } else {
        ""
    };
    format!(
        "Report the outcome of your step in this workflow: one of {}. Call it once, when \
         your work is done. The platform uses it to decide which step runs next; the first \
         report stands.{data}",
        declared.join(", ")
    )
}

/// What a step is told when the broker serves the tool, after the instruction for
/// the `OUTCOME:` line. The line stays a valid way to report, so a harness that hides
/// the tool from the model still works.
pub fn tool_directive(with_data: bool) -> String {
    let data = if with_data {
        " This step hands on data, so the tool is the only way to finish it: pass `data` \
         with the outcome."
    } else {
        ""
    };
    format!(
        "You also have the ORBIT tool `{REPORT_TOOL}` (shown as `orbit_{REPORT_TOOL}` or \
         `mcp__orbit__{REPORT_TOOL}`). Call it once with your outcome when your work is \
         done; that is the preferred way to report it. The first report stands. If you \
         called it, the OUTCOME line is not needed.{data}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels() -> Vec<String> {
        vec!["pass".into(), "fail".into()]
    }

    #[test]
    fn a_label_is_matched_exactly() {
        assert_eq!(declared_label(&labels(), "pass"), Ok("pass".into()));
        for other in ["Pass", " pass", "pass.", "<pass>", "", "passed"] {
            assert_eq!(
                declared_label(&labels(), other),
                Err(ReportRefusal::UnknownOutcome { declared: labels() }),
                "{other:?}"
            );
        }
        assert_eq!(declared_label(&[], "pass"), Err(ReportRefusal::NoOutcomes));
    }

    #[test]
    fn a_wrong_label_or_wrong_data_can_be_corrected_in_the_same_run() {
        let refusals = [
            ReportRefusal::NotAStep,
            ReportRefusal::NoOutcomes,
            ReportRefusal::UnknownOutcome { declared: labels() },
            ReportRefusal::AlreadyReported {
                outcome: "pass".into(),
            },
            ReportRefusal::NotRunning,
            ReportRefusal::InvalidCallId,
            ReportRefusal::DataRequired,
            ReportRefusal::DataNotDeclared,
            ReportRefusal::InvalidData {
                reason: "data.issue is required".into(),
            },
        ];
        let correctable: Vec<_> = refusals
            .iter()
            .filter(|refusal| refusal.correctable())
            .map(ReportRefusal::code)
            .collect();
        assert_eq!(
            correctable,
            [
                "unknown_outcome",
                "step_data_required",
                "step_data_not_declared",
                "invalid_step_data"
            ]
        );
        let mut codes: Vec<_> = refusals.iter().map(ReportRefusal::code).collect();
        codes.dedup();
        assert_eq!(
            codes.len(),
            refusals.len(),
            "every refusal has its own code"
        );
        assert!(refusals[2].to_string().contains("pass, fail"));
        assert!(refusals[3].to_string().contains("'pass'"));
    }

    #[test]
    fn the_schema_lists_the_steps_labels_and_nothing_else() {
        let schema = tool_input_schema(&labels(), None);
        assert_eq!(
            schema["properties"]["outcome"]["enum"],
            json!(["pass", "fail"])
        );
        assert_eq!(schema["required"], json!(["outcome"]));
        assert_eq!(schema["additionalProperties"], json!(false));
        assert!(schema["properties"].get("data").is_none());
        assert!(!tool_description(&labels(), false).contains("`data`"));
        assert!(!tool_directive(false).contains("`data`"));
    }

    fn shape() -> Value {
        json!({
            "type": "object",
            "properties": {
                "issue": { "type": "integer", "minimum": 1 },
                "files": { "type": "array", "items": { "type": "string" } }
            },
            "required": ["issue"]
        })
    }

    #[test]
    fn a_step_that_hands_on_data_gets_its_schema_in_the_tool_and_must_send_the_data() {
        let schema = tool_input_schema(&labels(), Some(&shape()));
        assert_eq!(schema["properties"]["data"], shape());
        assert_eq!(schema["required"], json!(["outcome", "data"]));
        assert!(tool_description(&labels(), true).contains("`data`"));
        assert!(tool_directive(true).contains("only way to finish"));

        let data = json!({ "issue": 7, "files": ["a.rs"] });
        assert_eq!(
            checked_data(Some(&shape()), Some(&data)),
            Ok(Some(data.clone()))
        );
        assert_eq!(checked_data(None, None), Ok(None));
        assert_eq!(
            checked_data(Some(&shape()), None),
            Err(ReportRefusal::DataRequired)
        );
        assert_eq!(
            checked_data(None, Some(&data)),
            Err(ReportRefusal::DataNotDeclared)
        );
        let refused = checked_data(Some(&shape()), Some(&json!({ "files": [] }))).unwrap_err();
        assert_eq!(refused.code(), "invalid_step_data");
        assert!(
            refused.to_string().starts_with("data.issue is required"),
            "{refused}"
        );
        assert!(refused.to_string().contains("nothing was recorded"));
    }

    #[test]
    fn the_schema_is_read_from_the_step_and_only_when_this_build_can_check_it() {
        let input = json!({"team": {"step": {"outcomes": ["pass"], "outputSchema": shape()}}});
        assert_eq!(step_output_schema(&input), Some(shape()));
        for other in [
            json!({"team": {"step": {"outcomes": ["pass"]}}}),
            json!({"team": {"step": {"outputSchema": {"type": "object", "properties": {"a": {"$ref": "#"}}}}}}),
            json!({"team": {"step": {"outputSchema": "object"}}}),
            // What the payload says is the caller's data.
            json!({"payload": {"team": {"step": {"outputSchema": shape()}}}}),
        ] {
            assert_eq!(step_output_schema(&other), None, "{other}");
        }
    }

    #[test]
    fn labels_are_read_from_the_step_of_the_execution_input() {
        let input = json!({"team": {"step": {"id": "test", "outcomes": ["pass", "fail"]}}});
        assert_eq!(step_outcomes(&input), labels());
        for other in [
            json!({}),
            json!({"team": {"mode": "pipeline"}}),
            json!({"team": {"step": {"id": "test"}}}),
            json!({"team": {"step": {"outcomes": "pass"}}}),
            // What the payload says is the caller's data.
            json!({"payload": {"team": {"step": {"outcomes": ["pass"]}}}}),
        ] {
            assert!(step_outcomes(&other).is_empty(), "{other}");
        }
    }

    #[test]
    fn a_call_id_is_short_and_printable() {
        assert_eq!(valid_call_id("01HZX"), Ok(()));
        assert_eq!(valid_call_id(&"a".repeat(MAX_CALL_ID_CHARS)), Ok(()));
        for bad in [
            String::new(),
            "a".repeat(MAX_CALL_ID_CHARS + 1),
            "a\nb".to_string(),
        ] {
            assert_eq!(valid_call_id(&bad), Err(ReportRefusal::InvalidCallId));
        }
    }

    #[test]
    fn the_wire_names_are_pinned() {
        assert_eq!(
            serde_json::to_value(StepOutcomeReport {
                outcome: "pass".into(),
                call_id: "c1".into(),
                data: None,
            })
            .unwrap(),
            json!({"outcome": "pass", "callId": "c1"})
        );
        assert_eq!(
            serde_json::to_value(StepOutcomeReport {
                outcome: "pass".into(),
                call_id: "c1".into(),
                data: Some(json!({"issue": 7})),
            })
            .unwrap(),
            json!({"outcome": "pass", "callId": "c1", "data": {"issue": 7}})
        );
        assert!(serde_json::from_value::<StepOutcomeReport>(
            json!({"outcome": "pass", "callId": "c1", "declared": ["pass"]})
        )
        .is_err());
        assert_eq!(serde_json::to_value(ReportedVia::Tool).unwrap(), "tool");
        assert_eq!(ReportedVia::parse("text"), Some(ReportedVia::Text));
        assert_eq!(ReportedVia::parse("operator"), Some(ReportedVia::Operator));
        assert_eq!(ReportedVia::parse("guess"), None);
    }
}
