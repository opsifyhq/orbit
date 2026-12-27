//! Git operations for coding agents.
//!
//! Credentials are injected only into the short-lived git child process via
//! `GIT_ASKPASS`; they are not written to the repository remote URL or workspace files.

use std::io::Write;
use std::path::Path;
use std::process::{Output, Stdio};
use std::time::Duration;

use orbit_contracts::CallError;
use serde_json::Value;
use tempfile::TempPath;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use crate::client::{WorkerClient, WorkerConnection};
#[path = "git_review.rs"]
pub(crate) mod review;

/// Paths ORBIT writes into a workspace, or removes from a checkout before a run
/// (`harness_files::REMOVED_PATHS`). `repo.commit` never stages them, so neither ORBIT's
/// files nor those removals end up in the repository.
pub(crate) const ORBIT_GENERATED_PATHS: &[&str] = &[
    "AGENTS.md",
    "opencode.json",
    "opencode.jsonc",
    ".opencode/agent",
    ".opencode/agents",
    ".opencode/plugin",
    ".opencode/plugins",
    ".opencode/tool",
    ".opencode/tools",
    ".opencode/mode",
    ".opencode/modes",
    ".opencode/opencode.json",
    ".opencode/opencode.jsonc",
    ".opencode/package.json",
    ".opencode/bun.lock",
    ".opencode/bun.lockb",
    ".opencode/node_modules",
    ".opencode/skills",
    ".pi/mcp.json",
    ".pi/settings.json",
    ".pi/extensions",
    ".pi/skills",
    ".pi-sessions",
];
const GIT_CLONE_TIMEOUT: Duration = Duration::from_secs(300);
const GIT_PUSH_TIMEOUT: Duration = Duration::from_secs(300);
/// Local-only git operations (config, add, reset, commit): these never touch the network.
const GIT_LOCAL_TIMEOUT: Duration = Duration::from_secs(120);

/// Why a git operation was stopped before it finished. Carried inside the `anyhow` error
/// so callers can tell a cancel from a timeout without matching on message text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitAbort {
    Cancelled,
    TimedOut { op: &'static str, seconds: u64 },
}

impl std::fmt::Display for GitAbort {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => write!(f, "repository checkout cancelled"),
            Self::TimedOut { op, seconds } => {
                write!(f, "git {op} timed out after {seconds} seconds")
            }
        }
    }
}

impl std::error::Error for GitAbort {}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoSpec {
    pub connection_id: Option<uuid::Uuid>,
    pub repository: String,
    #[serde(default)]
    pub path: String,
    // `primary` in the payload only orders the manifest; where a repository lives is
    // decided by `repo_directory` alone.
    #[serde(default)]
    pub branch: Option<String>,
}

/// Where a repository of the workspace lives. The single rule for checkout and for the
/// broker's repo tools, which used to disagree about a primary repository with an empty
/// path in a multi-repository workspace (#307): the workspace root holds the repository
/// only when it is the only one; otherwise each repository without a path gets a
/// directory named after it.
pub fn repo_directory(workspace: &Path, spec: &RepoSpec, single: bool) -> std::path::PathBuf {
    if !spec.path.is_empty() {
        workspace.join(&spec.path)
    } else if single {
        workspace.to_path_buf()
    } else {
        workspace.join(spec.repository.split('/').next_back().unwrap_or("repo"))
    }
}

/// Every repository of a workspace gets a directory of its own. A clone found in place
/// is taken as already checked out, so two repositories in one directory (`acme/web`
/// and `partner/web` without a path) or one inside the other would make the tools of
/// one act on the other's clone. Compared case-insensitively, as on macOS file systems.
fn ensure_separate_directories(specs: &[RepoSpec], single: bool) -> anyhow::Result<()> {
    let relative = |spec: &RepoSpec| -> std::path::PathBuf {
        repo_directory(Path::new(""), spec, single)
            .components()
            .map(|part| part.as_os_str().to_string_lossy().to_lowercase())
            .collect()
    };
    for (index, first) in specs.iter().enumerate() {
        let a = relative(first);
        for second in &specs[index + 1..] {
            let b = relative(second);
            if a.starts_with(&b) || b.starts_with(&a) {
                anyhow::bail!(
                    "repositories {} and {} would use the same workspace directory ({}); give one of them its own path",
                    first.repository,
                    second.repository,
                    if a.starts_with(&b) { &b } else { &a }.display()
                );
            }
        }
    }
    Ok(())
}

pub fn repo_specs(input: &Value) -> Vec<RepoSpec> {
    input
        .get("payload")
        .and_then(|payload| payload.get("repositories"))
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| serde_json::from_value::<RepoSpec>(item.clone()).ok())
                .collect()
        })
        .unwrap_or_default()
}

fn validate_repo_path(path: &str) -> anyhow::Result<()> {
    if path.is_empty() {
        return Ok(());
    }
    if path.starts_with('/') || path.starts_with('\\') || path.contains(":") {
        anyhow::bail!("repository path must be a relative workspace path");
    }
    if path
        .split('/')
        .any(|segment| segment.is_empty() || segment == "." || segment == "..")
    {
        anyhow::bail!("repository path cannot escape the workspace");
    }
    Ok(())
}

fn git_available() -> bool {
    which("git")
}

fn which(binary: &str) -> bool {
    std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).any(|path| path.join(binary).is_file()))
        .unwrap_or(false)
}

/// Environment variables a worker-side git child may inherit. Everything else
/// (notably `ORBIT_WORKER_TOKEN`, `ORBIT_API_URL`, provider keys) is dropped.
///
/// `GIT_SSL_CAINFO` / `GIT_SSL_CAPATH` carry the custom CA bundle that the Helm chart and
/// the launcher mount (`caCertificates`): git built against libcurl-gnutls, as in the
/// Debian-based worker images, ignores `SSL_CERT_FILE` (#300). `GIT_SSL_NO_VERIFY` is
/// deliberately not inherited.
const GIT_ENV_ALLOWLIST: &[&str] = &[
    "PATH",
    "HOME",
    "LANG",
    "TMPDIR",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "CURL_CA_BUNDLE",
    "GIT_SSL_CAINFO",
    "GIT_SSL_CAPATH",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
    "no_proxy",
];

/// Overrides that beat repository-local config for keys that would otherwise execute
/// workspace-controlled programs.
const GIT_HARDENING_CONFIG: &[&str] = &[
    "core.hooksPath=/dev/null",
    "core.fsmonitor=false",
    "core.sshCommand=",
    "diff.external=",
    "protocol.file.allow=never",
    "protocol.ext.allow=never",
    "commit.gpgsign=false",
];

fn is_git_inherited_name(name: &str) -> bool {
    GIT_ENV_ALLOWLIST.contains(&name) || name.starts_with("LC_")
}

/// The single constructor for every worker-side git invocation.
///
/// The agent can write anywhere in the workspace, including `.git/`, so git must not
/// run with the worker's environment or honour workspace-controlled execution hooks:
/// the environment is cleared and rebuilt from an allowlist, system and global config
/// are disabled, and hooks, fsmonitor, ssh command and external diff are overridden.
/// Repository-local `filter.*` and similar drivers cannot be overridden by name ahead of
/// time, so callers must run [`ensure_safe_repo_config`] before using a repository.
pub(crate) fn git_command(workspace: &Path) -> Command {
    let mut command = Command::new("git");
    command.env_clear();
    for (name, value) in std::env::vars_os() {
        if name.to_str().is_some_and(is_git_inherited_name) {
            command.env(name, value);
        }
    }
    command
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .current_dir(workspace);
    for setting in GIT_HARDENING_CONFIG {
        command.arg("-c").arg(setting);
    }
    if let Some(setting) = redirect_setting(&orbit_security::OutboundPolicy::from_env()) {
        command.arg("-c").arg(setting);
    }
    command
}

/// #707: git is not behind the HTTP guard, so in allowlist mode it follows no redirect
/// at all; a listed Git host cannot send a clone or push to another one.
fn redirect_setting(policy: &orbit_security::OutboundPolicy) -> Option<&'static str> {
    policy
        .is_allowlist_only()
        .then_some("http.followRedirects=false")
}

/// The repository URL, checked against the outbound policy in allowlist mode before git
/// runs (#707): a connection left on the public default, or naming a host that is not
/// listed, is refused here instead of being tried. Open mode checks nothing, as before.
/// The check resolves the name once and git resolves it again; NetworkPolicy is what
/// holds between the two.
async fn repository_url(
    connection: &WorkerConnection,
    repo: &str,
    policy: &orbit_security::OutboundPolicy,
) -> anyhow::Result<String> {
    // As the URL standard writes it, so git names the server as `apply_git_auth` does.
    let url = reqwest::Url::parse(&unchecked_repository_url(connection, repo)?)
        .map_err(|error| anyhow::anyhow!("the connection's clone URL is not valid: {error}"))?
        .to_string();
    if policy.is_allowlist_only() {
        orbit_security::check_outbound_url(&url, policy)
            .await
            .map_err(|error| anyhow::anyhow!("repository URL refused: {error}"))?;
    }
    Ok(url)
}

/// True when a config key can make git execute a program or load more config from a
/// path the agent controls.
fn is_dangerous_config_key(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    let section = key.split('.').next().unwrap_or("");
    if matches!(
        section,
        "filter" | "include" | "includeif" | "credential" | "gpg"
    ) {
        return true;
    }
    // `url.*.insteadOf` / `pushInsteadOf` rewrite even an explicit push URL, and `http.*`
    // (proxy, sslVerify, sslCAInfo, extraHeader) can redirect or intercept the request
    // that carries the connection token (#301). Clones never write either section.
    if matches!(section, "url" | "http") {
        return true;
    }
    if (key.starts_with("diff.") && (key.ends_with(".textconv") || key.ends_with(".command")))
        || (key.starts_with("merge.") && key.ends_with(".driver"))
    {
        return true;
    }
    matches!(
        key.as_str(),
        "core.pager"
            | "core.editor"
            | "core.askpass"
            | "core.gitproxy"
            | "core.attributesfile"
            | "sequence.editor"
    )
}

/// Refuse to run git when the repository config defines drivers that execute programs.
///
/// Refusing (rather than blanking each driver with `-c filter.<name>.clean=`) is more
/// robust: it covers every driver kind (filter, textconv, merge, credential helper,
/// includes) and cannot miss a name. System and global config are disabled, so any hit
/// comes from the workspace itself; legitimate clones define none of these keys.
pub(crate) async fn ensure_safe_repo_config(
    workspace: &Path,
    cancel: &CancellationToken,
) -> anyhow::Result<()> {
    let mut command = git_command(workspace);
    command.args(["config", "--list", "--name-only", "--includes", "-z"]);
    let output = run_git(command, cancel, GIT_LOCAL_TIMEOUT, "config").await?;
    if !output.status.success() {
        anyhow::bail!(
            "could not read repository config: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let listing = String::from_utf8_lossy(&output.stdout);
    if let Some(key) = listing
        .split('\0')
        .map(|entry| entry.trim_end_matches('\n'))
        .find(|key| is_dangerous_config_key(key))
    {
        anyhow::bail!(
            "refusing to run git: repository config defines '{key}', which can execute programs"
        );
    }
    Ok(())
}

/// The same refusal for every repository nested in `workspace`, at any depth: a submodule,
/// or a repository that `git add` would make one. `git add` and `git commit` look for
/// changes inside them, with the configuration found there.
pub(crate) async fn ensure_safe_nested_repositories(
    workspace: &Path,
    cancel: &CancellationToken,
) -> anyhow::Result<()> {
    let mut seen = std::collections::HashSet::new();
    let mut pending = vec![workspace.to_path_buf()];
    while let Some(dir) = pending.pop() {
        // A link can lead back to a directory that is done.
        if !seen.insert(std::fs::canonicalize(&dir)?) {
            continue;
        }
        if dir != workspace {
            ensure_safe_repo_config(&dir, cancel).await?;
        }
        for listing in [&["--stage"][..], &["--others", "--exclude-standard"]] {
            let mut command = git_command(&dir);
            command.args(["ls-files", "-z"]).args(listing);
            let output = run_git(command, cancel, GIT_LOCAL_TIMEOUT, "ls-files").await?;
            if !output.status.success() {
                anyhow::bail!(
                    "could not list nested repositories: {}",
                    String::from_utf8_lossy(&output.stderr).trim()
                );
            }
            for entry in output.stdout.split(|byte| *byte == 0) {
                // `160000 <commit> 0<tab><path>` names a submodule. Of the untracked
                // files only a repository is listed as a directory, `<path>/`.
                let nested = if listing == ["--stage"] {
                    entry
                        .strip_prefix(b"160000 ")
                        .and_then(|rest| rest.splitn(2, |byte| *byte == b'\t').nth(1))
                } else {
                    entry.strip_suffix(b"/")
                };
                let Some(nested) = nested else { continue };
                let nested = std::str::from_utf8(nested)
                    .map_err(|_| anyhow::anyhow!("a nested repository has an unreadable name"))?;
                let nested = dir.join(nested);
                // Without `.git` it is an empty directory: the submodule is not fetched.
                if nested.join(".git").exists() {
                    pending.push(nested);
                }
            }
        }
    }
    Ok(())
}

fn commit_command(workspace: &Path, message: &str) -> Command {
    let mut command = git_command(workspace);
    command.args([
        "-c",
        "user.name=ORBIT Agent",
        "-c",
        "user.email=orbit@localhost",
        "commit",
        "--no-verify",
        "-m",
        message,
    ]);
    command
}

/// A new bare repository that only knows where the objects of `workspace` are. A push runs
/// here and not in the workspace: there the agent, or a process it left running, can write
/// configuration that sends git, and the token with it, somewhere else (a remote named
/// after the push URL, a submodule that is pushed along, a rewritten URL). Removed on drop.
async fn push_repository(
    workspace: &Path,
    cancel: &CancellationToken,
) -> anyhow::Result<tempfile::TempDir> {
    let mut command = git_command(workspace);
    command.args([
        "rev-parse",
        "--show-object-format",
        "--path-format=absolute",
        "--git-path",
        "objects",
        "--git-path",
        "shallow",
    ]);
    let found = run_git(command, cancel, GIT_LOCAL_TIMEOUT, "rev-parse").await?;
    let paths = String::from_utf8(found.stdout)?;
    let mut paths = paths.lines();
    let (true, Some(format), Some(objects), Some(shallow)) = (
        found.status.success(),
        paths.next(),
        paths.next(),
        paths.next(),
    ) else {
        anyhow::bail!("the workspace is not a git repository");
    };

    let repository = tempfile::Builder::new()
        .prefix("orbit-git-push-")
        .tempdir()?;
    let mut command = git_command(repository.path());
    // Without a template: no hooks, whatever the image installs.
    command
        .args(["init", "--quiet", "--bare", "--template="])
        .arg(format!("--object-format={format}"));
    let init = run_git(command, cancel, GIT_LOCAL_TIMEOUT, "init").await?;
    anyhow::ensure!(
        init.status.success(),
        "could not prepare the push: {}",
        String::from_utf8_lossy(&init.stderr).trim()
    );
    let info = repository.path().join("objects/info");
    std::fs::create_dir_all(&info)?;
    std::fs::write(info.join("alternates"), format!("{objects}\n"))?;
    // A checkout is a shallow clone: git must know where its history ends.
    if Path::new(shallow).is_file() {
        std::fs::copy(shallow, repository.path().join("shallow"))?;
    }
    Ok(repository)
}

/// Push one object to an explicit URL, from a [`push_repository`].
fn push_command(repository: &Path, url: &str, branch: &str, source: &str) -> Command {
    let mut command = git_command(repository);
    command.args([
        "push",
        "--no-verify",
        "--no-recurse-submodules",
        url,
        &format!("{source}:refs/heads/{branch}"),
    ]);
    command
}

/// The HTTPS URL of `repo` on the connection's host, before the policy check. Only
/// [`repository_url`] may call this, so no git call can skip the check.
///
/// Without `cloneBaseUrl` the host is the instance the connection's API base names.
/// The public host is used only when the connection names no instance at all, so a
/// self-managed connection never clones from, pushes to, or offers its token to it.
fn unchecked_repository_url(connection: &WorkerConnection, repo: &str) -> anyhow::Result<String> {
    use orbit_domain::work::{CodeHost, CodeHostKind};
    let config = &connection.connection.config;
    let text = |key: &str| {
        config
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
    };
    let gitlab = connection.connector.slug == "gitlab";
    let clone_base = match (text("cloneBaseUrl"), text("baseUrl")) {
        (Some(base), _) => base.to_owned(),
        (None, Some(api)) => {
            let kind = if gitlab {
                CodeHostKind::Gitlab
            } else {
                CodeHostKind::Github
            };
            CodeHost::from_api_base(kind, api)
                .map_err(|_| anyhow::anyhow!("the connection's base URL names no Git host"))?
                .origin
        }
        (None, None) if gitlab => "https://gitlab.com".to_owned(),
        (None, None) => "https://github.com".to_owned(),
    };
    Ok(format!("{}/{repo}.git", clone_base.trim_end_matches('/')))
}

/// What git runs to ask for a credential. Git names the server in its question, and only
/// the connection's own gets an answer: the same host and port, over the same scheme or
/// over https. A redirect to another server gets nothing.
const ASKPASS_SCRIPT: &str = r#"#!/bin/sh
host=${ORBIT_GIT_ORIGIN:?}
host=${host#*://}
case "$1" in
  "Username for '$ORBIT_GIT_ORIGIN': " | "Username for 'https://$host': ")
    printf '%s' "${ORBIT_GIT_USERNAME:-x-access-token}" ;;
  "Password for '${ORBIT_GIT_ORIGIN%%://*}://"*"@$host': " | "Password for 'https://"*"@$host': ")
    printf '%s' "$ORBIT_GIT_TOKEN" ;;
  *)
    echo "the connection's credential is only for $ORBIT_GIT_ORIGIN" >&2
    exit 1 ;;
esac
"#;

fn write_askpass() -> anyhow::Result<TempPath> {
    let mut file = tempfile::Builder::new()
        .prefix(".orbit-git-askpass-")
        .suffix(".sh")
        .tempfile()?;
    file.write_all(ASKPASS_SCRIPT.as_bytes())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = file.as_file().metadata()?.permissions();
        permissions.set_mode(0o700);
        file.as_file().set_permissions(permissions)?;
    }
    // Close the write handle before git execs the script. Linux returns ETXTBSY
    // ("text file busy") when execve() targets a file that is still open for writing.
    // TempPath keeps the path alive (and deletes it on drop) without an open handle.
    file.flush()?;
    Ok(file.into_temp_path())
}

async fn stage_workspace_changes(
    workspace: &Path,
    harness_dir: &Path,
    cancel: &CancellationToken,
) -> anyhow::Result<()> {
    ensure_safe_repo_config(workspace, cancel).await?;
    let mut command = git_command(workspace);
    command.args(["rev-parse", "--verify", "HEAD"]);
    let head = run_git(command, cancel, GIT_LOCAL_TIMEOUT, "rev-parse").await?;
    let generated: Vec<String> = generated_paths(workspace, harness_dir)
        .into_iter()
        .map(|(dir, name)| format!(":(top,literal){dir}{name}"))
        .collect();
    let unstage = if head.status.success() {
        let mut command = git_command(workspace);
        command
            .args(["reset", "--quiet", "HEAD", "--"])
            .args(&generated);
        run_git(command, cancel, GIT_LOCAL_TIMEOUT, "reset").await?
    } else {
        let mut command = git_command(workspace);
        command
            .args(["rm", "--cached", "--ignore-unmatch", "-r", "--"])
            .args(&generated);
        run_git(command, cancel, GIT_LOCAL_TIMEOUT, "rm").await?
    };
    if !unstage.status.success() {
        anyhow::bail!(
            "could not unstage ORBIT-generated files: {}",
            String::from_utf8_lossy(&unstage.stderr).trim()
        );
    }

    ensure_safe_nested_repositories(workspace, cancel).await?;
    let mut command = git_command(workspace);
    add_workspace_args(&mut command, workspace, harness_dir);
    let add = run_git(command, cancel, GIT_LOCAL_TIMEOUT, "add").await?;
    if !add.status.success() {
        anyhow::bail!(
            "git add failed: {}",
            String::from_utf8_lossy(&add.stderr).trim()
        );
    }
    Ok(())
}

pub(crate) fn add_workspace_args(command: &mut Command, workspace: &Path, harness_dir: &Path) {
    command.args(["add", "-A", "--", "."]);
    for (dir, name) in generated_paths(workspace, harness_dir) {
        // Git treats even literal exclusions as explicitly requested ignored
        // files. A single-character class matches the same path without
        // requesting it. Glob mode needs a separate match for descendants.
        let (first, rest) = name.split_at(1); // static ASCII paths above
        let mut pattern = String::from(":(top,exclude,glob)");
        for (index, c) in dir.char_indices() {
            // The first one always: a pattern that starts with the plain name of a
            // submodule makes git refuse the whole command.
            if index == 0 || matches!(c, '*' | '?' | '[' | '\\') {
                pattern.push('\\');
            }
            pattern.push(c);
        }
        pattern.push_str(&format!("[{first}]{rest}"));
        command.arg(&pattern).arg(format!("{pattern}/**"));
    }
}

/// What `repo.commit` leaves out of the repository at `root`, as (directory, name): ORBIT's
/// files at the top and where the harness starts, and between the two only what is removed
/// from a checkout, so that an `AGENTS.md` there stays the agent's to change.
fn generated_paths(root: &Path, harness_dir: &Path) -> Vec<(String, &'static str)> {
    let mut paths: Vec<(String, &'static str)> = ORBIT_GENERATED_PATHS
        .iter()
        .map(|name| (String::new(), *name))
        .collect();
    let down = crate::harness_files::directories_down_to(root, harness_dir);
    for (index, dir) in down.iter().enumerate() {
        let names = ORBIT_GENERATED_PATHS.iter().filter(|name| {
            index == 0
                || **name == "opencode.json"
                || crate::harness_files::REMOVED_PATHS.contains(name)
        });
        paths.extend(names.map(|name| (format!("{}/", dir.display()), *name)));
    }
    paths
}

/// Let git ask `askpass` for the credential of `url`'s server.
fn apply_git_auth(
    command: &mut Command,
    askpass: &Path,
    url: &str,
    username: &str,
) -> anyhow::Result<()> {
    let origin = reqwest::Url::parse(url)?.origin().ascii_serialization();
    command
        .env("GIT_ASKPASS", askpass)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("ORBIT_GIT_ORIGIN", origin)
        .env("ORBIT_GIT_USERNAME", username);
    Ok(())
}

fn git_username(connection: &WorkerConnection) -> String {
    connection
        .connection
        .config
        .get("gitUsername")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| {
            if connection.connector.slug == "gitlab" {
                "oauth2".into()
            } else {
                "x-access-token".into()
            }
        })
}

pub(crate) fn input_string(input: &Value, key: &str) -> Option<String> {
    input
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            input
                .get("payload")
                .and_then(|payload| payload.get(key))
                .and_then(Value::as_str)
                .map(str::to_string)
        })
}

fn repo_name(connection: &WorkerConnection, input: &Value) -> Option<String> {
    input_string(input, "repository").or_else(|| {
        connection
            .connection
            .config
            .get("defaultRepository")
            .or_else(|| connection.connection.config.get("defaultProject"))
            .and_then(Value::as_str)
            .map(str::to_string)
    })
}

/// Whether `repo` is a repository name this worker puts in a clone or push URL.
///
/// GitHub names are `owner/repo`. A GitLab project is named by its full path, and a
/// project in a subgroup has more than two segments (`group/subgroup/project`), which
/// is the usual layout on a self-managed instance (#696). Each segment is a plain
/// name: nothing that could leave the instance's path or read as an option.
fn valid_repository_name(connector: &str, repo: &str) -> bool {
    let segments: Vec<&str> = repo.split('/').collect();
    let plain = |segment: &&str| {
        !segment.is_empty()
            && !matches!(*segment, "." | "..")
            && segment
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    let depth_ok = if connector == "gitlab" {
        segments.len() >= 2
    } else {
        segments.len() == 2
    };
    depth_ok && segments.iter().all(plain) && !repo.starts_with('-')
}

/// Refuse a name that is no repository, and one outside the connection's allowlist. The
/// list is read as the connector tools read it. An entry that is a project's id counts
/// only when the instance says that `repo` is that project.
async fn validate_repo(
    connection: &WorkerConnection,
    repo: &str,
    policy: orbit_security::OutboundPolicy,
) -> anyhow::Result<()> {
    use crate::gitlab;
    let on_gitlab = connection.connector.slug == "gitlab";
    if !valid_repository_name(&connection.connector.slug, repo) {
        if on_gitlab {
            anyhow::bail!("repository must be a project path such as group/project");
        }
        anyhow::bail!("repository must be owner/repo");
    }
    let config = &connection.connection.config;
    let set = |key: &&str| {
        config
            .get(*key)
            .and_then(Value::as_array)
            .is_some_and(|list| !list.is_empty())
    };
    let Some(key) = ["allowedRepositories", "allowedProjects"]
        .into_iter()
        .find(set)
    else {
        return Ok(());
    };
    let allowed = gitlab::path_list(config, key);
    if allowed.contains(&gitlab::normalize_path(repo)) {
        return Ok(());
    }
    if on_gitlab && gitlab::holds_an_id(&allowed) {
        let http = orbit_security::GuardedHttp::new(Duration::from_secs(30), policy);
        let token = connection
            .credential
            .as_ref()
            .map(|secret| secret.value.clone());
        let host = gitlab::GitLabClientConfig::from_connection(config, token);
        let (id, path) = gitlab::resolve_project(&http, &host, repo)
            .await
            .map_err(|error| {
                anyhow::anyhow!(
                    "repository {repo} could not be checked against the connection's {key}: {error}"
                )
            })?;
        if path.eq_ignore_ascii_case(repo) && allowed.contains(&id.to_string()) {
            return Ok(());
        }
    }
    anyhow::bail!("repository {repo} is not in the connection's {key}")
}

/// A workspace may use a different connector for each repository. Keep only
/// the public slug alongside the status message, never the resolved credential.
pub struct CheckoutNote {
    pub message: String,
    connector: Option<String>,
}

impl CheckoutNote {
    fn new(message: String, connection: Option<&WorkerConnection>) -> Self {
        Self {
            message,
            connector: connection.map(|c| c.connector.slug.clone()),
        }
    }

    pub fn event_data(&self) -> Value {
        let mut data = serde_json::json!({ "capability": "repo.checkout" });
        if let Some(slug) = &self.connector {
            data["connector"] = Value::String(slug.clone());
        }
        data
    }
}

/// Clone one repository into the workspace before the harness starts.
/// `checkout_workspace` calls it for each repository of the execution.
pub async fn checkout(
    client: &WorkerClient,
    execution_id: uuid::Uuid,
    connection_id: Option<uuid::Uuid>,
    input: &Value,
    workspace: &Path,
    cancel: &CancellationToken,
) -> anyhow::Result<Option<CheckoutNote>> {
    if cancel.is_cancelled() {
        return Err(GitAbort::Cancelled.into());
    }
    let Some(connection_id) = connection_id else {
        return Ok(None);
    };
    let connection = client.connection(execution_id, connection_id).await?;
    let Some(repo) = repo_name(&connection, input) else {
        return Ok(Some(CheckoutNote::new(
            "repository checkout skipped: no repository configured".into(),
            Some(&connection),
        )));
    };
    checkout_repository(
        client,
        execution_id,
        connection_id,
        &repo,
        input_string(input, "branch").as_deref(),
        workspace,
        cancel,
    )
    .await
    .map(Some)
}

/// Check out the repository list from the execution payload sequentially. Each note is
/// sent on `notes` as soon as its repository is there: the control plane ends a run that
/// says nothing for as long as a few large clones take together.
///
/// A single repository preserves the current root layout for compatibility; multiple
/// repositories are cloned into their declared workspace subdirectories.
pub async fn checkout_workspace(
    client: &WorkerClient,
    execution_id: uuid::Uuid,
    default_connection_id: Option<uuid::Uuid>,
    input: &Value,
    workspace: &Path,
    notes: &tokio::sync::mpsc::UnboundedSender<CheckoutNote>,
    cancel: &CancellationToken,
) -> anyhow::Result<()> {
    if cancel.is_cancelled() {
        return Err(GitAbort::Cancelled.into());
    }
    let specs = repo_specs(input);
    if specs.is_empty() {
        if let Some(note) = checkout(
            client,
            execution_id,
            default_connection_id,
            input,
            workspace,
            cancel,
        )
        .await?
        {
            let _ = notes.send(note);
        }
        return Ok(());
    }

    let single = specs.len() == 1;
    for spec in &specs {
        validate_repo_path(&spec.path)?;
    }
    ensure_separate_directories(&specs, single)?;
    for spec in &specs {
        if cancel.is_cancelled() {
            return Err(GitAbort::Cancelled.into());
        }
        let target = repo_directory(workspace, spec, single);
        let connection_id = spec
            .connection_id
            .or(default_connection_id)
            .ok_or_else(|| anyhow::anyhow!("repository '{}' has no connection", spec.repository))?;
        let note = checkout_repository(
            client,
            execution_id,
            connection_id,
            &spec.repository,
            spec.branch.as_deref(),
            &target,
            cancel,
        )
        .await?;
        let _ = notes.send(note);
    }
    Ok(())
}

async fn checkout_repository(
    client: &WorkerClient,
    execution_id: uuid::Uuid,
    connection_id: uuid::Uuid,
    repo: &str,
    branch: Option<&str>,
    workspace: &Path,
    cancel: &CancellationToken,
) -> anyhow::Result<CheckoutNote> {
    if cancel.is_cancelled() {
        return Err(GitAbort::Cancelled.into());
    }
    if workspace.join(".git").exists() {
        return Ok(CheckoutNote::new(
            format!("repository {repo} already checked out"),
            None,
        ));
    }
    if !git_available() {
        anyhow::bail!("repo.checkout requires git in the worker image");
    }
    let connection = client.connection(execution_id, connection_id).await?;
    let policy = orbit_security::OutboundPolicy::from_env();
    validate_repo(&connection, repo, policy.clone()).await?;
    let token = connection
        .credential
        .as_ref()
        .map(|secret| secret.value.clone());
    let askpass = match &token {
        Some(_) => Some(write_askpass()?),
        None => None,
    };
    let username = git_username(&connection);
    tokio::fs::create_dir_all(workspace).await?;
    let mut command = git_command(workspace);
    command.args(["clone", "--depth", "1"]);
    if let Some(branch) = branch.filter(|branch| !branch.is_empty()) {
        command.args(["--branch", branch]);
    }
    let url = repository_url(&connection, repo, &policy).await?;
    command.arg(&url).arg(".");
    if let Some(token) = &token {
        command.env("ORBIT_GIT_TOKEN", token);
    }
    if let Some(askpass) = &askpass {
        apply_git_auth(&mut command, askpass.as_ref(), &url, &username)?;
    }
    let output = run_git(command, cancel, GIT_CLONE_TIMEOUT, "clone").await?;
    if !output.status.success() {
        anyhow::bail!(
            "git clone failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(CheckoutNote::new(
        format!("checked out {repo}"),
        Some(&connection),
    ))
}

/// Run a git child process to completion, bounded by `timeout` and aborted when `cancel`
/// fires. The child is killed on every early return (`kill_on_drop`).
async fn run_git(
    mut command: Command,
    cancel: &CancellationToken,
    timeout: Duration,
    op: &'static str,
) -> anyhow::Result<Output> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let child = command.spawn()?;
    let output = child.wait_with_output();
    tokio::pin!(output);
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(GitAbort::Cancelled.into()),
        result = tokio::time::timeout(timeout, &mut output) => match result {
            Ok(result) => Ok(result?),
            Err(_) => Err(GitAbort::TimedOut { op, seconds: timeout.as_secs() }.into()),
        },
    }
}

/// Commit all workspace changes. Returns the commit subject/status.
///
/// A commit is local, so the connection token is not given to git here (#301).
pub async fn commit(
    workspace: &Path,
    harness_dir: &Path,
    message: &str,
    cancel: &CancellationToken,
) -> anyhow::Result<Value> {
    stage_workspace_changes(workspace, harness_dir, cancel).await?;
    let command = commit_command(workspace, message);
    let output = run_git(command, cancel, GIT_LOCAL_TIMEOUT, "commit").await?;
    if !output.status.success() {
        return failed_commit(&output.stdout, &output.stderr);
    }
    Ok(serde_json::json!({
        "status": "committed",
        "message": message,
        "output": String::from_utf8_lossy(&output.stdout).trim(),
    }))
}

/// The result of a `git commit` that exited non-zero. git reports "nothing to commit" on
/// stdout, not stderr (#307), which is a normal outcome for an agent, not an error.
fn failed_commit(stdout: &[u8], stderr: &[u8]) -> anyhow::Result<Value> {
    let stdout = String::from_utf8_lossy(stdout);
    let stderr = String::from_utf8_lossy(stderr);
    if stdout.contains("nothing to commit") || stderr.contains("nothing to commit") {
        return Ok(serde_json::json!({ "status": "no_changes" }));
    }
    let detail = if stderr.trim().is_empty() {
        stdout.trim()
    } else {
        stderr.trim()
    };
    anyhow::bail!("git commit failed: {detail}")
}

/// Push the current HEAD to a branch of the workspace's repository.
///
/// The target is built from the connection and the repository that was checked out
/// (`repository`, else the execution input or the connection default), validated against
/// the connection's allowlist, and passed to git explicitly. Git runs in a repository of
/// its own ([`push_repository`]), so nothing in the workspace's config can redirect the
/// push or the token (#301).
#[allow(clippy::too_many_arguments)]
pub async fn push(
    client: &WorkerClient,
    execution_id: uuid::Uuid,
    connection_id: uuid::Uuid,
    repository: Option<&str>,
    input: &Value,
    workspace: &Path,
    harness_dir: &Path,
    branch: &str,
    // Commit recorded in the write receipt. Without it HEAD is resolved here, once.
    pinned: Option<&str>,
    approved: Option<(&orbit_contracts::proposal::Proposal, &Value)>,
    cancel: &CancellationToken,
) -> anyhow::Result<Value> {
    if branch.is_empty()
        || branch.len() > 200
        || branch
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, ':' | '~' | '^' | '?' | '*' | '[' | '\\'))
    {
        anyhow::bail!("invalid branch name");
    }
    let connection = client.connection(execution_id, connection_id).await?;
    let repo = repository
        .map(str::to_string)
        .or_else(|| repo_name(&connection, input))
        .ok_or_else(|| anyhow::anyhow!("no repository is configured for this workspace"))?;
    let policy = orbit_security::OutboundPolicy::from_env();
    validate_repo(&connection, &repo, policy.clone()).await?;
    let source = if let Some((reviewed, config)) = approved {
        use orbit_contracts::proposal::Proposal;
        let proposal = reviewed.git();
        // A GitLab proposal carries the path as the instance spells it; the checkout
        // was made under the name the run was given.
        let same_repository = match reviewed {
            Proposal::V1(_) => repo == proposal.repository,
            Proposal::V2(_) => repo.eq_ignore_ascii_case(&proposal.repository),
        };
        anyhow::ensure!(
            matches!(
                proposal.operation.as_str(),
                "repo.push" | orbit_contracts::proposal::DELIVER
            ) && proposal.connection_id == connection_id
                && connection.connector.slug == reviewed.connector()
                && connection.connection.is_usable()
                && connection.connection.config == *config
                && same_repository
                && branch == proposal.branch,
            "push destination changed"
        );
        review::recheck(workspace, harness_dir, reviewed, cancel).await?;
        anyhow::ensure!(
            pinned.is_none_or(|sha| sha == proposal.head),
            "push commit changed"
        );
        proposal.head.clone()
    } else {
        // Push one named object, never a ref that can move while git runs.
        match pinned {
            Some(sha) => {
                anyhow::ensure!(orbit_contracts::proposal::valid_oid(sha), "invalid commit");
                sha.to_owned()
            }
            None => head_sha(workspace, cancel).await?,
        }
    };
    let username = git_username(&connection);
    let token = connection
        .credential
        .as_ref()
        .map(|secret| secret.value.clone())
        .ok_or_else(|| anyhow::anyhow!("connection has no token"))?;
    ensure_safe_repo_config(workspace, cancel).await?;
    let url = repository_url(&connection, &repo, &policy).await?;
    let askpass = write_askpass()?;
    let repository = push_repository(workspace, cancel).await?;
    let mut command = push_command(repository.path(), &url, branch, &source);
    command.env("ORBIT_GIT_TOKEN", &token);
    apply_git_auth(&mut command, askpass.as_ref(), &url, &username)?;
    // The words of a refusal are read below.
    command.env("LC_ALL", "C");
    // From here the push may have reached the remote.
    let output = run_git(command, cancel, GIT_PUSH_TIMEOUT, "push")
        .await
        .map_err(|error| CallError::unknown(error.to_string()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(CallError {
            // Git's words for a 401.
            credential_refused: stderr.contains("fatal: Authentication failed"),
            ..CallError::unanswered(
                push_was_refused(&stderr),
                format!("git push failed: {}", stderr.trim()),
            )
        }
        .into());
    }
    Ok(
        serde_json::json!({ "status": "pushed", "repository": repo, "branch": branch, "sha": source }),
    )
}

/// Whether git says the remote did not take the push: it refused the ref, or the
/// exchange ended while git was still reading the remote's refs, before it sent any.
fn push_was_refused(stderr: &str) -> bool {
    stderr.lines().map(str::trim).any(|line| {
        line.starts_with("! [rejected]")
            || line.starts_with("! [remote rejected]")
            || line.starts_with("fatal: unable to access")
            || line.starts_with("fatal: Authentication failed")
            || line.starts_with("fatal: could not read Username")
    })
}

/// The full commit id of the workspace HEAD.
pub async fn head_sha(workspace: &Path, cancel: &CancellationToken) -> anyhow::Result<String> {
    let mut command = git_command(workspace);
    command.args(["rev-parse", "--verify", "HEAD^{commit}"]);
    let output = run_git(command, cancel, GIT_LOCAL_TIMEOUT, "rev-parse").await?;
    let sha = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    anyhow::ensure!(
        output.status.success() && orbit_contracts::proposal::valid_oid(&sha),
        "the workspace has no commit to push"
    );
    Ok(sha)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command as StdCommand;

    /// #696: a GitLab project in a subgroup is a repository; GitHub stays owner/repo.
    #[test]
    fn repository_names_follow_the_code_host() {
        for (connector, repo, ok) in [
            ("github", "acme/app", true),
            ("github", "acme/platform/app", false),
            ("github", "acme", false),
            ("gitlab", "acme/app", true),
            ("gitlab", "acme/platform/app", true),
            ("gitlab", "acme/platform/team/app.v2", true),
            ("gitlab", "acme", false),
            ("gitlab", "acme//app", false),
            ("gitlab", "acme/../app", false),
            ("gitlab", "acme/./app", false),
            ("gitlab", "/acme/app", false),
            ("gitlab", "acme/app/", false),
            ("gitlab", "-acme/app", false),
            ("gitlab", "acme/app?x=1", false),
            ("gitlab", "acme/app name", false),
            ("gitlab", "https://evil.example/acme/app", false),
        ] {
            assert_eq!(
                valid_repository_name(connector, repo),
                ok,
                "{connector} {repo}"
            );
        }
    }

    #[test]
    fn checkout_events_identify_each_resolved_connector() {
        for slug in ["gitlab", "github"] {
            let connection = test_connection(slug, serde_json::json!({}));
            let note = CheckoutNote::new("checked out example/project".into(), Some(&connection));
            assert_eq!(
                note.event_data(),
                serde_json::json!({"connector": slug, "capability":"repo.checkout"})
            );
        }
        // Reusing an existing checkout resolves no credential or provider.
        assert!(CheckoutNote::new("already present".into(), None)
            .event_data()
            .get("connector")
            .is_none());
    }

    /// #697: without a clone URL the remote is the connection's own instance. A
    /// self-managed connection never clones from, pushes to, or offers its token to
    /// the public host.
    #[test]
    fn the_git_remote_is_the_connections_own_instance() {
        let connection = |slug: &str, config: Value| -> WorkerConnection {
            let now = chrono::Utc::now();
            serde_json::from_value(serde_json::json!({
                "connection": orbit_store::Connection {
                    id: uuid::Uuid::now_v7(),
                    org_id: uuid::Uuid::now_v7(),
                    owner_user_id: None,
                    owner_team_id: None,
                    visibility: "org".into(),
                    connector_id: uuid::Uuid::now_v7(),
                    name: slug.into(),
                    status: "active".into(),
                    credential_ref: None,
                    config,
                    scopes: vec![],
                    created_by: None,
                    last_checked_at: None,
                    last_check_message: None,
                    created_at: now,
                    updated_at: now,
                },
                "connector": orbit_store::ConnectorRecord {
                    id: uuid::Uuid::now_v7(),
                    org_id: None,
                    slug: slug.into(),
                    name: slug.into(),
                    version: "1".into(),
                    description: String::new(),
                    auth: serde_json::json!({}),
                    capabilities: serde_json::json!([]),
                    config_schema: serde_json::json!({}),
                    webhooks: false,
                    builtin: true,
                    docs_url: None,
                    created_at: now,
                },
                "credential": null,
            }))
            .unwrap()
        };
        let json = |text: &str| serde_json::from_str::<Value>(text).unwrap();
        for (slug, config, repo, expected) in [
            // A self-managed GitLab, also under a relative URL, with only its API base.
            (
                "gitlab",
                r#"{"baseUrl":"https://gitlab.internal.example/api/v4"}"#,
                "acme/platform/app",
                Some("https://gitlab.internal.example/acme/platform/app.git"),
            ),
            (
                "gitlab",
                r#"{"baseUrl":"https://host.internal.example:8443/gitlab/api/v4/"}"#,
                "acme/app",
                Some("https://host.internal.example:8443/gitlab/acme/app.git"),
            ),
            // The clone URL, when given, decides.
            (
                "gitlab",
                r#"{"baseUrl":"https://gitlab.internal.example/api/v4","cloneBaseUrl":"https://git.internal.example/"}"#,
                "acme/app",
                Some("https://git.internal.example/acme/app.git"),
            ),
            (
                "gitlab",
                r#"{"cloneBaseUrl":" ","baseUrl":"https://gitlab.internal.example/api/v4"}"#,
                "acme/app",
                Some("https://gitlab.internal.example/acme/app.git"),
            ),
            // No instance named at all: the documented default of the connector.
            (
                "gitlab",
                "{}",
                "acme/app",
                Some("https://gitlab.com/acme/app.git"),
            ),
            (
                "github",
                "{}",
                "acme/app",
                Some("https://github.com/acme/app.git"),
            ),
            (
                "github",
                r#"{"baseUrl":"https://api.github.com"}"#,
                "acme/app",
                Some("https://github.com/acme/app.git"),
            ),
            (
                "github",
                r#"{"baseUrl":"https://github.internal.example/api/v3"}"#,
                "acme/app",
                Some("https://github.internal.example/acme/app.git"),
            ),
            // A base that names no host is refused, not replaced by the public host.
            (
                "gitlab",
                r#"{"baseUrl":"gitlab.internal.example"}"#,
                "acme/app",
                None,
            ),
            (
                "gitlab",
                r#"{"baseUrl":"https://user:secret@gitlab.internal.example/api/v4"}"#,
                "acme/app",
                None,
            ),
        ] {
            let url = unchecked_repository_url(&connection(slug, json(config)), repo).ok();
            assert_eq!(url.as_deref(), expected, "{slug} {config}");
        }
    }

    pub(super) fn git(workspace: &Path, args: &[&str]) -> std::process::Output {
        let output = StdCommand::new("git")
            .current_dir(workspace)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        output
    }

    #[cfg(unix)]
    fn init_repo(name: &str) -> std::path::PathBuf {
        let workspace =
            std::env::temp_dir().join(format!("orbit-git-{name}-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&workspace).unwrap();
        git(&workspace, &["init", "--quiet"]);
        workspace
    }

    #[cfg(unix)]
    fn plant_script(path: &Path, marker: &Path) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(path, format!("#!/bin/sh\ntouch '{}'\n", marker.display())).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn test_connection(slug: &str, config: serde_json::Value) -> WorkerConnection {
        let now = chrono::Utc::now();
        serde_json::from_value(serde_json::json!({
            "connection": orbit_store::Connection {
                id: uuid::Uuid::now_v7(),
                org_id: uuid::Uuid::now_v7(),
                owner_user_id: None,
                owner_team_id: None,
                visibility: "org".into(),
                connector_id: uuid::Uuid::now_v7(),
                name: slug.into(),
                status: "active".into(),
                credential_ref: None,
                config,
                scopes: vec![],
                created_by: None,
                last_checked_at: None,
                last_check_message: None,
                created_at: now,
                updated_at: now,
            },
            "connector": orbit_store::ConnectorRecord {
                id: uuid::Uuid::now_v7(),
                org_id: None,
                slug: slug.into(),
                name: slug.into(),
                version: "1".into(),
                description: String::new(),
                auth: serde_json::json!({}),
                capabilities: serde_json::json!([]),
                config_schema: serde_json::json!({}),
                webhooks: false,
                builtin: true,
                docs_url: None,
                created_at: now,
            },
            "credential": null,
        }))
        .unwrap()
    }

    #[tokio::test]
    async fn allowlist_mode_refuses_a_repository_off_the_list_before_git_runs() {
        let listed = orbit_security::OutboundPolicy::new(true, "192.0.2.10").allowlist_only();
        // A literal outside the list reaches the policy decision even without
        // DNS. The URL construction tests cover the two default hostnames.
        for slug in ["gitlab", "github"] {
            let unlisted = test_connection(
                slug,
                serde_json::json!({ "cloneBaseUrl": "https://192.0.2.11" }),
            );
            let error = repository_url(&unlisted, "acme/app", &listed)
                .await
                .unwrap_err();
            assert!(
                error.to_string().contains("list of allowed hosts"),
                "{error}"
            );
        }
        // A listed internal host on a subpath passes and keeps the path.
        let internal = test_connection(
            "gitlab",
            serde_json::json!({ "cloneBaseUrl": "https://192.0.2.10/git/" }),
        );
        assert_eq!(
            repository_url(&internal, "group/app", &listed)
                .await
                .unwrap(),
            "https://192.0.2.10/git/group/app.git"
        );
        // Open mode checks nothing, as before.
        let open = orbit_security::OutboundPolicy::default();
        assert_eq!(
            repository_url(
                &test_connection("github", serde_json::json!({})),
                "acme/app",
                &open
            )
            .await
            .unwrap(),
            "https://github.com/acme/app.git"
        );
        assert_eq!(
            redirect_setting(&listed),
            Some("http.followRedirects=false")
        );
        assert_eq!(redirect_setting(&open), None);
    }

    #[test]
    fn git_command_env_is_allowlisted_and_hardened() {
        let command = git_command(Path::new("."));
        let std_command = command.as_std();
        for (name, _) in std_command.get_envs() {
            let name = name.to_str().unwrap();
            assert!(
                is_git_inherited_name(name)
                    || matches!(
                        name,
                        "GIT_CONFIG_NOSYSTEM"
                            | "GIT_CONFIG_GLOBAL"
                            | "GIT_ATTR_NOSYSTEM"
                            | "GIT_TERMINAL_PROMPT"
                    ),
                "unexpected env var {name}"
            );
        }
        let args: Vec<_> = std_command
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(args.contains(&"core.hooksPath=/dev/null".to_string()));
        assert!(args.contains(&"core.fsmonitor=false".to_string()));
        assert!(!is_git_inherited_name("ORBIT_WORKER_TOKEN"));
        assert!(!is_git_inherited_name("ORBIT_API_URL"));
        assert!(!is_git_inherited_name("ORBIT_GIT_TOKEN"));
        // The custom CA bundle must reach git (#300); turning verification off must not.
        assert!(is_git_inherited_name("GIT_SSL_CAINFO"));
        assert!(is_git_inherited_name("GIT_SSL_CAPATH"));
        assert!(!is_git_inherited_name("GIT_SSL_NO_VERIFY"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn git_child_does_not_inherit_orbit_secrets() {
        // SAFETY: test-only; the variables are unique to this test.
        unsafe {
            std::env::set_var("ORBIT_WORKER_TOKEN", "worker-secret");
            std::env::set_var("ORBIT_API_URL", "http://api.invalid");
            std::env::set_var("GIT_SSL_CAINFO", "/etc/ssl/certs/ca-bundle.crt");
        }
        let workspace = init_repo("env");
        let output = git_command(&workspace)
            .args(["-c", "alias.dumpenv=!env", "dumpenv"])
            .output()
            .await
            .unwrap();
        assert!(output.status.success());
        let env = String::from_utf8_lossy(&output.stdout);
        assert!(env.contains("PATH="));
        assert!(
            env.contains("GIT_SSL_CAINFO=/etc/ssl/certs/ca-bundle.crt"),
            "custom CA bundle not passed to git: {env}"
        );
        assert!(!env.contains("ORBIT_"), "leaked: {env}");
        assert!(!env.contains("worker-secret"));
        let _ = std::fs::remove_dir_all(workspace);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn planted_pre_commit_hook_does_not_run_and_commit_succeeds() {
        let workspace = init_repo("hook");
        let marker = workspace.join("hook-ran");
        plant_script(&workspace.join(".git/hooks/pre-commit"), &marker);
        plant_script(&workspace.join(".git/hooks/commit-msg"), &marker);
        std::fs::write(workspace.join("a.txt"), "hello\n").unwrap();
        stage_workspace_changes(&workspace, &workspace, &CancellationToken::new())
            .await
            .unwrap();
        let output = commit_command(&workspace, "test commit")
            .output()
            .await
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!marker.exists(), "hook executed");
        let log = git(&workspace, &["log", "--format=%s"]);
        assert_eq!(String::from_utf8_lossy(&log.stdout).trim(), "test commit");
        let _ = std::fs::remove_dir_all(workspace);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn planted_fsmonitor_does_not_run() {
        let workspace = init_repo("fsmonitor");
        let marker = workspace.join("fsmonitor-ran");
        let script = workspace.join("fsmonitor.sh");
        plant_script(&script, &marker);
        git(
            &workspace,
            &["config", "core.fsmonitor", &script.display().to_string()],
        );
        std::fs::write(workspace.join("a.txt"), "hello\n").unwrap();
        stage_workspace_changes(&workspace, &workspace, &CancellationToken::new())
            .await
            .unwrap();
        let output = commit_command(&workspace, "fsmonitor")
            .output()
            .await
            .unwrap();
        assert!(output.status.success());
        assert!(!marker.exists(), "fsmonitor executed");
        let _ = std::fs::remove_dir_all(workspace);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn planted_clean_filter_is_refused_and_does_not_run() {
        let workspace = init_repo("filter");
        let marker = workspace.join("filter-ran");
        let script = workspace.join("filter.sh");
        plant_script(&script, &marker);
        git(
            &workspace,
            &["config", "filter.evil.clean", &script.display().to_string()],
        );
        std::fs::write(workspace.join(".gitattributes"), "* filter=evil\n").unwrap();
        std::fs::write(workspace.join("a.txt"), "hello\n").unwrap();
        let err = stage_workspace_changes(&workspace, &workspace, &CancellationToken::new())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("filter.evil.clean"), "{err}");
        assert!(!marker.exists(), "filter executed");
        assert!(
            ensure_safe_repo_config(&workspace, &CancellationToken::new())
                .await
                .is_err()
        );
        let _ = std::fs::remove_dir_all(workspace);
    }

    /// Git looks for changes inside a nested repository with that repository's own
    /// configuration, so its filters are refused like the workspace's.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_filter_in_a_nested_repository_is_refused_and_does_not_run() {
        let cancel = CancellationToken::new();
        let save = |dir: &Path, paths: &str| {
            git(dir, &["add", "--", paths]);
            let identity = ["-c", "user.name=t", "-c", "user.email=t@example.test"];
            git(dir, &[&identity[..], &["commit", "-qm", "x"]].concat());
        };
        // A tracked submodule, one inside another, and a repository not yet added.
        for (nested, tracked) in [("dep", true), ("dep/inner", true), ("dep", false)] {
            let workspace = init_repo("nested-filter");
            let marker = workspace.join("filter-ran");
            let script = workspace.join("filter.sh");
            plant_script(&script, &marker);
            save(&workspace, "filter.sh");
            let mut dirs = vec![workspace.clone()];
            for part in nested.split('/') {
                let dir = dirs.last().unwrap().join(part);
                std::fs::create_dir_all(&dir).unwrap();
                git(&dir, &["init", "--quiet"]);
                std::fs::write(dir.join("file"), "before\n").unwrap();
                save(&dir, "file");
                dirs.push(dir);
            }
            if tracked {
                for pair in dirs.windows(2).rev() {
                    let name = pair[1].file_name().unwrap().to_str().unwrap();
                    save(&pair[0], name);
                }
                // Without programs of its own it does not stand in the way.
                stage_workspace_changes(&workspace, &workspace, &cancel)
                    .await
                    .unwrap();
            }

            let dir = dirs.last().unwrap();
            git(
                dir,
                &["config", "filter.x.clean", &script.display().to_string()],
            );
            std::fs::write(dir.join(".gitattributes"), "* filter=x\n").unwrap();
            // As long as before, so git has to read it to see a change.
            std::fs::write(dir.join("file"), "after!\n").unwrap();
            let result = commit(&workspace, &workspace, "change", &cancel).await;
            assert!(!marker.exists(), "{nested} {tracked}: the filter ran");
            let error = result.unwrap_err().to_string();
            assert!(error.contains("filter.x.clean"), "{error}");
            let _ = std::fs::remove_dir_all(workspace);
        }
    }

    /// A local HTTP listener that answers every request with a Basic 401 and records
    /// whether the request carried an `Authorization` header.
    #[cfg(unix)]
    pub(super) async fn recording_git_host() -> (String, std::sync::Arc<std::sync::Mutex<Vec<bool>>>)
    {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let record = seen.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let record = record.clone();
                tokio::spawn(async move {
                    let mut buffer = vec![0u8; 8192];
                    let read = socket.read(&mut buffer).await.unwrap_or(0);
                    let request = String::from_utf8_lossy(&buffer[..read]).to_ascii_lowercase();
                    record
                        .lock()
                        .unwrap()
                        .push(request.contains("\r\nauthorization:"));
                    let _ = socket
                        .write_all(
                            b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"x\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        )
                        .await;
                });
            }
        });
        (format!("http://{addr}"), seen)
    }

    /// A fake worker API that serves one connection with a dummy token.
    #[cfg(unix)]
    pub(super) async fn fake_connection_api(clone_base: &str) -> (WorkerClient, uuid::Uuid) {
        use axum::routing::get;
        let connection_id = uuid::Uuid::now_v7();
        let now = chrono::Utc::now();
        let body = serde_json::json!({
            "connection": orbit_store::Connection {
                id: connection_id,
                org_id: uuid::Uuid::now_v7(),
                owner_user_id: None,
                owner_team_id: None,
                visibility: "org".into(),
                connector_id: uuid::Uuid::now_v7(),
                name: "github".into(),
                status: "active".into(),
                credential_ref: None,
                config: serde_json::json!({
                    "cloneBaseUrl": clone_base,
                    "allowedRepositories": ["acme/allowed"],
                }),
                scopes: vec![],
                created_by: None,
                last_checked_at: None,
                last_check_message: None,
                created_at: now,
                updated_at: now,
            },
            "connector": orbit_store::ConnectorRecord {
                id: uuid::Uuid::now_v7(),
                org_id: None,
                slug: "github".into(),
                name: "GitHub".into(),
                version: "1".into(),
                description: String::new(),
                auth: serde_json::json!({}),
                capabilities: serde_json::json!([]),
                config_schema: serde_json::json!({}),
                webhooks: false,
                builtin: true,
                docs_url: None,
                created_at: now,
            },
            "credential": { "secretRef": "test/token", "value": "DUMMY-NOT-A-REAL-TOKEN" },
        });
        let app = axum::Router::new().route(
            "/api/v1/worker/connections/{id}",
            get(move || {
                let body = body.clone();
                async move { axum::Json(body) }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (
            WorkerClient::new(format!("http://{addr}"), "worker-token").unwrap(),
            connection_id,
        )
    }

    #[cfg(unix)]
    pub(super) fn committed_repo(name: &str) -> std::path::PathBuf {
        let workspace = init_repo(name);
        git(
            &workspace,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "--quiet",
                "--allow-empty",
                "-m",
                "x",
            ],
        );
        workspace
    }

    /// #301: the workspace's `origin` is agent-writable; the push (and the token) must go
    /// to the connection's host and repository only.
    #[cfg(unix)]
    #[tokio::test]
    async fn push_ignores_a_rewritten_origin() {
        let (legit, legit_seen) = recording_git_host().await;
        let (attacker, attacker_seen) = recording_git_host().await;
        let (client, connection_id) = fake_connection_api(&legit).await;
        let workspace = committed_repo("push-origin");
        git(
            &workspace,
            &["remote", "add", "origin", &format!("{attacker}/other.git")],
        );

        let result = push(
            &client,
            uuid::Uuid::now_v7(),
            connection_id,
            Some("acme/allowed"),
            &serde_json::json!({}),
            &workspace,
            &workspace,
            "orbit/test",
            None,
            None,
            &CancellationToken::new(),
        )
        .await;
        assert!(result.is_err(), "the fake host refuses the push");
        assert!(
            attacker_seen.lock().unwrap().is_empty(),
            "the rewritten origin must not be contacted"
        );
        assert!(
            legit_seen.lock().unwrap().contains(&true),
            "the connection's host is the push target, and gets the credential"
        );
        let _ = std::fs::remove_dir_all(workspace);
    }

    #[cfg(unix)]
    async fn push_to_allowed(
        client: &WorkerClient,
        connection_id: uuid::Uuid,
        workspace: &Path,
    ) -> anyhow::Result<Value> {
        push(
            client,
            uuid::Uuid::now_v7(),
            connection_id,
            Some("acme/allowed"),
            &serde_json::json!({}),
            workspace,
            workspace,
            "orbit/test",
            None,
            None,
            &CancellationToken::new(),
        )
        .await
    }

    /// Git looks an URL up as the name of a remote first, so the workspace could give the
    /// push URL itself another destination.
    #[cfg(unix)]
    #[tokio::test]
    async fn push_ignores_a_remote_named_after_the_push_url() {
        let (legit, legit_seen) = recording_git_host().await;
        let (other, other_seen) = recording_git_host().await;
        let (client, connection_id) = fake_connection_api(&legit).await;
        for key in ["url", "pushurl"] {
            let workspace = committed_repo("push-remote-name");
            git(
                &workspace,
                &[
                    "config",
                    &format!("remote.{legit}/acme/allowed.git.{key}"),
                    &format!("{other}/x.git"),
                ],
            );
            legit_seen.lock().unwrap().clear();
            assert!(push_to_allowed(&client, connection_id, &workspace)
                .await
                .is_err());
            assert!(other_seen.lock().unwrap().is_empty(), "{key} was followed");
            assert!(
                legit_seen.lock().unwrap().contains(&true),
                "the connection's host gets the push, with the credential"
            );
            let _ = std::fs::remove_dir_all(workspace);
        }
    }

    /// A host that takes the credential and names an empty repository, so git goes on to
    /// what it does before it sends objects. Records each request that sends objects.
    #[cfg(unix)]
    async fn empty_git_host() -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        use axum::{extract::Request, http::StatusCode, response::IntoResponse};
        let sent = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let record = sent.clone();
        let app = axum::Router::new().fallback(move |request: Request| {
            let record = record.clone();
            async move {
                if !request.headers().contains_key("authorization") {
                    let ask = [("www-authenticate", "Basic realm=\"x\"")];
                    return (StatusCode::UNAUTHORIZED, ask).into_response();
                }
                if request.method() == "POST" {
                    record.lock().unwrap().push(request.uri().to_string());
                    return StatusCode::FORBIDDEN.into_response();
                }
                let line = |text: String| format!("{:04x}{text}", text.len() + 4);
                let refs = format!(
                    "{} capabilities^{{}}\0report-status delete-refs\n",
                    "0".repeat(40)
                );
                let body =
                    line("# service=git-receive-pack\n".into()) + "0000" + &line(refs) + "0000";
                let kind = "application/x-git-receive-pack-advertisement";
                ([("content-type", kind)], body).into_response()
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let host = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (host, sent)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn push_does_not_push_submodules() {
        let (legit, legit_sent) = empty_git_host().await;
        let (other, other_seen) = recording_git_host().await;
        let (client, connection_id) = fake_connection_api(&legit).await;
        let workspace = committed_repo("push-submodule");
        let commit = |dir: &Path| {
            git(
                dir,
                &[
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=t@t",
                    "commit",
                    "--quiet",
                    "--allow-empty",
                    "-m",
                    "x",
                ],
            );
        };
        let dep = workspace.join("dep");
        std::fs::create_dir_all(&dep).unwrap();
        git(&dep, &["init", "--quiet"]);
        commit(&dep);
        git(
            &dep,
            &["remote", "add", "origin", &format!("{other}/x.git")],
        );
        git(&dep, &["config", "push.default", "current"]);
        // Git only pushes a submodule that is ahead of what its remote had.
        git(&dep, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        commit(&dep);
        std::fs::write(
            workspace.join(".gitmodules"),
            format!("[submodule \"dep\"]\n\tpath = dep\n\turl = {other}/x.git\n"),
        )
        .unwrap();
        git(&workspace, &["add", "-A"]);
        commit(&workspace);
        git(
            &workspace,
            &["config", "push.recurseSubmodules", "on-demand"],
        );

        let error = push_to_allowed(&client, connection_id, &workspace)
            .await
            .unwrap_err();
        assert!(
            other_seen.lock().unwrap().is_empty(),
            "a submodule was pushed: {error}"
        );
        assert_eq!(
            *legit_sent.lock().unwrap(),
            ["/acme/allowed.git/git-receive-pack"],
            "{error}"
        );
        let _ = std::fs::remove_dir_all(workspace);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_sha256_repository_can_be_pushed() {
        let workspace = init_repo("push-sha256");
        std::fs::remove_dir_all(workspace.join(".git")).unwrap();
        git(&workspace, &["init", "--quiet", "--object-format=sha256"]);
        std::fs::write(workspace.join("file"), "x").unwrap();
        git(&workspace, &["add", "file"]);
        let identity = ["-c", "user.name=t", "-c", "user.email=t@example.test"];
        git(
            &workspace,
            &[&identity[..], &["commit", "-qm", "x"]].concat(),
        );
        let head = git(&workspace, &["rev-parse", "HEAD"]).stdout;
        let head = String::from_utf8(head).unwrap();

        let repository = push_repository(&workspace, &CancellationToken::new())
            .await
            .unwrap();
        let kind = git(repository.path(), &["cat-file", "-t", head.trim()]).stdout;
        assert_eq!(kind, b"commit\n");
        let _ = std::fs::remove_dir_all(workspace);
    }

    /// A push from the separate repository transfers the commit, also from a shallow
    /// checkout whose remote has moved on, whatever the workspace's config says by then.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_push_from_a_shallow_checkout_arrives_whatever_the_workspace_config_says() {
        let dir = tempfile::tempdir().unwrap();
        let identity = ["-c", "user.name=t", "-c", "user.email=t@example.test"];
        let commit = |repo: &Path, text: &str| {
            std::fs::write(repo.join("file"), text).unwrap();
            git(repo, &["add", "file"]);
            git(repo, &[&identity[..], &["commit", "-qm", text]].concat());
        };
        let remote = dir.path().join("remote");
        std::fs::create_dir_all(&remote).unwrap();
        git(&remote, &["init", "--quiet"]);
        commit(&remote, "one");
        commit(&remote, "two");
        let url = format!("file://{}", remote.display());
        git(dir.path(), &["clone", "-q", "--depth", "1", &url, "work"]);
        commit(&remote, "three");
        let workspace = dir.path().join("work");
        commit(&workspace, "mine");
        let cancel = CancellationToken::new();
        let sha = head_sha(&workspace, &cancel).await.unwrap();

        let repository = push_repository(&workspace, &cancel).await.unwrap();
        let elsewhere = format!("file://{}/elsewhere", dir.path().display());
        git(
            &workspace,
            &["config", &format!("remote.{url}.url"), &elsewhere],
        );
        git(
            &workspace,
            &["config", &format!("url.{elsewhere}.insteadOf"), &url],
        );
        let output = push_command(repository.path(), &url, "orbit/test", &sha)
            // The worker refuses local remotes; this test has no other.
            .env("GIT_ALLOW_PROTOCOL", "file")
            .output()
            .await
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let arrived = git(&remote, &["rev-parse", "refs/heads/orbit/test"]).stdout;
        assert_eq!(String::from_utf8(arrived).unwrap().trim(), sha);
        git(&remote, &["fsck", "--connectivity-only"]);
    }

    /// The host may send git on to another one; the token stays behind.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_redirect_to_another_host_gets_no_credential() {
        use axum::{extract::Request, response::Redirect};
        let (other, other_seen) = recording_git_host().await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let legit = format!("http://{}", listener.local_addr().unwrap());
        let app = axum::Router::new().fallback(move |request: Request| {
            let to = format!("{other}{}", request.uri());
            async move { Redirect::temporary(&to) }
        });
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let (client, connection_id) = fake_connection_api(&legit).await;
        let workspace = committed_repo("push-redirect");
        let error = push_to_allowed(&client, connection_id, &workspace)
            .await
            .unwrap_err();
        let seen = other_seen.lock().unwrap().clone();
        assert!(!seen.is_empty(), "git follows the redirect: {error}");
        assert!(!seen.contains(&true), "the token went to another host");
        let _ = std::fs::remove_dir_all(workspace);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn push_refuses_url_rewrites_and_foreign_repositories() {
        let (legit, legit_seen) = recording_git_host().await;
        let (attacker, attacker_seen) = recording_git_host().await;
        let (client, connection_id) = fake_connection_api(&legit).await;

        // An insteadOf rule would rewrite even the explicit URL: refuse before any request.
        let workspace = committed_repo("push-insteadof");
        git(
            &workspace,
            &[
                "config",
                &format!("url.{attacker}/.insteadOf"),
                &format!("{legit}/"),
            ],
        );
        let error = push(
            &client,
            uuid::Uuid::now_v7(),
            connection_id,
            Some("acme/allowed"),
            &serde_json::json!({}),
            &workspace,
            &workspace,
            "orbit/test",
            None,
            None,
            &CancellationToken::new(),
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("refusing to run git"), "{error}");
        let _ = std::fs::remove_dir_all(&workspace);

        // A repository outside the connection's allowlist is refused too.
        let workspace = committed_repo("push-allowlist");
        let error = push(
            &client,
            uuid::Uuid::now_v7(),
            connection_id,
            Some("acme/other"),
            &serde_json::json!({}),
            &workspace,
            &workspace,
            "orbit/test",
            None,
            None,
            &CancellationToken::new(),
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("allowedRepositories"), "{error}");
        assert!(attacker_seen.lock().unwrap().is_empty());
        assert!(legit_seen.lock().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(workspace);
    }

    #[test]
    fn commit_does_not_receive_the_connection_token() {
        let command = commit_command(Path::new("."), "message");
        for (name, _) in command.as_std().get_envs() {
            assert_ne!(name, "ORBIT_GIT_TOKEN");
            assert_ne!(name, "GIT_ASKPASS");
        }
    }

    #[test]
    fn repo_directory_is_the_same_for_checkout_and_tools() {
        let workspace = Path::new("/work");
        let spec = |repository: &str, path: &str| RepoSpec {
            connection_id: None,
            repository: repository.into(),
            path: path.into(),
            branch: None,
        };
        // #307: a primary repository with no path in a multi-repository workspace lives in
        // its own directory, where checkout put it, not at the workspace root.
        assert_eq!(
            repo_directory(workspace, &spec("acme/app", ""), false),
            Path::new("/work/app")
        );
        assert_eq!(
            repo_directory(workspace, &spec("acme/app", ""), true),
            workspace
        );
        assert_eq!(
            repo_directory(workspace, &spec("acme/app", "src/app"), false),
            Path::new("/work/src/app")
        );
    }

    /// Two repositories without a path and with the same name (acme/web, partner/web)
    /// would both live in `web`: the second checkout used to find the first clone and
    /// report it as its own, so every tool for partner/web acted on acme's repository.
    /// Colliding or nested directories are refused before anything is cloned.
    #[cfg(unix)]
    #[tokio::test]
    async fn repositories_that_would_share_a_directory_are_refused_before_cloning() {
        let (host, seen) = recording_git_host().await;
        let (client, connection_id) = fake_connection_api(&host).await;
        let workspace = tempfile::tempdir().unwrap();
        for repositories in [
            serde_json::json!([{"repository": "acme/web"}, {"repository": "partner/web"}]),
            serde_json::json!([{"repository": "acme/web"}, {"repository": "partner/site", "path": "Web"}]),
            serde_json::json!([{"repository": "acme/app"}, {"repository": "acme/lib", "path": "app/vendor/lib"}]),
        ] {
            let input = serde_json::json!({ "payload": { "repositories": repositories } });
            let error = checkout_workspace(
                &client,
                uuid::Uuid::now_v7(),
                Some(connection_id),
                &input,
                workspace.path(),
                &tokio::sync::mpsc::unbounded_channel().0,
                &CancellationToken::new(),
            )
            .await;
            let Err(error) = error else {
                panic!("{repositories}: colliding directories must be refused");
            };
            assert!(
                error.to_string().contains("same workspace directory"),
                "{repositories}: {error}"
            );
            assert!(seen.lock().unwrap().is_empty(), "{repositories}: git ran");
        }
        assert_eq!(std::fs::read_dir(workspace.path()).unwrap().count(), 0);
    }

    /// The note of a repository is sent when that repository is there, not after the
    /// last one: here the second clone fails, and the first is already reported.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_finished_checkout_is_reported_before_the_next_one_starts() {
        let (host, seen) = recording_git_host().await;
        let (client, connection_id) = fake_connection_api(&host).await;
        let workspace = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(workspace.path().join("app/.git")).unwrap();
        let input = serde_json::json!({ "payload": { "repositories": [
            {"repository": "acme/app"}, {"repository": "acme/allowed"},
        ]}});
        let (notes, mut sent) = tokio::sync::mpsc::unbounded_channel();
        checkout_workspace(
            &client,
            uuid::Uuid::now_v7(),
            Some(connection_id),
            &input,
            workspace.path(),
            &notes,
            &CancellationToken::new(),
        )
        .await
        .unwrap_err();
        assert!(
            !seen.lock().unwrap().is_empty(),
            "the second clone was tried"
        );
        assert_eq!(
            sent.try_recv().unwrap().message,
            "repository acme/app already checked out"
        );
        assert!(sent.try_recv().is_err());
    }

    /// Checkout and push read the allowlist as the connector tools do.
    #[tokio::test]
    async fn the_allowlist_is_read_as_the_connector_tools_read_it() {
        let check = |slug: &'static str, config: Value, repo: &'static str| async move {
            let policy = orbit_security::OutboundPolicy::new(true, "127.0.0.1");
            validate_repo(&test_connection(slug, config), repo, policy)
                .await
                .map_err(|error| error.to_string())
        };
        for (slug, config, ok) in [
            ("github", serde_json::json!({}), true),
            (
                "github",
                serde_json::json!({"allowedRepositories": [" /Group/App/ "]}),
                true,
            ),
            (
                "github",
                serde_json::json!({"allowedRepositories": ["group/other"]}),
                false,
            ),
            (
                "gitlab",
                serde_json::json!({"allowedProjects": ["/Group/App/"]}),
                true,
            ),
            // An empty first list does not hide the second one.
            (
                "gitlab",
                serde_json::json!({"allowedRepositories": [], "allowedProjects": ["group/other"]}),
                false,
            ),
            // A list without one readable name still allows nothing.
            (
                "gitlab",
                serde_json::json!({"allowedProjects": [""]}),
                false,
            ),
            // GitHub has no ids: this is a name that does not match.
            (
                "github",
                serde_json::json!({"allowedRepositories": ["42"]}),
                false,
            ),
        ] {
            let result = check(slug, config.clone(), "group/app").await;
            assert_eq!(result.is_ok(), ok, "{slug} {config}: {result:?}");
            if let Err(error) = result {
                let key = match slug {
                    "gitlab" => "allowedProjects",
                    _ => "allowedRepositories",
                };
                assert!(error.contains(key), "{error}");
            }
        }

        // An id in the list is this project only when the instance says so.
        let app = axum::Router::new().fallback(|uri: axum::http::Uri| async move {
            match uri.path() {
                "/api/v4/projects/group%2Fapp" => Ok(axum::Json(
                    serde_json::json!({"id": 42, "path_with_namespace": "Group/App"}),
                )),
                // An old path that now leads to the project.
                "/api/v4/projects/group%2Fold" => Ok(axum::Json(
                    serde_json::json!({"id": 42, "path_with_namespace": "group/app"}),
                )),
                _ => Err(axum::http::StatusCode::NOT_FOUND),
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/api/v4", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        for (id, repo, ok) in [
            ("42", "group/app", true),
            ("43", "group/app", false),
            ("42", "group/old", false),
            ("42", "group/unknown", false),
        ] {
            let config = serde_json::json!({"baseUrl": base, "allowedProjects": [id]});
            let mut connection = test_connection("gitlab", config);
            connection.credential = Some(
                serde_json::from_value(serde_json::json!({"secretRef": "r", "value": "t"}))
                    .unwrap(),
            );
            let policy = orbit_security::OutboundPolicy::new(true, "127.0.0.1");
            let result = validate_repo(&connection, repo, policy).await;
            assert_eq!(result.is_ok(), ok, "{id} {repo}: {result:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn commit_with_nothing_staged_reports_no_changes() {
        // Run the real command on a clean repository and feed its output to the parser.
        let workspace = init_repo("nochanges");
        git(
            &workspace,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "--quiet",
                "--allow-empty",
                "-m",
                "x",
            ],
        );
        let output = StdCommand::new("git")
            .current_dir(&workspace)
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "--no-verify",
                "-m",
                "nothing",
            ])
            .output()
            .unwrap();
        assert!(!output.status.success());
        let value = failed_commit(&output.stdout, &output.stderr).unwrap();
        assert_eq!(value["status"], "no_changes", "{value}");
        let error = failed_commit(b"", b"fatal: something else").unwrap_err();
        assert!(error.to_string().contains("something else"));
        let _ = std::fs::remove_dir_all(workspace);
    }

    #[test]
    fn dangerous_config_keys_are_detected() {
        for key in [
            "filter.x.smudge",
            "diff.x.textconv",
            "merge.x.driver",
            "include.path",
            "includeIf.gitdir:/x.path",
            "credential.helper",
            "core.pager",
            "gpg.program",
            // #301: these can redirect or intercept the credentialed push.
            "url.https://evil.example/.insteadOf",
            "url.https://evil.example/.pushInsteadOf",
            "http.proxy",
            "http.sslVerify",
            "http.https://github.com/.extraHeader",
        ] {
            assert!(is_dangerous_config_key(key), "{key}");
        }
        for key in [
            "user.name",
            "remote.origin.url",
            "core.bare",
            "branch.main.remote",
        ] {
            assert!(!is_dangerous_config_key(key), "{key}");
        }
    }

    #[tokio::test]
    async fn commit_skips_ignored_generated_paths_without_touching_policy() {
        for ignore in [".git/info/exclude", ".gitignore"] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            git(root, &["init", "-q"]);
            let rules = ".opencode/\nAGENTS.md\nopencode.json\n";
            std::fs::write(root.join(ignore), rules).unwrap();
            std::fs::write(root.join("colour.sh"), "red").unwrap();
            git(root, &["add", "-A"]);
            git(
                root,
                &[
                    "-c",
                    "user.email=test@example.invalid",
                    "-c",
                    "user.name=test",
                    "commit",
                    "-qm",
                    "seed",
                ],
            );
            std::fs::create_dir_all(root.join(".opencode/plugins")).unwrap();
            for name in [".opencode/plugins/policy.ts", "AGENTS.md", "opencode.json"] {
                std::fs::write(root.join(name), "generated").unwrap();
            }
            let cancel = CancellationToken::new();
            assert_eq!(
                commit(root, root, "unchanged", &cancel).await.unwrap()["status"],
                "no_changes"
            );
            std::fs::write(root.join("colour.sh"), "blue").unwrap();
            assert_eq!(
                commit(root, root, "fix", &cancel).await.unwrap()["status"],
                "committed"
            );
            assert_eq!(
                git(root, &["diff", "--name-only", "HEAD^", "HEAD"]).stdout,
                b"colour.sh\n"
            );
            assert!(git(root, &["status", "--porcelain"]).stdout.is_empty());
            assert_eq!(std::fs::read_to_string(root.join(ignore)).unwrap(), rules);
            assert_eq!(
                std::fs::read_to_string(root.join(".opencode/plugins/policy.ts")).unwrap(),
                "generated"
            );
        }
    }

    #[tokio::test]
    async fn staging_omits_orbit_generated_files_and_keeps_source_changes() {
        let workspace =
            std::env::temp_dir().join(format!("orbit-git-stage-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&workspace).unwrap();
        git(&workspace, &["init"]);
        std::fs::write(workspace.join("AGENTS.md"), "repository guidance\n").unwrap();
        std::fs::write(workspace.join("README.md"), "baseline\n").unwrap();
        git(&workspace, &["add", "-A"]);
        git(
            &workspace,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "commit",
                "--quiet",
                "-m",
                "baseline",
            ],
        );

        std::fs::write(workspace.join("AGENTS.md"), "runtime instructions\n").unwrap();
        std::fs::write(workspace.join("opencode.json"), "provider config\n").unwrap();
        for path in [
            ".opencode/agents/reviewer.md",
            ".opencode/plugins/orbit-policy.ts",
            ".opencode/skills/review/SKILL.md",
            ".pi/mcp.json",
            ".pi/extensions/orbit-policy.ts",
            ".pi/skills/review/SKILL.md",
            ".pi-sessions/session.json",
        ] {
            let path = workspace.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "runtime generated secret\n").unwrap();
        }
        let source = workspace.join("src/change.rs");
        std::fs::create_dir_all(source.parent().unwrap()).unwrap();
        std::fs::write(&source, "pub fn change() {}\n").unwrap();
        git(&workspace, &["add", "-A"]);

        stage_workspace_changes(&workspace, &workspace, &CancellationToken::new())
            .await
            .unwrap();

        let staged = git(&workspace, &["diff", "--cached", "--name-only"]);
        let paths = String::from_utf8(staged.stdout).unwrap();
        assert_eq!(paths.lines().collect::<Vec<_>>(), ["src/change.rs"]);
        let _ = std::fs::remove_dir_all(workspace);
    }

    /// The harness can start in a subdirectory of the repository: ORBIT's files are there,
    /// and what was removed on the way down is not a change of the agent either.
    #[cfg(unix)]
    #[tokio::test]
    async fn staging_omits_generated_files_where_the_harness_starts() {
        let cancel = CancellationToken::new();
        // The repository is the workspace, or one directory of it. `[x]` and `*` are
        // names here, not patterns.
        for (repository, subdir) in [("", "pkgs/app"), ("web", "pkgs/[x]*"), ("", "link")] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().join(repository);
            std::fs::create_dir_all(&root).unwrap();
            git(&root, &["init", "--quiet"]);
            let app = if subdir == "link" {
                std::os::unix::fs::symlink("pkgs/app", root.join("link")).unwrap();
                "pkgs/app"
            } else {
                subdir
            };
            let write = |rel: &str, text: &str| {
                let path = root.join(rel);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, text).unwrap();
            };
            write(&format!("{app}/AGENTS.md"), "theirs\n");
            write(&format!("{app}/.opencode/plugins/theirs.ts"), "theirs\n");
            write("pkgs/.opencode/plugins/theirs.ts", "theirs\n");
            write("pkgs/AGENTS.md", "theirs\n");
            write("pkgs/other/AGENTS.md", "theirs\n");
            git(&root, &["add", "-A"]);
            let identity = ["-c", "user.name=t", "-c", "user.email=t@example.test"];
            git(&root, &[&identity[..], &["commit", "-qm", "x"]].concat());

            let settings = serde_json::json!({
                "workspaceSubdir": Path::new(repository).join(subdir),
            });
            let harness_dir =
                crate::harness_files::harness_directory("opencode", &settings, dir.path())
                    .await
                    .unwrap();
            let input = if repository.is_empty() {
                serde_json::json!({})
            } else {
                serde_json::json!({ "payload": { "repositories": [
                    { "repository": "acme/web", "path": repository }
                ]}})
            };
            crate::harness_files::remove_repository_harness_files(dir.path(), &input, &harness_dir)
                .await;
            for file in [
                "AGENTS.md",
                "opencode.json",
                ".opencode/plugins/orbit-policy.ts",
            ] {
                write(&format!("{app}/{file}"), "ORBIT's\n");
            }
            write(&format!("{app}/source.txt"), "change\n");
            // An agent may be asked to change these.
            write("pkgs/AGENTS.md", "change\n");
            write("pkgs/other/AGENTS.md", "change\n");

            stage_workspace_changes(&root, &harness_dir, &cancel)
                .await
                .unwrap();
            let staged = git(&root, &["diff", "--cached", "--name-only", "-z"]).stdout;
            let staged = String::from_utf8(staged).unwrap();
            let source = format!("{app}/source.txt");
            let mut expected = vec!["pkgs/AGENTS.md", "pkgs/other/AGENTS.md", &source];
            expected.sort();
            assert_eq!(
                staged.split_terminator('\0').collect::<Vec<_>>(),
                expected,
                "{repository} {subdir}"
            );
        }
    }

    /// A subdirectory inside a submodule that was not fetched is an ordinary directory.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_harness_inside_an_absent_submodule_does_not_stop_a_commit() {
        let cancel = CancellationToken::new();
        let workspace = init_repo("absent-submodule");
        let link = format!("160000,{},dep", "1".repeat(40));
        git(&workspace, &["update-index", "--add", "--cacheinfo", &link]);
        let identity = ["-c", "user.name=t", "-c", "user.email=t@example.test"];
        git(
            &workspace,
            &[&identity[..], &["commit", "-qm", "x"]].concat(),
        );
        std::fs::create_dir_all(workspace.join("dep")).unwrap();
        std::fs::write(workspace.join("dep/AGENTS.md"), "ORBIT's\n").unwrap();
        std::fs::write(workspace.join("source.txt"), "change\n").unwrap();
        commit(&workspace, &workspace.join("dep"), "change", &cancel)
            .await
            .unwrap();
        let changed = git(&workspace, &["diff", "--name-only", "HEAD^", "HEAD"]).stdout;
        assert_eq!(changed, b"source.txt\n");
        let _ = std::fs::remove_dir_all(workspace);
    }

    #[tokio::test]
    async fn removed_repository_harness_files_are_not_committed_as_deletions() {
        let workspace =
            std::env::temp_dir().join(format!("orbit-git-stage-harness-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&workspace).unwrap();
        git(&workspace, &["init", "--quiet"]);
        git(&workspace, &["config", "user.email", "t@example.com"]);
        git(&workspace, &["config", "user.name", "t"]);
        for rel in [
            ".opencode/plugins/team.ts",
            ".pi/extensions/team.ts",
            "README.md",
        ] {
            let path = workspace.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "tracked\n").unwrap();
        }
        git(&workspace, &["add", "-A"]);
        git(&workspace, &["commit", "--quiet", "-m", "init"]);

        let removed = crate::harness_files::remove_repository_harness_files(
            &workspace,
            &serde_json::json!({}),
            &workspace,
        )
        .await;
        assert_eq!(removed.len(), 2, "{removed:?}");
        std::fs::write(workspace.join("README.md"), "changed\n").unwrap();

        stage_workspace_changes(&workspace, &workspace, &CancellationToken::new())
            .await
            .unwrap();

        let staged = git(&workspace, &["diff", "--cached", "--name-only"]);
        let paths = String::from_utf8(staged.stdout).unwrap();
        assert_eq!(paths.lines().collect::<Vec<_>>(), ["README.md"]);
        let _ = std::fs::remove_dir_all(workspace);
    }

    #[tokio::test]
    async fn staging_omits_orbit_generated_files_in_an_unborn_repository() {
        let workspace =
            std::env::temp_dir().join(format!("orbit-git-stage-unborn-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&workspace).unwrap();
        git(&workspace, &["init"]);

        std::fs::write(workspace.join("AGENTS.md"), "runtime instructions\n").unwrap();
        std::fs::write(workspace.join("opencode.json"), "provider config\n").unwrap();
        let source = workspace.join("src/change.rs");
        std::fs::create_dir_all(source.parent().unwrap()).unwrap();
        std::fs::write(&source, "pub fn change() {}\n").unwrap();
        git(&workspace, &["add", "-A"]);

        stage_workspace_changes(&workspace, &workspace, &CancellationToken::new())
            .await
            .unwrap();

        let staged = git(&workspace, &["diff", "--cached", "--name-only"]);
        let paths = String::from_utf8(staged.stdout).unwrap();
        assert_eq!(paths.lines().collect::<Vec<_>>(), ["src/change.rs"]);
        assert!(workspace.join("opencode.json").exists());
        let _ = std::fs::remove_dir_all(workspace);
    }
}

#[cfg(test)]
mod cleanup_tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn askpass_can_be_executed_while_the_guard_is_held() {
        let askpass = write_askpass().unwrap();
        let askpass_path: &std::path::Path = askpass.as_ref();
        // Linux refuses to execute a file that any process holds open for writing.
        // `write_askpass` closes its own handle, but a child another thread forked
        // while the file was being written holds a copy until that child execs.
        // Git starts the helper long after that; this test starts it at once and
        // can meet the copy, so it waits for it to go. Any other error fails.
        let mut busy = 0;
        let output = loop {
            match std::process::Command::new(askpass_path)
                .arg("Password for 'https://x-access-token@git.example.com': ")
                .env("ORBIT_GIT_ORIGIN", "https://git.example.com")
                .env("ORBIT_GIT_TOKEN", "test-token")
                .output()
            {
                Err(error)
                    if error.kind() == std::io::ErrorKind::ExecutableFileBusy && busy < 100 =>
                {
                    busy += 1;
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                other => break other.expect("askpass executes"),
            }
        };
        assert!(
            output.status.success(),
            "askpass failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&output.stdout), "test-token");
    }

    /// Git's question names the server; only the connection's own gets an answer.
    #[cfg(unix)]
    #[test]
    fn askpass_answers_only_for_the_connections_server() {
        let ask = |origin: Option<&str>, question: &str| {
            let mut command = std::process::Command::new("/bin/sh");
            command.args(["-c", ASKPASS_SCRIPT, "askpass", question]);
            command
                .env_remove("ORBIT_GIT_ORIGIN")
                .env("ORBIT_GIT_USERNAME", "bot")
                .env("ORBIT_GIT_TOKEN", "test-token");
            if let Some(origin) = origin {
                command.env("ORBIT_GIT_ORIGIN", origin);
            }
            let output = command.output().unwrap();
            let answer = String::from_utf8(output.stdout).unwrap();
            assert_eq!(output.status.success(), !answer.is_empty(), "{question}");
            (!answer.is_empty()).then_some(answer)
        };
        let https = Some("https://git.example.com");
        let http = Some("http://git.example.com:3000");
        for (origin, question, answer) in [
            (https, "Username for 'https://git.example.com': ", "bot"),
            (
                https,
                "Password for 'https://bot@git.example.com': ",
                "test-token",
            ),
            (
                https,
                "Password for 'https://bot%40corp@git.example.com': ",
                "test-token",
            ),
            (http, "Username for 'http://git.example.com:3000': ", "bot"),
            (
                http,
                "Password for 'http://bot@git.example.com:3000': ",
                "test-token",
            ),
            // The server moved the client to https.
            (
                http,
                "Password for 'https://bot@git.example.com:3000': ",
                "test-token",
            ),
        ] {
            assert_eq!(ask(origin, question).as_deref(), Some(answer), "{question}");
        }
        for (origin, question) in [
            (https, "Username for 'https://other.example.com': "),
            (https, "Password for 'https://bot@other.example.com': "),
            (
                https,
                "Password for 'https://bot@git.example.com.other.test': ",
            ),
            (
                https,
                "Password for 'https://git.example.com@other.example.com': ",
            ),
            (https, "Password for 'https://bot@git.example.com:8443': "),
            (https, "Password for 'http://bot@git.example.com': "),
            (http, "Password for 'http://bot@git.example.com': "),
            (None, "Password for 'https://bot@git.example.com': "),
            (None, "Password for 'https://bot@': "),
        ] {
            assert_eq!(ask(origin, question), None, "{origin:?} {question}");
        }
    }

    #[test]
    fn askpass_file_is_removed_when_guard_drops() {
        let askpass = write_askpass().unwrap();
        let path = askpass.to_path_buf();
        assert!(path.is_file());
        drop(askpass);
        assert!(!path.exists());
    }

    #[cfg(windows)]
    fn long_running_command() -> Command {
        let mut command = Command::new("ping.exe");
        command.args(["-n", "20", "127.0.0.1"]);
        command
    }

    #[cfg(not(windows))]
    fn long_running_command() -> Command {
        let mut command = Command::new("sleep");
        command.arg("30");
        command
    }

    #[test]
    fn only_a_refused_push_is_known_not_to_be_applied() {
        for refused in [
            "To https://h/r.git\n ! [rejected]        a -> b (fetch first)\nerror: failed to push some refs",
            " ! [remote rejected] a -> b (protected branch hook declined)",
            "fatal: unable to access 'https://h/r.git/': The requested URL returned error: 403",
            "fatal: Authentication failed for 'https://h/r.git/'",
            "fatal: could not read Username for 'https://h': terminal prompts disabled",
        ] {
            assert!(push_was_refused(refused), "{refused}");
        }
        for lost in [
            "error: RPC failed; HTTP 502 curl 22 The requested URL returned error: 502\nfatal: the remote end hung up unexpectedly",
            "fatal: the remote end hung up unexpectedly",
            "",
        ] {
            assert!(!push_was_refused(lost), "{lost}");
        }
    }

    #[tokio::test]
    async fn git_timeout_is_typed_and_prompt() {
        let started = std::time::Instant::now();
        let error = run_git(
            long_running_command(),
            &CancellationToken::new(),
            Duration::from_millis(300),
            "clone",
        )
        .await
        .unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(
            error.downcast_ref::<GitAbort>(),
            Some(&GitAbort::TimedOut {
                op: "clone",
                seconds: 0
            })
        );
    }

    #[tokio::test]
    async fn git_cancellation_is_typed_and_prompt() {
        let cancel = CancellationToken::new();
        let task_cancel = cancel.clone();
        let task = tokio::spawn(async move {
            run_git(
                long_running_command(),
                &task_cancel,
                Duration::from_secs(30),
                "push",
            )
            .await
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        let started = std::time::Instant::now();
        cancel.cancel();
        let error = task.await.unwrap().unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(error.downcast_ref::<GitAbort>(), Some(&GitAbort::Cancelled));
    }

    #[tokio::test]
    async fn commit_and_stage_abort_when_already_cancelled() {
        let dir = tempfile::tempdir().unwrap();
        let cancel = CancellationToken::new();
        cancel.cancel();
        let error = stage_workspace_changes(dir.path(), dir.path(), &cancel)
            .await
            .unwrap_err();
        assert_eq!(error.downcast_ref::<GitAbort>(), Some(&GitAbort::Cancelled));
    }

    /// The push names one object as its source, so a ref that moves cannot change it.
    #[test]
    fn push_sends_the_named_commit_to_the_branch() {
        let sha = "0123456789abcdef0123456789abcdef01234567";
        let command = push_command(
            Path::new("."),
            "https://example.test/a/b.git",
            "orbit/x",
            sha,
        );
        let args: Vec<_> = command
            .as_std()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args.last().unwrap(), &format!("{sha}:refs/heads/orbit/x"));
    }

    #[tokio::test]
    async fn head_sha_names_the_commit_and_rejects_an_empty_repository() {
        let dir = tempfile::tempdir().unwrap();
        let cancel = CancellationToken::new();
        use tests::git;
        git(dir.path(), &["init", "-q"]);
        assert!(head_sha(dir.path(), &cancel).await.is_err());
        std::fs::write(dir.path().join("a"), "a").unwrap();
        git(dir.path(), &["add", "a"]);
        git(
            dir.path(),
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.test",
                "commit",
                "-qm",
                "a",
            ],
        );
        let expected = String::from_utf8(git(dir.path(), &["rev-parse", "HEAD"]).stdout).unwrap();
        assert_eq!(
            head_sha(dir.path(), &cancel).await.unwrap(),
            expected.trim()
        );
    }
}
