//! A local identity provider for OIDC logins: a JWKS endpoint on loopback and tokens
//! signed with its key. The key pair is the throwaway test key of the
//! `orbit-security` JWT tests, not a secret.

use std::sync::Arc;

use orbit_security::{AuthConfig, AuthMode, JwtValidator, OidcConfig};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub(crate) const OIDC_ISSUER: &str = "https://idp.test";

const JWKS: &str = r#"{"keys":[{"kty":"RSA","kid":"test-key","use":"sig","alg":"RS256","n":"wZglssB_JLvkbi8PoIDwzrIGAcT2iSp3W-qZ0MdVKdmZ7vAl6xZqV7WLBwb9wLGpGPVXo0WqTmeRgWwKeQAQ9WG1VpD0_z5ZAkAWWO68wtz7BItVWTO7B5W-w9oyTIsDw8j6RfI_xxgGkaxvdN09UGVxhOiZWjVhm2ibhJzyV_mpk8PZgqvs3wXf5TwwoOndtkNlkaSh9fc48WUljG68dg1NMXcXa6dHHcpXSA4ru5saqaMWHFvA26tgp_6ClyXUG7yMibXE-pD0QfD66h_mJWmdi57KL6DCp6IF8GXsO0LQ5m1TwOpbD5O6_ohDGUo9h3e3a9zdutgSBzlEyqwhGw","e":"AQAB"}]}"#;

const SIGNING_KEY: &str = r#"-----BEGIN PRIVATE KEY-----
MIIEvAIBADANBgkqhkiG9w0BAQEFAASCBKYwggSiAgEAAoIBAQDBmCWywH8ku+Ru
Lw+ggPDOsgYBxPaJKndb6pnQx1Up2Znu8CXrFmpXtYsHBv3AsakY9VejRapOZ5GB
bAp5ABD1YbVWkPT/PlkCQBZY7rzC3PsEi1VZM7sHlb7D2jJMiwPDyPpF8j/HGAaR
rG903T1QZXGE6JlaNWGbaJuEnPJX+amTw9mCq+zfBd/lPDCg6d22Q2WRpKH19zjx
ZSWMbrx2DU0xdxdrp0cdyldIDiu7mxqpoxYcW8Dbq2Cn/oKXJdQbvIyJtcT6kPRB
8PrqH+YlaZ2LnsovoMKnogXwZew7QtDmbVPA6lsPk7r+iEMZSj2Hd7dr3N262BIH
OUTKrCEbAgMBAAECggEAAVm3hZrcfYacA31rjVHo8XWCH41er4/uxjg0O3sbJ9AU
nVCVNcxxuyE754rPxqzWl6MlKdvot2RMj7ZlD6QFpO3kucZdbHxkWuTUjb6YmClk
zOAl8m8vHPtD7zzR61ZwP8jin2NJuPCndxOuBrGBEH2squHZKVfEUbULRK5i7bnV
Lh1sJZP1yUc2s2W0ljAufbTx7TDesF38LXNkjiQIwoghkKbqLuFxx9kpyLnzUwdF
X5L4c9vyibQ8xTpKWxM5dd8ict9Kn8VUJM5C73kwfYjbYmy5wFKeHYc8abtg1sem
tO0SebJwxE+7uWjNTJAoVgsxo4vjpomDa1DL2Q3qNQKBgQDpreLMo2EDPvWCIIIq
8S9xMPXjU6JqFKy+v57wdhPt+HObNjyTSKSYItQvy3gCK9RlyETua9ZNu78PyOMm
/830Mpgb6ZB7RWvB+DZrh8iGZIPgENBAQUnBk5DUNgHx6T3CuS5Hel2sxpSPTt6M
w5QZ9+Pk2anp+QXsgbwH1eAE5wKBgQDUFhKN8f3mOa7BqT9N44/b7I9S8SBuQEuS
furh0c0wiro2cUzmnplpeSxN0Cu9T/q+3CKwmr0JrAqpdbR2i4n43nMfhPIlXjCJ
eZDk1bf9QoXYA5CQQBNgMRUNuKQOBHgjCf+jyJprmdGzHoXB48gdSdghTI9seNbu
Rf+eqVWHrQKBgBDO6yNhFRdQrgQgJnzEQG9Z4DXrzCDpP8uwqNQPCjvxxQ8DBbRq
Yzx2NOEDN6ygTnTLxPmJVC7fNE0EXCJv//ZytTI8yKG1Spz3J6Lwb2ILVNkHHJOi
npWH8cDx6Y3nAwRAoa2OhbJpzkHIoIVrg/miNQg/B9PGj8CFTGsb3TM9AoGARKXk
WZezpDqVi0/aEr8OyJPYjHNKGQWssH1uT6vWK9krjwW7a4Z4h8BWC9XO4pcpxW+B
twJPH/tU9CcKQ7jE7w4p21DwBBJpyYXU1Y0r4ckPg60btOVYoDEi7G8Qgw0FSeop
mf0LprqCOuUtTGYLVxeY4qZiYiz2/OchZ1zON30CgYBeHr1aZsYBrUd+Z+yyaiob
//SSH+u0Pd3XNIN/BG8Yw7iL6pNYGSg0rNfMyd3DPv6NIV+6HG8Y1XuUM6wAvsOX
WS9k6Wf6/M0mbsQAfczPYGX0+Ofd1LGL0tl6fNlMOAG0kkzkidGuF/LbTqr6p/1J
4TLveODGZiUyrNOJsKm43Q==
-----END PRIVATE KEY-----"#;

/// Switches `app` to OIDC sign-in against a local JWKS endpoint, with `config`
/// adjusting the defaults (issuer [`OIDC_ISSUER`], audience `orbit`, no mappings).
pub(crate) async fn use_oidc(app: &mut super::TestApp, config: impl FnOnce(&mut OidcConfig)) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let jwks_url = format!("http://{}/jwks", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut buffer = [0u8; 2048];
            let _ = socket.read(&mut buffer).await;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                JWKS.len(),
                JWKS
            );
            let _ = socket.write_all(response.as_bytes()).await;
        }
    });
    let mut oidc = OidcConfig {
        issuer: OIDC_ISSUER.into(),
        audience: "orbit".into(),
        jwks_url,
        client_id: "orbit".into(),
        client_secret: None,
        redirect_uri: "http://localhost/cb".into(),
        scopes: vec![],
        auto_provision: false,
        default_role: orbit_domain::UserRole::Viewer,
        role_claim: "groups".into(),
        email_claim: "email".into(),
        group_roles: vec![],
        team_groups: vec![],
        auto_create_teams: false,
        require_mapped_group: false,
        sync_roles: false,
        require_verified_email: false,
        clock_skew_seconds: 5,
    };
    config(&mut oidc);
    app.state.jwt = Some(Arc::new(JwtValidator::new(&oidc).unwrap()));
    app.state.auth = Arc::new(AuthConfig {
        mode: AuthMode::Oidc,
        dev: app.state.auth.dev.clone(),
        oidc: Some(oidc),
        allow_api_tokens: true,
    });
    app.state.dev_identity = None;
    // The router keeps its own clone of the state, so rebuild it.
    app.router = orbit_api::build_router(app.state.clone());
}

/// A token from the local identity provider for `subject` with these `groups`.
pub(crate) fn oidc_token(subject: &str, groups: &[&str]) -> String {
    use jsonwebtoken::{encode, Algorithm, EncodingKey, Header};
    let claims = serde_json::json!({
        "sub": subject,
        "iss": OIDC_ISSUER,
        "aud": "orbit",
        "exp": chrono::Utc::now().timestamp() + 300,
        "email": format!("{subject}@test.local"),
        "groups": groups,
    });
    let mut header = Header::new(Algorithm::RS256);
    header.kid = Some("test-key".into());
    encode(
        &header,
        &claims,
        &EncodingKey::from_rsa_pem(SIGNING_KEY.as_bytes()).unwrap(),
    )
    .unwrap()
}
