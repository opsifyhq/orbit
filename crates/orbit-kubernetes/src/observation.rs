//! One immutable source scope per reader. No cluster-wide API calls.
use super::*;
mod deployment;
pub use deployment::{DeploymentReader, DeploymentWatch, OwnedReplicas};
use orbit_contracts::intake::{
    Acknowledgement, Durable, IntakeMode, Position, Read, ReadError, Record, RecordKind,
    Redelivery, Revision, Revisions, Scope, SourceDescriptor, SourceReader,
    INTAKE_CONTRACT_VERSION,
};
use orbit_contracts::operations::readiness::Readiness;
use orbit_contracts::work_contract::{ClusterRef, ClusterResourceRef, SubjectRef};
use orbit_contracts::work_decision::ReadAnswer;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Select a desired image from the same Deployment GET as the generation
/// check. A later namespace inventory could already describe another rollout.
pub fn desired_image(
    object: &Value,
    target: &orbit_contracts::operations::readiness::Target,
    generation: u64,
    container: &str,
) -> Option<String> {
    if object["metadata"]["generation"] != generation
        || !object["metadata"]["deletionTimestamp"].is_null()
    {
        return None;
    }
    inventory::project_template(object, &target.namespace)?
        .into_iter()
        .find(|row| {
            row.uid == target.uid
                && row.deployment == target.name
                && row.name == container
                && !row.init
        })
        .map(|row| row.image)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resource {
    Pods,
    Deployments,
    ReplicaSets,
    Warnings,
}
impl Resource {
    fn parts(self) -> (&'static str, &'static str, &'static str, &'static str) {
        match self {
            Self::Pods => ("/api/v1", "pods", "Pod", ""),
            Self::Deployments => ("/apis/apps/v1", "deployments", "Deployment", "apps"),
            Self::ReplicaSets => ("/apis/apps/v1", "replicasets", "ReplicaSet", "apps"),
            Self::Warnings => ("/api/v1", "events", "Event", ""),
        }
    }
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Cursor {
    scope: String,
    version: String,
    page: Option<(String, String)>,
}

pub struct NamespaceReader {
    client: KubernetesClientConfig,
    namespace: String,
    resource: Resource,
    selector: String,
    scope: String,
}

fn text<'a>(v: &'a Value, key: &str) -> Result<&'a str, ReadError> {
    v[key]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 256 && !s.chars().any(char::is_control))
        .ok_or_else(|| ReadError("missing or invalid resource field".into()))
}

async fn bounded(
    response: reqwest::Response,
    first_line: bool,
) -> Result<Option<Value>, ReadError> {
    let end = first_line.then_some(b'\n');
    let (bytes, truncated) = crate::read_bounded_until(response, 4 * 1024 * 1024, end)
        .await
        .map_err(|_| ReadError("interrupted read".into()))?;
    if truncated {
        return Err(ReadError("oversized response".into()));
    }
    if first_line && bytes.is_empty() {
        return Ok(None);
    }
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|_| ReadError("invalid resource response".into()))
}

fn readiness(obj: &Value) -> Option<Readiness> {
    let count = |v: &Value| u32::try_from(v.as_u64()?).ok();
    // Kubernetes omits zero-valued status counters. Only trust that default
    // with an observed generation. Malformed counters never default to zero.
    let available = match obj["status"].get("availableReplicas") {
        None => 0,
        Some(value) => count(value)?,
    };
    Some(Readiness {
        generation: obj["metadata"]["generation"].as_u64()?,
        observed_generation: obj["status"]["observedGeneration"].as_u64()?,
        desired: count(&obj["spec"]["replicas"])?,
        available,
    })
}

fn controller(metadata: &Value, kind: &str) -> Option<String> {
    let mut owners = metadata["ownerReferences"]
        .as_array()?
        .iter()
        .filter(|o| o["controller"] == true);
    let owner = owners.next()?;
    if owners.next().is_some() || owner["apiVersion"] != "apps/v1" || owner["kind"] != kind {
        return None;
    }
    text(owner, "uid").ok().map(str::to_owned)
}

impl NamespaceReader {
    pub fn new(
        client: KubernetesClientConfig,
        connection: Uuid,
        namespace: &str,
        resource: Resource,
        selector: &str,
    ) -> Result<Self, ReadError> {
        let (_, plural, _, _) = resource.parts();
        if !client.resource_allowed(plural)
            || connection.is_nil()
            || selector.len() > 1024
            || selector.chars().any(char::is_control)
        {
            return Err(ReadError("resource scope denied".into()));
        }
        let namespace = client
            .namespace(&json!({"namespace":namespace}))
            .map_err(|_| ReadError("namespace denied".into()))?;
        let scope = orbit_domain::canonical_checksum(&(
            connection,
            &client.api_server,
            &namespace,
            plural,
            selector,
        ));
        Ok(Self {
            client,
            namespace,
            resource,
            selector: selector.to_owned(),
            scope,
        })
    }
    fn path(&self) -> String {
        let (prefix, plural, _, _) = self.resource.parts();
        format!("{prefix}/namespaces/{}/{plural}", self.namespace)
    }
    fn project(&self, obj: &Value, present: bool, typed_list: bool) -> Result<Record, ReadError> {
        let (_, _, kind, _) = self.resource.parts();
        let m = &obj["metadata"];
        if (obj["kind"] != kind && !(typed_list && obj.get("kind").is_none()))
            || m["namespace"] != self.namespace
        {
            return Err(ReadError("unexpected resource scope".into()));
        }
        let name = text(m, "name")?;
        validate_name(name).map_err(|_| ReadError("invalid resource name".into()))?;
        let uid = text(m, "uid")?;
        let revision = text(m, "resourceVersion")?;
        let mut payload = json!({"name":name,"namespace":self.namespace,"kind":kind,"uid":uid});
        let attention = match self.resource {
            Resource::Pods => {
                payload["replicaSetUid"] = json!(controller(m, "ReplicaSet"));
                let phase = obj["status"]["phase"]
                    .as_str()
                    .filter(|s| matches!(*s, "Running" | "Pending" | "Failed" | "Succeeded"))
                    .unwrap_or("Unknown");
                payload["phase"] = json!(phase);
                let failed = obj["status"]["containerStatuses"]
                    .as_array()
                    .is_some_and(|a| {
                        a.iter().any(|c| {
                            matches!(
                                c["state"]["waiting"]["reason"].as_str(),
                                Some("CrashLoopBackOff" | "ImagePullBackOff" | "ErrImagePull")
                            )
                        })
                    });
                payload["containerFailure"] = json!(failed);
                phase == "Failed" || failed
            }
            Resource::Deployments => {
                let unavailable = obj["status"]["unavailableReplicas"].as_u64();
                payload["unavailable"] = json!(unavailable);
                let counts = readiness(obj);
                payload["readiness"] = json!(counts);
                counts
                    .and_then(Readiness::degraded)
                    .unwrap_or_else(|| unavailable.is_some_and(|n| n > 0))
            }
            Resource::ReplicaSets => {
                payload["deploymentUid"] = json!(controller(m, "Deployment"));
                false
            }
            Resource::Warnings => {
                if obj["type"] != "Warning" {
                    return Err(ReadError("unexpected event".into()));
                }
                payload["subjectUid"] = json!(text(&obj["involvedObject"], "uid")?);
                payload["reason"] = json!(obj["reason"]
                    .as_str()
                    .filter(|s| matches!(
                        *s,
                        "Failed"
                            | "Unhealthy"
                            | "BackOff"
                            | "FailedScheduling"
                            | "FailedMount"
                            | "Evicted"
                    ))
                    .unwrap_or("Other"));
                true
            }
        };
        Ok(Record::State {
            key: uid.to_owned(),
            revision: Revision::Opaque {
                value: revision.to_owned(),
            },
            present,
            attention: present && attention,
            payload,
        })
    }

    /// A label-filtered list cannot establish absence by name. Read only a name
    /// from the same authorized namespace under an unfiltered resource grant.
    pub async fn read_identity(&self, tenant: Uuid, name: &str) -> ReadAnswer {
        if !self.selector.is_empty()
            || matches!(self.resource, Resource::Warnings | Resource::ReplicaSets)
            || validate_name(name).is_err()
        {
            return ReadAnswer::Refused;
        }
        let Ok(response) = self
            .client
            .get(&format!("{}/{name}", self.path()), &[])
            .await
        else {
            return ReadAnswer::Unanswered;
        };
        match response.status().as_u16() {
            401 | 403 => return ReadAnswer::Refused,
            404 => {
                return match bounded(response, false).await {
                    Ok(Some(v))
                        if v["kind"] == "Status"
                            && v["reason"] == "NotFound"
                            && v["details"]["name"] == name =>
                    {
                        ReadAnswer::Absent
                    }
                    _ => ReadAnswer::Unanswered,
                }
            }
            200 => {}
            _ => return ReadAnswer::Unanswered,
        }
        let Ok(Some(v)) = bounded(response, false).await else {
            return ReadAnswer::Unanswered;
        };
        if v["metadata"]["name"] != name {
            return ReadAnswer::Unanswered;
        }
        let Ok(Record::State {
            key,
            revision: Revision::Opaque { value },
            ..
        }) = self.project(&v, true, false)
        else {
            return ReadAnswer::Unanswered;
        };
        let (_, _, kind, group) = self.resource.parts();
        ReadAnswer::Found {
            observed: Box::new(SubjectRef::ClusterResource {
                resource: ClusterResourceRef {
                    tenant,
                    cluster: ClusterRef {
                        server: self.client.api_server.clone(),
                        uid: None,
                    },
                    namespace: Some(self.namespace.clone()),
                    group: group.into(),
                    kind: kind.into(),
                    name: name.into(),
                    uid: Some(key),
                },
            }),
            revision: Some(value),
        }
    }
}

#[async_trait::async_trait]
impl SourceReader for NamespaceReader {
    fn descriptor(&self) -> SourceDescriptor {
        SourceDescriptor {
            contract: INTAKE_CONTRACT_VERSION,
            kind: "kubernetes.watch".into(),
            records: RecordKind::State,
            modes: vec![IntakeMode::ScheduledRead, IntakeMode::ResumableWatch],
            revisions: Revisions::Opaque,
            positions: true,
            redelivery: Redelivery::FromPosition,
            acknowledgement: Acknowledgement::None,
            detects_loss: true,
        }
    }
    async fn acknowledge(&mut self, _: Durable<'_>) -> Result<(), ReadError> {
        Ok(())
    }
    async fn read(&mut self, from: Option<&Position>, limit: usize) -> Result<Read, ReadError> {
        let prior = from
            .map(|p| serde_json::from_str::<Cursor>(&p.0))
            .transpose()
            .map_err(|_| ReadError("invalid position".into()))?;
        if prior.as_ref().is_some_and(|c| c.scope != self.scope) {
            return Err(ReadError("scope changed, use a new source".into()));
        }
        let limit = limit.clamp(1, 50);
        let mut query = vec![];
        if !self.selector.is_empty() {
            query.push(("labelSelector", self.selector.clone()))
        }
        if self.resource == Resource::Warnings {
            query.push(("fieldSelector", "type=Warning".into()))
        }
        let watch = prior.as_ref().is_some_and(|c| c.page.is_none());
        if let Some(c) = prior.as_ref() {
            if let Some((_, token)) = &c.page {
                query.push(("continue", token.clone()))
            } else {
                query.push(("watch", "true".into()));
                query.push(("resourceVersion", c.version.clone()));
                query.push(("timeoutSeconds", "2".into()));
            }
        }
        if !watch {
            query.push(("limit", limit.to_string()))
        }
        let response = self
            .client
            .get(&self.path(), &query)
            .await
            .map_err(|_| ReadError("source unavailable".into()))?;
        match response.status().as_u16() {
            410 if from.is_some() => {
                return Ok(Read::Gone {
                    reason: "resource version expired".into(),
                })
            }
            401 | 403 => return Err(ReadError("source access denied".into())),
            429 => return Err(ReadError("source throttled".into())),
            200 => {}
            _ => return Err(ReadError("source unavailable".into())),
        }
        let Some(v) = bounded(response, watch).await? else {
            return Ok(Read::Idle);
        };
        let mut next = Cursor {
            scope: self.scope.clone(),
            version: String::new(),
            page: None,
        };
        let (records, scope) = if watch {
            let present = match v["type"].as_str() {
                Some("ADDED" | "MODIFIED") => true,
                Some("DELETED") => false,
                Some("ERROR") if v["object"]["code"] == 410 => {
                    return Ok(Read::Gone {
                        reason: "resource version expired".into(),
                    })
                }
                _ => return Err(ReadError("invalid watch event".into())),
            };
            let obj = &v["object"];
            next.version = text(&obj["metadata"], "resourceVersion")?.into();
            (vec![self.project(obj, present, false)?], Scope::Changes)
        } else {
            // The Kubernetes API omits kind on individual members of a typed list.
            if v["kind"] != format!("{}List", self.resource.parts().2) {
                return Err(ReadError("unexpected list kind".into()));
            }
            let items = v["items"]
                .as_array()
                .filter(|a| a.len() <= limit)
                .ok_or_else(|| ReadError("invalid list".into()))?;
            let m = &v["metadata"];
            next.version = text(m, "resourceVersion")?.into();
            if prior.as_ref().is_some_and(|c| c.version != next.version) {
                return Err(ReadError("snapshot changed".into()));
            }
            let id = prior
                .and_then(|c| c.page.map(|p| p.0))
                .unwrap_or_else(|| Uuid::now_v7().to_string());
            match m.get("continue") {
                None => {}
                Some(Value::String(s)) if s.is_empty() => {}
                Some(Value::String(s)) if s.len() <= 16384 => {
                    next.page = Some((id.clone(), s.clone()))
                }
                _ => return Err(ReadError("invalid continuation".into())),
            }
            let records = items
                .iter()
                .map(|o| self.project(o, true, true))
                .collect::<Result<Vec<_>, _>>()?;
            (
                records,
                Scope::Snapshot {
                    id,
                    last: next.page.is_none(),
                },
            )
        };
        let checkpoint =
            serde_json::to_string(&next).map_err(|_| ReadError("invalid checkpoint".into()))?;
        Ok(Read::Records {
            records,
            checkpoint: Some(Position(checkpoint)),
            scope,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn reader(resource: Resource) -> NamespaceReader {
        let client=KubernetesClientConfig::from_connection(&json!({"apiServer":"https://cluster.example","namespaces":["demo"],"allowedResources":["events","pods","deployments","replicasets"]}),Some("synthetic".into())).unwrap();
        NamespaceReader::new(client, Uuid::now_v7(), "demo", resource, "").unwrap()
    }
    #[test]
    fn typed_list_members_inherit_only_the_kind_and_never_the_namespace() {
        let reader = reader(Resource::Pods);
        let mut pod = json!({"metadata":{"namespace":"demo","uid":"abcd","name":"api","resourceVersion":"1"},"status":{"phase":"Running"}});
        assert!(reader.project(&pod, true, false).is_err());
        assert!(matches!(
            reader.project(&pod, true, true).unwrap(),
            Record::State {
                attention: false,
                ..
            }
        ));
        pod["kind"] = "Deployment".into();
        assert!(reader.project(&pod, true, true).is_err());
        pod["kind"] = "Pod".into();
        pod["metadata"]["namespace"] = "other".into();
        assert!(reader.project(&pod, true, true).is_err());
    }
    #[test]
    fn warnings_exclude_untrusted_message_and_reason() {
        let reader = reader(Resource::Warnings);
        let event = json!({"type":"Warning","kind":"Event","metadata":{"namespace":"demo","uid":"abcd","name":"api","resourceVersion":"2"},"message":"CANARY","reason":"CANARY","involvedObject":{"uid":"1234"}});
        let r = reader.project(&event, true, false).unwrap();
        assert!(!json!(r).to_string().contains("CANARY"));
        assert!(matches!(
            r,
            Record::State {
                attention: true,
                ..
            }
        ));
    }
    #[test]
    fn captures_only_controller_uids_and_current_counts() {
        let mut object = json!({"metadata":{"namespace":"demo","uid":"abcd","name":"api","resourceVersion":"1","generation":2,
            "ownerReferences":[{"kind":"Deployment","controller":true,"apiVersion":"apps/v1","uid":"parent","name":"CANARY"}]},
            "spec":{"replicas":2,"template":{"private":"CANARY"}},"status":{"observedGeneration":2}});
        let deployment = reader(Resource::Deployments);
        let Record::State {
            payload, attention, ..
        } = deployment.project(&object, true, true).unwrap()
        else {
            panic!()
        };
        assert!(attention);
        assert_eq!(payload["readiness"]["available"], 0);
        assert!(!payload.to_string().contains("CANARY"));
        object["status"]["availableReplicas"] = json!("2");
        assert!(readiness(&object).is_none());
        let rs = reader(Resource::ReplicaSets);
        let Record::State {
            payload, attention, ..
        } = rs.project(&object, true, true).unwrap()
        else {
            panic!()
        };
        assert!(!attention);
        assert_eq!(payload["deploymentUid"], "parent");
        assert!(!payload.to_string().contains("CANARY"));
        assert!(controller(&object["metadata"], "ReplicaSet").is_none());
        object["metadata"]["ownerReferences"][0]["controller"] = json!(false);
        assert!(controller(&object["metadata"], "Deployment").is_none());
    }
}
