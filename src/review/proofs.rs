use super::Review;
use crate::review_rules;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const PRIORITY_RULES: [&str; 4] = [
    "unconfirmed-rollback-cleanup",
    "null-version-missing-cas",
    "global-scan-per-batch",
    "typed-bson-before-validation",
];

pub(super) fn mechanical(review: &Review) -> Value {
    let in_range = |location: &Value| {
        let count = location["path"]
            .as_str()
            .and_then(|path| review.line_counts.get(path));
        let line = location["line"]
            .as_u64()
            .and_then(|line| usize::try_from(line).ok());
        matches!((line, count), (Some(line), Some(&count)) if line > 0 && line <= count)
    };
    let mut evidence_by_id = BTreeMap::new();
    let mut invalid_ids = 0;
    let mut source_in_range = 0;
    let mut downstream_count = 0;
    let mut downstream_in_range = 0;
    for evidence in &review.evidence {
        source_in_range += usize::from(in_range(evidence));
        if let Some(downstream) = evidence.get("downstream") {
            downstream_count += 1;
            downstream_in_range += usize::from(in_range(downstream));
        }
        let unique_id = evidence["id"]
            .as_str()
            .is_some_and(|id| !id.is_empty() && evidence_by_id.insert(id, evidence).is_none());
        invalid_ids += usize::from(!unique_id);
    }

    let mut referenced = BTreeSet::new();
    let mut linked_scenarios = 0;
    let mut manual_scenarios = 0;
    let mut orphan_scenarios = 0;
    for (id, scenario) in &review.scenarios {
        if scenario["id"].as_str() != Some(id.as_str()) {
            orphan_scenarios += 1;
            continue;
        }
        if scenario["name"] == "manual_file_review"
            && scenario.get("evidence_id").is_some_and(Value::is_null)
            && scenario["path"]
                .as_str()
                .is_some_and(|path| review.line_counts.contains_key(path))
        {
            manual_scenarios += 1;
            continue;
        }
        let evidence_id = scenario["evidence_id"].as_str();
        let evidence = evidence_id.and_then(|id| evidence_by_id.get(id));
        if let (Some(evidence_id), Some(evidence)) = (evidence_id, evidence)
            && scenario["path"] == evidence["path"]
            && scenario["line"] == evidence["line"]
            && scenario.get("downstream") == evidence.get("downstream")
        {
            referenced.insert(evidence_id);
            linked_scenarios += 1;
            continue;
        }
        orphan_scenarios += 1;
    }
    let orphan_evidence = evidence_by_id.len() - referenced.len();
    let mut gaps = [
        ("invalid_evidence_id", invalid_ids),
        (
            "source_out_of_range",
            review.evidence.len() - source_in_range,
        ),
        (
            "downstream_out_of_range",
            downstream_count - downstream_in_range,
        ),
        ("orphan_evidence", orphan_evidence),
        ("orphan_scenario", orphan_scenarios),
        ("inventory_gap", review.gaps.len()),
        ("truncated_inventory", usize::from(review.truncated)),
    ]
    .into_iter()
    .filter(|&(_, count)| count > 0)
    .map(|(reason, count)| json!({ "reason": reason, "count": count }))
    .collect::<Vec<_>>();
    if review.fingerprint.is_none() {
        gaps.push(json!({ "reason": "missing_fingerprint", "count": 1 }));
    }

    json!({
        "complete": gaps.is_empty(),
        "counts": {
            "evidence": review.evidence.len(),
            "source_in_range": source_in_range,
            "downstream": downstream_count,
            "downstream_in_range": downstream_in_range,
            "linked_scenarios": linked_scenarios,
            "manual_scenarios": manual_scenarios,
            "orphan_evidence": orphan_evidence,
            "orphan_scenarios": orphan_scenarios
        },
        "gaps": gaps
    })
}

fn priority_case(scenario: &Value) -> Option<(usize, usize)> {
    let name = scenario["name"].as_str()?;
    PRIORITY_RULES.iter().enumerate().find_map(|(rank, rule)| {
        let cases = review_rules::scenarios(rule, "exhaustive");
        cases
            .iter()
            .position(|case| *case == name)
            .map(|case| (rank, case))
    })
}

pub(super) fn priority(scenario: &Value) -> u8 {
    priority_case(scenario).map_or(PRIORITY_RULES.len() as u8, |(rank, _)| rank as u8)
}

pub(super) fn guidance(scenario: &Value) -> Value {
    let steps = match priority_case(scenario) {
        Some((0, 0)) => vec![
            "Force a transaction abort followed by a cleanup write failure. Confirm that the unconfirmed guard still exists.",
            "Run reconciliation and attempt the next claim. Record whether the claim progresses and which owner can clear the guard.",
        ],
        Some((0, _)) => vec![
            "Run separate cases for a successful cleanup with a lost acknowledgement and a transaction with an unknown outcome.",
            "Trace the retry and reconciliation paths. Compare the observed ownership, guard state, and committed effects for each case.",
        ],
        Some((1, 0)) => vec![
            "Prepare otherwise identical records with a missing version and an explicit BSON null.",
            "Capture the evaluation tokens and complete CAS filters, then record matched and modified counts for both records.",
        ],
        Some((1, _)) => vec![
            "Run the write with a valid numeric version and a malformed value. Capture the selected write or rejection path.",
            "Change the stored version between evaluation and the write. Verify the CAS match count and final value.",
        ],
        Some((2, 0)) => vec![
            "Run the operation with enough candidates for at least two batches and count reference queries.",
            "Inspect each query filter and projection. Identify which predicates bound the number of records read per batch.",
        ],
        Some((2, _)) => vec![
            "Increase reference collection size while holding candidate count and batch size constant.",
            "Compare query counts and records examined. Inspect the call site for reuse across batches and the query plan for index bounds.",
        ],
        Some((3, 0)) => vec![
            "Follow the receiver to its caller and establish whether the document can come from storage. Keep the other fields valid and replace the getter's field with a value of the wrong BSON type.",
            "Record whether the typed getter throws before an anomaly can be returned. Check that any type guard dominates the read and tests the same receiver and field.",
        ],
        Some((3, _)) => vec![
            "Run separate stored-document cases for missing, explicit null, valid, and malformed values. For getList, include a list with a wrongly typed element.",
            "Inspect documents constructed within the same operation. Trace the field writes and verify whether those documents can carry the same malformed input.",
        ],
        _ if scenario["name"].as_str() == Some("manual_file_review") => vec![
            "Read the changed code and identify a behavior affected by the change.",
            "Trace a caller or test for that behavior and record the input, expected result, and observed result.",
        ],
        _ => vec![
            scenario["name"]
                .as_str()
                .unwrap_or("Trace the behavior at the review location."),
            "Record the relevant caller or test, concrete input, expected result, and observed result for each applicable variant.",
        ],
    };
    json!({ "steps": steps })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn priority_and_guidance_follow_exact_scenario_variants() {
        for (rank, rule) in PRIORITY_RULES.iter().enumerate() {
            let cases = review_rules::scenarios(rule, "exhaustive");
            let first = json!({ "name": cases[0] });
            let second = json!({ "name": cases[1] });
            assert_eq!(priority(&first), rank as u8);
            assert_eq!(priority(&second), rank as u8);
            assert_ne!(guidance(&first), guidance(&second));
        }
        let unrelated = json!({ "name": "unconfirmed rollback cleanup" });
        assert_eq!(priority(&unrelated), PRIORITY_RULES.len() as u8);
    }

    #[test]
    fn mechanical_checks_range_and_scenario_links() {
        let mut review = Review {
            fingerprint: Some("fingerprint".into()),
            line_counts: BTreeMap::from([("Example.java".into(), 1), ("Consumer.java".into(), 2)]),
            ..Review::default()
        };
        assert!(review.add_risk(
            "Example.java",
            "content",
            1,
            PRIORITY_RULES[0],
            "exhaustive",
            Some(&("Consumer.java".into(), 2)),
        ));
        let report = mechanical(&review);
        assert_eq!(report["complete"], true);
        assert_eq!(report["counts"]["source_in_range"], 1);
        assert_eq!(report["counts"]["downstream_in_range"], 1);
        assert_eq!(report["counts"]["linked_scenarios"], 2);

        review.line_counts.insert("Consumer.java".into(), 1);
        let report = mechanical(&review);
        assert_eq!(report["complete"], false);
        assert_eq!(report["counts"]["downstream_in_range"], 0);

        review.scenarios.clear();
        let report = mechanical(&review);
        assert_eq!(report["counts"]["orphan_evidence"], 1);
        assert_eq!(report["counts"]["linked_scenarios"], 0);
    }
}
