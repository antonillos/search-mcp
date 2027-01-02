#[path = "stdio/review_benchmark.rs"]
mod review_benchmark;
#[cfg(unix)]
#[path = "stdio/review_protocol.rs"]
mod review_protocol;

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

#[test]
fn prints_version_without_root() {
    for flag in ["--version", "-V"] {
        let output = Command::new(env!("CARGO_BIN_EXE_search-mcp"))
            .arg(flag)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            concat!(
                "search-mcp ",
                env!("CARGO_PKG_VERSION"),
                " (",
                env!("SEARCH_MCP_BUILD_DATE"),
                ")"
            )
        );
    }
}

struct Client {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Client {
    fn new(root: &Path) -> Self {
        Self::with_flags(root, &[])
    }

    fn with_flags(root: &Path, flags: &[&str]) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_search-mcp"))
            .arg("--root")
            .arg(root)
            .args(flags)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        Self {
            child,
            input,
            output,
        }
    }

    fn send(&mut self, value: Value) {
        writeln!(self.input, "{value}").unwrap();
        self.input.flush().unwrap();
    }

    fn request(&mut self, value: Value) -> Value {
        self.send(value);
        self.receive().0
    }

    fn receive(&mut self) -> (Value, usize) {
        let mut line = String::new();
        let size = self.output.read_line(&mut line).unwrap();
        assert_ne!(size, 0);
        (serde_json::from_str(&line).unwrap(), size)
    }

    fn call(&mut self, name: &str, args: Value) -> Value {
        self.request(call_request(1, name, args))
    }

    fn search(&mut self, id: u64, directory: &Path, literal: &str, extra: Value) -> Value {
        let mut args = json!({"directory": directory, "literal": literal});
        args.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        self.request(json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": {"name": "search_text", "arguments": args}}))
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn payload(response: &Value) -> Value {
    serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
}

#[test]
fn stdio_identity_scope_and_checkout_switches() {
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let first = root.path().join("first");
    let second = root.path().join("second");
    std::fs::create_dir(&first).unwrap();
    std::fs::create_dir(&second).unwrap();
    std::fs::create_dir(first.join(".git")).unwrap();
    std::fs::write(second.join(".git"), "gitdir: ../metadata\n").unwrap();
    std::fs::write(first.join("a.txt"), "needle first\nneedle again\n").unwrap();
    std::fs::write(second.join("b.txt"), "needle second\n").unwrap();
    std::fs::write(outside.path().join("secret.txt"), "needle\n").unwrap();
    let mut client = Client::new(root.path());

    let init = client.request(json!({"jsonrpc":"2.0","id":1,"method":"initialize",
        "params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}));
    assert_eq!(init["id"], 1);
    assert_eq!(init["result"]["serverInfo"]["name"], "search-mcp");
    client.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    let ping = client.request(json!({"jsonrpc":"2.0","id":2,"method":"ping"}));
    assert_eq!(ping["id"], 2);
    let list = client.request(json!({"jsonrpc":"2.0","id":3,"method":"tools/list"}));
    assert_eq!(list["result"]["tools"][0]["name"], "search_text");

    let denied = client.search(4, outside.path(), "needle", json!({}));
    assert_eq!(denied["result"]["isError"], true);
    let a = payload(&client.search(5, &first, "needle", json!({"limit": 1})));
    assert_eq!(a["results"], json!([{"path":"a.txt","line":1}]));
    assert_eq!(a["truncated"], true);
    let b = payload(&client.search(6, &second, "needle", json!({})));
    assert_eq!(b["results"], json!([{"path":"b.txt","line":1}]));
    let a_again = payload(&client.search(7, &first, "needle", json!({})));
    assert_eq!(a_again["results"].as_array().unwrap().len(), 2);

    std::fs::write(first.join("a.txt"), "changed\n").unwrap();
    let refreshed = payload(&client.search(8, &first, "needle", json!({"refresh": true})));
    assert_eq!(refreshed["results"], json!([]));

    let old = root.path().join("old");
    std::fs::rename(&first, &old).unwrap();
    std::fs::create_dir(&first).unwrap();
    std::fs::create_dir(first.join(".git")).unwrap();
    std::fs::write(first.join("new.txt"), "needle replacement\n").unwrap();
    let replacement = payload(&client.search(9, &first, "needle", json!({})));
    assert_eq!(replacement["results"], json!([{"path":"new.txt","line":1}]));

    let not_checkout = root.path().join("not-checkout");
    std::fs::create_dir(&not_checkout).unwrap();
    assert_eq!(
        client.search(10, &not_checkout, "needle", json!({}))["result"]["isError"],
        true
    );
}

#[cfg(unix)]
#[test]
fn rejects_symlink_escape() {
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let link = root.path().join("escape");
    std::os::unix::fs::symlink(outside.path(), &link).unwrap();
    let mut client = Client::new(root.path());
    let response = client.search(1, &link, "needle", json!({}));
    assert_eq!(response["result"]["isError"], true);
}

fn call_request(id: u64, name: &str, args: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":"tools/call",
        "params":{"name":name,"arguments":args}})
}

fn checkout(root: &Path, name: &str) -> std::path::PathBuf {
    let path = root.join(name);
    std::fs::create_dir(&path).unwrap();
    std::fs::create_dir(path.join(".git")).unwrap();
    path.canonicalize().unwrap()
}

#[test]
fn filters_finds_fuzzy_paths_and_returns_literal_or_in_supported_modes() {
    let root = tempfile::tempdir().unwrap();
    let path = checkout(root.path(), "project");
    std::fs::create_dir(path.join("src")).unwrap();
    std::fs::write(
        path.join("src/service.rs"),
        "before\nfirst .x [y]\nafter\nsecond [y]\n",
    )
    .unwrap();
    std::fs::write(path.join("src/service_test.rs"), ".x\n").unwrap();
    std::fs::write(path.join("notes.txt"), "[y]\n").unwrap();
    let mut client = Client::new(root.path());
    let modes = |mode: &str| {
        json!({"directory":path,"literals":[".x","[y]",".x"],
        "include":["**/*.rs"],"exclude":["**/*_test.rs"],"mode":mode,"context":1})
    };
    let files = payload(&client.call("multi_grep", modes("files")));
    assert_eq!(files["results"], json!([{"path":"src/service.rs"}]));
    let count = payload(&client.call("multi_grep", modes("count")));
    assert_eq!(
        count["results"],
        json!([{"path":"src/service.rs","count":2}])
    );
    let contexts = payload(&client.call("multi_grep", modes("context")));
    let hits = contexts["results"].as_array().unwrap();
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0]["text"], "first .x [y]");
    assert_eq!(hits[0]["context_before"], json!(["before"]));
    assert_eq!(hits[0]["context_after"], json!(["after"]));
    let found = payload(&client.call(
        "find_files",
        json!({
            "directory":path,"query":"srvc","include":["**/*.rs"],"exclude":["**/*_test.rs"]
        }),
    ));
    assert_eq!(found["results"], json!([{"path":"src/service.rs"}]));
    let invalid = client.call(
        "grep",
        json!({"directory":path,"literal":".x","include":["["]}),
    );
    assert_eq!(invalid["result"]["isError"], true);
}

#[test]
fn compact_format_preserves_rows_context_counts_and_limits() {
    let root = tempfile::tempdir().unwrap();
    let path = checkout(root.path(), "project");
    std::fs::write(
        path.join("a.txt"),
        "before\nneedle \"one\"\nneedle two\nafter\n",
    )
    .unwrap();
    std::fs::write(path.join("b.txt"), "needle three\n").unwrap();
    let mut client = Client::new(root.path());
    let args = |mode: &str| json!({"directory":path,"literal":"needle","format":"compact","mode":mode,"context":1});
    let matches = payload(&client.call("grep", args("matches")));
    assert_eq!(
        matches["results"],
        json!([
            [
                "a.txt",
                [[2, "needle \"one\"", false], [3, "needle two", false]]
            ],
            ["b.txt", [[1, "needle three", false]]]
        ])
    );
    assert_eq!(matches["truncated"], false);
    assert!(matches.get("warning").is_none());
    let context = payload(&client.call("grep", args("context")));
    assert_eq!(
        context["results"][0][1][0],
        json!([2, "needle \"one\"", ["before"], ["needle two"], false])
    );
    let counts = payload(&client.call("grep", args("count")));
    assert_eq!(counts["results"], json!([["a.txt", 2], ["b.txt", 1]]));
    let files = payload(&client.call("grep", args("files")));
    assert_eq!(files["results"], json!(["a.txt", "b.txt"]));
    let found = payload(&client.call(
        "find_files",
        json!({"directory":path,"query":"a.txt","format":"compact"}),
    ));
    assert_eq!(found["results"][0], "a.txt");
    let limited = payload(&client.call(
        "multi_grep",
        json!({"directory":path,"literals":["needle","two"],"format":"compact","limit":2}),
    ));
    assert_eq!(limited["truncated"], true);
    assert_eq!(limited["results"][0][1].as_array().unwrap().len(), 2);
    let invalid = client.call(
        "grep",
        json!({"directory":path,"literal":"needle","format":"wrong"}),
    );
    assert_eq!(invalid["result"]["isError"], true);
}

#[test]
fn rust_symbols_distinguish_definitions_and_candidate_references() {
    let root = tempfile::tempdir().unwrap();
    let path = checkout(root.path(), "project");
    std::fs::write(
        path.join("a.rs"),
        "struct Widget;\nfn Widget() {}\nfn run() { Widget(); let s = \"Widget\"; }\n// Widget\n",
    )
    .unwrap();
    std::fs::write(path.join("b.rs"), "fn run() { Widget(); }\n").unwrap();
    std::fs::write(path.join("other.txt"), "Widget\n").unwrap();
    let mut client = Client::new(root.path());
    let args = json!({"directory":path,"name":"Widget","include":["a.rs"]});
    let result = payload(&client.call("search_symbols", args.clone()));
    assert_eq!(
        result["results"],
        json!([
            {"path":"a.rs","line":1,"column":8,"kind":"definition"},
            {"path":"a.rs","line":2,"column":4,"kind":"definition"},
            {"path":"a.rs","line":3,"column":12,"kind":"candidate_reference"}
        ])
    );
    assert_eq!(result["truncated"], false);
    let mut small = Client::with_flags(root.path(), &["--max-response-bytes", "512"]);
    small.send(call_request(
        10,
        "search_symbols",
        json!({"directory":path,"name":"Widget","limit":100}),
    ));
    let (response, bytes) = small.receive();
    assert!(bytes <= 512);
    assert_eq!(payload(&response)["truncated"], true);
    let limited = payload(&client.call(
        "search_symbols",
        json!({"directory":path,"name":"Widget","limit":1}),
    ));
    assert_eq!(limited["truncated"], true);
    assert_eq!(limited["results"].as_array().unwrap().len(), 1);
    assert_eq!(
        client.call("search_symbols", json!({"directory":path,"name":""}))["result"]["isError"],
        true
    );
    std::fs::write(path.join("a.rs"), "fn new_name() {}\n").unwrap();
    let refreshed = payload(&client.call(
        "search_symbols",
        json!({"directory":path,"name":"Widget","include":["a.rs"],"refresh":true}),
    ));
    assert_eq!(refreshed["results"], json!([]));
}

#[test]
fn symbol_result_fits_minimum_response_budget() {
    let root = tempfile::tempdir().unwrap();
    let path = checkout(root.path(), "project");
    let (filename, expected) = (1..=250)
        .find_map(|length| {
            let filename = format!("{}.rs", "a".repeat(length));
            let item = json!({"path":filename,"line":1,"column":4,"kind":"definition"});
            (serde_json::to_string(&item.to_string()).unwrap().len() == 255)
                .then_some((filename, item))
        })
        .unwrap();
    std::fs::write(path.join(filename), "fn target() {}\n").unwrap();
    let mut client = Client::with_flags(root.path(), &["--max-response-bytes", "512"]);
    client.send(call_request(
        10,
        "search_symbols",
        json!({"directory":path,"name":"target"}),
    ));
    let (response, bytes) = client.receive();
    assert!(bytes <= 512);
    let response = payload(&response);
    assert_eq!(response["results"], json!([expected]));
    assert_eq!(response["truncated"], false);
}

#[test]
fn scoped_status_tracks_refresh_and_eviction() {
    let root = tempfile::tempdir().unwrap();
    let first = checkout(root.path(), "first");
    let second = checkout(root.path(), "second");
    let outside = tempfile::tempdir().unwrap();
    let mut client = Client::with_flags(root.path(), &["--max-indexes", "1"]);
    let denied = client.call("search_status", json!({"directory":outside.path()}));
    assert_eq!(denied["result"]["isError"], true);

    let args = json!({"directory":first});
    let cold = payload(&client.call("search_status", args.clone()));
    assert_eq!(cold["covered"], true);
    assert_eq!(cold["index_state"], "not_cached");
    assert_eq!(cold["indexes"], json!([]));
    assert_eq!(cold["index_builds"], 0);

    for generation in 1..=2 {
        let options = json!({"refresh": generation == 2});
        payload(&client.search(generation, &first, "needle", options));
        let ready = payload(&client.call("search_status", args.clone()));
        assert_eq!(ready["index_state"], "ready");
        assert_eq!(ready["generation"], generation);
        assert!(ready["last_built_at"].as_str().unwrap().ends_with('Z'));
        assert!(ready["index_age_seconds"].is_u64());
        assert_eq!(ready["last_built_at"], ready["indexes"][0]["last_built_at"]);
    }

    payload(&client.search(3, &second, "needle", json!({})));
    let evicted = payload(&client.call("search_status", args));
    assert_eq!(evicted["index_evictions"], 1);
    assert_eq!(evicted["covered"], true);
    assert_eq!(evicted["index_state"], "not_cached");
    assert_eq!(evicted["last_built_at"], Value::Null);
}

#[test]
fn multiplexes_ids_and_single_flights_one_checkout() {
    let root = tempfile::tempdir().unwrap();
    let first = checkout(root.path(), "first");
    let second = checkout(root.path(), "second");
    std::fs::write(first.join("a.txt"), "needle\n").unwrap();
    std::fs::write(second.join("b.txt"), "needle\n").unwrap();
    let mut client = Client::new(root.path());
    for (id, path) in [(1, &first), (2, &first), (3, &second), (4, &second)] {
        client.send(call_request(
            id,
            "search_text",
            json!({"directory":path,"literal":"needle"}),
        ));
    }
    let mut ids = Vec::new();
    for _ in 0..4 {
        let (response, _) = client.receive();
        let id = response["id"].as_u64().unwrap();
        ids.push(id);
        let expected = if id <= 2 { "a.txt" } else { "b.txt" };
        assert_eq!(payload(&response)["results"][0]["path"], expected);
    }
    ids.sort_unstable();
    assert_eq!(ids, [1, 2, 3, 4]);
    let status = payload(&client.call("search_status", json!({})));
    let identity = &status["runtimeIdentity"];
    assert_eq!(identity["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(
        identity["revision"].as_str(),
        option_env!("SEARCH_MCP_REVISION")
    );
    assert_eq!(
        identity["skillsFingerprint"],
        env!("SEARCH_MCP_SKILLS_FINGERPRINT")
    );
    assert_eq!(identity["skillsFingerprint"].as_str().unwrap().len(), 64);
    assert_eq!(identity["capabilitiesVersion"], 6);
    assert_eq!(status["index_builds"], 2);
    assert_eq!(status["active_indexes"], 2);
}

#[test]
fn compact_groups_escaped_hits_within_response_budget() {
    let root = tempfile::tempdir().unwrap();
    let path = checkout(root.path(), "project");
    let line = "needle \"quoted\" \\ path\n";
    std::fs::write(path.join("data.txt"), line.repeat(80)).unwrap();
    let mut client = Client::with_flags(root.path(), &["--max-response-bytes", "1024"]);
    client.send(call_request(
        1,
        "grep",
        json!({"directory":path,"literal":"needle","format":"compact","limit":100}),
    ));
    let (response, bytes) = client.receive();
    assert!(bytes <= 1024);
    let response = payload(&response);
    assert_eq!(response["truncated"], true);
    let groups = response["results"].as_array().unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0][0], "data.txt");
    let rows = groups[0][1].as_array().unwrap();
    assert!(!rows.is_empty() && rows.len() < 80);
    for (index, row) in rows.iter().enumerate() {
        assert_eq!(row, &json!([index + 1, line.trim_end(), false]));
    }
}

#[test]
fn enforces_response_and_index_admission_budgets() {
    let root = tempfile::tempdir().unwrap();
    let path = checkout(root.path(), "project");
    let file = path.join("data.txt");
    std::fs::write(&file, format!("needle {}\n", "é".repeat(200)).repeat(40)).unwrap();
    let mut client = Client::with_flags(
        root.path(),
        &["--max-response-bytes", "1024", "--max-indexes", "1"],
    );
    let list = client.request(json!({"jsonrpc":"2.0","id":100,"method":"tools/list"}));
    let tools: Vec<_> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        tools,
        [
            "search_text",
            "find_files",
            "grep",
            "multi_grep",
            "search_symbols",
            "search_status",
            "review_inventory",
            "review_risk_patterns",
            "review_scenarios",
            "review_coverage",
            "review_finalize",
            "review_start",
            "review_next",
            "review_record",
            "review_finish",
        ]
    );
    client.send(call_request(
        1,
        "grep",
        json!({"directory":path,"literal":"needle"}),
    ));
    let (response, bytes) = client.receive();
    assert!(bytes <= 1024);
    let response = payload(&response);
    assert_eq!(response["truncated"], true);
    assert_eq!(
        response["warning"],
        "Content search skips files larger than 10 MiB; results may be incomplete."
    );
    assert!(!response["results"].as_array().unwrap().is_empty());
    client.send(call_request(
        2,
        "grep",
        json!({"directory":path,"literal":"needle","format":"compact"}),
    ));
    let (compact, bytes) = client.receive();
    assert!(bytes <= 1024);
    let compact = payload(&compact);
    assert_eq!(compact["truncated"], true);
    assert!(compact.get("warning").is_none());
    assert!(!compact["results"][0][1].as_array().unwrap().is_empty());
    let status = payload(&client.call("search_status", json!({"directory":path})));
    assert_eq!(status["index_capacity"], 1);
    assert_eq!(status["max_response_bytes"], 1024);
    let mut small = Client::with_flags(root.path(), &["--memory-budget-bytes", "100"]);
    let denied = small.search(1, &path, "needle", json!({}));
    assert_eq!(denied["result"]["isError"], true);
    assert!(
        denied["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("admission budget")
    );
}
