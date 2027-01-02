use super::packet;
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub(super) fn configure(fields: &mut Value) {
    let ids = json!({"type":"array","uniqueItems":true,"maxItems":super::MAX_ROWS,
        "items":{"type":"string","minLength":1,"maxLength":64}});
    fields["report"] = json!({"type":"object","additionalProperties":false,
        "required":["findings","hypotheses","hypothesis_findings"],
        "properties":{"findings":ids,"hypotheses":ids,"hypothesis_findings":ids}});
}

// Compare the independent report inventory in both directions. Never turn
// a reported claim into an examined row or discard a recorded finding.
pub(super) fn compare(args: &Value, input: &Value, output: &mut Value) -> Result<(), String> {
    let session = args["session_id"].as_str().ok_or("missing session_id")?;
    let mut gaps = Vec::new();
    if let Some(report) = args.get("report") {
        if report.as_object().is_none_or(|obj| obj.len() != 3) {
            return Err("report requires findings, hypotheses and hypothesis_findings".into());
        }
        for field in ["findings", "hypotheses", "hypothesis_findings"] {
            let ids = report[field]
                .as_array()
                .filter(|a| a.len() <= super::MAX_ROWS)
                .ok_or("expected report ID array")?;
            let mut declared = BTreeSet::new();
            for id in ids {
                let id = id
                    .as_str()
                    .filter(|id| {
                        (1..=64).contains(&id.len())
                            && id
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
                    })
                    .ok_or("invalid report ID")?;
                if !declared.insert(id.to_owned()) {
                    return Err("duplicate report ID".into());
                }
            }
            let key = if field == "findings" {
                "examined"
            } else {
                "hypotheses"
            };
            let recorded: BTreeSet<_> = input[key]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|row| field == "hypotheses" || row["evidence"]["disposition"] == "finding")
                .filter_map(|row| row["id"].as_str())
                .map(|id| {
                    if field == "findings" {
                        packet::reference(session, id)
                    } else {
                        id.to_owned()
                    }
                })
                .collect();
            for id in declared.symmetric_difference(&recorded) {
                let reason = if declared.contains(id) {
                    "report_only"
                } else {
                    "engine_only"
                };
                gaps.push(json!({"reason":reason,"field":field,"id":id}));
            }
        }
    } else {
        gaps.push(json!({"reason":"report_inventory_required"}));
    }
    output["report_consistent"] = json!(gaps.is_empty());
    if !gaps.is_empty() {
        output["complete"] = json!(false);
        if output["status"] != "FINDINGS" {
            output["status"] = json!("INCOMPLETE");
        }
        let rows = output["gaps"].as_array_mut().expect("verdict gaps");
        rows.extend(gaps);
        let count = rows.len();
        output["gap_count"] = json!(count);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_cannot_hide_or_invent_findings() {
        let input = json!({"examined":[{"id":"a","evidence":{"disposition":"finding"}}],
            "hypotheses":[{"id":"h","evidence":{"disposition":"finding"}}]});
        let args = json!({"session_id":"sample","report":{"findings":["other"],
            "hypotheses":["h"],"hypothesis_findings":[]}});
        let mut output = json!({"status":"FINDINGS","complete":true,"gaps":[]});
        compare(&args, &input, &mut output).unwrap();
        assert_eq!(output["status"], "FINDINGS");
        assert_eq!(output["gap_count"], 3);
        assert_eq!(output["complete"], false);
    }
}
