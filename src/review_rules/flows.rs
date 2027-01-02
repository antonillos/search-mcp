//! Bounded Java flow candidates. Names and local ordering guide manual review.
use super::code_lines_with_fields;

pub(crate) type FlowMatch = (String, usize, &'static str, String, usize);

struct Method<'a> {
    path: &'a str,
    name: &'a str,
    header: &'a str,
    code: &'a str,
    body: String,
    offsets: Vec<usize>,
    line: usize,
}

impl Method<'_> {
    fn at(&self, pattern: &str) -> Option<usize> {
        let offset = self.body.find(pattern)?;
        Some(self.line + self.offsets.partition_point(|&end| end <= offset))
    }

    fn calls(&self, name: &str) -> bool {
        self.body.contains(&format!("{name}(")) || self.body.contains(&format!("::{name}"))
    }

    fn link(&self, line: usize, rule: &'static str, other: &Self, other_line: usize) -> FlowMatch {
        (self.path.into(), line, rule, other.path.into(), other_line)
    }
}

fn ident(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '$')
}

fn methods<'a>(path: &'a str, source: &'a str, code: &'a str) -> Vec<Method<'a>> {
    let mut result = Vec::new();
    let mut stack = Vec::new();
    let mut parens = Vec::new();
    let mut previous = None;
    let mut last_closed = None;
    let mut line = 1;
    for (index, c) in code.char_indices() {
        match c {
            '(' => parens.push(index),
            ')' => last_closed = parens.pop(),
            '{' => {
                let signature = previous
                    .filter(|&prev| prev == ')')
                    .and(last_closed)
                    .and_then(|open| {
                        let prefix = code[..open].trim_end();
                        let name = prefix.rsplit(|c| !ident(c)).next()?;
                        let name_start = prefix.len() - name.len();
                        let valid = !name.is_empty()
                            && !matches!(
                                name,
                                "if" | "for"
                                    | "while"
                                    | "switch"
                                    | "catch"
                                    | "synchronized"
                                    | "try"
                            )
                            && !prefix[..name_start].ends_with('.');
                        valid.then_some((name, open))
                    });
                stack.push((index, line, signature));
            }
            '}' => {
                if let Some((start, line, Some((name, open)))) = stack.pop() {
                    let mut body = String::new();
                    let mut offsets = Vec::new();
                    for c in code[start + 1..index].chars() {
                        if c == '\n' {
                            offsets.push(body.len());
                        } else if !c.is_whitespace() {
                            body.push(c);
                        }
                    }
                    // Store the compacted representation only for method bodies.
                    result.push(Method {
                        path,
                        name,
                        header: &code[open..start],
                        code: &code[start + 1..index],
                        body,
                        offsets,
                        line,
                    });
                }
            }
            '\n' => line += 1,
            _ => {}
        }
        if !c.is_whitespace() {
            previous = Some(c);
        }
    }
    // Raw source and masked code use the same lines; reported locations refer to source.
    debug_assert_eq!(source.lines().count(), code.lines().count());
    result
}

fn narrowing(body: &str) -> Option<&'static str> {
    [".intValue()", ".longValue()"]
        .into_iter()
        .find(|needle| body.contains(needle))
}

fn first_wins(body: &str) -> bool {
    let Some((_, tail)) = body.split_once("toMap(") else {
        return body.contains(".putIfAbsent(");
    };
    tail.match_indices(")->").any(|(arrow, _)| {
        let Some((_, params)) = tail[..arrow].rsplit_once('(') else {
            return false;
        };
        let Some((first, second)) = params.split_once(',') else {
            return false;
        };
        let returned = tail[arrow + 3..]
            .split(|c: char| !ident(c))
            .next()
            .unwrap_or_default();
        !first.is_empty() && second.chars().all(ident) && returned == first
    })
}

// Whitespace is compacted; retain the identifier of common local declarations.
fn assignment_name(left: &str) -> &str {
    let last = left.rsplit(|c| !ident(c)).next().unwrap_or_default();
    [
        "finalvar",
        "finalDocument",
        "finalQuery",
        "var",
        "Document",
        "Query",
    ]
    .iter()
    .find_map(|prefix| last.strip_prefix(prefix))
    .unwrap_or(last)
}

fn unbounded_query(body: &str) -> Option<String> {
    let (_, after) = body.split_once("=newQuery();")?;
    let before = &body[..body.len() - after.len() - "=newQuery();".len()];
    let name = assignment_name(before);
    let used = [".stream(", ".find("]
        .iter()
        .any(|op| body.contains(&format!("{op}{name},")));
    let bounded = [".limit(", ".addCriteria(", ".withHint("]
        .iter()
        .any(|op| body.contains(&format!("{name}{op}")));
    (used && !bounded).then(|| format!("{name}=newQuery();"))
}

fn inside_batch_loop(body: &str, callee: &str) -> bool {
    let call = format!("{callee}(");
    // Compact Java: a loop header may contain nested calls or span several lines.
    ["for(", "while(", ".forEach("].iter().any(|op| {
        body.match_indices(op).any(|(start, _)| {
            let tail = &body[start + op.len()..];
            let mut depth = 1;
            for (offset, c) in tail.char_indices() {
                match c {
                    '(' | '{' => depth += 1,
                    ')' | '}' => depth -= 1,
                    _ => {}
                }
                if depth == 0 {
                    let after = &tail[offset + 1..];
                    if let Some(block) = after.strip_prefix('{') {
                        let end = block.split('}').next().unwrap_or_default();
                        return end.contains(&call);
                    }
                    return (op == &".forEach(" && tail[..offset].contains(&call))
                        || after
                            .split(';')
                            .next()
                            .is_some_and(|statement| statement.contains(&call));
                }
            }
            false
        })
    })
}

fn reference_lookup(body: &str) -> bool {
    body.contains(".get(keyOf(") || body.contains(".get(referenceKey(")
}

fn validates_lookup_result(body: &str) -> bool {
    let Some((assignment, rest)) = body
        .split_once(".get(keyOf(")
        .or_else(|| body.split_once(".get(referenceKey("))
    else {
        return false;
    };
    let Some((left, _)) = assignment.rsplit_once('=') else {
        return false;
    };
    let receiver = assignment_name(left);
    let Some((_, after_lookup)) = rest.split_once(';') else {
        return false;
    };
    let read = format!("{receiver}.get(");
    !receiver.is_empty()
        && ["integer(", "exactVersion("].iter().any(|parser| {
            let Some((before, args)) = after_lookup.split_once(&format!("{parser}{read}")) else {
                return false;
            };
            let field = args.split(')').next().unwrap_or_default();
            field.to_ascii_lowercase().contains("version")
                && before
                    .rsplit(';')
                    .next()
                    .is_some_and(|statement| statement.contains("require("))
        })
}

fn rejects_invalid_number(method: &Method<'_>, all: &[Method<'_>]) -> bool {
    let exact = method.body.contains(".intValueExact()")
        || all.iter().any(|helper| {
            helper.path == method.path
                && helper.body.contains(".intValueExact()")
                && method.calls(helper.name)
        });
    let pre_lookup = method.body.split(".get(keyOf(").next().unwrap_or_default();
    exact && pre_lookup.contains("!=null") && pre_lookup.contains("require(")
}

fn same_area(left: &str, right: &str) -> bool {
    if left == right {
        return true;
    }
    let packages = |path: &str| path.rsplit_once('/').map(|(dir, _)| dir.to_owned());
    match (packages(left), packages(right)) {
        (Some(left), Some(right)) => {
            let parent = |dir: &str| dir.rsplit_once('/').map(|(prefix, _)| prefix.to_owned());
            left == right || parent(&left) == parent(&right)
        }
        (None, None) => true,
        _ => false,
    }
}

fn document_parameter(header: &str, receiver: &str) -> bool {
    header
        .trim_start_matches('(')
        .trim_end()
        .trim_end_matches(')')
        .trim_end()
        .split(',')
        .any(|parameter| {
            let mut words = parameter.split_whitespace().rev();
            words.next() == Some(receiver)
                && matches!(words.next(), Some("Document" | "org.bson.Document"))
        })
}

fn document_local(before: &str, receiver: &str) -> bool {
    before.rsplit(';').skip(1).find_map(|statement| {
        let (declaration, initializer) = statement.split_once('=')?;
        let mut words = declaration.split_whitespace().rev();
        if words.next() != Some(receiver) {
            return None;
        }
        let kind = words.next()?;
        let compact: String = initializer.chars().filter(|c| !c.is_whitespace()).collect();
        let fresh =
            compact.starts_with("newDocument(") || compact.starts_with("neworg.bson.Document(");
        match kind {
            "Document" | "org.bson.Document" => Some(!fresh),
            "var" if fresh => Some(false),
            _ => None,
        }
    }) == Some(true)
}

fn guarded_typed_read(before: &str, raw: &str, kind: &str) -> bool {
    let boundary = before.rfind([';', '{', '}']).map_or(0, |index| index + 1);
    let prefix = &before[..boundary];
    let statement = &before[boundary..];
    if statement.contains('(') {
        return false;
    }
    for keyword in ["instanceof", "instanceoffinal"] {
        let condition = format!("{raw}{keyword}{kind}");
        // Recognize an adjacent precondition, not an arbitrary earlier type test.
        if [
            "require",
            "checkArgument",
            "checkState",
            "Preconditions.checkArgument",
            "Preconditions.checkState",
        ]
        .iter()
        .any(|name| {
            prefix
                .strip_suffix(&format!("{name}({condition});"))
                .is_some_and(|scope| scope.is_empty() || scope.ends_with([';', '{', '}']))
        }) || ["if", "elseif"]
            .iter()
            .any(|name| prefix.ends_with(&format!("{name}({condition}){{")))
        {
            return true;
        }
        let negative = format!("if(!({condition}))");
        if let Some((scope, exit)) = prefix.rsplit_once(&negative)
            && (scope.is_empty() || scope.ends_with([';', '{']))
        {
            let exit = exit
                .strip_prefix('{')
                .and_then(|block| block.strip_suffix('}'))
                .unwrap_or(exit);
            if !exit.contains(['{', '}'])
                && exit
                    .strip_suffix(';')
                    .is_some_and(|statement| !statement.contains(';'))
                && (exit == "return;" || exit.starts_with("thrownew"))
            {
                return true;
            }
        }
    }
    false
}

fn typed_bson_reads<'a>(method: &'a Method<'_>) -> impl Iterator<Item = usize> + 'a {
    [
        ("getString", "String"),
        ("getBoolean", "Boolean"),
        ("getInteger", "Integer"),
        ("getLong", "Long"),
        ("getDouble", "Double"),
        ("getList", "List"),
    ]
    .into_iter()
    .flat_map(move |(getter, kind)| {
        method
            .code
            .match_indices(getter)
            .filter_map(move |(offset, _)| {
                let before = method.code[..offset]
                    .trim_end()
                    .strip_suffix('.')?
                    .trim_end();
                let receiver = before.rsplit(|c| !ident(c)).next()?;
                let qualifier = before[..before.len() - receiver.len()].trim_end();
                if receiver.is_empty()
                    || qualifier.ends_with('.')
                    || !(document_parameter(method.header, receiver)
                        || document_local(before, receiver))
                {
                    return None;
                }
                let args = method.code[offset + getter.len()..]
                    .trim_start()
                    .strip_prefix('(')?;
                let key = args.split([',', ')']).next()?.trim();
                // The outer List shape alone does not guard getList's element casts.
                if kind != "List" && !key.is_empty() && key.chars().all(ident) {
                    let compact: String = before.chars().filter(|c| !c.is_whitespace()).collect();
                    if guarded_typed_read(&compact, &format!("{receiver}.get({key})"), kind) {
                        return None;
                    }
                }
                Some(
                    method.line
                        + method.code[..offset]
                            .bytes()
                            .filter(|&b| b == b'\n')
                            .count(),
                )
            })
    })
}

pub(crate) fn compare(inputs: &[(&str, &str)], limit: usize) -> (Vec<FlowMatch>, bool) {
    compare_with_budget(inputs, limit, 1_000_000)
}

fn compare_with_budget(
    inputs: &[(&str, &str)],
    limit: usize,
    mut drift_checks: usize,
) -> (Vec<FlowMatch>, bool) {
    let sources: Vec<_> = inputs
        .iter()
        .map(|(path, source)| (*path, *source, code_lines_with_fields(source).join("\n")))
        .collect();
    let all: Vec<_> = sources
        .iter()
        .flat_map(|(path, source, code)| methods(path, source, code))
        .collect();
    let mut out = Vec::new();
    let mut truncated = false;
    'scan: for method in &all {
        let body = &method.body;
        // A lossy stored-row key and a first-wins collector can select an invalid
        // row even when the independently validated reference is well formed.
        if let Some(cast) = narrowing(body).filter(|_| body.contains("returnkeyOf(")) {
            for index in all.iter().filter(|index| {
                index.path == method.path && index.calls(method.name) && first_wins(&index.body)
            }) {
                let consumers = || {
                    all.iter().filter(|read| {
                        same_area(read.path, index.path) && reference_lookup(&read.body)
                    })
                };
                if consumers().next().is_none()
                    && let Some(line) = index.at("toMap(").or_else(|| index.at(".putIfAbsent("))
                {
                    out.push(method.link(
                        method.at(cast).unwrap_or(method.line),
                        "lossy-stored-key-first-wins",
                        index,
                        line,
                    ));
                }
                for read in consumers().filter(|read| !validates_lookup_result(&read.body)) {
                    let line = read
                        .at(".get(keyOf(")
                        .or_else(|| read.at(".get(referenceKey("))
                        .unwrap_or(read.line);
                    let source = method.at(cast).unwrap_or(method.line);
                    out.push(method.link(source, "lossy-stored-key-first-wins", read, line));
                    if rejects_invalid_number(read, &all) {
                        out.push(method.link(
                            source,
                            "strict-reference-lossy-stored-key",
                            read,
                            line,
                        ));
                    }
                }
            }
        }
        if let Some(line) = method.at("!referenced.contains(") {
            for helper in all
                .iter()
                .filter(|helper| helper.path == method.path && method.calls(helper.name))
            {
                if let Some(cast) = narrowing(&helper.body) {
                    out.push(method.link(
                        line,
                        "orphan-key-narrowing",
                        helper,
                        helper.at(cast).unwrap_or(helper.line),
                    ));
                }
            }
        }
        if let Some(query) = unbounded_query(body) {
            for caller in all.iter().filter(|caller| {
                same_area(caller.path, method.path) && inside_batch_loop(&caller.body, method.name)
            }) {
                let call = format!("{}(", method.name);
                out.push(caller.link(
                    caller.at(&call).unwrap_or(caller.line),
                    "global-scan-per-batch",
                    method,
                    method.at(&query).unwrap_or(method.line),
                ));
            }
        }
        // An existence query can still scan every row in the execution when there
        // is no drift. A bounded claim query later in the tick does not bound it.
        if body.contains(".exists(newQuery(")
            && body.contains("Criteria.where(")
            && ["EXECUTION_ID", "executionId", "_executionId_"]
                .iter()
                .any(|key| body.contains(&format!("{key}).is(")))
            && body.matches(".ne(").count() >= 2
            && !body.contains(".limit(")
            && !body.contains("BATCH_ID).is(")
        {
            for batch in &all {
                let Some(remaining) = drift_checks.checked_sub(1) else {
                    truncated = true;
                    break 'scan;
                };
                drift_checks = remaining;
                if !same_area(batch.path, method.path) || !batch.body.contains(".findClaimable(") {
                    continue;
                }
                let mut linked = batch.calls(method.name);
                if !linked {
                    for guard in &all {
                        let Some(remaining) = drift_checks.checked_sub(1) else {
                            truncated = true;
                            break 'scan;
                        };
                        drift_checks = remaining;
                        if guard.path == batch.path
                            && batch.calls(guard.name)
                            && guard.calls(method.name)
                        {
                            linked = true;
                            break;
                        }
                    }
                }
                if linked {
                    let line = batch.at(".findClaimable(").unwrap_or(batch.line);
                    out.push(batch.link(
                        line,
                        "global-scan-per-batch",
                        method,
                        method.at(".exists(newQuery(").unwrap_or(method.line),
                    ));
                    if out.len() >= limit {
                        truncated = true;
                        break 'scan;
                    }
                }
            }
        }
        if let Some(line) = method
            .at(".exists(false)")
            .filter(|_| body.contains(".expectedVersion()==null"))
        {
            for read in all.iter().filter(|read| {
                same_area(read.path, method.path)
                    && (read.body.contains(".patch(")
                        || read.body.contains("newMigrationEvaluation("))
            }) {
                if let Some(source) = read.at("longValue(") {
                    out.push(method.link(line, "null-version-missing-cas", read, source));
                }
            }
            // The writer is still actionable when only its file is in scope.
            if !out.iter().any(|(path, hit, rule, _, _)| {
                path == method.path && *hit == line && *rule == "null-version-missing-cas"
            }) {
                out.push(method.link(
                    line,
                    "null-version-missing-cas",
                    method,
                    method.at(".expectedVersion()==null").unwrap_or(method.line),
                ));
            }
        }
        if body.contains(".releaseAttempt(")
            && body.contains(",true)")
            && body.contains(".isActiveAttemptAbsent(")
        {
            for recovery in all.iter().filter(|recovery| {
                same_area(recovery.path, method.path)
                    && recovery.body.contains("Boolean.TRUE.equals(")
                    && recovery.body.contains(".getBoolean(")
                    && recovery.body.contains("&&")
                    && recovery.calls("releaseAttempt")
            }) {
                out.push(method.link(
                    method.at(".releaseAttempt(").unwrap_or(method.line),
                    "unconfirmed-rollback-cleanup",
                    recovery,
                    recovery.at(".getBoolean(").unwrap_or(recovery.line),
                ));
            }
        }
        if let (Some(prepare), Some(transaction)) = (
            body.find("=preparation.get()"),
            body.find(".execute(status->"),
        ) && prepare < transaction
            && method.header.contains("Supplier")
        {
            for caller in all.iter().filter(|caller| {
                same_area(caller.path, method.path) && caller.calls("executePrepared")
            }) {
                for (offset, _) in caller.body.match_indices("executePrepared(") {
                    let Some((_, supplier)) = caller.body[offset..].split_once("()->{") else {
                        continue;
                    };
                    let Some((before_callback, _)) = supplier.split_once("return") else {
                        continue;
                    };
                    if before_callback.contains(".reserve") || before_callback.contains(".allocate")
                    {
                        let site = caller.at(before_callback).unwrap_or(caller.line);
                        out.push(method.link(
                            method.at("=preparation.get()").unwrap_or(method.line),
                            "preparation-before-transaction",
                            caller,
                            site,
                        ));
                    }
                    for reserve in all.iter().filter(|reserve| {
                        reserve.path == caller.path
                            && before_callback.contains(&format!("{}(", reserve.name))
                    }) {
                        let Some(site) = reserve.at(".reserve").or_else(|| reserve.at(".allocate"))
                        else {
                            continue;
                        };
                        out.push(method.link(
                            method.at("=preparation.get()").unwrap_or(method.line),
                            "preparation-before-transaction",
                            reserve,
                            site,
                        ));
                    }
                }
            }
        }
        for line in typed_bson_reads(method) {
            out.push(method.link(line, "typed-bson-before-validation", method, method.line));
        }
        if out.len() >= limit {
            truncated = true;
            break;
        }
    }
    out.sort_unstable();
    out.dedup();
    out.truncate(limit);
    (out, truncated)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn has(inputs: &[(&str, &str)], rule: &str) -> bool {
        compare(inputs, 100).0.iter().any(|hit| hit.2 == rule)
    }

    #[test]
    fn stored_row_and_reference_are_independent_numeric_controls() {
        let loader = r#"
          class Loader {
            Map<Key, Document> index() {
              return rows.stream().collect(Collectors.toMap(
                Loader::rawKeyOf, Function.identity(), (first, duplicate) -> first));
            }
            Key rawKeyOf(Document row) {
              return keyOf(row.get(ID),
                ((Number) row.get(VERSION)).intValue());
            }
          }
        "#;
        let reader = r#"
          class Reader {
            void run(Document reference) {
              final var version = integer(reference.get(VERSION));
              require(version != null);
              final var result = rows.get(
                keyOf(reference.get(ID), version));
              require(result != null);
            }
            Integer integer(Number version) {
              return new BigDecimal(version.toString()).intValueExact();
            }
          }
        "#;
        let inputs = [
            ("worker/Loader.java", loader),
            ("phase/Reader.java", reader),
        ];
        let links = compare(&inputs, 100).0;
        for id in [
            "lossy-stored-key-first-wins",
            "strict-reference-lossy-stored-key",
        ] {
            assert!(
                links.contains(&(
                    "worker/Loader.java".into(),
                    9,
                    id,
                    "phase/Reader.java".into(),
                    6
                )),
                "{links:?}"
            );
        }
        let revalidated = reader.replace(
            "require(result != null);",
            "require(result != null && version.equals(integer(result.get(VERSION))));",
        );
        for rule in [
            "lossy-stored-key-first-wins",
            "strict-reference-lossy-stored-key",
        ] {
            assert!(!has(
                &[(inputs[0].0, loader), (inputs[1].0, &revalidated)],
                rule
            ));
        }
        let exact_loader = loader.replace(".intValue()", ".intValueExact()");
        assert!(!has(
            &[(inputs[0].0, &exact_loader), inputs[1]],
            "lossy-stored-key-first-wins"
        ));
        let reject_duplicates = loader.replace(
            "(first, duplicate) -> first",
            "(first, duplicate) -> reject()",
        );
        assert!(!has(
            &[(inputs[0].0, &reject_duplicates), inputs[1]],
            "lossy-stored-key-first-wins"
        ));
        let lossy_reference = reader.replace(".intValueExact()", ".intValue()");
        assert!(has(
            &[inputs[0], (inputs[1].0, &lossy_reference)],
            "lossy-stored-key-first-wins"
        ));
        assert!(!has(
            &[inputs[0], (inputs[1].0, &lossy_reference)],
            "strict-reference-lossy-stored-key"
        ));
    }

    #[test]
    fn orphan_selection_uses_narrowed_membership() {
        let source = r#"
          class Selector {
            List<Document> orphans(List<Document> rows) {
              return rows.stream()
                .filter(row -> !referenced.contains(versionOf(row)))
                .toList();
            }
            int versionOf(Document row) {
              return ((Number) row.get(VERSION)).intValue();
            }
          }
        "#;
        let rule = "orphan-key-narrowing";
        assert!(has(&[("Selector.java", source)], rule));
        assert!(!has(
            &[(
                "Selector.java",
                &source.replace(".intValue()", ".intValueExact()")
            )],
            rule
        ));
    }

    #[test]
    fn rollback_and_lost_ack_have_different_recovery_paths() {
        let cleanup = r#"
          class Transaction {
            boolean cleanup() {
              try { if (store.releaseAttempt(id, token, true)) { return true; } }
              catch (RuntimeException error) { }
              return store.isActiveAttemptAbsent(id);
            }
          }
        "#;
        let reconcile = r#"
          class Store {
            boolean reconcile(Document guard) {
              return guard == null
                || (Boolean.TRUE.equals(guard.getBoolean("confirmed"))
                  && releaseAttempt(id, token, false));
            }
          }
        "#;
        let recoverable = reconcile.replace(
            "Boolean.TRUE.equals(guard.getBoolean(\"confirmed\"))",
            "canSafelyRecover(guard)",
        );
        let rule = "unconfirmed-rollback-cleanup";
        assert!(has(
            &[("Transaction.java", cleanup), ("Store.java", reconcile)],
            rule
        ));
        assert!(!has(
            &[("Transaction.java", cleanup), ("Store.java", &recoverable)],
            rule
        ));
        assert!(!has(&[("Transaction.java", cleanup)], rule));
    }

    #[test]
    fn a_global_lookup_has_to_repeat_inside_the_batch_loop() {
        let source = r#"
          class Selector {
            void plan(List<Batch> batches) {
              for (Batch batch : batches) {
                add(orphans(batch));
              }
            }
            List<Document> orphans(Batch batch) {
              final var historyQuery = new Query();
              return db.stream(
                historyQuery, Document.class, collection).toList();
            }
          }
        "#;
        let rule = "global-scan-per-batch";
        assert!(has(&[("Selector.java", source)], rule));
        for alternative in [
            source
                .replace("add(orphans(batch));", "add(batch);")
                .replace("for (Batch", "orphans(all); for (Batch"),
            source.replace(
                "new Query()",
                "new Query(Criteria.where(ID).in(batch.ids()))",
            ),
            source.replace(
                "return db.stream",
                "historyQuery.limit(50); return db.stream",
            ),
        ] {
            assert!(!has(&[("Selector.java", &alternative)], rule));
        }
    }

    #[test]
    fn claim_batch_limit_does_not_bound_a_manifest_drift_probe() {
        let batch = r#"
          class Worker {
            void run() {
              if (!this.consistent()) { return; }
              for (Item item : store.findClaimable(id, now, limit)) {
                process(item);
              }
            }
            boolean consistent() {
              return !store.hasManifestDrift(id);
            }
          }
        "#;
        let store = r#"
          class Store {
            boolean hasManifestDrift(String id) {
              var criteria = new Criteria().andOperator(
                Criteria.where(EXECUTION_ID).is(id),
                new Criteria().orOperator(
                  Criteria.where(GENERATION).ne(sealed),
                  Criteria.where(EXPIRES).ne(expiration)));
              return mongo.exists(new Query(criteria), TYPE);
            }
          }
        "#;
        let rule = "global-scan-per-batch";
        let inputs = [("worker/Worker.java", batch), ("store/Store.java", store)];
        let (partial, truncated) = compare_with_budget(&inputs, 100, 2);
        assert!(truncated);
        assert!(!partial.iter().any(|hit| hit.2 == rule));
        let (_, capped) = compare(&inputs, 1);
        assert!(capped);
        let (links, truncated) = compare(&inputs, 100);
        assert!(!truncated);
        assert!(
            links
                .iter()
                .any(|hit| hit.2 == rule && hit.3 == "store/Store.java"),
            "{links:?}"
        );
        let indexed = store.replace("new Criteria().orOperator(\n                  Criteria.where(GENERATION).ne(sealed),\n                  Criteria.where(EXPIRES).ne(expiration))", "Criteria.where(DRIFT_MARKER).is(true)");
        assert!(!has(&[inputs[0], (inputs[1].0, &indexed)], rule));
        let bounded = store.replace(
            "Criteria.where(EXECUTION_ID).is(id),",
            "Criteria.where(EXECUTION_ID).is(id).and(BATCH_ID).is(batch),",
        );
        assert!(!has(&[inputs[0], (inputs[1].0, &bounded)], rule));
    }

    #[test]
    fn raw_type_guard_must_precede_the_typed_getter() {
        let typed_first = r#"
          class Reader {
            void read(Document row) {
              final var value = row.getString(
                "name");
              require(value != null);
            }
          }
        "#;
        let guarded = typed_first.replace(
            "final var value",
            "require(row.get(\"name\") instanceof String); final var value",
        );
        let rule = "typed-bson-before-validation";
        assert!(has(&[("Reader.java", typed_first)], rule));
        assert!(!has(&[("Reader.java", &guarded)], rule));
        let wrong_field = guarded.replace("row.get(\"name\")", "row.get(\"description\")");
        assert!(has(&[("Reader.java", &wrong_field)], rule));
    }

    #[test]
    fn typed_getter_on_stored_document_precedes_anomaly_creation() {
        let code = r#"class TechnicalDesignBindingsTransformer {
          private MigrationEvaluation evaluate(final String technicalDesignId,
                                               final Document technicalDesign,
                                               final State state) {
            final var defaultSpecificationId = technicalDesign.getString(DEFAULT_SPECIFICATION_ID);
            if (defaultSpecificationId == null) return anomaly(technicalDesignId);
            final Document generated = new Document(DEFAULT_SPECIFICATION_ID, "valid");
            audit(generated.getString(DEFAULT_SPECIFICATION_ID));
            audit(state.getString(DEFAULT_SPECIFICATION_ID));
            return evaluate(defaultSpecificationId, state);
          }
        }"#;
        let path = "TechnicalDesignBindingsTransformer.java";
        let typed_reads = |source: &str| {
            compare(&[(path, source)], 100)
                .0
                .into_iter()
                .filter(|hit| hit.2 == "typed-bson-before-validation")
                .collect::<Vec<_>>()
        };
        assert_eq!(
            typed_reads(code),
            [(
                path.to_owned(),
                5,
                "typed-bson-before-validation",
                path.to_owned(),
                4,
            )]
        );
        let before_getter = "final var defaultSpecificationId";
        let guarded = code.replace(
            before_getter,
            "if (!(technicalDesign.get(DEFAULT_SPECIFICATION_ID) instanceof String)) {
               throw new IllegalArgumentException();
             }
             final var defaultSpecificationId",
        );
        assert!(typed_reads(&guarded).is_empty());
        let non_dominating = code.replace(
            before_getter,
            "if (audit && technicalDesign.get(DEFAULT_SPECIFICATION_ID) instanceof String) {
               audit(technicalDesignId);
             }
             final var defaultSpecificationId",
        );
        assert_eq!(typed_reads(&non_dominating).len(), 1);
        let local = code.replace(
            "final Document generated = new Document(DEFAULT_SPECIFICATION_ID, \"valid\");",
            "final Document generated = store.find(technicalDesignId);",
        );
        assert_eq!(typed_reads(&local).len(), 2);
    }

    #[test]
    fn raw_list_shape_does_not_guard_element_casts() {
        let code = r#"class Reader {
            void read(Document row) {
                require(row.get(IDS) instanceof List);
                audit(row.getList(IDS, String.class));
            }
        }"#;
        assert!(has(
            &[("Reader.java", code)],
            "typed-bson-before-validation"
        ));
    }

    #[test]
    fn null_token_and_explicit_null_bson_are_separate_variants() {
        let writer = r#"
          class Writer {
            void apply(Evaluation evaluation) {
              if (evaluation.expectedVersion()
                  == null) {
                match.and(VERSION).exists(false);
              }
            }
          }
        "#;
        let evaluator = r#"
          class Evaluator {
            Evaluation make(Document row) {
              return Evaluation.patch(id, longValue(row.get(VERSION)));
            }
          }
        "#;
        let inputs = [("Writer.java", writer), ("Evaluator.java", evaluator)];
        let rule = "null-version-missing-cas";
        let hits = compare(&inputs, 100).0;
        assert!(
            hits.iter()
                .any(|hit| hit.2 == rule && hit.3 == "Evaluator.java"),
            "{hits:?}"
        );
        let tagged = writer.replace(
            "evaluation.expectedVersion()\n                  == null",
            "evaluation.versionWasMissing()",
        );
        assert!(!has(&[("Writer.java", &tagged), inputs[1]], rule));
    }

    #[test]
    fn distinguishes_supplier_and_transaction_callback() {
        let transaction = r#"
          class Template {
            Object executeGuarded(Supplier<Callback> preparation) {
              final var callback = preparation
                .get();
              return this.execute(status -> callback.apply(status));
            }
          }
        "#;
        let worker = r#"
          class Worker {
            void apply() {
              template.executePrepared(id, () -> {
                final var code = this.prepare();
                return status -> use(code);
              });
            }
            Code prepare() {
              return service.reserveCode();
            }
          }
        "#;
        let rule = "preparation-before-transaction";
        let inputs = [("Template.java", transaction), ("Worker.java", worker)];
        assert!(has(&inputs, rule));
        let inside_tx = transaction
            .replace(
                "final var callback = preparation\n                .get();",
                "",
            )
            .replace("callback.apply(status)", "preparation.get().apply(status)");
        assert!(!has(&[("Template.java", &inside_tx), inputs[1]], rule));
        let inside_caller = worker
            .replace("final var code = this.prepare();", "")
            .replace("use(code)", "use(this.prepare())");
        assert!(!has(&[inputs[0], ("Worker.java", &inside_caller)], rule));
    }
}
