# Verify namespace-only mirror inputs

Use the approved chart archive and the separately authenticated checksum list.
Verify the bundle platform and checksums before import. Keep source and
destination records private. The import operation checks the platform manifest
returned by the destination and emits site image values.

| Artifact | Namespace profile evidence | Boundary |
|---|---|---|
| API, web | Rendered container references | MCP reuses the API image |
| PostgreSQL and NATS | Full image references including digest | Absent for external services |
| Fixed Pi worker and init | Same worker digest on both containers | Supply the matching token separately |
| Other fixed harnesses | Require an explicit bundle entry and digest | The baseline bundle excludes OpenCode and the plain worker |
| Launcher and tools | Absent from a namespace-only release | Retain normal admission verification for a launcher installation |
| Runtime profiles | No seeded profile or launcher | Cannot qualify generated Jobs by checking fixed workers |
| Extra hooks or bootstrap | Unexpected resource kinds fail namespace verification | Inventory new artifacts before extending the accepted set |

Pass the same ordered values files to verification and deployment. Use the
namespace overlay last. Never pass inline credentials.

```sh
node scripts/offline-bundle.mjs verify "$BUNDLE" --registry "$REGISTRY" \\
  --namespace-only --values "$SITE_VALUES" --values "$IMAGE_VALUES" \\
  --values "$NAMESPACE_VALUES"
```

This checks rendered image identities against the bundle. Without the explicit
flag the verifier still requires launcher admission. An image outside the allowed
prefix, including a sibling path, must fail with digest enforcement. Prefixes
must include a trailing slash. Do not treat this check as generic YAML admission
or as proof that an image is runnable.

After rollout inspect only the release's pods. Compare each spec image to its
approved repository and digest, including init containers. For a platform-specific
manifest require a matching digest in the runtime image ID. For an index, obtain
the selected platform manifest from the authenticated registry record first.
If the runtime exposes only a config hash, the digest is unverified until the
registry owner provides its mapping. Never accept a tag as proof.

Check an authorized synthetic missing digest and then the known-good digest.
Record the pull status without copying events. A pod-level failure cannot
distinguish cache hits, registry authorization, node trust or fallback. Have the
registry owner independently confirm cold-cache pulls and credential revocation.
No node or cluster-wide access is needed by the chart operator.
