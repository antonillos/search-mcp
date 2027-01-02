use super::{MAX_ROWS, Review, stable_id};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const TOKEN_LENGTH: usize = 16;

pub(super) fn configure(fields: &mut Value) {
    let evidence = &fields["examined"]["items"]["properties"]["evidence"]["properties"];
    let token = json!({"type": "string", "pattern": "^[0-9a-f]{16}$"});
    fields["checks"] = json!({
        "type": "array",
        "minItems": 1,
        "maxItems": MAX_ROWS,
        "description": "Group review_next refs by check_group. Supply concrete evidence for every variant.",
        "items": {
            "type": "object",
            "required": ["group", "shared", "variants"],
            "additionalProperties": false,
            "properties": {
                "group": token,
                "shared": {
                    "type": "object",
                    "required": ["expected", "rationale"],
                    "additionalProperties": false,
                    "properties": {
                        "expected": evidence["expected"],
                        "rationale": evidence["rationale"]
                    }
                },
                "variants": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": MAX_ROWS,
                    "items": {
                        "type": "object",
                        "required": ["ref", "observation", "input", "observed", "disposition", "variants_complete"],
                        "additionalProperties": false,
                        "properties": {
                            "ref": token,
                            "line": {
                                "type": "integer",
                                "minimum": 1,
                                "description": "Required for a file-wide scenario without a source line."
                            },
                            "observation": evidence["observation"],
                            "input": evidence["input"],
                            "observed": evidence["observed"],
                            "disposition": evidence["disposition"],
                            "variants_complete": evidence["variants_complete"]
                        }
                    }
                }
            }
        }
    });
}

pub(super) fn reference(session_id: &str, id: &str) -> String {
    stable_id(&[b"review-check-v1", session_id.as_bytes(), id.as_bytes()])[..TOKEN_LENGTH]
        .to_owned()
}

fn group_id(scenario: &Value) -> String {
    let anchor = scenario["evidence_id"].as_str().unwrap_or_else(|| {
        scenario["id"]
            .as_str()
            .expect("review scenarios have identifiers")
    });
    let location = json!([scenario["path"], scenario["line"], scenario["downstream"]]);
    stable_id(&[
        b"review-check-group-v1",
        anchor.as_bytes(),
        location.to_string().as_bytes(),
    ])
}

pub(super) fn decorate(review: &Review, session_id: &str, item: &mut Value) {
    let Some(scenario) = item["scenario"]["id"]
        .as_str()
        .and_then(|id| review.scenarios.get(id))
    else {
        return;
    };
    let id = scenario["id"]
        .as_str()
        .expect("review scenarios have identifiers");
    item["ref"] = json!(reference(session_id, id));
    item["check_group"] = json!(&group_id(scenario)[..TOKEN_LENGTH]);
}

fn detail<'a>(row: &'a Value, field: &str) -> Result<&'a str, String> {
    row[field]
        .as_str()
        .filter(|text| text.len() <= 512)
        .ok_or_else(|| format!("invalid compact evidence field {field}"))
}

fn expand_variant(
    scenario: &Value,
    shared: (&str, &str),
    variant: &Value,
) -> Result<Value, String> {
    let fields = variant
        .as_object()
        .ok_or("expected compact evidence variant")?;
    if fields.len() != 6 + usize::from(fields.contains_key("line")) {
        return Err("unexpected compact evidence variant fields".into());
    }
    let line = match (scenario["line"].as_u64(), variant.get("line")) {
        (Some(line), None) => line,
        (None, Some(line)) => line
            .as_u64()
            .filter(|line| *line > 0)
            .ok_or("invalid file-wide source line")?,
        _ => return Err("supply line only for a file-wide scenario".into()),
    };
    let mut evidence = json!({
        "source": {"path": scenario["path"], "line": line},
        "observation": detail(variant, "observation")?,
        "input": detail(variant, "input")?,
        "expected": shared.0,
        "observed": detail(variant, "observed")?,
        "rationale": shared.1,
        "disposition": variant["disposition"].as_str()
            .filter(|value| matches!(*value, "refuted" | "finding" | "inconclusive"))
            .ok_or("invalid compact evidence disposition")?,
        "variants_complete": variant["variants_complete"].as_bool()
            .ok_or("invalid compact evidence variants_complete")?
    });
    if let Some(downstream) = scenario.get("downstream") {
        evidence["corroboration"] = downstream.clone();
    }
    Ok(json!({"id": scenario["id"], "evidence": evidence}))
}

pub(super) fn expand(
    review: &Review,
    session_id: &str,
    checks: &Value,
) -> Result<Vec<Value>, String> {
    let groups = checks
        .as_array()
        .filter(|groups| (1..=MAX_ROWS).contains(&groups.len()))
        .ok_or("checks must be a nonempty array within the review row budget")?;
    let mut scenarios = BTreeMap::new();
    for (id, scenario) in &review.scenarios {
        if scenarios
            .insert(reference(session_id, id), scenario)
            .is_some()
        {
            return Err("ambiguous scenario references; call review_start".into());
        }
    }
    let mut rows = Vec::new();
    let mut observations = BTreeSet::new();
    for group in groups {
        if group.as_object().is_none_or(|fields| fields.len() != 3)
            || group["shared"]
                .as_object()
                .is_none_or(|fields| fields.len() != 2)
        {
            return Err("expected compact evidence group and shared fields".into());
        }
        let supplied_id = group["group"].as_str().ok_or("expected a check_group")?;
        let shared = (
            detail(&group["shared"], "expected")?,
            detail(&group["shared"], "rationale")?,
        );
        let variants = group["variants"]
            .as_array()
            .filter(|variants| !variants.is_empty() && variants.len() <= MAX_ROWS - rows.len())
            .ok_or("variants must be nonempty and fit the review row budget")?;
        let mut group_key = None;
        for variant in variants {
            let scenario = variant["ref"]
                .as_str()
                .and_then(|reference| scenarios.get(reference).copied())
                .ok_or("unknown or stale scenario ref; use review_next")?;
            let key = group_id(scenario);
            if supplied_id != &key[..TOKEN_LENGTH]
                || group_key.as_ref().is_some_and(|first| first != &key)
            {
                return Err("incompatible check_group for scenario ref".into());
            }
            group_key.get_or_insert_with(|| key.clone());
            let row = expand_variant(scenario, shared, variant)?;
            let observation = row["evidence"]["observation"]
                .as_str()
                .unwrap()
                .split(|c: char| !c.is_alphanumeric() && c != '_')
                .filter(|word| !word.is_empty() && !scenarios.contains_key(*word))
                .collect::<Vec<_>>()
                .join(" ")
                .to_lowercase();
            if !observations.insert((key, observation)) {
                return Err("compact variants require distinct observations".into());
            }
            rows.push(row);
        }
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn variant(id: &str, observation: &str) -> Value {
        json!({
            "ref": reference("current-session", id),
            "observation": observation,
            "input": "Request with an invalid record",
            "observed": "The validator rejects the request",
            "disposition": "refuted",
            "variants_complete": true
        })
    }

    fn checks(scenario: &Value, variants: &[Value]) -> Value {
        json!([{
            "group": &group_id(scenario)[..TOKEN_LENGTH],
            "shared": {
                "expected": "The request returns a client error",
                "rationale": "Validation happens before persistence"
            },
            "variants": variants
        }])
    }

    #[test]
    fn expands_compatible_variants_using_current_anchors() {
        let scenario = |id, line| {
            json!({
                "id": id, "evidence_id": "risk", "path": "Source.java", "line": line,
                "downstream": {"path": "Validator.java", "line": 11}
            })
        };
        let first = scenario("empty", 7);
        let review = Review {
            scenarios: BTreeMap::from([
                ("empty".into(), first.clone()),
                ("null".into(), scenario("null", 7)),
                ("wrong".into(), scenario("wrong", 8)),
            ]),
            ..Review::default()
        };
        let empty = variant("empty", "The blank string triggers the length check");
        let null = variant("null", "An absent value triggers the null guard");
        let submission = checks(&first, &[empty.clone(), null]);
        let rows = expand(&review, "current-session", &submission).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["id"], "empty");
        assert_eq!(
            rows[1]["evidence"]["source"],
            json!({"path": "Source.java", "line": 7})
        );
        assert_eq!(rows[1]["evidence"]["corroboration"], first["downstream"]);
        assert_eq!(
            rows[0]["evidence"]["rationale"],
            rows[1]["evidence"]["rationale"]
        );
        assert_ne!(
            rows[0]["evidence"]["observation"],
            rows[1]["evidence"]["observation"]
        );
        assert!(expand(&review, "other-session", &submission).is_err());
        let wrong = variant("wrong", "An invalid type fails the parser");
        assert!(
            expand(
                &review,
                "current-session",
                &checks(&first, &[empty.clone(), wrong])
            )
            .is_err()
        );
        assert!(
            expand(
                &review,
                "current-session",
                &checks(&first, &[empty.clone(), empty])
            )
            .is_err()
        );
    }

    #[test]
    fn file_wide_checks_require_a_source_line() {
        let scenario = json!({"id": "manual", "path": "Source.java"});
        let review = Review {
            scenarios: BTreeMap::from([("manual".into(), scenario.clone())]),
            ..Review::default()
        };
        let mut item = json!({"scenario": scenario});
        decorate(&review, "current-session", &mut item);
        let mut variant = variant("manual", "The blank string triggers the length check");
        assert_eq!(item["ref"], variant["ref"]);
        assert!(
            expand(
                &review,
                "current-session",
                &checks(&scenario, &[variant.clone()])
            )
            .is_err()
        );
        variant["line"] = json!(5);
        let submission = checks(&scenario, &[variant]);
        assert_eq!(item["check_group"], submission[0]["group"]);
        let rows = expand(&review, "current-session", &submission).unwrap();
        assert_eq!(
            rows[0]["evidence"]["source"],
            json!({"path": "Source.java", "line": 5})
        );
        assert!(rows[0]["evidence"].get("corroboration").is_none());
    }
}
