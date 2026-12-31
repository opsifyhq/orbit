//! Kubernetes connector for the tool broker: reads namespaces, pods, logs, deployments,
//! statefulsets, configmaps, RBAC objects, secrets and events, and (when granted) restarts
//! a deployment or deletes a pod.
//!
//! Supports a ServiceAccount token or a static kubeconfig (token/client cert only). Auth
//! plugins (`exec`) and insecure TLS are rejected; credentials never leave the worker.

mod inventory;
pub mod observation;
use base64::Engine;
use orbit_contracts::CallError;
use serde_json::{json, Value};

#[derive(Clone)]
pub struct KubernetesClientConfig {
    api_server: String,
    token: Option<String>,
    ca_pem: Option<Vec<u8>>,
    identity_pem: Option<Vec<u8>>,
    namespaces: Vec<String>,
    default_namespace: Option<String>,
    allowed_resources: Vec<String>,
    max_log_bytes: usize,
    timeout: std::time::Duration,
    /// The outbound policy, read from the environment when the connection is parsed.
    policy: orbit_security::OutboundPolicy,
    /// Built on first use and shared by later requests and clones (connection pool, TLS
    /// setup); see [`Self::client`].
    http: std::sync::OnceLock<reqwest::Client>,
}

/// Names the credentials it holds, never their values.
impl std::fmt::Debug for KubernetesClientConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KubernetesClientConfig")
            .field("api_server", &self.api_server)
            .field("token", &self.token.as_ref().map(|_| "[redacted]"))
            .field("ca_pem", &self.ca_pem.as_ref().map(|_| "[present]"))
            .field(
                "identity_pem",
                &self.identity_pem.as_ref().map(|_| "[redacted]"),
            )
            .field("namespaces", &self.namespaces)
            .field("default_namespace", &self.default_namespace)
            .field("allowed_resources", &self.allowed_resources)
            .field("max_log_bytes", &self.max_log_bytes)
            .field("timeout", &self.timeout)
            .field("policy", &self.policy)
            .finish()
    }
}

impl KubernetesClientConfig {
    pub fn from_connection(config: &Value, credential: Option<String>) -> Result<Self, String> {
        let auth_mode = config
            .get("authMode")
            .and_then(Value::as_str)
            .unwrap_or("service_account");
        let mut api_server = config
            .get("apiServer")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim_end_matches('/')
            .to_string();
        let mut token = None;
        let mut identity_pem = None;
        // A cleared form field was stored as blank text.
        let text = |field: &str| {
            config
                .get(field)
                .and_then(Value::as_str)
                .filter(|value| !value.trim().is_empty())
        };
        let mut ca_pem = text("caCert").map(|value| value.as_bytes().to_vec());

        match auth_mode {
            "service_account" => {
                token = credential;
                if api_server.is_empty() {
                    api_server = "https://kubernetes.default.svc".into();
                }
            }
            "kubeconfig" => {
                let raw = credential.ok_or("kubeconfig credential is required")?;
                orbit_domain::yaml::validate(&raw)
                    .map_err(|error| format!("invalid kubeconfig: {error}"))?;
                let doc: Value = serde_yaml::from_str(&raw)
                    .map_err(|error| format!("invalid kubeconfig YAML: {error}"))?;
                let context_name = text("context")
                    .map(str::to_string)
                    .or_else(|| {
                        doc.get("current-context")
                            .and_then(Value::as_str)
                            .map(str::to_string)
                    })
                    .ok_or("kubeconfig has no current-context; set config.context")?;
                let context = find_named(doc.get("contexts"), &context_name)
                    .and_then(|item| item.get("context"))
                    .ok_or_else(|| format!("kubeconfig context '{context_name}' was not found"))?;
                let cluster_name = context
                    .get("cluster")
                    .and_then(Value::as_str)
                    .ok_or("kubeconfig context has no cluster")?;
                let user_name = context.get("user").and_then(Value::as_str);
                let cluster = find_named(doc.get("clusters"), cluster_name)
                    .and_then(|item| item.get("cluster"))
                    .ok_or_else(|| format!("kubeconfig cluster '{cluster_name}' was not found"))?;
                if cluster
                    .get("insecure-skip-tls-verify")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    return Err("kubeconfig insecure-skip-tls-verify is not allowed".into());
                }
                api_server = cluster
                    .get("server")
                    .and_then(Value::as_str)
                    .ok_or("kubeconfig cluster has no server")?
                    .trim_end_matches('/')
                    .to_string();
                if let Some(encoded) = cluster
                    .get("certificate-authority-data")
                    .and_then(Value::as_str)
                {
                    ca_pem = Some(
                        base64::engine::general_purpose::STANDARD
                            .decode(encoded)
                            .map_err(|error| {
                                format!("invalid certificate-authority-data: {error}")
                            })?,
                    );
                }
                if let Some(user_name) = user_name {
                    let user = find_named(doc.get("users"), user_name)
                        .and_then(|item| item.get("user"))
                        .ok_or_else(|| format!("kubeconfig user '{user_name}' was not found"))?;
                    if user.get("exec").is_some() {
                        return Err("kubeconfig exec authentication is not supported".into());
                    }
                    if let Some(value) = user.get("token").and_then(Value::as_str) {
                        token = Some(value.to_string());
                    } else if let (Some(cert), Some(key)) = (
                        user.get("client-certificate-data").and_then(Value::as_str),
                        user.get("client-key-data").and_then(Value::as_str),
                    ) {
                        let cert = base64::engine::general_purpose::STANDARD
                            .decode(cert)
                            .map_err(|error| format!("invalid client-certificate-data: {error}"))?;
                        let key = base64::engine::general_purpose::STANDARD
                            .decode(key)
                            .map_err(|error| format!("invalid client-key-data: {error}"))?;
                        let mut pem = cert;
                        if !pem.ends_with(b"\n") {
                            pem.push(b'\n');
                        }
                        pem.extend(key);
                        identity_pem = Some(pem);
                    } else {
                        return Err("kubeconfig user has no static token".into());
                    }
                }
            }
            other => return Err(format!("unknown Kubernetes authMode '{other}'")),
        }
        if api_server.is_empty() || !api_server.starts_with("https://") {
            return Err("apiServer must be an https URL".into());
        }

        let namespaces = string_list(config.get("namespaces"));
        if let Some((field, message)) = config_issues(config).into_iter().next() {
            return Err(format!("{field}: {message}"));
        }
        let allowed_resources = string_list(config.get("allowedResources"));
        let timeout = config
            .get("timeoutSeconds")
            .and_then(Value::as_u64)
            .unwrap_or(20)
            .clamp(1, 120);
        let max_log_bytes = config
            .get("maxLogBytes")
            .and_then(Value::as_u64)
            .unwrap_or(200_000)
            .clamp(1_000, 2_000_000) as usize;
        Ok(Self {
            api_server,
            token,
            ca_pem,
            identity_pem,
            namespaces,
            default_namespace: config
                .get("defaultNamespace")
                .and_then(Value::as_str)
                .filter(|value| !value.trim().is_empty())
                .map(str::to_string),
            allowed_resources,
            max_log_bytes,
            timeout: std::time::Duration::from_secs(timeout),
            policy: orbit_security::OutboundPolicy::from_env(),
            http: std::sync::OnceLock::new(),
        })
    }

    /// The namespaces tools may use. An empty `namespaces` allowlist allows only
    /// `defaultNamespace`; with neither set, every namespaced tool is refused. `*` lets
    /// the kubeconfig/RBAC decide which namespaces are reachable.
    fn allowed_namespaces(&self) -> Vec<&str> {
        if self.namespaces.is_empty() {
            self.default_namespace.as_deref().into_iter().collect()
        } else {
            self.namespaces.iter().map(String::as_str).collect()
        }
    }

    fn all_namespaces(&self) -> bool {
        self.namespaces.iter().any(|namespace| namespace == "*")
    }

    fn namespace(&self, args: &Value) -> Result<String, String> {
        let namespace = args
            .get("namespace")
            .and_then(Value::as_str)
            .or(self.default_namespace.as_deref())
            .ok_or("namespace is required (or set config.defaultNamespace)")?;
        validate_namespace(namespace)?;
        if !self.all_namespaces() && !self.allowed_namespaces().contains(&namespace) {
            return Err(format!(
                "namespace '{namespace}' is not allowed on this connection; add it to \
                 config.namespaces, use '*' to follow the kubeconfig, or set config.defaultNamespace"
            ));
        }
        Ok(namespace.to_string())
    }

    /// An empty `allowedResources` list denies every tool; `*` allows them all.
    fn resource_allowed(&self, resource: &str) -> bool {
        self.allowed_resources
            .iter()
            .any(|item| item == resource || item == "*")
    }

    /// A client bound to the platform's outbound policy: loopback, link-local and
    /// cloud-metadata addresses (and private ranges when `ORBIT_OUTBOUND_ALLOW_PRIVATE` is
    /// false) are refused at DNS resolution, and redirects to another host are not
    /// followed (#321). Built once per connection; a build error is returned again on the
    /// next call.
    fn client(&self) -> Result<reqwest::Client, String> {
        if let Some(client) = self.http.get() {
            return Ok(client.clone());
        }
        let mut builder = orbit_security::guard_client_builder(
            reqwest::Client::builder().timeout(self.timeout),
            self.policy.clone(),
        );
        if let Some(pem) = &self.ca_pem {
            let certificate = reqwest::Certificate::from_pem(pem)
                .map_err(|error| format!("invalid caCert: {error}"))?;
            builder = builder.add_root_certificate(certificate);
        }
        if let Some(pem) = &self.identity_pem {
            let identity = reqwest::Identity::from_pem(pem)
                .map_err(|error| format!("invalid client certificate/key: {error}"))?;
            builder = builder.identity(identity);
        }
        let client = builder.build().map_err(|error| error.to_string())?;
        Ok(self.http.get_or_init(|| client).clone())
    }

    async fn request(
        &self,
        method: reqwest::Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<&Value>,
        content_type: Option<&str>,
    ) -> Result<reqwest::Response, CallError> {
        // The resolver guard does not see IP-literal hosts; check the address up front.
        orbit_security::check_outbound_url(&self.api_server, &self.policy)
            .await
            .map_err(|error| format!("request refused ({})", error.category()))?;
        let mut request = self
            .client()?
            .request(method, format!("{}{path}", self.api_server));
        if let Some(token) = &self.token {
            request = request.bearer_auth(token);
        }
        if !query.is_empty() {
            request = request.query(query);
        }
        if let Some(content_type) = content_type {
            request = request.header(reqwest::header::CONTENT_TYPE, content_type);
        }
        if let Some(body) = body {
            request = request.json(body);
        }
        request.send().await.map_err(|error| {
            CallError::unanswered(
                orbit_security::never_sent(&error),
                orbit_security::describe_request_error(&error),
            )
        })
    }

    async fn get(
        &self,
        path: &str,
        query: &[(&str, String)],
    ) -> Result<reqwest::Response, CallError> {
        self.request(reqwest::Method::GET, path, query, None, None)
            .await
    }

    /// Parse and connect, then list the namespaces visible to this credential. Used by the
    /// connection Test button; RBAC errors surface as a readable message. The test checks
    /// the credential itself, so it does not apply the connection's tool allowlists.
    pub async fn test_connection(&self) -> Result<Value, String> {
        let response = self
            .get("/api/v1/namespaces", &[("limit", LIST_LIMIT.to_string())])
            .await
            .map_err(|error| error.message)?;
        let status = response.status();
        if !status.is_success() {
            let data = error_body(response).await;
            // A kubeconfig is often scoped to one namespace and cannot list namespaces.
            // Fall back to a bounded pod list in an allowed namespace so the connection
            // can still be validated without cluster-wide RBAC.
            if status == reqwest::StatusCode::FORBIDDEN {
                let probe_namespace = self.default_namespace.as_deref().or_else(|| {
                    self.allowed_namespaces()
                        .into_iter()
                        .find(|namespace| *namespace != "*")
                });
                if let Some(namespace) = probe_namespace {
                    let probe = self
                        .get(
                            &format!("/api/v1/namespaces/{namespace}/pods"),
                            &[("limit", "1".to_string())],
                        )
                        .await
                        .map_err(|error| error.message)?;
                    let probe_status = probe.status();
                    if probe_status.is_success() {
                        return Ok(json!({
                            "namespaces": self.allowed_namespaces(),
                            "count": self.allowed_namespaces().len(),
                            "message": format!(
                                "Kubernetes reachable; namespace listing is not permitted, but namespace {namespace} is readable"
                            ),
                        }));
                    }
                    let probe_body = error_body(probe).await;
                    return Err(format!(
                        "Kubernetes namespace listing returned {status}; the probe of namespace {namespace} failed: {}",
                        error_message(probe_status, &probe_body)
                    ));
                }
            }
            return Err(error_message(status, &data));
        }
        let data = success_body(response).await?;
        let names: Vec<&str> = data
            .get("items")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.pointer("/metadata/name").and_then(Value::as_str))
                    .collect()
            })
            .unwrap_or_default();
        let shown = names
            .iter()
            .take(10)
            .copied()
            .collect::<Vec<_>>()
            .join(", ");
        Ok(json!({
            "namespaces": names,
            "count": names.len(),
            "message": if shown.is_empty() {
                "Kubernetes reachable; no namespaces visible".to_string()
            } else {
                format!("Kubernetes reachable; {} namespace(s): {shown}", names.len())
            },
        }))
    }

    pub async fn invoke(&self, capability: &str, args: &Value) -> Result<Value, CallError> {
        let resource = match capability {
            "namespaces.list" => "namespaces",
            "pods.list" | "pods.get" | "pods.delete" => "pods",
            "pods.logs" => "pods/log",
            "deployments.list" | "deployments.get" | "deployments.restart" => "deployments",
            "statefulsets.list" | "statefulsets.get" => "statefulsets",
            "configmaps.list" | "configmaps.get" => "configmaps",
            "roles.list" | "roles.get" => "roles",
            "rolebindings.list" | "rolebindings.get" => "rolebindings",
            "secrets.list" | "secrets.get" => "secrets",
            "events.list" => "events",
            other => return Err(format!("unsupported Kubernetes capability '{other}'").into()),
        };
        if !self.resource_allowed(resource) {
            return Err(format!(
                "resource '{resource}' is not allowed on this connection; add it to \
                 config.allowedResources (an empty list denies every tool)"
            )
            .into());
        }
        let paging = if capability.ends_with(".list") {
            list_paging(args)?
        } else {
            Vec::new()
        };
        let response = match capability {
            "namespaces.list" => self.get("/api/v1/namespaces", &paging).await?,
            "pods.list" => {
                let namespace = self.namespace(args)?;
                let mut query = paging.clone();
                for (arg, param) in [
                    ("labelSelector", "labelSelector"),
                    ("fieldSelector", "fieldSelector"),
                ] {
                    if let Some(value) = args.get(arg).and_then(Value::as_str) {
                        query.push((param, value.to_string()));
                    }
                }
                self.get(&format!("/api/v1/namespaces/{namespace}/pods"), &query)
                    .await?
            }
            "pods.get" => {
                let namespace = self.namespace(args)?;
                let name = required_name(args)?;
                self.get(&format!("/api/v1/namespaces/{namespace}/pods/{name}"), &[])
                    .await?
            }
            "pods.logs" => {
                let namespace = self.namespace(args)?;
                let name = required_name(args)?;
                let mut query = Vec::new();
                let tail = args
                    .get("tailLines")
                    .and_then(Value::as_u64)
                    .unwrap_or(200)
                    .clamp(1, 5000)
                    .to_string();
                // No `limitBytes`: it keeps the start of the selected lines, and
                // `read_tail` bounds the text at its end.
                query.push(("tailLines", tail));
                if let Some(value) = args.get("container") {
                    let name = value.as_str().ok_or("invalid container")?;
                    if !is_dns_name(name, 63, false) {
                        return Err("invalid container".into());
                    }
                    query.push(("container", name.to_owned()));
                }
                if let Some(value) = args.get("sinceSeconds") {
                    let seconds = value
                        .as_u64()
                        .filter(|s| (1..=3600).contains(s))
                        .ok_or("invalid log window")?;
                    query.push(("sinceSeconds", seconds.to_string()));
                    query.push(("timestamps", "true".into()));
                }
                if args
                    .get("previous")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    query.push(("previous", "true".into()));
                }
                let response = self
                    .get(
                        &format!("/api/v1/namespaces/{namespace}/pods/{name}/log"),
                        &query,
                    )
                    .await?;
                let status = response.status();
                if !status.is_success() {
                    return Err(refused(status, &error_body(response).await));
                }
                let (text, truncated) = read_tail(response, self.max_log_bytes).await?;
                return Ok(json!({ "logs": text, "truncated": truncated, "untrusted":true }));
            }
            "deployments.list" => {
                let namespace = self.namespace(args)?;
                self.get(
                    &format!("/apis/apps/v1/namespaces/{namespace}/deployments"),
                    &paging,
                )
                .await?
            }
            "deployments.get" => {
                let namespace = self.namespace(args)?;
                let name = required_name(args)?;
                self.get(
                    &format!("/apis/apps/v1/namespaces/{namespace}/deployments/{name}"),
                    &[],
                )
                .await?
            }
            "deployments.restart" => {
                let namespace = self.namespace(args)?;
                let name = required_name(args)?;
                let restarted_at = chrono::Utc::now().to_rfc3339();
                self.request(
                    reqwest::Method::PATCH,
                    &format!("/apis/apps/v1/namespaces/{namespace}/deployments/{name}"),
                    &[],
                    Some(&json!({
                        "spec": {
                            "template": {
                                "metadata": {
                                    "annotations": {
                                        "kubectl.kubernetes.io/restartedAt": restarted_at
                                    }
                                }
                            }
                        }
                    })),
                    Some("application/merge-patch+json"),
                )
                .await?
            }
            "statefulsets.list" => {
                let namespace = self.namespace(args)?;
                self.get(
                    &format!("/apis/apps/v1/namespaces/{namespace}/statefulsets"),
                    &paging,
                )
                .await?
            }
            "statefulsets.get" => {
                let namespace = self.namespace(args)?;
                let name = required_name(args)?;
                self.get(
                    &format!("/apis/apps/v1/namespaces/{namespace}/statefulsets/{name}"),
                    &[],
                )
                .await?
            }
            "configmaps.list" => {
                let namespace = self.namespace(args)?;
                self.get(
                    &format!("/api/v1/namespaces/{namespace}/configmaps"),
                    &paging,
                )
                .await?
            }
            "configmaps.get" => {
                let namespace = self.namespace(args)?;
                let name = required_name(args)?;
                self.get(
                    &format!("/api/v1/namespaces/{namespace}/configmaps/{name}"),
                    &[],
                )
                .await?
            }
            "roles.list" => {
                let namespace = self.namespace(args)?;
                self.get(
                    &format!("/apis/rbac.authorization.k8s.io/v1/namespaces/{namespace}/roles"),
                    &paging,
                )
                .await?
            }
            "roles.get" => {
                let namespace = self.namespace(args)?;
                let name = required_name(args)?;
                self.get(
                    &format!(
                        "/apis/rbac.authorization.k8s.io/v1/namespaces/{namespace}/roles/{name}"
                    ),
                    &[],
                )
                .await?
            }
            "rolebindings.list" => {
                let namespace = self.namespace(args)?;
                self.get(
                    &format!(
                        "/apis/rbac.authorization.k8s.io/v1/namespaces/{namespace}/rolebindings"
                    ),
                    &paging,
                )
                .await?
            }
            "rolebindings.get" => {
                let namespace = self.namespace(args)?;
                let name = required_name(args)?;
                self.get(
                    &format!(
                        "/apis/rbac.authorization.k8s.io/v1/namespaces/{namespace}/rolebindings/{name}"
                    ),
                    &[],
                )
                .await?
            }
            "secrets.list" => {
                let namespace = self.namespace(args)?;
                self.get(&format!("/api/v1/namespaces/{namespace}/secrets"), &paging)
                    .await?
            }
            "secrets.get" => {
                let namespace = self.namespace(args)?;
                let name = required_name(args)?;
                self.get(
                    &format!("/api/v1/namespaces/{namespace}/secrets/{name}"),
                    &[],
                )
                .await?
            }
            "pods.delete" => {
                let namespace = self.namespace(args)?;
                let name = required_name(args)?;
                // Without an explicit grace period the pod's own terminationGracePeriodSeconds
                // applies, as with `kubectl delete pod`; zero (force) only when asked for.
                let body = args
                    .get("gracePeriodSeconds")
                    .and_then(Value::as_u64)
                    .map(|grace| json!({ "gracePeriodSeconds": grace.min(300) }));
                let response = self
                    .request(
                        reqwest::Method::DELETE,
                        &format!("/api/v1/namespaces/{namespace}/pods/{name}"),
                        &[],
                        body.as_ref(),
                        None,
                    )
                    .await?;
                let status = response.status();
                if !status.is_success() {
                    return Err(refused(status, &error_body(response).await));
                }
                // The API server answers with the deleted Pod, environment values included;
                // the agent only needs to know the delete was accepted (#391).
                return Ok(json!({ "deleted": true, "namespace": namespace, "name": name }));
            }
            "events.list" => {
                let namespace = self.namespace(args)?;
                let mut query = paging.clone();
                if let Some(value) = args.get("fieldSelector").and_then(Value::as_str) {
                    query.push(("fieldSelector", value.to_string()));
                }
                self.get(&format!("/api/v1/namespaces/{namespace}/events"), &query)
                    .await?
            }
            _ => unreachable!(),
        };
        let status = response.status();
        if !status.is_success() {
            return Err(refused(status, &error_body(response).await));
        }
        let mut data = success_body(response).await.map_err(CallError::unknown)?;
        match capability {
            "namespaces.list" => {
                if !self.all_namespaces() {
                    let allowed = self.allowed_namespaces();
                    if let Some(items) = data.get_mut("items").and_then(Value::as_array_mut) {
                        items.retain(|item| {
                            item.pointer("/metadata/name")
                                .and_then(Value::as_str)
                                .is_some_and(|name| allowed.contains(&name))
                        });
                    }
                }
            }
            // Every pod and workload result is redacted as an object and as a list, so a
            // response of an unexpected shape never passes environment values through.
            "pods.get" | "pods.list" => redact_response(&mut data, "/spec"),
            "deployments.get" | "deployments.restart" | "deployments.list" => {
                redact_response(&mut data, "/spec/template/spec")
            }
            "statefulsets.get" | "statefulsets.list" => {
                redact_response(&mut data, "/spec/template/spec")
            }
            "secrets.list" => redact_secret_list(&mut data),
            _ => {}
        }
        Ok(data)
    }
}

/// Most items a list tool asks for in one request; `continue` reads the next page.
const LIST_LIMIT: u64 = 500;

/// Largest API server answer read into memory for a tool or the connection test.
const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

/// Placeholder for values removed from tool output.
const REDACTED: &str = "[redacted]";

/// Annotations that carry a full copy of the object, including environment values.
const MANIFEST_ANNOTATIONS: &[&str] = &["kubectl.kubernetes.io/last-applied-configuration"];

fn redact_response(data: &mut Value, pod_spec: &str) {
    redact_object(data, pod_spec);
    redact_items(data, pod_spec);
}

fn redact_items(list: &mut Value, pod_spec: &str) {
    if let Some(items) = list.get_mut("items").and_then(Value::as_array_mut) {
        for item in items {
            redact_object(item, pod_spec);
        }
    }
}

/// A Secret list may not carry the secret payload. `secrets.get` is the explicit,
/// separately granted capability that reads one Secret.
fn redact_secret_list(data: &mut Value) {
    let redact = |secret: &mut Value| {
        redact_object(secret, "/spec");
        if let Some(object) = secret.as_object_mut() {
            object.remove("data");
            object.remove("stringData");
        }
    };
    if let Some(items) = data.get_mut("items").and_then(Value::as_array_mut) {
        for item in items {
            redact(item);
        }
    } else {
        redact(data);
    }
}

/// Removes plaintext environment values from a pod or workload before an agent sees it.
/// `valueFrom` references (Secret and ConfigMap names and keys) are kept: they name where a
/// value lives without revealing it.
fn redact_object(object: &mut Value, pod_spec: &str) {
    if let Some(spec) = object.pointer_mut(pod_spec) {
        for list in ["containers", "initContainers", "ephemeralContainers"] {
            let Some(containers) = spec.get_mut(list).and_then(Value::as_array_mut) else {
                continue;
            };
            for container in containers {
                let Some(env) = container.get_mut("env").and_then(Value::as_array_mut) else {
                    continue;
                };
                for variable in env {
                    if let Some(value) = variable.get_mut("value") {
                        *value = json!(REDACTED);
                    }
                }
            }
        }
    }
    if let Some(annotations) = object
        .pointer_mut("/metadata/annotations")
        .and_then(Value::as_object_mut)
    {
        for key in MANIFEST_ANNOTATIONS {
            if let Some(value) = annotations.get_mut(*key) {
                *value = json!(REDACTED);
            }
        }
    }
}

fn find_named<'a>(items: Option<&'a Value>, name: &str) -> Option<&'a Value> {
    items?
        .as_array()?
        .iter()
        .find(|item| item.get("name").and_then(Value::as_str) == Some(name))
}

fn string_list(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn required_name(args: &Value) -> Result<String, String> {
    let name = args
        .get("name")
        .and_then(Value::as_str)
        .ok_or("name is required")?;
    validate_name(name)?;
    Ok(name.to_string())
}

/// An object name: a DNS-1123 subdomain (lowercase alphanumerics, `-` and `.`, starting
/// and ending with an alphanumeric, at most 253 characters). Names are spliced into
/// request paths, so `.`, `..` and empty values must never pass: the URL parser would
/// turn `pods/..` into the namespace and `pods/.` into the collection (#391).
fn validate_name(value: &str) -> Result<(), String> {
    if !is_dns_name(value, 253, true) {
        return Err(
            "name must be a Kubernetes object name (lowercase letters, digits, '-' and '.', \
             starting and ending with a letter or digit)"
                .into(),
        );
    }
    Ok(())
}

/// A namespace: a DNS-1123 label (lowercase alphanumerics and `-`, starting and ending with
/// an alphanumeric, at most 63 characters).
fn validate_namespace(value: &str) -> Result<(), String> {
    if !is_dns_name(value, 63, false) {
        return Err(format!(
            "'{value}' is not a Kubernetes namespace (lowercase letters, digits and '-', \
             starting and ending with a letter or digit, at most 63 characters)"
        ));
    }
    Ok(())
}

fn is_dns_name(value: &str, max_len: usize, dots: bool) -> bool {
    let alphanumeric = |ch: char| ch.is_ascii_lowercase() || ch.is_ascii_digit();
    !value.is_empty()
        && value.len() <= max_len
        && value.starts_with(alphanumeric)
        && value.ends_with(alphanumeric)
        && value
            .chars()
            .all(|ch| alphanumeric(ch) || ch == '-' || (dots && ch == '.'))
}

/// Problems with a connection's namespace settings, as `(field, message)` pairs. Used when
/// a connection is saved and when it is parsed: `defaultNamespace` must be a namespace, and
/// every `namespaces` entry must be a namespace or a standalone `*`.
pub fn config_issues(config: &Value) -> Vec<(&'static str, String)> {
    let mut issues = Vec::new();
    match config.get("defaultNamespace") {
        None | Some(Value::Null) => {}
        Some(Value::String(value)) if value.trim().is_empty() => {}
        Some(Value::String(value)) => {
            if let Err(message) = validate_namespace(value) {
                issues.push(("defaultNamespace", message));
            }
        }
        Some(_) => issues.push(("defaultNamespace", "must be a string".into())),
    }
    match config.get("namespaces") {
        None | Some(Value::Null) => {}
        Some(Value::Array(items)) => {
            for item in items {
                match item.as_str().map(str::trim) {
                    Some("") | Some("*") => {}
                    Some(value) => {
                        if let Err(message) = validate_namespace(value) {
                            issues.push(("namespaces", message));
                        }
                    }
                    None => issues.push(("namespaces", "entries must be strings".into())),
                }
            }
        }
        Some(_) => issues.push(("namespaces", "must be a list of namespaces".into())),
    }
    issues
}

/// Why no client could ever be built from `config`, whatever its credential.
pub fn endpoint_issue(config: &Value) -> Option<(&'static str, String)> {
    let text = |field: &str| config.get(field).and_then(Value::as_str);
    match text("authMode").unwrap_or("service_account") {
        // The kubeconfig names the server.
        "kubeconfig" => None,
        "service_account" => {
            let server = text("apiServer").unwrap_or("").trim_end_matches('/');
            (!server.is_empty() && !server.starts_with("https://"))
                .then(|| ("apiServer", "apiServer must be an https URL".into()))
        }
        other => Some(("authMode", format!("unknown Kubernetes authMode '{other}'"))),
    }
}

/// The message of a failed request. Only a Kubernetes `Status` object's message is
/// passed on (RBAC and not-found errors stay readable); anything else is described by
/// its status code alone, so a misdirected `apiServer` cannot be used to read arbitrary
/// responses back through the connection test (#321).
fn refused(status: reqwest::StatusCode, body: &Value) -> CallError {
    CallError::answered(status.as_u16(), error_message(status, body))
}

fn error_message(status: reqwest::StatusCode, body: &Value) -> String {
    match (
        body.get("kind").and_then(Value::as_str),
        body.get("message").and_then(Value::as_str),
    ) {
        (Some("Status"), Some(message)) => format!("Kubernetes returned {status}: {message}"),
        _ => format!("{status} from the API server, which is not a Kubernetes API response"),
    }
}

/// `limit` and `continue` for a list tool: at most [`LIST_LIMIT`] items per request
/// (fewer when `limit` asks), and the `continue` token of the page before, which the API
/// server returns in `metadata.continue`.
fn list_paging(args: &Value) -> Result<Vec<(&'static str, String)>, String> {
    let limit = match args.get("limit") {
        None | Some(Value::Null) => LIST_LIMIT,
        Some(value) => value
            .as_u64()
            .filter(|limit| (1..=LIST_LIMIT).contains(limit))
            .ok_or_else(|| format!("limit must be a number from 1 to {LIST_LIMIT}"))?,
    };
    let mut query = vec![("limit", limit.to_string())];
    match args.get("continue") {
        None | Some(Value::Null) => {}
        Some(Value::String(token)) if token.is_empty() => {}
        Some(Value::String(token))
            if token.len() <= 4096 && !token.chars().any(char::is_control) =>
        {
            query.push(("continue", token.clone()));
        }
        Some(_) => return Err("continue must be the token from metadata.continue".into()),
    }
    Ok(query)
}

/// The body of a response, at most `max_bytes` of it; `true` when there was more.
async fn read_bounded(
    response: reqwest::Response,
    max_bytes: usize,
) -> Result<(Vec<u8>, bool), String> {
    read_bounded_until(response, max_bytes, None).await
}

/// [`read_bounded`] up to the first `end` byte: a watch keeps its response open.
async fn read_bounded_until(
    mut response: reqwest::Response,
    max_bytes: usize,
    end: Option<u8>,
) -> Result<(Vec<u8>, bool), String> {
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| format!("could not read the Kubernetes response: {error}"))?
    {
        let found = end.and_then(|end| chunk.iter().position(|byte| *byte == end));
        let part = &chunk[..found.unwrap_or(chunk.len())];
        if body.len() + part.len() > max_bytes {
            return Ok((body, true));
        }
        body.extend_from_slice(part);
        if found.is_some() {
            break;
        }
    }
    Ok((body, false))
}

/// The JSON of a successful answer, read up to [`MAX_RESPONSE_BYTES`].
async fn success_body(response: reqwest::Response) -> Result<Value, String> {
    let (body, truncated) = read_bounded(response, MAX_RESPONSE_BYTES).await?;
    if truncated {
        return Err(format!(
            "the Kubernetes response is larger than {} MiB; narrow it with a selector or a smaller limit",
            MAX_RESPONSE_BYTES / (1024 * 1024)
        ));
    }
    serde_json::from_slice(&body).map_err(|error| format!("invalid Kubernetes response: {error}"))
}

/// The body of a failed answer for [`error_message`]: JSON when it is JSON, else null, so
/// the message falls back to the status code.
async fn error_body(response: reqwest::Response) -> Value {
    match read_bounded(response, 64 * 1024).await {
        Ok((body, false)) => serde_json::from_slice(&body).unwrap_or(Value::Null),
        _ => Value::Null,
    }
}

/// Read at most the last `max_bytes` of a response without holding the whole body, and
/// cut at a character boundary (#307). A plain byte slice of a large log could split a
/// multi-byte character and panic.
async fn read_tail(
    mut response: reqwest::Response,
    max_bytes: usize,
) -> Result<(String, bool), String> {
    let mut buffer: Vec<u8> = Vec::new();
    let mut truncated = false;
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| format!("could not read pod logs: {error}"))?
    {
        buffer.extend_from_slice(&chunk);
        if buffer.len() > max_bytes.saturating_mul(2).max(64 * 1024) {
            let excess = buffer.len() - max_bytes;
            buffer.drain(..excess);
            truncated = true;
        }
    }
    if buffer.len() > max_bytes {
        let excess = buffer.len() - max_bytes;
        buffer.drain(..excess);
        truncated = true;
    }
    Ok((tail_text(&buffer), truncated))
}

/// Text of a byte tail that may start in the middle of a UTF-8 character: skip the
/// partial character instead of producing a replacement character or panicking.
fn tail_text(bytes: &[u8]) -> String {
    // A UTF-8 character has at most three continuation bytes after its first byte.
    let start = bytes
        .iter()
        .take(3)
        .take_while(|byte| is_continuation(**byte))
        .count();
    String::from_utf8_lossy(&bytes[start..]).into_owned()
}

fn is_continuation(byte: u8) -> bool {
    byte & 0b1100_0000 == 0b1000_0000
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_kubernetes_status_messages_are_passed_on() {
        let status = reqwest::StatusCode::FORBIDDEN;
        let rbac = json!({ "kind": "Status", "message": "namespaces is forbidden" });
        assert_eq!(
            error_message(status, &rbac),
            "Kubernetes returned 403 Forbidden: namespaces is forbidden"
        );
        let foreign = json!({ "secret": "value from some other service" });
        let message = error_message(status, &foreign);
        assert!(!message.contains("secret"), "{message}");
        assert!(message.contains("not a Kubernetes API response"));
    }

    #[tokio::test]
    async fn loopback_api_server_is_refused_before_connecting() {
        let config = json!({ "authMode": "service_account", "apiServer": "https://127.0.0.1:1" });
        let client =
            KubernetesClientConfig::from_connection(&config, Some("token".into())).unwrap();
        let error = client.test_connection().await.unwrap_err();
        assert!(error.starts_with("request refused"), "{error}");
    }

    #[test]
    fn a_log_tail_never_splits_a_character() {
        // "é" is two bytes; cutting after its first byte must not panic or garble.
        let bytes = "aé€b".as_bytes();
        for start in 0..bytes.len() {
            let text = tail_text(&bytes[start..]);
            assert!(!text.contains('\u{FFFD}'), "{start}: {text:?}");
        }
        assert_eq!(tail_text("€b".as_bytes()), "€b");
        assert_eq!(tail_text(&"€b".as_bytes()[1..]), "b");
    }

    #[test]
    fn service_account_requires_https_server() {
        let config = json!({ "authMode": "service_account", "apiServer": "http://cluster" });
        assert!(KubernetesClientConfig::from_connection(&config, Some("token".into())).is_err());
    }

    #[test]
    fn kubeconfig_rejects_exec_and_insecure_tls() {
        let exec = r#"
current-context: c
contexts:
  - name: c
    context: { cluster: k, user: u }
clusters:
  - name: k
    cluster: { server: https://cluster }
users:
  - name: u
    user: { exec: { command: aws } }
"#;
        assert!(KubernetesClientConfig::from_connection(
            &json!({ "authMode": "kubeconfig" }),
            Some(exec.into())
        )
        .is_err());

        let insecure = exec
            .replace("exec: { command: aws }", "token: abc")
            .replace(
                "cluster: { server: https://cluster }",
                "cluster: { server: https://cluster, insecure-skip-tls-verify: true }",
            );
        assert!(KubernetesClientConfig::from_connection(
            &json!({ "authMode": "kubeconfig" }),
            Some(insecure)
        )
        .is_err());
    }

    /// Connections are stored with blank text for a field that was cleared.
    #[test]
    fn a_blank_context_or_ca_is_not_set() {
        let kubeconfig = r#"
current-context: c
contexts:
  - name: c
    context: { cluster: k, user: u }
clusters:
  - name: k
    cluster: { server: https://cluster }
users:
  - name: u
    user: { token: abc }
"#;
        for blank in ["", " "] {
            let client = KubernetesClientConfig::from_connection(
                &json!({ "authMode": "kubeconfig", "context": blank, "caCert": blank }),
                Some(kubeconfig.into()),
            )
            .unwrap();
            assert_eq!(client.api_server, "https://cluster");
            assert!(client.ca_pem.is_none());
        }
    }

    #[test]
    fn kubeconfig_accepts_client_certificate_data() {
        use base64::Engine;
        let b64 = |value: &[u8]| base64::engine::general_purpose::STANDARD.encode(value);
        // The parser only validates the PEM structure when building the HTTP client, so a
        // dummy cert/key is enough to prove the auth mode is accepted.
        let kubeconfig = format!(
            r#"
current-context: c
contexts:
  - name: c
    context: {{ cluster: k, user: u }}
clusters:
  - name: k
    cluster: {{ server: https://cluster }}
users:
  - name: u
    user:
      client-certificate-data: {}
      client-key-data: {}
"#,
            b64(b"-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n"),
            b64(b"-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----\n"),
        );
        let parsed = KubernetesClientConfig::from_connection(
            &json!({ "authMode": "kubeconfig" }),
            Some(kubeconfig),
        )
        .expect("client-cert kubeconfig is accepted");
        assert!(parsed.identity_pem.is_some());
        let key = format!("{:?}", parsed.identity_pem.as_ref().unwrap());
        assert!(!format!("{parsed:?}").contains(&key));
    }

    /// One HTTP client per connection, shared by its requests and by clones.
    #[test]
    fn the_http_client_is_built_once() {
        let config = json!({ "authMode": "service_account", "apiServer": "https://cluster" });
        let client =
            KubernetesClientConfig::from_connection(&config, Some("token".into())).unwrap();
        assert!(client.http.get().is_none());
        client.client().unwrap();
        assert!(client.http.get().is_some());
        assert!(client.clone().http.get().is_some());
    }

    /// Debug output names the credentials it holds, never their values.
    #[test]
    fn debug_output_redacts_the_token() {
        let config = json!({ "authMode": "service_account", "apiServer": "https://cluster" });
        let client =
            KubernetesClientConfig::from_connection(&config, Some("sa-token-value".into()))
                .unwrap();
        let rendered = format!("{client:?}");
        assert!(!rendered.contains("sa-token-value"), "{rendered}");
        assert!(rendered.contains("https://cluster"), "{rendered}");
    }

    #[test]
    fn namespace_and_resource_allowlists_are_enforced() {
        let config = json!({
            "authMode": "service_account",
            "apiServer": "https://cluster",
            "namespaces": ["payments"],
            "defaultNamespace": "payments",
            "allowedResources": ["pods"]
        });
        let parsed =
            KubernetesClientConfig::from_connection(&config, Some("token".into())).unwrap();
        assert!(parsed.namespace(&json!({})).is_ok());
        assert!(parsed.namespace(&json!({ "namespace": "other" })).is_err());
        assert!(parsed.resource_allowed("pods"));
        assert!(!parsed.resource_allowed("events"));
    }

    #[tokio::test]
    async fn write_capabilities_need_their_resource_allowlist() {
        let parsed = connection(json!({
            "namespaces": ["payments"],
            "allowedResources": ["pods"]
        }));
        let error = parsed
            .invoke(
                "deployments.restart",
                &json!({ "namespace": "payments", "name": "api" }),
            )
            .await
            .unwrap_err();
        assert!(error.message.contains("resource 'deployments'"), "{error}");
    }

    #[test]
    fn wildcard_namespaces_follow_the_kubeconfig() {
        let parsed = connection(json!({ "namespaces": ["*"] }));
        assert!(parsed
            .namespace(&json!({ "namespace": "kube-system" }))
            .is_ok());
        assert!(parsed
            .namespace(&json!({ "namespace": "payments" }))
            .is_ok());
        assert!(parsed.all_namespaces());
    }

    fn connection(extra: Value) -> KubernetesClientConfig {
        let mut config = json!({ "authMode": "service_account", "apiServer": "https://cluster" });
        config
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        KubernetesClientConfig::from_connection(&config, Some("token".into())).unwrap()
    }

    #[test]
    fn empty_allowlists_deny() {
        let open = connection(json!({}));
        assert!(open
            .namespace(&json!({ "namespace": "kube-system" }))
            .is_err());
        assert!(open.allowed_namespaces().is_empty());
        for resource in [
            "namespaces",
            "pods",
            "pods/log",
            "deployments",
            "statefulsets",
            "configmaps",
            "roles",
            "rolebindings",
            "secrets",
            "events",
        ] {
            assert!(!open.resource_allowed(resource), "{resource}");
        }

        let default_only = connection(json!({ "defaultNamespace": "payments" }));
        assert!(default_only.namespace(&json!({})).is_ok());
        assert!(default_only
            .namespace(&json!({ "namespace": "payments" }))
            .is_ok());
        assert!(default_only
            .namespace(&json!({ "namespace": "kube-system" }))
            .is_err());
        assert_eq!(default_only.allowed_namespaces(), vec!["payments"]);

        let wildcard = connection(json!({ "allowedResources": ["*"] }));
        assert!(wildcard.resource_allowed("events"));
    }

    #[tokio::test]
    async fn empty_allowlists_refuse_before_any_request() {
        // Nothing listens on this address; a refusal must come from the allowlist.
        let client = connection(json!({ "apiServer": "https://127.0.0.1:9" }));
        let error = client
            .invoke("pods.list", &json!({ "namespace": "default" }))
            .await
            .unwrap_err();
        assert!(error.message.contains("allowedResources"), "{error}");

        let client = connection(json!({
            "apiServer": "https://127.0.0.1:9",
            "allowedResources": ["pods"]
        }));
        let error = client
            .invoke(
                "pods.get",
                &json!({ "namespace": "default", "name": "web" }),
            )
            .await
            .unwrap_err();
        assert!(
            error.message.contains("not allowed on this connection"),
            "{error}"
        );
    }

    #[test]
    fn pod_and_deployment_env_values_are_redacted() {
        let container = json!({
            "name": "app",
            "env": [
                { "name": "DATABASE_PASSWORD", "value": "hunter2" },
                { "name": "TOKEN", "valueFrom": { "secretKeyRef": { "name": "app", "key": "token" } } }
            ]
        });
        let pod_spec = json!({
            "containers": [container.clone()],
            "initContainers": [container.clone()],
            "ephemeralContainers": [container]
        });
        let annotations = json!({
            "kubectl.kubernetes.io/last-applied-configuration": "{\"env\":\"hunter2\"}",
            "team": "payments"
        });
        let mut pod = json!({
            "metadata": { "name": "web", "annotations": annotations.clone() },
            "spec": pod_spec.clone()
        });
        redact_object(&mut pod, "/spec");
        let mut deployments = json!({ "items": [{
            "metadata": { "name": "web", "annotations": annotations },
            "spec": { "template": { "spec": pod_spec } }
        }] });
        redact_items(&mut deployments, "/spec/template/spec");

        for (object, spec) in [
            (&pod, "/spec"),
            (&deployments["items"][0], "/spec/template/spec"),
        ] {
            let text = object.to_string();
            assert!(!text.contains("hunter2"), "{text}");
            for list in ["containers", "initContainers", "ephemeralContainers"] {
                let env = object.pointer(&format!("{spec}/{list}/0/env")).unwrap();
                assert_eq!(env[0]["name"], "DATABASE_PASSWORD");
                assert_eq!(env[0]["value"], REDACTED);
                assert_eq!(env[1]["valueFrom"]["secretKeyRef"]["key"], "token");
            }
            assert_eq!(object["metadata"]["annotations"]["team"], "payments");
        }
    }

    #[test]
    fn dot_names_and_namespaces_are_rejected() {
        for bad in [
            "", ".", "..", "-web", "web-", ".web", "web.", "Web", "web_1", "a/b", "a%2Fb",
        ] {
            assert!(validate_name(bad).is_err(), "name {bad:?}");
            assert!(validate_namespace(bad).is_err(), "namespace {bad:?}");
        }
        assert!(validate_name(&"a".repeat(254)).is_err());
        assert!(validate_namespace(&"a".repeat(64)).is_err());
        assert!(validate_namespace("a.b").is_err());
        for good in ["web", "web-7d9c-x2", "a.b.c", "0"] {
            assert!(validate_name(good).is_ok(), "name {good:?}");
        }
        assert!(validate_namespace("kube-system").is_ok());

        let parsed = connection(json!({ "namespaces": ["*"] }));
        for bad in [".", "..", ""] {
            assert!(
                parsed.namespace(&json!({ "namespace": bad })).is_err(),
                "{bad:?}"
            );
            assert!(required_name(&json!({ "name": bad })).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn an_accepted_name_stays_the_last_path_segment() {
        for name in ["web", "web-1", "a.b", "a..b", "x.y-z"] {
            if validate_name(name).is_err() {
                continue;
            }
            let url = reqwest::Url::parse(&format!(
                "https://cluster/api/v1/namespaces/payments/pods/{name}"
            ))
            .unwrap();
            let segments: Vec<&str> = url.path_segments().unwrap().collect();
            assert_eq!(
                segments,
                vec!["api", "v1", "namespaces", "payments", "pods", name],
                "{name}"
            );
        }
    }

    #[test]
    fn namespace_settings_are_validated() {
        assert!(config_issues(&json!({})).is_empty());
        assert!(
            config_issues(&json!({ "defaultNamespace": "", "namespaces": ["*", "prod"] }))
                .is_empty()
        );
        let issues = config_issues(&json!({ "defaultNamespace": "a/../b" }));
        assert_eq!(issues[0].0, "defaultNamespace");
        let issues = config_issues(&json!({ "namespaces": ["prod", "..", "prod*"] }));
        assert_eq!(issues.len(), 2, "{issues:?}");
        assert!(issues.iter().all(|(field, _)| *field == "namespaces"));
        let error = KubernetesClientConfig::from_connection(
            &json!({ "apiServer": "https://cluster", "defaultNamespace": "a/../b" }),
            Some("token".into()),
        )
        .unwrap_err();
        assert!(error.starts_with("defaultNamespace"), "{error}");
    }

    /// A plain-HTTP stand-in for the API server: answers every request with `respond`
    /// and records each request line and body.
    struct MockApiServer {
        requests: std::sync::Arc<std::sync::Mutex<Vec<(String, String)>>>,
    }

    impl MockApiServer {
        async fn start(
            respond: fn(&str) -> (u16, Value),
            extra: Value,
        ) -> (Self, KubernetesClientConfig) {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let recorded = requests.clone();
            tokio::spawn(async move {
                while let Ok((mut stream, _)) = listener.accept().await {
                    let mut buffer = Vec::new();
                    let mut chunk = [0u8; 4096];
                    let (head, body) = loop {
                        let read = stream.read(&mut chunk).await.unwrap_or(0);
                        if read == 0 {
                            break (String::from_utf8_lossy(&buffer).into_owned(), String::new());
                        }
                        buffer.extend_from_slice(&chunk[..read]);
                        let text = String::from_utf8_lossy(&buffer).into_owned();
                        if let Some(end) = text.find("\r\n\r\n") {
                            let head = text[..end].to_string();
                            let length = head
                                .lines()
                                .find_map(|line| {
                                    let (key, value) = line.split_once(':')?;
                                    key.eq_ignore_ascii_case("content-length")
                                        .then(|| value.trim().parse::<usize>().ok())?
                                })
                                .unwrap_or(0);
                            while buffer.len() < end + 4 + length {
                                let read = stream.read(&mut chunk).await.unwrap_or(0);
                                if read == 0 {
                                    break;
                                }
                                buffer.extend_from_slice(&chunk[..read]);
                            }
                            let body = String::from_utf8_lossy(&buffer[end + 4..]).into_owned();
                            break (head, body);
                        }
                    };
                    let line = head.lines().next().unwrap_or_default().to_string();
                    let (status, payload) = respond(&line);
                    recorded.lock().unwrap().push((line, body));
                    // A JSON string is sent as it is: a body that is not JSON.
                    let payload = match payload {
                        Value::String(raw) => raw,
                        other => other.to_string(),
                    };
                    let response = format!(
                        "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{payload}",
                        payload.len()
                    );
                    let _ = stream.write_all(response.as_bytes()).await;
                }
            });
            let mut client = connection(extra);
            client.api_server = format!("http://{addr}");
            client.policy = orbit_security::OutboundPolicy::new(true, "127.0.0.1");
            (Self { requests }, client)
        }

        fn requests(&self) -> Vec<(String, String)> {
            self.requests.lock().unwrap().clone()
        }
    }

    fn pod_with_env() -> Value {
        json!({
            "kind": "Pod",
            "metadata": { "name": "web", "namespace": "payments" },
            "spec": { "containers": [{ "name": "app", "env": [
                { "name": "DATABASE_PASSWORD", "value": "hunter2" }
            ] }] }
        })
    }

    #[tokio::test]
    async fn a_failed_delete_says_whether_it_may_have_been_applied() {
        use orbit_contracts::CallOutcome;
        // The pod's name is the status it is answered with.
        let (server, client) = MockApiServer::start(
            |line| {
                let name = line.split(['/', ' ']).find_map(|part| part.parse().ok());
                (name.unwrap(), json!({ "kind": "Status", "message": "no" }))
            },
            json!({ "namespaces": ["payments"], "allowedResources": ["pods"] }),
        )
        .await;
        for (namespace, name, outcome) in [
            ("payments", "403", CallOutcome::NotApplied),
            ("payments", "404", CallOutcome::NotApplied),
            ("payments", "500", CallOutcome::Unknown),
            ("kube-system", "500", CallOutcome::NotApplied),
        ] {
            let args = json!({ "namespace": namespace, "name": name });
            let error = client.invoke("pods.delete", &args).await.unwrap_err();
            assert_eq!(error.outcome, outcome, "{namespace}/{name}: {error}");
        }
        assert_eq!(server.requests().len(), 3);
    }

    #[tokio::test]
    async fn pods_delete_returns_no_pod_and_keeps_the_default_grace_period() {
        let (server, client) = MockApiServer::start(
            |_| (200, pod_with_env()),
            json!({ "namespaces": ["payments"], "allowedResources": ["pods"] }),
        )
        .await;
        let result = client
            .invoke(
                "pods.delete",
                &json!({ "namespace": "payments", "name": "web" }),
            )
            .await
            .unwrap();
        assert_eq!(
            result,
            json!({ "deleted": true, "namespace": "payments", "name": "web" })
        );
        assert!(!result.to_string().contains("hunter2"));
        let requests = server.requests();
        assert_eq!(
            requests[0].0,
            "DELETE /api/v1/namespaces/payments/pods/web HTTP/1.1"
        );
        assert!(
            !requests[0].1.contains("gracePeriodSeconds"),
            "{:?}",
            requests[0]
        );

        client
            .invoke(
                "pods.delete",
                &json!({ "namespace": "payments", "name": "web", "gracePeriodSeconds": 0 }),
            )
            .await
            .unwrap();
        assert_eq!(server.requests()[1].1, r#"{"gracePeriodSeconds":0}"#);
    }

    #[tokio::test]
    async fn pods_get_redacts_a_list_shaped_answer() {
        let (_server, client) = MockApiServer::start(
            |_| (200, json!({ "kind": "PodList", "items": [pod_with_env()] })),
            json!({ "namespaces": ["payments"], "allowedResources": ["pods"] }),
        )
        .await;
        let result = client
            .invoke(
                "pods.get",
                &json!({ "namespace": "payments", "name": "web" }),
            )
            .await
            .unwrap();
        assert!(!result.to_string().contains("hunter2"), "{result}");
    }

    #[tokio::test]
    async fn new_resources_use_their_api_paths_and_secret_lists_hide_data() {
        let (server, client) = MockApiServer::start(
            |line| {
                if line.starts_with("GET /api/v1/namespaces/payments/secrets?") {
                    (
                        200,
                        json!({
                            "kind": "SecretList",
                            "items": [{
                                "metadata": {
                                    "name": "app",
                                    "annotations": {
                                        "kubectl.kubernetes.io/last-applied-configuration": "{\"data\":\"aHVudGVyMg==\"}"
                                    }
                                },
                                "data": { "password": "aHVudGVyMg==" }
                            }]
                        }),
                    )
                } else if line.starts_with("GET /api/v1/namespaces/payments/secrets/app ") {
                    (
                        200,
                        json!({
                            "kind": "Secret",
                            "metadata": { "name": "app" },
                            "data": { "password": "aHVudGVyMg==" }
                        }),
                    )
                } else {
                    (200, json!({ "kind": "List", "items": [] }))
                }
            },
            json!({
                "namespaces": ["payments"],
                "allowedResources": [
                    "statefulsets", "configmaps", "roles", "rolebindings", "secrets"
                ]
            }),
        )
        .await;

        for (capability, expected) in [
            (
                "statefulsets.list",
                "GET /apis/apps/v1/namespaces/payments/statefulsets?limit=500 HTTP/1.1",
            ),
            (
                "statefulsets.get",
                "GET /apis/apps/v1/namespaces/payments/statefulsets/web HTTP/1.1",
            ),
            (
                "configmaps.list",
                "GET /api/v1/namespaces/payments/configmaps?limit=500 HTTP/1.1",
            ),
            (
                "configmaps.get",
                "GET /api/v1/namespaces/payments/configmaps/web HTTP/1.1",
            ),
            (
                "roles.list",
                "GET /apis/rbac.authorization.k8s.io/v1/namespaces/payments/roles?limit=500 HTTP/1.1",
            ),
            (
                "roles.get",
                "GET /apis/rbac.authorization.k8s.io/v1/namespaces/payments/roles/web HTTP/1.1",
            ),
            (
                "rolebindings.list",
                "GET /apis/rbac.authorization.k8s.io/v1/namespaces/payments/rolebindings?limit=500 HTTP/1.1",
            ),
            (
                "rolebindings.get",
                "GET /apis/rbac.authorization.k8s.io/v1/namespaces/payments/rolebindings/web HTTP/1.1",
            ),
        ] {
            let args = if capability.ends_with(".get") {
                json!({ "namespace": "payments", "name": "web" })
            } else {
                json!({ "namespace": "payments" })
            };
            client.invoke(capability, &args).await.unwrap();
            assert_eq!(
                server.requests().last().unwrap().0,
                expected,
                "{capability}"
            );
        }

        let listed = client
            .invoke("secrets.list", &json!({ "namespace": "payments" }))
            .await
            .unwrap();
        assert_eq!(
            server.requests().last().unwrap().0,
            "GET /api/v1/namespaces/payments/secrets?limit=500 HTTP/1.1"
        );
        assert!(!listed.to_string().contains("aHVudGVyMg=="), "{listed}");
        assert_eq!(
            listed["items"][0]["metadata"]["annotations"]
                ["kubectl.kubernetes.io/last-applied-configuration"],
            REDACTED
        );

        let one = client
            .invoke(
                "secrets.get",
                &json!({ "namespace": "payments", "name": "app" }),
            )
            .await
            .unwrap();
        assert_eq!(
            server.requests().last().unwrap().0,
            "GET /api/v1/namespaces/payments/secrets/app HTTP/1.1"
        );
        assert_eq!(one["data"]["password"], "aHVudGVyMg==");
    }

    /// A list asks for at most 500 items (or fewer when asked) and passes a continue token
    /// on; the token of a longer list comes back in `metadata.continue`.
    #[tokio::test]
    async fn lists_are_paged() {
        let (server, client) = MockApiServer::start(
            |_| {
                (
                    200,
                    json!({ "kind": "PodList", "metadata": { "continue": "next-page" }, "items": [] }),
                )
            },
            json!({ "namespaces": ["payments"], "allowedResources": ["pods", "events"] }),
        )
        .await;
        let first = client
            .invoke("pods.list", &json!({ "namespace": "payments" }))
            .await
            .unwrap();
        assert_eq!(first["metadata"]["continue"], "next-page");
        assert_eq!(
            server.requests()[0].0,
            "GET /api/v1/namespaces/payments/pods?limit=500 HTTP/1.1"
        );
        client
            .invoke(
                "events.list",
                &json!({ "namespace": "payments", "limit": 20, "continue": "next-page" }),
            )
            .await
            .unwrap();
        assert_eq!(
            server.requests()[1].0,
            "GET /api/v1/namespaces/payments/events?limit=20&continue=next-page HTTP/1.1"
        );
        for args in [
            json!({ "namespace": "payments", "limit": 0 }),
            json!({ "namespace": "payments", "continue": 7 }),
            json!({ "namespace": "payments", "continue": "a\nb" }),
        ] {
            assert!(client.invoke("pods.list", &args).await.is_err(), "{args}");
        }
    }

    /// The status is checked before the body is parsed: an error page that is not JSON is
    /// reported by its status, for a tool and for the connection test.
    #[tokio::test]
    async fn an_error_page_that_is_not_json_reports_its_status() {
        let (_server, client) = MockApiServer::start(
            |_| (502, Value::String("<html>Bad gateway</html>".into())),
            json!({ "namespaces": ["payments"], "allowedResources": ["pods"] }),
        )
        .await;
        let error = client
            .invoke("pods.list", &json!({ "namespace": "payments" }))
            .await
            .unwrap_err();
        assert!(error.message.contains("502"), "{error}");
        assert!(!error.message.contains("Bad gateway"), "{error}");
        let error = client.test_connection().await.unwrap_err();
        assert!(error.contains("502"), "{error}");
    }

    /// An answer over the byte cap is refused with a hint to narrow the query, not held
    /// in memory whole.
    #[tokio::test]
    async fn an_oversized_answer_is_refused() {
        let (_server, client) = MockApiServer::start(
            |_| {
                (
                    200,
                    json!({ "kind": "PodList", "items": [], "pad": "x".repeat(MAX_RESPONSE_BYTES) }),
                )
            },
            json!({ "namespaces": ["payments"], "allowedResources": ["pods"] }),
        )
        .await;
        let error = client
            .invoke("pods.list", &json!({ "namespace": "payments" }))
            .await
            .unwrap_err();
        assert!(error.message.contains("larger than"), "{error}");
    }

    #[tokio::test]
    async fn connection_test_never_echoes_a_foreign_body() {
        let (_server, client) = MockApiServer::start(
            |_| (403, json!({ "secret": "x" })),
            json!({ "defaultNamespace": "payments" }),
        )
        .await;
        let error = client.test_connection().await.unwrap_err();
        assert!(!error.contains("secret"), "{error}");
        assert!(error.contains("not a Kubernetes API response"), "{error}");

        let (_server, client) =
            MockApiServer::start(|_| (500, json!({ "secret": "x" })), json!({})).await;
        let error = client.test_connection().await.unwrap_err();
        assert!(!error.contains("secret"), "{error}");
    }

    #[tokio::test]
    async fn inventory_checks_scope_projects_only_images_and_reports_lost_page() {
        let (server,client)=MockApiServer::start(|line| {
            if line.contains("continue="){return (410,json!({"message":"private"}))}
            (200,json!({"metadata":{"resourceVersion":"14","continue":"next"},"items":[{
                "metadata":{"namespace":"demo","uid":"a","name":"api","ownerReferences":[{"controller":true,"uid":"r"}],"labels":{"pod-template-hash":"abc"}},
                "spec":{"initContainers":[{"name":"init","image":"init:2"}],"containers":[{"name":"app","image":"app:1","env":[{"value":"private"}]}]},
                "status":{"phase":"Pending","containerStatuses":[{"name":"app","imageID":"runtime"}]}
            }]}))
        },json!({"allowedResources":["pods"],"namespaces":["demo"]})).await;
        assert!(client
            .inventory("id".into(), &json!({"namespace":"other"}))
            .await
            .is_err());
        let s = client
            .inventory("id".into(), &json!({"namespace":"demo"}))
            .await
            .unwrap();
        assert_eq!(server.requests().len(), 2);
        assert!(!s.complete);
        assert_eq!(s.pod_count, 1);
        assert!(s.containers[0].init && s.containers[0].image_id.is_none());
        assert_eq!(s.containers[1].image_id.as_deref(), Some("runtime"));
        assert!(!json!(s).to_string().contains("private"));
    }

    /// The list item of the stored inventory counts as an entry too, so a namespace with
    /// 500 containers gives a shorter, incomplete inventory that can still be stored.
    #[tokio::test]
    async fn an_inventory_of_500_containers_can_be_stored() {
        let (_server, client) = MockApiServer::start(
            |line| {
                let page: usize = line
                    .split_once("continue=p")
                    .and_then(|(_, rest)| rest.split_once(' '))
                    .map_or(0, |(page, _)| page.parse().unwrap());
                let items: Vec<Value> = (page * 50..(page + 1) * 50)
                    .map(|pod| {
                        json!({
                            "metadata": { "namespace": "demo", "uid": format!("u{pod}"), "name": format!("p{pod}") },
                            "spec": { "containers": [{ "name": "app", "image": "app:1" }] },
                        })
                    })
                    .collect();
                let mut metadata = json!({ "resourceVersion": "14" });
                if page < 9 {
                    metadata["continue"] = json!(format!("p{}", page + 1));
                }
                (200, json!({ "metadata": metadata, "items": items }))
            },
            json!({ "allowedResources": ["pods"], "namespaces": ["demo"] }),
        )
        .await;
        let snapshot = client
            .inventory("id".into(), &json!({ "namespace": "demo" }))
            .await
            .unwrap();
        assert!(snapshot.artifact().is_ok(), "{:?}", snapshot.artifact());
        assert!(!snapshot.complete);
        assert_eq!(snapshot.containers.len(), 499);
    }

    /// A log larger than `maxLogBytes` loses its oldest lines, not the newest. The server
    /// applies `limitBytes` as documented: from the start of the selected lines.
    #[tokio::test]
    async fn pod_logs_keep_the_newest_lines() {
        let (_server, client) = MockApiServer::start(
            |line| {
                let mut log: String = (0..5000).map(|n| format!("line {n:04}\n")).collect();
                if let Some((_, rest)) = line.split_once("limitBytes=") {
                    let limit = rest.split(['&', ' ']).next().unwrap();
                    log.truncate(limit.parse().unwrap());
                }
                (200, Value::String(log))
            },
            json!({ "allowedResources": ["pods/log"], "namespaces": ["demo"], "maxLogBytes": 4096 }),
        )
        .await;
        let answer = client
            .invoke(
                "pods.logs",
                &json!({ "namespace": "demo", "name": "web", "tailLines": 5000 }),
            )
            .await
            .unwrap();
        let logs = answer["logs"].as_str().unwrap();
        assert!(
            logs.ends_with("line 4999\n"),
            "{}",
            &logs[logs.len() - 40..]
        );
        assert_eq!(answer["truncated"], true);
        assert!(logs.len() <= 4096);
    }

    #[tokio::test]
    async fn deployment_inventory_includes_zero_replicas_and_fences_partial_comparisons() {
        use orbit_contracts::operations::inventory::{DeploymentSnapshot, Snapshot};
        let (server,client)=MockApiServer::start(|line| {
            assert!(line.contains("/apis/apps/v1/namespaces/demo/deployments"));
            if line.contains("continue="){return (410,json!({}))}
            (200,json!({"kind":"DeploymentList","metadata":{"resourceVersion":"14","continue":"next"},"items":[{
                "metadata":{"namespace":"demo","uid":"a","name":"api","annotations":{"deployment.kubernetes.io/revision":"4","other":"private"}},
                "spec":{"replicas":0,"template":{"spec":{"initContainers":[{"name":"init","image":"init:2"}],"containers":[{"name":"app","image":"app:1","env":[{"value":"private"}]}]}}}
            }]}))
        },json!({"allowedResources":["deployments"],"namespaces":["demo"]})).await;
        assert!(client
            .deployment_inventory("id".into(), &json!({"namespace":"other"}))
            .await
            .is_err());
        assert!(client
            .inventory("id".into(), &json!({"namespace":"demo"}))
            .await
            .is_err());
        let current = client
            .deployment_inventory("id".into(), &json!({"namespace":"demo"}))
            .await
            .unwrap();
        assert_eq!(server.requests().len(), 2);
        assert!(!current.complete);
        assert_eq!(current.deployment_count, 1);
        assert_eq!(current.templates.len(), 2);
        assert!(current.templates[0].init);
        assert_eq!(current.templates[1].replicas, 0);
        assert_eq!(current.templates[1].revision.as_deref(), Some("4"));
        let saved = current.artifact().unwrap();
        assert!(!saved.to_string().contains("private"));
        assert!(Snapshot::from_artifact(saved.clone()).is_none());
        let mut old = DeploymentSnapshot::from_artifact(saved).unwrap();
        assert_eq!(old.templates, current.templates);
        old.complete = true;
        old.templates[1].image = "app:0".into();
        let delta = current.compare(&old).unwrap();
        assert_eq!(delta.changed, 1);
        assert_eq!(delta.removed, None);
        for row in &mut old.templates {
            row.uid = "replaced".into();
        }
        assert_eq!(current.compare(&old).unwrap().added, Some(2));
        old.namespace = "other".into();
        assert!(current.compare(&old).is_none());
    }

    #[tokio::test]
    async fn revoked_observer_cannot_leak_diagnostics_or_fall_back_to_another_scope() {
        use crate::observation::{NamespaceReader, Resource};
        use orbit_contracts::{intake::SourceReader, work_decision::ReadAnswer};
        let (server, client) = MockApiServer::start(
            |_| (403, json!({"message":"PRIVATE-CANARY"})),
            json!({"namespaces":["demo"],"allowedResources":["deployments"]}),
        )
        .await;
        let id = uuid::Uuid::now_v7();
        let mut reader =
            NamespaceReader::new(client.clone(), id, "demo", Resource::Deployments, "").unwrap();
        assert!(
            NamespaceReader::new(client.clone(), id, "other", Resource::Deployments, "").is_err()
        );
        assert!(NamespaceReader::new(client, id, "demo", Resource::Pods, "").is_err());
        assert!(server.requests().is_empty());
        let error = reader.read(None, 1).await.expect_err("denial");
        assert_eq!(error.0, "source access denied");
        assert!(matches!(
            reader.read_identity(uuid::Uuid::now_v7(), "api").await,
            ReadAnswer::Refused
        ));
        let requests = server.requests();
        assert_eq!(requests.len(), 2);
        assert!(requests
            .iter()
            .all(|(line, _)| line.starts_with("GET /apis/apps/v1/namespaces/demo/deployments")));
    }

    #[tokio::test]
    async fn watch_observes_replacement_and_reconciles_after_a_gap() {
        use crate::observation::{NamespaceReader, Resource};
        use orbit_contracts::intake::{testing::ReferenceAdmission, turn, SourceReader, Turn};
        use orbit_contracts::{work_contract::SubjectRef, work_decision::ReadAnswer};
        use uuid::Uuid;
        let (server,client)=MockApiServer::start(|line|{
            let pod=|uid:&str,rv:&str|json!({"kind":"Pod","metadata":{"name":"api","namespace":"demo","uid":uid,"resourceVersion":rv},"status":{"phase":"Failed"},"spec":{"data":"CANARY"}});
            if line.contains("/pods/api "){return (200,pod("beef","7"))}
            if line.contains("resourceVersion=6"){return (410,json!({}))}
            if line.contains("watch=true"){return (200,json!({"type":"DELETED","object":pod("abcd","6")}))}
            (200,json!({"kind":"PodList","metadata":{"resourceVersion":"5"},"items":[pod("abcd","5")]}))
        },json!({"namespaces":["demo"],"allowedResources":["pods"]})).await;
        let id = Uuid::now_v7();
        let tenant = Uuid::now_v7();
        let mut reader =
            NamespaceReader::new(client.clone(), id, "demo", Resource::Pods, "").unwrap();
        let mut second =
            NamespaceReader::new(client.clone(), id, "demo", Resource::Pods, "").unwrap();
        assert!(NamespaceReader::new(client.clone(), id, "denied", Resource::Pods, "").is_err());
        assert!(NamespaceReader::new(client.clone(), id, "demo", Resource::Warnings, "").is_err());
        let admission = ReferenceAdmission::new();
        let source = admission.add_source(tenant, reader.descriptor()).unwrap();
        let first = admission.take_lease(source);
        turn(&mut reader, &admission, &first, 1).await.unwrap();
        let before = admission.picture(source);
        assert!(before.open_work.contains("abcd"));
        assert!(!before.states["abcd"].payload.to_string().contains("CANARY"));
        let mut changed =
            NamespaceReader::new(client, id, "demo", Resource::Pods, "app=other").unwrap();
        assert!(changed
            .read(before.checkpoint.position.as_ref(), 1)
            .await
            .is_err());
        let next = admission.take_lease(source);
        assert_eq!(
            turn(&mut reader, &admission, &first, 1).await.unwrap(),
            Turn::Fenced
        );
        turn(&mut second, &admission, &next, 1).await.unwrap();
        assert!(!admission.picture(source).states["abcd"].present);
        turn(&mut second, &admission, &next, 1).await.unwrap();
        assert_eq!(admission.picture(source).gaps.len(), 1);
        let ReadAnswer::Found { observed, .. } = reader.read_identity(tenant, "api").await else {
            panic!("expected a fresh resource")
        };
        let SubjectRef::ClusterResource { resource } = *observed else {
            panic!()
        };
        assert_eq!(resource.uid.as_deref(), Some("beef"));
        assert!(resource.cluster.uid.is_none());
        assert!(server
            .requests()
            .iter()
            .all(|(line, _)| line.starts_with("GET /api/v1/namespaces/demo/pods")));
    }
    #[tokio::test]
    async fn named_watch_relists_after_expiry_without_carrying_over_the_window() {
        use crate::observation::DeploymentReader;
        use orbit_contracts::intake::{testing::ReferenceAdmission, turn, SourceReader};
        use std::sync::atomic::{AtomicI64, Ordering};
        use uuid::Uuid;
        static CLOCK: AtomicI64 = AtomicI64::new(0);
        fn now() -> i64 {
            CLOCK.load(Ordering::SeqCst)
        }
        let (server,client) = MockApiServer::start(|line| {
            let at = now();
            let item = json!({"apiVersion":"apps/v1","kind":"Deployment",
                "metadata":{"namespace":"demo","uid":"original","name":"api","generation":2,"resourceVersion":"10"},
                "spec":{"replicas":2},"status":{"observedGeneration":2,"availableReplicas":1}});
            if line.contains("watch=true") {
                return match at {
                    5 => (200,json!("")),
                    10 => (410,json!({})),
                    15 => (200,json!({"type":"ERROR","object":{"code":410}})),
                    20 => (200,json!({"type":"MODIFIED","object":item})),
                    25 => (403,json!({"message":"sensitive"})),
                    _ => (200,json!({"type":"DELETED","object":item})),
                }
            }
            if line.contains("/deployments/api ") {return (200,item)}
            (200,json!({"apiVersion":"apps/v1","kind":"DeploymentList",
                "metadata":{"resourceVersion":"11"},"items":[item]}))
        },json!({"namespaces":["demo"],"allowedResources":["deployments"]})).await;
        let mut reader =
            DeploymentReader::new(client, Uuid::now_v7(), "demo", "api", "original").unwrap();
        reader.set_clock(now);
        reader.set_watch(Default::default());
        let admission = ReferenceAdmission::new();
        let source = admission
            .add_source(Uuid::now_v7(), reader.descriptor())
            .unwrap();
        let lease = admission.take_lease(source);
        for at in (0..=20).step_by(5) {
            CLOCK.store(at, Ordering::SeqCst);
            turn(&mut reader, &admission, &lease, 1).await.unwrap();
        }
        let picture = admission.picture(source);
        assert_eq!(picture.gaps.len(), 2);
        assert_eq!(picture.states["original"].payload["window"]["since"], 15);
        for (at, reason) in [
            (25, "source access denied"),
            (30, "Deployment identity changed or terminating"),
        ] {
            CLOCK.store(at, Ordering::SeqCst);
            assert_eq!(reader.wait_for_change("11").await.unwrap_err().0, reason);
        }
        let lines = server.requests();
        assert_eq!(
            lines.iter().filter(|(l, _)| l.contains("limit=2")).count(),
            5
        );
        assert_eq!(
            lines
                .iter()
                .filter(|(l, _)| l.contains("watch=true"))
                .count(),
            6
        );
        for (line, _) in lines {
            assert!(line.starts_with("GET /apis/apps/v1/namespaces/demo/deployments"));
            assert!(
                line.contains("/deployments/api ")
                    || line.contains("fieldSelector=metadata.name%3Dapi")
            );
            if line.contains("watch=true") {
                assert!(line.contains("timeoutSeconds=3") && line.contains("resourceVersion=11"));
            }
        }
    }

    #[tokio::test]
    async fn one_readiness_opening_survives_takeover_without_a_resource_change() {
        use crate::observation::DeploymentReader;
        use orbit_contracts::intake::{testing::ReferenceAdmission, turn, SourceReader, Turn};
        use std::sync::atomic::{AtomicI64, Ordering};
        use uuid::Uuid;
        static TICK: AtomicI64 = AtomicI64::new(0);
        fn now() -> i64 {
            TICK.load(Ordering::SeqCst)
        }
        let (server, client) = MockApiServer::start(|_| {
            let at = now();
            let bad = (30..40).contains(&at) || at >= 60;
            let uid = if at >= 130 {"replacement"} else {"initial"};
            (200,json!({"apiVersion":"apps/v1","kind":"Deployment",
                "metadata":{"namespace":"demo","uid":uid,"name":"api","generation":2,"resourceVersion":if bad {"2"} else {"1"}},
                "spec":{"replicas":2,"template":{"private":"CANARY"}},
                "status":{"observedGeneration":2,"availableReplicas":if bad {1} else {2}}}))
        },json!({"namespaces":["demo"],"allowedResources":["deployments"]})).await;
        let connection = Uuid::now_v7();
        let create = || {
            let mut reader =
                DeploymentReader::new(client.clone(), connection, "demo", "api", "initial")
                    .unwrap();
            reader.set_clock(now);
            reader
        };
        let mut reader = create();
        let admission = ReferenceAdmission::new();
        let source = admission
            .add_source(Uuid::now_v7(), reader.descriptor())
            .unwrap();
        let mut lease = admission.take_lease(source);
        for at in (0..=100).step_by(5) {
            TICK.store(at, Ordering::SeqCst);
            if at == 75 {
                let old = lease;
                lease = admission.take_lease(source);
                assert_eq!(
                    turn(&mut reader, &admission, &old, 1).await.unwrap(),
                    Turn::Fenced
                );
                reader = create();
            }
            assert!(matches!(
                turn(&mut reader, &admission, &lease, 1).await.unwrap(),
                Turn::Admitted(_)
            ));
            let picture = admission.picture(source);
            assert_eq!(picture.work_opened, usize::from(at >= 90), "at {at}");
            assert!(!picture.states["initial"]
                .payload
                .to_string()
                .contains("CANARY"));
        }
        TICK.store(125, Ordering::SeqCst);
        turn(&mut reader, &admission, &lease, 1).await.unwrap();
        assert_eq!(admission.picture(source).gaps.len(), 1);
        TICK.store(130, Ordering::SeqCst);
        assert!(turn(&mut reader, &admission, &lease, 1).await.is_err());
        assert_eq!(admission.picture(source).work_opened, 1);
        assert!(server.requests().iter().all(
            |(line, _)| line.starts_with("GET /apis/apps/v1/namespaces/demo/deployments/api ")
        ));
    }
}
