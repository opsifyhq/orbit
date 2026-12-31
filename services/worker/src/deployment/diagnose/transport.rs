//! Exercise the real collector and HTTP client. A scripted receiver closes
//! the connection after reading the complete POST, before writing any reply.
use super::*;
use orbit_contracts::operations::readiness::Readiness;
use serde_json::Value;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
};

#[derive(Clone, Copy)]
enum Response {
    Lost,
    Confirmed,
    Refused,
}

async fn exercise(replies: &[Response]) -> anyhow::Result<()> {
    let source = Uuid::now_v7();
    let attempt = Attempt {
        attempt: Uuid::now_v7(),
        incident: Uuid::now_v7(),
        observed_at: chrono::Utc::now(),
        counts: Readiness {
            generation: 2,
            observed_generation: 2,
            desired: 2,
            available: 0,
        },
    };
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let client = WorkerClient::new(
        format!("http://{}", server.local_addr().unwrap()),
        Uuid::now_v7().to_string(),
    )
    .unwrap();
    let target = Target {
        connection: Uuid::now_v7(),
        server: "https://k8s.example.test".into(),
        name: "checkout".into(),
        namespace: "shop".into(),
        uid: "original".into(),
    };
    // Deny the target locally. The collector can only deliver partial evidence.
    let cfg = KubernetesClientConfig::from_connection(
        &json!({"apiServer":target.server,
        "namespaces":["different"],"allowedResources":RESOURCES}),
        Some(Uuid::now_v7().to_string()),
    )
    .unwrap();
    let claim = Claim {
        generation: 1,
        build: Build {
            revision: "a".repeat(40),
            image_digest: format!("sha256:{}", "b".repeat(64)),
        },
    };
    let worker = run(client, cfg, target, source, claim);
    let receiver = async {
        let mut stored: Option<Vec<u8>> = None;
        let receipt = Uuid::now_v7();
        for index in 0..=replies.len() {
            let (socket, _) = server.accept().await.unwrap();
            let mut socket = BufReader::new(socket);
            let mut line = String::new();
            socket.read_line(&mut line).await.unwrap();
            let action = if index == 0 { "investigate" } else { "deliver" };
            assert!(line.starts_with(&format!(
                "POST /api/v1/worker/intake/sources/{source}/{action} "
            )));
            let mut size = None;
            loop {
                line.clear();
                assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                if let Some(raw) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    size = Some(raw.trim().parse::<usize>().unwrap());
                }
            }
            let mut body = vec![0; size.unwrap()];
            socket.read_exact(&mut body).await.unwrap();
            let (status, response) = if index == 0 {
                ("200 OK", json!(attempt))
            } else {
                let v: Value = serde_json::from_slice(&body).unwrap();
                assert_eq!(v["attempt"], json!(attempt.attempt));
                assert_eq!(v["evidence"], json!(Evidence::default()));
                assert_eq!(
                    v["report"],
                    json!(Evidence::default().report(&attempt).unwrap())
                );
                if let Some(prior) = &stored {
                    assert!(prior == &body, "retry changed the request");
                }
                match replies[index - 1] {
                    Response::Lost => {
                        stored = Some(body);
                        continue;
                    }
                    Response::Refused => ("403 Forbidden", json!({})),
                    Response::Confirmed => ("200 OK", json!(receipt)),
                }
            };
            let text = response.to_string();
            socket.write_all(format!("HTTP/1.1 {status}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{text}",text.len()).as_bytes()).await.unwrap();
        }
    };
    tokio::time::timeout(Duration::from_secs(8), async {
        tokio::join!(worker, receiver).0
    })
    .await
    .expect("unexpected extra request or stalled worker")
}

#[tokio::test]
async fn lost_acknowledgement_retries_only_the_same_delivery() {
    use Response::*;
    exercise(&[Lost, Confirmed]).await.unwrap();
    for second in [Lost, Refused] {
        assert_eq!(
            exercise(&[Lost, second]).await.unwrap_err().to_string(),
            "delivery unknown"
        );
    }
    assert_eq!(
        exercise(&[Refused]).await.unwrap_err().to_string(),
        "delivery refused"
    );
}
