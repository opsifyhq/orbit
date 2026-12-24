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

pub struct DeploymentReader {
    reader: NamespaceReader,
    name: String,
    uid: String,
    scope: String,
    now: fn() -> i64,
}

impl DeploymentReader {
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
        SourceDescriptor {
            kind: "kubernetes.deployment.v1".into(),
            modes: vec![IntakeMode::ScheduledRead],
            redelivery: Redelivery::Never,
            ..self.reader.descriptor()
        }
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
        let response = self
            .reader
            .client
            .get(&format!("{}/{}", self.reader.path(), self.name), &[])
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
        if obj["apiVersion"] != "apps/v1"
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
        } = self.reader.project(&obj, true, false)?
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
        let window = readiness(&obj)
            .and_then(|counts| Window::sample(previous, counts, at))
            .ok_or_else(|| ReadError("readiness unknown".into()))?;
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
