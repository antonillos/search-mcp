use crate::{cache::Cache, review_fields, review_rules};

mod coverage;
mod finalize;
mod packet;
mod proofs;
mod reconciliation;
mod session;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::Read;
use std::path::{Component, Path};

const MAX_PATHS: usize = 512;
const MAX_FILE_BYTES: usize = 256 * 1024;
const MAX_TOTAL_BYTES: usize = 16 * 1024 * 1024;
const MAX_ROWS: usize = 4096;

pub fn known(name: &str) -> bool {
    matches!(
        name,
        "review_inventory"
            | "review_risk_patterns"
            | "review_scenarios"
            | "review_coverage"
            | "review_finalize"
            | "review_start"
            | "review_next"
            | "review_record"
            | "review_finish"
    )
}

pub fn tools() -> Vec<Value> {
    let path_list = json!({"type": "array", "maxItems": MAX_PATHS, "uniqueItems": true, "items": {"type": "string"}});
    let common = json!({
        "directory": {"type": "string", "description": "Absolute Git checkout within a configured root"},
        "scope": {"enum": ["paths", "branch"]},
        "depth": {"enum": ["standard", "exhaustive"]},
        "paths": path_list,
        "cursor": {"type": "string"},
        "manifest": {
            "type": "object",
            "required": ["complete", "paths", "removed_paths"],
            "additionalProperties": false,
            "properties": {
                "complete": {"type": "boolean"},
                "paths": path_list,
                "removed_paths": path_list,
                "base": {"type": "string"},
                "head": {"type": "string"},
                "file_count": {"type": "integer", "minimum": 0}
            }
        }
    });
    let mut coverage = common.clone();
    coverage::configure(&mut coverage);
    let mut finalize = coverage.clone();
    finalize::configure(&mut finalize);
    let sessions = session::tools(&finalize);
    [
        ("review_inventory", "Inventory exact current checkout paths supplied by the caller.", common.clone()),
        ("review_risk_patterns", "Find heuristic risk evidence within the exact review inventory.", common.clone()),
        ("review_scenarios", "List scenarios tied to current risk evidence and selected depth.", common),
        ("review_coverage", "Recheck the current fingerprint and report evidence-backed scenario coverage.", coverage),
        ("review_finalize", "Recompute coverage and reconcile pinned review evidence before a branch verdict.", finalize),
    ].into_iter().map(|(name, description, properties)| {
        let mut required = vec!["directory", "scope", "depth"];
        if matches!(name, "review_coverage" | "review_finalize") {
            required.extend_from_slice(coverage::REQUIRED);
        }
        if name == "review_finalize" {
            required.extend_from_slice(finalize::REQUIRED);
        }
        json!({
            "name": name,
            "description": description,
            "inputSchema": {"type": "object", "properties": properties, "required": required, "additionalProperties": false}
        })
    }).chain(sessions).collect()
}

fn stable_id(fields: &[&[u8]]) -> String {
    let mut digest = Sha256::new();
    for field in fields {
        digest.update((field.len() as u64).to_be_bytes());
        digest.update(field);
    }
    format!("{:x}", digest.finalize())
}

fn path_list(value: &Value) -> Result<BTreeSet<&str>, String> {
    let entries = value.as_array().ok_or("paths must be an array")?;
    if entries.len() > MAX_PATHS {
        return Err("path budget exceeded".into());
    }
    let paths = entries
        .iter()
        .map(|entry| {
            let relative = entry.as_str().ok_or("paths must contain strings")?;
            if relative.is_empty()
                || relative.len() > 1024
                || relative.contains('\\')
                || relative.chars().any(char::is_control)
                || relative
                    .split('/')
                    .any(|part| matches!(part, "" | "." | ".."))
                || !Path::new(relative)
                    .components()
                    .all(|part| matches!(part, Component::Normal(_)))
            {
                return Err("paths must be exact checkout-relative file paths".into());
            }
            Ok(relative)
        })
        .collect::<Result<BTreeSet<_>, String>>()?;
    if paths.len() != entries.len() {
        return Err("duplicate review path".into());
    }
    Ok(paths)
}

fn sensitive(relative: &str) -> bool {
    relative.split('/').any(|part| {
        let part = part.to_ascii_lowercase();
        part.starts_with('.')
            || part.starts_with("id_rsa")
            || part.starts_with("id_ed25519")
            || part.starts_with("credential")
            || part.starts_with("secret")
            || part.starts_with("private_key")
            || [".pem", ".key", ".p12", ".pfx", ".jks", ".kdbx"]
                .iter()
                .any(|suffix| part.ends_with(suffix))
    })
}

#[cfg(unix)]
fn open_scoped(root: &Path, relative: &str) -> std::io::Result<File> {
    use std::ffi::CString;
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::OsStrExt;

    let mut current = File::open("/")?;
    let mut parts = root
        .components()
        .chain(Path::new(relative).components())
        .filter_map(|component| match component {
            Component::Normal(part) => Some(part),
            _ => None,
        })
        .peekable();
    while let Some(part) = parts.next() {
        let part = CString::new(part.as_bytes()).map_err(std::io::Error::other)?;
        let flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK;
        let flags = if parts.peek().is_some() {
            flags | libc::O_DIRECTORY
        } else {
            flags
        };
        // Each component is opened relative to its verified parent, without following links.
        let fd = unsafe { libc::openat(current.as_raw_fd(), part.as_ptr(), flags) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        // A successful openat returns an owned descriptor.
        current = unsafe { File::from_raw_fd(fd) };
    }
    Ok(current)
}

#[cfg(not(unix))]
fn open_scoped(_root: &Path, _relative: &str) -> std::io::Result<File> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "scoped review reads unavailable",
    ))
}

fn current_content(root: &Path, relative: &str, budget: usize) -> Result<String, &'static str> {
    let file = open_scoped(root, relative).map_err(|_| "unreadable_or_unsafe_path")?;
    let before = file.metadata().map_err(|_| "unreadable_or_unsafe_path")?;
    if !before.is_file() {
        return Err("not_regular_file");
    }
    let limit = budget.min(MAX_FILE_BYTES);
    if before.len() > limit as u64 {
        return Err("content_budget_exceeded");
    }
    let mut content = Vec::new();
    let mut read = (&file).take(limit as u64 + 1);
    read.read_to_end(&mut content)
        .map_err(|_| "unreadable_content")?;
    let after = file.metadata().map_err(|_| "unreadable_content")?;
    if content.len() > limit {
        return Err("content_budget_exceeded");
    }
    if before.len() != after.len()
        || before.modified().ok() != after.modified().ok()
        || after.len() != content.len() as u64
    {
        return Err("file_changed_during_read");
    }
    if content.contains(&0) {
        return Err("non_text_content");
    }
    String::from_utf8(content).map_err(|_| "non_text_content")
}

struct Selection<'a> {
    scope: &'a str,
    depth: &'a str,
    paths: BTreeSet<&'a str>,
    removed: BTreeSet<&'a str>,
    complete: bool,
    manifest_pinned: bool,
    base: &'a str,
    head: &'a str,
}

impl<'a> Selection<'a> {
    fn parse(name: &str, args: &'a Value) -> Result<Self, String> {
        let object = args.as_object().ok_or("arguments must be an object")?;
        let common = ["directory", "scope", "depth", "paths", "manifest", "cursor"];
        if object.keys().any(|key| {
            !common.contains(&key.as_str())
                && !(matches!(name, "review_coverage" | "review_finalize")
                    && coverage::ARGUMENTS.contains(&key.as_str()))
                && !(name == "review_finalize" && finalize::REQUIRED.contains(&key.as_str()))
        }) {
            return Err("unknown review argument".into());
        }
        let depth = match args["depth"].as_str() {
            Some(depth @ ("standard" | "exhaustive")) => depth,
            _ => return Err("depth must be standard or exhaustive".into()),
        };
        let selection = match args["scope"].as_str() {
            Some("paths") if !object.contains_key("manifest") => Self {
                scope: "paths",
                depth,
                paths: path_list(&args["paths"])?,
                removed: BTreeSet::new(),
                complete: true,
                manifest_pinned: false,
                base: "",
                head: "",
            },
            Some("branch") if !object.contains_key("paths") => {
                let manifest = args["manifest"]
                    .as_object()
                    .ok_or("branch scope requires manifest")?;
                let paths = path_list(&args["manifest"]["paths"])?;
                let removed = path_list(&args["manifest"]["removed_paths"])?;
                let (base, head, manifest_pinned) = match manifest.len() {
                    3 => ("", "", false),
                    6 => {
                        let base = args["manifest"]["base"].as_str().filter(|oid| valid_oid(oid))
                            .ok_or("manifest.base must be a full Git object ID")?;
                        let head = args["manifest"]["head"].as_str().filter(|oid| valid_oid(oid))
                            .ok_or("manifest.head must be a full Git object ID")?;
                        if base.len() != head.len()
                            || args["manifest"]["file_count"].as_u64() != Some((paths.len() + removed.len()) as u64)
                        {
                            return Err("manifest object ID widths or file_count do not match".into());
                        }
                        (base, head, true)
                    }
                    _ => return Err("manifest requires complete, paths and removed_paths, optionally with base, head and file_count".into()),
                };
                Self {
                    scope: "branch",
                    depth,
                    paths,
                    removed,
                    base,
                    head,
                    manifest_pinned,
                    complete: args["manifest"]["complete"]
                        .as_bool()
                        .ok_or("manifest.complete must be boolean")?,
                }
            }
            _ => return Err("provide paths for scope paths or manifest for scope branch".into()),
        };
        if !selection.paths.is_disjoint(&selection.removed) {
            return Err("current and removed manifest paths must be disjoint".into());
        }
        Ok(selection)
    }
}

fn valid_oid(oid: &str) -> bool {
    matches!(oid.len(), 40 | 64)
        && oid
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

#[derive(Default)]
struct Review {
    files: Vec<Value>,
    line_counts: BTreeMap<String, usize>,
    gaps: Vec<Value>,
    evidence: Vec<Value>,
    scenarios: BTreeMap<String, Value>,
    fingerprint: Option<String>,
    truncated: bool,
}

impl Review {
    fn scan(cache: &Cache, root: &Path, selection: &Selection<'_>) -> Result<Self, String> {
        let mut review = Self::default();
        if selection.paths.len() + selection.removed.len() > MAX_PATHS {
            review.gaps.push(json!({"reason": "path_budget_exceeded"}));
            review.truncated = true;
            return Ok(review);
        }
        let lease = match cache.get(root, true) {
            Ok(lease) => lease,
            Err(error) => {
                // Classify failures without exposing paths or subprocess diagnostics.
                let cause = match error.as_str() {
                    e if e.starts_with("checkout exceeds the per-index") => "metadata_budget",
                    e if e.starts_with("cannot estimate checkout") => "checkout_walk",
                    e if e.starts_with("all index slots") => "slots_busy",
                    e if e.starts_with("checkout changed") => "checkout_changed",
                    _ => "index_build",
                };
                review
                    .gaps
                    .push(json!({"reason": "index_unavailable", "cause": cause}));
                return Ok(review);
            }
        };
        let mut hashes = Vec::new();
        let mut budget = MAX_TOTAL_BYTES;
        let mut contents = BTreeMap::new();
        let mut risks = BTreeSet::new();
        if !selection.complete {
            review
                .gaps
                .push(json!({"reason": "caller_manifest_incomplete"}));
        }
        for relative in &selection.removed {
            if sensitive(relative) {
                review
                    .gaps
                    .push(json!({"reason": "restricted_removed_path"}));
            } else {
                review
                    .gaps
                    .push(json!({"path": relative, "reason": "base_side_evidence_required"}));
            }
        }
        for relative in &selection.paths {
            if sensitive(relative) {
                review.gaps.push(json!({"reason": "restricted_path"}));
                continue;
            }
            let mut indexed = false;
            let basename = relative.rsplit('/').next().expect("nonempty path");
            if lease
                .index()
                .find_files(basename, |candidate| {
                    indexed = candidate == *relative;
                    !indexed
                })
                .is_err()
            {
                review
                    .gaps
                    .push(json!({"path": relative, "reason": "index_lookup_failed"}));
                continue;
            }
            let content = match indexed.then(|| current_content(root, relative, budget)) {
                Some(Ok(content)) => content,
                Some(Err(reason)) => {
                    review
                        .gaps
                        .push(json!({"path": relative, "reason": reason}));
                    continue;
                }
                None => {
                    review
                        .gaps
                        .push(json!({"path": relative, "reason": "path_not_indexed"}));
                    continue;
                }
            };
            budget -= content.len();
            let hash = stable_id(&[relative.as_bytes(), content.as_bytes()]);
            review
                .files
                .push(json!({"path": relative, "content_id": hash}));
            review
                .line_counts
                .insert((*relative).into(), content.lines().count());
            if relative.ends_with(".java") && risks.len() <= MAX_ROWS {
                let remaining = MAX_ROWS + 1 - risks.len();
                risks.extend(
                    review_rules::detect(relative, &content)
                        .into_iter()
                        .take(remaining)
                        .map(|risk| ((*relative).to_owned(), risk.line, risk.rule)),
                );
            }
            hashes.push(hash.clone());
            contents.insert(*relative, (hash, content));
        }
        let inputs: Vec<_> = contents
            .iter()
            .filter(|(path, _)| path.ends_with(".java"))
            .map(|(path, (_, source))| (*path, source.as_str()))
            .collect();
        let (flows, flows_truncated) = review_rules::compare_flows(&inputs, MAX_ROWS + 1);
        if flows_truncated {
            review.truncated = true;
            review
                .gaps
                .push(json!({"reason": "flow_scan_budget_exceeded"}));
        }
        let conflicts = if risks.len() <= MAX_ROWS {
            for risk in review_fields::compare(&inputs) {
                risks.insert(risk);
                if risks.len() > MAX_ROWS {
                    break;
                }
            }
            review_fields::compare_conflicts(&inputs)
        } else {
            Vec::new()
        };
        let local = risks
            .into_iter()
            .map(|(path, line, rule)| (path, line, rule, None));
        let linked = flows.into_iter().chain(conflicts).map(
            |(path, line, rule, downstream_path, downstream_line)| {
                let distinct = path != downstream_path || line != downstream_line;
                (
                    path,
                    line,
                    rule,
                    distinct.then_some((downstream_path, downstream_line)),
                )
            },
        );
        let mut covered = BTreeSet::new();
        for (path, line, rule, downstream) in linked.chain(local) {
            let (hash, _) = &contents[path.as_str()];
            if !review.add_risk(
                &path,
                hash,
                line,
                rule,
                selection.depth,
                downstream.as_ref(),
            ) {
                review.truncated = true;
                review
                    .gaps
                    .push(json!({"reason": "evidence_budget_exceeded"}));
                break;
            }
            covered.insert(path);
        }
        for (path, (hash, _)) in contents {
            if covered.contains(path) {
                continue;
            }
            if review.scenarios.len() == MAX_ROWS {
                review.truncated = true;
                review
                    .gaps
                    .push(json!({"reason": "scenario_budget_exceeded"}));
                break;
            }
            let name = "manual_file_review";
            let id = stable_id(&[hash.as_bytes(), selection.depth.as_bytes(), name.as_bytes()]);
            review.scenarios.insert(
                id.clone(),
                json!({
                    "id": id, "evidence_id": null, "path": path, "name": name
                }),
            );
        }
        let gaps = json!(review.gaps).to_string();
        let complete = [u8::from(selection.complete)];
        let mut fields = vec![
            b"review-v6".as_slice(),
            root.as_os_str().as_encoded_bytes(),
            selection.scope.as_bytes(),
            selection.depth.as_bytes(),
            selection.base.as_bytes(),
            selection.head.as_bytes(),
            &complete,
            gaps.as_bytes(),
        ];
        let path_count = (selection.paths.len() as u64).to_be_bytes();
        fields.push(&path_count);
        fields.extend(selection.paths.iter().map(|path| path.as_bytes()));
        fields.extend(selection.removed.iter().map(|path| path.as_bytes()));
        fields.extend(hashes.iter().map(String::as_bytes));
        review.fingerprint = Some(stable_id(&fields));
        Ok(review)
    }

    fn add_risk(
        &mut self,
        path: &str,
        hash: &str,
        line: usize,
        rule: &str,
        depth: &str,
        downstream: Option<&(String, usize)>,
    ) -> bool {
        let scenarios = review_rules::scenarios(rule, depth);
        if self.evidence.len() >= MAX_ROWS || self.scenarios.len() + scenarios.len() > MAX_ROWS {
            return false;
        }
        let line_id = (line as u64).to_be_bytes();
        let downstream_line = downstream.map_or(0, |(_, line)| *line as u64).to_be_bytes();
        let downstream_path = downstream.map_or("", |(path, _)| path.as_str());
        let id = stable_id(&[
            hash.as_bytes(),
            rule.as_bytes(),
            &line_id,
            downstream_path.as_bytes(),
            &downstream_line,
        ]);
        let mut evidence = json!({"id": id, "path": path, "line": line, "rule": rule});
        if let Some((path, line)) = downstream {
            // Group repeated sites without merging their proof obligations.
            evidence["flow_group"] = json!(stable_id(&[
                rule.as_bytes(),
                evidence["path"].as_str().unwrap_or_default().as_bytes(),
                downstream_path.as_bytes(),
            ]));
            evidence["candidate"] = json!(true);
            evidence["downstream"] = json!({"path": path, "line": line});
        }
        if scenarios.is_empty() {
            self.gaps
                .push(json!({"path": path, "reason": "risk_without_scenarios"}));
        }
        for name in scenarios {
            let scenario_id = stable_id(&[id.as_bytes(), depth.as_bytes(), name.as_bytes()]);
            let mut scenario = json!({
                "id": scenario_id, "evidence_id": id, "name": name, "path": path, "line": line
            });
            if downstream.is_some() {
                scenario["candidate"] = json!(true);
                scenario["downstream"] = evidence["downstream"].clone();
            }
            self.scenarios.insert(scenario_id, scenario);
        }
        self.evidence.push(evidence);
        true
    }
}

fn payload_bytes(report: &Value) -> usize {
    // The JSON report is transmitted as an escaped MCP text string.
    serde_json::to_string(&report.to_string())
        .expect("serializing a JSON string is infallible")
        .len()
}

fn paginate(
    mut report: Value,
    cursor: Option<&str>,
    cursor_key: &str,
    response_bytes: usize,
    finalizer: bool,
) -> Result<Value, String> {
    let issue_receipt = !finalizer
        && report["truncated"] == false
        && report["fingerprint"].is_string()
        && (report["complete"] == true || report.get("status").is_some());
    let Some(object) = report.as_object_mut() else {
        return Err("invalid review report".into());
    };
    let mut keys: Vec<_> = object
        .iter()
        .filter(|(_, value)| value.is_array())
        .map(|(key, _)| key.clone())
        .collect();
    if finalizer {
        keys.sort_by_key(|key| match key.as_str() {
            "gaps" => 0,
            "hypothesis_findings" => 1,
            "priority_groups" => 2,
            _ => 3,
        });
    }
    let mut rows = Vec::new();
    for key in &keys {
        if let Some(Value::Array(values)) = object.insert(key.clone(), json!([])) {
            rows.extend(values.into_iter().map(|value| (key.as_str(), value)));
        }
    }
    let start = match cursor {
        None => 0,
        Some(cursor) => {
            let (key, offset) = cursor.split_once(':').ok_or("invalid review cursor")?;
            if key != cursor_key {
                return Err("stale review cursor".into());
            }
            offset
                .parse::<usize>()
                .ok()
                .filter(|offset| *offset > 0 && *offset < rows.len())
                .ok_or("invalid review cursor offset")?
        }
    };
    let limit = response_bytes.saturating_sub(128 + if issue_receipt { 64 } else { 0 });
    report["next_cursor"] = Value::Null;
    let base_bytes = payload_bytes(&report);
    let cursor_bytes = |end: usize| {
        if end == rows.len() {
            0
        } else {
            // Escaped quotes, a colon and decimal offset replace the four bytes of null.
            cursor_key.len() + end.to_string().len() + 1
        }
    };
    let row_bytes: Vec<_> = rows.iter().map(|(_, row)| payload_bytes(row) - 2).collect();
    if base_bytes > limit
        || row_bytes
            .iter()
            .enumerate()
            .any(|(index, bytes)| base_bytes + bytes + cursor_bytes(index + 1) > limit)
    {
        let preserve_findings = finalizer && report["status"] == "FINDINGS";
        let mut failure = json!({
            "status": if preserve_findings { "FINDINGS" } else { "INCOMPLETE" },
            "complete": false, "truncated": true,
            "fingerprint": report["fingerprint"], "gaps": [{"reason": "response_budget_exceeded"}],
            "next_cursor": null
        });
        if preserve_findings {
            failure["finding_count"] = report["finding_count"].clone();
        }
        return Ok(failure);
    }
    let mut end = start;
    let mut bytes = base_bytes;
    for ((key, row), row_bytes) in rows[start..].iter().zip(&row_bytes[start..]) {
        let field = report[*key].as_array_mut().expect("page field is an array");
        let delta = row_bytes + usize::from(!field.is_empty());
        if bytes + delta + cursor_bytes(end + 1) > limit {
            break;
        }
        field.push(row.clone());
        bytes += delta;
        end += 1;
    }
    if end < rows.len() {
        report["next_cursor"] = json!(format!("{cursor_key}:{end}"));
        if finalizer {
            report["complete"] = json!(false);
            if report["status"] == "CLEAN" {
                report["status"] = json!("INCOMPLETE");
            }
        }
    }
    if issue_receipt {
        report["page_receipt"] =
            json!(finalize::receipt(cursor_key, start, end, end == rows.len()));
    }
    Ok(report)
}

pub fn call(
    cache: &Cache,
    name: &str,
    args: &Value,
    response_bytes: usize,
) -> Result<Value, String> {
    if session::NAMES.contains(&name) {
        return session::call(cache, name, args, response_bytes);
    }
    let selection = Selection::parse(name, args)?;
    let root = cache.directory(args)?;
    let review = Review::scan(cache, &root, &selection)?;
    let cursor = args
        .get("cursor")
        .map(|cursor| {
            cursor
                .as_str()
                .filter(|cursor| cursor.len() <= 80)
                .ok_or("invalid review cursor")
        })
        .transpose()?;
    if cursor.is_some() && review.fingerprint.is_none() {
        return Err("review cursor cannot be verified against current scan".into());
    }
    let coverage_input = matches!(name, "review_coverage" | "review_finalize")
        .then(|| review_input(args, coverage::ARGUMENTS));
    let report = match name {
        "review_coverage" => review.coverage(args, &selection)?,
        "review_finalize" => {
            review.finalize(args, &selection, coverage_input.as_deref().unwrap_or(""))?
        }
        _ => {
            let mut output = json!({
                "scope": selection.scope, "depth": selection.depth, "fingerprint": review.fingerprint,
                "complete": review.gaps.is_empty() && !review.truncated,
                "truncated": review.truncated, "gaps": review.gaps,
            });
            match name {
                "review_inventory" => output["files"] = json!(review.files),
                "review_risk_patterns" => output["evidence"] = json!(review.evidence),
                "review_scenarios" => {
                    output["scenarios"] = json!(review.scenarios.into_values().collect::<Vec<_>>())
                }
                _ => return Err("unknown review tool".into()),
            }
            output
        }
    };
    let input = if name == "review_finalize" {
        review_input(
            args,
            &coverage::ARGUMENTS
                .iter()
                .chain(finalize::REQUIRED)
                .copied()
                .collect::<Vec<_>>(),
        )
    } else {
        coverage_input.unwrap_or_default()
    };
    let cursor_key = page_key(name, report["fingerprint"].as_str().unwrap_or(""), &input);
    paginate(
        report,
        cursor,
        &cursor_key,
        response_bytes,
        name == "review_finalize",
    )
}

fn review_input(args: &Value, keys: &[&str]) -> String {
    let input: BTreeMap<_, _> = keys
        .iter()
        .filter_map(|&key| args.get(key).map(|value| (key, value)))
        .collect();
    json!(input).to_string()
}

fn page_key(name: &str, fingerprint: &str, input: &str) -> String {
    stable_id(&[name.as_bytes(), fingerprint.as_bytes(), input.as_bytes()])
}
