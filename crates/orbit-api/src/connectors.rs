//! Built-in connector manifests: what a connection needs and which capabilities exist. The
//! worker's tool broker runs them (`BROKER_CONNECTORS`); OAuth flows and inbound webhooks
//! are not implemented.

use orbit_contracts::{
    x_posts_create_input_schema, AuthMethod, CapabilityDescriptor, ConnectorManifest,
};
use orbit_domain::CapabilityEffect;

fn capability(
    id: &str,
    name: &str,
    description: &str,
    effect: CapabilityEffect,
) -> CapabilityDescriptor {
    CapabilityDescriptor {
        id: id.into(),
        name: name.into(),
        description: description.into(),
        effect,
        input_schema: serde_json::json!({ "type": "object" }),
        output_schema: serde_json::json!({ "type": "object" }),
    }
}

fn capability_with_input_schema(
    id: &str,
    name: &str,
    description: &str,
    effect: CapabilityEffect,
    input_schema: serde_json::Value,
) -> CapabilityDescriptor {
    CapabilityDescriptor {
        input_schema,
        ..capability(id, name, description, effect)
    }
}

pub fn builtin_manifests() -> Vec<ConnectorManifest> {
    vec![
        ConnectorManifest {
            slug: "mock".into(),
            name: "Mock connector".into(),
            version: "0.1.0".into(),
            description: "Deterministic connector for local development and tests.".into(),
            auth: vec![AuthMethod::None],
            webhooks: false,
            capabilities: vec![
                capability(
                    "notes.list",
                    "List notes",
                    "Returns demo notes.",
                    CapabilityEffect::Read,
                ),
                capability(
                    "notes.create",
                    "Create note",
                    "Creates a demo note.",
                    CapabilityEffect::Write,
                ),
            ],
            config_schema: serde_json::json!({ "type": "object", "properties": {} }),
            docs_url: None,
            builtin: true,
        },
        ConnectorManifest {
            slug: "telegram".into(),
            name: "Telegram".into(),
            version: "0.1.0".into(),
            description: "Telegram bot messaging.".into(),
            auth: vec![AuthMethod::ApiToken],
            webhooks: false,
            capabilities: vec![
                capability(
                    "messages.list",
                    "List updates",
                    "Reads recent bot updates.",
                    CapabilityEffect::Read,
                ),
                capability(
                    "messages.send",
                    "Send message",
                    "Sends a Telegram message.",
                    CapabilityEffect::ExternalSideEffect,
                ),
            ],
            config_schema: serde_json::json!({
                "type": "object",
                "properties": { "chatId": { "type": "string" } }
            }),
            docs_url: Some("https://core.telegram.org/bots/api".into()),
            builtin: true,
        },
        ConnectorManifest {
            slug: "exchange".into(),
            name: "Exchange on-premises".into(),
            version: "0.1.0".into(),
            description: "Search, read, send, reply to, forward, mark and move mail on an on-premises \
                 Exchange server through EWS."
                .into(),
            auth: vec![AuthMethod::Basic],
            webhooks: false,
            capabilities: vec![
                capability_with_input_schema(
                    "mail.search",
                    "Search mail",
                    "Searches an allowed mailbox folder by subject; returns message metadata.",
                    CapabilityEffect::Read,
                    orbit_exchange::capability_input_schema("mail.search"),
                ),
                capability_with_input_schema(
                    "mail.get",
                    "Get mail",
                    "Reads one message body, recipients and attachment metadata.",
                    CapabilityEffect::Read,
                    orbit_exchange::capability_input_schema("mail.get"),
                ),
                capability_with_input_schema(
                    "mail.attachments.get",
                    "Get attachment",
                    "Downloads one attachment as base64, within the configured size limit.",
                    CapabilityEffect::Read,
                    orbit_exchange::capability_input_schema("mail.attachments.get"),
                ),
                capability_with_input_schema(
                    "mail.send",
                    "Send mail",
                    "Sends a message to recipients inside the configured allowlist.",
                    CapabilityEffect::ExternalSideEffect,
                    orbit_exchange::capability_input_schema("mail.send"),
                ),
                capability_with_input_schema(
                    "mail.reply",
                    "Reply to mail",
                    "Replies to a message; recipients and subject come from the original message.",
                    CapabilityEffect::ExternalSideEffect,
                    orbit_exchange::capability_input_schema("mail.reply"),
                ),
                capability_with_input_schema(
                    "mail.forward",
                    "Forward mail",
                    "Forwards a message, including attachments, to an allowlisted recipient.",
                    CapabilityEffect::ExternalSideEffect,
                    orbit_exchange::capability_input_schema("mail.forward"),
                ),
                capability_with_input_schema(
                    "mail.mark_read",
                    "Mark mail read",
                    "Marks one message read or unread so a loop can consume it.",
                    CapabilityEffect::Write,
                    orbit_exchange::capability_input_schema("mail.mark_read"),
                ),
                capability_with_input_schema(
                    "mail.move",
                    "Move mail",
                    "Moves one message into an allowed folder.",
                    CapabilityEffect::Write,
                    orbit_exchange::capability_input_schema("mail.move"),
                ),
            ],
            config_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "ewsUrl": { "type": "string", "description": "HTTPS EWS endpoint, usually /EWS/Exchange.asmx" },
                    "mailbox": { "type": "string", "description": "Mailbox email address the service account reads" },
                    "authMode": {
                        "type": "string",
                        "enum": ["basic", "ntlm"],
                        "default": "basic",
                        "description": "Basic auth, or NTLM for servers that reject Basic. NTLM requires the domain/username/password credential and curl in the API/worker image."
                    },
                    "accessType": {
                        "type": "string",
                        "enum": ["delegate", "impersonation", "own"],
                        "default": "delegate",
                        "description": "delegate: credentials access the mailbox; impersonation: ExchangeImpersonation header; own: mailbox is the authenticated account."
                    },
                    "allowedFolders": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Folders the agent may work in: they bound search, the move target and the item tools (mail.attachments.get excepted); empty means inbox only"
                    },
                    "maxResults": { "type": "integer", "minimum": 1, "maximum": 100, "default": 25 },
                    "maxAttachmentBytes": { "type": "integer", "minimum": 1, "default": 10485760 },
                    "allowedRecipients": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Exact addresses, *@domain or * (explicitly anyone). Empty denies sending."
                    }
                },
                "required": ["ewsUrl", "mailbox"]
            }),
            docs_url: Some("https://learn.microsoft.com/exchange/client-developer/exchange-web-services/".into()),
            builtin: true,
        },
        ConnectorManifest {
            slug: "github".into(),
            name: "GitHub".into(),
            version: "0.1.0".into(),
            description: "GitHub issues and repository actions, executed through ORBIT's policy-enforcing tool broker.".into(),
            auth: vec![AuthMethod::ApiToken],
            webhooks: false,
            capabilities: vec![
                capability("issues.list", "List issues", "Lists issues in a repository.", CapabilityEffect::Read),
                capability("issues.get", "Get issue", "Retrieves one issue with comments metadata.", CapabilityEffect::Read),
                capability("issues.comment", "Comment on issue", "Posts a comment to an issue.", CapabilityEffect::Write),
                capability("issues.create", "Create issue", "Creates a new issue.", CapabilityEffect::Write),
                capability("issues.update", "Update issue", "Updates title, body, state, labels or assignees.", CapabilityEffect::Write),
                capability("pulls.list", "List pull requests", "Lists pull requests in a repository.", CapabilityEffect::Read),
                capability("pulls.get", "Get pull request", "Retrieves one pull request.", CapabilityEffect::Read),
                capability("pulls.create", "Create pull request", "Creates a pull request from a branch.", CapabilityEffect::Write),
                capability("checks.list", "List checks", "Lists check runs for a commit or branch.", CapabilityEffect::Read),
                capability("repo.checkout", "Checkout repository", "Clones the configured repository into the execution workspace.", CapabilityEffect::Read),
                capability("repo.commit", "Commit changes", "Commits workspace changes on behalf of the agent.", CapabilityEffect::Write),
                capability("repo.push", "Push branch", "Pushes a workspace branch to the remote repository.", CapabilityEffect::ExternalSideEffect),
                capability(orbit_contracts::proposal::DELIVER, "Commit, push and open pull request", "Commits the workspace changes, pushes them and opens a pull request as one reviewed action. Needs the commit, push and pull request capabilities as well.", CapabilityEffect::ExternalSideEffect),
            ],
            config_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "baseUrl": { "type": "string", "default": "https://api.github.com" },
                    "cloneBaseUrl": { "type": "string", "default": "https://github.com", "description": "Where the repository is cloned from and pushed to" },
                    "allowedRepositories": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional owner/repo allowlist. Empty means any repository the token can access."
                    },
                    "defaultRepository": { "type": "string", "description": "The owner/repo an agent works in when it names none" }
                }
            }),
            docs_url: Some("https://docs.github.com/en/rest".into()),
            builtin: true,
        },
        ConnectorManifest {
            slug: "gitlab".into(),
            name: "GitLab".into(),
            version: "0.3.0".into(),
            description: "GitLab projects, group issue boards, issues, merge requests and pipelines.".into(),
            auth: vec![AuthMethod::OAuth2, AuthMethod::ApiToken],
            webhooks: false,
            capabilities: vec![
                capability("projects.list", "List projects", "Lists accessible projects.", CapabilityEffect::Read),
                capability("group_issues.list", "List group issues", "Lists issues across a GitLab group.", CapabilityEffect::Read),
                capability("boards.list", "List group boards", "Lists issue boards for a GitLab group.", CapabilityEffect::Read),
                capability("issues.list", "List issues", "Lists project issues.", CapabilityEffect::Read),
                capability("issues.get", "Get issue", "Retrieves one issue.", CapabilityEffect::Read),
                capability("issues.create", "Create issue", "Creates an issue.", CapabilityEffect::Write),
                capability("issues.update", "Update issue", "Updates issue metadata, labels or state.", CapabilityEffect::Write),
                capability("issues.comment", "Comment on issue", "Posts a note on an issue.", CapabilityEffect::Write),
                capability("merge_requests.list", "List merge requests", "Lists merge requests.", CapabilityEffect::Read),
                capability("merge_requests.get", "Get merge request", "Reads one merge request.", CapabilityEffect::Read),
                capability("merge_requests.create", "Create merge request", "Opens a merge request.", CapabilityEffect::ExternalSideEffect),
                capability("merge_requests.comment", "Comment on merge request", "Posts a note on a merge request.", CapabilityEffect::Write),
                capability("merge_requests.approve", "Approve merge request", "Approves a merge request.", CapabilityEffect::ExternalSideEffect),
                capability("merge_requests.merge", "Merge merge request", "Merges a merge request.", CapabilityEffect::ExternalSideEffect),
                capability("pipelines.status", "Pipeline status", "Reads pipeline status.", CapabilityEffect::Read),
                capability("repo.checkout", "Checkout repository", "Clones the configured GitLab project.", CapabilityEffect::Read),
                capability("repo.commit", "Commit changes", "Commits workspace changes.", CapabilityEffect::Write),
                capability("repo.push", "Push branch", "Pushes a branch to the GitLab project.", CapabilityEffect::ExternalSideEffect),
                capability(orbit_contracts::proposal::DELIVER, "Commit, push and open merge request", "Commits the workspace changes, pushes them and opens a merge request as one reviewed action. Needs the commit, push and merge request capabilities as well.", CapabilityEffect::ExternalSideEffect),
            ],
            config_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "baseUrl": { "type": "string", "description": "API address of your GitLab, for example https://gitlab.com/api/v4." },
                    "cloneBaseUrl": { "type": "string", "default": "https://gitlab.com" },
                    "deliveryProfile": {
                        "type": "string",
                        "enum": ["gitlab-ce-19.6.4-project-v1"],
                        "description": "Optional GitLab CE project qualification under ADR 0020. Omit to keep deliveries unverified."
                    },
                    "allowedProjects": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional project path (or id) allowlist for project tools and projects.list. Empty means any project the token can access. The work source of an agent team needs the path."
                    },
                    "defaultProject": { "type": "string", "description": "The project path an agent works in when it names none" },
                    "groupId": { "type": "string", "description": "Group path for group issues and boards; group tools may only use this group and allowedGroups" },
                    "allowedGroups": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional further group paths that group tools may name. Without groupId or allowedGroups, group tools are refused."
                    },
                    "boardId": { "type": "integer", "description": "Optional group board id" }
                }
            }),
            docs_url: Some("https://docs.gitlab.com/ee/api/".into()),
            builtin: true,
        },
        ConnectorManifest {
            slug: "kubernetes".into(),
            name: "Kubernetes".into(),
            version: "0.3.0".into(),
            description: "Kubernetes inspection (namespaces, pods, logs, deployments, statefulsets, configmaps, RBAC, secrets, events) and controlled recovery (restart a deployment, delete a pod).".into(),
            auth: vec![AuthMethod::ApiToken],
            webhooks: false,
            capabilities: vec![
                capability("namespaces.list", "List namespaces", "Lists namespaces allowed on the connection.", CapabilityEffect::Read),
                capability("deployments.inventory", "Deployment inventory", "Lists desired template images and replica targets in one namespace, including scaled-to-zero deployments.", CapabilityEffect::Read),
                capability("workloads.inventory", "Workload inventory", "Lists pod container images, runtime identities and coverage in one namespace.", CapabilityEffect::Read),
                capability("pods.list", "List pods", "Lists pods in a namespace with optional selectors.", CapabilityEffect::Read),
                capability("pods.get", "Get pod", "Reads one pod.", CapabilityEffect::Read),
                capability("pods.revision_signals", "Revision log signals", "Classify timestamped logs only for a matching pod UID, template revision and stable container identity.", CapabilityEffect::Read),
                capability("pods.log_signals", "Pod log signals", "Classify bounded timestamped current or previous container logs without exposing raw messages.", CapabilityEffect::Read),
                capability("pods.logs", "Pod logs", "Reads bounded pod logs (current or previous).", CapabilityEffect::Read),
                capability("deployments.list", "List deployments", "Lists deployments in a namespace.", CapabilityEffect::Read),
                capability("deployments.get", "Get deployment", "Reads one deployment.", CapabilityEffect::Read),
                capability("statefulsets.list", "List statefulsets", "Lists statefulsets in a namespace.", CapabilityEffect::Read),
                capability("statefulsets.get", "Get statefulset", "Reads one statefulset.", CapabilityEffect::Read),
                capability("configmaps.list", "List configmaps", "Lists configmaps in a namespace, including their data.", CapabilityEffect::Read),
                capability("configmaps.get", "Get configmap", "Reads one configmap, including its data.", CapabilityEffect::Read),
                capability("roles.list", "List roles", "Lists namespaced RBAC roles.", CapabilityEffect::Read),
                capability("roles.get", "Get role", "Reads one namespaced RBAC role.", CapabilityEffect::Read),
                capability("rolebindings.list", "List role bindings", "Lists namespaced RBAC role bindings.", CapabilityEffect::Read),
                capability("rolebindings.get", "Get role binding", "Reads one namespaced RBAC role binding.", CapabilityEffect::Read),
                capability("secrets.list", "List secrets", "Lists secret metadata in a namespace; secret data is removed.", CapabilityEffect::Read),
                capability("secrets.get", "Get secret", "Reads one Secret, including its base64-encoded data. Grant only where required.", CapabilityEffect::Read),
                capability(
                    "deployments.restart",
                    "Restart deployment",
                    "Triggers a rolling restart by updating the pod template's restartedAt annotation.",
                    CapabilityEffect::ExternalSideEffect,
                ),
                capability(
                    "pods.delete",
                    "Delete pod",
                    "Deletes one pod in an allowed namespace; its Deployment/ReplicaSet recreates it.",
                    CapabilityEffect::ExternalSideEffect,
                ),
                capability("events.list", "List events", "Lists namespace events.", CapabilityEffect::Read),
            ],
            config_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "authMode": { "type": "string", "default": "service_account", "description": "service_account (token) or kubeconfig" },
                    "apiServer": { "type": "string", "default": "https://kubernetes.default.svc", "description": "Required for service_account; ignored for kubeconfig" },
                    "context": { "type": "string", "description": "Kubeconfig context (defaults to current-context)" },
                    "namespaces": { "type": "array", "items": { "type": "string" }, "description": "Namespace allowlist. Empty allows only defaultNamespace; without either, namespaced tools are refused" },
                    "defaultNamespace": { "type": "string", "description": "Namespace used when a tool call omits it" },
                    "allowedResources": { "type": "array", "items": { "type": "string" }, "description": "Resource allowlist: pods, pods/log, deployments, statefulsets, configmaps, roles, rolebindings, secrets, events, namespaces, or * for all. Empty denies every tool" },
                    "caCert": { "type": "string", "description": "Public CA certificate PEM (optional)" },
                    "timeoutSeconds": { "type": "integer", "default": 20 },
                    "maxLogBytes": { "type": "integer", "default": 200000 }
                }
            }),
            docs_url: Some("https://kubernetes.io/docs/reference/kubernetes-api/".into()),
            builtin: true,
        },
        ConnectorManifest {
            slug: "s3".into(),
            name: "S3 / object storage".into(),
            version: "0.1.0".into(),
            description: "Read and write objects in Amazon S3 or RustFS through the tool broker.".into(),
            auth: vec![AuthMethod::ApiToken],
            webhooks: false,
            capabilities: vec![
                capability("buckets.list", "List buckets", "Lists buckets allowed on the connection.", CapabilityEffect::Read),
                capability("objects.list", "List objects", "Lists objects under the connection's key prefix, a page at a time.", CapabilityEffect::Read),
                capability("objects.get", "Get object", "Reads an object, capped by maxObjectBytes.", CapabilityEffect::Read),
                capability("objects.put", "Put object", "Writes or replaces an object, capped by maxObjectBytes.", CapabilityEffect::ExternalSideEffect),
                capability("objects.delete", "Delete object", "Deletes an object.", CapabilityEffect::ExternalSideEffect),
                capability("objects.copy", "Copy object", "Copies an object within the configured buckets.", CapabilityEffect::Write),
            ],
            config_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "provider": { "type": "string", "default": "amazon", "description": "amazon or rustfs" },
                    "endpoint": { "type": "string", "description": "Scheme, host and port, without a path; required for RustFS, optional for Amazon S3" },
                    "region": { "type": "string", "default": "us-east-1" },
                    "allowedBuckets": { "type": "array", "items": { "type": "string" }, "description": "Bucket allowlist. Empty denies every operation; the single entry * allows every bucket the credential can reach." },
                    "defaultBucket": { "type": "string", "description": "Bucket used when a tool omits it" },
                    "keyPrefix": { "type": "string", "description": "Enforced prefix for every object key; end with /" },
                    "pathStyle": { "type": "boolean", "default": false, "description": "Force path-style addressing (normally on for RustFS)" },
                    "maxObjectBytes": { "type": "integer", "default": 10485760, "description": "Read/write size cap" }
                }
            }),
            docs_url: Some("https://docs.aws.amazon.com/AmazonS3/latest/API/".into()),
            builtin: true,
        },
        ConnectorManifest {
            slug: "x".into(),
            name: "X".into(),
            version: "0.2.0".into(),
            description: "X/Twitter: search recent posts and publish posts with a user-context token.".into(),
            auth: vec![AuthMethod::OAuth2, AuthMethod::ApiToken],
            webhooks: false,
            capabilities: vec![
                capability(
                    "posts.search",
                    "Search posts",
                    "Searches recent posts during context hydration. An app-only bearer token is sufficient.",
                    CapabilityEffect::Read,
                ),
                capability_with_input_schema(
                    "posts.create",
                    "Publish a post",
                    "Publishes a post or reply. Requires a user-context access token with tweet.write; app-only bearer tokens cannot post.",
                    CapabilityEffect::ExternalSideEffect,
                    x_posts_create_input_schema(),
                ),
            ],
            config_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "baseUrl": {
                        "type": "string",
                        "default": "https://api.x.com/2",
                        "description": "X API v2 base URL. The stored credential is sent as a user-context bearer token."
                    },
                    "query": {
                        "type": "string",
                        "description": "Default query for posts.search hydration."
                    }
                }
            }),
            docs_url: Some("https://developer.x.com/en/docs".into()),
            builtin: true,
        },
        ConnectorManifest {
            slug: "webhook".into(),
            name: "Generic webhook".into(),
            version: "0.1.0".into(),
            description: "Outbound JSON webhooks. Agents cannot call this connector yet, and \
                          inbound webhooks are not implemented; to post run results to a URL, \
                          use a webhook output."
                .into(),
            auth: vec![AuthMethod::HmacWebhook, AuthMethod::None],
            // Inbound webhooks are not implemented yet (AGENTS.md, Phase 2).
            webhooks: false,
            capabilities: vec![capability(
                "request.send",
                "Send request",
                "Sends an outbound HTTP request.",
                CapabilityEffect::ExternalSideEffect,
            )],
            config_schema: serde_json::json!({
                "type": "object",
                "properties": { "url": { "type": "string" } }
            }),
            docs_url: None,
            builtin: true,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ADR 0023: a work contract names actions as `connector.capability` with the
    /// effect of the connector's manifest. The examples and the contracts read from
    /// code-host records must name capabilities that exist, with that effect.
    #[test]
    fn work_contract_actions_are_capabilities_of_the_builtin_connectors() {
        use orbit_contracts::work_contract::{Actor, SourceRef, WorkContract};
        use orbit_domain::work::{CodeHost, CodeHostKind, RepositoryRef, WorkItemRef};
        let manifests = builtin_manifests();
        let effect_of = |name: &str| {
            let (connector, capability) = name.split_once('.').expect(name);
            manifests
                .iter()
                .find(|manifest| manifest.slug == connector)
                .and_then(|manifest| manifest.capability(capability))
                .map(|found| found.effect)
        };
        let mut checked = 0;
        let mut check = |contract: &WorkContract, from: &str| {
            for action in &contract.actions {
                assert_eq!(
                    effect_of(&action.capability),
                    Some(action.effect),
                    "{from}: {}",
                    action.capability
                );
                checked += 1;
            }
        };
        let fixtures = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../orbit-contracts/tests/fixtures/work-v1"
        );
        for name in [
            "scheduled-report",
            "health-investigation",
            "approved-recovery",
            "code-read-only",
            "code-tested-change",
        ] {
            let text = std::fs::read_to_string(format!("{fixtures}/{name}.json")).unwrap();
            check(&serde_json::from_str(&text).unwrap(), name);
        }
        // What `of_binding` and `of_v1` write for a tested change on each code host.
        let tenant = uuid::Uuid::from_u128(1);
        for (kind, base, path) in [
            (CodeHostKind::Github, "https://api.github.com", "acme/app"),
            (
                CodeHostKind::Gitlab,
                "https://gitlab.example.test/api/v4",
                "acme/platform/api",
            ),
        ] {
            let host = CodeHost::from_api_base(kind, base).unwrap();
            let item =
                WorkItemRef::new(tenant, RepositoryRef::new(host, Some(7), path).unwrap(), 12)
                    .unwrap();
            let v1 = orbit_contracts::binding::V1Binding {
                work: item,
                goal: orbit_contracts::binding::Goal::TestedChange {
                    base_branch: "main".into(),
                    head_prefix: "orbit/".into(),
                    required_checks: vec![],
                },
                connection_id: uuid::Uuid::from_u128(2),
            };
            let contract = WorkContract::of_v1(
                &v1,
                uuid::Uuid::from_u128(3),
                SourceRef::Manual {
                    requested_by: uuid::Uuid::from_u128(4),
                },
                uuid::Uuid::from_u128(4),
                Actor::Agent {
                    id: uuid::Uuid::from_u128(5),
                },
            )
            .unwrap();
            assert_eq!(contract.actions.len(), 2);
            check(&contract, kind.as_str());
        }
        assert_eq!(
            checked, 11,
            "three reads, two of a recovery, and two writes three times"
        );
    }

    #[test]
    fn x_advertises_search_and_user_context_posting() {
        let x = builtin_manifests()
            .into_iter()
            .find(|manifest| manifest.slug == "x")
            .expect("X manifest");
        assert_eq!(
            x.capability("posts.search").unwrap().effect,
            CapabilityEffect::Read
        );
        let create = x
            .capability("posts.create")
            .expect("posts.create is implemented");
        assert_eq!(create.effect, CapabilityEffect::ExternalSideEffect);
        assert_eq!(create.input_schema, x_posts_create_input_schema());
        assert!(create.description.contains("user-context"));
        assert!(create.description.contains("tweet.write"));
    }
}
