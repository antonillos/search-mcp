use super::{Client, payload};
use serde_json::{Value, json};
use std::path::Path;

const SOURCE: &str = "class Case { Object read(Document doc) { return doc.get(\"name\"); } }";

fn fixture() -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join(".git")).unwrap();
    std::fs::write(root.path().join("Case.java"), SOURCE).unwrap();
    root
}

fn args(root: &Path) -> Value {
    json!({"directory": root, "scope": "paths", "depth": "standard", "paths": ["Case.java"]})
}

fn invoke(client: &mut Client, name: &str, args: &Value) -> Value {
    payload(&client.call(name, args.clone()))
}

fn pinned_branch(directory: &Path, paths: &[String]) -> Value {
    json!({
        "directory": directory, "scope": "branch", "depth": "exhaustive",
        "manifest": {
            "complete": true, "paths": paths, "removed_paths": [],
            "base": "1".repeat(40), "head": "2".repeat(40), "file_count": paths.len()
        }
    })
}

fn examination(scenario: &Value, ordinal: usize) -> Value {
    let (input, outcome) = if scenario["name"].as_str().unwrap().starts_with("Compare") {
        (
            "Missing key and explicit null against a typed string",
            "Only the present typed field returns a nonnull value",
        )
    } else {
        (
            "A numeric value supplied in the string field",
            "Caller receives the original number without substituting a missing value",
        )
    };
    json!({
        "id": scenario["id"],
        "evidence": {
            "source": {"path": scenario["path"], "line": scenario["line"].as_u64().unwrap_or(1)},
            "observation": format!("Observed predicate {ordinal} in scoped fixture"),
            "input": input,
            "expected": outcome,
            "observed": outcome,
            "variants_complete": true,
            "disposition": "refuted",
            "rationale": "Read operation preserves caller-visible state"
        }
    })
}

#[test]
fn review_coverage_requires_current_and_examined_evidence() {
    let root = fixture();
    let mut client = Client::new(root.path());
    let mut request = pinned_branch(root.path(), &["Case.java".into()]);
    let inventory = invoke(&mut client, "review_inventory", &request);
    assert_eq!(inventory["complete"], true, "{inventory}");
    assert_eq!(inventory["files"][0]["path"], "Case.java");
    let risks = invoke(&mut client, "review_risk_patterns", &request);
    assert!(!risks["evidence"].as_array().unwrap().is_empty(), "{risks}");
    assert!(!risks.to_string().contains("doc.get"));
    let scenarios = invoke(&mut client, "review_scenarios", &request);
    assert_eq!(scenarios["fingerprint"], inventory["fingerprint"]);
    assert_eq!(risks["fingerprint"], inventory["fingerprint"]);
    assert_eq!(scenarios, invoke(&mut client, "review_scenarios", &request));

    request["fingerprint"] = scenarios["fingerprint"].clone();
    request["examined"] = json!([]);
    assert_eq!(
        invoke(&mut client, "review_coverage", &request)["status"],
        "UNPROVEN"
    );

    let examined: Vec<_> = scenarios["scenarios"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
        .map(|(index, scenario)| examination(scenario, index))
        .collect();
    assert!(!examined.is_empty());
    request["examined"] = json!(examined);
    let status = invoke(&mut client, "review_coverage", &request);
    assert_eq!(status["status"], "CLEAN", "{status}");
    request["examined"][0]["evidence"]["disposition"] = json!("inconclusive");
    assert_eq!(
        invoke(&mut client, "review_coverage", &request)["status"],
        "UNPROVEN"
    );
    request["examined"][0]["evidence"]["disposition"] = json!("finding");
    assert_eq!(
        invoke(&mut client, "review_coverage", &request)["status"],
        "INCOMPLETE"
    );
    request["examined"][0]["evidence"]["observed"] =
        json!("The returned value is silently discarded by the caller");
    assert_eq!(
        invoke(&mut client, "review_coverage", &request)["status"],
        "FINDINGS"
    );

    let mut subset = args(root.path());
    subset["depth"] = json!("exhaustive");
    subset["fingerprint"] = invoke(&mut client, "review_scenarios", &subset)["fingerprint"].clone();
    subset["examined"] = json!(examined);
    let scoped = invoke(&mut client, "review_coverage", &subset);
    assert_ne!(scoped["status"], "CLEAN");
    assert_eq!(scoped["gaps"][0]["reason"], "path_scope_only");

    std::fs::write(root.path().join("Case.java"), format!("{SOURCE}\n")).unwrap();
    let stale = invoke(&mut client, "review_coverage", &request);
    assert_eq!(stale["status"], "INCOMPLETE");
    assert_eq!(stale["gaps"][0]["reason"], "stale_fingerprint");
}

#[test]
fn review_reports_inventory_gaps_and_rejects_traversal() {
    let root = fixture();
    let mut client = Client::new(root.path());
    let mut request = args(root.path());
    request["paths"] = json!(["../outside"]);
    let bad = client.call("review_inventory", request);
    assert_eq!(bad["result"]["isError"], true);

    let outside = tempfile::NamedTempFile::new().unwrap();
    std::os::unix::fs::symlink(outside.path(), root.path().join("Alias.java")).unwrap();
    std::fs::write(root.path().join("secret.java"), "private content").unwrap();
    std::fs::write(root.path().join("notes.txt"), "unsupported source").unwrap();
    let branch = json!({
        "directory": root.path(), "scope": "branch", "depth": "exhaustive",
        "manifest": {
            "complete": false,
            "paths": ["Case.java", "Missing.java", "Alias.java", "secret.java", "notes.txt"],
            "removed_paths": ["Removed.java"]
        }
    });
    let incomplete = invoke(&mut client, "review_inventory", &branch);
    assert_eq!(incomplete["complete"], false);
    assert!(incomplete["fingerprint"].is_string());
    let gaps = incomplete["gaps"].as_array().unwrap();
    for reason in [
        "caller_manifest_incomplete",
        "base_side_evidence_required",
        "path_not_indexed",
        "restricted_path",
    ] {
        assert!(
            gaps.iter().any(|gap| gap["reason"] == reason),
            "{incomplete}"
        );
    }
    assert!(gaps.iter().any(|gap| gap["path"] == "Alias.java"));
    assert!(!incomplete.to_string().contains("secret.java"));
    assert!(
        incomplete["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|file| file["path"] == "notes.txt")
    );
}

fn collect(
    client: &mut Client,
    name: &str,
    args: &Value,
    limit: usize,
    row_key: &str,
) -> (Value, Vec<Value>, usize) {
    let mut cursor = Value::Null;
    let mut data = Vec::new();
    let mut page_count = 0;
    let mut fingerprint = Value::Null;
    loop {
        let mut request = args.clone();
        if !cursor.is_null() {
            request["cursor"] = cursor;
        }
        client.send(super::call_request(1, name, request));
        let (response, size) = client.receive();
        assert!(size <= limit, "{size} > {limit}");
        let page = payload(&response);
        assert_eq!(page["truncated"], false, "{page}");
        if page_count > 0 {
            assert_eq!(page["fingerprint"], fingerprint);
        }
        fingerprint = page["fingerprint"].clone();
        data.extend(page[row_key].as_array().unwrap().iter().cloned());
        page_count += 1;
        assert!(page_count < 512);
        cursor = page["next_cursor"].clone();
        if cursor.is_null() {
            return (page, data, page_count);
        }
    }
}

#[test]
fn review_paginates_full_manifest_outputs_and_rejects_stale_cursors() {
    let root = fixture();
    let mut paths = Vec::new();
    for dir in ["src", "tests", "resources"] {
        std::fs::create_dir(root.path().join(dir)).unwrap();
    }
    for i in 0..73 {
        let (path, content) = match i {
            0 => ("tests/Test.java".into(), "class Test {}".into()),
            1 => ("resources/config.txt".into(), "fixture=enabled".into()),
            _ => (
                format!("src/Case{i}.java"),
                format!(
                    "class Case{i} {{\n Object first(Document doc) {{ return doc.get(\"name\"); }}\n Object second(Document doc) {{ return doc.get(\"field\"); }}\n }}"
                ),
            ),
        };
        std::fs::write(root.path().join(&path), content).unwrap();
        paths.push(path);
    }
    let request = pinned_branch(root.path(), &paths);
    let mut client = Client::with_flags(root.path(), &["--max-response-bytes", "8192"]);
    let (inventory, files, _) = collect(&mut client, "review_inventory", &request, 8192, "files");
    assert_eq!(files.len(), paths.len());
    let (risk, evidence, evidence_pages) = collect(
        &mut client,
        "review_risk_patterns",
        &request,
        8192,
        "evidence",
    );
    assert!(evidence_pages > 1);
    assert_eq!(risk["fingerprint"], inventory["fingerprint"]);
    assert!(
        evidence
            .iter()
            .all(|row| row["path"].as_str().unwrap().starts_with("src/"))
    );
    let (report, scenarios, scenario_pages) =
        collect(&mut client, "review_scenarios", &request, 8192, "scenarios");
    assert!(scenario_pages > 1);
    assert_eq!(report["fingerprint"], inventory["fingerprint"]);
    assert!(scenarios.len() > 200, "{}", scenarios.len());
    let ids: std::collections::BTreeSet<_> = scenarios
        .iter()
        .map(|row| row["id"].as_str().unwrap())
        .collect();
    assert_eq!(scenarios.len(), ids.len());
    for path in ["tests/Test.java", "resources/config.txt"] {
        assert!(
            scenarios
                .iter()
                .any(|row| row["path"] == path && row["name"] == "manual_file_review")
        );
    }

    let mut coverage = request.clone();
    coverage["fingerprint"] = inventory["fingerprint"].clone();
    coverage["examined"] = json!(
        scenarios
            .iter()
            .enumerate()
            .map(|(index, scenario)| examination(scenario, index))
            .collect::<Vec<_>>()
    );
    let (report, gaps, coverage_pages) =
        collect(&mut client, "review_coverage", &coverage, 8192, "gaps");
    assert!(coverage_pages > 1);
    assert_eq!(report["status"], "INCOMPLETE", "{report}");
    assert_eq!(report["invalid"], scenarios.len());
    assert_eq!(gaps.len(), scenarios.len());
    assert!(
        gaps.iter()
            .all(|gap| gap["reason"] == "reused_scenario_evidence")
    );
    let coverage_first = invoke(&mut client, "review_coverage", &coverage);
    coverage["cursor"] = coverage_first["next_cursor"].clone();
    coverage["examined"][0]["evidence"]["observation"] =
        json!("Changed input invalidates the cursor");
    assert_eq!(
        client.call("review_coverage", coverage)["result"]["isError"],
        true
    );

    let first = invoke(&mut client, "review_scenarios", &request);
    let mut continuation = request;
    continuation["cursor"] = first["next_cursor"].clone();
    std::fs::write(root.path().join("resources/config.txt"), "fixture=changed").unwrap();
    assert_eq!(
        client.call("review_scenarios", continuation)["result"]["isError"],
        true
    );
}

#[test]
fn review_paginates_inventory_gaps_within_minimum_response_budget() {
    let root = fixture();
    let mut client = Client::with_flags(root.path(), &["--max-response-bytes", "512"]);
    let mut request = args(root.path());
    request["paths"] = json!(
        (0..40)
            .map(|id| format!("Missing{id}.java"))
            .collect::<Vec<_>>()
    );
    let (page, gaps, count) = collect(&mut client, "review_inventory", &request, 512, "gaps");
    assert_eq!(page["complete"], false);
    assert_eq!(gaps.len(), 40);
    assert!(count > 1);
}
