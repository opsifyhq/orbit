//! Identity of delegated work, shared by every provider. See ADR 0020.
//!
//! A piece of work is an issue in a repository on one provider instance, for one
//! tenant. Which credential reads or writes it is a separate fact: a connection can
//! be replaced without the work becoming other work, and two connections that reach
//! the same repository do not make two pieces of work.
//!
//! Nothing here performs I/O. Adapters resolve the stable identifier and the
//! instance; the platform compares.
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CodeHostKind {
    Github,
    Gitlab,
}

impl CodeHostKind {
    pub const ALL: [Self; 2] = [Self::Github, Self::Gitlab];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Github => "github",
            Self::Gitlab => "gitlab",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "github" => Some(Self::Github),
            "gitlab" => Some(Self::Gitlab),
            _ => None,
        }
    }

    /// Segments a repository path may have. A GitHub repository is `owner/name`. A
    /// GitLab project sits under a namespace up to twenty groups deep.
    fn path_segments(self) -> std::ops::RangeInclusive<usize> {
        match self {
            Self::Github => 2..=2,
            Self::Gitlab => 2..=21,
        }
    }
}

/// One installation of a provider: github.com, a GitHub Enterprise Server, gitlab.com
/// or a self-managed GitLab. The same project path or issue number on two instances
/// is never the same work.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CodeHost {
    pub kind: CodeHostKind,
    /// Scheme, lower-case host, a port when it is not the scheme's default, and for a
    /// GitLab served under a relative URL its path prefix. No trailing slash.
    pub origin: String,
}

impl CodeHost {
    /// The instance behind a connection's API base URL.
    ///
    /// Connections store the API base (`baseUrl`): `https://api.github.com`, a GitHub
    /// Enterprise Server's `https://host/api/v3`, a GitLab's
    /// `https://host[/prefix]/api/v4`. The API suffix is dropped and
    /// `api.github.com` is github.com. A base without the suffix (a proxy, a test
    /// stand-in) is kept as written.
    pub fn from_api_base(kind: CodeHostKind, base: &str) -> Result<Self, &'static str> {
        let invalid = "use an http(s) provider URL without credentials, query or fragment";
        let base = base.trim().trim_end_matches('/');
        let (scheme, rest) = base.split_once("://").ok_or(invalid)?;
        let scheme = scheme.to_ascii_lowercase();
        if !matches!(scheme.as_str(), "http" | "https") {
            return Err(invalid);
        }
        let (authority, path) = match rest.split_once('/') {
            Some((authority, path)) => (authority, path),
            None => (rest, ""),
        };
        if authority.is_empty()
            || authority.contains('@')
            || path.contains(['?', '#'])
            || !authority
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-.:[]".contains(&b))
        {
            return Err(invalid);
        }
        let mut host = authority.to_ascii_lowercase();
        let default_port = if scheme == "https" { ":443" } else { ":80" };
        if let Some(stripped) = host.strip_suffix(default_port) {
            host = stripped.to_owned();
        }
        let mut segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
        if segments.iter().any(|s| {
            matches!(*s, "." | "..")
                || !s
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        }) {
            return Err(invalid);
        }
        // Only spellings known to be the same instance are merged. Anything else
        // keeps its path, so two spellings of one instance stay two instances (work
        // is then not recognized across them) and two instances never become one.
        match kind {
            CodeHostKind::Github => {
                if host == "api.github.com" && segments.is_empty() {
                    host = "github.com".to_owned();
                } else if segments.ends_with(&["api", "v3"]) {
                    segments.truncate(segments.len() - 2);
                }
            }
            CodeHostKind::Gitlab => {
                if segments.ends_with(&["api", "v4"]) {
                    segments.truncate(segments.len() - 2);
                }
            }
        }
        let mut origin = format!("{scheme}://{host}");
        for segment in segments {
            origin.push('/');
            origin.push_str(segment);
        }
        Ok(Self { kind, origin })
    }
}

/// A repository (GitHub) or project (GitLab).
///
/// `id` is the identifier the provider keeps through a rename or a transfer: the
/// GitHub repository's database id, the GitLab project id. `path` is what the
/// repository was called when it was resolved; it is shown and used to address the
/// API, and it is not the identity when an id is known.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RepositoryRef {
    pub instance: CodeHost,
    /// Absent only for identities mapped from version 1 records, which stored a path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
    pub path: String,
}

/// How firmly a repository reference names its repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdentityStrength {
    /// Bound to the provider's stable id.
    Stable,
    /// Bound to a path only: a rename, a transfer or a recreated repository cannot be
    /// told apart from the original.
    PathOnly,
}

/// Whether two references name the same thing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sameness {
    Same,
    Different,
    /// One side has no stable id, so the platform cannot say. Callers treat this as
    /// not the same for anything that grants trust.
    Unknown,
}

impl RepositoryRef {
    pub fn new(instance: CodeHost, id: Option<u64>, path: &str) -> Result<Self, &'static str> {
        let path = path.trim();
        let segments: Vec<&str> = path.split('/').collect();
        if id == Some(0)
            || path.len() > 255
            || !instance.kind.path_segments().contains(&segments.len())
            || segments.iter().any(|s| {
                matches!(*s, "" | "." | "..")
                    || s.len() > 100
                    || s.ends_with(".git")
                    || s.ends_with(".atom")
                    || !s
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
            })
        {
            return Err("use a repository path this provider can have");
        }
        Ok(Self {
            instance,
            id,
            path: path.to_owned(),
        })
    }

    pub fn strength(&self) -> IdentityStrength {
        if self.id.is_some() {
            IdentityStrength::Stable
        } else {
            IdentityStrength::PathOnly
        }
    }

    /// Ids decide when both sides have one: the same id under a new path is the same
    /// repository, and the same path with another id is not. Two path-only references
    /// compare by path, without case, as version 1 did. A stable and a path-only
    /// reference cannot be compared.
    pub fn same(&self, other: &Self) -> Sameness {
        if self.instance != other.instance {
            return Sameness::Different;
        }
        match (self.id, other.id) {
            (Some(a), Some(b)) if a == b => Sameness::Same,
            (Some(_), Some(_)) => Sameness::Different,
            (None, None) if self.path.eq_ignore_ascii_case(&other.path) => Sameness::Same,
            (None, None) => Sameness::Different,
            _ => Sameness::Unknown,
        }
    }
}

/// An issue of one repository, for one tenant. `issue` is the GitHub issue number or
/// the GitLab IID: both are scoped to the repository and repeat across repositories
/// and instances.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkItemRef {
    pub tenant: Uuid,
    pub repository: RepositoryRef,
    pub issue: u64,
}

impl WorkItemRef {
    pub fn new(tenant: Uuid, repository: RepositoryRef, issue: u64) -> Result<Self, &'static str> {
        if issue == 0 {
            return Err("an issue number starts at 1");
        }
        Ok(Self {
            tenant,
            repository,
            issue,
        })
    }

    pub fn same(&self, other: &Self) -> Sameness {
        if self.tenant != other.tenant || self.issue != other.issue {
            return Sameness::Different;
        }
        self.repository.same(&other.repository)
    }

    /// The key one owner of this work is recorded under, whatever connection reached
    /// it. Absent for a path-only reference: ownership across connections needs the
    /// stable id.
    pub fn ownership_key(&self) -> Option<String> {
        self.repository
            .id
            .map(|id| ownership_key(self.tenant, &self.repository.instance, id, self.issue))
    }
}

/// The ownership key from its parts (#700). The repository's path is not part of it:
/// the id names the repository under every name it has, and a work source may address
/// a GitLab project by its numeric id alone.
pub fn ownership_key(tenant: Uuid, instance: &CodeHost, repository_id: u64, issue: u64) -> String {
    format!(
        "{tenant}:{}:{}:{repository_id}#{issue}",
        instance.kind.as_str(),
        instance.origin
    )
}

/// The key that names work by the address its instance reports itself (#700).
///
/// A connection's address is what ORBIT was given; one GitLab instance can be reached
/// through several (a service name inside a cluster, the public name). The instance
/// builds the links in its answers from the one address it is configured with, so the
/// origin of an issue's `web_url` is the same through each of them. GitLab documents
/// no other identifier that a project token can read.
///
/// `None` when the link is absent or is not an http(s) address without credentials:
/// the instance is then not identified, and the caller does not claim the work.
/// Two instances that report the same address (both left at a default) count as one.
pub fn declared_key(
    tenant: Uuid,
    kind: CodeHostKind,
    web_url: &str,
    repository_id: u64,
    issue: u64,
) -> Option<String> {
    let (scheme, rest) = web_url.trim().split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    if !matches!(scheme.as_str(), "http" | "https") || repository_id == 0 || issue == 0 {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.is_empty()
        || !authority
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-.:[]".contains(&b))
    {
        return None;
    }
    let mut host = authority.to_ascii_lowercase();
    let default_port = if scheme == "https" { ":443" } else { ":80" };
    if let Some(stripped) = host.strip_suffix(default_port) {
        host = stripped.to_owned();
    }
    Some(format!(
        "{tenant}:{}:declared:{host}:{repository_id}#{issue}",
        kind.as_str()
    ))
}

/// A pull request (GitHub) or merge request (GitLab). `number` is the pull request
/// number or the merge request IID, scoped to `target`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChangeRequestRef {
    /// The repository the change is proposed to.
    pub target: RepositoryRef,
    /// The repository the head branch lives in.
    pub source: RepositoryRef,
    pub number: u64,
}

impl ChangeRequestRef {
    /// A change whose branch lives in another repository (a fork) is not supported:
    /// the platform authorized a push to the target repository and can only bind what
    /// it sees there.
    pub fn supported(&self) -> Result<(), &'static str> {
        if self.number == 0 {
            return Err("a change request number starts at 1");
        }
        match self.target.same(&self.source) {
            Sameness::Same => Ok(()),
            Sameness::Different => {
                Err("a change request from another repository (a fork) is not supported")
            }
            Sameness::Unknown => {
                Err("the change request's source repository could not be identified")
            }
        }
    }
}

/// The branch a change targets and the exact objects it proposes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Revision {
    pub base_ref: String,
    pub base_sha: String,
    pub head_ref: String,
    pub head_sha: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn instance(kind: CodeHostKind, base: &str) -> CodeHost {
        CodeHost::from_api_base(kind, base).unwrap()
    }

    #[test]
    fn an_instance_is_named_by_its_origin_however_the_api_is_addressed() {
        use CodeHostKind::*;
        for (kind, base, origin) in [
            (Github, "https://api.github.com", "https://github.com"),
            (Github, "https://API.GitHub.com/", "https://github.com"),
            (Github, "https://ghe.example/api/v3", "https://ghe.example"),
            (
                Github,
                "https://ghe.example:443/api/v3/",
                "https://ghe.example",
            ),
            (
                Github,
                "https://ghe.example:8443/api/v3",
                "https://ghe.example:8443",
            ),
            (Gitlab, "https://gitlab.com", "https://gitlab.com"),
            (Gitlab, "https://gitlab.com/api/v4", "https://gitlab.com"),
            (Gitlab, "http://git.internal:80", "http://git.internal"),
            (
                Gitlab,
                "https://dev.example/gitlab/api/v4",
                "https://dev.example/gitlab",
            ),
            (
                Gitlab,
                "https://dev.example/gitlab",
                "https://dev.example/gitlab",
            ),
        ] {
            assert_eq!(instance(kind, base).origin, origin, "{base}");
        }
        // Not a known API base: kept as written, never merged with another instance.
        assert_eq!(
            instance(Github, "https://proxy.example/github").origin,
            "https://proxy.example/github"
        );
        assert_eq!(
            instance(Github, "http://127.0.0.1:4010").origin,
            "http://127.0.0.1:4010"
        );
        for (kind, base) in [
            (Github, "ssh://github.com"),
            (Gitlab, "https://user:secret@git.internal"),
            (Gitlab, "https://git.internal/api/v4?private_token=x"),
            (Gitlab, "https://git.internal/../x"),
            (Gitlab, "git.internal"),
            (Gitlab, "https://"),
        ] {
            assert!(CodeHost::from_api_base(kind, base).is_err(), "{base}");
        }
        // The same host is two instances when the provider differs.
        assert_ne!(
            instance(Github, "https://code.example/api/v3"),
            instance(Gitlab, "https://code.example")
        );
    }

    #[test]
    fn repository_paths_follow_the_provider() {
        let github = instance(CodeHostKind::Github, "https://api.github.com");
        let gitlab = instance(CodeHostKind::Gitlab, "https://git.internal");
        assert!(RepositoryRef::new(github.clone(), Some(1), "acme/app").is_ok());
        for path in [
            "acme",
            "acme/team/app",
            "acme/",
            "/app",
            "acme/..",
            "acme/a b",
            "acme/app.git",
        ] {
            assert!(
                RepositoryRef::new(github.clone(), Some(1), path).is_err(),
                "{path}"
            );
        }
        let deep = (0..20)
            .map(|i| format!("g{i}"))
            .collect::<Vec<_>>()
            .join("/");
        for path in [
            "acme/app",
            "acme/platform/payments/app",
            &format!("{deep}/app"),
        ] {
            assert!(
                RepositoryRef::new(gitlab.clone(), Some(1), path).is_ok(),
                "{path}"
            );
        }
        for path in [
            "app",
            &format!("{deep}/more/app"),
            "acme//app",
            "acme/app.atom",
        ] {
            assert!(
                RepositoryRef::new(gitlab.clone(), Some(1), path).is_err(),
                "{path}"
            );
        }
        assert!(RepositoryRef::new(gitlab, Some(0), "acme/app").is_err());
    }

    #[test]
    fn work_is_the_same_only_within_a_tenant_an_instance_and_a_stable_repository() {
        let tenant = Uuid::from_u128(1);
        let internal = instance(CodeHostKind::Gitlab, "https://git.internal");
        let other_host = instance(CodeHostKind::Gitlab, "https://git.partner.example");
        let repo = |instance: &CodeHost, id, path: &str| {
            RepositoryRef::new(instance.clone(), id, path).unwrap()
        };
        let work = |tenant, repository, issue| WorkItemRef::new(tenant, repository, issue).unwrap();
        let original = work(tenant, repo(&internal, Some(42), "acme/platform/app"), 7);

        // Renamed, and transferred to another group: the id stays, so does the work.
        for path in ["acme/platform/app-renamed", "other-group/app"] {
            let moved = work(tenant, repo(&internal, Some(42), path), 7);
            assert_eq!(original.same(&moved), Sameness::Same, "{path}");
            assert_eq!(original.ownership_key(), moved.ownership_key());
        }
        // A project created later under the old path is another project.
        let recreated = work(tenant, repo(&internal, Some(43), "acme/platform/app"), 7);
        assert_eq!(original.same(&recreated), Sameness::Different);
        // The same project id and IID on another host.
        let elsewhere = work(tenant, repo(&other_host, Some(42), "acme/platform/app"), 7);
        assert_eq!(original.same(&elsewhere), Sameness::Different);
        assert_ne!(original.ownership_key(), elsewhere.ownership_key());
        // The same IID in another project of the same host.
        let sibling = work(tenant, repo(&internal, Some(44), "acme/platform/api"), 7);
        assert_eq!(original.same(&sibling), Sameness::Different);
        // Another tenant reaching the same project.
        let foreign = work(
            Uuid::from_u128(2),
            repo(&internal, Some(42), "acme/platform/app"),
            7,
        );
        assert_eq!(original.same(&foreign), Sameness::Different);
        assert_ne!(original.ownership_key(), foreign.ownership_key());
        // Another issue.
        let next = work(tenant, repo(&internal, Some(42), "acme/platform/app"), 8);
        assert_eq!(original.same(&next), Sameness::Different);
        assert!(WorkItemRef::new(tenant, repo(&internal, Some(42), "acme/app"), 0).is_err());

        // Version 1 stored a path. Two such references compare as version 1 did; one of
        // them against a stable reference proves nothing, and it has no ownership key.
        let by_path = work(tenant, repo(&internal, None, "Acme/Platform/App"), 7);
        let by_path_again = work(tenant, repo(&internal, None, "acme/platform/app"), 7);
        assert_eq!(by_path.same(&by_path_again), Sameness::Same);
        assert_eq!(by_path.same(&original), Sameness::Unknown);
        assert_eq!(by_path.ownership_key(), None);
        assert_eq!(by_path.repository.strength(), IdentityStrength::PathOnly);
        assert_eq!(original.repository.strength(), IdentityStrength::Stable);
    }

    #[test]
    fn a_change_request_from_a_fork_is_not_supported() {
        let github = instance(CodeHostKind::Github, "https://api.github.com");
        let target = RepositoryRef::new(github.clone(), Some(10), "acme/app").unwrap();
        let change = |source: RepositoryRef, number| ChangeRequestRef {
            target: target.clone(),
            source,
            number,
        };
        assert_eq!(change(target.clone(), 5).supported(), Ok(()));
        // Renamed between the push and the read: still the same repository.
        let renamed = RepositoryRef::new(github.clone(), Some(10), "acme/application").unwrap();
        assert_eq!(change(renamed, 5).supported(), Ok(()));
        let fork = RepositoryRef::new(github.clone(), Some(11), "contributor/app").unwrap();
        assert!(change(fork, 5).supported().unwrap_err().contains("fork"));
        let unidentified = RepositoryRef::new(github, None, "acme/app").unwrap();
        assert!(change(unidentified, 5)
            .supported()
            .unwrap_err()
            .contains("could not be identified"));
        assert!(change(target.clone(), 0).supported().is_err());
    }

    #[test]
    fn the_declared_key_follows_the_address_the_instance_reports() {
        let tenant = Uuid::nil();
        let key = |url: &str| declared_key(tenant, CodeHostKind::Gitlab, url, 7, 3);
        // The scheme, the path and a default port do not matter; the host does.
        let public = key("https://gitlab.example.com/group/project/-/issues/3").unwrap();
        assert_eq!(
            key("http://GitLab.Example.com:80/other/-/issues/3"),
            Some(public.clone())
        );
        assert_eq!(
            key("https://gitlab.example.com:443/x"),
            Some(public.clone())
        );
        assert_ne!(
            key("https://gitlab.example.com:8443/x"),
            Some(public.clone())
        );
        assert_ne!(key("https://gitlab.internal/x"), Some(public.clone()));
        // Another project, issue, tenant or kind is other work.
        assert_ne!(
            declared_key(
                tenant,
                CodeHostKind::Gitlab,
                "https://gitlab.example.com/x",
                8,
                3
            ),
            Some(public.clone())
        );
        assert_ne!(
            declared_key(
                tenant,
                CodeHostKind::Gitlab,
                "https://gitlab.example.com/x",
                7,
                4
            ),
            Some(public.clone())
        );
        assert_ne!(
            declared_key(
                Uuid::from_u128(1),
                CodeHostKind::Gitlab,
                "https://gitlab.example.com/x",
                7,
                3
            ),
            Some(public.clone())
        );
        assert_ne!(
            declared_key(
                tenant,
                CodeHostKind::Github,
                "https://gitlab.example.com/x",
                7,
                3
            ),
            Some(public)
        );
        // Not an address an instance can be named by.
        for url in [
            "",
            "gitlab.example.com/x",
            "ftp://gitlab.example.com/x",
            "https://user:secret@gitlab.example.com/x",
            "https:///x",
            "/group/project/-/issues/3",
        ] {
            assert_eq!(key(url), None, "{url}");
        }
        assert_eq!(
            declared_key(
                tenant,
                CodeHostKind::Gitlab,
                "https://gitlab.example.com/x",
                0,
                3
            ),
            None
        );
    }
}
