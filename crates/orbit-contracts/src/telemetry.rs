//! Evidence contains only a configured source identity, timestamps and typed facts.
//! Never forward untrusted log lines or provider labels.
use serde::Serialize;

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
pub struct Window {
    pub start: i64,
    pub end: i64,
}
impl Window {
    pub fn validate(self) -> Result<Self, &'static str> {
        if self.start < 0
            || self.end <= self.start
            || self.end - self.start > 3600
            || self.end > i64::MAX / 1_000_000_000
        {
            return Err("invalid window");
        }
        Ok(self)
    }
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
pub enum Signal {
    Error,
    Warning,
    Timeout,
    Other,
}
#[derive(Debug, Serialize)]
pub struct Logs {
    pub window: Window,
    pub partial: bool,
    pub records: Vec<(i64, Signal)>,
}
impl Logs {
    pub fn observe(&mut self, second: i64, line: &str) {
        if second < self.window.start || second >= self.window.end || self.records.len() >= 200 {
            self.partial = true;
            return;
        }
        let lower = line.to_ascii_lowercase();
        let signal = if lower.contains("timeout") {
            Signal::Timeout
        } else if lower.contains("error") {
            Signal::Error
        } else if lower.contains("warn") {
            Signal::Warning
        } else {
            Signal::Other
        };
        self.records.push((second, signal));
    }
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
pub enum Condition {
    Missing,
    Delayed,
    Gap,
    Reset,
    Unhealthy,
    Healthy,
}
#[derive(Debug, Serialize)]
pub struct Metric {
    pub window: Window,
    pub count: usize,
    pub last_second: Option<i64>,
    pub condition: Condition,
}
#[derive(Clone, Copy, Debug, Serialize)]
pub enum Rule {
    Minimum(f64),
    Maximum(f64),
    CounterIncrease(f64),
}
impl Rule {
    /// A single series with one expected observation per minute, inclusive end.
    pub fn assess(self, window: Window, points: &[(i64, f64)]) -> Result<Metric, &'static str> {
        window.validate()?;
        let threshold = match self {
            Self::Minimum(v) | Self::Maximum(v) | Self::CounterIncrease(v) => v,
        };
        if !threshold.is_finite()
            || points.len() > 61
            || points
                .iter()
                .any(|(t, v)| !v.is_finite() || *t < window.start || *t > window.end)
            || points.windows(2).any(|p| p[1].0 <= p[0].0)
        {
            return Err("invalid metric series");
        }
        let condition = match (points.first(), points.last()) {
            (Some(first), Some(last)) => {
                if window.end - last.0 >= 60 {
                    Condition::Delayed
                } else if points.len() < 2
                    || first.0 - window.start >= 60
                    || points.windows(2).any(|p| p[1].0 - p[0].0 > 60)
                {
                    Condition::Gap
                } else if matches!(self, Self::CounterIncrease(_))
                    && points.windows(2).any(|p| p[1].1 < p[0].1)
                {
                    Condition::Reset
                } else if match self {
                    Self::Minimum(v) => points.iter().any(|p| p.1 < v),
                    Self::Maximum(v) => points.iter().any(|p| p.1 > v),
                    Self::CounterIncrease(v) => last.1 - first.1 > v,
                } {
                    Condition::Unhealthy
                } else {
                    Condition::Healthy
                }
            }
            _ => Condition::Missing,
        };
        Ok(Metric {
            window,
            count: points.len(),
            last_second: points.last().map(|p| p.0),
            condition,
        })
    }
}

/// Runtime identity used only for equality across a log read. Never forward
/// container IDs or untrusted Kubernetes metadata as log evidence.
#[derive(PartialEq, Eq)]
pub struct LogIdentity {
    container_id: String,
    restart_count: u64,
}
impl LogIdentity {
    pub fn checked(pod: &serde_json::Value, args: &serde_json::Value) -> Option<Self> {
        let metadata = &pod["metadata"];
        let labels = &metadata["labels"];
        let revision = labels
            .get("controller-revision-hash")
            .or_else(|| labels.get("pod-template-hash"))?;
        for (observed, key) in [
            (&metadata["name"], "name"),
            (&metadata["namespace"], "namespace"),
            (&metadata["uid"], "podUid"),
            (revision, "revision"),
        ] {
            let expected = args[key].as_str()?;
            if expected.is_empty() || expected.len() > 253 || observed != expected {
                return None;
            }
        }
        let name = args["container"].as_str()?;
        let mut matches = ["containerStatuses", "initContainerStatuses"]
            .into_iter()
            .filter_map(|k| pod["status"][k].as_array())
            .flatten()
            .filter(|row| row["name"] == name);
        let status = matches.next()?;
        if matches.next().is_some() {
            return None;
        }
        let id = if args["previous"] == true {
            &status["lastState"]["terminated"]["containerID"]
        } else {
            &status["containerID"]
        };
        Some(Self {
            container_id: id.as_str().filter(|s| !s.is_empty())?.into(),
            restart_count: status["restartCount"].as_u64()?,
        })
    }
}

#[test]
fn log_identity_fences_replacements_and_restarts() {
    use serde_json::json;
    let mut args =
        json!({"name":"api","namespace":"demo","podUid":"one","revision":"v1","container":"main"});
    let mut pod = json!({"metadata":{"name":"api","namespace":"demo","uid":"one","labels":{"pod-template-hash":"v1"}},
        "status":{"containerStatuses":[{"name":"main","restartCount":0,"containerID":"a"}]}});
    let first = LogIdentity::checked(&pod, &args).unwrap();
    pod["status"]["containerStatuses"][0]["restartCount"] = json!(1);
    assert!(LogIdentity::checked(&pod, &args).unwrap() != first);
    args["previous"] = json!(true);
    assert!(LogIdentity::checked(&pod, &args).is_none());
    pod["status"]["containerStatuses"][0]["lastState"] = json!({"terminated":{"containerID":"a"}});
    assert!(LogIdentity::checked(&pod, &args).is_some());
    pod["metadata"]["uid"] = json!("two");
    assert!(LogIdentity::checked(&pod, &args).is_none());
}
