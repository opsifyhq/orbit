# Rotate a private trust bundle

Use a dedicated Secret containing only public PEM authorities in the release
namespace. Set caCertificates.enabled, secretName and key. Each chart consumer
projects only the selected entry. Do not mount issuer keys, server keys, the
platform Secret or the ingress TLS Secret. Keep hostname verification enabled.

| Client | Trust path and refresh |
|---|---|
| API and worker broker HTTP | ORBIT adds PEM roots to built-in roots when building clients. Restart consumers |
| Git in a worker | GIT_SSL_CAINFO points to the mounted file. Test a new Git process against the actual remote |
| Web server and Node harnesses | NODE_EXTRA_CA_CERTS at process start. Browser trust is separate |
| MCP and other HTTP clients | SSL_CERT_FILE is provided. Confirm library support. Some clients replace system trust |
| OpenCode, Pi and model requests | Check each harness and internal inference route independently. A successful Git request does not verify inference |
| PostgreSQL and NATS | Configure and test the driver's TLS options separately. Require server name checks where supported |
| Launcher | Receives public bundle references through the launch request for new workers. Its Kubernetes API trust comes from its own service account |
| Registry, browser, ingress | Managed by their respective runtime, client and ingress owners. Pod mounts cannot change those stores |

1. Capture current bundle identity and a known-good reference. Check validity,
   SANs, chain order and PEM parsing privately. Retain the old issuer until all
   clients have rolled.
2. Stage old and new roots together. Change a non-sensitive pod annotation such
   as podAnnotations.orbit.io/trust-revision in the site values. Apply the same
   release in the existing namespace and wait for every consuming deployment.
   A Secret update alone does not refresh subPath mounts. Drain long-lived Jobs
   and create fresh ones only where launch authority is separately approved.
3. Check both endpoints over fresh connections, including actual Git access.
   Rotate server leaves and intermediates. Confirm a hostname mismatch is refused.
4. Remove the old authority, bump the revision again and verify the new chain
   succeeds while the old private issuer fails. If an invalid bundle blocks
   traffic, restore the last good bundle and roll readers again. Do not disable
   certificate checks or depend on a public fallback.

For an isolated namespace run scripts/helm/trust.py with the repeat lifecycle
arguments, Python 3.10+ and OpenSSL 3+. It creates synthetic TLS servers in a
separate pod using Node from the release web image. Only the server receives
the temporary leaf keys. The fixed worker uses Git and curl to check old,
overlapping and new trust, including wrong-host refusal. The local authorities
and server Secret are removed on exit. This does not check the broker, registry
or third-party provider paths.
