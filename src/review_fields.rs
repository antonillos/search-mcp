//! Match simple Java document reads across selectors and validators.
//! Candidate pairs require source review; names alone cannot prove data flow.
use crate::review_rules::code_lines;
use std::collections::{BTreeMap, BTreeSet};

type Location = (String, usize, &'static str);
const RULE: &str = "selection-transform-validation";

#[derive(Default)]
struct Reads<'a> {
    selectors: BTreeSet<(&'a str, usize)>,
    validators: BTreeSet<(&'a str, usize)>,
    guards: BTreeMap<&'static str, BTreeSet<(&'a str, usize)>>,
}

// Align constant-style keys (LAST_VERSION) with camel-case keys (lastVersion).
// Reject expressions and escapes instead of guessing dynamic field names.
fn key(argument: &str) -> Option<String> {
    let value = argument.trim();
    let value = if let Some(literal) = value.strip_prefix('"') {
        literal.strip_suffix('"')?
    } else {
        let constant = value.rsplit('.').next()?;
        if constant.bytes().any(|b| b.is_ascii_lowercase()) {
            return None;
        }
        constant
    };
    if value.len() > 128
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return None;
    }
    let normalized = value.replace('_', "").to_ascii_lowercase();
    (!normalized.is_empty()).then_some(normalized)
}

fn keys(raw: &str, masked: &str) -> Vec<String> {
    if !masked.contains(".get(") {
        return Vec::new();
    }
    // The scanner masks a Unicode scalar with a space. Walk both strings once.
    let mut result = Vec::new();
    let mut original = raw.chars();
    let mut position = 0;
    for (offset, _) in masked.match_indices(".get(") {
        let end = offset + 5;
        let count = masked[position..end].chars().count();
        original.by_ref().take(count).for_each(drop);
        position = end;
        let argument: String = original
            .clone()
            .take(160)
            .take_while(|c| *c != ')')
            .collect();
        if let Some(name) = key(&argument) {
            result.push(name);
        }
    }
    result
}

// Limit alias tracking to a declaration immediately followed by its guard.
// Keep the field name private; evidence links point to the source lines.
fn guard(line: &str, next: &str) -> Option<&'static str> {
    let (_, after) = line.split_once(".get(")?;
    let (_, tail) = after.split_once(')')?;
    let condition = if tail.trim_start().starts_with("instanceof ") {
        tail
    } else {
        let (lhs, _) = line.split_once('=')?;
        let alias = lhs.split_whitespace().last()?;
        if alias.len() > 128 || !alias.chars().all(|c| c.is_alphanumeric() || c == '_') {
            return None;
        }
        let offset = next
            .find(&format!("{alias} instanceof "))
            .or_else(|| next.find(&format!("integer({alias})")))?;
        &next[offset..]
    };
    if condition.contains("instanceof String") {
        Some("selected-string-shape")
    } else if condition.contains("instanceof List") {
        Some("selected-list-shape")
    } else if condition.contains("instanceof Document") {
        Some("selected-document-shape")
    } else if condition.contains("integer(") {
        Some("selected-integer-shape")
    } else {
        None
    }
}

fn collect<'a>(path: &'a str, source: &str, fields: &mut BTreeMap<String, Reads<'a>>) {
    if !path.ends_with(".java") {
        return;
    }
    let lines = code_lines(source);
    let code = lines.join("\n").to_ascii_lowercase();
    let selector = ["onlypending", "ispending", "shouldselect", "iseligible"]
        .iter()
        .any(|term| code.contains(term));
    let validator = code.contains("instanceof") || code.contains("intvalueexact(");
    if !selector && !validator {
        return;
    }
    for (index, (raw, masked)) in source.lines().zip(&lines).enumerate() {
        let names = keys(raw, masked);
        let shape = if names.len() == 1 && validator {
            guard(masked, lines.get(index + 1).map_or("", String::as_str))
        } else {
            None
        };
        for name in names {
            let item = fields.entry(name).or_default();
            if selector {
                item.selectors.insert((path, index + 1));
            }
            if validator {
                item.validators.insert((path, index + 1));
                if let Some(rule) = shape {
                    item.guards
                        .entry(rule)
                        .or_default()
                        .insert((path, index + 1));
                }
            }
        }
    }
}

fn other_file(locations: &BTreeSet<(&str, usize)>, path: &str) -> bool {
    locations.first().is_some_and(|entry| entry.0 != path)
        || locations.last().is_some_and(|entry| entry.0 != path)
}

pub(crate) fn compare(files: &[(&str, &str)]) -> Vec<Location> {
    let mut fields = BTreeMap::new();
    for &(path, source) in files {
        collect(path, source, &mut fields);
    }
    let mut matches = BTreeSet::new();
    for reads in fields.values() {
        for (rule, guards) in &reads.guards {
            for &(path, line) in &reads.selectors {
                if other_file(guards, path) {
                    matches.insert((path.to_owned(), line, *rule));
                }
            }
        }
        for (start, end) in [
            (&reads.selectors, &reads.validators),
            (&reads.validators, &reads.selectors),
        ] {
            for &(path, line) in start {
                if other_file(end, path) {
                    matches.insert((path.to_owned(), line, RULE));
                }
            }
        }
    }
    matches.into_iter().collect()
}

// Track a bounded Java predicate around one document read. A conflict is a
// candidate with two concrete locations, never a business verdict.
type Conflict = (String, usize, &'static str, String, usize);

fn local_predicate(lines: &[String], index: usize) -> Option<String> {
    let line = &lines[index];
    let (before, after) = line.split_once(".get(")?;
    let (_, tail) = after.split_once(')')?;
    let Some((lhs, _)) = before.split_once('=') else {
        let mut expression = format!("value{tail}");
        if let Some((_, binding)) = tail.split_once("Number ")
            && let Some(alias) = binding
                .split(|c: char| !c.is_alphanumeric() && c != '_')
                .next()
            && !alias.is_empty()
            && binding.starts_with(&format!("{alias})"))
            && binding.contains(&format!("{alias}.intValue()"))
        {
            expression.push_str(" value.intValue()");
        }
        return Some(expression);
    };
    let alias = lhs.split_whitespace().last()?;
    if alias.len() > 128 || !alias.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    let mut predicate = String::new();
    for row in lines.iter().skip(index + 1).take(16) {
        if row.trim_start().starts_with('}') || predicate.len() + row.len() > 4096 {
            break;
        }
        predicate.push_str(row);
        predicate.push(' ');
    }
    let mut normalized = String::new();
    for word in predicate.split_inclusive(|c: char| !c.is_alphanumeric() && c != '_') {
        if let Some(rest) = word.strip_prefix(alias)
            && !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_')
        {
            normalized.push_str("value");
            normalized.push_str(rest);
        } else {
            normalized.push_str(word);
        }
    }
    Some(normalized)
}

fn mismatch(predicate: &str, rule: &str) -> Option<&'static str> {
    let text: String = predicate.chars().filter(|c| !c.is_whitespace()).collect();
    if rule == "selected-integer-shape" {
        return (text.contains("value.intValue()")
            && !text.contains("integer(value)")
            && !text.contains("value.intValueExact()"))
        .then_some("fractional-selection-conflict");
    }
    if !text.contains("value==null") && !text.contains("null==value") {
        return None;
    }
    match rule {
        "selected-string-shape" if !text.contains("valueinstanceofString") => {
            Some("string-selection-conflict")
        }
        "selected-list-shape"
            if !text.contains("valueinstanceofList")
                || text.contains("valueinstanceofList<?>")
                    && text.contains(".isEmpty()")
                    && !text.contains("!(valueinstanceofList") =>
        {
            Some("list-selection-conflict")
        }
        "selected-document-shape"
            if !text.contains("valueinstanceofDocument")
                || text.contains("&&valueinstanceofDocument")
                    && !text.contains("!(valueinstanceofDocument") =>
        {
            Some("document-selection-conflict")
        }
        _ => None,
    }
}

pub(crate) fn compare_conflicts(files: &[(&str, &str)]) -> Vec<Conflict> {
    let mut fields = BTreeMap::new();
    for &(path, source) in files {
        collect(path, source, &mut fields);
    }
    let mut matches = BTreeSet::new();
    for &(path, source) in files {
        if !path.ends_with(".java") {
            continue;
        }
        let lines = code_lines(source);
        for (index, (raw, masked)) in source.lines().zip(&lines).enumerate() {
            let names = keys(raw, masked);
            let [name] = names.as_slice() else { continue };
            let Some(reads) = fields.get(name) else {
                continue;
            };
            if !reads.selectors.contains(&(path, index + 1)) || reads.guards.is_empty() {
                continue;
            }
            let Some(predicate) = local_predicate(&lines, index) else {
                continue;
            };
            for (rule, guards) in &reads.guards {
                if let Some(conflict) = mismatch(&predicate, rule)
                    && let Some(&(other, line)) = guards.iter().find(|(p, _)| *p != path)
                {
                    matches.insert((path.to_owned(), index + 1, conflict, other.to_owned(), line));
                }
            }
        }
    }
    matches.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connects_shared_reads_across_files_in_stable_order() {
        let selector = (
            "Select.java",
            "boolean isPending() {\n return row.get(\"lastVersion\") == null;\n}",
        );
        let transform = (
            "Validate.java",
            "if (row.get(Keys.LAST_VERSION) instanceof Number n) {}",
        );
        let expected = vec![
            ("Select.java".into(), 2, RULE),
            ("Validate.java".into(), 1, RULE),
        ];
        assert_eq!(compare(&[selector, transform]), expected);
        assert_eq!(compare(&[transform, selector]), expected);
    }

    #[test]
    fn compares_a_selector_with_the_actual_guard_for_each_field() {
        let files = [
            (
                "Plan.java",
                "boolean isPending() {\nvar id = row.get(\"id\");\nvar tags = row.get(\"tags\");\nvar source = row.get(\"source\");\nvar version = row.get(\"version\");\n}",
            ),
            (
                "Check.java",
                "var id = row.get(ID);\nrequire(id instanceof String);\nvar tags = row.get(TAGS);\nrequire(tags instanceof List<?>);\nvar source = row.get(SOURCE);\nrequire(source instanceof Document);\nvar stored = row.get(VERSION);\nrequire(integer(stored) != null);",
            ),
        ];
        let hits = compare(&files);
        for (line, rule) in [
            (2, "selected-string-shape"),
            (3, "selected-list-shape"),
            (4, "selected-document-shape"),
            (5, "selected-integer-shape"),
        ] {
            assert!(hits.contains(&("Plan.java".into(), line, rule)));
        }
        assert!(compare(&files[..1]).is_empty());
    }

    #[test]
    fn weak_selection_and_strict_validation_produce_linked_candidates() {
        let select = (
            "Plan.java",
            "boolean isPending() {\nvar id = row.get(\"id\");\nvar tags = row.get(\"tags\");\nvar origin = row.get(\"origin\");\nif (id == null || tags == null || tags instanceof List<?> list && list.isEmpty() || origin == null) return true;\nreturn !(row.get(\"version\") instanceof final Number last) || last.intValue() < max;\n}",
        );
        let validate = (
            "Check.java",
            "var id = row.get(ID);\nrequire(id instanceof String);\nvar tags = row.get(TAGS);\nrequire(tags instanceof List<?>);\nvar raw = row.get(ORIGIN);\nrequire(raw instanceof Document);\nvar stored = row.get(VERSION);\nrequire(integer(stored) != null);",
        );
        let matches = compare_conflicts(&[select, validate]);
        assert_eq!(matches.len(), 4);
        for (line, rule, other) in [
            (2, "string-selection-conflict", 1),
            (3, "list-selection-conflict", 3),
            (4, "document-selection-conflict", 5),
            (6, "fractional-selection-conflict", 7),
        ] {
            assert!(matches.contains(&(
                "Plan.java".into(),
                line,
                rule,
                "Check.java".into(),
                other
            )));
        }
        let checked = (
            "Plan.java",
            "boolean isPending() {\nvar id = row.get(\"id\");\nreturn id == null || !(id instanceof String);\n}",
        );
        assert!(compare_conflicts(&[checked, validate]).is_empty());
        assert!(compare_conflicts(&[select]).is_empty());
    }

    #[test]
    fn ignores_unrelated_and_commented_reads() {
        let files = [
            (
                "Select.java",
                "boolean isPending = row.get(\"count\") == null;",
            ),
            (
                "Validate.java",
                "if (row.get(\"total\") instanceof String s) {} // row.get(COUNT)",
            ),
        ];
        assert!(compare(&files).is_empty());
        assert_eq!(
            keys("/* ñ */ row.get(\"key\")", "        row.get(     )"),
            ["key"]
        );
        assert!(key("dynamicKey").is_none());
    }
}
