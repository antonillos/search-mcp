use std::collections::BTreeMap;
use std::error::Error;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::Instant;

use grep_regex::RegexMatcherBuilder;
use grep_searcher::{SearcherBuilder, sinks::Bytes};
use ignore::WalkBuilder;
use search_mcp::Index;
use serde_json::{Value, json};

type Result<T> = std::result::Result<T, Box<dyn Error>>;
type Hits = Vec<(String, u64)>;

const RG_THREADS: usize = 4;
const TOKEN_LIMIT: usize = 100;
const QUERIES: [&str; 4] = [
    "package ",
    "public class",
    "@Test",
    "BenchmarkMissing_2369f",
];

fn stage_java(source: &Path, root: &Path) -> Result<Value> {
    let init = Command::new("git")
        .args(["init", "--quiet", "--template="])
        .arg(root)
        .output()?;
    if !init.status.success() {
        return Err(format!(
            "temporary Git initialization failed: {}",
            String::from_utf8_lossy(&init.stderr)
        )
        .into());
    }
    let source = source.canonicalize()?;
    let mut java = Vec::new();
    for entry in WalkBuilder::new(&source).build() {
        let entry = entry?;
        let relative = entry.path().strip_prefix(&source)?;
        if entry.file_type().is_some_and(|kind| kind.is_file())
            && relative
                .extension()
                .is_some_and(|extension| extension == "java")
        {
            java.push(relative.to_owned());
        }
    }
    java.sort_unstable();
    if java.is_empty() {
        return Err(format!("no Java source files in {}", source.display()).into());
    }
    let mut java_bytes = 0;
    for relative in &java {
        let target = root.join(relative);
        fs::create_dir_all(target.parent().expect("target has a parent"))?;
        java_bytes += fs::copy(source.join(relative), target)?;
    }
    Ok(json!({"java_files": java.len(), "java_bytes": java_bytes}))
}

struct RipgrepWorker<'a> {
    root: &'a Path,
    matcher: &'a grep_regex::RegexMatcher,
    searcher: grep_searcher::Searcher,
    hits: Hits,
    error: Option<String>,
    results: &'a Mutex<Vec<(Hits, Option<String>)>>,
}

impl RipgrepWorker<'_> {
    fn search_entry(
        &mut self,
        entry: std::result::Result<ignore::DirEntry, ignore::Error>,
    ) -> Result<()> {
        let entry = entry?;
        if entry.file_type().is_some_and(|kind| kind.is_file()) {
            let path = entry
                .path()
                .strip_prefix(self.root)?
                .to_str()
                .ok_or("non-UTF-8 source path")?;
            self.searcher.search_path(
                self.matcher,
                entry.path(),
                Bytes(|line, _| {
                    self.hits.push((path.to_owned(), line));
                    Ok(true)
                }),
            )?;
        }
        Ok(())
    }

    fn visit(
        &mut self,
        entry: std::result::Result<ignore::DirEntry, ignore::Error>,
    ) -> ignore::WalkState {
        if let Err(error) = self.search_entry(entry) {
            self.error = Some(error.to_string());
            return ignore::WalkState::Quit;
        }
        ignore::WalkState::Continue
    }
}

impl Drop for RipgrepWorker<'_> {
    fn drop(&mut self) {
        self.results
            .lock()
            .expect("result lock poisoned")
            .push((std::mem::take(&mut self.hits), self.error.take()));
    }
}

fn ripgrep(root: &Path, literal: &str) -> Result<Hits> {
    let matcher = RegexMatcherBuilder::new()
        .fixed_strings(true)
        .build(literal)?;
    let results = Mutex::new(Vec::new());
    WalkBuilder::new(root)
        .threads(RG_THREADS)
        .build_parallel()
        .run(|| {
            let mut worker = RipgrepWorker {
                root,
                matcher: &matcher,
                searcher: SearcherBuilder::new().line_number(true).build(),
                hits: Hits::new(),
                error: None,
                results: &results,
            };
            Box::new(move |entry| worker.visit(entry))
        });
    let mut hits = Hits::new();
    for (worker_hits, error) in results.into_inner().expect("result lock poisoned") {
        if let Some(error) = error {
            return Err(error.into());
        }
        hits.extend(worker_hits);
    }
    hits.sort_unstable();
    hits.dedup();
    Ok(hits)
}

fn usage() -> Result<(f64, f64, u64)> {
    let mut stats = std::mem::MaybeUninit::<libc::rusage>::uninit();
    // A successful call initializes the complete rusage structure.
    if unsafe { libc::getrusage(libc::RUSAGE_SELF, stats.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let stats = unsafe { stats.assume_init() };
    let ms = |time: libc::timeval| time.tv_sec as f64 * 1000.0 + time.tv_usec as f64 / 1000.0;
    let rss_bytes = stats.ru_maxrss as u64 * if cfg!(target_os = "macos") { 1 } else { 1024 };
    Ok((ms(stats.ru_utime), ms(stats.ru_stime), rss_bytes))
}

fn engine_run(engine: &str, root: &Path, queries: &[String]) -> Result<Value> {
    let before = usage()?;
    let start = Instant::now();
    let index = match engine {
        "fff" => Some(Index::new(root)?),
        "ripgrep" => None,
        _ => return Err(format!("unknown engine {engine}").into()),
    };
    let cold_index_ms = index
        .as_ref()
        .map(|_| start.elapsed().as_secs_f64() * 1000.0);
    let search = |literal: &str| match &index {
        Some(index) => Ok(index.search(literal)?),
        None => ripgrep(root, literal),
    };
    drop(search(&queries[0])?);
    let mut hits = BTreeMap::new();
    let mut timings = BTreeMap::new();
    for literal in queries {
        let start = Instant::now();
        let result = search(literal)?;
        timings.insert(literal, start.elapsed().as_secs_f64() * 1000.0);
        hits.insert(literal, result);
    }
    let after = usage()?;
    Ok(json!({
        "cold_index_ms": cold_index_ms,
        "queries_ms": timings,
        "cpu_user_ms": after.0 - before.0,
        "cpu_system_ms": after.1 - before.1,
        "cpu_total_ms": after.0 + after.1 - before.0 - before.1,
        "peak_rss_bytes": after.2,
        "hits": hits,
    }))
}

fn run_subprocess(engine: &str, root: &Path, queries: &[String]) -> Result<Value> {
    let output = Command::new(std::env::current_exe()?)
        .args(["worker", engine])
        .arg(root)
        .args(queries)
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "{engine} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(serde_json::from_slice(&output.stdout)?)
}

fn summary(values: impl IntoIterator<Item = f64>) -> Value {
    let mut values: Vec<_> = values.into_iter().collect();
    values.sort_by(f64::total_cmp);
    json!({
        "p50": values[(values.len() * 50).div_ceil(100) - 1],
        "p95": values[(values.len() * 95).div_ceil(100) - 1],
    })
}

fn engine_summary(runs: &[Value], queries: &[String]) -> Value {
    let metric = |key| summary(runs.iter().filter_map(|run| run[key].as_f64()));
    let per_query: BTreeMap<_, _> = queries
        .iter()
        .map(|query| {
            let stats = summary(
                runs.iter()
                    .map(|run| run["queries_ms"][query].as_f64().unwrap()),
            );
            (query, stats)
        })
        .collect();
    json!({
        "cold_index_ms": if runs[0]["cold_index_ms"].is_null() { Value::Null } else { metric("cold_index_ms") },
        "warm_query_ms": summary(runs.iter().flat_map(|run| {
            queries.iter().map(|query| run["queries_ms"][query].as_f64().unwrap())
        })),
        "per_query_ms": per_query,
        "cpu_user_ms": metric("cpu_user_ms"),
        "cpu_system_ms": metric("cpu_system_ms"),
        "cpu_total_ms": metric("cpu_total_ms"),
        "peak_rss_bytes": metric("peak_rss_bytes"),
    })
}

fn with_mcp<T>(
    server: &Path,
    root: &Path,
    measure: impl FnOnce(&mut dyn FnMut(Value) -> Result<Value>) -> Result<T>,
) -> Result<T> {
    let mut child = Command::new(server)
        .arg("--root")
        .arg(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let result = (|| -> Result<T> {
        let mut input = child.stdin.take().ok_or("missing MCP stdin")?;
        let mut output = BufReader::new(child.stdout.take().ok_or("missing MCP stdout")?);
        let mut send = |request: Value| -> Result<Value> {
            writeln!(input, "{request}")?;
            input.flush()?;
            let mut line = String::new();
            if output.read_line(&mut line)? == 0 {
                return Err("MCP server closed stdout".into());
            }
            let response: Value = serde_json::from_str(&line)?;
            if response.get("error").is_some() || response["result"]["isError"] == true {
                return Err(format!("MCP request failed: {response}").into());
            }
            Ok(response)
        };
        send(json!({
            "jsonrpc": "2.0", "id": 0, "method": "initialize",
            "params": {
                "protocolVersion": "2024-11-05", "capabilities": {},
                "clientInfo": {"name": "java-benchmark", "version": "1"}
            }
        }))?;
        measure(&mut send)
    })();
    let status = child.wait()?;
    if !status.success() {
        return Err(format!("MCP server failed with {status}").into());
    }
    result
}

fn mcp_text(response: &Value) -> Result<&str> {
    Ok(response["result"]["content"][0]["text"]
        .as_str()
        .ok_or("missing MCP text result")?)
}

fn mcp_tokens(server: &Path, root: &Path) -> Result<Value> {
    with_mcp(server, root, |send| {
        let tokenizer = tiktoken_rs::o200k_base()?;
        let mut measurements = BTreeMap::new();
        for (i, mode) in ["matches", "files"].into_iter().enumerate() {
            let response = send(json!({
                "jsonrpc": "2.0", "id": i + 1, "method": "tools/call",
                "params": {
                    "name": "grep",
                    "arguments": {
                        "directory": root, "literal": QUERIES[1], "mode": mode, "limit": TOKEN_LIMIT
                    }
                }
            }))?;
            let compact = mcp_text(&response)?;
            let payload: Value = serde_json::from_str(compact)?;
            let verbose = serde_json::to_string_pretty(&payload)?;
            measurements.insert(mode, json!({
                "compact_tokens": tokenizer.encode_ordinary(compact).len(),
                "verbose_tokens": tokenizer.encode_ordinary(&verbose).len(),
                "result_rows": payload["results"].as_array().ok_or("missing MCP results")?.len(),
                "truncated": payload["truncated"],
            }));
        }
        Ok(json!({
            "encoding": "o200k_base",
            "tool": "grep",
            "limit": TOKEN_LIMIT,
            "modes": measurements,
        }))
    })
}

fn compare_live_fff(
    server: &Path,
    root: &Path,
    include: &str,
    literal: &str,
    capture: &Path,
) -> Result<Value> {
    let fff_text = fs::read_to_string(capture)?;
    let path = fff_text
        .lines()
        .nth(1)
        .ok_or("missing FFF sample path")?
        .trim();
    let fff_lines = fff_text
        .lines()
        .filter_map(|line| {
            let (prefix, content) = line.split_once(": ")?;
            prefix
                .trim()
                .parse::<u64>()
                .ok()
                .map(|number| (number, content))
        })
        .collect::<BTreeMap<_, _>>();
    if fff_lines.is_empty() || path.is_empty() {
        return Err("unrecognized FFF sample text".into());
    }
    with_mcp(server, root, |send| {
        let response = send(json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {
                "name": "grep",
                "arguments": {
                    "directory": root, "literal": literal, "mode": "matches", "limit": 20,
                    "include": [include]
                }
            }
        }))?;
        let compact = mcp_text(&response)?;
        let payload: Value = serde_json::from_str(compact)?;
        let rows = payload["results"].as_array().ok_or("missing MCP results")?;
        if payload["truncated"] != false || rows.len() != fff_lines.len() {
            return Err("FFF and search-mcp returned different sample sizes".into());
        }
        let mut fff_truncated = 0;
        for row in rows {
            if row["path"] != path {
                return Err("FFF sample path mismatch".into());
            }
            let number = row["line"].as_u64().ok_or("missing MCP line number")?;
            let fff_line = fff_lines
                .get(&number)
                .ok_or("FFF sample line number mismatch")?
                .trim();
            let mcp_line = row["text"]
                .as_str()
                .ok_or("missing MCP matching text")?
                .trim();
            if fff_line != mcp_line {
                let prefix = fff_line
                    .strip_suffix('…')
                    .ok_or("FFF sample text mismatch")?;
                if !mcp_line.starts_with(prefix) {
                    return Err("FFF sample text is not a prefix of MCP text".into());
                }
                fff_truncated += 1;
            }
        }
        let tokenizer = tiktoken_rs::o200k_base()?;
        Ok(json!({
            "encoding": "o200k_base",
            "literal": literal,
            "include": include,
            "limit": 20,
            "exact_path_line_parity": true,
            "matching_rows": rows.len(),
            "fff_ellipsized_rows": fff_truncated,
            "fff_text_tokens": tokenizer.encode_ordinary(&fff_text).len(),
            "search_mcp_text_tokens": tokenizer.encode_ordinary(compact).len(),
        }))
    })
}

fn benchmark(
    source: &Path,
    trials: usize,
    rare_query: &str,
    server: Option<&Path>,
) -> Result<Value> {
    let workspace = tempfile::tempdir()?;
    let root = workspace.path();
    let corpus = stage_java(source, root)?;
    let mut queries: Vec<_> = QUERIES.iter().map(ToString::to_string).collect();
    queries.push(rare_query.to_owned());
    let mut engine_runs = [Vec::new(), Vec::new()];
    let mut expected = Value::Null;
    let mut order = Vec::new();
    for trial in 0..trials {
        let engines = if trial % 2 == 0 { [0, 1] } else { [1, 0] };
        let names = ["fff", "ripgrep"];
        order.push(engines.map(|engine| names[engine]));
        for engine in engines {
            let mut run = run_subprocess(names[engine], root, &queries)?;
            let hits = run
                .as_object_mut()
                .expect("worker report object")
                .remove("hits")
                .ok_or("missing result set")?;
            if expected.is_null() {
                expected = hits;
            } else if hits != expected {
                let query = queries
                    .iter()
                    .find(|query| hits[*query] != expected[*query])
                    .unwrap();
                return Err(format!(
                    "result mismatch for {query:?}, trial {trial}, engine {}: expected {}, got {}",
                    names[engine],
                    expected[query].as_array().unwrap().len(),
                    hits[query].as_array().unwrap().len()
                )
                .into());
            }
            engine_runs[engine].push(run);
        }
    }
    let counts: BTreeMap<_, _> = queries
        .iter()
        .map(|query| {
            (
                query.as_str(),
                expected[query].as_array().expect("hit array").len(),
            )
        })
        .collect();
    if counts[QUERIES[0]] == 0 || counts[QUERIES[3]] != 0 {
        return Err("benchmark query fixtures did not produce expected hit classes".into());
    }
    Ok(json!({
        "source": source.file_name().and_then(|name| name.to_str()),
        "corpus": corpus,
        "trials": trials,
        "order": order,
        "exact_path_line_parity": true,
        "hits": counts,
        "fff": engine_summary(&engine_runs[0], &queries),
        "ripgrep": engine_summary(&engine_runs[1], &queries),
        "actual_mcp_tokens_public_class": server.map(|server| mcp_tokens(server, root)).transpose()?,
    }))
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if let [mode, engine, root, queries @ ..] = args.as_slice()
        && mode == "worker"
        && !queries.is_empty()
    {
        println!("{}", engine_run(engine, Path::new(root), queries)?);
        return Ok(());
    }
    if let [mode, server, root, include, literal, capture] = args.as_slice()
        && mode == "compare-live-fff"
    {
        let report = compare_live_fff(
            Path::new(server),
            Path::new(root),
            include,
            literal,
            Path::new(capture),
        )?;
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }
    let [poi, lucene, trials, optional @ ..] = args.as_slice() else {
        return Err(
            "usage: java_benchmark <poi-source> <lucene-source> <trials> [server-binary]".into(),
        );
    };
    if optional.len() > 1 {
        return Err("expected at most one server binary".into());
    }
    let server = optional.first().map(Path::new);
    let trials: usize = trials.parse()?;
    if trials < 3 {
        return Err("at least three trials are required".into());
    }
    let report = json!({
        "platform": format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
        "ripgrep_threads": RG_THREADS,
        "logical_parallelism": std::thread::available_parallelism()?.get(),
        "projects": [
            benchmark(Path::new(poi), trials, "XSSFWorkbookFactory", server)?,
            benchmark(Path::new(lucene), trials, "TestByteBlockPool", server)?,
        ],
    });
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}
