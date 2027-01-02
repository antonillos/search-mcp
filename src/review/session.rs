use super::{
    Cache, Review, Selection, current_content, paginate, payload_bytes, proofs, stable_id,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, VecDeque, hash_map::RandomState};
use std::hash::BuildHasher;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub(super) const NAMES: [&str; 4] = [
    "review_start",
    "review_next",
    "review_record",
    "review_finish",
];

pub(super) fn tools(schema: &Value) -> Vec<Value> {
    let mut fields = schema.clone();
    super::packet::configure(&mut fields);
    fields["compact"] = json!({"type":"boolean","default":false});
    super::reconciliation::configure(&mut fields);
    fields["session_id"] = json!({"type":"string"});
    fields["previous_session_id"] = fields["session_id"].clone();
    fields["provenance"] = json!({"enum":["blind_full","assisted","delta"]});
    fields["scope"] = json!({"const":"branch"});
    let tool = |name: &str, description: &str, required: &[&str], optional: &[&str]| {
        let properties: BTreeMap<_, _> = required
            .iter()
            .chain(optional)
            .map(|&key| (key, &fields[key]))
            .collect();
        json!({"name":name, "description":description, "inputSchema":{
            "type":"object","properties":properties,"required":required,"additionalProperties":false
        }})
    };
    vec![
        tool(
            NAMES[0],
            "Pin a branch review and build a process-local priority queue.",
            &[
                "directory",
                "scope",
                "depth",
                "manifest",
                "verified_file_count",
                "review_mode",
                "provenance",
            ],
            &["previous_session_id"],
        ),
        tool(
            NAMES[1],
            "Get the next unresolved source checks and evidence templates.",
            &["directory", "session_id"],
            &["compact"],
        ),
        tool(
            NAMES[2],
            "Validate and atomically record scenario or hypothesis evidence.",
            &["directory", "session_id"],
            &["examined", "hypotheses", "checks"],
        ),
        tool(
            NAMES[3],
            "Recheck the scan and return a compact verdict with remaining gaps.",
            &["directory", "session_id", "independent_review"],
            &["cursor", "report"],
        ),
    ]
}

struct Session {
    root: PathBuf,
    request: Value,
    review: Review,
    proofs: Value,
    provenance: String,
    evidence: Value,
    hints: BTreeMap<String, Value>,
    revision: usize,
    started: std::time::Instant,
    calls: usize,
    response_bytes: usize,
    first_packet: Option<Value>,
    first_finding: Option<Value>,
}

type Sessions = VecDeque<(String, Arc<Mutex<Session>>)>;
static SESSIONS: Mutex<Sessions> = Mutex::new(VecDeque::new());

fn lookup(id: &Value) -> Result<Arc<Mutex<Session>>, String> {
    SESSIONS
        .lock()
        .map_err(|_| "session registry unavailable")?
        .iter()
        .find(|(key, _)| Some(key.as_str()) == id.as_str())
        .map(|(_, session)| Arc::clone(session))
        .ok_or_else(|| "unknown or expired session_id; call review_start".into())
}

fn start(cache: &Cache, root: PathBuf, args: &Value, limit: usize) -> Result<Value, String> {
    let started = std::time::Instant::now();
    let request = json!({"scope":args["scope"],"depth":args["depth"],"manifest":args["manifest"]});
    let selection = Selection::parse("review_inventory", &request)?;
    if !selection.manifest_pinned
        || !selection.complete
        || args["verified_file_count"] != request["manifest"]["file_count"]
    {
        return Err("complete pinned branch and matching verified_file_count required".into());
    }
    let provenance = match (args["provenance"].as_str(), args["review_mode"].as_str()) {
        (Some("blind_full"), Some("independent")) if args.get("previous_session_id").is_none() => "blind_full",
        (Some(p @ ("assisted" | "delta")), Some("assisted" | "reused")) => p,
        _ => return Err("independent requires fresh blind_full; delta and assisted require assisted or reused mode".into()),
    };
    let review = Review::scan(cache, &root, &selection)?;
    let Some(fp) = review.fingerprint.as_deref() else {
        return Ok(json!({"status":"INCOMPLETE","gaps":review.gaps}));
    };
    let mut hints = BTreeMap::new();
    let mut invalidated = 0;
    if let Some(previous) = args.get("previous_session_id") {
        let previous = lookup(previous)?;
        let old = previous
            .lock()
            .map_err(|_| "previous session unavailable")?;
        if old.root != root || old.request["manifest"]["base"] != request["manifest"]["base"] {
            return Err("previous session must match checkout and base".into());
        }
        let unchanged: BTreeSet<_> = review
            .files
            .iter()
            .filter(|file| old.review.files.contains(file))
            .filter_map(|file| file["path"].as_str())
            .collect();
        for row in old.evidence["examined"].as_array().unwrap() {
            let id = row["id"].as_str().unwrap();
            let current = review.scenarios.get(id);
            if let Some(scenario) = current
                && current == old.review.scenarios.get(id)
                && [
                    scenario.get("downstream"),
                    row["evidence"].get("corroboration"),
                ]
                .into_iter()
                .flatten()
                .all(|loc| loc["path"].as_str().is_some_and(|p| unchanged.contains(p)))
            {
                hints.insert(id.to_owned(), row.clone());
            } else {
                invalidated += 1;
            }
        }
        invalidated += old.evidence["hypotheses"].as_array().unwrap().len();
    }
    let proofs = proofs::mechanical(&review);
    let id = format!("{:016x}", RandomState::new().hash_one(fp));
    let reply = json!({"session_id":id,"fingerprint":fp,"provenance":provenance,
        "files":review.files.len(),"risks":review.evidence.len(),"expected":review.scenarios.len(),
        "mechanical":proofs,"invalidated":invalidated,"hints":hints.len(),"examined":0});
    if payload_bytes(&reply) > limit {
        return Err("review_start exceeds response budget; increase max-response-bytes".into());
    }
    let evidence = json!({"fingerprint":fp, "examined":[], "hypotheses":[],
        "verified_file_count":args["verified_file_count"],"review_mode":args["review_mode"]});
    let session = Session {
        root,
        request,
        review,
        proofs,
        provenance: provenance.into(),
        evidence,
        hints,
        revision: 0,
        started,
        calls: 1,
        response_bytes: payload_bytes(&reply),
        first_packet: None,
        first_finding: None,
    };
    let mut sessions = SESSIONS
        .lock()
        .map_err(|_| "session registry unavailable")?;
    if sessions.len() == 4 {
        sessions.pop_front();
    }
    sessions.push_back((id, Arc::new(Mutex::new(session))));
    Ok(reply)
}

impl Session {
    fn verify(&self, root: &Path) -> Result<(), String> {
        if self.root != root {
            return Err("wrong review checkout".into());
        }
        for file in &self.review.files {
            let path = file["path"].as_str().unwrap();
            let content = current_content(root, path, super::MAX_FILE_BYTES)?;
            if file["content_id"] != stable_id(&[path.as_bytes(), content.as_bytes()]) {
                return Err("stale review; call review_start with updated manifest".into());
            }
        }
        Ok(())
    }

    fn next(&self, session_id: &str, compact: bool, limit: usize) -> Result<Value, String> {
        let rows = self.evidence["examined"].as_array().unwrap();
        let recorded: BTreeMap<_, _> = rows
            .iter()
            .map(|row| (row["id"].as_str().unwrap(), row))
            .collect();
        let risks: BTreeMap<_, _> = self
            .review
            .evidence
            .iter()
            .map(|r| (r["id"].as_str().unwrap(), r))
            .collect();
        let mut pending = Vec::new();
        for (id, scenario) in &self.review.scenarios {
            let previous = recorded.get(id.as_str()).copied();
            if previous.is_some_and(|row| {
                row["evidence"]["disposition"] != "inconclusive"
                    && row["evidence"]["variants_complete"] == true
            }) {
                continue;
            }
            let risk = scenario["evidence_id"]
                .as_str()
                .and_then(|key| risks.get(key).copied());
            let group = risk
                .and_then(|r| r["flow_group"].as_str().or_else(|| r["id"].as_str()))
                .unwrap_or(id);
            pending.push((
                previous.is_some(),
                proofs::priority(scenario),
                self.hints.contains_key(id),
                group,
                scenario["evidence_id"].as_str(),
                id,
            ));
        }
        pending.sort_unstable();
        let mut reply = json!({"remaining":pending.len(),"examined":recorded.len(),"items":[]});
        for (retry, priority, _, group, _, id) in
            pending.into_iter().take(if compact { 64 } else { 24 })
        {
            let s = &self.review.scenarios[id];
            let mut template = json!({"id":id,"evidence":{
                "source":{"path":s["path"],"line":s["line"]},
                "observation":"","input":"","expected":"","observed":"","rationale":"",
                "disposition":"inconclusive","variants_complete":false
            }});
            if let Some(location) = s.get("downstream") {
                template["evidence"]["corroboration"] = location.clone();
            }
            let rule = s["evidence_id"]
                .as_str()
                .and_then(|key| risks.get(key))
                .map(|r| &r["rule"]);
            let mut item = json!({"priority":priority,"group":group,"scenario":s,"rule":rule,
                "guidance":proofs::guidance(s),"template":template});
            if retry {
                item["retry"] = json!(true);
                item["template"] = recorded[id.as_str()].clone();
            }
            if let Some(hint) = self.hints.get(id) {
                item["unverified_previous"] = hint.clone();
            }
            super::packet::decorate(&self.review, session_id, &mut item);
            if compact {
                let obj = item.as_object_mut().unwrap();
                obj.remove("template");
                obj.remove("group");
                let scenario = obj.get_mut("scenario").unwrap().as_object_mut().unwrap();
                scenario.remove("id");
                scenario.remove("evidence_id");
                if priority >= 4 && s["name"] != "manual_file_review" {
                    obj.remove("guidance");
                }
            }
            reply["items"].as_array_mut().unwrap().push(item);
            if payload_bytes(&reply) > limit {
                reply["items"].as_array_mut().unwrap().pop();
                if reply["items"] == json!([]) {
                    return Err("review packet exceeds response budget".into());
                }
                break;
            }
        }
        Ok(reply)
    }

    fn record(&mut self, args: &Value, limit: usize) -> Result<Value, String> {
        let mut expanded;
        let args = if let Some(checks) = args.get("checks") {
            if args.get("examined").is_some() {
                return Err("supply checks or examined, not both".into());
            }
            let rows =
                super::packet::expand(&self.review, args["session_id"].as_str().unwrap(), checks)?;
            expanded = args.clone();
            expanded["examined"] = json!(rows);
            &expanded
        } else {
            args
        };
        let mut candidate = self.evidence.clone();
        let mut submitted = 0;
        for key in ["examined", "hypotheses"] {
            let Some(batch) = args.get(key) else { continue };
            let batch = batch.as_array().ok_or("expected an evidence array")?;
            let mut ids = BTreeSet::new();
            let rows = candidate[key].as_array_mut().unwrap();
            let mut positions: BTreeMap<_, _> = rows
                .iter()
                .enumerate()
                .map(|(i, row)| (row["id"].as_str().unwrap().to_owned(), i))
                .collect();
            for (index, row) in batch.iter().enumerate() {
                let id = row["id"].as_str().unwrap_or("");
                let reason = if id.is_empty() || !ids.insert(id) {
                    Some("missing_or_duplicate_id")
                } else if key == "examined" && !self.review.scenarios.contains_key(id) {
                    Some("unknown_scenario_use_template_id")
                } else if key == "hypotheses"
                    && (id.len() > 64
                        || !id
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
                        || row.as_object().is_none_or(|r| r.len() != 2)
                        || self.review.hypothesis_proof(id, &row["evidence"]).is_none())
                {
                    Some("invalid_hypothesis_id_or_evidence")
                } else {
                    None
                };
                if let Some(reason) = reason {
                    return Ok(json!({"accepted":false,"field":key,"index":index,"reason":reason}));
                }
                if let Some(&i) = positions.get(id) {
                    let previous = &rows[i];
                    let mut completed = previous.clone();
                    completed["evidence"]["variants_complete"] = json!(true);
                    if previous["evidence"]["disposition"] == "finding"
                        && previous != row
                        && (previous["evidence"]["variants_complete"] != false || completed != *row)
                    {
                        return Ok(
                            json!({"accepted":false,"field":key,"index":index,"reason":"preserve_finding"}),
                        );
                    }
                    rows[i] = row.clone();
                } else {
                    positions.insert(id.to_owned(), rows.len());
                    rows.push(row.clone());
                }
            }
            submitted += batch.len();
        }
        let hypotheses = candidate["hypotheses"].as_array().unwrap().len();
        if submitted == 0 || hypotheses > 128 || candidate.to_string().len() > 8 * 1024 * 1024 {
            return Err("empty batch or session evidence budget exceeded".into());
        }
        let selection = Selection::parse("review_inventory", &self.request)?;
        let coverage = self.review.coverage(&candidate, &selection)?;
        if coverage["invalid"] != 0 {
            let errors: Vec<_> = coverage["gaps"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|gap| {
                    gap["id"].is_string()
                        && !matches!(
                            gap["reason"].as_str(),
                            Some(
                                "missing_scenario_evidence"
                                    | "unresolved_variants"
                                    | "inconclusive_scenario"
                            )
                        )
                })
                .take(8)
                .map(|gap| json!({"id":gap["id"],"reason":gap["reason"],
                    "ref":super::packet::reference(args["session_id"].as_str().unwrap(),gap["id"].as_str().unwrap())}))
                .collect();
            return Ok(json!({"accepted":false,"invalid":coverage["invalid"],"errors":errors}));
        }
        let reply = json!({"accepted":true,"examined":coverage["examined"],"remaining":coverage["missing"],
            "unproven":coverage["unproven"],"findings":coverage["findings"],"hypotheses":hypotheses});
        if payload_bytes(&reply) > limit {
            return Err("record response exceeds budget".into());
        }
        self.evidence = candidate;
        self.revision += 1;
        Ok(reply)
    }

    fn finish(&self, cache: &Cache, args: &Value, bytes: usize) -> Result<Value, String> {
        let selection = Selection::parse("review_inventory", &self.request)?;
        let current = Review::scan(cache, &self.root, &selection)?;
        if current.fingerprint != self.review.fingerprint {
            return Err("stale review; call review_start with updated manifest".into());
        }
        let mut input = self.evidence.clone();
        input["independent_review"] = match args["independent_review"].as_str() {
            Some("passed") if self.provenance != "blind_full" => json!("pending"),
            Some("passed" | "pending" | "failed") => args["independent_review"].clone(),
            _ => return Err("independent_review must be passed, pending or failed".into()),
        };
        let allow_empty_hypotheses = self.provenance == "blind_full"
            && self.proofs["complete"] == true
            && args["report"]["hypotheses"] == json!([]);
        let mut report = current.verdict(&input, &selection, None, allow_empty_hypotheses)?;
        super::reconciliation::compare(args, &input, &mut report)?;
        if args.get("cursor").is_none() {
            report["metrics"] = json!({"calls_through_finish_request":self.calls,
                "prior_response_bytes":self.response_bytes,"first_packet":self.first_packet,
                "first_recorded_finding":self.first_finding});
        }
        report["provenance"] = json!(self.provenance);
        report["mechanical_complete"] = self.proofs["complete"].clone();
        if self.proofs["complete"] != true {
            report["complete"] = json!(false);
            if report["status"] != "FINDINGS" {
                report["status"] = json!("INCOMPLETE");
            }
        }
        // Unexamined rows are addressable through next. Keep findings and exceptional gaps.
        report.as_object_mut().unwrap().remove("priority_groups");
        report["evidence_links"]
            .as_array_mut()
            .unwrap()
            .retain(|row| row["disposition"] == "finding");
        report["gaps"]
            .as_array_mut()
            .unwrap()
            .retain(|gap| gap["reason"] != "missing_scenario_evidence");
        let key = stable_id(&[
            args["session_id"].as_str().unwrap().as_bytes(),
            &self.revision.to_be_bytes(),
            args["report"].to_string().as_bytes(),
            input["independent_review"].as_str().unwrap().as_bytes(),
        ]);
        let cursor = args
            .get("cursor")
            .map(|v| v.as_str().ok_or("invalid cursor"))
            .transpose()?;
        paginate(report, cursor, &key, bytes, true)
    }
}

pub(super) fn call(cache: &Cache, name: &str, args: &Value, bytes: usize) -> Result<Value, String> {
    let root = cache.directory(args)?;
    let limit = bytes.saturating_sub(128);
    let allowed: &[&str] = match name {
        "review_start" => &[
            "scope",
            "depth",
            "manifest",
            "verified_file_count",
            "review_mode",
            "provenance",
            "previous_session_id",
        ],
        "review_record" => &["session_id", "examined", "hypotheses", "checks"],
        "review_finish" => &["session_id", "independent_review", "cursor", "report"],
        _ => &["session_id", "compact"],
    };
    if args
        .as_object()
        .ok_or("expected object")?
        .keys()
        .any(|k| k != "directory" && !allowed.contains(&k.as_str()))
    {
        return Err("unknown review session argument".into());
    }
    if name == "review_start" {
        return start(cache, root, args, limit);
    }
    let handle = lookup(&args["session_id"])?;
    let mut session = handle.lock().map_err(|_| "review session unavailable")?;
    session.verify(&root)?;
    session.calls += 1;
    let reply = match name {
        "review_next" => session.next(
            args["session_id"].as_str().unwrap(),
            args.get("compact")
                .map(|v| v.as_bool().ok_or("compact must be boolean"))
                .transpose()?
                .unwrap_or(false),
            limit,
        ),
        "review_record" => session.record(args, limit),
        "review_finish" => session.finish(cache, args, bytes),
        _ => Err("unknown review session operation".into()),
    }?;
    session.response_bytes += payload_bytes(&reply);
    let point = json!({"call":session.calls,"elapsed_ms":session.started.elapsed().as_millis(),
        "response_bytes":session.response_bytes});
    if name == "review_next"
        && session.first_packet.is_none()
        && reply["items"]
            .as_array()
            .is_some_and(|items| !items.is_empty())
    {
        session.first_packet = Some(point.clone());
    }
    if name == "review_record"
        && reply["accepted"] == true
        && session.first_finding.is_none()
        && ["examined", "hypotheses"].iter().any(|&key| {
            session.evidence[key]
                .as_array()
                .into_iter()
                .flatten()
                .any(|row| row["evidence"]["disposition"] == "finding")
        })
    {
        session.first_finding = Some(point);
    }
    Ok(reply)
}
