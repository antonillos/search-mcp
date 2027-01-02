//! Deterministic, evidence-backed prompts for manual review of Java changes.

mod flows;
pub(crate) use flows::compare as compare_flows;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RiskMatch {
    pub rule: &'static str,
    pub line: usize,
}

// Keep line numbers stable while hiding comments and literals from the matcher.
pub(crate) fn code_lines(source: &str) -> Vec<String> {
    java_lines(source, false)
}

// Keep simple BSON keys opaque to the parser but distinct for local comparisons.
fn code_lines_with_fields(source: &str) -> Vec<String> {
    java_lines(source, true)
}

fn java_lines(source: &str, field_keys: bool) -> Vec<String> {
    #[derive(Clone, Copy, PartialEq)]
    enum State {
        Code,
        LineComment,
        BlockComment,
        String,
        Character,
        TextBlock,
    }
    let mut state = State::Code;
    let mut escaped = false;
    let mut out = vec![String::new()];
    let mut chars = source.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\n' {
            if state == State::LineComment {
                state = State::Code;
            }
            out.push(String::new());
            continue;
        }
        let line = out.last_mut().expect("one line exists");
        match state {
            State::Code if c == '/' && chars.peek() == Some(&'/') => {
                chars.next();
                line.push_str("  ");
                state = State::LineComment;
            }
            State::Code if c == '/' && chars.peek() == Some(&'*') => {
                chars.next();
                line.push_str("  ");
                state = State::BlockComment;
            }
            State::Code if c == '"' && chars.clone().take(2).eq(['"', '"']) => {
                chars.next();
                chars.next();
                line.push_str("   ");
                state = State::TextBlock;
            }
            State::Code if c == '"' => {
                if field_keys {
                    let literal: String = chars
                        .clone()
                        .take(129)
                        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                        .collect();
                    if !literal.is_empty() && chars.clone().nth(literal.len()) == Some('"') {
                        for _ in 0..=literal.len() {
                            chars.next();
                        }
                        line.push('_');
                        line.push_str(&literal);
                        line.push('_');
                        continue;
                    }
                }
                line.push(' ');
                state = State::String;
                escaped = false;
            }
            State::Code if c == '\'' => {
                line.push(' ');
                state = State::Character;
                escaped = false;
            }
            State::Code => line.push(c),
            State::LineComment => line.push(' '),
            State::BlockComment if c == '*' && chars.peek() == Some(&'/') => {
                chars.next();
                line.push_str("  ");
                state = State::Code;
            }
            State::BlockComment => line.push(' '),
            State::TextBlock if c == '"' && chars.clone().take(2).eq(['"', '"']) => {
                chars.next();
                chars.next();
                line.push_str("   ");
                state = State::Code;
            }
            State::TextBlock => line.push(' '),
            State::String | State::Character => {
                line.push(' ');
                if escaped {
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if (state == State::String && c == '"')
                    || (state == State::Character && c == '\'')
                {
                    state = State::Code;
                }
            }
        }
    }
    out
}

pub(crate) fn detect(path: &str, content: &str) -> Vec<RiskMatch> {
    if !path.ends_with(".java") {
        return Vec::new();
    }
    let lines = code_lines(content);
    let all = lines.join("\n");
    let has = |needle: &str| all.contains(needle);
    let bson = has("Document") || has("Bson") || has("BSON");
    let number = has("Number");
    let keyed = has("Version") || has("Key(") || has("Map<");
    let transaction = has("executePrepared")
        || has("@Transactional")
        || has("withTransaction")
        || has("transactionTemplate");
    let references = has("reference") || has("Reference") || has("sibling") || has("Sibling");
    let outcomes = has("unknown") || has("UNKNOWN") || has("definitive") || has("DEFINITIVE");
    let workers = has("worker") || has("Worker") || has("fenc") || has("Fenc");
    let counts = has("count") || has("Count") || has("size(") || has("Size(");
    let transform =
        has("instanceof") || has("getString(") || has("getBoolean(") || has("transform");
    let mut matches = Vec::new();
    let mut assertion_start = None;
    for (index, line) in lines.iter().enumerate() {
        let l = line.to_ascii_lowercase();
        let push = |rule, matches: &mut Vec<RiskMatch>| {
            matches.push(RiskMatch {
                rule,
                line: index + 1,
            });
        };
        if (line.contains(".get(")
            || line.contains(".getString(")
            || line.contains(".getList(")
            || line.contains(".containsKey(")
            || line.contains("instanceof List"))
            && bson
        {
            push("bson-null-absent", &mut matches);
        }
        if line.contains(".intValue(")
            || line.contains("(int)") && number
            || line.contains("instanceof Number")
            || line.contains(".isNaN(")
            || line.contains(".isInfinite(")
            || line.contains(".NaN")
            || line.contains(".POSITIVE_INFINITY")
            || line.contains(".NEGATIVE_INFINITY")
        {
            push("number-narrowing", &mut matches);
        }
        if keyed && (line.contains(".intValue(") || line.contains(".longValue(")) {
            push("numeric-key-alias", &mut matches);
        }
        // Co-occurrence is a review candidate, not proof of callback reachability.
        if transaction && (l.contains(".reserve") || l.contains(".allocate")) && l.contains('(') {
            push("transaction-reservation", &mut matches);
        }
        if line.contains(".merge(")
            || line.contains(".putIfAbsent(")
            || line.contains(".findFirst(")
            || line.contains(".orElse(")
            || line.contains(".orElseGet(")
            || line.contains(".getOrDefault(")
            || l.contains("fallback")
            || line.contains("instanceof List")
        {
            push("map-first-fallback", &mut matches);
        }
        if (l.contains("history") || l.contains("historical") || l.contains("previous"))
            && references
        {
            push("historical-reference", &mut matches);
        }
        if l.contains("retry") && outcomes {
            push("retry-outcome", &mut matches);
        }
        if l.contains("lease") && workers {
            push("lease-fencing", &mut matches);
        }
        if (l.contains("batch") || l.contains("chunk")) && counts {
            push("batch-scaling", &mut matches);
        }
        if assertion_start.is_none()
            && (line.contains("assertTrue(") || line.contains("assertThat("))
        {
            assertion_start = Some(index + 1);
        }
        if let Some(start) = assertion_start {
            if line.contains("exists(")
                || line.contains("isPresent(")
                || line.contains("isNotEmpty(")
                || line.contains("containsKey(")
            {
                matches.push(RiskMatch {
                    rule: "existence-only-assertion",
                    line: start,
                });
                assertion_start = None;
            } else if line.contains(';') {
                assertion_start = None;
            }
        }
        if l.contains("onlypending") && transform {
            push("selection-transform-validation", &mut matches);
        }
    }
    matches
}

pub(crate) fn scenarios(rule: &str, depth: &str) -> Vec<&'static str> {
    let cases: &[&str] = match rule {
        "bson-null-absent" => &[
            "Compare missing, explicit null, and correctly typed BSON fields",
            "Reject wrong BSON field and list element types without treating them as missing",
        ],
        "numeric-key-alias" => &[
            "Seed an existing key 2 and a fractional reference 2.5; verify no match before lookup or origin inference",
            "Trace every key builder and lookup; reject overflow and missing values that alias an existing key",
        ],
        "transaction-reservation" => &[
            "Trace reservation helpers from every transaction callback including deferral and retry branches",
            "Force a unique-index collision and verify retry occurs outside the aborted transaction without duplicate effects",
        ],
        "number-narrowing" => &[
            "Exercise fractional, NaN, infinite, and out-of-range Number values",
            "Check minimum and maximum accepted integer boundaries before intValue",
        ],
        "map-first-fallback" => &[
            "Exercise duplicate keys with different values and reversed iteration order",
            "Compare absent, null, and fallback values",
        ],
        "historical-reference" => &[
            "Exercise a shared historical reference when no sibling remains",
            "Compare a unique reference and a shared reference with a surviving sibling",
        ],
        "retry-outcome" => &[
            "Exercise an unknown outcome followed by a definitive result",
            "Verify retry exhaustion and duplicate-effect prevention",
        ],
        "lease-fencing" => &[
            "Expire a lease while the original worker is still running",
            "Verify that a stale worker cannot commit after another worker acquires the lease",
        ],
        "batch-scaling" => &[
            "Compare counts across empty, single, and multiple batches",
            "Verify counts scale with records rather than batches",
        ],
        "existence-only-assertion" => &[
            "Assert the returned value and side effects, not only existence",
            "Include an incorrect but present value as a negative control",
        ],
        "string-selection-conflict" => &[
            "Selector checks absence but downstream requires a string. Trace a stored number through both sites.",
            "Verify whether malformed nonempty values must be queued for audit or explicitly excluded.",
        ],
        "list-selection-conflict" => &[
            "Selector can miss a scalar where downstream requires a list. Try a nonempty string.",
            "Compare a valid list, empty list and invalid element through selection and persistence.",
        ],
        "document-selection-conflict" => &[
            "Selector may skip a non-null scalar where downstream requires a document. Trace a stored number.",
            "Verify missing, wrong-shape and partially populated documents against the contract.",
        ],
        "fractional-selection-conflict" => &[
            "Selector narrows a number before an integer guard. Compare 4.5 against maximum 2.",
            "Check whether a rejected fractional value can bypass the downstream anomaly report.",
        ],
        "selected-string-shape" => &[
            "Keep other fields valid. Replace the string with 123. Does selection skip the validator?",
            "Contrast missing, null, empty, malformed and valid strings through the entry point",
        ],
        "selected-list-shape" => &[
            "Keep other fields valid. Replace the list with a scalar string and trace selection to validation",
            "Compare an empty list, a list with an invalid element and a valid nonempty list",
        ],
        "selected-document-shape" => &[
            "Keep other fields valid. Supply a number instead of a document and trace the rejection",
            "Compare an absent document, explicit null, an incomplete document and a valid document",
        ],
        "selected-integer-shape" => &[
            "Keep other fields valid. With maximum version 2 supply 4.5 and trace narrowing before validation",
            "Compare 2, 2.0, 2.5 and 2147483648 and check the actual integer conversion contract",
        ],
        "selection-transform-validation" => &[
            "Select only pending records with a wrongly typed transformer field",
            "Compare missing, null, wrong-type, and valid fields across selection and transformation",
        ],
        "lossy-stored-key-first-wins" => &[
            "Keep the reference valid at version 2. Compare stored versions 2 and 2.5 in both result orders; inspect which row is returned and whether the returned version is revalidated.",
            "Repeat with an overflowing stored version that aliases 2 and with the malformed row as the only result.",
        ],
        "strict-reference-lossy-stored-key" => &[
            "Keep the stored row valid at version 2. Trace fractional, overflowing and wrong-type reference versions through exact parsing, rejection and lookup.",
            "Keep the reference valid at version 2 and corrupt only the stored row. Verify validation of the reference does not substitute for validation of the fetched row.",
        ],
        "orphan-key-narrowing" => &[
            "Compare a valid history reference at 2 with candidate 2.5, then reverse which side is malformed. Verify each candidate is classified using its exact key.",
            "Compare missing and explicit null versions, overflow, and an exact version stored using different BSON number representations.",
        ],
        "unconfirmed-rollback-cleanup" => &[
            "Inject a cleanup write failure after a known rollback that leaves the unconfirmed guard present. Trace reconciliation and the next claim.",
            "Contrast a lost acknowledgement after a successful cleanup and an unknown transaction outcome. Verify recovery preserves outcome and ownership guarantees.",
        ],
        "global-scan-per-batch" => &[
            "Measure global query invocations across two or more candidate batches and identify what bounds each query.",
            "Compare one shared scan, indexed lookup, bounded lookup, and repeated scans with a growing reference collection.",
        ],
        "typed-bson-before-validation" => &[
            "Set this field on a store-loaded BSON document to the wrong type and trace whether the typed getter throws before the anomaly path.",
            "Compare missing, explicit null, valid and malformed BSON values; contrast the stored document with any internally constructed document.",
        ],
        "null-version-missing-cas" => &[
            "Use otherwise identical BSON documents with a missing version and an explicit BSON null. Compare evaluation tokens, CAS predicates, and write outcomes.",
            "Compare a valid numeric version and a malformed value; verify a concurrent version change cannot pass the CAS.",
        ],
        "preparation-before-transaction" => &[
            "Trace the preparation supplier and the returned callback separately. Verify where reservation executes relative to transaction entry.",
            "Exercise a preparation failure, an aborted transaction, and a retry. Check reservation, commit and cleanup effects independently.",
        ],
        _ => return Vec::new(),
    };
    if depth == "exhaustive"
        || matches!(
            rule,
            "numeric-key-alias"
                | "transaction-reservation"
                | "lossy-stored-key-first-wins"
                | "strict-reference-lossy-stored-key"
                | "orphan-key-narrowing"
                | "unconfirmed-rollback-cleanup"
                | "global-scan-per-batch"
                | "typed-bson-before-validation"
                | "null-version-missing-cas"
                | "preparation-before-transaction"
        )
    {
        cases.to_vec()
    } else {
        cases[..1].to_vec()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reference_aliases_and_indirect_reservations_need_separate_proof() {
        let source = "return new Key(version.intValue());\nreturn new Key(other.longValue());\ntransactionTemplate.executePrepared(() -> prepare());\nvoid prepare() { service.reserveCode(); }";
        let hits = detect("Worker.java", source);
        let lines = |rule: &str| {
            hits.iter()
                .filter(|hit| hit.rule == rule)
                .map(|hit| hit.line)
                .collect::<Vec<_>>()
        };
        assert_eq!(lines("numeric-key-alias"), [1, 2]);
        assert_eq!(lines("transaction-reservation"), [4]);
        for rule in ["numeric-key-alias", "transaction-reservation"] {
            assert!(scenarios(rule, "standard").len() >= 2);
        }
        assert!(detect("Worker.java", "// @Transactional\nservice.reserveCode();").is_empty());
    }

    #[test]
    fn java_risks_have_evidence_and_scenarios() {
        let fixtures = [
            ("Document d; d.get(\"state\");", "bson-null-absent"),
            ("Number n; n.intValue();", "number-narrowing"),
            ("map.putIfAbsent(key, value);", "map-first-fallback"),
            ("history.reference = reference;", "historical-reference"),
            ("if (outcome == UNKNOWN) retry();", "retry-outcome"),
            ("if (lease.expired()) worker.stop();", "lease-fencing"),
            ("batchCount += batch.size();", "batch-scaling"),
            (
                "assertTrue(result.isPresent());",
                "existence-only-assertion",
            ),
            (
                "if (onlyPending && value instanceof String) transform(value);",
                "selection-transform-validation",
            ),
        ];
        for (code, rule) in fixtures {
            let found = detect("Example.java", code);
            assert!(
                found.contains(&RiskMatch { rule, line: 1 }),
                "missing {rule}: {found:?}"
            );
            assert!(!scenarios(rule, "standard").is_empty());
            assert!(scenarios(rule, "exhaustive").len() >= scenarios(rule, "standard").len());
        }
    }

    #[test]
    fn comments_literals_and_other_languages_do_not_activate_rules() {
        let source = "// Number n; n.intValue();\nString text = \"batchCount += batch.size()\";\n/* assertTrue(result.isPresent()); */\nint total = 3;";
        assert!(detect("Example.java", source).is_empty());
        assert!(detect("Example.txt", "Number n; n.intValue();").is_empty());
        assert!(scenarios("unknown", "deep").is_empty());
    }

    #[test]
    fn negative_controls_and_text_blocks_do_not_trigger_related_rules() {
        let source = "String text = \"\"\"\nNumber n; n.intValue();\n\"\"\";\nassertEquals(expected, actual);\nint count = values.size();\nworker.run();\n";
        assert!(detect("Example.java", source).is_empty());
        assert!(detect("Example.java", "if (onlyPending) process(value);").is_empty());
        assert!(detect("Example.java", "retry();").is_empty());
        assert!(detect("Example.java", "history.load();").is_empty());
    }

    #[test]
    fn catches_multiline_assertions_and_numeric_and_shape_cases() {
        let source = "assertThat(document)\n  .containsKey(\"$expr\");\nif (value instanceof Number) convert(value);\nif (Double.isNaN(value)) reject();\nif (Double.isInfinite(value)) reject();\nif (value instanceof List) use(value);\nreturn fallback;";
        let found = detect("Example.java", source);
        for (rule, line) in [
            ("existence-only-assertion", 1),
            ("number-narrowing", 3),
            ("number-narrowing", 4),
            ("number-narrowing", 5),
            ("map-first-fallback", 6),
            ("map-first-fallback", 7),
        ] {
            assert!(
                found.contains(&RiskMatch { rule, line }),
                "missing {rule} at {line}: {found:?}"
            );
        }
        assert!(
            detect(
                "Example.java",
                "assertThat(value).isEqualTo(expected);\nmap.containsKey(key);"
            )
            .is_empty()
        );
    }

    #[test]
    fn reports_original_line_and_deduplicates() {
        let source = "// comment\nNumber a;\na.intValue();\na.intValue();";
        assert_eq!(
            detect("Example.java", source),
            vec![
                RiskMatch {
                    rule: "number-narrowing",
                    line: 3
                },
                RiskMatch {
                    rule: "number-narrowing",
                    line: 4
                }
            ]
        );
    }
}
