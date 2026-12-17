# Release checks

Set releaseTest.enabled to true at installation. Run
`helm test RELEASE -n NAMESPACE --timeout 90s` twice, then repeat after upgrades.
The operator needs namespaced pod creation, read, watch and deletion.
The check itself receives no Kubernetes token or ORBIT credential. It uses
the existing web image and pull references, so mirroring and digest selection
are identical to web. No external test image or inference call is required.

The hook resolves the web and API Services, checks HTML and requires database
and event bus health via /readyz. It makes no writes to the application.
Allow DNS and those two Services under local policy. The pod deadline is 60 s.
Success and failure both request deletion. If Helm was interrupted, confirm
release ownership before removing an orphan. Check DNS, image pull, scheduling
and dependency conditions before retrying. Disabled tests provide no evidence.

For an opt-in fixed mock worker test, use scripts/helm/lifecycle.py with
the repeat case in a disposable namespace-scoped release. It verifies
exact output, upgrades, hook cleanup and reinstall. scripts/helm/hook_failure.py
uses the same arguments to stop only the disposable web Deployment, require
failure and check repair. Neither script is for a live production release.
A hook pass does not verify worker authorization or an external integration.
