use grep_regex::RegexMatcherBuilder;
use grep_searcher::{SearcherBuilder, sinks::Bytes};
use ignore::WalkBuilder;
use search_mcp::Index;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::Instant;

type Hits = Vec<(String, u64)>;
type Result<T> = std::result::Result<T, String>;

fn git(args: &[&str]) -> Result<()> {
    let output = Command::new("git")
        .args(args)
        .output()
        .map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err(format!(
            "git failed: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(())
}

fn path_str(path: &Path) -> Result<&str> {
    path.to_str()
        .ok_or_else(|| format!("non-UTF-8 path: {}", path.display()))
}

struct RgWorker<'a> {
    root: &'a Path,
    matcher: &'a grep_regex::RegexMatcher,
    searcher: grep_searcher::Searcher,
    hits: Hits,
    errors: Vec<String>,
    results: &'a std::sync::Mutex<Vec<(Hits, Vec<String>)>>,
}

impl ignore::ParallelVisitor for RgWorker<'_> {
    fn visit(
        &mut self,
        entry: std::result::Result<ignore::DirEntry, ignore::Error>,
    ) -> ignore::WalkState {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                self.errors.push(error.to_string());
                return ignore::WalkState::Continue;
            }
        };
        if !entry.file_type().is_some_and(|kind| kind.is_file()) {
            return ignore::WalkState::Continue;
        }
        let relative = match entry
            .path()
            .strip_prefix(self.root)
            .map_err(|e| e.to_string())
            .and_then(path_str)
            .map(|path| path.replace('\\', "/"))
        {
            Ok(path) => path,
            Err(error) => {
                self.errors.push(error);
                return ignore::WalkState::Continue;
            }
        };
        let hits = &mut self.hits;
        if let Err(error) = self.searcher.search_path(
            self.matcher,
            entry.path(),
            Bytes(|number, _| {
                hits.push((relative.clone(), number));
                Ok(true)
            }),
        ) {
            self.errors
                .push(format!("{}: {error}", entry.path().display()));
        }
        ignore::WalkState::Continue
    }
}

impl Drop for RgWorker<'_> {
    fn drop(&mut self) {
        self.results
            .lock()
            .expect("ripgrep result lock poisoned")
            .push((
                std::mem::take(&mut self.hits),
                std::mem::take(&mut self.errors),
            ));
    }
}

fn ripgrep(root: &Path, needle: &str) -> Result<Hits> {
    let matcher = RegexMatcherBuilder::new()
        .fixed_strings(true)
        .build(needle)
        .map_err(|e| e.to_string())?;
    let results = std::sync::Mutex::new(Vec::new());
    WalkBuilder::new(root).threads(4).build_parallel().run(|| {
        let mut worker = RgWorker {
            root,
            matcher: &matcher,
            searcher: SearcherBuilder::new().line_number(true).build(),
            hits: Vec::new(),
            errors: Vec::new(),
            results: &results,
        };
        Box::new(move |entry| ignore::ParallelVisitor::visit(&mut worker, entry))
    });
    let mut hits = Vec::new();
    for (worker_hits, errors) in results.into_inner().map_err(|e| e.to_string())? {
        if let Some(error) = errors.into_iter().next() {
            return Err(error);
        }
        hits.extend(worker_hits);
    }
    hits.sort_unstable();
    hits.dedup();
    Ok(hits)
}

fn percentile(values: &[f64], percent: usize) -> f64 {
    let mut values = values.to_vec();
    values.sort_by(f64::total_cmp);
    values[(values.len() * percent).div_ceil(100).saturating_sub(1)]
}

fn parse_args() -> Result<(PathBuf, usize, usize)> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.len() != 3 {
        return Err("usage: compare <git-repository> <corpus-files> <trials>=3".into());
    }
    let size = args[1]
        .parse::<usize>()
        .map_err(|e| format!("corpus-files: {e}"))?;
    let trials = args[2]
        .parse::<usize>()
        .map_err(|e| format!("trials: {e}"))?;
    if size == 0 || trials < 3 {
        return Err("corpus-files must be positive and trials must be at least 3".into());
    }
    Ok((PathBuf::from(&args[0]), size, trials))
}

fn run() -> Result<()> {
    let (repo, size, trials) = parse_args()?;
    let repo = repo.canonicalize().map_err(|e| e.to_string())?;
    let temp = tempfile::tempdir().map_err(|e| e.to_string())?;
    let clone = temp.path().join("clone");
    git(&[
        "clone",
        "--local",
        "--no-hardlinks",
        "--no-checkout",
        "--",
        path_str(&repo)?,
        path_str(&clone)?,
    ])?;
    let roots = [
        temp.path().join("worktree-0"),
        temp.path().join("worktree-1"),
    ];
    for (worktree, root) in roots.iter().enumerate() {
        git(&[
            "-C",
            path_str(&clone)?,
            "worktree",
            "add",
            "--detach",
            path_str(root)?,
            "HEAD",
        ])?;
        let corpus = root.join("search_mcp_benchmark_corpus");
        std::fs::create_dir_all(&corpus).map_err(|e| e.to_string())?;
        for file in 0..size {
            let rare = if file == 0 {
                "// search_mcp_rare_7a329\n"
            } else {
                ""
            };
            let text = format!(
                "// search_mcp_common_7a329\nfn item_{file}() -> usize {{ {file} }}\n{rare}"
            );
            std::fs::write(corpus.join(format!("item_{file:06}.rs")), text)
                .map_err(|e| e.to_string())?;
        }
        std::fs::write(
            corpus.join("marker.rs"),
            format!("// search_mcp_marker_{worktree}_7a329\n"),
        )
        .map_err(|e| e.to_string())?;
    }

    let start = Instant::now();
    let indexes = thread::scope(|scope| {
        let handles: Vec<_> = roots
            .iter()
            .map(|root| scope.spawn(move || Index::new(root)))
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().map_err(|_| "index thread panicked".to_string())?)
            .collect::<Result<Vec<_>>>()
    })?;
    let cold_ms = start.elapsed().as_secs_f64() * 1000.0;
    let needles = [
        "search_mcp_common_7a329",
        "search_mcp_rare_7a329",
        "search_mcp_missing_7a329",
        "search_mcp_marker_0_7a329",
        "search_mcp_marker_1_7a329",
        "pub fn ",
    ];
    let mut fff_times = Vec::new();
    let mut rg_times = Vec::new();
    let mut per_needle = std::collections::BTreeMap::new();
    let mut real_query_hits = Vec::new();
    for trial in 0..trials {
        for needle in needles {
            let mut first_results: Option<Vec<Hits>> = None;
            for engine in if trial % 2 == 0 { [0, 1] } else { [1, 0] } {
                let start = Instant::now();
                let results = thread::scope(|scope| {
                    let handles: Vec<_> = roots
                        .iter()
                        .zip(indexes.iter())
                        .map(|(root, index)| {
                            scope.spawn(move || {
                                if engine == 0 {
                                    index.search(needle)
                                } else {
                                    ripgrep(root, needle)
                                }
                            })
                        })
                        .collect();
                    handles
                        .into_iter()
                        .map(|h| h.join().map_err(|_| "search thread panicked".to_string())?)
                        .collect::<Result<Vec<_>>>()
                })?;
                let elapsed = start.elapsed().as_secs_f64() * 1000.0;
                if engine == 0 {
                    fff_times.push(elapsed);
                } else {
                    rg_times.push(elapsed);
                }
                per_needle
                    .entry(needle)
                    .or_insert_with(|| [Vec::new(), Vec::new()])[engine]
                    .push(elapsed);
                if let Some(first) = &first_results {
                    if first != &results {
                        return Err(format!(
                            "engine mismatch for {needle:?}, trial {trial}, counts: first={:?}, second={:?}",
                            first.iter().map(Vec::len).collect::<Vec<_>>(),
                            results.iter().map(Vec::len).collect::<Vec<_>>()
                        ));
                    }
                } else {
                    first_results = Some(results.clone());
                }
                for (worktree, hits) in results.iter().enumerate() {
                    if needle == "pub fn " {
                        if hits.is_empty() {
                            return Err(format!("real query found no hits in worktree {worktree}"));
                        }
                        if trial == 0 && engine == 0 {
                            real_query_hits.push(hits.len());
                        }
                        continue;
                    }
                    let count = if needle.contains("common") {
                        size
                    } else if needle.contains("rare") {
                        1
                    } else if needle.contains("missing") {
                        0
                    } else if needle.contains(&format!("marker_{worktree}_")) {
                        1
                    } else {
                        0
                    };
                    let corpus_hits = hits
                        .iter()
                        .filter(|(path, _)| path.starts_with("search_mcp_benchmark_corpus/"))
                        .count();
                    if corpus_hits != count
                        || hits.iter().any(|(path, line)| {
                            path.starts_with("search_mcp_benchmark_corpus/")
                                && *line != if needle.contains("rare") { 3 } else { 1 }
                        })
                    {
                        return Err(format!(
                            "unexpected fixture results for {needle:?} in worktree {worktree}: expected {count}, found {corpus_hits} or wrong line numbers"
                        ));
                    }
                }
            }
        }
    }
    let per_needle: std::collections::BTreeMap<_, _> = per_needle.into_iter().map(|(needle, times)| (needle, json!({"fff_p50": percentile(&times[0], 50), "ripgrep_p50": percentile(&times[1], 50)}))).collect();
    println!(
        "{}",
        json!({
            "worktrees": roots.len(), "corpus_files_per_worktree": size, "trials": trials,
            "queries_per_trial": needles.len(), "cold_index_concurrent_ms": cold_ms,
            "warm_concurrent_ms": {
                "fff": {"p50": percentile(&fff_times, 50), "p95": percentile(&fff_times, 95)},
                "ripgrep_crates": {"p50": percentile(&rg_times, 50), "p95": percentile(&rg_times, 95)}
            },
            "per_needle_p50_ms": per_needle,
            "real_query_hits_per_worktree": real_query_hits,
            "ripgrep_workers_per_worktree": 4,
            "parity": true
        })
    );
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
