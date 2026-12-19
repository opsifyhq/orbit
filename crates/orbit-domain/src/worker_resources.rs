//! Worker (execution-plane Pod/container) resource sizing.
//!
//! These are separate from agent execution limits such as `timeoutSeconds`:
//! they size the worker container that runs a harness, not a single execution.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct WorkerResources {
    pub requests: WorkerResourceQuantities,
    pub limits: WorkerResourceQuantities,
    pub workspace: WorkerWorkspace,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct WorkerResourceQuantities {
    /// Kubernetes CPU quantity, e.g. `100m` or `1`.
    pub cpu: Option<String>,
    /// Kubernetes memory quantity, e.g. `256Mi` or `1Gi`.
    pub memory: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct WorkerWorkspace {
    /// EmptyDir size limit for the worker workspace, e.g. `1Gi`.
    pub size_limit: Option<String>,
}

impl Default for WorkerWorkspace {
    fn default() -> Self {
        Self {
            size_limit: Some("1Gi".into()),
        }
    }
}

impl WorkerResources {
    /// Sensible defaults for a launched worker when a profile has no sizing.
    pub fn defaults() -> Self {
        Self {
            requests: WorkerResourceQuantities {
                cpu: Some("100m".into()),
                memory: Some("256Mi".into()),
            },
            limits: WorkerResourceQuantities {
                cpu: Some("1".into()),
                memory: Some("1Gi".into()),
            },
            workspace: WorkerWorkspace::default(),
        }
    }

    /// Fill missing quantities with defaults without overwriting explicit values.
    pub fn with_defaults(mut self) -> Self {
        let defaults = Self::defaults();
        self.requests.cpu = self.requests.cpu.or(defaults.requests.cpu);
        self.requests.memory = self.requests.memory.or(defaults.requests.memory);
        self.limits.cpu = self.limits.cpu.or(defaults.limits.cpu);
        self.limits.memory = self.limits.memory.or(defaults.limits.memory);
        if self.workspace.size_limit.is_none() {
            self.workspace.size_limit = defaults.workspace.size_limit;
        }
        self
    }

    pub fn is_empty(&self) -> bool {
        self.requests.cpu.is_none()
            && self.requests.memory.is_none()
            && self.limits.cpu.is_none()
            && self.limits.memory.is_none()
            && self.workspace.size_limit.is_none()
    }

    pub fn validate(&self) -> Vec<String> {
        let mut issues = Vec::new();
        for (field, value) in [
            ("resources.requests.cpu", self.requests.cpu.as_deref()),
            ("resources.limits.cpu", self.limits.cpu.as_deref()),
        ] {
            if let Some(value) = value {
                if quantity(value, -3).is_none() {
                    issues.push(format!("{field} must be a CPU quantity like 100m or 1"));
                }
            }
        }
        for (field, value) in [
            ("resources.requests.memory", self.requests.memory.as_deref()),
            ("resources.limits.memory", self.limits.memory.as_deref()),
            (
                "resources.workspace.sizeLimit",
                self.workspace.size_limit.as_deref(),
            ),
        ] {
            if let Some(value) = value {
                if quantity(value, 0).is_none() {
                    issues.push(format!(
                        "{field} must be a memory quantity like 256Mi or 1Gi"
                    ));
                }
            }
        }
        if let (Some(request), Some(limit)) = (
            self.requests.cpu.as_deref().and_then(parse_cpu_millis),
            self.limits.cpu.as_deref().and_then(parse_cpu_millis),
        ) {
            if request > limit {
                issues.push("resources.requests.cpu must not exceed limits.cpu".into());
            }
        }
        if let (Some(request), Some(limit)) = (
            self.requests.memory.as_deref().and_then(parse_memory_bytes),
            self.limits.memory.as_deref().and_then(parse_memory_bytes),
        ) {
            if request > limit {
                issues.push("resources.requests.memory must not exceed limits.memory".into());
            }
        }
        issues
    }

    /// [`Self::validate`] for a worker that runs on `target` (`local`, `docker` or
    /// `kubernetes`). A Docker worker's CPU limit becomes `--cpus`, which Docker refuses
    /// below [`DOCKER_MIN_CPU_MILLIS`], so such a limit is refused when the profile is
    /// saved instead of when a worker is launched.
    pub fn validate_for_target(&self, target: &str) -> Vec<String> {
        let mut issues = self.validate();
        if target == "docker"
            && self
                .limits
                .cpu
                .as_deref()
                .and_then(parse_cpu_millis)
                .is_some_and(|millis| millis < DOCKER_MIN_CPU_MILLIS)
        {
            issues.push(
                "resources.limits.cpu must be at least 10m (0.01 CPU) for a docker worker".into(),
            );
        }
        issues
    }
}

/// The smallest CPU limit Docker accepts: `--cpus 0.01`. Kubernetes takes less.
pub const DOCKER_MIN_CPU_MILLIS: u64 = 10;

/// Parse a Kubernetes CPU quantity into millicores, rounded up like Kubernetes does
/// (`0.0001` is `1m`). `None` for zero, which Docker would read as "no limit".
pub fn parse_cpu_millis(value: &str) -> Option<u64> {
    quantity(value.trim(), -3)
}

/// Parse a Kubernetes memory quantity into bytes, rounded up. `None` for zero.
///
/// Older validation accepted an uppercase `K` (which Kubernetes refuses); such a stored
/// value is still read as `k` so the profile keeps its Docker limit. Validation
/// ([`WorkerResources::validate`]) refuses it.
pub fn parse_memory_bytes(value: &str) -> Option<u64> {
    let value = value.trim();
    quantity(value, 0).or_else(|| {
        let number = value.strip_suffix('K')?;
        quantity(&format!("{number}k"), 0)
    })
}

/// A Kubernetes resource quantity in units of `10^scale`, rounded up; `None` when it is
/// not a quantity, is zero or does not fit in a `u64`.
///
/// The grammar (`k8s.io/apimachinery/pkg/api/resource`) is `<sign><number><suffix>`: a
/// number such as `1`, `1.5`, `1.` or `.5`; a binary suffix `Ki Mi Gi Ti Pi Ei`, a
/// decimal one `m "" k M G T P E`, or an exponent `e<n>` / `E<n>`. Negative quantities
/// are refused: these are sizes. The value is computed exactly, not in floating point.
fn quantity(value: &str, scale: i32) -> Option<u64> {
    let unsigned = value.strip_prefix('+').unwrap_or(value);
    let number_len = unsigned
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(unsigned.len());
    let (number, suffix) = unsigned.split_at(number_len);
    let (whole, fraction) = number.split_once('.').unwrap_or((number, ""));
    if (whole.is_empty() && fraction.is_empty()) || fraction.contains('.') {
        return None;
    }
    let mantissa: u128 = format!("{whole}{fraction}").parse().ok()?;
    let mut exponent = -i32::try_from(fraction.len()).ok()?;
    let mut binary = 0u32;
    match suffix {
        "" => {}
        "m" => exponent -= 3,
        "k" => exponent += 3,
        "M" => exponent += 6,
        "G" => exponent += 9,
        "T" => exponent += 12,
        "P" => exponent += 15,
        "E" => exponent += 18,
        "Ki" => binary = 10,
        "Mi" => binary = 20,
        "Gi" => binary = 30,
        "Ti" => binary = 40,
        "Pi" => binary = 50,
        "Ei" => binary = 60,
        _ => {
            let power = suffix.strip_prefix(['e', 'E'])?;
            if !power
                .trim_start_matches(['+', '-'])
                .chars()
                .all(|c| c.is_ascii_digit())
            {
                return None;
            }
            exponent = exponent.checked_add(power.parse::<i32>().ok()?)?;
        }
    }
    let value = mantissa.checked_mul(1u128 << binary)?;
    let exponent = exponent.checked_sub(scale)?;
    let scaled = if exponent >= 0 {
        value.checked_mul(10u128.checked_pow(exponent.unsigned_abs())?)?
    } else {
        match 10u128.checked_pow(exponent.unsigned_abs()) {
            Some(divisor) => value.div_ceil(divisor),
            // The divisor exceeds any u128 value: a non-zero value rounds up to 1.
            None => u128::from(value > 0),
        }
    };
    u64::try_from(scaled).ok().filter(|scaled| *scaled > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Docker refuses `--cpus` below 0.01; Kubernetes takes `1m`.
    #[test]
    fn docker_workers_need_a_cpu_limit_of_at_least_10m() {
        let with_limit = |cpu: &str| WorkerResources {
            limits: WorkerResourceQuantities {
                cpu: Some(cpu.into()),
                memory: None,
            },
            ..Default::default()
        };
        for cpu in ["1m", "9m", "0.0001", "0.009"] {
            let issues = with_limit(cpu).validate_for_target("docker");
            assert!(
                issues
                    .iter()
                    .any(|issue| issue.contains("resources.limits.cpu")),
                "{cpu}: {issues:?}"
            );
            for target in ["kubernetes", "local"] {
                assert!(
                    with_limit(cpu).validate_for_target(target).is_empty(),
                    "{cpu} on {target}"
                );
            }
        }
        for cpu in ["10m", "0.01", "1"] {
            assert!(
                with_limit(cpu).validate_for_target("docker").is_empty(),
                "{cpu}"
            );
        }
        // A request is not a Docker limit.
        let request = WorkerResources {
            requests: WorkerResourceQuantities {
                cpu: Some("1m".into()),
                memory: None,
            },
            ..Default::default()
        };
        assert!(request.validate_for_target("docker").is_empty());
    }

    #[test]
    fn validates_and_orders_quantities() {
        let resources = WorkerResources {
            requests: WorkerResourceQuantities {
                cpu: Some("500m".into()),
                memory: Some("512Mi".into()),
            },
            limits: WorkerResourceQuantities {
                cpu: Some("1".into()),
                memory: Some("1Gi".into()),
            },
            workspace: WorkerWorkspace {
                size_limit: Some("2Gi".into()),
            },
        };
        assert!(resources.validate().is_empty());
        assert_eq!(parse_cpu_millis("1"), Some(1000));
        assert_eq!(parse_cpu_millis("250m"), Some(250));
        assert_eq!(parse_memory_bytes("1Gi"), Some(1024 * 1024 * 1024));
    }

    #[test]
    fn quantities_follow_the_kubernetes_grammar() {
        assert_eq!(parse_memory_bytes("512k"), Some(512_000));
        assert_eq!(parse_memory_bytes("1.5Gi"), Some(1_610_612_736));
        assert_eq!(parse_memory_bytes("1Pi"), Some(1 << 50));
        assert_eq!(parse_memory_bytes("1Ei"), Some(1 << 60));
        assert_eq!(parse_memory_bytes("1e3"), Some(1000));
        assert_eq!(parse_memory_bytes("1E3"), Some(1000));
        assert_eq!(parse_memory_bytes("2E"), Some(2_000_000_000_000_000_000));
        assert_eq!(parse_memory_bytes("+128Mi"), Some(128 << 20));
        assert_eq!(parse_memory_bytes("16Ei"), None, "overflows u64");
        assert_eq!(parse_cpu_millis("1.5"), Some(1500));
        assert_eq!(parse_cpu_millis(".5"), Some(500));
        assert_eq!(parse_cpu_millis("2."), Some(2000));
        assert_eq!(parse_cpu_millis("1e-3"), Some(1));
        // Finer than a millicore rounds up, as Kubernetes does: never 0 (`--cpus 0` is
        // unlimited for Docker).
        assert_eq!(parse_cpu_millis("0.0001"), Some(1));
        assert_eq!(parse_cpu_millis("100.5m"), Some(101));
        for zero in ["0", "0m", "0.0", "0Gi"] {
            assert_eq!(parse_cpu_millis(zero), None, "{zero}");
            assert_eq!(parse_memory_bytes(zero), None, "{zero}");
        }
        for bad in [
            "", ".", "-1", "1.2.3", "1e", "1KiB", "inf", "NaN", "1 Gi", "0x10", "1_000",
        ] {
            assert_eq!(parse_cpu_millis(bad), None, "{bad}");
            assert_eq!(parse_memory_bytes(bad), None, "{bad}");
        }
    }

    #[test]
    fn validation_refuses_what_kubernetes_refuses() {
        let with_memory = |memory: &str| WorkerResources {
            limits: WorkerResourceQuantities {
                memory: Some(memory.into()),
                cpu: None,
            },
            ..Default::default()
        };
        for bad in ["512K", " 1Gi", "1Gi ", "0", "-1Gi"] {
            assert_eq!(with_memory(bad).validate().len(), 1, "{bad:?}");
        }
        for good in ["512k", "1.5Gi", "1Pi", "1e9", "256Mi"] {
            assert!(with_memory(good).validate().is_empty(), "{good:?}");
        }
        // Profiles stored when validation took `512K` keep their Docker limit.
        assert_eq!(parse_memory_bytes("512K"), Some(512_000));
        assert_eq!(parse_memory_bytes(" 1Gi "), Some(1 << 30));
    }

    #[test]
    fn rejects_inverted_limits() {
        let resources = WorkerResources {
            requests: WorkerResourceQuantities {
                cpu: Some("2".into()),
                memory: Some("2Gi".into()),
            },
            limits: WorkerResourceQuantities {
                cpu: Some("500m".into()),
                memory: Some("1Gi".into()),
            },
            ..Default::default()
        };
        let issues = resources.validate();
        assert_eq!(issues.len(), 2);
    }

    #[test]
    fn fills_defaults_without_overwriting() {
        let resources = WorkerResources {
            limits: WorkerResourceQuantities {
                memory: Some("2Gi".into()),
                ..Default::default()
            },
            ..Default::default()
        }
        .with_defaults();
        assert_eq!(resources.requests.cpu.as_deref(), Some("100m"));
        assert_eq!(resources.limits.memory.as_deref(), Some("2Gi"));
    }
}
