//! #707: outbound HTTPS trusts a private CA from a bundle file, refuses a certificate
//! no bundle vouches for, and follows a CA rotation for clients built after the bundle
//! changes. Real TLS on loopback with certificates made by the `openssl` command; the
//! test is skipped, saying so, where that command is missing.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use orbit_security::{
    client_builder_with_ca_files, describe_request_error, guard_client_builder, OutboundPolicy,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_rustls::rustls;
use tokio_rustls::rustls::pki_types::pem::PemObject;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};

fn openssl(dir: &Path, args: &[&str]) -> bool {
    Command::new("openssl")
        .args(args)
        .current_dir(dir)
        .output()
        .is_ok_and(|output| output.status.success())
}

/// A CA and a server certificate it signed for `localhost` and 127.0.0.1, both valid for
/// a day. Returns the CA certificate's path, or `None` without `openssl`.
fn issue(dir: &Path, name: &str) -> Option<PathBuf> {
    let ca_key = format!("{name}-ca.key");
    let ca = format!("{name}-ca.crt");
    let key = format!("{name}.key");
    let csr = format!("{name}.csr");
    let cert = format!("{name}.crt");
    let ext = format!("{name}.ext");
    std::fs::write(
        dir.join(&ext),
        "subjectAltName=DNS:localhost,IP:127.0.0.1\nbasicConstraints=critical,CA:FALSE\n\
         keyUsage=critical,digitalSignature\nextendedKeyUsage=serverAuth\n",
    )
    .ok()?;
    let ok = openssl(
        dir,
        &[
            "req",
            "-x509",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:prime256v1",
            "-nodes",
            "-keyout",
            &ca_key,
            "-out",
            &ca,
            "-days",
            "1",
            "-subj",
            &format!("/CN=orbit test {name} CA"),
            "-addext",
            "basicConstraints=critical,CA:TRUE",
            "-addext",
            "keyUsage=critical,keyCertSign,cRLSign",
        ],
    ) && openssl(
        dir,
        &[
            "req",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:prime256v1",
            "-nodes",
            "-keyout",
            &key,
            "-out",
            &csr,
            "-subj",
            "/CN=localhost",
        ],
    ) && openssl(
        dir,
        &[
            "x509",
            "-req",
            "-in",
            &csr,
            "-CA",
            &ca,
            "-CAkey",
            &ca_key,
            "-CAcreateserial",
            "-days",
            "1",
            "-out",
            &cert,
            "-extfile",
            &ext,
        ],
    );
    ok.then(|| dir.join(ca))
}

/// An HTTPS server on loopback presenting `name`'s certificate; answers 200 to anything.
async fn serve(dir: &Path, name: &str) -> u16 {
    let certs: Vec<CertificateDer<'static>> =
        CertificateDer::pem_file_iter(dir.join(format!("{name}.crt")))
            .unwrap()
            .map(Result::unwrap)
            .collect();
    let key = PrivateKeyDer::from_pem_file(dir.join(format!("{name}.key"))).unwrap();
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(certs, key)
    .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let Ok(mut tls) = acceptor.accept(socket).await else {
                    return;
                };
                let mut buf = [0u8; 1024];
                let _ = tls.read(&mut buf).await;
                let _ = tls
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                    )
                    .await;
                let _ = tls.shutdown().await;
            });
        }
    });
    port
}

fn client(bundle: Option<&Path>) -> reqwest::Client {
    let paths: Vec<(&str, String)> = bundle
        .map(|path| vec![("SSL_CERT_FILE", path.display().to_string())])
        .unwrap_or_default();
    // The same guard every tenant-supplied URL goes through, in allowlist mode.
    guard_client_builder(
        client_builder_with_ca_files(Duration::from_secs(5), &paths),
        OutboundPolicy::new(true, "localhost").allowlist_only(),
    )
    .build()
    .unwrap()
}

async fn fetch(client: &reqwest::Client, port: u16) -> Result<u16, String> {
    client
        .get(format!("https://localhost:{port}/api/v4/version"))
        .send()
        .await
        .map(|response| response.status().as_u16())
        .map_err(|error| format!("{} / {error:?}", describe_request_error(&error)))
}

#[tokio::test]
async fn private_ca_is_trusted_from_the_bundle_and_rotation_follows_the_file() {
    let dir = std::env::temp_dir().join(format!("orbit-ca-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    let (Some(old_ca), Some(new_ca)) = (issue(&dir, "old"), issue(&dir, "new")) else {
        // In CI the evidence must not be a silent skip.
        assert!(
            std::env::var_os("CI").is_none(),
            "the openssl command is needed to make test certificates"
        );
        eprintln!("skipped: the openssl command is not available to make test certificates");
        return;
    };
    let old_server = serve(&dir, "old").await;
    let new_server = serve(&dir, "new").await;

    // Trusted through the bundle.
    assert_eq!(fetch(&client(Some(&old_ca)), old_server).await, Ok(200));
    // No bundle: the public roots do not vouch for a private CA, and nothing falls back
    // to an unverified connection.
    let error = fetch(&client(None), old_server).await.unwrap_err();
    assert!(error.to_lowercase().contains("certificate"), "{error}");
    // A certificate from a CA the bundle does not hold is refused.
    let error = fetch(&client(Some(&old_ca)), new_server).await.unwrap_err();
    assert!(error.to_lowercase().contains("certificate"), "{error}");

    // Rotation: the bundle file holds both CAs while servers move over, then only the
    // new one. A client built before the file changed keeps what it read.
    let bundle = dir.join("bundle.crt");
    std::fs::copy(&old_ca, &bundle).unwrap();
    let before = client(Some(&bundle));
    let both = [
        std::fs::read(&old_ca).unwrap(),
        std::fs::read(&new_ca).unwrap(),
    ]
    .concat();
    std::fs::write(&bundle, both).unwrap();
    let during = client(Some(&bundle));
    assert_eq!(fetch(&during, old_server).await, Ok(200));
    assert_eq!(fetch(&during, new_server).await, Ok(200));
    assert!(fetch(&before, new_server).await.is_err());
    std::fs::copy(&new_ca, &bundle).unwrap();
    let after = client(Some(&bundle));
    assert_eq!(fetch(&after, new_server).await, Ok(200));
    assert!(fetch(&after, old_server).await.is_err());

    let _ = std::fs::remove_dir_all(&dir);
}

/// One certificate that cannot be read is left out; the others in the bundle count.
#[tokio::test]
async fn a_corrupt_certificate_does_not_hide_the_others() {
    let dir = std::env::temp_dir().join(format!("orbit-ca-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    let Some(ca) = issue(&dir, "good") else {
        assert!(
            std::env::var_os("CI").is_none(),
            "the openssl command is needed to make test certificates"
        );
        eprintln!("skipped: the openssl command is not available to make test certificates");
        return;
    };
    let port = serve(&dir, "good").await;
    let good = std::fs::read_to_string(&ca).unwrap();
    let bundle = dir.join("bundle.crt");
    for corrupt in ["AAAA", "not base64"] {
        let block = format!("-----BEGIN CERTIFICATE-----\n{corrupt}\n-----END CERTIFICATE-----\n");
        std::fs::write(&bundle, format!("{block}{good}{block}")).unwrap();
        assert_eq!(
            fetch(&client(Some(&bundle)), port).await,
            Ok(200),
            "{corrupt}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}
