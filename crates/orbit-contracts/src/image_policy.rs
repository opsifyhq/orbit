//! Registry tags are references. Only an operator baseline identifies the
//! acceptable manifest and known superseded content for one platform.
use serde::Serialize;
use std::collections::BTreeSet;

pub fn digest(value: &str) -> bool {
    value.len() == 71
        && value.starts_with("sha256:")
        && value[7..]
            .bytes()
            .all(|c| c.is_ascii_digit() || matches!(c, b'a'..=b'f'))
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Drift {
    Compliant,
    Outdated,
    Unexpected,
    MixedRollout,
    Unknown,
    Inaccessible,
}
#[derive(Debug)]
pub struct Baseline {
    pub approved: String,
    pub superseded: BTreeSet<String>,
}
impl Baseline {
    /// Supply comparable manifest digests only. An opaque runtime ID or a config
    /// digest is not a manifest and must be represented by None.
    pub fn classify(&self, observed: &[Option<&str>], complete: bool) -> Drift {
        if !complete
            || observed.is_empty()
            || !digest(&self.approved)
            || self.superseded.contains(&self.approved)
            || observed.iter().any(|d| d.is_none_or(|s| !digest(s)))
        {
            return Drift::Unknown;
        }
        let Some(first) = observed[0] else {
            return Drift::Unknown;
        };
        if observed.iter().any(|d| *d != Some(first)) {
            Drift::MixedRollout
        } else if first == self.approved {
            Drift::Compliant
        } else if self.superseded.contains(first) {
            Drift::Outdated
        } else {
            Drift::Unexpected
        }
    }
}
#[test]
fn distinguishes_approved_history_from_unknown_content() {
    let a = format!("sha256:{}", "a".repeat(64));
    let b = format!("sha256:{}", "b".repeat(64));
    let mut policy = Baseline {
        approved: a.clone(),
        superseded: BTreeSet::new(),
    };
    assert_eq!(policy.classify(&[Some(&a)], true), Drift::Compliant);
    assert_eq!(policy.classify(&[Some(&b)], true), Drift::Unexpected);
    policy.superseded.insert(b.clone());
    assert_eq!(policy.classify(&[Some(&b)], true), Drift::Outdated);
    assert_eq!(
        policy.classify(&[Some(&a), Some(&b)], true),
        Drift::MixedRollout
    );
    assert_eq!(policy.classify(&[Some(&a)], false), Drift::Unknown);
    assert_eq!(policy.classify(&[None], true), Drift::Unknown);
}

/// Only a pullable repository-qualified identity can select a manifest.
/// The repository and any mirror mapping come from operator configuration.
pub fn runtime_manifest<'a>(repository: &str, image: &str, runtime: &'a str) -> Option<&'a str> {
    if repository.is_empty() || repository.contains('@') || !repository.contains('/') {
        return None;
    }
    let suffix = image.strip_prefix(repository)?;
    let tag = if let Some((tag, pin)) = suffix.split_once('@') {
        if !digest(pin) {
            return None;
        }
        tag
    } else {
        suffix
    };
    if !tag.is_empty() {
        let tag = tag.strip_prefix(':')?;
        if tag.is_empty()
            || tag.len() > 128
            || tag.starts_with(['.', '-'])
            || !tag
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        {
            return None;
        }
    }
    let runtime = runtime
        .strip_prefix("docker-pullable://")
        .unwrap_or(runtime);
    let id = runtime.strip_prefix(repository)?.strip_prefix('@')?;
    digest(id).then_some(id)
}

#[test]
fn runtime_requires_an_exact_repository_and_manifest_identity() {
    let id = format!("sha256:{}", "b".repeat(64));
    let repo = "registry.example:5000/group/app";
    let tag = format!("{repo}:latest");
    let runtime = format!("docker-pullable://{repo}@{id}");
    assert_eq!(runtime_manifest(repo, &tag, &runtime), Some(id.as_str()));
    assert_eq!(runtime_manifest(repo, &tag, &id), None);
    assert_eq!(
        runtime_manifest(repo, &format!("{repo}:bad/path"), &runtime),
        None
    );
    assert_eq!(
        runtime_manifest(repo, &tag, &format!("{repo}-other@{id}")),
        None
    );
    assert_eq!(
        runtime_manifest(repo, &format!("{repo}-other:latest"), &runtime),
        None
    );
}
