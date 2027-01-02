//! Two anonymized historical windows. Test inputs contain no expected labels.
use super::{Client, payload};
use serde_json::{Value, json};

#[test]
fn replay_late_rollback_finding_after_incomplete_inventory() {
    // Anonymized replay: the first report counted 71 paths and missed the
    // producer/consumer pair. No production source or transcript is required.
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    std::fs::create_dir(dir.join(".git")).unwrap();
    let mut paths = Vec::new();
    for index in 0..71 {
        let path = format!("Resource{index}.txt");
        std::fs::write(dir.join(&path), "fixture").unwrap();
        paths.push(path);
    }
    let cleanup = r#"class Transaction {
        boolean cleanup() {
            try { if (store.releaseAttempt(id, token, true)) { return true; } }
            catch (RuntimeException lostAck) {}
            return store.isActiveAttemptAbsent(id);
        }
    }"#;
    let recovery = r#"class Store {
        boolean reconcile(Document guard) {
            return guard == null || (Boolean.TRUE.equals(guard.getBoolean("confirmed"))
                && releaseAttempt(id, token, false));
        }
    }"#;
    for (name, source) in [("Transaction.java", cleanup), ("Store.java", recovery)] {
        std::fs::write(dir.join(name), source).unwrap();
        paths.push(name.to_owned());
    }
    let args = json!({"directory":dir,"scope":"branch","depth":"exhaustive",
        "manifest":{"complete":true,"file_count":73,"paths":paths,"removed_paths":[],
        "base":"a".repeat(40),"head":"b".repeat(40)}});
    let mut client = Client::new(dir);
    let (before, rows, _) = collect_pages(&mut client, "review_risk_patterns", &args, "evidence");
    let risk = rows
        .iter()
        .find(|row| row["rule"] == "unconfirmed-rollback-cleanup")
        .unwrap();
    assert_eq!(risk["path"], "Transaction.java");
    assert_eq!(risk["downstream"]["path"], "Store.java");
    assert!(risk["flow_group"].is_string());
    let mut start = args.clone();
    start["verified_file_count"] = json!(73);
    start["review_mode"] = json!("independent");
    start["provenance"] = json!("blind_full");
    let session = payload(&client.call("review_start", start));
    let packet = payload(&client.call(
        "review_next",
        json!({
            "directory":dir, "session_id": session["session_id"]
        }),
    ));
    assert_eq!(packet["items"][0]["scenario"]["evidence_id"], risk["id"]);
    assert_eq!(
        packet["items"][0]["template"]["evidence"]["corroboration"],
        risk["downstream"]
    );
    let (_, probes, _) = collect_pages(&mut client, "review_scenarios", &args, "scenarios");
    assert!(
        probes
            .iter()
            .filter(|row| row["evidence_id"] == risk["id"])
            .count()
            >= 2
    );

    let corrected = recovery.replace(
        "Boolean.TRUE.equals(guard.getBoolean(\"confirmed\"))",
        "canSafelyRecover(guard)",
    );
    std::fs::write(dir.join("Store.java"), corrected).unwrap();
    let (after, rows, _) = collect_pages(&mut client, "review_risk_patterns", &args, "evidence");
    assert_ne!(before, after);
    assert!(
        !rows
            .iter()
            .any(|row| row["rule"] == "unconfirmed-rollback-cleanup")
    );
}

#[test]
fn replay_review_sessions() {
    let fixture: Value = serde_json::from_str(include_str!("review_sessions.json")).unwrap();
    let cases = fixture["cases"].as_array().unwrap();
    let controls = fixture["controls"].as_array().unwrap();
    for window in fixture["windows"].as_array().unwrap() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path();
        std::fs::create_dir(directory.join(".git")).unwrap();
        let selected: Vec<_> = cases
            .iter()
            .filter(|x| x["window"] == window["window"])
            .collect();
        assert!(!selected.is_empty());
        let mut paths = Vec::new();
        for case in selected.iter().copied().chain(controls) {
            let path = case["path"].as_str().unwrap();
            std::fs::write(directory.join(path), case["source"].as_str().unwrap()).unwrap();
            paths.push(path);
        }
        let mut client = Client::new(directory);
        let mut args = json!({"directory":directory,"scope":"branch","depth":"exhaustive",
            "manifest":{"complete":true,"paths":paths,"removed_paths":[]}});
        let first = payload(&client.call("review_risk_patterns", args.clone()));
        args["manifest"]["paths"].as_array_mut().unwrap().reverse();
        let second = payload(&client.call("review_risk_patterns", args.clone()));
        assert_eq!(first, second);
        assert_eq!(first["complete"], true, "{first}");
        let report = payload(&client.call("review_scenarios", args));
        assert_eq!(report["fingerprint"], first["fingerprint"]);
        check_observations(&first, &report, &selected, controls);
    }
}

fn collect_pages(
    client: &mut Client,
    tool: &str,
    args: &Value,
    key: &str,
) -> (Value, Vec<Value>, usize) {
    let mut request = args.clone();
    let mut rows = Vec::new();
    let mut fingerprint = Value::Null;
    let mut cursors = std::collections::BTreeSet::new();
    loop {
        let response = client.call(tool, request.clone());
        assert_ne!(response["result"]["isError"], true, "{response}");
        let page = payload(&response);
        assert!(page["gaps"].as_array().unwrap().is_empty(), "{page}");
        assert!(page["fingerprint"].is_string());
        if fingerprint.is_null() {
            fingerprint = page["fingerprint"].clone();
        }
        assert_eq!(fingerprint, page["fingerprint"]);
        rows.extend(page[key].as_array().unwrap().iter().cloned());
        let Some(cursor) = page["next_cursor"].as_str() else {
            break;
        };
        assert!(cursors.insert(cursor.to_owned()) && cursors.len() < 500);
        request["cursor"] = json!(cursor);
    }
    (fingerprint, rows, cursors.len() + 1)
}

fn historical_manifest(root: &std::path::Path, sample: &Value) -> Value {
    let mut paths = Vec::new();
    for (group, suffix) in [
        ("production", "java"),
        ("tests", "java"),
        ("resources", "yml"),
    ] {
        std::fs::create_dir(root.join(group)).unwrap();
        for index in 0..sample[group].as_u64().unwrap() {
            let path = format!("{group}/Case{index}.{suffix}");
            let source = match (group, index) {
                ("production", 0) => {
                    let mut code = String::from(
                        "boolean isPending(Document row) {\nvar id = row.get(\"id\");\nif (id == null) return true;\n",
                    );
                    // More than one response even when this file is the only input.
                    for i in 0..sample["visible_circular_rows"]
                        .as_u64()
                        .unwrap()
                        .div_ceil(2)
                    {
                        code.push_str(&format!("int n{i} = number.intValue();\n"));
                    }
                    code.push_str("return false;\n}");
                    code
                }
                ("production", 45) => {
                    "var raw = row.get(ID);\nrequire(raw instanceof String);".into()
                }
                ("tests", 0) => "assertThat(query).containsKey(\"guard\");".into(),
                ("resources", _) => "enabled: true\n".into(),
                _ => format!("class Example{index} {{}}"),
            };
            std::fs::write(root.join(&path), source).unwrap();
            paths.push(path);
        }
    }
    assert_eq!(paths.len(), 73);
    json!({"directory":root, "scope":"branch","depth":"exhaustive",
        "manifest":{"complete":true,"file_count":paths.len(),"base":"a".repeat(40),
        "head":"b".repeat(40),"paths":paths,"removed_paths":[]}})
}

#[test]
fn replay_false_clean_with_full_context_and_circular_attestations() {
    let fixture: Value = serde_json::from_str(include_str!("review_sessions.json")).unwrap();
    let sample = &fixture["false_clean"];
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join(".git")).unwrap();
    let args = historical_manifest(root.path(), sample);
    let mut client = Client::with_flags(root.path(), &["--max-response-bytes", "8192"]);
    let (fingerprint, files, _) = collect_pages(&mut client, "review_inventory", &args, "files");
    assert_eq!(files.len(), 73);
    let (risk_fp, risks, pages) =
        collect_pages(&mut client, "review_risk_patterns", &args, "evidence");
    assert_eq!(risk_fp, fingerprint);
    assert!(pages > 1);
    assert!(
        risks
            .iter()
            .any(|r| r["path"] == "tests/Case0.java" && r["rule"] == "existence-only-assertion")
    );
    assert!(
        risks
            .iter()
            .any(|r| r["path"] == "production/Case0.java"
                && r["rule"] == "string-selection-conflict")
    );
    let (scenario_fp, scenarios, pages) =
        collect_pages(&mut client, "review_scenarios", &args, "scenarios");
    assert_eq!(scenario_fp, fingerprint);
    assert!(pages > 1);
    let ids: std::collections::BTreeSet<_> = scenarios
        .iter()
        .map(|s| s["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids.len(), scenarios.len());
    assert!(ids.len() >= sample["visible_circular_rows"].as_u64().unwrap() as usize);
    assert_eq!(
        scenarios
            .iter()
            .filter_map(|s| s["path"].as_str())
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        files.len()
    );
    let single = json!({"directory":root.path(),"scope":"paths","depth":"exhaustive",
        "paths":["production/Case0.java"]});
    let (single_fp, single_rows, single_pages) =
        collect_pages(&mut client, "review_scenarios", &single, "scenarios");
    assert_ne!(single_fp, fingerprint);
    assert!(single_pages > 1);
    assert!(single_rows.len() >= sample["visible_circular_rows"].as_u64().unwrap() as usize);
    assert!(
        single_rows
            .iter()
            .all(|row| row.get("downstream").is_none())
    );
    let mut narrowed = args.clone();
    narrowed["manifest"]["paths"].as_array_mut().unwrap().pop();
    assert_eq!(
        client.call("review_inventory", narrowed)["result"]["isError"],
        true
    );
    let mut coverage = args;
    coverage["fingerprint"] = fingerprint;
    coverage["examined"] = json!(
        scenarios
            .iter()
            .map(|s| json!({"id":s["id"], "evidence":s["evidence_id"]}))
            .collect::<Vec<_>>()
    );
    let rejected = payload(&client.call("review_coverage", coverage.clone()));
    assert_eq!(rejected["status"], "INCOMPLETE", "{rejected}");
    assert_eq!(rejected["examined"], 0);
    assert_eq!(rejected["invalid"], ids.len());
    assert!(rejected["next_cursor"].is_string());
    coverage["cursor"] = rejected["next_cursor"].clone();
    let next = payload(&client.call("review_coverage", coverage.clone()));
    assert_eq!(next["status"], "INCOMPLETE");
    assert_ne!(next["gaps"][0]["id"], rejected["gaps"][0]["id"]);
    // Structured but duplicated boilerplate must also fail; this request
    // exercises the larger bounded coverage envelope without shrinking scope.
    coverage.as_object_mut().unwrap().remove("cursor");
    coverage["examined"] = json!(scenarios.iter().map(|s| json!({
        "id":s["id"], "evidence":{
            "source":{"path":s["path"],"line":s["line"].as_u64().unwrap_or(1)},
            "observation":"The reviewed branch preserves the supplied value",
            "input":"A complete record with a replacement value",
            "expected":"The record remains eligible for processing",
            "observed":"The transformation path is still reachable",
            "rationale":"This deliberately repeated statement lacks scenario-specific support. ".repeat(5),
            "variants_complete": true,
            "disposition":"refuted"
        }
    })).collect::<Vec<_>>());
    assert!(coverage.to_string().len() > 256 * 1024);
    let cloned = payload(&client.call("review_coverage", coverage));
    assert_eq!(cloned["status"], "INCOMPLETE", "{cloned}");
    assert_eq!(cloned["examined"], 0);
}

fn check_observations(first: &Value, report: &Value, selected: &[&Value], controls: &[Value]) {
    let evidence = first["evidence"].as_array().unwrap();
    let scenarios = report["scenarios"].as_array().unwrap();
    for case in selected {
        let hit = evidence
            .iter()
            .find(|row| {
                ["rule", "line", "path"]
                    .iter()
                    .all(|key| row[*key] == case[*key])
            })
            .unwrap_or_else(|| panic!("missing evidence for {case}: {first}"));
        let probes = scenarios
            .iter()
            .filter(|row| row["evidence_id"] == hit["id"]);
        assert!(probes.count() >= 2, "missing adversarial probe for {case}");
    }
    for control in controls {
        assert!(!evidence.iter().any(|row| row["path"] == control["path"]));
    }
}
