use crate::cache::Cache;
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashSet};

const MAX_RESULTS: usize = 100;
const DEFAULT_RESULTS: usize = 20;
const MAX_CONTEXT: usize = 5;
const MAX_ARGUMENTS: usize = 32;
const MAX_TERM_BYTES: usize = 4096;
const MAX_SNIPPET_BYTES: usize = 512;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Files,
    Count,
    Matches,
    Context,
}

struct Filters {
    include: GlobSet,
    exclude: GlobSet,
}

impl Filters {
    fn new(args: &Value) -> Result<Self, String> {
        fn compile(args: &Value, key: &str) -> Result<GlobSet, String> {
            let mut globs = GlobSetBuilder::new();
            if args.get(key).is_some() {
                for pattern in strings(args, key)? {
                    let glob = GlobBuilder::new(pattern)
                        .literal_separator(true)
                        .build()
                        .map_err(|error| error.to_string())?;
                    globs.add(glob);
                }
            }
            globs.build().map_err(|error| error.to_string())
        }
        Ok(Self {
            include: compile(args, "include")?,
            exclude: compile(args, "exclude")?,
        })
    }

    fn accepts(&self, path: &str) -> bool {
        (self.include.is_empty() || self.include.is_match(path)) && !self.exclude.is_match(path)
    }
}

struct Results {
    items: Vec<Value>,
    limit: usize,
    bytes_left: usize,
    truncated: bool,
    compact: bool,
    rows: usize,
}

impl Results {
    fn new(limit: usize, response_bytes: usize, compact: bool) -> Self {
        Self {
            items: Vec::new(),
            limit,
            bytes_left: response_bytes.saturating_sub(256),
            truncated: false,
            compact,
            rows: 0,
        }
    }

    fn push(&mut self, item: Value) -> bool {
        // The MCP content text is serialized as a string in the outer JSON envelope.
        let bytes = serde_json::to_string(&item.to_string())
            .expect("serializable result")
            .len();
        if self.items.len() == self.limit || bytes > self.bytes_left {
            self.truncated = true;
            return false;
        }
        self.bytes_left -= bytes;
        self.items.push(item);
        true
    }

    fn push_match(&mut self, path: &str, row: Value) -> bool {
        if self.rows == self.limit {
            self.truncated = true;
            return false;
        }
        let same_path = self.items.last().is_some_and(|group| group[0] == path);
        if same_path {
            // The row is embedded in the JSON string carried by MCP content.
            let bytes = serde_json::to_string(&row.to_string())
                .expect("serializable result")
                .len()
                - 2
                + 1;
            if bytes > self.bytes_left {
                self.truncated = true;
                return false;
            }
            self.bytes_left -= bytes;
            self.items.last_mut().unwrap()[1]
                .as_array_mut()
                .unwrap()
                .push(row);
        } else if !self.push(json!([path, [row]])) {
            return false;
        }
        self.rows += 1;
        true
    }

    fn finish(self, content_search: bool) -> Value {
        let mut result = json!({"results": self.items, "truncated": self.truncated});
        if content_search && !self.compact {
            result["warning"] =
                json!("Content search skips files larger than 10 MiB; results may be incomplete.");
        }
        result
    }
}

pub fn tools() -> Value {
    let common = json!({
        "directory": {"type": "string", "description": "Absolute Git checkout within a configured root"},
        "limit": {"type": "integer", "minimum": 1, "maximum": MAX_RESULTS, "default": DEFAULT_RESULTS},
        "refresh": {"type": "boolean", "description": "Rebuild the cached index"}
    });
    let text = json!({"type": "string", "minLength": 1, "maxLength": MAX_TERM_BYTES});
    let strings = json!({"type": "array", "items": text, "maxItems": MAX_ARGUMENTS});
    let mut legacy = common.clone();
    legacy["literal"] = text.clone();
    let mut find = common;
    find["include"] = strings.clone();
    find["exclude"] = strings.clone();
    let mut symbols = find.clone();
    symbols["name"] = text.clone();
    let mut grep = find.clone();
    let format = json!({"enum": ["json", "compact"], "default": "json", "description": "Compact groups matches by path as [path, rows]. Rows are [line, text, shortened] or [line, text, before, after, shortened] for context. Files are paths and counts are [path, count]."});
    find["format"] = json!({"enum": ["json", "compact"], "default": "json"});
    grep["format"] = format;
    grep["literal"] = text.clone();
    grep["mode"] = json!({"enum": ["files", "count", "matches", "context"], "default": "matches"});
    grep["context"] =
        json!({"type": "integer", "minimum": 0, "maximum": MAX_CONTEXT, "default": 2});
    let mut multi = grep.clone();
    multi
        .as_object_mut()
        .expect("properties object")
        .remove("literal");
    multi["literals"] = strings;
    multi["literals"]["minItems"] = json!(1);
    find["query"] = text;
    let tool = |name, description, properties, required| {
        json!({
            "name": name, "description": description,
            "inputSchema": {"type": "object", "properties": properties, "required": required, "additionalProperties": false}
        })
    };
    let mut tools = vec![
        tool(
            "search_text",
            "Search an indexed directory for literal text.",
            legacy,
            json!(["directory", "literal"]),
        ),
        tool(
            "find_files",
            "Fuzzy-search indexed checkout paths. Compact format returns paths as strings.",
            find,
            json!(["directory", "query"]),
        ),
        tool(
            "grep",
            "Find case-sensitive literal matches, matching files, per-file counts, or surrounding lines. Content search skips files larger than 10 MiB.",
            grep,
            json!(["directory", "literal"]),
        ),
        tool(
            "multi_grep",
            "Find lines matching any of the case-sensitive literals in one scan. Content search skips files larger than 10 MiB.",
            multi,
            json!(["directory", "literals"]),
        ),
        tool(
            "search_symbols",
            "Find Rust definitions and candidate references by exact syntax name; references are not semantically resolved.",
            symbols,
            json!(["directory", "name"]),
        ),
        tool(
            "search_status",
            "Show cache state and configured limits.",
            json!({"directory": {"type": "string"}}),
            json!([]),
        ),
    ];
    tools.extend(crate::review::tools());
    json!({"tools": tools})
}

pub fn call(
    cache: &Cache,
    name: &str,
    args: &Value,
    response_bytes: usize,
    workers: usize,
) -> Result<Value, String> {
    if crate::review::known(name) {
        return crate::review::call(cache, name, args, response_bytes);
    }
    validate_keys(name, args)?;
    if name == "search_status" {
        let path = args
            .get("directory")
            .map(|_| cache.directory(args))
            .transpose()?;
        let mut status = cache.status(path.as_deref());
        status["max_response_bytes"] = json!(response_bytes);
        status["workers"] = json!(workers);
        status["runtimeIdentity"] = json!({
            "version": env!("CARGO_PKG_VERSION"),
            "revision": option_env!("SEARCH_MCP_REVISION"),
            "skillsFingerprint": env!("SEARCH_MCP_SKILLS_FINGERPRINT"),
            "capabilitiesVersion": 6
        });
        return Ok(status);
    }

    let path = cache.directory(args)?;
    let limit = integer(args, "limit", DEFAULT_RESULTS, 1, MAX_RESULTS)?;
    let refresh = args.get("refresh").map_or(Ok(false), |value| {
        value.as_bool().ok_or("refresh must be a boolean")
    })?;
    let compact = match args.get("format").and_then(Value::as_str) {
        None if args.get("format").is_none() => false,
        Some("json") => false,
        Some("compact") => true,
        _ => return Err("format must be json or compact".into()),
    };
    let mut results = Results::new(limit, response_bytes, compact);
    if name == "search_text" {
        let literal = term(args.get("literal"), "literal")?;
        let lease = cache.get(&path, refresh)?;
        let mut hits = BTreeSet::new();
        lease
            .index()
            .visit_matches(&[literal], 0, limit + 1, |path, line, _, _, _| {
                hits.insert((path.to_owned(), line));
                if hits.len() > limit {
                    hits.pop_last();
                    results.truncated = true;
                }
                true
            })?;
        for (path, line) in hits {
            if !results.push(json!({"path": path, "line": line})) {
                break;
            }
        }
        return Ok(results.finish(true));
    }

    let filters = Filters::new(args)?;
    if name == "search_symbols" {
        let symbol = term(args.get("name"), "name")?;
        let lease = cache.get(&path, refresh)?;
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter_rust::LANGUAGE.into())
            .map_err(|error| error.to_string())?;
        let mut last_path = String::new();
        lease
            .index()
            .visit_matches(&[symbol], 0, 1, |relative, _, _, _, _| {
                if relative == last_path || !relative.ends_with(".rs") || !filters.accepts(relative)
                {
                    return true;
                }
                last_path.clear();
                last_path.push_str(relative);
                let Ok(file) = path.join(relative).canonicalize() else {
                    return true;
                };
                if !file.starts_with(&path) || !file.is_file() {
                    return true;
                }
                if file
                    .metadata()
                    .map_or(true, |metadata| metadata.len() > 10 * 1024 * 1024)
                {
                    return true;
                }
                let Ok(source) = std::fs::read_to_string(file) else {
                    return true;
                };
                if source.len() > 10 * 1024 * 1024 {
                    return true;
                }
                visit_symbols(&mut parser, &source, symbol, relative, &mut results)
            })?;
        let mut value = results.finish(false);
        value["warning"] = json!("Syntax only. Files over 10 MiB or unreadable are skipped.");
        return Ok(value);
    }
    if name == "find_files" {
        let query = term(args.get("query"), "query")?;
        cache
            .get(&path, refresh)?
            .index()
            .find_files(query, |path| {
                !filters.accepts(path)
                    || results.push(if compact {
                        json!(path)
                    } else {
                        json!({"path": path})
                    })
            })?;
    } else {
        let mut literals = if name == "multi_grep" {
            strings(args, "literals")?
        } else {
            vec![term(args.get("literal"), "literal")?]
        };
        if literals.is_empty() {
            return Err("literals must contain at least one literal".into());
        }
        let mut unique = HashSet::new();
        literals.retain(|literal| unique.insert(*literal));
        let mode = match args.get("mode") {
            None => Mode::Matches,
            Some(value) => match value.as_str() {
                Some("files") => Mode::Files,
                Some("count") => Mode::Count,
                Some("matches") => Mode::Matches,
                Some("context") => Mode::Context,
                _ => return Err("mode must be files, count, matches, or context".into()),
            },
        };
        let requested_context = integer(args, "context", 2, 0, MAX_CONTEXT)?;
        let context = if mode == Mode::Context {
            requested_context
        } else {
            0
        };
        let lease = cache.get(&path, refresh)?;
        if mode == Mode::Count || mode == Mode::Files {
            grouped(lease.index(), &literals, &filters, mode, &mut results)?;
        } else {
            lease.index().visit_matches(
                &literals,
                context,
                limit + 1,
                |path, line, text, before, after| {
                    if !filters.accepts(path) {
                        return true;
                    }
                    let mut shortened = false;
                    let match_start = literals
                        .iter()
                        .filter_map(|literal| text.find(literal))
                        .min()
                        .unwrap_or(0);
                    let text = snippet(text, match_start, &mut shortened);
                    if compact {
                        let row = if mode == Mode::Context {
                            let before: Vec<_> = before
                                .iter()
                                .map(|text| snippet(text, 0, &mut shortened))
                                .collect();
                            let after: Vec<_> = after
                                .iter()
                                .map(|text| snippet(text, 0, &mut shortened))
                                .collect();
                            json!([line, text, before, after, shortened])
                        } else {
                            json!([line, text, shortened])
                        };
                        return results.push_match(path, row);
                    }
                    let mut item = json!({"path": path, "line": line, "text": text});
                    if mode == Mode::Context {
                        let before: Vec<_> = before
                            .iter()
                            .map(|text| snippet(text, 0, &mut shortened))
                            .collect();
                        let after: Vec<_> = after
                            .iter()
                            .map(|text| snippet(text, 0, &mut shortened))
                            .collect();
                        item["context_before"] = json!(before);
                        item["context_after"] = json!(after);
                    }
                    if shortened {
                        item["text_truncated"] = json!(true);
                    }
                    results.push(item)
                },
            )?;
        }
    }
    Ok(results.finish(name != "find_files"))
}

fn visit_symbols(
    parser: &mut tree_sitter::Parser,
    source: &str,
    symbol: &str,
    relative: &str,
    results: &mut Results,
) -> bool {
    let Some(tree) = parser.parse(source, None) else {
        return true;
    };
    let mut cursor = tree.walk();
    loop {
        let node = cursor.node();
        let skip = matches!(
            node.kind(),
            "line_comment"
                | "block_comment"
                | "string_literal"
                | "raw_string_literal"
                | "char_literal"
        );
        if !skip
            && matches!(
                node.kind(),
                "identifier" | "type_identifier" | "field_identifier"
            )
            && node.utf8_text(source.as_bytes()).ok() == Some(symbol)
        {
            let definition = node.parent().is_some_and(|parent| {
                matches!(
                    parent.kind(),
                    "function_item"
                        | "function_signature_item"
                        | "struct_item"
                        | "enum_item"
                        | "union_item"
                        | "trait_item"
                        | "type_item"
                        | "const_item"
                        | "static_item"
                        | "mod_item"
                        | "macro_definition"
                        | "enum_variant"
                        | "field_declaration"
                ) && parent.child_by_field_name("name") == Some(node)
            });
            let item = json!({"path": relative, "line": node.start_position().row + 1,
                "column": node.start_position().column + 1,
                "kind": if definition { "definition" } else { "candidate_reference" }});
            if !results.push(item) {
                return false;
            }
        }
        if !skip && cursor.goto_first_child() {
            continue;
        }
        loop {
            if cursor.goto_next_sibling() {
                break;
            }
            if !cursor.goto_parent() {
                return true;
            }
        }
    }
}

fn grouped(
    index: &search_mcp::Index,
    literals: &[&str],
    filters: &Filters,
    mode: Mode,
    results: &mut Results,
) -> Result<(), String> {
    let mut current = String::new();
    let mut count = 0u64;
    let mut last_line = 0u64;
    let mut flush = |path: &str, count| {
        if count == 0 {
            return true;
        }
        let mut item = json!({"path": path});
        if mode == Mode::Count {
            item["count"] = json!(count);
        }
        if results.compact {
            results.push(if mode == Mode::Count {
                json!([path, count])
            } else {
                json!(path)
            })
        } else {
            results.push(item)
        }
    };
    let per_file_limit = usize::from(mode == Mode::Files);
    index.visit_matches(literals, 0, per_file_limit, |path, line, _, _, _| {
        if !filters.accepts(path) {
            return true;
        }
        if path != current {
            if !flush(&current, count) {
                count = 0;
                return false;
            }
            current.clear();
            current.push_str(path);
            count = 0;
            last_line = 0;
        }
        if line != last_line {
            count += 1;
            last_line = line;
        }
        true
    })?;
    flush(&current, count);
    Ok(())
}

fn validate_keys(name: &str, args: &Value) -> Result<(), String> {
    if name == "search_status" && args.is_null() {
        return Ok(());
    }
    let args = args.as_object().ok_or("arguments must be an object")?;
    let allowed: &[&str] = match name {
        "search_status" => &["directory"],
        "search_symbols" => &[
            "directory",
            "name",
            "limit",
            "refresh",
            "include",
            "exclude",
        ],
        "search_text" => &["directory", "literal", "limit", "refresh"],
        "find_files" => &[
            "directory",
            "query",
            "format",
            "limit",
            "refresh",
            "include",
            "exclude",
        ],
        "grep" => &[
            "directory",
            "literal",
            "format",
            "limit",
            "refresh",
            "include",
            "exclude",
            "mode",
            "context",
        ],
        "multi_grep" => &[
            "directory",
            "literals",
            "format",
            "limit",
            "refresh",
            "include",
            "exclude",
            "mode",
            "context",
        ],
        _ => return Err("unknown tool".into()),
    };
    if let Some(key) = args.keys().find(|key| !allowed.contains(&key.as_str())) {
        return Err(format!("unknown argument: {key}"));
    }
    Ok(())
}

pub fn known(name: &str) -> bool {
    crate::review::known(name)
        || matches!(
            name,
            "search_text"
                | "find_files"
                | "grep"
                | "multi_grep"
                | "search_symbols"
                | "search_status"
        )
}

fn snippet<'a>(text: &'a str, match_start: usize, shortened: &mut bool) -> &'a str {
    if text.len() <= MAX_SNIPPET_BYTES {
        return text;
    }
    *shortened = true;
    let start = text.floor_char_boundary(match_start.saturating_sub(MAX_SNIPPET_BYTES / 4));
    let end = text.floor_char_boundary((start + MAX_SNIPPET_BYTES).min(text.len()));
    &text[start..end]
}

fn term<'a>(value: Option<&'a Value>, key: &str) -> Result<&'a str, String> {
    value
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty() && text.len() <= MAX_TERM_BYTES)
        .ok_or_else(|| {
            format!("{key} must be a non-empty UTF-8 string of at most {MAX_TERM_BYTES} bytes")
        })
}

fn strings<'a>(args: &'a Value, key: &str) -> Result<Vec<&'a str>, String> {
    let values = args
        .get(key)
        .and_then(Value::as_array)
        .filter(|values| values.len() <= MAX_ARGUMENTS)
        .ok_or_else(|| format!("{key} must be an array of at most {MAX_ARGUMENTS} strings"))?;
    values.iter().map(|value| term(Some(value), key)).collect()
}

fn integer(
    args: &Value,
    key: &str,
    default: usize,
    min: usize,
    max: usize,
) -> Result<usize, String> {
    let Some(value) = args.get(key) else {
        return Ok(default);
    };
    value
        .as_u64()
        .and_then(|value| usize::try_from(value).ok())
        .filter(|value| (min..=max).contains(value))
        .ok_or_else(|| format!("{key} must be an integer between {min} and {max}"))
}

#[cfg(test)]
mod symbol_tests {
    use super::*;

    #[test]
    fn traverses_rust_syntax_and_respects_limits() {
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter_rust::LANGUAGE.into())
            .unwrap();
        let source =
            "struct Name { Name: Name }\nfn Name() { Name(); let s = \"Name\"; }\n// Name\n";
        let mut results = Results::new(20, 4096, false);
        assert!(visit_symbols(
            &mut parser,
            source,
            "Name",
            "a.rs",
            &mut results
        ));
        assert_eq!(
            results
                .items
                .iter()
                .map(|item| item["kind"].as_str().unwrap())
                .collect::<Vec<_>>(),
            [
                "definition",
                "definition",
                "candidate_reference",
                "definition",
                "candidate_reference"
            ]
        );
        let mut limited = Results::new(1, 4096, false);
        assert!(!visit_symbols(
            &mut parser,
            source,
            "Name",
            "a.rs",
            &mut limited
        ));
        assert!(limited.truncated);
        let mut none = Results::new(20, 4096, false);
        assert!(visit_symbols(
            &mut parser,
            source,
            "Names",
            "a.rs",
            &mut none
        ));
        assert!(none.items.is_empty());
    }
}
