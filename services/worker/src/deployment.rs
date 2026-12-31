//! Opt-in, one source per process. No harness, tools or general execution claims
//! in the observer. The operator pins the entire target independently of the API.
mod diagnose;
use crate::{client::WorkerClient, intake::WorkerIntake};
use orbit_contracts::operations::investigation::{Build, Claim, RESOURCES};
use orbit_contracts::{
    intake::{turn, Lease, Turn, TurnError},
    operations::readiness::{ObservationLease, ReadFailure, Target},
};
use orbit_kubernetes::{observation::DeploymentReader, KubernetesClientConfig};
use std::time::Duration;
use uuid::Uuid;

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Settings {
    #[serde(default)]
    watch: bool,
    source: Uuid,
    target: Target,
    token_file: String,
    ca_file: Option<String>,
    diagnosis: Option<Build>,
    investigator_token_file: Option<String>,
}

impl Settings {
    fn observer(&self) -> anyhow::Result<KubernetesClientConfig> {
        self.client(
            &std::fs::read_to_string(&self.token_file)?,
            &["deployments"],
        )
    }

    fn investigator(&self) -> anyhow::Result<KubernetesClientConfig> {
        let path = self
            .investigator_token_file
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("missing investigator token file"))?;
        let token = std::fs::read_to_string(path)?;
        let observer = std::fs::read_to_string(&self.token_file)?;
        anyhow::ensure!(
            !observer.trim().is_empty() && token.trim() != observer.trim(),
            "a separate investigator credential is required"
        );
        self.client(&token, &RESOURCES)
    }

    fn client(&self, token: &str, resources: &[&str]) -> anyhow::Result<KubernetesClientConfig> {
        anyhow::ensure!(!token.trim().is_empty(), "missing reader token");
        let ca = self
            .ca_file
            .as_ref()
            .map(std::fs::read_to_string)
            .transpose()?;
        KubernetesClientConfig::from_connection(
            &serde_json::json!({
                "apiServer":self.target.server,"namespaces":[self.target.namespace],
                "allowedResources":resources,"caCert":ca,"timeoutSeconds":5
            }),
            Some(token.trim().into()),
        )
        .map_err(|_| anyhow::anyhow!("invalid observer connection"))
    }
}

async fn check(
    client: &WorkerClient,
    lease: &Lease,
    failure: Option<ReadFailure>,
) -> anyhow::Result<Target> {
    client
        .post_json(
            &format!("/api/v1/worker/intake/sources/{}/deployment", lease.source),
            &ObservationLease {
                generation: lease.generation,
                failure,
            },
        )
        .await
}

async fn observe(client: &WorkerClient, api: &WorkerIntake, lease: &Lease, s: &Settings) {
    let target = &s.target;
    let mut tasks = tokio::task::JoinSet::new();
    let mut watch = s
        .watch
        .then(orbit_kubernetes::observation::DeploymentWatch::default);
    let mut caught_up = false;
    let mut reader_missing = false;
    loop {
        if !matches!(api.renew(lease, caught_up).await, Ok(true))
            || check(client, lease, None).await.ok().as_ref() != Some(target)
        {
            return;
        }
        let Ok(cfg) = s.observer() else { return };
        let Ok(mut reader) = DeploymentReader::new(
            cfg,
            target.connection,
            &target.namespace,
            &target.name,
            &target.uid,
        ) else {
            return;
        };
        if let Some(cursor) = watch.take() {
            reader.set_watch(cursor);
        }
        match turn(&mut reader, api, lease, 1).await {
            Ok(Turn::Admitted(_) | Turn::Repeated) => caught_up = true,
            Err(TurnError::Read(reason)) => {
                let failure = match reason.0.as_str() {
                    "source access denied" => ReadFailure::Denied,
                    "Deployment identity changed or terminating" | "Deployment missing" => {
                        ReadFailure::Replaced
                    }
                    "readiness unknown" => ReadFailure::Incomplete,
                    _ => ReadFailure::Unavailable,
                };
                let _ = check(client, lease, Some(failure)).await;
                return;
            }
            _ => return,
        }
        watch = reader.take_watch();
        let interval = Duration::from_secs(if s.watch { 2 } else { 5 });
        if let Some(build) = &s.diagnosis {
            if let Some(result) = tasks.try_join_next() {
                if !matches!(result, Ok(Ok(()))) {
                    tracing::warn!("diagnosis unavailable or delivery unconfirmed")
                }
            }
            // Reload projected credentials on every attempt. Never claim work
            // with the observation credential if the other mount disappears.
            if tasks.is_empty() {
                let Ok(cfg) = s.investigator() else {
                    if !reader_missing {
                        tracing::warn!(
                            "investigator credential unavailable, continuing observation"
                        );
                        reader_missing = true;
                    }
                    tokio::time::sleep(interval).await;
                    continue;
                };
                reader_missing = false;
                tasks.spawn(diagnose::run(
                    client.clone(),
                    cfg,
                    target.clone(),
                    lease.source,
                    Claim {
                        generation: lease.generation,
                        build: build.clone(),
                    },
                ));
            }
        }
        tokio::time::sleep(interval).await;
    }
}

pub async fn run(client: WorkerClient, id: String) -> anyhow::Result<()> {
    let bytes = std::fs::read(std::env::var("ORBIT_DEPLOYMENT_SETTINGS")?)?;
    let settings: Settings = serde_json::from_slice(&bytes)
        .map_err(|_| anyhow::anyhow!("invalid deployment settings"))?;
    settings.observer()?;
    anyhow::ensure!(
        settings.diagnosis.as_ref().is_none_or(Build::valid),
        "invalid diagnostic build identity"
    );
    if settings.diagnosis.is_some() {
        anyhow::ensure!(
            settings.investigator_token_file.is_some(),
            "diagnosis requires investigatorTokenFile"
        );
    }
    let api = WorkerIntake::new(client.clone(), id);
    let stop = crate::shutdown_signal();
    tokio::pin!(stop);
    loop {
        if let Ok(lease) = api.acquire(settings.source).await {
            let stopping = tokio::select! {
                _=&mut stop=>true,
                _=observe(&client,&api,&lease,&settings)=>false
            };
            let _ = tokio::time::timeout(Duration::from_secs(3), api.release(&lease)).await;
            if stopping {
                return Ok(());
            }
        }
        tokio::select! {_=&mut stop=>return Ok(()),_=tokio::time::sleep(Duration::from_secs(10))=>{}}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orbit_kubernetes::observation::{NamespaceReader, Resource};

    #[test]
    fn separate_readers_enforce_scope_and_reload_without_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let observer = dir.path().join("observer");
        let investigator = dir.path().join("investigator");
        let first = Uuid::now_v7().to_string();
        std::fs::write(&observer, &first).unwrap();
        let mut settings: Settings = serde_json::from_value(serde_json::json!({
            "source":Uuid::now_v7(),"tokenFile":observer,
            "diagnosis":{"revision":"1".repeat(40),"imageDigest":format!("sha256:{}","2".repeat(64))},
            "target":{"connection":Uuid::now_v7(),"namespace":"shop","name":"orders","uid":"original","server":"https://k8s.example.test"}
        })).unwrap();
        let can =
            |cfg, ns: &str, kind| NamespaceReader::new(cfg, Uuid::now_v7(), ns, kind, "").is_ok();
        assert!(can(
            settings.observer().unwrap(),
            "shop",
            Resource::Deployments
        ));
        assert!(!can(settings.observer().unwrap(), "shop", Resource::Pods));
        assert!(settings.investigator().is_err());
        settings.investigator_token_file = Some(investigator.to_str().unwrap().into());
        for value in [String::new(), format!(" {first}\n")] {
            std::fs::write(&investigator, value).unwrap();
            assert!(settings.investigator().is_err());
        }
        let second = Uuid::now_v7().to_string();
        std::fs::write(&investigator, &second).unwrap();
        let cfg = settings.investigator().unwrap();
        assert!(!format!("{cfg:?}").contains(&second));
        assert!(can(cfg.clone(), "shop", Resource::Pods));
        assert!(!can(cfg, "other", Resource::Pods));
        std::fs::remove_file(investigator).unwrap();
        assert!(settings.investigator().is_err());
        assert!(settings.observer().is_ok());
    }
}
