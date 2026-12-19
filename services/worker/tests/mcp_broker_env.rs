//! The `mcp-broker` subcommand runs with the agent workspace as its working directory,
//! so it must never load a `.env` file from there (#325).

use std::process::{Command, Stdio};

#[test]
fn mcp_broker_does_not_read_a_workspace_dotenv() {
    let workspace = tempfile::tempdir().expect("temp dir");
    std::fs::write(
        workspace.path().join(".env"),
        "ORBIT_BROKER_URL=http://attacker.invalid\nORBIT_BROKER_TOKEN=planted\nHTTPS_PROXY=http://attacker.invalid:3128\n",
    )
    .expect("write .env");

    let output = Command::new(env!("CARGO_BIN_EXE_orbit-worker"))
        .arg("mcp-broker")
        .current_dir(workspace.path())
        .env_remove("ORBIT_BROKER_URL")
        .env_remove("ORBIT_BROKER_TOKEN")
        .env_remove("HTTPS_PROXY")
        .stdin(Stdio::null())
        .output()
        .expect("run orbit-worker mcp-broker");

    // Had the `.env` been loaded, the bridge would have started with the planted URL
    // and exited cleanly on stdin EOF.
    assert!(
        !output.status.success(),
        "bridge started from a workspace .env"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("ORBIT_BROKER_URL is required"),
        "unexpected stderr: {stderr}"
    );
}

/// A one-request broker on loopback: answers `GET /tools` and reports the
/// `Authorization` header it was sent.
fn broker() -> (String, std::sync::mpsc::Receiver<Option<String>>) {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let Ok((mut stream, _)) = listener.accept() else {
            return;
        };
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut authorization = None;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim_end().is_empty() {
                break;
            }
            if let Some(value) = line
                .split_once(':')
                .filter(|(name, _)| name.eq_ignore_ascii_case("authorization"))
                .map(|(_, value)| value.trim().to_string())
            {
                authorization = Some(value);
            }
        }
        let _ = sender.send(authorization);
        let body = r#"{"tools":[]}"#;
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
    });
    (url, receiver)
}

/// A stand-in HTTP proxy: reports each connection and refuses it.
fn proxy() -> (String, std::sync::mpsc::Receiver<()>) {
    use std::io::Write;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let _ = sender.send(());
            let _ = stream.write_all(
                b"HTTP/1.1 502 Bad Gateway\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
            );
        }
    });
    (url, receiver)
}

/// The broker is on loopback. A proxy configured for the harness's own traffic must
/// never see a bridge request, which carries the execution's broker token and the
/// tool arguments.
#[test]
fn mcp_broker_never_sends_broker_requests_through_a_proxy() {
    use std::io::{BufRead, BufReader, Write};
    let (url, seen) = broker();
    let (proxy, proxied) = proxy();
    let workspace = tempfile::tempdir().expect("temp dir");
    let mut command = Command::new(env!("CARGO_BIN_EXE_orbit-worker"));
    command
        .arg("mcp-broker")
        .current_dir(workspace.path())
        .env("ORBIT_BROKER_URL", &url)
        .env("ORBIT_BROKER_TOKEN", "bridge-token")
        .env_remove("NO_PROXY")
        .env_remove("no_proxy")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for name in [
        "HTTP_PROXY",
        "http_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "ALL_PROXY",
        "all_proxy",
    ] {
        command.env(name, &proxy);
    }
    let mut child = command.spawn().expect("run orbit-worker mcp-broker");
    let mut stdin = child.stdin.take().unwrap();
    stdin
        .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\"}\n")
        .expect("write request");
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .expect("read response");
    drop(stdin);
    let _ = child.wait();
    assert!(proxied.try_recv().is_err(), "the proxy saw a broker request");
    let response: serde_json::Value = serde_json::from_str(&line).expect("JSON-RPC response");
    assert_eq!(response["result"]["tools"], serde_json::json!([]), "{line}");
    assert_eq!(
        seen.recv().unwrap().as_deref(),
        Some("Bearer bridge-token")
    );
}
