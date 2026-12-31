//! An opt-in named read complements list/watch. An unchanged resource version
//! emits no watch events, so the watch alone cannot establish sustained failure.
use super::*;
use orbit_contracts::operations::readiness::Window;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Checkpoint {
    scope: String,
    window: Window,
}

/// Volatile optimization only. The durable checkpoint still holds the
/// readiness window. After takeover, get a fresh list before watching.
#[derive(Default)]
pub struct DeploymentWatch {
    cursor: Option<(String, String)>,
}

pub struct DeploymentReader {
    watch: Option<DeploymentWatch>,
    reader: NamespaceReader,
    name: String,
    uid: String,
    scope: String,
    now: fn() -> i64,
}

impl DeploymentReader {
    pub fn set_watch(&mut self, watch: DeploymentWatch) {
        self.watch = Some(watch);
    }

    pub fn take_watch(&mut self) -> Option<DeploymentWatch> {
        self.watch.take()
    }

    // Treat events as wakeups only. Sample the current state even after a
    // quiet watch so unchanged readiness can meet its duration threshold.
    pub(crate) async fn wait_for_change(&self, version: &str) -> Result<bool, ReadError> {
        let response = self
            .reader
            .client
            .get(
                &self.reader.path(),
                &[
                    ("fieldSelector", format!("metadata.name={}", self.name)),
                    ("watch", "true".into()),
                    ("timeoutSeconds", "3".into()),
                    ("resourceVersion", version.to_owned()),
                ],
            )
            .await
            .map_err(|_| ReadError("source unavailable".into()))?;
        match response.status().as_u16() {
            410 => return Ok(false),
            401 | 403 => return Err(ReadError("source access denied".into())),
            200 => {}
            _ => return Err(ReadError("source unavailable".into())),
        }
        let Some(event) = bounded(response, true).await? else {
            return Ok(true);
        };
        let obj = &event["object"];
        match event["type"].as_str() {
            Some("ERROR") if obj["code"] == 410 => return Ok(false),
            Some("ADDED" | "MODIFIED" | "DELETED") => {}
            _ => return Err(ReadError("invalid watch event".into())),
        }
        if event["type"] == "DELETED"
            || obj["kind"] != "Deployment"
            || obj["apiVersion"] != "apps/v1"
            || obj["metadata"]["namespace"] != self.reader.namespace
            || obj["metadata"]["name"] != self.name
            || obj["metadata"]["uid"] != self.uid
            || !obj["metadata"]["deletionTimestamp"].is_null()
        {
            return Err(ReadError(
                "Deployment identity changed or terminating".into(),
            ));
        }
        Ok(true)
    }

    #[cfg(test)]
    pub(crate) fn set_clock(&mut self, clock: fn() -> i64) {
        self.now = clock;
    }

    pub fn new(
        client: KubernetesClientConfig,
        connection: Uuid,
        namespace: &str,
        name: &str,
        uid: &str,
    ) -> Result<Self, ReadError> {
        validate_name(name).map_err(|_| ReadError("invalid Deployment name".into()))?;
        if uid.is_empty()
            || uid.len() > 64
            || !uid.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err(ReadError("invalid Deployment UID".into()));
        }
        let reader =
            NamespaceReader::new(client, connection, namespace, Resource::Deployments, "")?;
        let scope = orbit_domain::canonical_checksum(&("deployment.v1", &reader.scope, name, uid));
        Ok(Self {
            watch: None,
            reader,
            name: name.into(),
            uid: uid.into(),
            scope,
            now: || chrono::Utc::now().timestamp(),
        })
    }
}

#[async_trait::async_trait]
impl SourceReader for DeploymentReader {
    fn descriptor(&self) -> SourceDescriptor {
        orbit_contracts::operations::readiness::descriptor()
    }

    async fn acknowledge(&mut self, _: Durable<'_>) -> Result<(), ReadError> {
        Ok(())
    }

    async fn read(&mut self, from: Option<&Position>, _: usize) -> Result<Read, ReadError> {
        let prior = from
            .map(|p| serde_json::from_str::<Checkpoint>(&p.0))
            .transpose()
            .map_err(|_| ReadError("invalid readiness checkpoint".into()))?;
        if prior.as_ref().is_some_and(|p| p.scope != self.scope) {
            return Err(ReadError("Deployment scope changed".into()));
        }
        // Keep the collection version even when the item last changed long
        // before compaction. Watching from the item version would loop on 410.
        let list = self.watch.is_some();
        if let Some((scope, version)) = self.watch.as_mut().and_then(|w| w.cursor.take()) {
            if prior.is_some() && scope == self.scope && !self.wait_for_change(&version).await? {
                return Ok(Read::Gone {
                    reason: "resource version expired".into(),
                });
            }
        }
        let (path, query) = if list {
            (
                self.reader.path(),
                vec![
                    ("fieldSelector", format!("metadata.name={}", self.name)),
                    ("limit", "2".into()),
                ],
            )
        } else {
            (format!("{}/{}", self.reader.path(), self.name), vec![])
        };
        let response = self
            .reader
            .client
            .get(&path, &query)
            .await
            .map_err(|_| ReadError("source unavailable".into()))?;
        match response.status().as_u16() {
            200 => {}
            401 | 403 => return Err(ReadError("source access denied".into())),
            404 => return Err(ReadError("Deployment missing".into())),
            429 => return Err(ReadError("source throttled".into())),
            _ => return Err(ReadError("source unavailable".into())),
        }
        let obj = bounded(response, false)
            .await?
            .ok_or_else(|| ReadError("empty response".into()))?;
        let version = text(&obj["metadata"], "resourceVersion")?.to_owned();
        let obj = if list {
            if obj["kind"] != "DeploymentList"
                || obj["apiVersion"] != "apps/v1"
                || !matches!(obj["metadata"]["continue"].as_str(), None | Some(""))
            {
                return Err(ReadError("incomplete Deployment list".into()));
            }
            match obj["items"].as_array().map(Vec::as_slice) {
                Some([one]) => one,
                Some([]) => return Err(ReadError("Deployment missing".into())),
                _ => return Err(ReadError("unexpected Deployment list".into())),
            }
        } else {
            &obj
        };
        if !(list && obj.get("apiVersion").is_none()) && obj["apiVersion"] != "apps/v1"
            || obj["metadata"]["name"] != self.name
            || obj["metadata"]["uid"] != self.uid
            || !obj["metadata"]["deletionTimestamp"].is_null()
        {
            return Err(ReadError(
                "Deployment identity changed or terminating".into(),
            ));
        }
        let Record::State {
            key, mut payload, ..
        } = self.reader.project(obj, true, list)?
        else {
            return Err(ReadError("expected Deployment".into()));
        };
        let at = (self.now)();
        let previous = prior.map(|p| p.window);
        if previous.is_some_and(|p| !p.contiguous(at)) {
            return Ok(Read::Gone {
                reason: "readiness samples interrupted".into(),
            });
        }
        let window = readiness(obj)
            .and_then(|counts| Window::sample(previous, counts, at))
            .ok_or_else(|| ReadError("readiness unknown".into()))?;
        if let Some(watch) = &mut self.watch {
            watch.cursor = Some((self.scope.clone(), version));
        }
        let attention = window.sustained();
        // Keep each sample fresh for independent resolution checks,
        // even when the object itself has not changed.
        let revision = Revision::Opaque {
            value: orbit_domain::canonical_checksum(&(
                text(&obj["metadata"], "resourceVersion")?,
                window.at,
                attention,
            )),
        };
        payload["window"] = json!(window);
        let cursor = Checkpoint {
            scope: self.scope.clone(),
            window,
        };
        let position =
            serde_json::to_string(&cursor).map_err(|_| ReadError("invalid checkpoint".into()))?;
        Ok(Read::Records {
            records: vec![Record::State {
                key,
                revision,
                present: true,
                attention,
                payload,
            }],
            checkpoint: Some(Position(position)),
            scope: Scope::Changes,
        })
    }
}

/// One namespace snapshot. Missing coverage fails the join rather than implying
/// the absence of warnings. Never correlate by name, pod prefix or labels.
pub struct OwnedReplicas {
    pub sets: Vec<String>,
    pub pods: Vec<(String, String)>,
    pub warnings: usize,
}

fn join(
    uid: &str,
    namespace: &str,
    sets: &[Value],
    pods: &[Value],
    warnings: &[Value],
) -> OwnedReplicas {
    let here = |v: &Value| v["namespace"] == namespace;
    let sets: Vec<_> = sets
        .iter()
        .filter(|v| here(v) && v["kind"] == "ReplicaSet" && v["deploymentUid"] == uid)
        .filter_map(|v| v["uid"].as_str().map(str::to_owned))
        .collect();
    let pods: Vec<_> = pods
        .iter()
        .filter(|v| {
            here(v) && v["kind"] == "Pod" && sets.iter().any(|id| v["replicaSetUid"] == *id)
        })
        .filter_map(|v| {
            Some((
                v["name"].as_str()?.to_owned(),
                v["uid"].as_str()?.to_owned(),
            ))
        })
        .collect();
    let warnings = warnings
        .iter()
        .filter(|v| {
            here(v)
                && v["kind"] == "Event"
                && (v["subjectUid"] == uid
                    || sets.iter().any(|id| v["subjectUid"] == *id)
                    || pods.iter().any(|(_, id)| v["subjectUid"] == *id))
        })
        .count();
    OwnedReplicas {
        sets,
        pods,
        warnings,
    }
}

impl DeploymentReader {
    /// At most three pages of 50 objects. The caller must report unavailable
    /// coverage for a denied, truncated or malformed list.
    pub async fn owned_replicas(&self, connection: Uuid) -> Result<OwnedReplicas, ReadError> {
        let mut lists = Vec::new();
        for resource in [Resource::ReplicaSets, Resource::Pods, Resource::Warnings] {
            let mut reader = NamespaceReader::new(
                self.reader.client.clone(),
                connection,
                &self.reader.namespace,
                resource,
                "",
            )?;
            let Read::Records {
                records,
                scope: Scope::Snapshot { last: true, .. },
                ..
            } = reader.read(None, 50).await?
            else {
                return Err(ReadError("incomplete coverage".into()));
            };
            lists.push(
                records
                    .into_iter()
                    .filter_map(|r| match r {
                        Record::State {
                            present: true,
                            payload,
                            ..
                        } => Some(payload),
                        _ => None,
                    })
                    .collect::<Vec<_>>(),
            );
        }
        Ok(join(
            &self.uid,
            &self.reader.namespace,
            &lists[0],
            &lists[1],
            &lists[2],
        ))
    }
}

#[test]
fn same_names_do_not_join_unrelated_warnings() {
    let sets = [json!({"namespace":"n","kind":"ReplicaSet","uid":"r","deploymentUid":"d"})];
    let pods = [
        json!({"namespace":"n","kind":"Pod","uid":"p","name":"api","replicaSetUid":"r"}),
        json!({"namespace":"n","kind":"Pod","uid":"old","name":"api","replicaSetUid":"gone"}),
    ];
    let events = [
        json!({"namespace":"n","kind":"Event","subjectUid":"p"}),
        json!({"namespace":"n","kind":"Event","subjectUid":"old"}),
        json!({"namespace":"other","kind":"Event","subjectUid":"p"}),
    ];
    let owned = join("d", "n", &sets, &pods, &events);
    assert_eq!((owned.pods.len(), owned.warnings), (1, 1));
    assert_eq!(join("replacement", "n", &sets, &pods, &events).warnings, 0);
}
