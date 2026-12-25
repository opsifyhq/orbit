//! Closed set of GETs. No prompt, shell, broker, arbitrary capability or write
//! is available to this deterministic worker. All workload strings stay local.
use super::*;
use orbit_contracts::operations::investigation::{Attempt, Claim, Delivery, Evidence, Signals};
use serde_json::json;

async fn collect(cfg: &KubernetesClientConfig, t: &Target, attempt: &Attempt) -> Option<Evidence> {
    let reader =
        DeploymentReader::new(cfg.clone(), t.connection, &t.namespace, &t.name, &t.uid).ok()?;
    let named = json!({"namespace":t.namespace,"name":t.name});
    let object = cfg.invoke("deployments.get", &named).await.ok()?;
    if object["metadata"]["uid"] != t.uid
        || object["metadata"]["namespace"] != t.namespace
        || object["metadata"]["name"] != t.name
        || object["metadata"]["generation"] != attempt.counts.generation
        || !object["metadata"]["deletionTimestamp"].is_null()
    {
        return None;
    }
    let owned = reader.owned_replicas(t.connection).await.ok()?;
    let mut facts = Evidence {
        warnings: Some(owned.warnings as u16),
        owned_pods: Some(owned.pods.len() as u16),
        ..Default::default()
    };
    let scope = json!({"namespace":t.namespace});
    let Ok(inventory) = cfg.inventory(t.connection.to_string(), &scope).await else {
        return Some(facts);
    };
    if !inventory.complete {
        return Some(facts);
    }
    // Bound the investigation to one owned, non-init container. Select
    // deterministically so page order cannot change the sampled identity.
    let Some(c) = inventory
        .containers
        .iter()
        .filter(|c| {
            !c.init
                && c.revision.is_some()
                && c.controller_uid
                    .as_ref()
                    .is_some_and(|id| owned.sets.contains(id))
                && owned
                    .pods
                    .iter()
                    .any(|(name, uid)| *name == c.pod && *uid == c.pod_uid)
        })
        .min_by_key(|c| (&c.pod_uid, &c.name))
    else {
        return Some(facts);
    };
    let Ok(uid) = Uuid::parse_str(&c.pod_uid) else {
        return Some(facts);
    };
    facts.pod = Some(uid);
    facts.revision = c.revision.as_ref().map(orbit_domain::canonical_checksum);
    facts.running = c.image_id.as_ref().map(orbit_domain::canonical_checksum);
    if let Ok(desired) = cfg
        .deployment_inventory(t.connection.to_string(), &scope)
        .await
    {
        if desired.complete {
            facts.desired = desired
                .templates
                .iter()
                .find(|row| {
                    row.uid == t.uid && row.deployment == t.name && row.name == c.name && !row.init
                })
                .map(|row| orbit_domain::canonical_checksum(&row.image));
        }
    }
    for previous in [false, true] {
        let args = json!({"namespace":t.namespace,"name":c.pod,"container":c.name,"podUid":c.pod_uid,
          "revision":c.revision,"previous":previous,"sinceSeconds":180});
        let Ok(value) = orbit_worker::telemetry::revision_signals(cfg, t.connection, &args).await
        else {
            continue;
        };
        let Some(records) = value["signals"]["records"].as_array() else {
            continue;
        };
        let signal = Signals {
            samples: records.len() as u16,
            anomalies: records
                .iter()
                .filter(|r| matches!(r[1].as_str(), Some("Error" | "Timeout" | "Warning")))
                .count() as u16,
            partial: value["signals"]["partial"] != false,
        };
        if previous {
            facts.previous = Some(signal)
        } else {
            facts.current = Some(signal)
        }
    }
    Some(facts)
}

pub(super) async fn run(
    client: WorkerClient,
    cfg: KubernetesClientConfig,
    target: Target,
    source: Uuid,
    claim: Claim,
) -> anyhow::Result<()> {
    let base = format!("/api/v1/worker/intake/sources/{source}");
    let Some(attempt): Option<Attempt> = client
        .post_json(&format!("{base}/investigate"), &claim)
        .await?
    else {
        return Ok(());
    };
    let evidence = tokio::time::timeout(Duration::from_secs(18), collect(&cfg, &target, &attempt))
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    let report = evidence
        .report(&attempt)
        .ok_or_else(|| anyhow::anyhow!("invalid evidence"))?;
    let delivery = Delivery {
        generation: claim.generation,
        attempt: attempt.attempt,
        evidence,
        report,
    };
    // A lost response is unknown. Re-submit only the exact same attempt and
    // content. The receiver either returns the original receipt or refuses.
    for _ in 0..2 {
        if let Ok(Ok(_)) = tokio::time::timeout(
            Duration::from_secs(4),
            client.post_json::<_, Uuid>(&format!("{base}/deliver"), &delivery),
        )
        .await
        {
            return Ok(());
        }
    }
    anyhow::bail!("delivery unknown")
}
