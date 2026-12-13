//! Default execution-plane image references for worker profiles.
//!
//! Profiles reference a concrete image (`repository:tag`). When the UI leaves the
//! repository empty we fill in the images CI publishes so a profile only needs a
//! harness kind, and the chart can point the API at its own registry with
//! `ORBIT_IMAGE_PREFIX` / `ORBIT_IMAGE_TAG`.

use orbit_domain::HarnessKind;

/// Registry/repository prefix. Defaults to the images CI publishes; set
/// `ORBIT_IMAGE_PREFIX` to point at your own mirror.
pub fn image_prefix() -> String {
    std::env::var("ORBIT_IMAGE_PREFIX")
        .ok()
        .map(|value| value.trim().trim_end_matches('/').to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "ghcr.io/opsifyhq/orbit".into())
}

/// Tag used for generated profile defaults. Empty/unset falls back to this release's
/// version, never to `latest`: a tag that moves would let a worker run another release
/// than the API, and a disconnected site never holds it (#706).
pub fn image_tag() -> String {
    std::env::var("ORBIT_IMAGE_TAG")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(release_tag)
}

/// The tag CI publishes for this build: the workspace version.
pub fn release_tag() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

pub fn default_image(harness: HarnessKind) -> String {
    let name = match harness {
        HarnessKind::Pi => "orbit-worker-pi",
        HarnessKind::OpenCode => "orbit-worker-opencode",
        HarnessKind::ClaudeCode => "orbit-worker-claude",
        _ => "orbit-worker",
    };
    format!("{}/{name}", image_prefix())
}

#[cfg(test)]
mod tests {
    /// #706: the fallback is the release this API was built as, never a tag that moves.
    #[test]
    fn the_fallback_tag_is_this_release() {
        let tag = super::release_tag();
        assert_ne!(tag, "latest");
        assert_eq!(tag, env!("CARGO_PKG_VERSION"));
        assert!(tag.split('.').count() >= 3, "{tag}");
    }
}
