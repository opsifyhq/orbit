//! A server on loopback for unit tests of the requests the API makes.

use axum::routing::any;

/// Answers every request with a JSON list of 9 MiB, more than ORBIT reads.
pub(crate) async fn oversized() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let body = format!("[\"{}\"]", "x".repeat(9 * 1024 * 1024));
    let router = axum::Router::new().fallback(any(move || std::future::ready(body.clone())));
    tokio::spawn(async move { axum::serve(listener, router).await });
    base
}
