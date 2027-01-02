mod agent;
mod cache;
mod query;
mod review;
mod review_fields;
mod review_rules;

use cache::Cache;
use serde_json::{Value, json};
use std::io::{self, BufRead, Read, Write};
use std::path::PathBuf;
use std::sync::{Mutex, mpsc};

const MAX_REQUEST_BYTES: u64 = 256 * 1024;
// A single manifest may need hundreds of structured attestations. Never
// enqueue oversized documents: the normal worker queue stays bounded.
const MAX_COVERAGE_BYTES: u64 = 2 * 1024 * 1024;
const MIN_METADATA_BYTES: usize = 64 * 1024;

struct Config {
    roots: Vec<PathBuf>,
    max_indexes: usize,
    memory_budget: u64,
    response_bytes: usize,
    workers: usize,
}

impl Config {
    fn parse() -> Result<Self, String> {
        let mut config = Self {
            roots: Vec::new(),
            max_indexes: 4,
            memory_budget: 128 * 1024 * 1024,
            response_bytes: 32 * 1024,
            workers: 4,
        };
        let mut args = std::env::args_os().skip(1);
        while let Some(arg) = args.next() {
            let name = arg.to_str().ok_or("invalid flag")?;
            let value = args.next().ok_or_else(|| format!("missing {name} value"))?;
            let number = |min, max| {
                value
                    .to_str()
                    .and_then(|value| value.parse::<u64>().ok())
                    .filter(|value| (min..=max).contains(value))
                    .ok_or_else(|| format!("{name} must be an integer between {min} and {max}"))
            };
            match name {
                "--root" => {
                    let root = PathBuf::from(value);
                    if !root.is_absolute() {
                        return Err("--root must be absolute".into());
                    }
                    let root = root
                        .canonicalize()
                        .map_err(|error| format!("invalid --root: {error}"))?;
                    if !root.is_dir() {
                        return Err("--root must be a directory".into());
                    }
                    config.roots.push(root);
                }
                "--max-indexes" => config.max_indexes = number(1, 64)? as usize,
                "--memory-budget-bytes" => {
                    config.memory_budget = number(1, 64 * 1024 * 1024 * 1024)?
                }
                "--max-response-bytes" => {
                    config.response_bytes = number(512, 16 * 1024 * 1024)? as usize
                }
                "--workers" => config.workers = number(1, 32)? as usize,
                _ => return Err(format!("unknown flag {name}")),
            }
        }
        if config.roots.is_empty() {
            return Err("at least one --root is required".into());
        }
        Ok(config)
    }
}

struct Server {
    cache: Cache,
    response_bytes: usize,
    workers: usize,
}

impl Server {
    fn request(&self, request: Value) -> Option<Value> {
        let id = request.get("id").cloned();
        let method = request.get("method").and_then(Value::as_str);
        if id.is_none() && method.is_some() {
            return None;
        }
        let id = id.unwrap_or(Value::Null);
        let id_valid = id.is_null()
            || id.is_number()
            || id
                .as_str()
                .is_some_and(|id| id.len() <= 128 && !id.chars().any(char::is_control));
        if request.get("jsonrpc") != Some(&json!("2.0")) || method.is_none() || !id_valid {
            return Some(error(Value::Null, -32600, "Invalid Request"));
        }
        let result = match method.unwrap() {
            "initialize" => json!({
                "protocolVersion": "2024-11-05",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "search-mcp", "version": env!("CARGO_PKG_VERSION")}
            }),
            "ping" => json!({}),
            "tools/list" => query::tools(),
            "tools/call" => {
                let params = &request["params"];
                let Some(name) = params["name"].as_str().filter(|name| query::known(name)) else {
                    return Some(error(id, -32602, "Unknown tool"));
                };
                match query::call(
                    &self.cache,
                    name,
                    &params["arguments"],
                    self.response_bytes,
                    self.workers,
                ) {
                    Ok(value) => json!({"content": [{"type": "text", "text": value.to_string()}]}),
                    Err(message) => {
                        json!({"content": [{"type": "text", "text": message}], "isError": true})
                    }
                }
            }
            _ => return Some(error(id, -32601, "Method not found")),
        };
        Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
    }
}

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn write_response(stdout: &Mutex<io::Stdout>, value: Value, limit: usize) -> io::Result<()> {
    let limit = if value
        .get("result")
        .and_then(|result| result.get("tools"))
        .is_some()
    {
        limit.max(MIN_METADATA_BYTES)
    } else {
        limit
    };
    let mut buffer = serde_json::to_vec(&value)?;
    if buffer.len() >= limit {
        buffer = serde_json::to_vec(&error(
            value["id"].clone(),
            -32001,
            "Response exceeds configured byte limit",
        ))?;
        if buffer.len() >= limit {
            buffer = serde_json::to_vec(&error(
                Value::Null,
                -32001,
                "Response exceeds configured byte limit",
            ))?;
        }
    }
    buffer.push(b'\n');
    let mut stdout = stdout
        .lock()
        .map_err(|_| io::Error::other("response writer poisoned"))?;
    stdout.write_all(&buffer)?;
    stdout.flush()
}

fn run(server: Server) -> io::Result<()> {
    let stdout = Mutex::new(io::stdout());
    let (queue, receiver) = mpsc::sync_channel(server.workers * 4);
    let receiver = Mutex::new(receiver);

    std::thread::scope(|scope| {
        let mut workers = Vec::new();
        for _ in 0..server.workers {
            let (receiver, server, stdout) = (&receiver, &server, &stdout);
            workers.push(scope.spawn(move || -> io::Result<()> {
                loop {
                    let request = receiver
                        .lock()
                        .map_err(|_| io::Error::other("request queue poisoned"))?
                        .recv();
                    let Ok(request) = request else {
                        return Ok(());
                    };
                    if let Some(response) = server.request(request) {
                        write_response(stdout, response, server.response_bytes)?;
                    }
                }
            }));
        }
        let input_result = read_requests(&server, &queue, &stdout);
        drop(queue);
        for worker in workers {
            worker
                .join()
                .map_err(|_| io::Error::other("search worker panicked"))??;
        }
        input_result
    })
}

fn read_requests(
    server: &Server,
    queue: &mpsc::SyncSender<Value>,
    stdout: &Mutex<io::Stdout>,
) -> io::Result<()> {
    let stdin = io::stdin();
    let mut stdin = stdin.lock();
    let mut line = Vec::new();
    loop {
        line.clear();
        let bytes = stdin
            .by_ref()
            .take(MAX_COVERAGE_BYTES)
            .read_until(b'\n', &mut line)?;
        if bytes == 0 {
            return Ok(());
        }
        if bytes as u64 == MAX_COVERAGE_BYTES && line.last() != Some(&b'\n') {
            stdin.skip_until(b'\n')?;
            write_response(
                stdout,
                error(Value::Null, -32700, "Request exceeds maximum size"),
                server.response_bytes,
            )?;
            continue;
        }
        let Ok(request) = serde_json::from_slice::<Value>(&line) else {
            write_response(
                stdout,
                error(Value::Null, -32700, "Parse error"),
                server.response_bytes,
            )?;
            continue;
        };
        let method = request["method"].as_str();
        let tool = request["params"]["name"].as_str();
        if bytes as u64 > MAX_REQUEST_BYTES {
            let response = if method == Some("tools/call")
                && matches!(tool, Some("review_coverage" | "review_finalize"))
            {
                server.request(request)
            } else {
                Some(error(Value::Null, -32700, "Request exceeds maximum size"))
            };
            if let Some(response) = response {
                write_response(stdout, response, server.response_bytes)?;
            }
            continue;
        }
        if request.get("id").is_some()
            && method == Some("tools/call")
            && tool != Some("search_status")
        {
            if let Err(mpsc::TrySendError::Full(request)) = queue.try_send(request) {
                let id = request.get("id").cloned().unwrap_or(Value::Null);
                write_response(
                    stdout,
                    error(id, -32000, "Search queue is full"),
                    server.response_bytes,
                )?;
            }
        } else if let Some(response) = server.request(request) {
            write_response(stdout, response, server.response_bytes)?;
        }
    }
}

fn main() -> io::Result<()> {
    let command = std::env::args_os().nth(1);
    match command.as_deref().and_then(|s| s.to_str()) {
        Some("--version" | "-V") => {
            println!(
                "search-mcp {} ({})",
                env!("CARGO_PKG_VERSION"),
                env!("SEARCH_MCP_BUILD_DATE")
            );
            return Ok(());
        }
        Some("agent") => return agent::run(),
        _ => {}
    }
    let config =
        Config::parse().map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    run(Server {
        cache: Cache::new(config.roots, config.max_indexes, config.memory_budget),
        response_bytes: config.response_bytes,
        workers: config.workers,
    })
}
