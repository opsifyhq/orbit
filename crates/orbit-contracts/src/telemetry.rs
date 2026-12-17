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
