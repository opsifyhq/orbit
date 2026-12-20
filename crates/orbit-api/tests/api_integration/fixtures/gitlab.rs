//! A controlled GitLab: one instance with projects, issues, labels and notes, recording every write.

use crate::*;

/// #695: a stand-in for one GitLab instance: projects by path or id, issues with
/// labels, and notes. It records every request that changes something.
#[derive(Clone, Default)]
pub(crate) struct GitlabIntentFixture {
    pub(crate) state: Arc<std::sync::Mutex<GitlabIntentState>>,
    pub(crate) addr: Arc<std::sync::OnceLock<std::net::SocketAddr>>,
}

#[derive(Default)]
pub(crate) struct GitlabIntentState {
    /// What a project lookup answers with: `None` is 404.
    pub(crate) projects: std::collections::BTreeMap<String, Option<(u64, String)>>,
    pub(crate) labels: std::collections::BTreeMap<(String, u64), Vec<String>>,
    /// Method, path and body of every request that is not a read.
    pub(crate) writes: Vec<(String, String, Value)>,
    /// Path of every read.
    pub(crate) reads: Vec<String>,
    pub(crate) lookups: usize,
    /// When set, every project lookup answers with this status.
    pub(crate) lookup_status: Option<u16>,
    /// #698: fields of the project answer to replace; a null removes the field. By
    /// default the default branch is `main` and referenced issues close automatically.
    pub(crate) version: Option<Value>,
    pub(crate) project_extra: Option<Value>,
    /// Branch heads, merge requests as the list returns them, and the issues each
    /// merge request would close.
    pub(crate) branches: std::collections::BTreeMap<String, String>,
    pub(crate) merge_requests: Vec<Value>,
    pub(crate) closes: std::collections::BTreeMap<u64, Value>,
    /// Merge requests per page; 0 is 100.
    pub(crate) page_size: usize,
    /// A read whose path ends with the text answers with this status.
    pub(crate) fail: Option<(String, u16)>,
    /// The same for a write. The write is still recorded as sent, and changes nothing.
    pub(crate) fail_write: Option<(String, u16)>,
    /// When set, the token every read must carry; reads without it are listed.
    pub(crate) token: Option<String>,
    pub(crate) untokened: Vec<String>,
}

impl GitlabIntentFixture {
    pub(crate) const PROJECT: &'static str = "acme/platform/api";
    pub(crate) const PROJECT_ID: u64 = 4711;

    pub(crate) async fn start() -> Self {
        let fixture = Self::default();
        {
            let mut state = fixture.state.lock().unwrap();
            let known = Some((Self::PROJECT_ID, Self::PROJECT.to_string()));
            state.projects.insert(Self::PROJECT.into(), known.clone());
            state.projects.insert(Self::PROJECT_ID.to_string(), known);
        }
        let shared = fixture.state.clone();
        let mock = axum::Router::new().fallback(move |request: axum::extract::Request| {
            let shared = shared.clone();
            async move {
                use axum::response::IntoResponse;
                let method = request.method().clone();
                let path = request.uri().path().to_string();
                let query = request.uri().query().unwrap_or_default().to_string();
                let sent = request
                    .headers()
                    .get("private-token")
                    .and_then(|value| value.to_str().ok())
                    .map(str::to_owned);
                let body = axum::body::to_bytes(request.into_body(), 1 << 20)
                    .await
                    .unwrap_or_default();
                let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                let mut state = shared.lock().unwrap();
                if path == "/api/v4/version" && method == axum::http::Method::GET && sent.is_some()
                {
                    return axum::Json(state.version.clone().unwrap_or_default()).into_response();
                }
                let missing = || {
                    (
                        StatusCode::NOT_FOUND,
                        axum::Json(json!({"message": "404 Project Not Found"})),
                    )
                        .into_response()
                };
                if method == axum::http::Method::GET && path.starts_with("/api/v4/groups/") {
                    state.lookups += 1;
                    if state.token.is_some() && state.token != sent {
                        return StatusCode::UNAUTHORIZED.into_response();
                    }
                    if let Some(status) = state.lookup_status {
                        return StatusCode::from_u16(status).unwrap().into_response();
                    }
                    if !matches!(
                        path.as_str(),
                        "/api/v4/groups/acme%2Fplatform"
                            | "/api/v4/groups/42"
                            | "/api/v4/groups/43"
                    ) {
                        return missing();
                    }
                    return axum::Json(json!({"id":42,"full_path":"acme/platform"}))
                        .into_response();
                }
                let Some(rest) = path.strip_prefix("/api/v4/projects/") else {
                    return missing();
                };
                let segments: Vec<String> =
                    rest.split('/').map(|s| s.replace("%2F", "/")).collect();
                let project = segments[0].clone();
                if method != axum::http::Method::GET {
                    state
                        .writes
                        .push((method.to_string(), path.clone(), body.clone()));
                    if let Some((_, status)) = state
                        .fail_write
                        .as_ref()
                        .filter(|(end, _)| path.ends_with(end))
                    {
                        return (
                            StatusCode::from_u16(*status).unwrap(),
                            axum::Json(json!({"message": "fixture"})),
                        )
                            .into_response();
                    }
                } else {
                    state.reads.push(path.clone());
                    if state.token.is_some() && state.token != sent {
                        state.untokened.push(path.clone());
                    }
                    if let Some((_, status)) =
                        state.fail.as_ref().filter(|(end, _)| path.ends_with(end))
                    {
                        return (
                            StatusCode::from_u16(*status).unwrap(),
                            axum::Json(json!({"message": "fixture"})),
                        )
                            .into_response();
                    }
                }
                match (method.as_str(), &segments[1..]) {
                    // Provider CI: a green pipeline. Nothing in ORBIT may read it as
                    // proof of a check (#696).
                    ("GET", [.., pipelines]) if pipelines == "pipelines" => {
                        axum::Json(json!([{"id": 1, "status": "success", "sha": "f".repeat(40)}]))
                            .into_response()
                    }
                    ("GET", []) => {
                        state.lookups += 1;
                        if let Some(status) = state.lookup_status {
                            return (
                                StatusCode::from_u16(status).unwrap(),
                                axum::Json(json!({"message": "fixture"})),
                            )
                                .into_response();
                        }
                        match state.projects.get(&project).cloned().flatten() {
                            Some((id, path)) => {
                                let mut answer = json!({"id": id, "path_with_namespace": path,
                                    "default_branch": "main",
                                    "autoclose_referenced_issues": true});
                                let extra = state.project_extra.clone().unwrap_or(json!({}));
                                for (key, value) in extra.as_object().unwrap() {
                                    if value.is_null() {
                                        answer.as_object_mut().unwrap().remove(key);
                                    } else {
                                        answer[key] = value.clone();
                                    }
                                }
                                axum::Json(answer).into_response()
                            }
                            None => missing(),
                        }
                    }
                    ("GET", [repository, branches, name])
                        if repository == "repository" && branches == "branches" =>
                    {
                        match state.branches.get(name) {
                            Some(sha) => axum::Json(json!({"name": name, "commit": {"id": sha}}))
                                .into_response(),
                            None => missing(),
                        }
                    }
                    // Every merge request of one source branch, a page at a time, with
                    // `x-next-page` and no totals.
                    ("GET", [requests]) if requests == "merge_requests" => {
                        let param = |name: &str| {
                            query.split('&').find_map(|pair| {
                                pair.strip_prefix(name)?
                                    .strip_prefix('=')
                                    .map(|v| v.replace("%2F", "/"))
                            })
                        };
                        assert_eq!(param("state").as_deref(), Some("all"), "{query}");
                        let branch = param("source_branch");
                        let page: usize = param("page").and_then(|p| p.parse().ok()).unwrap_or(1);
                        let size = match state.page_size {
                            0 => 100,
                            size => size,
                        };
                        let all: Vec<Value> = state
                            .merge_requests
                            .iter()
                            .filter(|mr| branch.as_deref().is_none_or(|b| mr["source_branch"] == b))
                            .cloned()
                            .collect();
                        let next = if page * size < all.len() {
                            (page + 1).to_string()
                        } else {
                            String::new()
                        };
                        let listed: Vec<Value> =
                            all.into_iter().skip((page - 1) * size).take(size).collect();
                        ([("x-next-page", next)], axum::Json(listed)).into_response()
                    }
                    ("GET", [requests, iid, closes])
                        if requests == "merge_requests" && closes == "closes_issues" =>
                    {
                        let iid: u64 = iid.parse().unwrap();
                        axum::Json(state.closes.get(&iid).cloned().unwrap_or(json!([])))
                            .into_response()
                    }
                    (verb, [issues, iid]) if issues == "issues" => {
                        let iid: u64 = iid.parse().unwrap();
                        // An issue addressed by the project's id is the same issue.
                        let project = match state.projects.get(&project) {
                            Some(Some((_, path))) => path.clone(),
                            _ => project.clone(),
                        };
                        let labels = state
                            .labels
                            .entry((project.clone(), iid))
                            .or_insert_with(|| vec!["agent-in-progress".into(), "keep".into()]);
                        if verb == "PUT" {
                            let list = |name: &str| -> Vec<String> {
                                body[name]
                                    .as_str()
                                    .unwrap_or_default()
                                    .split(',')
                                    .filter(|label| !label.is_empty())
                                    .map(str::to_string)
                                    .collect()
                            };
                            let (add, remove) = (list("add_labels"), list("remove_labels"));
                            labels.retain(|label| !remove.contains(label));
                            for label in add {
                                if !labels.contains(&label) {
                                    labels.push(label);
                                }
                            }
                        }
                        axum::Json(json!({"iid": iid, "state": "opened", "title": "t",
                            "labels": labels.clone()}))
                        .into_response()
                    }
                    ("POST", [issues, _, notes]) if issues == "issues" && notes == "notes" => {
                        (StatusCode::CREATED, axum::Json(json!({"id": 1}))).into_response()
                    }
                    _ => missing(),
                }
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        fixture.addr.set(listener.local_addr().unwrap()).unwrap();
        tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
        fixture
    }

    pub(crate) fn origin(&self) -> String {
        format!("http://{}", self.addr.get().unwrap())
    }

    /// A team with a GitLab work source that only this test starts items for.
    pub(crate) async fn team(&self, app: &TestApp, policy: Option<&Value>) -> (Uuid, Uuid) {
        self.team_for(app, policy, None).await
    }

    /// The same for a group source when `group` is given, and for a project otherwise.
    pub(crate) async fn team_for(
        &self,
        app: &TestApp,
        policy: Option<&Value>,
        group: Option<&str>,
    ) -> (Uuid, Uuid) {
        let gitlab = app
            .store
            .get_connector_by_slug(app.org_id, "gitlab")
            .await
            .unwrap()
            .unwrap();
        let connection = app
            .store
            .create_connection(
                app.org_id,
                gitlab.id,
                &format!("gitlab-intent-{}", Uuid::now_v7()),
                &json!({ "baseUrl": format!("{}/api/v4", self.origin()) }),
                &[],
                None,
                None,
            )
            .await
            .unwrap()
            .id;
        let mut source = json!({
            "provider": "gitlab", "enabled": true, "connectionId": connection,
            "project": Self::PROJECT, "labels": ["ready"], "pollSeconds": 86400,
            "maxAttempts": 3
        });
        if let Some(policy) = policy {
            source["completionPolicy"] = policy.clone();
        }
        if let Some(group) = group {
            source.as_object_mut().unwrap().remove("project");
            source["groupId"] = json!(group);
        }
        let team = make_team(app, vec![app.agent_id], json!({ "workSource": source })).await;
        sqlx::query("UPDATE agent_teams SET last_poll_at = now() WHERE id = $1")
            .bind(team)
            .execute(&raw_pool().await)
            .await
            .unwrap();
        (team, connection)
    }

    pub(crate) fn labels(&self, iid: u64) -> Vec<String> {
        self.state
            .lock()
            .unwrap()
            .labels
            .get(&(Self::PROJECT.to_string(), iid))
            .cloned()
            .unwrap_or_default()
    }

    pub(crate) fn writes(&self) -> Vec<(String, String, Value)> {
        self.state.lock().unwrap().writes.clone()
    }
}
