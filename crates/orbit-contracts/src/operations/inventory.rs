use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Container {
    pub pod: String,
    pub pod_uid: String,
    pub controller_uid: Option<String>,
    pub revision: Option<String>,
    pub init: bool,
    pub name: String,
    pub image: String,
    pub image_id: Option<String>,
    pub phase: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Snapshot {
    pub version: u8,
    pub connection_id: String,
    pub namespace: String,
    pub resource_version: String,
    pub pod_count: usize,
    pub complete: bool,
    pub containers: Vec<Container>,
}
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Changes {
    pub added: Option<usize>,
    pub removed: Option<usize>,
    pub changed: usize,
}

fn index(s: &Snapshot) -> BTreeMap<(&str, bool, &str), &Container> {
    s.containers
        .iter()
        .map(|c| ((c.pod_uid.as_str(), c.init, c.name.as_str()), c))
        .collect()
}
impl Snapshot {
    /// Compare only snapshots the caller has independently authorized.
    pub fn compare(&self, older: &Self) -> Option<Changes> {
        if self.version != 1
            || older.version != 1
            || self.connection_id != older.connection_id
            || self.namespace != older.namespace
        {
            return None;
        }
        let a = index(older);
        let b = index(self);
        if a.len() != older.containers.len() || b.len() != self.containers.len() {
            return None;
        }
        Some(Changes {
            added: older
                .complete
                .then(|| b.keys().filter(|k| !a.contains_key(*k)).count()),
            removed: self
                .complete
                .then(|| a.keys().filter(|k| !b.contains_key(*k)).count()),
            changed: b
                .iter()
                .filter(|(k, v)| a.get(*k).is_some_and(|old| old != *v))
                .count(),
        })
    }
}
#[test]
fn same_tag_changed_content_and_incomplete_scans() {
    let a = Snapshot {
        version: 1,
        connection_id: "a".into(),
        namespace: "default".into(),
        resource_version: "1".into(),
        pod_count: 1,
        complete: true,
        containers: vec![Container {
            pod: "x".into(),
            pod_uid: "1".into(),
            controller_uid: None,
            revision: None,
            init: false,
            name: "web".into(),
            image: "web:current".into(),
            image_id: Some("old".into()),
            phase: None,
        }],
    };
    let saved = Snapshot::from_artifact(a.artifact().unwrap()).unwrap();
    assert_eq!(saved.compare(&a).unwrap().changed, 0);
    assert_eq!(saved.containers, a.containers);
    let mut b = a.clone();
    b.containers[0].image_id = Some("new".into());
    assert_eq!(b.compare(&a).unwrap().changed, 1);
    b.containers[0].pod_uid = "replacement".into();
    assert_eq!(
        b.compare(&a),
        Some(Changes {
            added: Some(1),
            removed: Some(1),
            changed: 0
        })
    );
    b.complete = false;
    assert_eq!(b.compare(&a).unwrap().removed, None);
    b.namespace = "other".into();
    assert_eq!(b.compare(&a), None);
}

impl Snapshot {
    /// Inventory v1 stores short string fields. Preserve coverage even for zero rows.
    pub fn artifact(&self) -> Result<serde_json::Value, String> {
        let mut items = vec![
            serde_json::json!({"kind":"pod-list-v1","name":self.namespace,"attributes":{
            "connection":self.connection_id,"resourceVersion":self.resource_version,"podCount":self.pod_count.to_string(),"complete":self.complete.to_string()
            }}),
        ];
        for c in &self.containers {
            let mut attrs = BTreeMap::new();
            for (key, value) in [
                ("pod", Some(&c.pod)),
                ("uid", Some(&c.pod_uid)),
                ("controller", c.controller_uid.as_ref()),
                ("revision", c.revision.as_ref()),
                ("image", Some(&c.image)),
                ("imageId", c.image_id.as_ref()),
                ("phase", c.phase.as_ref()),
            ] {
                if let Some(v) = value {
                    attrs.insert(key, v);
                }
            }
            items.push(serde_json::json!({"kind":if c.init{"init"}else{"container"},"name":c.name,"attributes":attrs}));
        }
        let content = serde_json::json!({"items":items});
        crate::artifact::admit("inventory", 1, &content).map_err(|e| e.to_string())?;
        Ok(content)
    }

    pub fn from_artifact(value: serde_json::Value) -> Option<Self> {
        let inventory: crate::artifact::Inventory = serde_json::from_value(value).ok()?;
        let mut items = inventory.items.into_iter();
        let header = items.next()?;
        if header.kind != "pod-list-v1" {
            return None;
        }
        let mut containers = vec![];
        for item in items {
            let mut fields = item.attributes;
            containers.push(Container {
                pod: fields.remove("pod")?,
                pod_uid: fields.remove("uid")?,
                controller_uid: fields.remove("controller"),
                revision: fields.remove("revision"),
                phase: fields.remove("phase"),
                image: fields.remove("image")?,
                image_id: fields.remove("imageId"),
                name: item.name,
                init: match item.kind.as_str() {
                    "init" => true,
                    "container" => false,
                    _ => return None,
                },
            });
        }
        let mut h = header.attributes;
        Some(Self {
            version: 1,
            connection_id: h.remove("connection")?,
            namespace: header.name,
            resource_version: h.remove("resourceVersion")?,
            pod_count: h.remove("podCount")?.parse().ok()?,
            complete: h.remove("complete")?.parse().ok()?,
            containers,
        })
    }
}

/// Desired state has no runtime identity. Keep it separate from pod observations.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TemplateImage {
    pub deployment: String,
    pub uid: String,
    pub revision: Option<String>,
    pub replicas: u32,
    pub init: bool,
    pub name: String,
    pub image: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeploymentSnapshot {
    pub connection_id: String,
    pub namespace: String,
    pub resource_version: String,
    pub deployment_count: usize,
    pub complete: bool,
    pub templates: Vec<TemplateImage>,
}

impl DeploymentSnapshot {
    fn index(&self) -> Option<BTreeMap<(&str, bool, &str), &TemplateImage>> {
        let mut rows = BTreeMap::new();
        let mut deployments = BTreeMap::new();
        for row in &self.templates {
            let identity = (&row.deployment, row.replicas, &row.revision);
            if row.uid.is_empty()
                || row.name.is_empty()
                || row.deployment.is_empty()
                || row.image.is_empty()
                || deployments
                    .insert(&row.uid, identity)
                    .is_some_and(|prior| prior != identity)
                || rows
                    .insert((row.uid.as_str(), row.init, row.name.as_str()), row)
                    .is_some()
            {
                return None;
            }
        }
        (deployments.len() == self.deployment_count).then_some(rows)
    }
    pub fn compare(&self, older: &Self) -> Option<Changes> {
        if self.connection_id != older.connection_id || self.namespace != older.namespace {
            return None;
        }
        let a = older.index()?;
        let b = self.index()?;
        Some(Changes {
            added: older
                .complete
                .then(|| b.keys().filter(|k| !a.contains_key(*k)).count()),
            removed: self
                .complete
                .then(|| a.keys().filter(|k| !b.contains_key(*k)).count()),
            changed: b
                .iter()
                .filter(|(k, v)| a.get(*k).is_some_and(|old| old != *v))
                .count(),
        })
    }

    pub fn artifact(&self) -> Result<serde_json::Value, String> {
        self.index().ok_or("invalid deployment inventory")?;
        let mut items = vec![
            serde_json::json!({"kind":"deployment-list-v1","name":self.namespace,"attributes":{
                "connection":self.connection_id,"resourceVersion":self.resource_version,"deploymentCount":self.deployment_count.to_string(),"complete":self.complete.to_string()
            }}),
        ];
        for row in &self.templates {
            let mut attrs = serde_json::json!({"deployment":row.deployment,"uid":row.uid,"replicas":row.replicas.to_string(),"image":row.image});
            if let Some(rev) = &row.revision {
                attrs["revision"] = serde_json::json!(rev);
            }
            items.push(serde_json::json!({"kind":if row.init{"init"}else{"container"},"name":row.name,"attributes":attrs}));
        }
        let content = serde_json::json!({"items":items});
        crate::artifact::admit("inventory", 1, &content).map_err(|e| e.to_string())?;
        Ok(content)
    }
    pub fn from_artifact(value: serde_json::Value) -> Option<Self> {
        let inventory: crate::artifact::Inventory = serde_json::from_value(value).ok()?;
        let mut items = inventory.items.into_iter();
        let header = items.next()?;
        if header.kind != "deployment-list-v1" {
            return None;
        }
        let mut h = header.attributes;
        let mut templates = vec![];
        for item in items {
            let mut f = item.attributes;
            templates.push(TemplateImage {
                deployment: f.remove("deployment")?,
                uid: f.remove("uid")?,
                revision: f.remove("revision"),
                replicas: f.remove("replicas")?.parse().ok()?,
                image: f.remove("image")?,
                name: item.name,
                init: match item.kind.as_str() {
                    "init" => true,
                    "container" => false,
                    _ => return None,
                },
            });
        }
        let snapshot = Self {
            connection_id: h.remove("connection")?,
            namespace: header.name,
            resource_version: h.remove("resourceVersion")?,
            deployment_count: h.remove("deploymentCount")?.parse().ok()?,
            complete: h.remove("complete")?.parse().ok()?,
            templates,
        };
        snapshot.index()?;
        Some(snapshot)
    }
}
