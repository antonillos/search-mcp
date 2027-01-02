use super::{MAX_ROWS, Review, Selection};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub(super) const ARGUMENTS: &[&str] = &["fingerprint", "examined", "review_mode"];
pub(super) const REQUIRED: &[&str] = &["fingerprint", "examined"];

const MAX_DETAIL: usize = 512;

pub(super) fn configure(schema: &mut Value) {
    let location = json!({
        "type": "object",
        "required": ["path", "line"],
        "additionalProperties": false,
        "properties": {
            "path": {"type": "string", "minLength": 1, "maxLength": 1024},
            "line": {"type": "integer", "minimum": 1}
        }
    });
    let detail = json!({"type": "string", "minLength": 8, "maxLength": MAX_DETAIL});
    schema["fingerprint"] = json!({"type": "string"});
    schema["review_mode"] = json!({
        "enum": ["independent", "assisted", "reused"],
        "default": "assisted",
        "description": "Caller-attested provenance of the submitted examination"
    });
    schema["examined"] = json!({
        "type": "array",
        "maxItems": MAX_ROWS,
        "items": {
            "type": "object",
            "required": ["id", "evidence"],
            "additionalProperties": false,
            "properties": {
                "id": {"type": "string"},
                "evidence": {
                    "type": "object",
                    "required": [
                        "source", "observation", "input", "expected", "observed",
                        "disposition", "rationale", "variants_complete"
                    ],
                    "additionalProperties": false,
                    "properties": {
                        "source": location,
                        "observation": detail,
                        "input": detail,
                        "expected": detail,
                        "observed": detail,
                        "rationale": detail,
                        "variants_complete": {"type": "boolean"},
                        "disposition": {"enum": ["refuted", "finding", "inconclusive"]},
                        "corroboration": location
                    }
                }
            }
        }
    });
}

#[derive(PartialEq, Eq)]
struct Location<'a> {
    path: &'a str,
    line: usize,
}

impl<'a> Location<'a> {
    fn parse(value: &'a Value) -> Option<Self> {
        (value.as_object()?.len() == 2).then_some(())?;
        Some(Self {
            path: value["path"].as_str()?,
            line: usize::try_from(value["line"].as_u64()?).ok()?,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Disposition {
    Refuted,
    Finding,
    Inconclusive,
}

impl Disposition {
    fn label(self) -> &'static str {
        match self {
            Self::Refuted => "refuted",
            Self::Finding => "finding",
            Self::Inconclusive => "inconclusive",
        }
    }
}

struct Evidence<'a> {
    source: Location<'a>,
    observation: &'a str,
    input: &'a str,
    expected: &'a str,
    observed: &'a str,
    rationale: &'a str,
    disposition: Disposition,
    variants_complete: bool,
    corroboration: Option<Location<'a>>,
}

impl<'a> Evidence<'a> {
    fn parse(value: &'a Value) -> Option<Self> {
        let corroboration = match value.get("corroboration") {
            Some(location) => Some(Location::parse(location)?),
            None => None,
        };
        (value.as_object()?.len() == 8 + usize::from(corroboration.is_some())).then_some(())?;
        let complete = value["variants_complete"].as_bool()?;
        let disposition = match value["disposition"].as_str()? {
            "refuted" if !complete => Disposition::Inconclusive,
            "refuted" => Disposition::Refuted,
            "finding" => Disposition::Finding,
            "inconclusive" => Disposition::Inconclusive,
            _ => return None,
        };
        Some(Self {
            source: Location::parse(&value["source"])?,
            observation: value["observation"].as_str()?,
            input: value["input"].as_str()?,
            expected: value["expected"].as_str()?,
            observed: value["observed"].as_str()?,
            rationale: value["rationale"].as_str()?,
            disposition,
            variants_complete: complete,
            corroboration,
        })
    }
}

fn normalized_detail(value: &str, identifiers: &BTreeSet<&str>) -> Option<String> {
    if !(8..=MAX_DETAIL).contains(&value.trim().len())
        || value.chars().any(char::is_control)
        || identifiers.contains(value.trim().to_ascii_lowercase().as_str())
    {
        return None;
    }
    let tokens: Vec<_> = value
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|token| !token.is_empty())
        .filter(|token| {
            let lower = token.to_ascii_lowercase();
            !identifiers.contains(lower.as_str())
                && !((token.len() == 16 || token.len() >= 32)
                    && token.bytes().all(|byte| byte.is_ascii_hexdigit()))
        })
        .collect();
    if tokens.len() < 2 {
        return None;
    }
    let normalized = tokens.join(" ").to_lowercase();
    let boilerplate = [
        "as expected",
        "checked manually",
        "concrete evidence",
        "evidence id",
        "expected result",
        "looks good",
        "no issues",
        "no issue found",
        "no issues found",
        "not applicable",
        "observed result",
        "same as expected",
        "scenario id",
        "test passed",
        "verified manually",
        "works as expected",
    ];
    (!boilerplate.contains(&normalized.as_str())).then_some(normalized)
}

fn evidence_key(
    evidence: &Evidence<'_>,
    identifiers: &BTreeSet<&str>,
    path_words: &BTreeSet<String>,
) -> Option<[String; 4]> {
    let key = [
        normalized_detail(evidence.observation, identifiers)?,
        normalized_detail(evidence.input, identifiers)?,
        normalized_detail(evidence.expected, identifiers)?,
        normalized_detail(evidence.observed, identifiers)?,
        normalized_detail(evidence.rationale, identifiers)?,
    ];
    // When behavior matches expectations, expected and observed may use identical wording.
    let independent = [&key[0], &key[1], &key[2], &key[4]];
    (independent.iter().copied().collect::<BTreeSet<_>>().len() == independent.len()
        && key[0] != key[3]
        && key[1] != key[3]
        && key[4] != key[3]
        && (evidence.disposition != Disposition::Finding || key[2] != key[3]))
        .then(|| {
            let [observation, input, expected, observed, _] = key;
            // Keep meaningful input and result values. Cosmetic references in the
            // observation cannot distinguish otherwise identical evidence.
            let claim = observation
                .split_whitespace()
                .filter(|word| !path_words.contains(*word))
                .map(|word| word.trim_end_matches(char::is_numeric))
                .filter(|word| {
                    let numeric_ordinal = ["st", "nd", "rd", "th"].into_iter().any(|suffix| {
                        word.strip_suffix(suffix).is_some_and(|number| {
                            !number.is_empty() && number.chars().all(char::is_numeric)
                        })
                    });
                    !word.is_empty()
                        && !numeric_ordinal
                        && !matches!(
                            *word,
                            "first"
                                | "second"
                                | "third"
                                | "fourth"
                                | "fifth"
                                | "sixth"
                                | "seventh"
                                | "eighth"
                                | "ninth"
                                | "tenth"
                        )
                })
                .collect::<Vec<_>>()
                .join(" ");
            [claim, input, expected, observed]
        })
}

pub(super) struct HypothesisProof<'a> {
    pub(super) path: &'a str,
    pub(super) line: usize,
    pub(super) disposition: &'static str,
    pub(super) variants_complete: bool,
    pub(super) key: [String; 4],
}

impl Review {
    fn evidence_identifiers(&self) -> BTreeSet<&str> {
        self.scenarios
            .iter()
            .flat_map(|(id, scenario)| [Some(id.as_str()), scenario["evidence_id"].as_str()])
            .flatten()
            .collect()
    }

    fn path_words(&self) -> BTreeSet<String> {
        self.line_counts
            .keys()
            .flat_map(|path| path.split(|c: char| !c.is_alphanumeric() && c != '_'))
            .filter(|word| !word.is_empty())
            .map(str::to_lowercase)
            .collect()
    }

    pub(super) fn hypothesis_proof<'a>(
        &self,
        id: &str,
        value: &'a Value,
    ) -> Option<HypothesisProof<'a>> {
        let evidence = Evidence::parse(value)?;
        if !self.location_is_current(&evidence.source)
            || evidence.corroboration.as_ref().is_some_and(|location| {
                *location == evidence.source || !self.location_is_current(location)
            })
        {
            return None;
        }
        let mut identifiers = self.evidence_identifiers();
        if !identifiers.insert(id) {
            return None;
        }
        Some(HypothesisProof {
            path: evidence.source.path,
            line: evidence.source.line,
            disposition: evidence.disposition.label(),
            variants_complete: evidence.variants_complete,
            key: evidence_key(&evidence, &identifiers, &self.path_words())?,
        })
    }

    fn location_is_current(&self, location: &Location<'_>) -> bool {
        location.line > 0
            && self
                .line_counts
                .get(location.path)
                .is_some_and(|count| location.line <= *count)
    }

    fn location_gap(&self, scenario: &Value, evidence: &Evidence<'_>) -> Option<&'static str> {
        if scenario["path"].as_str() != Some(evidence.source.path)
            || scenario["line"]
                .as_u64()
                .is_some_and(|line| line != evidence.source.line as u64)
            || !self.location_is_current(&evidence.source)
        {
            return Some("invalid_source_location");
        }
        let downstream = scenario.get("downstream");
        let require_downstream =
            downstream.is_some() && evidence.disposition == Disposition::Refuted;
        if let Some(location) = &evidence.corroboration {
            if location == &evidence.source || !self.location_is_current(location) {
                return Some("invalid_corroboration_location");
            }
            if require_downstream
                && downstream.is_some_and(|expected| {
                    expected["path"].as_str() != Some(location.path)
                        || expected["line"].as_u64() != Some(location.line as u64)
                })
            {
                return Some("cross_file_corroboration_required");
            }
        } else if require_downstream {
            return Some("cross_file_corroboration_required");
        }
        None
    }

    pub(super) fn coverage(
        &self,
        args: &Value,
        selection: &Selection<'_>,
    ) -> Result<Value, String> {
        let review_mode = match args.get("review_mode") {
            None => "assisted",
            Some(value) => match value.as_str() {
                Some(mode @ ("independent" | "assisted" | "reused")) => mode,
                _ => return Err("review_mode must be independent, assisted, or reused".into()),
            },
        };
        let fingerprint = args["fingerprint"]
            .as_str()
            .ok_or("fingerprint must be a string")?;
        let examined = args["examined"]
            .as_array()
            .ok_or("examined must be an array")?;
        if examined.len() > MAX_ROWS {
            return Err("coverage input exceeds the row budget".into());
        }

        let stale = self.fingerprint.as_deref() != Some(fingerprint);
        let mut gaps = self.gaps.clone();
        if stale {
            gaps.push(json!({"reason": "stale_fingerprint"}));
        }
        let manifest_pinned = selection.scope == "branch" && selection.manifest_pinned;
        if selection.scope == "branch" && !manifest_pinned {
            gaps.push(json!({"reason": "manifest_pins_required"}));
        }
        let inventory_incomplete = !gaps.is_empty() || self.truncated || !selection.complete;
        let identifiers = self.evidence_identifiers();
        let path_words = self.path_words();

        let mut submissions = BTreeMap::new();
        let mut duplicates = BTreeSet::new();
        let mut invalid = 0;
        for row in examined.iter().filter(|_| !stale) {
            let Some(id) = row["id"].as_str() else {
                invalid += 1;
                gaps.push(json!({"reason": "invalid_examination"}));
                continue;
            };
            if !self.scenarios.contains_key(id) {
                invalid += 1;
                gaps.push(json!({"reason": "unknown_scenario"}));
                continue;
            }
            if submissions.insert(id, row).is_some() {
                duplicates.insert(id);
            }
        }

        let mut valid = BTreeMap::new();
        let mut proof_counts = BTreeMap::new();
        for (id, row) in &submissions {
            let scenario = &self.scenarios[*id];
            let checked = (|| {
                if duplicates.contains(id) {
                    return Err("duplicate_examination");
                }
                if row.as_object().is_none_or(|fields| fields.len() != 2) {
                    return Err("invalid_examination");
                }
                let proof = Evidence::parse(&row["evidence"]).ok_or("invalid_examination")?;
                if let Some(reason) = self.location_gap(scenario, &proof) {
                    return Err(reason);
                }
                let key = evidence_key(&proof, &identifiers, &path_words)
                    .ok_or("non_independent_evidence")?;
                Ok((key, proof))
            })();
            match checked {
                Ok((key, proof)) => {
                    *proof_counts.entry(key.clone()).or_insert(0) += 1;
                    valid.insert(*id, (proof, key));
                }
                Err(reason) => {
                    invalid += 1;
                    gaps.push(scenario_gap(scenario, reason));
                }
            }
        }

        let mut evidence_links = Vec::new();
        let mut refuted = 0;
        let mut findings = 0;
        let mut unproven = 0;
        let mut missing = 0;
        for (id, scenario) in &self.scenarios {
            let Some((proof, proof_key)) = valid.get(id.as_str()) else {
                if !submissions.contains_key(id.as_str()) {
                    missing += 1;
                    gaps.push(scenario_gap(scenario, "missing_scenario_evidence"));
                }
                continue;
            };
            if proof_counts[proof_key] > 1 {
                invalid += 1;
                gaps.push(scenario_gap(scenario, "reused_scenario_evidence"));
                continue;
            }
            match proof.disposition {
                Disposition::Refuted => refuted += 1,
                Disposition::Finding => {
                    findings += 1;
                    if !proof.variants_complete {
                        unproven += 1;
                        gaps.push(scenario_gap(scenario, "unresolved_variants"));
                    }
                }
                Disposition::Inconclusive => {
                    unproven += 1;
                    gaps.push(scenario_gap(scenario, "inconclusive_scenario"));
                }
            }
            let mut link = json!({
                "id": id, "evidence_id": scenario["evidence_id"], "path": scenario["path"],
                "line": proof.source.line, "scope": selection.scope,
                "disposition": proof.disposition.label()
            });
            if let Some(location) = &proof.corroboration {
                link["corroboration"] = json!({"path": location.path, "line": location.line});
            }
            evidence_links.push(link);
        }
        let examined = evidence_links.len();
        let complete = selection.scope == "branch"
            && !inventory_incomplete
            && invalid == 0
            && missing == 0
            && unproven == 0
            && examined > 0;
        let status = if inventory_incomplete || invalid > 0 {
            "INCOMPLETE"
        } else if findings > 0 {
            "FINDINGS"
        } else if examined == 0 || unproven > 0 {
            "UNPROVEN"
        } else if !complete {
            "INCOMPLETE"
        } else {
            "CLEAN"
        };
        if selection.scope == "paths" {
            gaps.push(json!({"reason": "path_scope_only"}));
        }
        Ok(json!({
            "status": status, "fingerprint": self.fingerprint, "gaps": gaps,
            "gap_count": gaps.len(), "truncated": self.truncated,
            "scope": selection.scope, "depth": selection.depth, "complete": complete,
            "scope_provenance": if selection.scope == "branch" { "caller_manifest" } else { "caller_paths" },
            "manifest_pinned": manifest_pinned, "review_mode": review_mode,
            "expected": self.scenarios.len(), "examined": examined, "findings": findings,
            "refuted": refuted, "unproven": unproven, "missing": missing, "invalid": invalid,
            "evidence_links": evidence_links
        }))
    }
}

fn scenario_gap(scenario: &Value, reason: &str) -> Value {
    json!({"id": scenario["id"], "path": scenario["path"], "reason": reason})
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "first-scenario";
    const EVIDENCE_ID: &str = "first-evidence";

    fn review() -> Review {
        Review {
            fingerprint: Some("current".to_owned()),
            line_counts: BTreeMap::from([
                ("Source.java".to_owned(), 15),
                ("Consumer.java".to_owned(), 20),
            ]),
            scenarios: BTreeMap::from([(
                ID.to_owned(),
                json!({"id": ID, "evidence_id": EVIDENCE_ID, "path": "Source.java", "line": 7}),
            )]),
            ..Review::default()
        }
    }

    fn row(id: &str, disposition: &str) -> Value {
        json!({
            "id": id, "evidence": {
                "source": {"path": "Source.java", "line": 7},
                "observation": "The nullable token reaches validate before persistence",
                "input": "A request with an empty access token",
                "expected": "The controller returns HTTP 400",
                "observed": if disposition == "finding" {
                    "The controller returns HTTP 500"
                } else {
                    "The controller returns HTTP 400"
                },
                "rationale": if disposition == "finding" {
                    "A missing null guard causes the storage call to throw"
                } else {
                    "Validation exits before the storage method runs"
                },
                "variants_complete": true,
                "disposition": disposition
            }
        })
    }

    fn selection(scope: &str) -> Selection<'_> {
        Selection {
            scope,
            depth: "exhaustive",
            paths: BTreeSet::from(["Source.java", "Consumer.java"]),
            removed: BTreeSet::new(),
            complete: true,
            manifest_pinned: scope == "branch",
            base: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            head: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        }
    }

    fn report(review: &Review, scope: &str, fingerprint: &str, examined: Vec<Value>) -> Value {
        let selection = selection(scope);
        review
            .coverage(
                &json!({"fingerprint": fingerprint, "examined": examined}),
                &selection,
            )
            .unwrap()
    }

    fn has_gap(report: &Value, reason: &str) -> bool {
        report["gaps"]
            .as_array()
            .unwrap()
            .iter()
            .any(|gap| gap["reason"] == reason)
    }

    #[test]
    fn circular_session_evidence_cannot_report_clean() {
        let review = review();
        for reference in [ID, EVIDENCE_ID] {
            let legacy = json!({"id": ID, "evidence": reference});
            let result = report(&review, "branch", "current", vec![legacy]);
            assert_eq!(result["status"], "INCOMPLETE");
            assert_eq!(result["examined"], 0);

            let mut proof = row(ID, "refuted");
            proof["evidence"]["observation"] = json!(reference);
            let result = report(&review, "branch", "current", vec![proof]);
            assert!(has_gap(&result, "non_independent_evidence"));
        }
    }

    #[test]
    fn same_proof_cannot_dismiss_multiple_scenarios() {
        let mut review = review();
        let other_id = "second-scenario";
        review.scenarios.insert(
            other_id.to_owned(),
            json!({"id": other_id, "path": "Source.java", "line": 7}),
        );
        let mut original = row(ID, "refuted");
        original["evidence"]["observation"] =
            json!("The nullable token reaches validate in Source.java in scenario 01");
        let mut copy = row(other_id, "refuted");
        copy["evidence"]["observation"] =
            json!("The nullable token reaches validate in Consumer.java in scenario 02");
        copy["evidence"]["rationale"] = json!("Another reason with unique wording");
        let result = report(&review, "branch", "current", vec![original, copy]);
        assert_eq!(result["status"], "INCOMPLETE");
        assert_eq!(result["invalid"], 2);
        assert!(has_gap(&result, "reused_scenario_evidence"));
    }

    #[test]
    fn refutation_must_match_source_and_cross_file_candidate() {
        let mut review = review();
        review.scenarios.get_mut(ID).unwrap()["downstream"] =
            json!({"path": "Consumer.java", "line": 12});
        let mut proof = row(ID, "refuted");
        let result = report(&review, "branch", "current", vec![proof.clone()]);
        assert!(has_gap(&result, "cross_file_corroboration_required"));
        proof["evidence"]["corroboration"] = json!({"path": "Consumer.java", "line": 21});
        let result = report(&review, "branch", "current", vec![proof.clone()]);
        assert!(has_gap(&result, "invalid_corroboration_location"));
        proof["evidence"]["corroboration"]["line"] = json!(12);
        proof["evidence"]["source"]["line"] = json!(8);
        let result = report(&review, "branch", "current", vec![proof.clone()]);
        assert!(has_gap(&result, "invalid_source_location"));
        proof["evidence"]["source"]["line"] = json!(7);
        let result = report(&review, "branch", "current", vec![proof]);
        assert_eq!(result["status"], "CLEAN");
        assert_eq!(result["evidence_links"][0]["corroboration"]["line"], 12);
    }

    #[test]
    fn scope_staleness_and_gaps_are_reflected_in_aggregate() {
        let mut review = review();
        let rows = vec![row(ID, "refuted")];
        let result = report(&review, "branch", "current", rows.clone());
        assert_eq!(result["status"], "CLEAN");
        assert_eq!(result["review_mode"], "assisted");
        assert_eq!(result["refuted"], 1);
        assert!(!result.to_string().contains("nullable token"));
        let result = report(&review, "paths", "current", rows.clone());
        assert_eq!(result["status"], "INCOMPLETE");
        assert_eq!(result["complete"], false);
        assert!(has_gap(&result, "path_scope_only"));
        let result = report(&review, "branch", "stale", rows.clone());
        assert_eq!(result["examined"], 0);
        assert!(has_gap(&result, "stale_fingerprint"));
        review
            .gaps
            .push(json!({"reason": "caller_manifest_incomplete"}));
        let result = report(&review, "branch", "current", rows);
        assert_eq!(result["status"], "INCOMPLETE");
    }

    #[test]
    fn unpinned_branch_and_unknown_evidence_cannot_report_clean() {
        let review = review();
        let mut selection = selection("branch");
        selection.manifest_pinned = false;
        let args = json!({"fingerprint": "current", "examined": [row(ID, "refuted")]});
        let result = review.coverage(&args, &selection).unwrap();
        assert_eq!(result["status"], "INCOMPLETE");
        assert!(has_gap(&result, "manifest_pins_required"));

        let result = report(
            &review,
            "branch",
            "current",
            vec![row("unknown", "refuted")],
        );
        assert_eq!(result["status"], "INCOMPLETE");
        assert_eq!(result["examined"], 0);
        assert!(has_gap(&result, "unknown_scenario"));

        let result = report(&Review::default(), "paths", "current", vec![]);
        assert_eq!(result["expected"], 0);
        assert_eq!(result["examined"], 0);
        assert_eq!(result["complete"], false);
    }

    #[test]
    fn review_mode_is_a_bounded_caller_attestation() {
        let review = review();
        for mode in ["independent", "assisted", "reused"] {
            let args = json!({"fingerprint": "current", "examined": [], "review_mode": mode});
            let result = review.coverage(&args, &selection("paths")).unwrap();
            assert_eq!(result["review_mode"], mode);
        }
        let args = json!({"fingerprint": "current", "examined": [], "review_mode": "verified"});
        assert!(review.coverage(&args, &selection("paths")).is_err());
    }

    #[test]
    fn partial_finding_preserves_the_gap() {
        let mut proof = row(ID, "finding");
        proof["evidence"]["variants_complete"] = json!(false);
        let result = report(&review(), "branch", "current", vec![proof]);
        assert_eq!(result["status"], "FINDINGS");
        assert_eq!(result["findings"], 1);
        assert_eq!(result["complete"], false);
        assert!(has_gap(&result, "unresolved_variants"));
    }

    #[test]
    fn partial_variant_proof_cannot_be_relabelled_as_refuted() {
        let review = review();
        let mut proof = row(ID, "refuted");
        proof["evidence"]["observation"] = json!("Only the absent field was exercised");
        proof["evidence"]["rationale"] =
            json!("Explicit null and malformed types remain unresolved");
        proof["evidence"]["variants_complete"] = json!(false);
        let result = report(&review, "branch", "current", vec![proof.clone()]);
        assert_eq!(result["status"], "UNPROVEN");
        assert_eq!(result["refuted"], 0);
        proof["evidence"]
            .as_object_mut()
            .unwrap()
            .remove("variants_complete");
        assert_eq!(
            report(&review, "branch", "current", vec![proof])["status"],
            "INCOMPLETE"
        );
    }

    #[test]
    fn reports_findings_inconclusive_and_missing_scenarios() {
        let mut review = review();
        assert_eq!(
            report(&review, "branch", "current", vec![])["status"],
            "UNPROVEN"
        );
        let result = report(&review, "branch", "current", vec![row(ID, "inconclusive")]);
        assert_eq!(result["status"], "UNPROVEN");
        assert_eq!(result["unproven"], 1);
        review.scenarios.insert(
            "missing".to_owned(),
            json!({"id": "missing", "path": "Consumer.java", "line": 12}),
        );
        let result = report(&review, "branch", "current", vec![row(ID, "refuted")]);
        assert_eq!(result["status"], "INCOMPLETE");
        assert_eq!(result["missing"], 1);
        let result = report(&review, "branch", "current", vec![row(ID, "finding")]);
        assert_eq!(result["status"], "FINDINGS");
        assert_eq!(result["findings"], 1);
        assert_eq!(result["complete"], false);
    }
}
