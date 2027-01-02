use super::{Review, Selection, page_key};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, hash_map::RandomState};
use std::hash::BuildHasher;
use std::sync::LazyLock;

pub(super) const REQUIRED: &[&str] = &[
    "verified_file_count",
    "hypotheses",
    "independent_review",
    "passes",
];

const TOOLS: [&str; 4] = [
    "review_inventory",
    "review_risk_patterns",
    "review_scenarios",
    "review_coverage",
];
const MAX_HYPOTHESES: usize = 128;
const MAX_PAGES: usize = 3 * super::MAX_ROWS;

pub(super) fn configure(schema: &mut Value) {
    schema["verified_file_count"] = json!({
        "type": "integer", "minimum": 0,
        "description": "Count from an independent Git manifest check"
    });
    let mut hypothesis = schema["examined"]["items"].clone();
    hypothesis["properties"]["id"] = json!({"type": "string", "minLength": 1, "maxLength": 64});
    schema["hypotheses"] = json!({
        "type": "array", "minItems": 1, "maxItems": MAX_HYPOTHESES, "items": hypothesis
    });
    schema["independent_review"] = json!({"enum": ["passed", "failed", "pending"]});
    let pages = json!({
        "type": "array", "minItems": 1, "maxItems": MAX_PAGES,
        "items": {"type": "string", "maxLength": 32}
    });
    let properties: BTreeMap<_, _> = TOOLS.into_iter().map(|name| (name, &pages)).collect();
    schema["passes"] = json!({
        "type": "object", "required": TOOLS, "additionalProperties": false,
        "properties": properties
    });
}

// A process-local tag prevents a cursor or a discovered tool from serving as a page receipt.
static RECEIPTS: LazyLock<RandomState> = LazyLock::new(RandomState::new);

pub(super) fn receipt(key: &str, start: usize, end: usize, terminal: bool) -> String {
    let tag = RECEIPTS.hash_one((key, start, end, terminal));
    format!("{start}:{end}:{}:{tag:016x}", u8::from(terminal))
}

fn complete_pass(pages: &Value, key: &str) -> bool {
    let Some(pages) = pages
        .as_array()
        .filter(|pages| (1..=MAX_PAGES).contains(&pages.len()))
    else {
        return false;
    };
    let mut start = 0;
    for (index, page) in pages.iter().enumerate() {
        let Some(page) = page.as_str().filter(|page| page.len() <= 32) else {
            return false;
        };
        let Some(end) = page
            .split(':')
            .nth(1)
            .and_then(|end| end.parse::<usize>().ok())
        else {
            return false;
        };
        let terminal = index + 1 == pages.len();
        if (end <= start && !(terminal && start == 0 && end == 0))
            || page != receipt(key, start, end, terminal)
        {
            return false;
        }
        start = end;
    }
    true
}

impl Review {
    pub(super) fn finalize(
        &self,
        args: &Value,
        selection: &Selection<'_>,
        coverage_input: &str,
    ) -> Result<Value, String> {
        self.verdict(args, selection, Some(coverage_input), false)
    }

    // In-process sessions consume the full scan directly, without client page transport.
    pub(super) fn verdict(
        &self,
        args: &Value,
        selection: &Selection<'_>,
        transport: Option<&str>,
        allow_empty_hypotheses: bool,
    ) -> Result<Value, String> {
        let mut output = self.coverage(args, selection)?;
        let mut gaps = std::mem::take(&mut output["gaps"])
            .as_array()
            .expect("coverage gaps are an array")
            .clone();
        let fingerprint = self.fingerprint.as_deref().unwrap_or("");
        let file_count = selection.paths.len() + selection.removed.len();
        let mut blocked = output["status"] == "INCOMPLETE"
            || selection.scope != "branch"
            || !selection.manifest_pinned
            || !selection.complete
            || self.truncated
            || !self.gaps.is_empty()
            || output["missing"].as_u64().unwrap_or(0) > 0
            || output["invalid"].as_u64().unwrap_or(0) > 0;
        if args["verified_file_count"].as_u64() != Some(file_count as u64) {
            blocked = true;
            gaps.push(
                json!({"reason": "verified_manifest_count_mismatch", "manifest_count": file_count,
                "verified_file_count": args["verified_file_count"].as_u64()}),
            );
        }
        if let Some(coverage_input) = transport {
            let passes = &args["passes"];
            if passes
                .as_object()
                .is_some_and(|passes| passes.keys().any(|key| !TOOLS.contains(&key.as_str())))
            {
                blocked = true;
                gaps.push(json!({"reason": "unknown_review_pass"}));
            }
            for tool in TOOLS {
                let input = if tool == "review_coverage" {
                    coverage_input
                } else {
                    ""
                };
                if fingerprint.is_empty()
                    || !complete_pass(&passes[tool], &page_key(tool, fingerprint, input))
                {
                    blocked = true;
                    gaps.push(json!({"reason": "review_pass_incomplete", "tool": tool}));
                }
            }
        }

        let independent =
            output["review_mode"] == "independent" && args["independent_review"] == "passed";
        if !independent {
            gaps.push(json!({"reason": "independent_review_not_passed"}));
        }

        let mut hypotheses_checked = 0;
        let mut hypothesis_findings = Vec::new();
        let mut hypothesis_open = false;
        let mut ids = BTreeSet::new();
        let mut proofs = BTreeSet::new();
        if let Some(hypotheses) = args["hypotheses"].as_array().filter(|rows| {
            rows.len() <= MAX_HYPOTHESES
                && (!rows.is_empty()
                    || (allow_empty_hypotheses
                        && !blocked
                        && independent
                        && output["unproven"] == 0
                        && output["examined"] != 0))
        }) {
            for row in hypotheses {
                let Some(id) = row["id"].as_str().filter(|id| {
                    (1..=64).contains(&id.len())
                        && id
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
                }) else {
                    hypothesis_open = true;
                    gaps.push(json!({"reason": "invalid_hypothesis_id"}));
                    continue;
                };
                if !ids.insert(id) {
                    hypothesis_open = true;
                    gaps.push(json!({"reason": "duplicate_hypothesis", "hypothesis_id": id}));
                    continue;
                }
                let proof = row
                    .as_object()
                    .filter(|row| row.len() == 2)
                    .and_then(|_| self.hypothesis_proof(id, &row["evidence"]));
                let Some(proof) = proof else {
                    hypothesis_open = true;
                    gaps.push(
                        json!({"reason": "invalid_hypothesis_evidence", "hypothesis_id": id}),
                    );
                    continue;
                };
                hypotheses_checked += 1;
                if proof.disposition == "finding"
                    && args["fingerprint"] == fingerprint
                    && !fingerprint.is_empty()
                {
                    hypothesis_findings
                        .push(json!({"hypothesis_id": id, "path": proof.path, "line": proof.line}));
                }
                if !proofs.insert(proof.key)
                    || !proof.variants_complete
                    || proof.disposition == "inconclusive"
                {
                    hypothesis_open = true;
                    gaps.push(json!({"reason": "unresolved_hypothesis", "hypothesis_id": id, "path": proof.path}));
                }
            }
        } else {
            hypothesis_open = true;
            gaps.push(json!({"reason": "hypotheses_required"}));
        }

        let findings = output["findings"].as_u64().unwrap_or(0);
        let unproven = !independent
            || hypothesis_open
            || output["unproven"].as_u64().unwrap_or(0) > 0
            || output["examined"] == 0;
        output["status"] = json!(if findings > 0 || !hypothesis_findings.is_empty() {
            "FINDINGS"
        } else if blocked {
            "INCOMPLETE"
        } else if unproven {
            "UNPROVEN"
        } else {
            "CLEAN"
        });
        output["complete"] = json!(!blocked && !unproven);
        output["manifest_count"] = json!(file_count);
        output["verified_file_count"] = json!(args["verified_file_count"].as_u64());
        output["independent_review"] = json!(
            args["independent_review"]
                .as_str()
                .filter(|status| { matches!(*status, "passed" | "failed" | "pending") })
        );
        output["hypotheses_checked"] = json!(hypotheses_checked);
        output["finding_count"] = json!(findings + hypothesis_findings.len() as u64);
        output["hypothesis_findings"] = json!(hypothesis_findings);
        output["priority_groups"] =
            json!(priority_groups(self, &output, &gaps, &hypothesis_findings));
        output["gap_count"] = json!(gaps.len());
        output["gaps"] = json!(gaps);
        Ok(output)
    }
}

fn priority_groups(
    review: &Review,
    output: &Value,
    gaps: &[Value],
    hypotheses: &[Value],
) -> Vec<Value> {
    let mut groups: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for link in output["evidence_links"].as_array().into_iter().flatten() {
        if link["disposition"] == "finding" {
            groups.entry(("finding", link["path"].as_str())).or_default().push(json!({
                "scenario_id": link["id"], "evidence_id": link["evidence_id"], "line": link["line"]
            }));
        }
    }
    for hypothesis in hypotheses {
        groups
            .entry(("finding", hypothesis["path"].as_str()))
            .or_default()
            .push(json!({
                "hypothesis_id": hypothesis["hypothesis_id"], "line": hypothesis["line"]
            }));
    }
    for gap in gaps {
        let scenario_id = gap["id"].as_str();
        let evidence_id = scenario_id
            .and_then(|id| review.scenarios.get(id))
            .and_then(|scenario| scenario["evidence_id"].as_str());
        groups
            .entry(("gap", gap["path"].as_str()))
            .or_default()
            .push(json!({
                "reason": gap["reason"], "scenario_id": scenario_id, "evidence_id": evidence_id,
                "hypothesis_id": gap["hypothesis_id"].as_str(), "tool": gap["tool"].as_str()
            }));
    }
    groups
        .into_iter()
        .flat_map(|((priority, path), rows)| {
            rows.chunks(8)
                .map(move |entries| json!({"priority": priority, "path": path, "entries": entries}))
                .collect::<Vec<_>>()
        })
        .collect()
}
