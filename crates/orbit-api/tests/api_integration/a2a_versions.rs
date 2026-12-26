//! A2A protocol versions (#990): a request is read and answered in the version it names,
//! with that version's method names and JSON shapes. A stream carries JSON-RPC responses
//! that a client of that version can follow to the end of the run (#991).

use super::*;

/// What one protocol version calls its methods and values.
#[derive(Clone, Copy)]
struct Dialect {
    /// The `A2A-Version` request header, if any is sent.
    header: Option<&'static str>,
    /// The version the response names.
    answers: &'static str,
    send: &'static str,
    get: &'static str,
    cancel: &'static str,
    stream: &'static str,
    subscribe: &'static str,
    /// The method names of the other version.
    foreign: [&'static str; 5],
    submitted: &'static str,
    completed: &'static str,
    canceled: &'static str,
    agent_role: &'static str,
}

const V03: Dialect = Dialect {
    header: None,
    answers: "0.3.0",
    send: "message/send",
    get: "tasks/get",
    cancel: "tasks/cancel",
    stream: "message/stream",
    subscribe: "tasks/resubscribe",
    foreign: [
        "SendMessage",
        "SendStreamingMessage",
        "GetTask",
        "CancelTask",
        "SubscribeToTask",
    ],
    submitted: "submitted",
    completed: "completed",
    canceled: "canceled",
    agent_role: "agent",
};

const V10: Dialect = Dialect {
    header: Some("1.0"),
    answers: "1.0.0",
    send: "SendMessage",
    get: "GetTask",
    cancel: "CancelTask",
    stream: "SendStreamingMessage",
    subscribe: "SubscribeToTask",
    foreign: [
        "message/send",
        "message/stream",
        "tasks/get",
        "tasks/cancel",
        "tasks/resubscribe",
    ],
    submitted: "TASK_STATE_SUBMITTED",
    completed: "TASK_STATE_COMPLETED",
    canceled: "TASK_STATE_CANCELED",
    agent_role: "ROLE_AGENT",
};

impl Dialect {
    fn is_v1(&self) -> bool {
        self.answers == "1.0.0"
    }

    fn text_part(&self, text: &str) -> Value {
        if self.is_v1() {
            json!({ "text": text })
        } else {
            json!({ "kind": "text", "text": text })
        }
    }

    fn message(&self, message_id: &str, text: &str) -> Value {
        if self.is_v1() {
            json!({ "messageId": message_id, "role": "ROLE_USER", "parts": [self.text_part(text)] })
        } else {
            json!({ "kind": "message", "messageId": message_id, "role": "user",
                    "parts": [self.text_part(text)] })
        }
    }

    /// The task in the answer to a sent message, or in the first event of a stream.
    fn sent_task<'a>(&self, body: &'a Value) -> &'a Value {
        if self.is_v1() {
            &body["result"]["task"]
        } else {
            &body["result"]
        }
    }

    /// The update a stream event holds, after checking it says which kind it is the way
    /// this version does: 0.3 in `kind`, 1.0 in the name of its only member.
    fn update<'a>(&self, event: &'a Value, kind: &str, member: &str) -> &'a Value {
        let result = &event["result"];
        if self.is_v1() {
            let members: Vec<&String> = result.as_object().unwrap().keys().collect();
            assert_eq!(members, [member], "{event}");
            assert!(!event.to_string().contains("\"kind\""), "{event}");
            assert!(result[member].get("final").is_none(), "{event}");
            &result[member]
        } else {
            assert_eq!(result["kind"], kind, "{event}");
            result
        }
    }
}

/// An event stream that is read one event at a time, while the run changes under it.
struct Followed {
    body: Body,
    unread: String,
}

impl Followed {
    /// Opens a stream with one JSON-RPC call and checks it is one, of this version.
    async fn open(router: &axum::Router, path: &str, dialect: Dialect, call: Value) -> Self {
        let mut request = post(path, call);
        if let Some(version) = dialect.header {
            request
                .headers_mut()
                .insert("a2a-version", version.parse().unwrap());
        }
        let response = router.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["content-type"], "text/event-stream");
        assert_eq!(response.headers()["a2a-version"], dialect.answers);
        Self {
            body: response.into_body(),
            unread: String::new(),
        }
    }

    /// The JSON of the next event, or nothing once the stream has ended. Every event is
    /// a JSON-RPC response to request `id`, and none has an event name: a client reads
    /// the data lines alone.
    async fn next(&mut self, id: u64) -> Option<Value> {
        loop {
            if let Some(end) = self.unread.find("\n\n") {
                let event: String = self.unread.drain(..end + 2).collect();
                assert!(!event.contains("event:"), "{event}");
                let data: Vec<&str> = event
                    .lines()
                    .filter_map(|line| line.strip_prefix("data:"))
                    .collect();
                if data.is_empty() {
                    continue; // a keep-alive comment
                }
                let json: Value = serde_json::from_str(&data.join("\n")).expect("JSON data");
                assert_eq!(json["jsonrpc"], "2.0", "{json}");
                assert_eq!(json["id"], id, "{json}");
                assert!(
                    json.get("result").is_some() != json.get("error").is_some(),
                    "{json}"
                );
                return Some(json);
            }
            let frame = tokio::time::timeout(std::time::Duration::from_secs(10), self.body.frame())
                .await
                .expect("the stream stalled")?
                .unwrap();
            if let Ok(data) = frame.into_data() {
                self.unread.push_str(std::str::from_utf8(&data).unwrap());
            }
        }
    }
}

/// A request under an `A2A-Version` header. Answers the HTTP status, the version the
/// response names and the body.
async fn versioned(
    router: &axum::Router,
    mut request: Request<Body>,
    version: Option<&str>,
) -> (StatusCode, String, Value) {
    if let Some(version) = version {
        request
            .headers_mut()
            .insert("a2a-version", version.parse().unwrap());
    }
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let named = response
        .headers()
        .get("a2a-version")
        .map(|value| value.to_str().unwrap().to_string())
        .unwrap_or_default();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        named,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

fn rpc(id: u64, method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

async fn publish(app: &TestApp, path: &str) {
    let (status, body) = send(&app.router, post(path, json!({ "enabled": true }))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn each_version_is_served_in_its_own_methods_and_shapes() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let agent = app.agent_id;
    publish(&app, &format!("/api/v1/agents/{agent}/a2a")).await;
    let path = format!("/a2a/agents/{agent}");
    let pool = raw_pool().await;

    for dialect in [
        V03,
        Dialect {
            header: Some("0.3"),
            ..V03
        },
        V10,
        Dialect {
            header: Some("1.0.0"),
            ..V10
        },
    ] {
        let case = format!("A2A-Version {:?}", dialect.header);
        let call = |id: u64, method: &'static str, params: Value| {
            let path = path.clone();
            let router = app.router.clone();
            async move {
                let (status, named, body) = versioned(
                    &router,
                    post(&path, rpc(id, method, params)),
                    dialect.header,
                )
                .await;
                assert_eq!(status, StatusCode::OK, "{method}: {body}");
                assert_eq!(named, dialect.answers, "{method}");
                assert_eq!(body["jsonrpc"], "2.0", "{method}: {body}");
                assert_eq!(body["id"], id, "{method}: {body}");
                body
            }
        };

        // Send: the task comes back in this version's shape.
        let message_id = Uuid::now_v7().to_string();
        let message = dialect.message(&message_id, "hello there");
        let sent = call(1, dialect.send, json!({ "message": message })).await;
        let task = dialect.sent_task(&sent);
        let task_id = task["id"].as_str().unwrap_or_default().to_string();
        assert!(task_id.starts_with("agent:"), "{case}: {sent}");
        assert_eq!(task["status"]["state"], dialect.submitted, "{case}");
        if dialect.is_v1() {
            assert!(!sent.to_string().contains("\"kind\""), "{case}: {sent}");
        } else {
            assert_eq!(task["kind"], "task", "{case}");
        }

        // The same message again is the same task.
        let again = call(2, dialect.send, json!({ "message": message })).await;
        assert_eq!(dialect.sent_task(&again)["id"], task_id.as_str(), "{case}");

        // Get answers the task itself, in both versions.
        let got = call(3, dialect.get, json!({ "id": task_id })).await;
        assert_eq!(got["result"]["id"], task_id.as_str(), "{case}: {got}");
        assert_eq!(got["result"]["status"]["state"], dialect.submitted);

        // A finished run carries its output as a message and as an artifact.
        let execution: Uuid = task_id.rsplit(':').next().unwrap().parse().unwrap();
        sqlx::query(
            "UPDATE executions SET status = 'succeeded', output = $2, finished_at = now() \
             WHERE id = $1",
        )
        .bind(execution)
        .bind(json!({ "text": "all done" }))
        .execute(&pool)
        .await
        .unwrap();
        let done = call(4, dialect.get, json!({ "id": task_id })).await;
        let result = &done["result"];
        assert_eq!(result["status"]["state"], dialect.completed, "{case}");
        assert_eq!(result["status"]["message"]["role"], dialect.agent_role);
        let part = dialect.text_part("all done");
        assert_eq!(
            result["status"]["message"]["parts"],
            json!([part]),
            "{case}"
        );
        assert_eq!(result["artifacts"][0]["parts"], json!([part]), "{case}");
        assert_eq!(result["kind"].is_null(), dialect.is_v1(), "{case}: {done}");
        assert_eq!(
            done.to_string().contains("\"kind\""),
            !dialect.is_v1(),
            "{case}: {done}"
        );

        // Cancel answers the cancelled task itself.
        let other = dialect.message(&Uuid::now_v7().to_string(), "never mind");
        let sent = call(5, dialect.send, json!({ "message": other })).await;
        let other_id = dialect.sent_task(&sent)["id"].as_str().unwrap().to_string();
        let cancelled = call(6, dialect.cancel, json!({ "id": other_id })).await;
        assert_eq!(cancelled["result"]["id"], other_id.as_str(), "{case}");
        assert_eq!(cancelled["result"]["status"]["state"], dialect.canceled);

        // A name of no version, and the names of the other version, are not methods here.
        // They start nothing and cancel nothing.
        let runs = || async {
            sqlx::query_as::<_, (i64, i64)>(
                "SELECT count(*), count(*) FILTER (WHERE status = 'cancelled') \
                 FROM executions WHERE agent_id = $1",
            )
            .bind(agent)
            .fetch_one(&pool)
            .await
            .unwrap()
        };
        let before = runs().await;
        let unknown = call(7, "tasks/nope", json!({})).await;
        assert_eq!(unknown["error"]["code"], -32601, "{case}: {unknown}");
        for method in dialect.foreign {
            let message = dialect.message(&Uuid::now_v7().to_string(), "wrong dialect");
            let params = json!({ "id": task_id, "message": message });
            let refused = call(8, method, params).await;
            assert_eq!(refused["error"]["code"], -32601, "{method}: {refused}");
            assert!(refused.get("result").is_none(), "{method}: {refused}");
        }
        assert_eq!(runs().await, before, "{case}");

        let legacy = dialect.message(&Uuid::now_v7().to_string(), "old client");
        let legacy = call(9, "tasks/send", json!({ "message": legacy })).await;
        if dialect.is_v1() {
            assert_eq!(legacy["error"]["code"], -32601, "{case}: {legacy}");
            // 1.0 names the operations this server knows but does not offer.
            for (method, code) in [
                ("ListTasks", -32004),
                ("GetExtendedAgentCard", -32004),
                ("CreateTaskPushNotificationConfig", -32003),
                ("GetTaskPushNotificationConfig", -32003),
                ("ListTaskPushNotificationConfigs", -32003),
                ("DeleteTaskPushNotificationConfig", -32003),
            ] {
                let answer = call(10, method, json!({})).await;
                assert_eq!(answer["error"]["code"], code, "{method}: {answer}");
            }
        } else {
            assert!(
                legacy["result"]["id"]
                    .as_str()
                    .is_some_and(|id| id.starts_with("agent:")),
                "{case}: {legacy}"
            );
        }
    }

    // One message id is one task, whichever version sends it.
    let message_id = Uuid::now_v7().to_string();
    let (_, _, first) = versioned(
        &app.router,
        post(
            &path,
            rpc(
                1,
                V03.send,
                json!({ "message": V03.message(&message_id, "once") }),
            ),
        ),
        V03.header,
    )
    .await;
    let (_, _, second) = versioned(
        &app.router,
        post(
            &path,
            rpc(
                1,
                V10.send,
                json!({ "message": V10.message(&message_id, "once") }),
            ),
        ),
        V10.header,
    )
    .await;
    assert!(first["result"]["id"].is_string(), "{first}");
    assert_eq!(first["result"]["id"], second["result"]["task"]["id"]);
}

#[tokio::test]
async fn a_team_answers_in_the_version_asked_for() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let team = make_team(&app, vec![app.agent_id], json!({})).await;
    publish(&app, &format!("/api/v1/agent-teams/{team}/a2a")).await;
    let path = format!("/a2a/teams/{team}/invoke");
    let message = V10.message(&Uuid::now_v7().to_string(), "do the work");
    let (status, named, sent) = versioned(
        &app.router,
        post(&path, rpc(1, V10.send, json!({ "message": message }))),
        V10.header,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{sent}");
    assert_eq!(named, "1.0.0");
    let task = &sent["result"]["task"];
    let task_id = task["id"].as_str().unwrap_or_default();
    assert!(task_id.starts_with("team:"), "{sent}");
    // A team run is already running when it is answered.
    assert_eq!(task["status"]["state"], "TASK_STATE_WORKING", "{sent}");
    assert!(!sent.to_string().contains("\"kind\""), "{sent}");
    let (status, _, cancelled) = versioned(
        &app.router,
        post(&path, rpc(2, V10.cancel, json!({ "id": task_id }))),
        V10.header,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cancelled}");
    assert_eq!(
        cancelled["result"]["status"]["state"],
        "TASK_STATE_CANCELED"
    );
}

#[tokio::test]
async fn the_card_names_both_versions_in_the_shape_asked_for() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let agent = app.agent_id;
    publish(&app, &format!("/api/v1/agents/{agent}/a2a")).await;
    let path = format!("/a2a/agents/{agent}/.well-known/agent-card.json");
    let endpoint = |card: &Value| card["supportedInterfaces"][0]["url"].clone();

    // No header is 0.3: the card a 0.3 client reads, which also names the 1.0 interface.
    let (status, named, card) = versioned(&app.router, get(&path), None).await;
    assert_eq!(status, StatusCode::OK, "{card}");
    assert_eq!(named, "0.3.0");
    assert_eq!(card["protocolVersion"], "0.3.0");
    assert_eq!(card["preferredTransport"], "JSONRPC");
    assert_eq!(card["capabilities"]["streaming"], true, "{card}");
    assert_eq!(card["capabilities"]["pushNotifications"], false, "{card}");
    assert_eq!(card["security"], json!([{ "bearer": [] }]));
    assert_eq!(card["securitySchemes"]["bearer"]["type"], "http");
    assert!(card["url"]
        .as_str()
        .unwrap()
        .ends_with(&format!("/a2a/agents/{agent}/invoke")));
    assert_eq!(
        card["supportedInterfaces"],
        json!([
            { "url": card["url"], "protocolBinding": "JSONRPC", "protocolVersion": "0.3" },
            { "url": card["url"], "protocolBinding": "JSONRPC", "protocolVersion": "1.0" },
        ])
    );

    // 1.0: the 1.0 card, without the fields 1.0 dropped or renamed.
    for header in ["1.0", "1.0.0"] {
        let (status, named, v1) = versioned(&app.router, get(&path), Some(header)).await;
        assert_eq!(status, StatusCode::OK, "{v1}");
        assert_eq!(named, "1.0.0");
        assert_eq!(endpoint(&v1), card["url"]);
        assert_eq!(v1["supportedInterfaces"][0]["protocolVersion"], "1.0");
        assert_eq!(v1["supportedInterfaces"][1]["protocolVersion"], "0.3");
        for dropped in ["url", "protocolVersion", "preferredTransport", "security"] {
            assert!(v1.get(dropped).is_none(), "{dropped}: {v1}");
        }
        assert_eq!(
            v1["capabilities"],
            json!({ "streaming": true, "pushNotifications": false })
        );
        assert_eq!(
            v1["securitySchemes"],
            json!({ "bearer": { "httpAuthSecurityScheme": { "scheme": "bearer" } } })
        );
        assert_eq!(
            v1["securityRequirements"],
            json!([{ "schemes": { "bearer": { "list": [] } } }])
        );
        assert_eq!(v1["name"], card["name"]);
    }

    // A version this server does not speak is refused, for the card and for a call.
    let (status, _, body) = versioned(&app.router, get(&path), Some("2.0")).await;
    assert_envelope(status, &body, StatusCode::BAD_REQUEST, "bad_request");
    let (status, _, body) = versioned(
        &app.router,
        post(
            &format!("/a2a/agents/{agent}"),
            rpc(1, "SendMessage", json!({})),
        ),
        Some("2.0"),
    )
    .await;
    assert_envelope(status, &body, StatusCode::BAD_REQUEST, "bad_request");
}

/// #991: a stream is a sequence of JSON-RPC responses: the task once, then each change of
/// its status and the output of a completed run, and it ends with the run.
#[tokio::test]
async fn a_stream_carries_json_rpc_responses_until_the_run_ends() {
    let Some(app) = test_app(true).await else {
        return;
    };
    let agent = app.agent_id;
    let publication = format!("/api/v1/agents/{agent}/a2a");
    publish(&app, &publication).await;
    let path = format!("/a2a/agents/{agent}");
    let pool = raw_pool().await;
    let finish = |task_id: String| {
        let pool = pool.clone();
        async move {
            let execution: Uuid = task_id.rsplit(':').next().unwrap().parse().unwrap();
            sqlx::query(
                "UPDATE executions SET status = 'succeeded', output = $2, finished_at = now() \
                 WHERE id = $1",
            )
            .bind(execution)
            .bind(json!({ "text": "all done" }))
            .execute(&pool)
            .await
            .unwrap();
        }
    };

    for dialect in [V03, V10] {
        let case = format!("A2A {}", dialect.answers);
        let new_task = || async {
            let message = dialect.message(&Uuid::now_v7().to_string(), "follow me");
            let call = rpc(1, dialect.send, json!({ "message": message }));
            let (_, _, sent) = versioned(&app.router, post(&path, call), dialect.header).await;
            dialect.sent_task(&sent)["id"].as_str().unwrap().to_string()
        };

        // Send and follow: the task comes first, in the answer's own shape.
        let message = dialect.message(&Uuid::now_v7().to_string(), "follow me");
        let call = rpc(41, dialect.stream, json!({ "message": message }));
        let mut stream = Followed::open(&app.router, &path, dialect, call).await;
        let first = stream.next(41).await.expect("the task");
        let task = dialect.sent_task(&first);
        let task_id = task["id"].as_str().unwrap_or_default().to_string();
        assert!(task_id.starts_with("agent:"), "{case}: {first}");
        assert_eq!(task["status"]["state"], dialect.submitted, "{case}");
        assert_eq!(task["kind"].is_null(), dialect.is_v1(), "{case}: {first}");

        // The run completes: its output, then its last status, then the stream ends.
        finish(task_id.clone()).await;
        let event = stream.next(41).await.expect("the output");
        let output = dialect.update(&event, "artifact-update", "artifactUpdate");
        assert_eq!(output["taskId"], task_id.as_str(), "{case}: {event}");
        assert_eq!(output["contextId"], task["contextId"], "{case}: {event}");
        assert_eq!(output["lastChunk"], true, "{case}: {event}");
        assert_eq!(
            output["artifact"]["parts"],
            json!([dialect.text_part("all done")]),
            "{case}: {event}"
        );
        let event = stream.next(41).await.expect("the last status");
        let status = dialect.update(&event, "status-update", "statusUpdate");
        assert_eq!(status["taskId"], task_id.as_str(), "{case}: {event}");
        assert_eq!(status["contextId"], task["contextId"], "{case}: {event}");
        assert_eq!(status["status"]["state"], dialect.completed, "{case}");
        assert_eq!(status["status"]["message"]["role"], dialect.agent_role);
        if !dialect.is_v1() {
            assert_eq!(status["final"], true, "{case}: {event}");
        }
        assert_eq!(stream.next(41).await, None, "{case}");

        // Following a task that has ended: 0.3 answers its last state and ends, 1.0
        // has nothing to follow.
        let call = rpc(42, dialect.subscribe, json!({ "id": task_id }));
        if dialect.is_v1() {
            let (status, named, body) =
                versioned(&app.router, post(&path, call), dialect.header).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(named, dialect.answers);
            assert_eq!(body["error"]["code"], -32004, "{body}");
            assert_eq!(body["id"], 42, "{body}");
        } else {
            let mut stream = Followed::open(&app.router, &path, dialect, call).await;
            let only = stream.next(42).await.expect("the task");
            assert_eq!(only["result"]["kind"], "task", "{only}");
            assert_eq!(only["result"]["status"]["state"], dialect.completed);
            assert_eq!(
                only["result"]["artifacts"][0]["parts"],
                json!([dialect.text_part("all done")])
            );
            assert_eq!(stream.next(42).await, None, "{case}");
        }

        // Following a task that is then cancelled: the task, then one status, the last.
        let running = new_task().await;
        let call = rpc(43, dialect.subscribe, json!({ "id": running }));
        let mut stream = Followed::open(&app.router, &path, dialect, call).await;
        let first = stream.next(43).await.expect("the task");
        assert_eq!(dialect.sent_task(&first)["id"], running.as_str(), "{first}");
        // The stream looks at the run once a second. While nothing changes it says
        // nothing.
        let quiet = std::time::Duration::from_millis(1500);
        let said = tokio::time::timeout(quiet, stream.next(43)).await;
        assert!(said.is_err(), "{case}: {said:?}");
        let call = rpc(2, dialect.cancel, json!({ "id": running }));
        let (status, _, body) = versioned(&app.router, post(&path, call), dialect.header).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let event = stream.next(43).await.expect("the cancellation");
        let status = dialect.update(&event, "status-update", "statusUpdate");
        assert_eq!(
            status["status"]["state"], dialect.canceled,
            "{case}: {event}"
        );
        if !dialect.is_v1() {
            assert_eq!(status["final"], true, "{case}: {event}");
        }
        assert_eq!(stream.next(43).await, None, "{case}");

        // A task that goes away under a stream ends it with a JSON-RPC error.
        let lost = new_task().await;
        let call = rpc(44, dialect.subscribe, json!({ "id": lost }));
        let mut stream = Followed::open(&app.router, &path, dialect, call).await;
        assert!(stream.next(44).await.is_some(), "{case}");
        let (status, body) =
            send(&app.router, post(&publication, json!({ "enabled": false }))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let event = stream.next(44).await.expect("the error");
        assert_eq!(event["error"]["code"], -32001, "{case}: {event}");
        assert!(event["error"]["message"].is_string(), "{case}: {event}");
        assert_eq!(stream.next(44).await, None, "{case}");
        publish(&app, &publication).await;
    }
}
