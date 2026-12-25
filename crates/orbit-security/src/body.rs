//! Bounded reads of the answers of servers a tenant names: model providers, code hosts and
//! other connectors. An answer is read up to [`MAX_RESPONSE_BYTES`]; a larger one is an
//! error that names the bound instead of filling the process's memory or passing for an
//! empty answer.

/// Far above any answer these clients ask for (lists are paged at 20 items).
pub const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug)]
pub enum BodyError {
    TooLarge,
    Read(reqwest::Error),
    Invalid,
}

impl std::fmt::Display for BodyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooLarge => write!(
                f,
                "the response is larger than {} MiB",
                MAX_RESPONSE_BYTES / (1024 * 1024)
            ),
            Self::Read(error) => write!(f, "the response could not be read: {error}"),
            Self::Invalid => f.write_str("the response is not valid JSON"),
        }
    }
}

impl std::error::Error for BodyError {}

async fn bytes(mut response: reqwest::Response, limit: usize) -> Result<Vec<u8>, BodyError> {
    if response
        .content_length()
        .is_some_and(|length| length > limit as u64)
    {
        return Err(BodyError::TooLarge);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(BodyError::Read)? {
        if bytes.len() + chunk.len() > limit {
            return Err(BodyError::TooLarge);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

/// The JSON body of `response`, read up to [`MAX_RESPONSE_BYTES`].
pub async fn json<T: serde::de::DeserializeOwned>(
    response: reqwest::Response,
) -> Result<T, BodyError> {
    let bytes = bytes(response, MAX_RESPONSE_BYTES).await?;
    serde_json::from_slice(&bytes).map_err(|_| BodyError::Invalid)
}

/// The body of `response` as text, read up to [`MAX_RESPONSE_BYTES`].
pub async fn text(response: reqwest::Response) -> Result<String, BodyError> {
    let bytes = bytes(response, MAX_RESPONSE_BYTES).await?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One answer with `body`, with or without a Content-Length header. Without one the
    /// body runs to the end of the connection, so only the read itself can stop it.
    async fn serve(body: &'static str, length: bool) -> reqwest::Response {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0u8; 1024];
            let _ = socket.read(&mut request).await;
            let header = if length {
                format!("content-length: {}\r\n", body.len())
            } else {
                String::new()
            };
            let answer = format!("HTTP/1.1 200 OK\r\n{header}connection: close\r\n\r\n{body}");
            let _ = socket.write_all(answer.as_bytes()).await;
        });
        reqwest::get(url).await.unwrap()
    }

    #[tokio::test]
    async fn a_body_is_read_up_to_the_limit_and_refused_past_it() {
        for length in [true, false] {
            let read = bytes(serve("{\"a\":12345}", length).await, 11).await;
            assert_eq!(read.unwrap(), b"{\"a\":12345}");
            let read = bytes(serve("{\"a\":123456}", length).await, 11).await;
            assert!(matches!(read, Err(BodyError::TooLarge)), "{length}");
        }
    }
}
