{{/*
ORBIT Helm helpers.
*/}}

{{- define "orbit.name" -}}
{{- default .Chart.Name .Values.nameOverride | trunc 63 | trimSuffix "-" -}}
{{- end -}}

{{- define "orbit.fullname" -}}
{{- if .Values.fullnameOverride -}}
{{- .Values.fullnameOverride | trunc 63 | trimSuffix "-" -}}
{{- else -}}
{{- $name := default .Chart.Name .Values.nameOverride -}}
{{- if contains $name .Release.Name -}}
{{- .Release.Name | trunc 63 | trimSuffix "-" -}}
{{- else -}}
{{- printf "%s-%s" .Release.Name $name | trunc 63 | trimSuffix "-" -}}
{{- end -}}
{{- end -}}
{{- end -}}

{{- define "orbit.chart" -}}
{{- printf "%s-%s" .Chart.Name .Chart.Version | replace "+" "_" | trunc 63 | trimSuffix "-" -}}
{{- end -}}

{{- define "orbit.labels" -}}
helm.sh/chart: {{ include "orbit.chart" . }}
app.kubernetes.io/name: {{ include "orbit.name" . }}
app.kubernetes.io/instance: {{ .Release.Name }}
app.kubernetes.io/version: {{ .Chart.AppVersion | quote }}
app.kubernetes.io/managed-by: {{ .Release.Service }}
app.kubernetes.io/part-of: orbit
{{- end -}}

{{- define "orbit.selectorLabels" -}}
app.kubernetes.io/name: {{ include "orbit.name" . }}
app.kubernetes.io/instance: {{ .Release.Name }}
{{- end -}}

{{- define "orbit.componentLabels" -}}
{{ include "orbit.selectorLabels" . }}
app.kubernetes.io/component: {{ .component }}
{{- end -}}

{{- define "orbit.serviceAccountName" -}}
{{- if .Values.serviceAccount.create -}}
{{- default (printf "%s" (include "orbit.fullname" .)) .Values.serviceAccount.name -}}
{{- else -}}
{{- default "default" .Values.serviceAccount.name -}}
{{- end -}}
{{- end -}}

{{- define "orbit.secretName" -}}
{{- default (printf "%s-secrets" (include "orbit.fullname" .)) .Values.secrets.existingSecret -}}
{{- end -}}

{{- define "orbit.databaseUrl" -}}
{{- if .Values.secrets.databaseUrl -}}
{{- .Values.secrets.databaseUrl -}}
{{- else if and .Values.externalDatabase.enabled (not .Values.externalDatabase.existingSecret) -}}
{{- required "externalDatabase.url is required when externalDatabase.enabled=true and externalDatabase.existingSecret is empty" .Values.externalDatabase.url -}}
{{- else -}}
{{- $pg := .Values.postgresql -}}
{{- printf "postgres://%s:%s@%s-postgresql:5432/%s?sslmode=disable" ($pg.user | urlquery | replace "+" "%20") ($pg.password | urlquery | replace "+" "%20") (include "orbit.fullname" .) ($pg.database | urlquery | replace "+" "%20") -}}
{{- end -}}
{{- end -}}

{{- define "orbit.natsUrl" -}}
{{- if .Values.externalNats.enabled -}}
{{- required "externalNats.url is required when externalNats.enabled=true" .Values.externalNats.url -}}
{{- else -}}
{{- printf "nats://%s-nats:4222" (include "orbit.fullname" .) -}}
{{- end -}}
{{- end -}}

{{/*
Image reference. The tag defaults to the chart appVersion so a released chart always
pulls the images built for that release. Override per component with `<component>.tag`.
A digest (`<component>.digest`, `sha256:` and 64 hex digits) pins the image to its
content: the reference becomes `<registry>/<image>:<tag>@<digest>` (#706). With
`images.requireDigest` an image without one refuses to render.
Call with: dict "root" $ "image" .Values.api.image "registry" .Values.imageRegistry "tag" .Values.api.tag "digest" .Values.api.digest
*/}}
{{- define "orbit.requireMirror" -}}
{{- if .root.Values.images.requireDigest -}}
{{- $allowed := false -}}
{{- range .root.Values.images.allowedPrefixes -}}
{{- if and (hasSuffix "/" .) (hasPrefix . $.reference) -}}
{{- $allowed = true -}}
{{- end -}}
{{- end -}}
{{- if not $allowed -}}
{{- fail "images.requireDigest requires each rendered image to match images.allowedPrefixes. Use the approved registry path with a trailing slash" -}}
{{- end -}}
{{- end -}}
{{- end -}}

{{- define "orbit.image" -}}
{{- $registry := trimSuffix "/" .registry -}}
{{- $tag := .tag -}}
{{- if not $tag -}}
{{- $tag = .root.Chart.AppVersion -}}
{{- end -}}
{{- $digest := .digest | default "" | trim -}}
{{- if and $digest (not (regexMatch "^sha256:[a-f0-9]{64}$" $digest)) -}}
{{- fail (printf "the digest of %s is %q: expected sha256: and 64 lowercase hex digits" .image $digest) -}}
{{- end -}}
{{- if and (not $digest) .root.Values.images.requireDigest -}}
{{- fail (printf "images.requireDigest is set and %s has no digest: set its digest from the bundle" .image) -}}
{{- end -}}
{{- $reference := ternary (printf "%s/%s:%s" $registry .image $tag) (printf "%s:%s" .image $tag) (ne $registry "") -}}
{{- include "orbit.requireMirror" (dict "root" .root "reference" $reference) -}}
{{- if $digest -}}
{{- printf "%s@%s" $reference $digest -}}
{{- else -}}
{{- $reference -}}
{{- end -}}
{{- end -}}

{{/*
A third-party image given as one full reference (PostgreSQL, NATS). With
`images.requireDigest` it must carry its digest.
Call with: dict "root" $ "name" "postgresql.image" "image" .Values.postgresql.image
*/}}
{{- define "orbit.fullImage" -}}
{{- if and .root.Values.images.requireDigest (not (regexMatch "@sha256:[a-f0-9]{64}$" .image)) -}}
{{- fail (printf "images.requireDigest is set and %s (%s) has no @sha256: digest" .name .image) -}}
{{- end -}}
{{- include "orbit.requireMirror" (dict "root" .root "reference" .image) -}}
{{- .image -}}
{{- end -}}

{{- define "orbit.apiHost" -}}
{{- printf "%s-api" (include "orbit.fullname" .) -}}
{{- end -}}

{{- define "orbit.webHost" -}}
{{- printf "%s-web" (include "orbit.fullname" .) -}}
{{- end -}}

{{/*
Tag used for generated worker-profile image defaults. Mirrors the API image tag so a
profile seeded at startup references the same release the chart deployed.
*/}}
{{- define "orbit.imageTag" -}}
{{- if .Values.worker.tag -}}
{{- .Values.worker.tag -}}
{{- else if .Values.api.tag -}}
{{- .Values.api.tag -}}
{{- else -}}
{{- .Chart.AppVersion -}}
{{- end -}}
{{- end -}}

{{/*
Registry credentials for pods created by the launcher. Falls back to the first
imagePullSecrets entry so a private registry works without configuring it twice.
*/}}
{{- define "orbit.launcherImagePullSecret" -}}
{{- if .Values.launcher.imagePullSecret -}}
{{- .Values.launcher.imagePullSecret -}}
{{- else if .Values.imagePullSecrets -}}
{{- (index .Values.imagePullSecrets 0).name -}}
{{- end -}}
{{- end -}}

{{/*
Launcher bearer token shared by orbit-api and orbit-launcher.

Precedence: explicit launcher.token > value already stored in the release Secret >
newly generated. The lookup keeps the token stable across upgrades (and lets the
launcher restart keep authenticating) without requiring the operator to handle it.

GitOps caveat: `helm template`/rendering has no cluster access, so the generated value
differs per render. Set `launcher.token` explicitly (or put `launcher-token` in
`secrets.existingSecret`) when the rendered output is committed or diffed.
*/}}
{{- define "orbit.launcherToken" -}}
{{- if .Values.launcher.token -}}
{{- .Values.launcher.token -}}
{{- else -}}
{{- $secret := lookup "v1" "Secret" .Release.Namespace (include "orbit.secretName" .) -}}
{{- if and $secret $secret.data (index $secret.data "launcher-token") -}}
{{- index $secret.data "launcher-token" | b64dec -}}
{{- else -}}
{{- /* secret.yaml is rendered once per checksum/config as well: one render, one token. */ -}}
{{- if not (hasKey .Values "generatedLauncherToken") -}}
{{- $_ := set .Values "generatedLauncherToken" (randAlphaNum 48) -}}
{{- end -}}
{{- .Values.generatedLauncherToken -}}
{{- end -}}
{{- end -}}
{{- end -}}

{{/*
Production guardrails. Included from templates/validate.yaml so it runs on every render.
*/}}
{{- /* The outbound policy for the API, the workers and the launcher, which hands it on (#707). */ -}}
{{- define "orbit.outboundEnv" -}}
- name: ORBIT_OUTBOUND_MODE
  value: {{ .Values.outbound.mode | quote }}
- name: ORBIT_OUTBOUND_ALLOW_PRIVATE
  value: {{ .Values.outbound.allowPrivate | quote }}
- name: ORBIT_OUTBOUND_ALLOWED_HOSTS
  value: {{ .Values.outbound.allowedHosts | quote }}
{{- end -}}

{{- /* DNS egress: to the peers in networkPolicy.dns.to, or anywhere when that is empty. */ -}}
{{- define "orbit.dnsEgress" -}}
{{- if .Values.networkPolicy.dns.to -}}
- to:
    {{- toYaml .Values.networkPolicy.dns.to | nindent 4 }}
  ports:
{{- else -}}
- ports:
{{- end }}
    - protocol: UDP
      port: 53
    - protocol: TCP
      port: 53
{{- end -}}

{{- define "orbit.validate" -}}
{{- $v := .Values -}}
{{- $db := $v.externalDatabase -}}
{{- /* A Service name has at most 63 characters. Only the Services that render count. */ -}}
{{- $suffixes := list "api" "web" -}}
{{- if $v.nats.enabled -}}{{- $suffixes = append $suffixes "nats" -}}{{- end -}}
{{- if $v.mcp.enabled -}}{{- $suffixes = append $suffixes "mcp" -}}{{- end -}}
{{- if $v.launcher.enabled -}}{{- $suffixes = append $suffixes "launcher" -}}{{- end -}}
{{- if $v.postgresql.enabled -}}{{- $suffixes = append $suffixes "postgresql" -}}{{- end -}}
{{- range $suffix := $suffixes -}}
{{- $service := printf "%s-%s" (include "orbit.fullname" $) $suffix -}}
{{- if gt (len $service) 63 -}}
{{- fail (printf "the Service name %s has %d characters and Kubernetes allows 63: use a shorter release name or set a shorter fullnameOverride" $service (len $service)) -}}
{{- end -}}
{{- end -}}
{{- if not (has $v.auth.mode (list "dev" "oidc")) -}}
{{- fail "auth.mode must be dev or oidc" -}}
{{- end -}}
{{- if eq $v.secrets.create (not (empty $v.secrets.existingSecret)) -}}
{{- fail "secrets.create must be false with secrets.existingSecret, or true without it" -}}
{{- end -}}
{{- if and $v.license.existingSecret $v.license.value -}}
{{- fail "license.existingSecret conflicts with license.value. Supply only one source" -}}
{{- end -}}
{{- $bus := $v.externalNats -}}
{{- if and $v.nats.enabled $bus.enabled -}}
{{- fail "disable nats.enabled before enabling externalNats.enabled" -}}
{{- end -}}
{{- if and (not $v.nats.enabled) (not $bus.enabled) (or (ne $v.platform.environment "development") (ne (int $v.api.replicas) 1)) -}}
{{- fail "enable nats.enabled or externalNats.enabled. Memory events require one API replica in development" -}}
{{- end -}}
{{- if and $bus.enabled (eq (empty $bus.existingSecret) (empty $bus.url)) -}}
{{- fail "select exactly one of externalNats.url or externalNats.existingSecret" -}}
{{- end -}}
{{- if and $bus.existingSecret (or (not $bus.enabled) (not $bus.urlKey)) -}}
{{- fail "externalNats.existingSecret requires externalNats.enabled and a non-empty externalNats.urlKey" -}}
{{- end -}}
{{- if and $bus.enabled $bus.url (not (regexMatch "^nats://[^@/?#[:space:]]+$" $bus.url)) -}}
{{- fail "externalNats.url must be a credential-free nats://host:port. Use externalNats.existingSecret for credentials" -}}
{{- end -}}
{{- if and $db.urlKey (not $db.existingSecret) -}}
{{- fail "externalDatabase.urlKey requires externalDatabase.existingSecret" -}}
{{- end -}}
{{- if and (not $db.enabled) (or $db.url $db.existingSecret) -}}
{{- fail "set externalDatabase.enabled and disable postgresql.enabled to select external database inputs" -}}
{{- end -}}
{{- if and $v.postgresql.enabled $db.enabled -}}
{{- fail "disable postgresql.enabled before enabling externalDatabase.enabled" -}}
{{- end -}}
{{- if and (not $v.postgresql.enabled) (not $db.enabled) $v.secrets.create (not $v.secrets.databaseUrl) -}}
{{- fail "enable postgresql.enabled or externalDatabase.enabled, or supply secrets.databaseUrl" -}}
{{- end -}}
{{- if and $db.enabled (or (and $db.url $db.existingSecret) $v.secrets.databaseUrl (and $db.url (not $v.secrets.create))) -}}
{{- fail "externalDatabase.enabled requires one source. Use externalDatabase.existingSecret, externalDatabase.url with secrets.create, or database-url in secrets.existingSecret. Clear secrets.databaseUrl" -}}
{{- end -}}
{{- if and $db.enabled $db.url (not (regexMatch "^postgres(ql)?://[^[:space:]]+$" $db.url)) -}}
{{- fail "externalDatabase.url requires a PostgreSQL connection URI" -}}
{{- end -}}
{{- if and (not $v.secrets.create) (or $v.secrets.databaseUrl $v.secrets.oidcClientSecret $v.launcher.token $v.worker.token $v.opencodeWorker.token $v.piWorker.token) -}}
{{- fail "secrets.create=false ignores inline credentials. Put database-url, client secret and tokens in secrets.existingSecret instead" -}}
{{- end -}}
{{- if and $v.monitoring.port (eq (int $v.monitoring.port) (int $v.api.port)) -}}
{{- fail "monitoring.port must differ from api.port. Use zero to share the API listener" -}}
{{- end -}}
{{- range $name := list "worker" "opencodeWorker" "piWorker" -}}
{{- $worker := index $v $name -}}
{{- if and $worker.enabled (not (trim $worker.harnesses)) -}}
{{- fail (printf "set %s.harnesses or disable this worker" $name) -}}
{{- end -}}
{{- end -}}
{{- if not (has .Values.outbound.mode (list "open" "allowlist")) -}}
{{- fail (printf "outbound.mode is %q: use open or allowlist" .Values.outbound.mode) -}}
{{- end -}}
{{- if eq .Values.outbound.mode "allowlist" -}}
{{- if not (trim .Values.outbound.allowedHosts) -}}
{{- fail "outbound.mode=allowlist with an empty outbound.allowedHosts would refuse every destination: list the internal GitLab, inference and other hosts" -}}
{{- end -}}
{{- if not .Values.networkPolicy.enabled -}}
{{- fail "outbound.mode=allowlist needs networkPolicy.enabled=true: the application check covers ORBIT's own requests, and only NetworkPolicy covers git, the harness and tools in worker pods" -}}
{{- end -}}
{{- range .Values.networkPolicy.worker.egressCidrs -}}
{{- if has . (list "0.0.0.0/0" "::/0") -}}
{{- fail (printf "outbound.mode=allowlist with networkPolicy.worker.egressCidrs containing %s lets workers reach every address: set egressCidrs to [] and list destinations in networkPolicy.worker.extraEgress" .) -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- if and .Values.images.requireDigest .Values.platform.seedWorkerProfile -}}
{{- fail "images.requireDigest is set and platform.seedWorkerProfile=true: a seeded worker profile names its image by tag only. Set platform.seedWorkerProfile=false and create the profile on site with the image tag and digest from the bundle (imageTag <version>@sha256:...)." -}}
{{- end -}}
{{- if and .Values.images.requireDigest .Values.launcher.enabled (or (not (or .Values.launcher.admissionPolicy.enabled .Values.launcher.admissionPolicy.preinstalled)) (not (or (.Capabilities.APIVersions.Has "admissionregistration.k8s.io/v1/ValidatingAdmissionPolicy") (semverCompare ">=1.30-0" .Capabilities.KubeVersion.Version)))) -}}
{{- fail "images.requireDigest is set but the launcher admission policy is not rendered (launcher.admissionPolicy.enabled=false, or Kubernetes before 1.30), so nothing would refuse a worker image from elsewhere or without a digest. Enable the policy. If the platform team installs these policies itself, set launcher.admissionPolicy.preinstalled=true with launcher.admissionPolicy.enabled=false: the launcher then checks them before it starts. If another admission controller enforces the same rule, leave images.requireDigest off." -}}
{{- end -}}
{{- if and .Values.images.requireDigest .Values.launcher.enabled (not .Values.images.allowedPrefixes) -}}
{{- fail "images.requireDigest is set without images.allowedPrefixes: launched workers could still use an image from any registry. Set images.allowedPrefixes to the site registry path." -}}
{{- end -}}
{{- if and .Values.monitoring.annotations .Values.monitoring.token.existingSecret -}}
{{- fail "monitoring.annotations=true cannot be combined with monitoring.token.existingSecret: annotation-based discovery cannot send a bearer token. Use monitoring.serviceMonitor.enabled=true, or drop the token and restrict the metrics port with monitoring.port and a NetworkPolicy." -}}
{{- end -}}
{{- if and .Values.monitoring.serviceMonitor.enabled .Values.monitoring.token.existingSecret .Values.monitoring.serviceMonitor.namespace (ne (toString .Values.monitoring.serviceMonitor.namespace) .Release.Namespace) -}}
{{- fail "monitoring.serviceMonitor.namespace must be the release namespace when monitoring.token.existingSecret is set: the ServiceMonitor reads the token Secret from its own namespace." -}}
{{- end -}}
{{- if and .Values.networkPolicy.enabled (not .Values.monitoring.port) (not .Values.monitoring.token.existingSecret) (not .Values.monitoring.allowWorkersOnApiPort) -}}
{{- fail "networkPolicy.enabled=true lets worker pods reach orbit-api's port, and /metrics is served there without a token, so agent code could read installation-wide figures such as orbit_license_usage. Set monitoring.port (for example 9090; workers cannot reach it and monitoring.allowFrom limits who can), or monitoring.token.existingSecret, or set monitoring.allowWorkersOnApiPort=true to accept the exposure." -}}
{{- end -}}
{{- if and .Values.ingress.enabled (eq (toString .Values.auth.mode) "dev") .Values.auth.dev.allowAnonymous (not .Values.auth.acknowledgeInsecureDev) -}}
{{- fail "ingress.enabled=true with auth.mode=dev and auth.dev.allowAnonymous=true exposes an anonymous Owner UI. Use auth.mode=oidc (see values-prod.example.yaml), set auth.dev.allowAnonymous=false, disable the ingress, or set auth.acknowledgeInsecureDev=true for a throwaway local/test cluster." -}}
{{- end -}}
{{- if eq (toString .Values.platform.environment) "production" -}}
{{- if and .Values.secrets.create (not .Values.secrets.existingSecret) (eq (toString .Values.secrets.masterKey) "b3JiaXQtZGV2LW1hc3Rlci1rZXktMzItYnl0ZXMhISE=") -}}
{{- fail "platform.environment=production cannot use the published development secrets.masterKey. Generate one with `openssl rand -base64 32` or set secrets.existingSecret." -}}
{{- end -}}
{{- if eq (toString .Values.auth.mode) "dev" -}}
{{- fail "platform.environment=production does not allow auth.mode=dev; configure auth.mode=oidc." -}}
{{- end -}}
{{- if and .Values.postgresql.enabled (eq (toString .Values.postgresql.password) "orbit") -}}
{{- fail "platform.environment=production with the bundled PostgreSQL requires a non-default postgresql.password (or use externalDatabase.enabled=true)." -}}
{{- end -}}
{{- end -}}
{{- end -}}

{{/*
Port name and number Prometheus scrapes: the dedicated metrics port when
`monitoring.port` is set, otherwise the API port.
*/}}
{{- define "orbit.metricsPortName" -}}
{{- if .Values.monitoring.port -}}metrics{{- else -}}http{{- end -}}
{{- end -}}
{{- define "orbit.metricsPort" -}}
{{- if .Values.monitoring.port -}}{{ .Values.monitoring.port }}{{- else -}}{{ .Values.api.port }}{{- end -}}
{{- end -}}

{{/* prometheus.io/* discovery annotations for the API pod and Service. */}}
{{- define "orbit.scrapeAnnotations" -}}
prometheus.io/scrape: "true"
prometheus.io/path: "/metrics"
prometheus.io/port: {{ include "orbit.metricsPort" . | quote }}
{{- end -}}
