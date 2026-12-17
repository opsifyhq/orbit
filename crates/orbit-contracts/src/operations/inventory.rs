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
