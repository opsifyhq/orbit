//! Image checks against a registry. No setting or capability uses them yet
//! (docs/architecture/runtime-contract.md, "Not connected yet").
//!
//! Rules a caller must keep:
//! - Only a configured HTTPS origin and repository may give manifest data. Reads are bounded,
//!   follow no redirects and discover nothing. Of the blobs only the image configuration is
//!   read, never a layer, and its bytes are not returned.
//! - Bind the runtime repository to the registry repository explicitly, with any mirror.
//!   Accept only a runtime digest that names exactly that repository.
//! - An index needs one platform match. A single manifest has no verified platform until its
//!   image configuration is checked. What is missing or unreadable stays unverified.
//! - An opaque runtime image ID proves nothing about a manifest. Compare known manifest
//!   digests with a trusted baseline for the same repository and platform. Do not derive a
//!   version order or permission to deploy from it.
use orbit_contracts::image_policy::digest;
use orbit_security::{
    check_outbound_url, client_builder_with_custom_ca, guard_client_builder, OutboundPolicy,
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::time::Duration;

pub struct Registry<'a> {
    pub origin: &'a str,
    pub repository: &'a str,
    pub basic: Option<(&'a str, &'a str)>,
    pub policy: OutboundPolicy,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    Invalid,
    Inaccessible,
    Missing,
    Unverified,
}
#[derive(Debug)]
pub struct Resolution {
    pub reference: String,
    pub digest: String,
    pub platform_digest: Option<String>,
}
const ACCEPT:&str="application/vnd.oci.image.index.v1+json, application/vnd.oci.image.manifest.v1+json, application/vnd.docker.distribution.manifest.list.v2+json, application/vnd.docker.distribution.manifest.v2+json";
fn path(repository: &str, reference: &str) -> Result<String, Failure> {
    if repository.is_empty()
        || repository.len() > 255
        || repository.split('/').any(|p| {
            p.is_empty()
                || !p.as_bytes()[0].is_ascii_alphanumeric()
                || !p
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))
        })
    {
        return Err(Failure::Invalid);
    }
    if !digest(reference)
        && (reference.is_empty()
            || reference.len() > 128
            || reference.starts_with(['.', '-'])
            || !reference
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)))
    {
        return Err(Failure::Invalid);
    }
    Ok(format!("/v2/{repository}/manifests/{reference}"))
}
fn platform_digest(
    v: &Value,
    os: &str,
    arch: &str,
    variant: Option<&str>,
) -> Result<Option<String>, Failure> {
    if v["schemaVersion"] != 2 {
        return Err(Failure::Unverified);
    }
    match v["mediaType"].as_str() {
        Some(
            "application/vnd.oci.image.manifest.v1+json"
            | "application/vnd.docker.distribution.manifest.v2+json",
        ) if v["config"]["digest"].as_str().is_some_and(digest) && v["layers"].is_array() => {
            Ok(None)
        }
        Some(
            "application/vnd.oci.image.index.v1+json"
            | "application/vnd.docker.distribution.manifest.list.v2+json",
        ) => {
            let mut matches = v["manifests"]
                .as_array()
                .ok_or(Failure::Unverified)?
                .iter()
                .filter(|item| {
                    let p = &item["platform"];
                    p["os"] == os
                        && p["architecture"] == arch
                        && variant.is_none_or(|x| p["variant"] == x)
                });
            let selected = matches
                .next()
                .and_then(|item| item["digest"].as_str())
                .filter(|s| digest(s))
                .ok_or(Failure::Unverified)?;
            if matches.next().is_some() {
                return Err(Failure::Unverified);
            }
            Ok(Some(selected.to_string()))
        }
        _ => Err(Failure::Unverified),
    }
}
impl Registry<'_> {
    pub async fn resolve(
        &self,
        reference: &str,
        os: &str,
        arch: &str,
        variant: Option<&str>,
    ) -> Result<Resolution, Failure> {
        let (hash, v) = self.read(reference, false).await?;
        Ok(Resolution {
            reference: reference.to_owned(),
            digest: hash,
            platform_digest: platform_digest(&v, os, arch, variant)?,
        })
    }

    /// The caller authorizes this exact repository mapping and platform.
    /// Do not use the mutable desired tag to infer running content.
    pub async fn verify_runtime(
        &self,
        repository: &str,
        row: &orbit_contracts::operations::inventory::Container,
        os: &str,
        arch: &str,
        variant: Option<&str>,
    ) -> Result<String, Failure> {
        let id = orbit_contracts::image_policy::runtime_manifest(
            repository,
            &row.image,
            row.image_id.as_deref().ok_or(Failure::Unverified)?,
        )
        .ok_or(Failure::Unverified)?;
        let (mut hash, mut manifest) = self.read(id, false).await?;
        if let Some(child) = platform_digest(&manifest, os, arch, variant)? {
            (hash, manifest) = self.read(&child, false).await?;
            if platform_digest(&manifest, os, arch, variant)?.is_some() {
                return Err(Failure::Unverified);
            }
        }
        let config = &manifest["config"];
        if !matches!(
            config["mediaType"].as_str(),
            Some(
                "application/vnd.oci.image.config.v1+json"
                    | "application/vnd.docker.container.image.v1+json"
            )
        ) {
            return Err(Failure::Unverified);
        }
        let config_id = config["digest"]
            .as_str()
            .filter(|s| digest(s))
            .ok_or(Failure::Unverified)?;
        let (_, config) = self.read(config_id, true).await?;
        verify_platform(&config, os, arch, variant)?;
        Ok(hash)
    }

    async fn read(&self, reference: &str, config: bool) -> Result<(String, Value), Failure> {
        let mut url = reqwest::Url::parse(self.origin).map_err(|_| Failure::Invalid)?;
        if url.scheme() != "https"
            || url.path() != "/"
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(Failure::Invalid);
        }
        let manifest_path = path(self.repository, reference)?;
        if config {
            if !digest(reference) {
                return Err(Failure::Invalid);
            }
            url.set_path(&format!("/v2/{}/blobs/{reference}", self.repository));
        } else {
            url.set_path(&manifest_path)
        }
        check_outbound_url(url.as_str(), &self.policy)
            .await
            .map_err(|_| Failure::Inaccessible)?;
        let client = guard_client_builder(
            client_builder_with_custom_ca(Duration::from_secs(8)),
            self.policy.clone(),
        )
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| Failure::Inaccessible)?;
        let mut request = client.get(url).header(
            "Accept",
            if config {
                "application/octet-stream"
            } else {
                ACCEPT
            },
        );
        if let Some((name, password)) = self.basic {
            request = request.basic_auth(name, Some(password))
        }
        let mut response = request.send().await.map_err(|_| Failure::Inaccessible)?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Err(Failure::Missing);
        }
        if response.status() != reqwest::StatusCode::OK {
            return Err(Failure::Inaccessible);
        }
        let expected = response
            .headers()
            .get("docker-content-digest")
            .map(|v| v.as_bytes().to_vec());
        let mut bytes = vec![];
        while let Some(c) = response.chunk().await.map_err(|_| Failure::Inaccessible)? {
            if bytes.len() + c.len() > 1024 * 1024 {
                return Err(Failure::Unverified);
            }
            bytes.extend_from_slice(&c)
        }
        let hash = format!("sha256:{}", hex::encode(Sha256::digest(&bytes)));
        if (digest(reference) && reference != hash)
            || expected.is_some_and(|h| h != hash.as_bytes())
        {
            return Err(Failure::Unverified);
        }
        let v: Value = serde_json::from_slice(&bytes).map_err(|_| Failure::Unverified)?;
        Ok((hash, v))
    }
}
fn verify_platform(
    config: &Value,
    os: &str,
    arch: &str,
    variant: Option<&str>,
) -> Result<(), Failure> {
    if os.is_empty()
        || arch.is_empty()
        || config["os"] != os
        || config["architecture"] != arch
        || variant.is_some_and(|v| v.is_empty() || config["variant"] != v)
    {
        return Err(Failure::Unverified);
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn require_exact_platform_and_safe_paths() {
        for pair in [
            ("../other", "tag"),
            ("app", "../x"),
            ("app", "tag?x"),
            ("app", "sha256:bad"),
        ] {
            assert!(path(pair.0, pair.1).is_err())
        }
        let d = format!("sha256:{}", "f".repeat(64));
        let mut v = serde_json::json!({"schemaVersion":2,"mediaType":"application/vnd.oci.image.index.v1+json","manifests":[{"platform":{"os":"linux","architecture":"arm64","variant":"v8"},"digest":d},{"platform":{"os":"linux","architecture":"amd64"},"digest":d}]});
        assert_eq!(
            platform_digest(&v, "linux", "arm64", Some("v8")).unwrap(),
            Some(d)
        );
        assert!(platform_digest(&v, "linux", "arm64", Some("v7")).is_err());
        v["manifests"][1]["platform"]["architecture"] = "arm64".into();
        assert!(platform_digest(&v, "linux", "arm64", None).is_err());
    }
    #[test]
    fn config_must_confirm_platform() {
        let config = serde_json::json!({"os":"linux","architecture":"arm64","variant":"v8"});
        assert!(verify_platform(&config, "linux", "arm64", Some("v8")).is_ok());
        assert!(verify_platform(&config, "linux", "amd64", None).is_err());
        assert!(verify_platform(&config, "linux", "arm64", Some("v7")).is_err());
        assert!(verify_platform(&Value::Null, "linux", "arm64", None).is_err());
    }

    #[tokio::test]
    #[ignore = "requires an authorized inventory row and a TLS registry with two approved test tags"]
    async fn live_inventory_manifest() {
        use orbit_contracts::image_policy::{Baseline, Drift};
        let get = |key| std::env::var(key).unwrap();
        let (origin, repo, user, pass) = (
            get("ORBIT_TEST_REGISTRY"),
            get("ORBIT_TEST_REPOSITORY"),
            get("ORBIT_TEST_USER"),
            get("ORBIT_TEST_PASSWORD"),
        );
        let registry = Registry {
            origin: &origin,
            repository: &repo,
            basic: Some((&user, &pass)),
            policy: OutboundPolicy::new(true, "127.0.0.1").allowlist_only(),
        };
        let runtime_repo = get("ORBIT_TEST_RUNTIME_REPOSITORY");
        let row = serde_json::from_str(&get("ORBIT_TEST_INVENTORY_ROW")).unwrap();
        let os = get("ORBIT_TEST_OS");
        let arch = get("ORBIT_TEST_ARCH");
        let digest = registry
            .verify_runtime(&runtime_repo, &row, &os, &arch, None)
            .await
            .unwrap();
        assert!(registry
            .verify_runtime(&runtime_repo, &row, &os, "other", None)
            .await
            .is_err());
        let approved = registry.resolve("v1", &os, &arch, None).await.unwrap();
        let next = registry.resolve("v2", &os, &arch, None).await.unwrap();
        let mut baseline = Baseline {
            approved: approved.platform_digest.unwrap_or(approved.digest),
            superseded: Default::default(),
        };
        let observed = [Some(digest.as_str())];
        assert_eq!(baseline.classify(&observed, true), Drift::Compliant);
        baseline.superseded.insert(baseline.approved);
        baseline.approved = next.platform_digest.unwrap_or(next.digest);
        assert_eq!(baseline.classify(&observed, true), Drift::Outdated);
        assert_eq!(baseline.classify(&observed, false), Drift::Unknown);
    }
    #[tokio::test]
    #[ignore = "requires approved TLS fixture and read-only credentials"]
    async fn live_registry() {
        let get = |key| std::env::var(key).unwrap();
        let (origin, repo, user, pass) = (
            get("ORBIT_TEST_REGISTRY"),
            get("ORBIT_TEST_REPOSITORY"),
            get("ORBIT_TEST_USER"),
            get("ORBIT_TEST_PASSWORD"),
        );
        let mut reg = Registry {
            origin: &origin,
            repository: &repo,
            basic: Some((&user, &pass)),
            policy: OutboundPolicy::new(true, "127.0.0.1").allowlist_only(),
        };
        let a = reg.resolve("v1", "linux", "arm64", None).await.unwrap();
        let b = reg.resolve("v2", "linux", "arm64", None).await.unwrap();
        assert_ne!(a.digest, b.digest);
        assert_eq!(
            reg.resolve(&a.digest, "linux", "arm64", None)
                .await
                .unwrap()
                .digest,
            a.digest
        );
        assert!(matches!(
            reg.resolve("absent-fixture", "linux", "arm64", None).await,
            Err(Failure::Missing)
        ));
        reg.basic = None;
        assert!(matches!(
            reg.resolve("v1", "linux", "arm64", None).await,
            Err(Failure::Inaccessible)
        ));
    }
}
