use super::{Client, payload};
use serde_json::{Value, json};
use std::path::Path;

fn collect_receipts(
    client: &mut Client,
    tool: &str,
    request: &Value,
    field: &str,
) -> (Value, Vec<Value>, Vec<Value>) {
    let mut request = request.clone();
    let mut rows = Vec::new();
    let mut receipts = Vec::new();
    loop {
        let page = invoke(client, tool, &request);
        assert!(page["page_receipt"].is_string(), "{tool}: {page}");
        receipts.push(page["page_receipt"].clone());
        rows.extend(page[field].as_array().unwrap().iter().cloned());
        let Some(cursor) = page["next_cursor"].as_str() else {
            return (page["fingerprint"].clone(), rows, receipts);
        };
        request["cursor"] = json!(cursor);
    }
}

#[test]
fn review_finalize_replays_false_clean_gates_and_green_control() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join(".git")).unwrap();
    let files: Vec<_> = (0..71)
        .map(|index| {
            let path = format!("case{index}.yml");
            std::fs::write(root.path().join(&path), format!("expected: {index}\n")).unwrap();
            path
        })
        .collect();
    let mut client = Client::with_flags(root.path(), &["--max-response-bytes", "8192"]);
    let mut request = pinned_branch(root.path(), &files);
    let (_, _, inventory) = collect_receipts(&mut client, "review_inventory", &request, "files");
    let (_, _, risks) = collect_receipts(&mut client, "review_risk_patterns", &request, "evidence");
    let (fingerprint, scenarios, probes) =
        collect_receipts(&mut client, "review_scenarios", &request, "scenarios");
    assert!(inventory.len() > 1 && probes.len() > 1);
    request["fingerprint"] = fingerprint;
    request["review_mode"] = json!("independent");
    request["examined"] = json!(
        scenarios
            .iter()
            .enumerate()
            .map(|(index, scenario)| {
                let mut row = examination(scenario, index);
                row["evidence"]["input"] =
                    json!(format!("A configuration with expected value {index}"));
                row
            })
            .collect::<Vec<_>>()
    );

    let (_, _, coverage) =
        collect_receipts(&mut client, "review_coverage", &request, "evidence_links");
    assert!(coverage.len() > 1);
    let mut final_request = request.clone();
    final_request["verified_file_count"] = json!(71);
    final_request["independent_review"] = json!("passed");
    let mut hypothesis = examination(&scenarios[0], 0);
    hypothesis["id"] = json!("configuration-default");
    hypothesis["evidence"]["observation"] =
        json!("The fixture explicitly provides the expected setting");
    hypothesis["evidence"]["input"] = json!("Configuration with a declared expected setting");
    final_request["hypotheses"] = json!([hypothesis]);
    final_request["passes"] = json!({
        "review_inventory": inventory, "review_risk_patterns": risks,
        "review_scenarios": probes, "review_coverage": coverage
    });
    let mut page_request = final_request.clone();
    let mut green = invoke(&mut client, "review_finalize", &page_request);
    let mut seen = std::collections::BTreeSet::new();
    while let Some(cursor) = green["next_cursor"].as_str() {
        assert!(seen.insert(cursor.to_owned()));
        assert_eq!(green["status"], "INCOMPLETE");
        assert_eq!(green["complete"], false);
        page_request["cursor"] = json!(cursor);
        green = invoke(&mut client, "review_finalize", &page_request);
    }
    assert!(!seen.is_empty());
    assert_eq!(green["status"], "CLEAN", "{green}");
    assert_eq!(green["complete"], true);

    let mut b09 = final_request.clone();
    b09["verified_file_count"] = json!(73);
    let count = invoke(&mut client, "review_finalize", &b09);
    assert_eq!(count["status"], "INCOMPLETE");
    assert_eq!(count["manifest_count"], 71);
    assert!(
        count["gaps"]
            .as_array()
            .unwrap()
            .iter()
            .any(|g| g["reason"] == "verified_manifest_count_mismatch")
    );

    let mut b10 = final_request.clone();
    b10["independent_review"] = json!("failed");
    assert_eq!(
        invoke(&mut client, "review_finalize", &b10)["status"],
        "UNPROVEN"
    );

    let mut b11 = final_request.clone();
    request["examined"].as_array_mut().unwrap().pop();
    let (_, _, coverage) =
        collect_receipts(&mut client, "review_coverage", &request, "evidence_links");
    b11["examined"] = request["examined"].clone();
    b11["passes"]["review_coverage"] = json!(coverage);
    let pending = invoke(&mut client, "review_finalize", &b11);
    assert_eq!(pending["status"], "INCOMPLETE");
    assert_eq!(pending["missing"], 1);

    let mut b12 = final_request.clone();
    b12["passes"] = json!({});
    let discovery = invoke(&mut client, "review_finalize", &b12);
    assert_eq!(discovery["status"], "INCOMPLETE");
    assert_eq!(discovery["gap_count"], 4);

    let mut dropped_page = final_request.clone();
    dropped_page["passes"]["review_inventory"]
        .as_array_mut()
        .unwrap()
        .remove(0);
    assert_eq!(
        invoke(&mut client, "review_finalize", &dropped_page)["status"],
        "INCOMPLETE"
    );

    let mut changed_evidence = final_request.clone();
    changed_evidence["examined"][0]["evidence"]["rationale"] =
        json!("The fixture explicitly supplies the value read here");
    let changed = invoke(&mut client, "review_finalize", &changed_evidence);
    assert_eq!(changed["status"], "INCOMPLETE");
    assert!(
        changed["gaps"]
            .as_array()
            .unwrap()
            .iter()
            .any(|g| { g["reason"] == "review_pass_incomplete" && g["tool"] == "review_coverage" })
    );

    let mut unresolved = final_request.clone();
    unresolved["hypotheses"][0]["evidence"]["variants_complete"] = json!(false);
    assert_eq!(
        invoke(&mut client, "review_finalize", &unresolved)["status"],
        "UNPROVEN"
    );

    let mut finding = b11;
    request["examined"][0]["evidence"]["disposition"] = json!("finding");
    request["examined"][0]["evidence"]["observed"] =
        json!("The configured value is discarded by the reader");
    request["examined"][0]["evidence"]["variants_complete"] = json!(false);
    let (_, _, coverage) =
        collect_receipts(&mut client, "review_coverage", &request, "evidence_links");
    finding["examined"] = request["examined"].clone();
    finding["passes"]["review_coverage"] = json!(coverage);
    let result = invoke(&mut client, "review_finalize", &finding);
    assert_eq!(result["status"], "FINDINGS");
    assert_eq!(result["findings"], 1);
    assert_eq!(result["finding_count"], 1);
    assert!(
        result["priority_groups"]
            .as_array()
            .unwrap()
            .iter()
            .any(|group| {
                group["priority"] == "finding"
                    && group["entries"][0]["scenario_id"] == request["examined"][0]["id"]
            })
    );
    assert_eq!(result["missing"], 1);
    assert_eq!(result["unproven"], 1);
    assert_eq!(result["complete"], false);
    assert!(
        result["gaps"]
            .as_array()
            .unwrap()
            .iter()
            .any(|g| g["reason"] == "unresolved_variants")
    );
}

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

#[test]
fn session_only_closes_fresh_independent_reviews() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    std::fs::create_dir(dir.join(".git")).unwrap();
    std::fs::write(dir.join("setting.yml"), "expected: 42").unwrap();
    let mut client = Client::new(dir);
    for (mode, provenance, expected) in [
        ("assisted", "delta", "UNPROVEN"),
        ("assisted", "assisted", "UNPROVEN"),
        ("independent", "blind_full", "CLEAN"),
    ] {
        let mut start = pinned_branch(dir, &["setting.yml".into()]);
        start["verified_file_count"] = json!(1);
        start["review_mode"] = json!(mode);
        start["provenance"] = json!(provenance);
        let session = invoke(&mut client, "review_start", &start);
        let mut handle = json!({"directory":dir,"session_id":session["session_id"]});
        let packet = invoke(&mut client, "review_next", &handle);
        let mut batch = handle.clone();
        let row = examination(&packet["items"][0]["scenario"], 0);
        let mut hypothesis = row.clone();
        hypothesis["id"] = json!("configuration-default");
        hypothesis["evidence"]["input"] = json!("Configuration with a declared expected setting");
        batch["examined"] = json!([row]);
        if mode == "independent" {
            let mut partial = batch.clone();
            partial["examined"][0]["evidence"]["disposition"] = json!("inconclusive");
            partial["examined"][0]["evidence"]["variants_complete"] = json!(false);
            assert_eq!(
                invoke(&mut client, "review_record", &partial)["accepted"],
                true
            );
            let retry = invoke(&mut client, "review_next", &handle);
            assert_eq!(retry["items"][0]["retry"], true);
            assert_eq!(
                invoke(&mut client, "review_record", &batch)["accepted"],
                true
            );
            let mut empty = handle.clone();
            empty["independent_review"] = json!("passed");
            empty["report"] = json!({"findings":[],"hypotheses":[],"hypothesis_findings":[]});
            let clean = invoke(&mut client, "review_finish", &empty);
            assert_eq!(clean["status"], "CLEAN", "{clean}");
        }
        batch["hypotheses"] = json!([hypothesis]);
        let result = invoke(&mut client, "review_record", &batch);
        assert_eq!(result["accepted"], true, "{result}");
        handle["independent_review"] = json!("passed");
        let omitted = invoke(&mut client, "review_finish", &handle);
        assert_eq!(omitted["status"], "INCOMPLETE");
        handle["report"] =
            json!({"findings":[],"hypotheses":["configuration-default"],"hypothesis_findings":[]});
        let verdict = invoke(&mut client, "review_finish", &handle);
        assert_eq!(verdict["status"], expected, "{verdict}");
    }
}

// Synthetic workload matching the latest 3807 session, without production source.
#[test]
fn session_replay_preserves_partial_coverage_and_invalidates_changed_rows() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    std::fs::create_dir(dir.join(".git")).unwrap();
    let mut files = Vec::new();
    for index in 0..73 {
        let path = format!("Source{index}.java");
        let body = match index {
            0 => "value.intValue();\n".repeat(19),
            1..=30 => "value.intValue();\n".repeat(20),
            _ => "class Example {}\n".to_string(),
        };
        std::fs::write(dir.join(&path), body).unwrap();
        files.push(path);
    }
    let mut client = Client::with_flags(dir, &["--max-response-bytes", "65536"]);
    let mut start = pinned_branch(dir, &files);
    start["verified_file_count"] = json!(73);
    start["review_mode"] = json!("assisted");
    start["provenance"] = json!("delta");
    let session = invoke(&mut client, "review_start", &start);
    assert_eq!(session["risks"], 619);
    assert_eq!(session["expected"], 1280);
    assert_eq!(session["mechanical"]["complete"], true);
    let handle = json!({"directory":dir,"session_id":session["session_id"]});
    let packet = invoke(&mut client, "review_next", &handle);
    let rows: Vec<_> = packet["items"]
        .as_array()
        .unwrap()
        .iter()
        .take(14)
        .enumerate()
        .map(|(i, item)| {
            let mut row = examination(&item["scenario"], i);
            row["evidence"]["input"] = json!(format!("A numeric input with value {i}"));
            row
        })
        .collect();
    assert_eq!(rows.len(), 14);
    // Replay the later session independently on the same 73-file workload.
    let later = invoke(&mut client, "review_start", &start);
    let mut compact = json!({"directory":dir,"session_id":later["session_id"],"compact":true});
    let next = invoke(&mut client, "review_next", &compact);
    let mut groups = std::collections::BTreeMap::<String, Vec<Value>>::new();
    for (i, item) in next["items"]
        .as_array()
        .unwrap()
        .iter()
        .take(41)
        .enumerate()
    {
        let mut variant = json!({"ref":item["ref"],"observation":format!("Fixture predicate checks value {i}"),
            "input":format!("A numeric input with value {i}"),"observed":"The supplied number survives conversion",
            "disposition":if i < 38 {"refuted"} else {"inconclusive"},"variants_complete":i < 38});
        if item["scenario"]["line"].is_null() {
            variant["line"] = json!(1);
        }
        groups
            .entry(item["check_group"].as_str().unwrap().to_owned())
            .or_default()
            .push(variant);
    }
    compact.as_object_mut().unwrap().remove("compact");
    let mut record = compact.clone();
    record["checks"] = json!(
        groups
            .into_iter()
            .map(|(group, variants)| json!({
                "group":group,"shared":{"expected":"The caller receives the original number",
                "rationale":"The read preserves caller visible state"},"variants":variants
            }))
            .collect::<Vec<_>>()
    );
    let saved = invoke(&mut client, "review_record", &record);
    assert_eq!(saved["examined"], 41, "{saved}");
    compact["independent_review"] = json!("pending");
    compact["report"] = json!({"findings":[next["items"][40]["ref"]],
        "hypotheses":["legacy-docs"],"hypothesis_findings":[]});
    let mismatch = invoke(&mut client, "review_finish", &compact);
    assert_eq!(mismatch["report_consistent"], false);
    assert_eq!(mismatch["missing"], 1239);
    assert_eq!(mismatch["unproven"], 3);
    assert_eq!(mismatch["refuted"], 38);
    assert_eq!(mismatch["status"], "INCOMPLETE");
    assert!(
        mismatch["gaps"]
            .as_array()
            .unwrap()
            .iter()
            .any(|g| g["reason"] == "report_only")
    );
    let mut batch = handle.clone();
    batch["examined"] = json!(rows);
    batch["examined"][13]["id"] = json!("wrong-id");
    let rejected = invoke(&mut client, "review_record", &batch);
    assert_eq!(rejected["accepted"], false);
    assert_eq!(rejected["index"], 13);
    assert_eq!(
        invoke(&mut client, "review_next", &handle)["remaining"],
        1280
    );
    batch["examined"] = json!(rows);
    let accepted = invoke(&mut client, "review_record", &batch);
    assert_eq!(accepted["examined"], 14, "{accepted}");
    let mut finish = handle.clone();
    finish["independent_review"] = json!("passed");
    let result = invoke(&mut client, "review_finish", &finish);
    assert_eq!(result["status"], "INCOMPLETE");
    assert_eq!(result["missing"], 1266);
    assert_eq!(result["metrics"]["first_packet"]["call"], 2);
    assert!(result["metrics"]["first_recorded_finding"].is_null());
    assert_eq!(result["independent_review"], "pending");
    std::fs::write(
        dir.join(rows[0]["evidence"]["source"]["path"].as_str().unwrap()),
        "changed",
    )
    .unwrap();
    assert_eq!(
        client.call("review_finish", finish)["result"]["isError"],
        true
    );
    start["previous_session_id"] = session["session_id"].clone();
    start["manifest"]["head"] = json!("3".repeat(40));
    let delta = invoke(&mut client, "review_start", &start);
    assert!(delta["invalidated"].as_u64().unwrap() > 0);
    assert_eq!(delta["examined"], 0);
    assert_eq!(
        delta["invalidated"].as_u64().unwrap() + delta["hints"].as_u64().unwrap(),
        14
    );
}
