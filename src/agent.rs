use std::env;
use std::io::{self, Error};
use std::path::PathBuf;
use std::process::Command;

const USAGE: &str = "Usage: search-mcp agent install <codex|opencode|opencode-v1> --root ABS [--root ABS ...] [--force]";

fn setting(name: &str) -> Option<PathBuf> {
    env::var_os(name)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

pub fn run() -> io::Result<()> {
    let mut args = env::args_os().skip(2);
    let verb = args.next();
    let client = args.next();
    if verb.as_deref() != Some("install".as_ref()) || client.is_none() {
        return Err(Error::other(USAGE));
    }
    let client = client.as_deref().and_then(|s| s.to_str()).unwrap_or("");
    if matches!(client, "--help" | "-h") {
        println!("{USAGE}");
        return Ok(());
    }
    let home = setting("HOME")
        .or_else(env::home_dir)
        .ok_or_else(|| Error::other("Missing home directory"))?;
    let (config, skills) = match client {
        "codex" => (
            setting("CODEX_CONFIG").unwrap_or_else(|| {
                setting("CODEX_HOME")
                    .unwrap_or_else(|| home.join(".codex"))
                    .join("config.toml")
            }),
            setting("CODEX_SKILLS_DIR").unwrap_or_else(|| home.join(".agents/skills")),
        ),
        "opencode" | "opencode-v1" => {
            let dir = home.join(".config/opencode");
            let config = if let Some(path) = setting("OPENCODE_CONFIG") {
                path
            } else {
                let json = dir.join("opencode.json");
                let jsonc = dir.join("opencode.jsonc");
                match (json.try_exists()?, jsonc.try_exists()?) {
                    (true, true) => {
                        return Err(Error::other("Set OPENCODE_CONFIG to select JSON or JSONC"));
                    }
                    (false, true) => jsonc,
                    _ => json,
                }
            };
            (
                config,
                setting("OPENCODE_SKILLS_DIR").unwrap_or_else(|| dir.join("skills")),
            )
        }
        _ => return Err(Error::other(USAGE)),
    };
    let server = env::current_exe()?.canonicalize()?;
    let installer = server.with_file_name(format!("search-mcp-install{}", env::consts::EXE_SUFFIX));
    let mut command = Command::new(installer);
    command
        .arg(client)
        .arg("--config")
        .arg(config)
        .arg("--skills-dir")
        .arg(skills)
        .arg("--server")
        .arg(server);
    let mut rooted = false;
    while let Some(flag) = args.next() {
        match flag.to_str() {
            Some("--root") => {
                command
                    .arg(flag)
                    .arg(args.next().ok_or_else(|| Error::other(USAGE))?);
                rooted = true;
            }
            Some("--force") => {
                command.arg(flag);
            }
            _ => return Err(Error::other(USAGE)),
        }
    }
    if !rooted {
        return Err(Error::other(USAGE));
    }
    if !command.arg("--apply").status()?.success() {
        return Err(Error::other("Agent installation failed"));
    }
    println!("Reload {client} to use search-mcp.");
    Ok(())
}
