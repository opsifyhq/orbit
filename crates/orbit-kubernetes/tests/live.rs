//! Opt-in live cluster checks. See docs/development/testing.md for the
//! read-only command and the separate disposable namespace exercise.

fn required(name: &str) -> String {
    std::env::var(name)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| panic!("set {name} before selecting this live test"))
}

#[tokio::test]
#[ignore = "needs ORBIT_TEST_KUBECONFIG pointing at a reachable cluster"]
async fn client_certificate_kubeconfig_lists_namespaces() {
    let raw = required("ORBIT_TEST_KUBECONFIG");
    let config = serde_json::json!({ "authMode": "kubeconfig" });
    let client = orbit_kubernetes::KubernetesClientConfig::from_connection(&config, Some(raw))
        .expect("kubeconfig parses");
    let result = client
        .test_connection()
        .await
        .expect("client-certificate kubeconfig can reach the API");
    assert!(
        result["count"].as_u64().unwrap_or(0) >= 1,
        "expected at least one visible namespace: {result}"
    );
}

#[tokio::test]
#[ignore = "needs ORBIT_TEST_KUBECONFIG and ORBIT_TEST_KUBECTL_CONTEXT"]
async fn namespace_scan_finds_failed_pod_warning_event_and_logs() {
    let raw = required("ORBIT_TEST_KUBECONFIG");
    let context = required("ORBIT_TEST_KUBECTL_CONTEXT");
    let namespace = format!("orbit-e2e-{}", std::process::id());
    let kubectl = |args: &[&str]| {
        let status = std::process::Command::new("kubectl")
            .args(["--context", &context, "-n", &namespace])
            .args(args)
            .status()
            .expect("kubectl runs");
        assert!(status.success(), "kubectl {:?}", args);
    };
    let create = std::process::Command::new("kubectl")
        .args(["--context", &context, "create", "namespace", &namespace])
        .status()
        .expect("kubectl runs");
    assert!(create.success());
    kubectl(&[
        "run",
        "crash",
        "--image=busybox:1.36",
        "--restart=Never",
        "--",
        "sh",
        "-c",
        "echo boom; exit 1",
    ]);
    for _ in 0..30 {
        let phase = std::process::Command::new("kubectl")
            .args([
                "--context",
                &context,
                "-n",
                &namespace,
                "get",
                "pod",
                "crash",
                "-o",
                "jsonpath={.status.phase}",
            ])
            .output()
            .expect("kubectl runs");
        if String::from_utf8_lossy(&phase.stdout) == "Failed" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }

    let config = serde_json::json!({
        "authMode": "kubeconfig",
        "namespaces": [namespace],
        "defaultNamespace": namespace,
        "allowedResources": ["pods", "pods/log", "events"]
    });
    let client = orbit_kubernetes::KubernetesClientConfig::from_connection(&config, Some(raw))
        .expect("kubeconfig parses");
    let pods = client
        .invoke("pods.list", &serde_json::json!({}))
        .await
        .expect("pods list");
    assert!(pods["items"]
        .as_array()
        .is_some_and(|items| !items.is_empty()));
    let events = client
        .invoke("events.list", &serde_json::json!({}))
        .await
        .expect("events list");
    assert!(events["items"]
        .as_array()
        .is_some_and(|items| !items.is_empty()));
    let logs = client
        .invoke("pods.logs", &serde_json::json!({ "name": "crash" }))
        .await
        .expect("pod logs");
    assert!(logs["logs"].as_str().unwrap_or("").contains("boom"));

    let _ = std::process::Command::new("kubectl")
        .args([
            "--context",
            &context,
            "delete",
            "namespace",
            &namespace,
            "--wait=false",
        ])
        .status();
}

#[tokio::test]
#[ignore = "uses an existing approved namespace and scoped observer token"]
async fn observe_existing_namespace() {
    use orbit_contracts::intake::{Read, Scope, SourceReader};
    use orbit_contracts::work_decision::ReadAnswer;
    use orbit_kubernetes::observation::{NamespaceReader, Resource};
    let ns = required("ORBIT_TEST_NAMESPACE");
    let client=orbit_kubernetes::KubernetesClientConfig::from_connection(&serde_json::json!({"apiServer":required("ORBIT_TEST_API"),"caCert":required("ORBIT_TEST_CA"),"namespaces":[ns],"allowedResources":["pods","deployments","events"]}),Some(required("ORBIT_TEST_OBSERVER"))).unwrap();
    let connection = uuid::Uuid::now_v7();
    for resource in [Resource::Pods, Resource::Deployments, Resource::Warnings] {
        let mut reader =
            NamespaceReader::new(client.clone(), connection, &ns, resource, "").unwrap();
        let mut position = None;
        let mut count = 0;
        let mut finished = false;
        for _ in 0..100 {
            let Read::Records {
                scope: Scope::Snapshot { last, .. },
                records,
                checkpoint,
            } = reader.read(position.as_ref(), 2).await.expect("snapshot")
            else {
                panic!("expected snapshot")
            };
            count += records.len();
            position = checkpoint;
            if last {
                finished = true;
                break;
            }
        }
        assert!(finished);
        println!("{resource:?} count {count}");
        if resource == Resource::Pods {
            assert_eq!(
                count,
                required("ORBIT_EXPECT_PODS").parse::<usize>().unwrap()
            );
            assert!(matches!(
                reader
                    .read_identity(uuid::Uuid::now_v7(), &required("ORBIT_TEST_POD"))
                    .await,
                ReadAnswer::Found { .. }
            ));
        }
        assert!(matches!(
            reader.read(position.as_ref(), 2).await.unwrap(),
            Read::Idle
                | Read::Records {
                    scope: Scope::Changes,
                    ..
                }
        ));
    }
}

#[tokio::test]
#[ignore = "requires a namespace deployment observer and independent counts"]
async fn observe_deployment_inventory() {
    use orbit_contracts::operations::inventory::DeploymentSnapshot;
    use serde_json::json;
    let ns = required("ORBIT_TEST_NAMESPACE");
    let client = orbit_kubernetes::KubernetesClientConfig::from_connection(
        &json!({
            "apiServer":required("ORBIT_TEST_API"),"caCert":required("ORBIT_TEST_CA"),
            "namespaces":[ns],"allowedResources":["deployments"]
        }),
        Some(required("ORBIT_TEST_OBSERVER")),
    )
    .unwrap();
    let args = json!({"namespace":ns});
    let snapshot = client
        .deployment_inventory(uuid::Uuid::now_v7().to_string(), &args)
        .await
        .unwrap();
    assert!(snapshot.complete);
    assert_eq!(
        snapshot.deployment_count,
        required("ORBIT_EXPECT_DEPLOYMENTS")
            .parse::<usize>()
            .unwrap()
    );
    assert_eq!(
        snapshot.templates.len(),
        required("ORBIT_EXPECT_TEMPLATES").parse::<usize>().unwrap()
    );
    assert_eq!(
        snapshot
            .templates
            .iter()
            .filter(|r| r.replicas == 0)
            .count(),
        required("ORBIT_EXPECT_ZERO_TEMPLATES")
            .parse::<usize>()
            .unwrap()
    );
    let saved = DeploymentSnapshot::from_artifact(snapshot.artifact().unwrap()).unwrap();
    assert_eq!(saved.templates, snapshot.templates);
    assert_eq!(snapshot.compare(&saved).unwrap().changed, 0);
    assert!(client.inventory("id".into(), &args).await.is_err());
}
