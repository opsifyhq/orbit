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
    source: Uuid,
    target: Target,
    token_file: String,
    ca_file: Option<String>,
    diagnosis: Option<Build>,
}

impl Settings {
    fn client(&self) -> anyhow::Result<KubernetesClientConfig> {
        let token = std::fs::read_to_string(&self.token_file)?;
        anyhow::ensure!(!token.trim().is_empty(), "missing observer token");
        let ca = self
            .ca_file
            .as_ref()
            .map(std::fs::read_to_string)
            .transpose()?;
        KubernetesClientConfig::from_connection(
            &serde_json::json!({
                "apiServer":self.target.server,"namespaces":[self.target.namespace],
                "allowedResources":if self.diagnosis.is_some(){&RESOURCES[..]}else{&["deployments"][..]},"caCert":ca,"timeoutSeconds":5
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
    let mut caught_up = false;
    loop {
        if !matches!(api.renew(lease, caught_up).await, Ok(true))
            || check(client, lease, None).await.ok().as_ref() != Some(target)
        {
            return;
        }
        let Ok(cfg) = s.client() else { return };
        let Ok(mut reader) = DeploymentReader::new(
            cfg.clone(),
            target.connection,
            &target.namespace,
            &target.name,
            &target.uid,
        ) else {
            return;
        };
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
        if let Some(build) = &s.diagnosis {
            if let Some(result) = tasks.try_join_next() {
                if !matches!(result, Ok(Ok(()))) {
                    tracing::warn!("diagnosis unavailable or delivery unconfirmed")
                }
            }
            if tasks.is_empty() {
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
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

pub async fn run(client: WorkerClient, id: String) -> anyhow::Result<()> {
    let bytes = std::fs::read(std::env::var("ORBIT_DEPLOYMENT_SETTINGS")?)?;
    let settings: Settings = serde_json::from_slice(&bytes)
        .map_err(|_| anyhow::anyhow!("invalid deployment settings"))?;
    settings.client()?;
    anyhow::ensure!(
        settings.diagnosis.as_ref().is_none_or(Build::valid),
        "invalid diagnostic build identity"
    );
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
