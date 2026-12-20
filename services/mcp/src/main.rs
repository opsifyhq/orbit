//! `orbit-mcp`: optional control-plane MCP server. See `docs/guide/control-plane-mcp.md`.
//!
//! ```text
//! orbit-mcp [stdio]   MCP over stdin/stdout with ORBIT_API_TOKEN (default)
//! orbit-mcp http      Streamable HTTP; each request brings its own bearer token
//! ```

use std::net::SocketAddr;

use anyhow::{bail, Context};
use orbit_mcp::{rpc_error, Config, Server};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const USAGE: &str = "usage: orbit-mcp [stdio|http]

  stdio  MCP over stdin/stdout (default). Needs ORBIT_API_TOKEN.
  http   Streamable HTTP on ORBIT_MCP_HTTP_ADDR (default 127.0.0.1:8091). Each request
         must send its own Authorization: Bearer token; ORBIT_API_TOKEN is not used.

environment:
  ORBIT_MCP_TRANSPORT         stdio (default) or http; the argument wins over it
  ORBIT_API_URL               ORBIT base URL (default http://localhost:8080)
  ORBIT_API_TOKEN             stdio only: a scoped ORBIT API token
  ORBIT_MCP_MODE              read-only (default) or operator
  ORBIT_MCP_MAX_OUTPUT_BYTES  cap on one tool result (default 65536)
  ORBIT_MCP_ALLOWED_ORIGINS   http only: comma-separated browser origins to accept";

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let transport = std::env::args()
        .nth(1)
        .or_else(|| std::env::var("ORBIT_MCP_TRANSPORT").ok())
        .unwrap_or_else(|| "stdio".to_string());
    match transport.as_str() {
        "-h" | "--help" | "help" => {
            println!("{USAGE}");
            Ok(())
        }
        "-V" | "--version" => {
            println!("orbit-mcp {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        "stdio" => run_stdio(Server::new(Config::from_env()?)).await,
        "http" => run_http(Server::new(Config::from_env()?)).await,
        other => bail!("unknown transport '{other}'\n\n{USAGE}"),
    }
}

async fn run_stdio(server: Server) -> anyhow::Result<()> {
    let token = std::env::var("ORBIT_API_TOKEN")
        .ok()
        .filter(|token| !token.trim().is_empty())
        .context("ORBIT_API_TOKEN is required (use a scoped ORBIT API token)")?;
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut stdout = tokio::io::stdout();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(message) => server.handle_any(&message, token.trim()).await,
            Err(_) => Some(rpc_error(Value::Null, -32700, "Parse error")),
        };
        if let Some(reply) = reply {
            stdout.write_all(reply.to_string().as_bytes()).await?;
            stdout.write_all(b"\n").await?;
            stdout.flush().await?;
        }
    }
    Ok(())
}

async fn run_http(server: Server) -> anyhow::Result<()> {
    if std::env::var_os("ORBIT_API_TOKEN").is_some() {
        eprintln!(
            "orbit-mcp: ORBIT_API_TOKEN is ignored in http mode; every request uses its own bearer token"
        );
    }
    let addr: SocketAddr = std::env::var("ORBIT_MCP_HTTP_ADDR")
        .unwrap_or_else(|_| "127.0.0.1:8091".to_string())
        .parse()
        .context("ORBIT_MCP_HTTP_ADDR must be an address such as 127.0.0.1:8091")?;
    if !addr.ip().is_loopback() {
        eprintln!(
            "orbit-mcp: listening on a non-loopback address ({addr}); put it behind TLS and an ingress you control"
        );
    }
    let origins = std::env::var("ORBIT_MCP_ALLOWED_ORIGINS")
        .unwrap_or_default()
        .split(',')
        .map(str::to_string)
        .collect();
    orbit_mcp::http::serve(server, addr, origins).await
}
