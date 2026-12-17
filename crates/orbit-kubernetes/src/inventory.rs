use super::*;
use orbit_contracts::operations::inventory::{Container, Snapshot};
use std::collections::BTreeSet;

fn field(object: &Value, key: &str) -> Option<String> {
    object[key]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 1024 && !s.chars().any(char::is_control))
        .map(String::from)
}

fn project(pod: &Value, ns: &str) -> Option<Vec<Container>> {
    let m = &pod["metadata"];
    if m["namespace"].as_str() != Some(ns) {
        return None;
    }
    let owner = m["ownerReferences"]
        .as_array()
        .and_then(|a| a.iter().find(|r| r["controller"] == true))
        .and_then(|r| field(r, "uid"));
    let rev = field(&m["labels"], "controller-revision-hash")
        .or_else(|| field(&m["labels"], "pod-template-hash"));
    let mut rows = vec![];
    for (init, spec, status) in [
        (true, "initContainers", "initContainerStatuses"),
        (false, "containers", "containerStatuses"),
    ] {
        if init && pod["spec"][spec].is_null() {
            continue;
        }
        let list = pod["spec"][spec].as_array()?;
        if !init && list.is_empty() {
            return None;
        }
        for c in list {
            let name = field(c, "name")?;
            let image_id = pod["status"][status]
                .as_array()
                .and_then(|a| a.iter().find(|x| x["name"] == name))
                .and_then(|r| field(r, "imageID"));
            rows.push(Container {
                pod: field(m, "name")?,
                pod_uid: field(m, "uid")?,
                controller_uid: owner.clone(),
                revision: rev.clone(),
                init,
                name,
                image: field(c, "image")?,
                image_id,
                phase: field(&pod["status"], "phase"),
            });
        }
    }
    Some(rows)
}

impl KubernetesClientConfig {
    pub async fn inventory(&self, connection_id: String, args: &Value) -> Result<Snapshot, String> {
        if !self.resource_allowed("pods") {
            return Err("pods access required".into());
        }
        let namespace = self.namespace(args)?;
        let path = format!("/api/v1/namespaces/{namespace}/pods");
        let mut out = Snapshot {
            version: 1,
            connection_id,
            namespace,
            resource_version: String::new(),
            complete: false,
            pod_count: 0,
            containers: vec![],
        };
        let mut seen = BTreeSet::new();
        let mut cursor = String::new();
        for _ in 0..10 {
            let mut query = vec![("limit", "50".to_string())];
            if !cursor.is_empty() {
                query.push(("continue", cursor));
            }
            let page = match self.inventory_page(&path, &query).await {
                Ok(v) => v,
                Err(_) if out.pod_count > 0 => break,
                Err(e) => return Err(e),
            };
            let Some(rv) = field(&page["metadata"], "resourceVersion") else {
                break;
            };
            if !out.resource_version.is_empty() && out.resource_version != rv {
                break;
            }
            out.resource_version = rv;
            let Some(items) = page["items"].as_array() else {
                break;
            };
            for pod in items {
                let Some(rows) = project(pod, &out.namespace) else {
                    return Ok(out);
                };
                if out.containers.len() + rows.len() > 500 || !seen.insert(rows[0].pod_uid.clone())
                {
                    return Ok(out);
                }
                out.pod_count += 1;
                out.containers.extend(rows);
            }
            match page["metadata"].get("continue") {
                None => {
                    out.complete = true;
                    break;
                }
                Some(Value::String(s)) if s.is_empty() => {
                    out.complete = true;
                    break;
                }
                Some(Value::String(s)) if s.len() <= 8192 => cursor = s.clone(),
                _ => break,
            }
        }
        Ok(out)
    }

    async fn inventory_page(&self, path: &str, query: &[(&str, String)]) -> Result<Value, String> {
        let mut response = self.get(path, query).await?;
        if !response.status().is_success() {
            return Err(format!(
                "inventory unavailable ({})",
                response.status().as_u16()
            ));
        }
        let mut bytes = Vec::new();
        while let Some(c) = response
            .chunk()
            .await
            .map_err(|_| "inventory interrupted")?
        {
            if bytes.len() + c.len() > 4 * 1024 * 1024 {
                return Err("inventory page too large".into());
            }
            bytes.extend_from_slice(&c)
        }
        serde_json::from_slice(&bytes).map_err(|_| "invalid inventory response".into())
    }
}

#[test]
#[ignore = "pipe an authorized namespace PodList to stdin and set ORBIT_EXPECT_PODS"]
fn live_projection_counts() {
    let page: Value = serde_json::from_reader(std::io::stdin()).unwrap();
    let items = page["items"].as_array().unwrap();
    assert_eq!(
        items.len(),
        std::env::var("ORBIT_EXPECT_PODS")
            .unwrap()
            .parse::<usize>()
            .unwrap()
    );
    assert!(!items.is_empty());
    let namespace = items[0]["metadata"]["namespace"].as_str().unwrap();
    let mut count = 0;
    for item in items {
        let rows = project(item, namespace).unwrap();
        assert_eq!(
            rows.len(),
            item["spec"]["containers"].as_array().unwrap().len()
                + item["spec"]["initContainers"]
                    .as_array()
                    .map_or(0, Vec::len)
        );
        count += rows.len();
    }
    println!("{} pods, {count} containers", items.len());
}
