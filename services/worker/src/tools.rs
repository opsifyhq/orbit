//! Finds the known command-line tools on this worker's `PATH` (ADR 0018, step 1).
//!
//! Detection runs once at startup: the image and any tool volume are fixed for the life of
//! the process. Each tool is asked for its version with a short timeout and a minimal
//! environment, so a probe never sees the worker's credentials or reaches the network.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use orbit_contracts::{parse_tool_version, KnownWorkerTool, WorkerToolReport, KNOWN_WORKER_TOOLS};

const PROBE_TIMEOUT: Duration = Duration::from_secs(3);

static DETECTED: OnceLock<Vec<WorkerToolReport>> = OnceLock::new();

/// The tools found at startup; empty until [`detect_and_remember`] has run.
pub fn reported() -> &'static [WorkerToolReport] {
    DETECTED.get().map(Vec::as_slice).unwrap_or(&[])
}

/// The slugs of the tools found at startup, for the claim request.
pub fn reported_slugs() -> Vec<String> {
    reported().iter().map(|tool| tool.slug.clone()).collect()
}

/// The required tools that are not in `reported`, in the order they were required.
pub fn missing(required: &[String], reported: &[WorkerToolReport]) -> Vec<String> {
    required
        .iter()
        .filter(|tool| !reported.iter().any(|found| &found.slug == *tool))
        .cloned()
        .collect()
}

/// Detect once and keep the result for every heartbeat.
pub async fn detect_and_remember() -> &'static [WorkerToolReport] {
    if DETECTED.get().is_none() {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let found = detect(&path, KNOWN_WORKER_TOOLS).await;
        let _ = DETECTED.set(found);
    }
    reported()
}

/// The first executable named `binary` in `path`, as a shell would find it.
fn find_on_path(path: &std::ffi::OsStr, binary: &str) -> Option<PathBuf> {
    std::env::split_paths(path)
        .filter(|dir| !dir.as_os_str().is_empty())
        .map(|dir| dir.join(binary))
        .find(|candidate| is_executable(candidate))
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}

/// Ask one tool for its version. Any failure (non-zero exit included: `nc -h` exits 1)
/// still counts the tool as present; only the version is then unknown.
async fn probe_version(
    binary: &Path,
    tool: &KnownWorkerTool,
    path: &std::ffi::OsStr,
) -> Option<String> {
    let mut command = tokio::process::Command::new(binary);
    command
        .args(tool.version_args)
        .env_clear()
        .env("PATH", path)
        .env("HOME", std::env::temp_dir())
        // OpenTofu/Terraform check for updates unless told not to.
        .env("CHECKPOINT_DISABLE", "1")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let output = tokio::time::timeout(PROBE_TIMEOUT, command.output())
        .await
        .ok()?
        .ok()?;
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    parse_tool_version(&text)
}

/// The known tools present on `path`, in catalog order.
pub async fn detect(path: &std::ffi::OsStr, tools: &[KnownWorkerTool]) -> Vec<WorkerToolReport> {
    let mut found = Vec::new();
    for tool in tools {
        let Some(binary) = find_on_path(path, tool.binary) else {
            continue;
        };
        let version = probe_version(&binary, tool, path).await;
        found.push(WorkerToolReport {
            slug: tool.slug.to_string(),
            version,
        });
    }
    if !found.is_empty() {
        let summary: Vec<String> = found
            .iter()
            .map(|tool| match &tool.version {
                Some(version) => format!("{} {version}", tool.slug),
                None => tool.slug.clone(),
            })
            .collect();
        tracing::info!(tools = %summary.join(", "), "detected command-line tools");
    }
    found
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// Write an executable script without this process ever holding it open for writing.
    ///
    /// A file this process has open for writing is inherited by every child another test
    /// forks until that child execs, and exec of the file fails with ETXTBSY ("Text file
    /// busy") meanwhile. A short-lived `sh` writes the script instead: forks here never see
    /// that descriptor, and it is closed once `sh` has exited.
    fn write_executable(path: &Path, contents: &str) {
        use std::io::Write;
        let mut writer = std::process::Command::new("sh")
            .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
            .arg(path)
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        writer
            .stdin
            .take()
            .unwrap()
            .write_all(contents.as_bytes())
            .unwrap();
        assert!(
            writer.wait().unwrap().success(),
            "writing {}",
            path.display()
        );
    }

    fn script(dir: &Path, name: &str, body: &str) {
        write_executable(&dir.join(name), &format!("#!/bin/sh\n{body}\n"));
    }

    #[test]
    fn missing_lists_required_tools_the_worker_did_not_report() {
        let reported = vec![
            WorkerToolReport {
                slug: "kubectl".into(),
                version: Some("1.37.3".into()),
            },
            WorkerToolReport {
                slug: "jq".into(),
                version: None,
            },
        ];
        let required = vec![
            "helm".to_string(),
            "kubectl".to_string(),
            "tofu".to_string(),
        ];
        assert_eq!(missing(&required, &reported), vec!["helm", "tofu"]);
        assert!(missing(&[], &reported).is_empty());
        assert_eq!(missing(&["jq".to_string()], &[]), vec!["jq"]);
    }

    #[tokio::test]
    async fn reports_present_tools_with_versions_in_catalog_order() {
        let dir = tempfile::tempdir().unwrap();
        script(dir.path(), "jq", "echo jq-1.7.1");
        // Exits non-zero and prints to stderr, like OpenBSD netcat's usage text.
        script(
            dir.path(),
            "nc",
            "echo 'OpenBSD netcat (Debian patchlevel 1.219-1)' >&2; exit 1",
        );
        script(dir.path(), "kubectl", "echo 'Client Version: v1.31.0'");
        // Present but silent: reported without a version.
        script(dir.path(), "helm", "true");
        // Not executable: not a tool.
        std::fs::write(dir.path().join("rg"), "#!/bin/sh\necho ripgrep 14.1.0\n").unwrap();

        let path =
            std::env::join_paths([dir.path(), Path::new("/bin"), Path::new("/usr/bin")]).unwrap();
        let tools: Vec<KnownWorkerTool> = KNOWN_WORKER_TOOLS
            .iter()
            .copied()
            .filter(|tool| ["rg", "jq", "nc", "kubectl", "helm"].contains(&tool.slug))
            .collect();
        let found = detect(&path, &tools).await;
        let report = |slug: &str, version: Option<&str>| WorkerToolReport {
            slug: slug.into(),
            version: version.map(Into::into),
        };
        assert_eq!(
            found,
            vec![
                report("jq", Some("1.7.1")),
                report("nc", Some("1.219")),
                report("kubectl", Some("1.31.0")),
                report("helm", None),
            ]
        );
    }

    #[tokio::test]
    async fn probes_do_not_inherit_the_worker_environment() {
        let dir = tempfile::tempdir().unwrap();
        // Prints a version only if a secret leaked into the probe's environment.
        script(
            dir.path(),
            "jq",
            "if [ -n \"$ORBIT_TOOLS_PROBE_LEAK_CHECK\" ]; then echo jq-9.9; else echo jq-1.0; fi",
        );
        std::env::set_var("ORBIT_TOOLS_PROBE_LEAK_CHECK", "secret");
        let path =
            std::env::join_paths([dir.path(), Path::new("/bin"), Path::new("/usr/bin")]).unwrap();
        let tools: Vec<KnownWorkerTool> = KNOWN_WORKER_TOOLS
            .iter()
            .copied()
            .filter(|tool| tool.slug == "jq")
            .collect();
        let found = detect(&path, &tools).await;
        std::env::remove_var("ORBIT_TOOLS_PROBE_LEAK_CHECK");
        assert_eq!(found[0].version.as_deref(), Some("1.0"));
    }
}
