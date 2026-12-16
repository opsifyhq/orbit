//! What this worker's harness could reach on a code host without the broker (#703).
//!
//! Work under a completion policy is only verified when every credentialed write
//! passed the broker. The worker therefore looks, once at startup, in the places a
//! harness's command-line tools look by default, and declares `broker_only_writes`
//! for a code host only when it found nothing there. For such a run it also keeps
//! Git from reading the machine's and the user's configuration, where a credential
//! helper would sit.
//!
//! It also tests whether the operating system's keychain can be reached from the
//! environment a harness gets, where `gh`, `glab` and Git's helpers keep logins. A
//! keychain that is reachable, or that could not be ruled out, counts as a finding.
//!
//! This is an inventory, not a sandbox. It does not police the network, and a
//! harness that goes looking outside the default places is not stopped by it. Run
//! workers in a container, or under an account of their own.
use orbit_contracts::{BrokerOnly, IsolationFinding};
use orbit_domain::guarantees::{
    ambient_credential_names, is_ambient_credential_name, Guarantee, GuaranteeSet, Party,
    WorkerGuarantees, WORKER_GUARANTEES_VERSION,
};
use orbit_domain::work::CodeHostKind;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// What the worker found and what it declares on that basis.
#[derive(Debug, Clone, Default)]
pub struct Isolation {
    pub findings: Vec<IsolationFinding>,
    pub declaration: WorkerGuarantees,
    /// The declaration as the value of `WORKER_GUARANTEES_HEADER`.
    pub header: String,
    /// A Git configuration file that holds an identity and nothing else, for the
    /// harness of a run under a policy. `None` when it could not be written.
    pub git_config: Option<PathBuf>,
}

static INSPECTED: OnceLock<Isolation> = OnceLock::new();

/// Inspect once and keep the result for every heartbeat and claim.
pub fn inspect_and_remember(hosts_instances: bool) -> &'static Isolation {
    INSPECTED.get_or_init(|| {
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from);
        let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
        let mut findings = inspect(
            &|name| std::env::var(name).ok(),
            home.as_deref(),
            config.as_deref(),
        );
        let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
        findings.extend(keychain_finding(
            Platform::current(),
            home.as_deref(),
            runtime.as_deref().filter(|dir| dir.join("bus").exists()),
            &run_probe,
        ));
        findings.extend(instances_finding(hosts_instances));
        let declaration = declare(&findings);
        for finding in &findings {
            tracing::warn!(
                kind = %finding.kind,
                location = %finding.location,
                code_hosts = %finding.code_hosts.join(","),
                "a code-host credential is within reach of the harness; this worker takes no work under a completion policy for that code host"
            );
        }
        Isolation {
            header: serde_json::to_string(&declaration).unwrap_or_default(),
            git_config: write_git_config(),
            findings,
            declaration,
        }
    })
}

/// The remembered result. Before `inspect_and_remember` ran, nothing is declared.
pub fn remembered() -> &'static Isolation {
    static NONE: OnceLock<Isolation> = OnceLock::new();
    INSPECTED
        .get()
        .unwrap_or_else(|| NONE.get_or_init(Isolation::default))
}

/// A worker that keeps long-running harness instances starts a harness once and
/// runs many executions on it. Such a harness is not given a run's Git settings, so
/// the worker does not claim to keep credentials from it.
pub fn instances_finding(hosts_instances: bool) -> Option<IsolationFinding> {
    hosts_instances.then(|| IsolationFinding {
        kind: "harness_instances".into(),
        code_hosts: both(),
        location: "ORBIT_WORKER_INSTANCES".into(),
    })
}

/// The operating systems whose keychains differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Macos,
    Windows,
    /// Linux and other systems with a freedesktop Secret Service.
    Other,
}

impl Platform {
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::Macos
        } else if cfg!(windows) {
            Self::Windows
        } else {
            Self::Other
        }
    }
}

/// What a probe answered: whether it ran to a successful end, and what it printed.
/// `None` when it could not be run at all.
pub type Probe<'a> = &'a dyn Fn(&str, &[&str], Option<&Path>) -> Option<(bool, String)>;

/// Time a probe gets. A probe that does not answer rules nothing out.
const PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

/// Run a probe as a harness would run a tool: with a cleared environment and the
/// worker's home. It reads names, never a secret. A probe that cannot be started or
/// does not end in time gives no answer.
fn run_probe(program: &str, args: &[&str], home: Option<&Path>) -> Option<(bool, String)> {
    use std::io::Read;
    use std::process::Stdio;
    let mut command = std::process::Command::new(program);
    command
        .args(args)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for name in ["PATH", "XDG_RUNTIME_DIR"] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    if let Some(home) = home {
        command.env("HOME", home);
    }
    let mut child = command.spawn().ok()?;
    let started = std::time::Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < PROBE_TIMEOUT => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    // The answers are a line or a short list of names; anything longer is cut.
    let mut said = String::new();
    if let Some(stdout) = child.stdout.take() {
        let _ = stdout.take(64 * 1024).read_to_string(&mut said);
    }
    Some((status.success(), said))
}

const SECRET_SERVICE: &str = "org.freedesktop.secrets";

/// Whether the harness could read an operating system keychain (#703). `gh`, `glab`
/// and Git's `osxkeychain`, `manager` and `libsecret` helpers keep logins there, and
/// no file in the home shows it. The answer comes from a test in the environment a
/// harness gets, and a keychain that cannot be ruled out counts as reachable.
///
/// - macOS resolves the login keychain from the home directory: a home without one
///   has none.
/// - Windows has the Credential Manager of the account, always.
/// - Elsewhere a Secret Service is reached over the session bus in the runtime
///   directory. No bus, no keychain. With a bus, the bus is asked whether the service
///   is running or can be started.
///
/// `session_bus` is the runtime directory when it holds a bus socket.
pub fn keychain_finding(
    platform: Platform,
    home: Option<&Path>,
    session_bus: Option<&Path>,
    probe: Probe,
) -> Option<IsolationFinding> {
    let found = |location: &str| {
        Some(IsolationFinding {
            kind: "os_keychain".into(),
            code_hosts: both(),
            location: location.into(),
        })
    };
    match platform {
        Platform::Macos => {
            match probe(
                "/usr/bin/security",
                &["default-keychain", "-d", "user"],
                home,
            ) {
                Some((false, _)) => None,
                Some((true, _)) => found("the macOS login keychain of the worker's home"),
                None => found("the macOS keychain, which could not be checked"),
            }
        }
        Platform::Windows => found("the Windows Credential Manager of the worker's account"),
        Platform::Other => {
            session_bus?;
            let ask = |method: &str, argument: Option<&str>| {
                let mut args = vec![
                    "--session",
                    "--reply-timeout=2000",
                    "--print-reply",
                    "--dest=org.freedesktop.DBus",
                    "/org/freedesktop/DBus",
                    method,
                ];
                args.extend(argument);
                probe("dbus-send", &args, home)
            };
            let owned = ask(
                "org.freedesktop.DBus.NameHasOwner",
                Some("string:org.freedesktop.secrets"),
            );
            let startable = ask("org.freedesktop.DBus.ListActivatableNames", None);
            match (owned, startable) {
                (Some((true, owned)), Some((true, startable)))
                    if owned.contains("boolean false") && !startable.contains(SECRET_SERVICE) =>
                {
                    None
                }
                (Some((true, _)), Some((true, _))) => {
                    found("a Secret Service keyring on the session bus")
                }
                _ => found("a session bus that could not be asked for a keyring"),
            }
        }
    }
}

fn both() -> Vec<String> {
    CodeHostKind::ALL
        .iter()
        .map(|host| host.as_str().to_owned())
        .collect()
}

/// Look where a harness's `git`, `gh`, `glab` and `curl` look by default. `env` reads
/// the worker's own environment, `home` is the home directory the harness inherits
/// and `config` its `XDG_CONFIG_HOME`.
pub fn inspect(
    env: &dyn Fn(&str) -> Option<String>,
    home: Option<&Path>,
    config: Option<&Path>,
) -> Vec<IsolationFinding> {
    let mut findings = Vec::new();
    // The harness does not inherit these, but the worker process holds them, and a
    // worker that was given one was set up to act on that code host directly.
    for host in CodeHostKind::ALL {
        for name in ambient_credential_names(host) {
            if env(name).is_some_and(|value| !value.trim().is_empty()) {
                findings.push(IsolationFinding {
                    kind: "environment".into(),
                    code_hosts: vec![host.as_str().to_owned()],
                    location: (*name).to_owned(),
                });
            }
        }
    }
    let Some(home) = home else {
        return findings;
    };
    let shown = |path: &Path| match path.strip_prefix(home) {
        Ok(below) => format!("~/{}", below.to_string_lossy()),
        Err(_) => path.to_string_lossy().into_owned(),
    };
    let config = config
        .map(Path::to_path_buf)
        .unwrap_or_else(|| home.join(".config"));
    let non_empty = |path: &Path| {
        std::fs::metadata(path)
            .map(|meta| meta.is_file() && meta.len() > 0)
            .unwrap_or(false)
    };
    for name in [".netrc", "_netrc"] {
        let path = home.join(name);
        if non_empty(&path) {
            findings.push(IsolationFinding {
                kind: "netrc".into(),
                code_hosts: both(),
                location: shown(&path),
            });
        }
    }
    for path in [
        home.join(".git-credentials"),
        config.join("git").join("credentials"),
    ] {
        if non_empty(&path) {
            findings.push(IsolationFinding {
                kind: "git_credentials".into(),
                code_hosts: both(),
                location: shown(&path),
            });
        }
    }
    for path in private_keys(&home.join(".ssh")) {
        findings.push(IsolationFinding {
            kind: "ssh_key".into(),
            code_hosts: both(),
            location: shown(&path),
        });
    }
    let gh = config.join("gh").join("hosts.yml");
    if non_empty(&gh) {
        findings.push(IsolationFinding {
            kind: "gh_login".into(),
            code_hosts: vec![CodeHostKind::Github.as_str().to_owned()],
            location: shown(&gh),
        });
    }
    let glab = config.join("glab-cli").join("config.yml");
    if has_token(&glab) {
        findings.push(IsolationFinding {
            kind: "glab_login".into(),
            code_hosts: vec![CodeHostKind::Gitlab.as_str().to_owned()],
            location: shown(&glab),
        });
    }
    findings
}

/// Files in `dir` that begin like a private key. At most the first 64 entries are
/// looked at and only the first bytes of each are read.
fn private_keys(dir: &Path) -> Vec<PathBuf> {
    use std::io::Read;
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut keys: Vec<PathBuf> = entries
        .flatten()
        .take(64)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_none_or(|ext| ext != "pub"))
        .filter(|path| {
            let mut start = [0u8; 48];
            std::fs::File::open(path)
                .and_then(|mut file| file.read(&mut start))
                .map(|read| String::from_utf8_lossy(&start[..read]).contains("PRIVATE KEY"))
                .unwrap_or(false)
        })
        .collect();
    keys.sort();
    keys
}

/// Whether a `glab` configuration holds a token. The value is compared with empty
/// and with nothing else, and it is not kept.
fn has_token(path: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    text.lines().any(|line| {
        line.trim()
            .strip_prefix("token:")
            .map(|value| value.trim().trim_matches(['"', '\'']).trim())
            .is_some_and(|value| !value.is_empty() && !value.starts_with('#'))
    })
}

/// Everything a worker of this build guarantees, and `broker_only_writes` only for a
/// code host nothing was found for.
pub fn declare(findings: &[IsolationFinding]) -> WorkerGuarantees {
    let code_hosts = CodeHostKind::ALL
        .into_iter()
        .map(|host| {
            let mut set = GuaranteeSet::of(
                Guarantee::ALL
                    .into_iter()
                    .filter(|g| g.party() == Party::Worker),
            );
            let reachable = findings
                .iter()
                .any(|finding| finding.code_hosts.iter().any(|h| h == host.as_str()));
            if reachable {
                set = set.without(Guarantee::BrokerOnlyWrites);
            }
            (host.as_str().to_owned(), set)
        })
        .collect();
    WorkerGuarantees {
        version: WORKER_GUARANTEES_VERSION,
        code_hosts,
        serves: orbit_domain::guarantees::served_by_this_build(),
    }
}

fn write_git_config() -> Option<PathBuf> {
    let path = std::env::temp_dir().join(format!("orbit-harness-gitconfig-{}", std::process::id()));
    std::fs::write(
        &path,
        "[user]\n\tname = ORBIT Agent\n\temail = orbit@localhost\n",
    )
    .map(|()| path)
    .map_err(|error| tracing::warn!(%error, "could not write the harness Git configuration"))
    .ok()
}

/// A variable that would give the harness of a run under a policy a credential for
/// its code host. The control plane refuses such a run before it gets here; the
/// worker does not start a harness on the strength of that alone.
pub fn refused_variable<'a>(
    run: Option<BrokerOnly>,
    names: impl IntoIterator<Item = &'a String>,
) -> Option<&'a str> {
    let host = run?.code_host;
    names
        .into_iter()
        .map(String::as_str)
        .find(|name| is_ambient_credential_name(host, name))
}

/// What the harness of a run under a policy gets on top of its environment: Git
/// reads neither the machine's nor the user's configuration, where a credential
/// helper would sit, and never stops to ask for a password.
pub fn harness_env(run: Option<BrokerOnly>, git_config: Option<&Path>) -> Vec<(String, String)> {
    if run.is_none() {
        return Vec::new();
    }
    let null = if cfg!(windows) { "NUL" } else { "/dev/null" };
    vec![
        ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
        (
            "GIT_CONFIG_GLOBAL".into(),
            git_config
                .map(|path| path.to_string_lossy().into_owned())
                .unwrap_or_else(|| null.into()),
        ),
        ("GIT_TERMINAL_PROMPT".into(), "0".into()),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use orbit_domain::guarantees::{
        worker_requirement, ContractVersion, ExecutionProfile, GoalKind,
    };

    fn covers(declaration: &WorkerGuarantees, host: CodeHostKind, goal: GoalKind) -> bool {
        let entries = WorkerGuarantees::entries(Some(declaration));
        worker_requirement(host, ContractVersion::V2, goal)
            .iter()
            .all(|entry| entries.contains(entry))
    }

    fn kinds(findings: &[IsolationFinding]) -> Vec<(&str, String, &str)> {
        findings
            .iter()
            .map(|f| (f.kind.as_str(), f.code_hosts.join("+"), f.location.as_str()))
            .collect()
    }

    #[test]
    fn a_clean_home_declares_everything_for_both_code_hosts() {
        let home = tempfile::tempdir().unwrap();
        // Things that are not credentials: a public key, known hosts, an empty netrc,
        // a glab configuration without a token.
        std::fs::create_dir_all(home.path().join(".ssh")).unwrap();
        std::fs::write(home.path().join(".ssh/id_ed25519.pub"), "ssh-ed25519 AAAA").unwrap();
        std::fs::write(
            home.path().join(".ssh/known_hosts"),
            "gitlab.example ssh-ed25519 AAAA",
        )
        .unwrap();
        std::fs::write(home.path().join(".netrc"), "").unwrap();
        std::fs::create_dir_all(home.path().join(".config/glab-cli")).unwrap();
        std::fs::write(
            home.path().join(".config/glab-cli/config.yml"),
            "hosts:\n  gitlab.example:\n    token:\n    api_protocol: https\n    token: \"\"\n",
        )
        .unwrap();
        let findings = inspect(&|_| None, Some(home.path()), None);
        assert!(findings.is_empty(), "{findings:?}");
        let declaration = declare(&findings);
        for host in CodeHostKind::ALL {
            assert!(covers(&declaration, host, GoalKind::TestedChange));
            assert!(covers(&declaration, host, GoalKind::ReadOnly));
        }
        assert_eq!(
            declaration,
            WorkerGuarantees::of_this_build(CodeHostKind::ALL)
        );
    }

    /// #703: the keychain is tested, not assumed, and what cannot be ruled out counts.
    #[test]
    fn a_keychain_within_reach_or_not_ruled_out_costs_the_guarantee() {
        use std::cell::RefCell;
        let home = Path::new("/home/worker");
        let asked = RefCell::new(Vec::<String>::new());
        let answers = |answers: &'static [Option<(bool, &'static str)>]| {
            let asked = &asked;
            let next = RefCell::new(0usize);
            move |program: &str, args: &[&str], at: Option<&Path>| {
                assert_eq!(at, Some(home), "the probe runs with the worker's home");
                asked
                    .borrow_mut()
                    .push(format!("{program} {}", args.join(" ")));
                let index = next.replace_with(|n| *n + 1);
                answers[index].map(|(ok, said)| (ok, said.to_owned()))
            }
        };
        let location =
            |finding: Option<IsolationFinding>| finding.map(|f| (f.kind, f.code_hosts, f.location));
        let found = |where_: &str| {
            Some((
                "os_keychain".to_owned(),
                vec!["github".to_owned(), "gitlab".to_owned()],
                where_.to_owned(),
            ))
        };

        // macOS: a home without a login keychain has none. One with it has, and a
        // check that cannot run rules nothing out.
        for (answer, expected) in [
            (&[Some((false, ""))][..], None),
            (
                &[Some((
                    true,
                    "\"/home/worker/Library/Keychains/login.keychain-db\"",
                ))][..],
                found("the macOS login keychain of the worker's home"),
            ),
            (
                &[None][..],
                found("the macOS keychain, which could not be checked"),
            ),
        ] {
            let answer: &'static [Option<(bool, &'static str)>] =
                Box::leak(answer.to_vec().into_boxed_slice());
            assert_eq!(
                location(keychain_finding(
                    Platform::Macos,
                    Some(home),
                    None,
                    &answers(answer)
                )),
                expected
            );
        }
        assert_eq!(
            asked.borrow().first().map(String::as_str),
            Some("/usr/bin/security default-keychain -d user"),
            "the probe reads a name, never a secret"
        );

        // Windows: the account's Credential Manager is always there.
        assert_eq!(
            location(keychain_finding(
                Platform::Windows,
                Some(home),
                None,
                &answers(&[])
            )),
            found("the Windows Credential Manager of the worker's account")
        );

        // Elsewhere: no session bus, no keyring, and nothing is asked.
        asked.borrow_mut().clear();
        assert_eq!(
            location(keychain_finding(
                Platform::Other,
                Some(home),
                None,
                &answers(&[])
            )),
            None
        );
        assert!(asked.borrow().is_empty());
        let bus = Path::new("/run/user/1000");
        const NO: Option<(bool, &str)> = Some((true, "   boolean false"));
        const YES: Option<(bool, &str)> = Some((true, "   boolean true"));
        const NAMES: Option<(bool, &str)> =
            Some((true, "array [ string \"org.freedesktop.DBus\" ]"));
        const WITH_KEYRING: Option<(bool, &str)> =
            Some((true, "array [ string \"org.freedesktop.secrets\" ]"));
        for (answer, expected) in [
            // A bus without a keyring that runs or can be started: ruled out.
            (&[NO, NAMES][..], None),
            (
                &[YES, NAMES][..],
                found("a Secret Service keyring on the session bus"),
            ),
            (
                &[NO, WITH_KEYRING][..],
                found("a Secret Service keyring on the session bus"),
            ),
            // The bus could not be asked: not ruled out.
            (
                &[None, None][..],
                found("a session bus that could not be asked for a keyring"),
            ),
            (
                &[Some((false, "")), NAMES][..],
                found("a session bus that could not be asked for a keyring"),
            ),
            (
                &[NO, Some((false, ""))][..],
                found("a session bus that could not be asked for a keyring"),
            ),
        ] {
            let answer: &'static [Option<(bool, &'static str)>] =
                Box::leak(answer.to_vec().into_boxed_slice());
            assert_eq!(
                location(keychain_finding(
                    Platform::Other,
                    Some(home),
                    Some(bus),
                    &answers(answer)
                )),
                expected,
                "{answer:?}"
            );
        }

        // Such a finding takes broker-only access away for both code hosts, and
        // the API keeps it.
        let finding = keychain_finding(Platform::Windows, Some(home), None, &answers(&[])).unwrap();
        let declaration = declare(std::slice::from_ref(&finding));
        for host in CodeHostKind::ALL {
            assert!(
                !covers(&declaration, host, GoalKind::TestedChange),
                "{host:?}"
            );
        }
        assert_eq!(
            orbit_contracts::sanitize_isolation(std::slice::from_ref(&finding)),
            vec![finding]
        );
    }

    /// A probe that does not end is stopped and gives no answer, and one that
    /// cannot be started gives none either.
    #[cfg(unix)]
    #[test]
    fn a_probe_is_bounded_and_runs_with_the_given_home() {
        let started = std::time::Instant::now();
        assert_eq!(run_probe("/bin/sh", &["-c", "sleep 30"], None), None);
        assert!(started.elapsed() < PROBE_TIMEOUT + std::time::Duration::from_secs(2));
        assert_eq!(run_probe("/nonexistent/orbit-probe", &[], None), None);
        assert_eq!(
            run_probe(
                "/bin/sh",
                &["-c", "printf %s \"$HOME\"; exit 3"],
                Some(Path::new("/tmp/probe-home"))
            ),
            Some((false, "/tmp/probe-home".to_owned()))
        );
    }

    #[test]
    fn a_worker_that_hosts_instances_does_not_declare_broker_only_access() {
        assert_eq!(instances_finding(false), None);
        let finding = instances_finding(true).unwrap();
        assert!(orbit_contracts::ISOLATION_FINDING_KINDS.contains(&finding.kind.as_str()));
        let declaration = declare(&[finding]);
        for host in CodeHostKind::ALL {
            assert!(!covers(&declaration, host, GoalKind::ReadOnly));
            assert!(!covers(&declaration, host, GoalKind::TestedChange));
        }
        // Everything else it does is still declared.
        assert_eq!(
            declaration,
            WorkerGuarantees::of_this_build(CodeHostKind::ALL)
                .without(CodeHostKind::Github, Guarantee::BrokerOnlyWrites)
                .without(CodeHostKind::Gitlab, Guarantee::BrokerOnlyWrites)
        );
    }

    #[test]
    fn every_place_is_found_and_only_its_code_hosts_lose_the_guarantee() {
        let home = tempfile::tempdir().unwrap();
        let write = |path: &str, text: &str| {
            let path = home.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        // A gh login reaches GitHub only.
        write(".config/gh/hosts.yml", "github.com:\n  user: someone\n");
        let findings = inspect(&|_| None, Some(home.path()), None);
        assert_eq!(
            kinds(&findings),
            vec![("gh_login", "github".to_owned(), "~/.config/gh/hosts.yml")]
        );
        let declaration = declare(&findings);
        assert!(!covers(
            &declaration,
            CodeHostKind::Github,
            GoalKind::ReadOnly
        ));
        assert!(!covers(
            &declaration,
            CodeHostKind::Github,
            GoalKind::TestedChange
        ));
        assert!(covers(
            &declaration,
            CodeHostKind::Gitlab,
            GoalKind::TestedChange
        ));
        // The other three guarantees are still declared for GitHub.
        assert_eq!(
            WorkerGuarantees::entries(Some(&declaration))
                .iter()
                .filter(|entry| entry.starts_with("github:"))
                .count(),
            3
        );

        // A glab token reaches GitLab only; the rest reach both.
        write(
            ".config/glab-cli/config.yml",
            "hosts:\n  gitlab.example:\n    token: glpat-not-a-real-one\n",
        );
        write(".netrc", "machine gitlab.example login x password y\n");
        write(".git-credentials", "https://x:y@gitlab.example\n");
        write(
            ".ssh/id_ed25519",
            "-----BEGIN OPENSSH PRIVATE KEY-----\nAAAA\n",
        );
        write(".ssh/config", "Host *\n");
        let findings = inspect(&|_| None, Some(home.path()), None);
        assert_eq!(
            kinds(&findings),
            vec![
                ("netrc", "github+gitlab".to_owned(), "~/.netrc"),
                (
                    "git_credentials",
                    "github+gitlab".to_owned(),
                    "~/.git-credentials"
                ),
                ("ssh_key", "github+gitlab".to_owned(), "~/.ssh/id_ed25519"),
                ("gh_login", "github".to_owned(), "~/.config/gh/hosts.yml"),
                (
                    "glab_login",
                    "gitlab".to_owned(),
                    "~/.config/glab-cli/config.yml"
                ),
            ]
        );
        // No finding carries a value: the token and the password are nowhere in it.
        let text = serde_json::to_string(&findings).unwrap();
        assert!(
            !text.contains("glpat") && !text.contains("password"),
            "{text}"
        );
        let declaration = declare(&findings);
        for host in CodeHostKind::ALL {
            assert!(!covers(&declaration, host, GoalKind::ReadOnly));
        }
    }

    #[test]
    fn a_token_in_the_workers_own_environment_counts_for_its_code_host() {
        let env = |name: &str| match name {
            "GITLAB_TOKEN" => Some("glpat-not-a-real-one".to_owned()),
            "GH_TOKEN" => Some("  ".to_owned()),
            _ => None,
        };
        let findings = inspect(&env, None, None);
        assert_eq!(
            kinds(&findings),
            vec![("environment", "gitlab".to_owned(), "GITLAB_TOKEN")]
        );
        let declaration = declare(&findings);
        assert!(covers(
            &declaration,
            CodeHostKind::Github,
            GoalKind::TestedChange
        ));
        assert!(!covers(
            &declaration,
            CodeHostKind::Gitlab,
            GoalKind::TestedChange
        ));
    }

    #[test]
    fn a_run_under_a_policy_gets_isolated_git_and_no_code_host_variable() {
        let run = Some(BrokerOnly {
            code_host: CodeHostKind::Gitlab,
            profile: ExecutionProfile::SupervisedChange,
        });
        let env = harness_env(run, Some(Path::new("/tmp/identity")));
        let get = |name: &str| env.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str());
        assert_eq!(get("GIT_CONFIG_NOSYSTEM"), Some("1"));
        assert_eq!(get("GIT_CONFIG_GLOBAL"), Some("/tmp/identity"));
        assert_eq!(get("GIT_TERMINAL_PROMPT"), Some("0"));
        // Work without a policy runs as before.
        assert!(harness_env(None, None).is_empty());

        let names = [
            "PATH".to_owned(),
            "gitlab_token".to_owned(),
            "GH_TOKEN".to_owned(),
        ];
        assert_eq!(refused_variable(run, &names), Some("gitlab_token"));
        assert_eq!(refused_variable(None, &names), None);
        let github = Some(BrokerOnly {
            code_host: CodeHostKind::Github,
            profile: ExecutionProfile::IssueRead,
        });
        assert_eq!(refused_variable(github, &names), Some("GH_TOKEN"));
    }
}
