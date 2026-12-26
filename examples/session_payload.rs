use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.len() == 1 {
        let text = std::fs::read_to_string(&args[0])?;
        let tokenizer = tiktoken_rs::o200k_base()?;
        println!(
            "{}",
            json!({"tokens": tokenizer.encode_ordinary(&text).len()})
        );
        return Ok(());
    }
    if args.len() != 4 {
        return Err("usage: session_payload <server> <directory> <literal> <include>".into());
    }
    let mut child = Command::new(&args[0])
        .arg("--root")
        .arg(&args[1])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()?;
    let request = json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": "grep", "arguments": {
            "directory": args[1], "literal": args[2], "include": [args[3]],
            "mode": "matches", "format": "compact"
        }}
    });
    let mut input = child.stdin.take().ok_or("missing server stdin")?;
    writeln!(input, "{request}")?;
    drop(input);
    let mut response = String::new();
    BufReader::new(child.stdout.take().ok_or("missing server stdout")?).read_line(&mut response)?;
    if !child.wait()?.success() {
        return Err("search server failed".into());
    }
    let response: Value = serde_json::from_str(&response)?;
    if response["result"]["isError"] == true {
        return Err(format!("search failed: {response}").into());
    }
    let search = response["result"]["content"][0]["text"]
        .as_str()
        .ok_or("missing search text")?;
    let tokenizer = tiktoken_rs::o200k_base()?;
    let count = |text: &str| tokenizer.encode_ordinary(text).len();
    println!(
        "{}",
        json!({
            "search_mcp_text": search, "search_mcp_tokens": count(search)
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
