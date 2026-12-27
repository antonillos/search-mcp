use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use toml_edit::{Array, DocumentMut, Item, Table, TableLike, value};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const SKILL: &str = include_str!("../../skills/search-mcp/SKILL.md");
const USAGE: &str = "Usage: search-mcp-install <codex|opencode|opencode-v1> --config ABS --skills-dir ABS --server ABS [--root ABS ...] [--fallback-client CLIENT --fallback-config ABS] [--apply]\n       search-mcp-install skills --skills-dir ABS --apply";

#[derive(Clone, Copy)]
enum Client {
    Codex,
    OpenCode,
    OpenCodeV1,
}

struct Options {
    client: Client,
    config: PathBuf,
    skill: PathBuf,
    server: String,
    roots: Vec<String>,
    apply: bool,
    fallback: Option<(Client, PathBuf)>,
    force: bool,
}

impl Options {
    fn parse(mut args: impl Iterator<Item = String>) -> Result<Self> {
        let client = match args.next().as_deref() {
            Some("codex") => Client::Codex,
            Some("opencode") => Client::OpenCode,
            Some("opencode-v1") => Client::OpenCodeV1,
            _ => return Err(USAGE.into()),
        };
        let mut paths = BTreeMap::new();
        let mut roots = Vec::new();
        let mut apply = false;
        let mut force = false;

        let mut fallback_client = None;
        while let Some(flag) = args.next() {
            if flag == "--apply" && !apply {
                apply = true;
                continue;
            }
            if flag == "--force" && !force {
                force = true;
                continue;
            }
            if flag == "--fallback-client" {
                if fallback_client.is_some() {
                    return Err("Repeated argument --fallback-client".into());
                }
                fallback_client = Some(match args.next().as_deref() {
                    Some("codex") => Client::Codex,
                    Some("opencode") => Client::OpenCode,
                    Some("opencode-v1") => Client::OpenCodeV1,
                    _ => return Err("Invalid --fallback-client".into()),
                });
                continue;
            }
            if !matches!(
                flag.as_str(),
                "--config" | "--skills-dir" | "--server" | "--root" | "--fallback-config"
            ) {
                return Err(format!("Unexpected argument {flag}\n{USAGE}").into());
            }
            let argument = args
                .next()
                .ok_or_else(|| format!("{flag} requires a path"))?;
            let path = PathBuf::from(argument);
            if !path.is_absolute() {
                return Err(format!("{flag} requires an absolute path").into());
            }
            if flag == "--root" {
                let root = path.canonicalize()?;
                if !root.is_dir() {
                    return Err(format!("Root is not a directory: {}", root.display()).into());
                }
                roots.push(root.to_str().ok_or("Root must be UTF-8")?.to_owned());
            } else if paths.insert(flag.clone(), path).is_some() {
                return Err(format!("Repeated argument {flag}").into());
            }
        }
        let config = paths.remove("--config").ok_or("Missing --config")?;
        let extension = config.extension().and_then(|ext| ext.to_str());
        let supported = match client {
            Client::Codex => extension == Some("toml"),
            Client::OpenCode | Client::OpenCodeV1 => matches!(extension, Some("json" | "jsonc")),
        };
        if !supported {
            return Err(
                "Expected Codex TOML or OpenCode JSON/JSONC. Merge unsupported formats manually."
                    .into(),
            );
        }
        let skill = paths
            .remove("--skills-dir")
            .ok_or("Missing --skills-dir")?
            .join("search-mcp/SKILL.md");
        let binary = paths.remove("--server").ok_or("Missing --server")?;
        if !binary.is_file() {
            return Err(format!("Server binary is not a file: {}", binary.display()).into());
        }
        let server = binary
            .to_str()
            .ok_or("Server path must be UTF-8")?
            .to_owned();
        let fallback = match (fallback_client, paths.remove("--fallback-config")) {
            (Some(client), Some(config)) => Some((client, config)),
            (None, None) => None,
            _ => return Err("Both --fallback-client and --fallback-config are required".into()),
        };
        Ok(Self {
            client,
            config,
            skill,
            server,
            roots,
            apply,
            fallback,
            force,
        })
    }
}

fn merged_args(existing: &[String], roots: &[String]) -> Result<Vec<String>> {
    if !existing.len().is_multiple_of(2)
        || existing.chunks(2).any(|pair| match pair[0].as_str() {
            "--root" => !Path::new(&pair[1]).is_absolute(),
            "--workers" | "--max-indexes" | "--memory-budget-bytes" | "--max-response-bytes" => {
                pair[1].parse::<std::num::NonZeroU64>().is_err()
            }
            _ => true,
        })
    {
        return Err(
            "Existing search-mcp arguments are unsupported. Merge the roots manually.".into(),
        );
    }
    let mut args = existing.to_vec();
    for root in roots {
        if !args.chunks(2).any(|pair| {
            pair[0] == "--root"
                && (&pair[1] == root
                    || Path::new(&pair[1]).canonicalize().ok().as_deref() == Some(Path::new(root)))
        }) {
            args.extend(["--root".to_owned(), root.clone()]);
        }
    }
    Ok(args)
}

fn toml_table<'a>(parent: &'a mut dyn TableLike, key: &str) -> Result<&'a mut dyn TableLike> {
    if !parent.contains_key(key) {
        parent.insert(key, Item::Table(Table::new()));
    }
    parent
        .get_mut(key)
        .and_then(Item::as_table_like_mut)
        .ok_or_else(|| format!("Expected TOML table at {key}").into())
}

fn codex(source: &str, server: &str, roots: &[String]) -> Result<(String, Vec<String>)> {
    let mut doc: DocumentMut = source.parse()?;
    let servers = toml_table(doc.as_table_mut(), "mcp_servers")?;
    let exists = servers.contains_key("search-mcp");
    let entry = toml_table(servers, "search-mcp")?;
    if exists
        && (entry.get("command").and_then(Item::as_str) != Some(server)
            || entry.contains_key("url"))
    {
        return Err(
            "Existing Codex search-mcp registration uses another command or transport; use --force to migrate a local command".into(),
        );
    }
    let existing = match entry.get("args") {
        None => Vec::new(),
        Some(args) => args
            .as_array()
            .ok_or("Expected Codex search-mcp args array")?
            .iter()
            .map(|arg| {
                arg.as_str()
                    .map(str::to_owned)
                    .ok_or("Expected string in Codex search-mcp args")
            })
            .collect::<std::result::Result<Vec<_>, _>>()?,
    };
    let args = merged_args(&existing, roots)?;
    if exists && args == existing {
        return Ok((source.to_owned(), args));
    }
    if !exists {
        entry.insert("command", value(server));
    }
    let array: Array = args.iter().map(String::as_str).collect();
    entry.insert("args", value(array));
    Ok((doc.to_string(), args))
}

// Mask comments and trailing commas while keeping byte offsets in the original document.
fn mask_jsonc(source: &str) -> Result<String> {
    let mut masked = source.as_bytes().to_vec();
    let mut commas = Vec::new();
    let mut index = 0;
    while let Some(&byte) = masked.get(index) {
        match byte {
            b'"' => {
                index += 1;
                while let Some(&byte) = masked.get(index) {
                    index += 1;
                    if byte == b'"' {
                        break;
                    }
                    if byte == b'\\' {
                        index += 1;
                    }
                }
            }
            b'/' => {
                let tail = &masked[index + 1..];
                let end = match tail.first() {
                    Some(b'/') => {
                        index
                            + 1
                            + tail
                                .iter()
                                .position(|byte| matches!(byte, b'\n' | b'\r'))
                                .unwrap_or(tail.len())
                    }
                    Some(b'*') => {
                        index
                            + 4
                            + tail[1..]
                                .windows(2)
                                .position(|pair| pair == b"*/")
                                .ok_or("Unterminated JSONC comment")?
                    }
                    _ => return Err("Invalid JSONC comment".into()),
                };
                masked[index..end].fill(b' ');
                index = end;
            }
            b',' => {
                commas.push(index);
                index += 1;
            }
            _ => index += 1,
        }
    }
    for comma in commas.into_iter().rev() {
        let next = masked[comma + 1..]
            .iter()
            .find(|byte| !byte.is_ascii_whitespace());
        if matches!(next, Some(b'}' | b']')) {
            // Validate every comma against original punctuation, including consecutive commas.
            let previous = masked[..comma]
                .iter()
                .rfind(|byte| !byte.is_ascii_whitespace());
            if matches!(previous, Some(b',' | b'{' | b'[') | None) {
                return Err("Invalid trailing comma in JSONC".into());
            }
            masked[comma] = b' ';
        }
    }
    Ok(String::from_utf8(masked)?)
}

fn leading_space(text: &str) -> usize {
    text.len() - text.trim_start_matches([' ', '\t', '\r', '\n']).len()
}

fn json_token(source: &str, start: usize) -> Result<(Value, Range<usize>)> {
    let start = start + leading_space(&source[start..]);
    let mut stream = serde_json::Deserializer::from_str(&source[start..]).into_iter::<Value>();
    let token = stream
        .next()
        .ok_or("Unexpected end of OpenCode configuration")??;
    Ok((token, start..start + stream.byte_offset()))
}

// Keep unrelated settings, formatting and number spellings byte-for-byte.
fn json_field(source: &str, object: Range<usize>, key: &str) -> Result<Option<Range<usize>>> {
    if source.as_bytes()[object.start] != b'{' {
        return Err(format!("Expected JSON object containing {key}").into());
    }
    let mut offset = object.start + 1;
    let mut found = None;
    while offset < object.end {
        offset += leading_space(&source[offset..]);
        if source.as_bytes()[offset] == b'}' {
            break;
        }
        let (name, name_span) = json_token(source, offset)?;
        let colon = name_span.end + leading_space(&source[name_span.end..]);
        let (_, field) = json_token(source, colon + 1)?;
        if name.as_str() == Some(key) && found.replace(field.clone()).is_some() {
            return Err(format!("Duplicate OpenCode key {key}").into());
        }
        let separator = field.end + leading_space(&source[field.end..]);
        offset = separator + 1;
    }
    Ok(found)
}

fn insert_json(
    source: &mut String,
    parsed: &str,
    object: Range<usize>,
    key: &str,
    item: Value,
) -> Result<()> {
    let start = object.start + 1;
    let contents = parsed[start..object.end - 1].trim_end();
    let comma = if contents.is_empty() { "" } else { "," };
    source.insert_str(
        start + contents.len(),
        &format!(
            "{comma}\n  {}: {}",
            serde_json::to_string(key)?,
            serde_json::to_string(&item)?
        ),
    );
    Ok(())
}

fn opencode(
    source: &str,
    server: &str,
    roots: &[String],
    v1: bool,
    jsonc: bool,
) -> Result<(String, Vec<String>)> {
    let mut document = if source.is_empty() {
        "{}\n".to_owned()
    } else {
        source.to_owned()
    };
    let parsed = if jsonc {
        mask_jsonc(&document)?
    } else {
        document.clone()
    };
    serde_json::from_str::<Value>(&parsed)
        .map_err(|error| format!("Invalid OpenCode configuration: {error}"))?;
    let (_, root) = json_token(&parsed, 0)?;
    let parent = match json_field(&parsed, root.clone(), "mcp")? {
        None => {
            let args = merged_args(&[], roots)?;
            let entry = json!({"search-mcp": {"type": "local", "command": command(server, &args)}});
            let mcp = if v1 { entry } else { json!({"servers": entry}) };
            insert_json(&mut document, &parsed, root, "mcp", mcp)?;
            return Ok((document, args));
        }
        Some(mcp) => {
            let servers = json_field(&parsed, mcp.clone(), "servers")?;
            match (v1, servers) {
                (true, Some(_)) => return Err("OpenCode configuration contains a V2 mcp.servers table".into()),
                (true, None) => mcp,
                (false, Some(servers)) => servers,
                (false, None) if parsed[mcp.clone()].trim_matches(['{', '}']).trim().is_empty() => {
                    let args = merged_args(&[], roots)?;
                    insert_json(&mut document, &parsed, mcp, "servers",
                        json!({"search-mcp": {"type": "local", "command": command(server, &args)}}))?;
                    return Ok((document, args));
                }
                (false, None) => return Err("Missing OpenCode mcp.servers. Select opencode-v1 for an existing V1 configuration.".into()),
            }
        }
    };
    let Some(entry) = json_field(&parsed, parent.clone(), "search-mcp")? else {
        let args = merged_args(&[], roots)?;
        insert_json(
            &mut document,
            &parsed,
            parent,
            "search-mcp",
            json!({"type": "local", "command": command(server, &args)}),
        )?;
        return Ok((document, args));
    };
    let transport =
        json_field(&parsed, entry.clone(), "type")?.ok_or("Missing OpenCode search-mcp type")?;
    let span =
        json_field(&parsed, entry, "command")?.ok_or("Missing OpenCode search-mcp command")?;
    let transport: String = serde_json::from_str(&parsed[transport])?;
    let existing: Vec<String> = serde_json::from_str(&parsed[span.clone()])?;
    if transport != "local" || existing.first().map(String::as_str) != Some(server) {
        return Err(
            "Existing OpenCode search-mcp registration uses another command or transport; use --force to migrate a local command".into(),
        );
    }
    let args = merged_args(&existing[1..], roots)?;
    if args != existing[1..] {
        let position = span.start + parsed[span.start..span.end - 1].trim_end().len();
        let appended = serde_json::to_string(&args[existing.len() - 1..])?;
        document.insert_str(position, &format!(",{}", &appended[1..appended.len() - 1]));
    }
    Ok((document, args))
}

fn command<'a>(server: &'a str, args: &'a [String]) -> Vec<&'a str> {
    std::iter::once(server)
        .chain(args.iter().map(String::as_str))
        .collect()
}

fn read_existing(path: &Path) -> Result<Option<String>> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => Ok(Some(fs::read_to_string(path)?)),
        Ok(_) => Err(format!("Expected a regular file at {}", path.display()).into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

struct Change {
    path: PathBuf,
    before: Option<String>,
    after: String,
}

impl Change {
    fn changed(&self) -> bool {
        self.before.as_deref() != Some(&self.after)
    }

    fn apply(&self) -> Result<()> {
        if !self.changed() {
            return Ok(());
        }
        if read_existing(&self.path)? != self.before {
            return Err(format!(
                "{} changed during installation. Preview again.",
                self.path.display()
            )
            .into());
        }
        fs::create_dir_all(
            self.path
                .parent()
                .ok_or("Destination needs a parent directory")?,
        )?;
        let temp = sidecar(
            &self.path,
            &format!(".search-mcp-tmp-{}", std::process::id()),
        )?;
        let file = new_private_file(&temp)?;
        let result = self.replace(file, &temp);
        if result.is_err() {
            let _ = fs::remove_file(&temp);
        }
        result
    }

    fn replace(&self, mut staged: File, temp: &Path) -> Result<()> {
        staged.write_all(self.after.as_bytes())?;
        if let Some(before) = &self.before {
            let perms = fs::metadata(&self.path)?.permissions();
            staged.set_permissions(perms)?;
            let backup = backup(&self.path, before)?;
            println!("Backup: {}", backup.display());
        }
        staged.sync_all()?;
        drop(staged);
        if read_existing(&self.path)? != self.before {
            return Err(format!(
                "{} changed during installation. Preview again.",
                self.path.display()
            )
            .into());
        }
        if self.before.is_none() {
            fs::hard_link(temp, &self.path)?;
            fs::remove_file(temp)?;
        } else {
            fs::rename(temp, &self.path)?;
        }
        Ok(())
    }
}

fn sidecar(path: &Path, suffix: &str) -> Result<PathBuf> {
    let mut name = path
        .file_name()
        .ok_or("Missing destination filename")?
        .to_os_string();
    name.push(suffix);
    Ok(path.with_file_name(name))
}

fn new_private_file(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

fn backup(path: &Path, before: &str) -> Result<PathBuf> {
    for number in 0..1000 {
        let path = sidecar(path, &format!(".search-mcp-backup-{number}"))?;
        match new_private_file(&path) {
            Ok(mut file) => {
                let result = file
                    .write_all(before.as_bytes())
                    .and_then(|()| file.sync_all());
                if let Err(error) = result {
                    drop(file);
                    let _ = fs::remove_file(&path);
                    return Err(error.into());
                }
                return Ok(path);
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
    }
    Err("Too many existing search-mcp backups".into())
}

fn render(
    client: Client,
    path: &Path,
    source: &str,
    server: &str,
    roots: &[String],
) -> Result<(String, Vec<String>)> {
    let jsonc = path.extension().and_then(|ext| ext.to_str()) == Some("jsonc");
    match client {
        Client::Codex => codex(source, server, roots),
        Client::OpenCode => opencode(source, server, roots, false, jsonc),
        Client::OpenCodeV1 => opencode(source, server, roots, true, jsonc),
    }
}

fn migrate_command(client: Client, path: &Path, source: &str, server: &str) -> Result<String> {
    match client {
        Client::Codex => {
            let mut doc: DocumentMut = source.parse()?;
            if let Some(entry) = doc
                .get_mut("mcp_servers")
                .and_then(Item::as_table_like_mut)
                .and_then(|servers| servers.get_mut("search-mcp"))
                .and_then(Item::as_table_like_mut)
            {
                if entry.contains_key("url") {
                    return Err("Cannot migrate remote Codex registration".into());
                }
                if entry.get("command").and_then(Item::as_str).is_none() {
                    return Err("Invalid Codex command".into());
                }
                if entry.get("command").and_then(Item::as_str) != Some(server) {
                    entry.insert("command", value(server));
                }
            }
            Ok(doc.to_string())
        }
        Client::OpenCode | Client::OpenCodeV1 => {
            if source.is_empty() {
                return Ok(source.to_owned());
            }
            let parsed = if path.extension().and_then(|e| e.to_str()) == Some("jsonc") {
                mask_jsonc(source)?
            } else {
                source.to_owned()
            };
            serde_json::from_str::<Value>(&parsed)?;
            let (_, root) = json_token(&parsed, 0)?;
            let Some(mcp) = json_field(&parsed, root, "mcp")? else {
                return Ok(source.to_owned());
            };
            let parent = match client {
                Client::OpenCode => match json_field(&parsed, mcp, "servers")? {
                    Some(v) => v,
                    None => return Ok(source.to_owned()),
                },
                _ => mcp,
            };
            let Some(entry) = json_field(&parsed, parent, "search-mcp")? else {
                return Ok(source.to_owned());
            };
            let transport = json_field(&parsed, entry.clone(), "type")?
                .ok_or("Missing OpenCode search-mcp type")?;
            if serde_json::from_str::<String>(&parsed[transport])? != "local" {
                return Err("Cannot migrate remote OpenCode registration".into());
            }
            let span = json_field(&parsed, entry, "command")?.ok_or("Missing OpenCode command")?;
            let (_, first) = json_token(&parsed, span.start + 1)?;
            let old: String = serde_json::from_str(&parsed[first.clone()])?;
            if old == server {
                return Ok(source.to_owned());
            }
            let mut updated = source.to_owned();
            updated.replace_range(first, &serde_json::to_string(server)?);
            Ok(updated)
        }
    }
}

fn install(options: Options) -> Result<()> {
    let config_before = read_existing(&options.config)?;
    let original = config_before.as_deref().unwrap_or_default();
    let migrated = if options.force {
        migrate_command(options.client, &options.config, original, &options.server)?
    } else {
        original.to_owned()
    };
    let source = migrated.as_str();
    let (mut after, mut args) = render(
        options.client,
        &options.config,
        source,
        &options.server,
        &options.roots,
    )?;
    if !args.chunks(2).any(|pair| pair[0] == "--root")
        && let Some((client, path)) = &options.fallback
    {
        let fallback_source = read_existing(path)?.unwrap_or_default();
        let fallback_source = if options.force {
            migrate_command(*client, path, &fallback_source, &options.server)?
        } else {
            fallback_source
        };
        let (_, fallback_args) = render(*client, path, &fallback_source, &options.server, &[])?;
        let roots: Vec<String> = fallback_args
            .chunks(2)
            .filter(|pair| pair[0] == "--root")
            .map(|pair| pair[1].clone())
            .collect();
        (after, args) = render(
            options.client,
            &options.config,
            source,
            &options.server,
            &roots,
        )?;
    }
    let missing_roots = !args.chunks(2).any(|pair| pair[0] == "--root");
    if missing_roots {
        return Err("Supply at least one --root; no configured roots were found".into());
    }
    let skill = Change {
        before: read_existing(&options.skill)?,
        path: options.skill,
        after: SKILL.to_owned(),
    };

    let config = Change {
        path: options.config,
        before: config_before,
        after,
    };
    println!(
        "{}",
        if options.apply {
            "Apply"
        } else {
            "Preview (pass --apply to write)"
        }
    );
    for change in [&config, &skill] {
        let action = match (change.changed(), change.before.is_some()) {
            (false, _) => "Unchanged",
            (true, true) => "Update with backup",
            (true, false) => "Create",
        };
        println!("{action}: {}", change.path.display());
    }
    println!(
        "Planned command: {}",
        serde_json::to_string(&command(&options.server, &args))?
    );
    if options.apply {
        skill.apply()?;
        config.apply()?;
    }
    Ok(())
}

fn install_skill(args: Vec<String>) -> Result<()> {
    let [_, flag, dir, apply] = args.as_slice() else {
        return Err(USAGE.into());
    };
    if flag != "--skills-dir" || !Path::new(dir).is_absolute() || apply != "--apply" {
        return Err(USAGE.into());
    }
    let path = Path::new(dir).join("search-mcp/SKILL.md");
    Change {
        before: read_existing(&path)?,
        path,
        after: SKILL.to_owned(),
    }
    .apply()
}

fn main() -> std::process::ExitCode {
    let mut args = env::args().skip(1).peekable();
    if args
        .peek()
        .is_some_and(|arg| matches!(arg.as_str(), "--help" | "-h"))
    {
        println!("{USAGE}");
        return std::process::ExitCode::SUCCESS;
    }
    let result = if args.peek().is_some_and(|arg| arg == "skills") {
        install_skill(args.collect())
    } else {
        Options::parse(args).and_then(install)
    };
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BINARY: &str = "/bin/search-mcp";

    #[test]
    fn installer_preserves_codex_settings_and_registered_roots() -> Result<()> {
        let source = r#"
model = "local"
[mcp_servers.search-mcp]
command = "/bin/search-mcp"
args = ["--root", "/missing-checkout"]
startup_timeout_sec = 25

[mcp_servers.other]
command = "/bin/other"
"#;
        let roots = ["/another checkout".to_owned()];
        let (updated, args) = codex(source, BINARY, &roots)?;
        assert_eq!(
            args,
            ["--root", "/missing-checkout", "--root", "/another checkout"]
        );
        assert!(updated.contains("model = \"local\""));
        assert!(updated.contains("startup_timeout_sec = 25"));
        assert!(updated.contains("[mcp_servers.other]\ncommand = \"/bin/other\""));
        assert_eq!(codex(&updated, BINARY, &roots)?.0, updated);
        Ok(())
    }

    #[test]
    fn installer_preserves_opencode_settings_and_registered_roots() -> Result<()> {
        let source = r#"{"precision":12345678901234567890123,
  "mcp": {"servers": {"search-mcp":{"disabled":true,"type":"local","command":["/bin/search-mcp", "--root", "/old"]}, "other": {"type":"remote","url":"https://example.test"}}}}"#;
        let roots = ["/new".to_owned()];
        let (updated, args) = opencode(source, BINARY, &roots, false, false)?;
        assert_eq!(args, ["--root", "/old", "--root", "/new"]);
        assert_eq!(
            updated,
            source.replace(
                r#"["/bin/search-mcp", "--root", "/old"]"#,
                r#"["/bin/search-mcp", "--root", "/old","--root","/new"]"#,
            )
        );
        assert_eq!(opencode(&updated, BINARY, &roots, false, false)?.0, updated);
        for (input, v1, pointer) in [
            ("", false, "/mcp/servers/search-mcp/command"),
            (r#"{"mcp": {}}"#, false, "/mcp/servers/search-mcp/command"),
            (
                r#"{"mcp": {"servers":{"other":{"type":"local","command":["other"]}}}}"#,
                false,
                "/mcp/servers/search-mcp/command",
            ),
            (
                r#"{"mcp": {"other":{"type":"local","command":["other"]}}}"#,
                true,
                "/mcp/search-mcp/command",
            ),
        ] {
            let (updated, _) = opencode(input, BINARY, &roots, v1, false)?;
            let config: Value = serde_json::from_str(&updated)?;
            assert_eq!(
                config.pointer(pointer),
                Some(&json!([BINARY, "--root", "/new"]))
            );
        }
        Ok(())
    }

    #[test]
    fn installer_preserves_jsonc_comments_and_trailing_commas() -> Result<()> {
        let source = r#"{
  // Existing registrations
  "mcp": {"servers": {
    "search-mcp":{"type":"local","command":[
      "/bin/search-mcp", /* preserve this */
      "--root", "/old", // also preserve this
    ]},
  }},
}"#;
        let roots = ["/new".to_owned()];
        let (updated, _) = opencode(source, BINARY, &roots, false, true)?;
        assert_eq!(
            updated,
            source.replace(
                r#""/old", // also preserve this"#,
                r#""/old","--root","/new", // also preserve this"#,
            )
        );
        assert_eq!(opencode(&updated, BINARY, &roots, false, true)?.0, updated);
        let source = r#"{"mcp":{"servers":{"other":{"type":"remote","url":"https://example.test"}, // keep
}}}"#;
        let (updated, _) = opencode(source, BINARY, &roots, false, true)?;
        let config: Value = serde_json::from_str(&mask_jsonc(&updated)?)?;
        assert_eq!(
            config.pointer("/mcp/servers/search-mcp/type"),
            Some(&json!("local"))
        );
        assert!(updated.contains("// keep"));
        for malformed in [
            r#"{"mcp":{} /* unfinished"#,
            r#"{"mcp":{,}}"#,
            r#"{"mcp":{},,}"#,
        ] {
            assert!(opencode(malformed, BINARY, &roots, false, true).is_err());
        }
        Ok(())
    }

    #[test]
    fn force_migrates_local_commands_preserving_roots_and_options() -> Result<()> {
        let source = r#"{"mcp":{"servers":{"search-mcp":{"type":"local","command":["/old/search-mcp","--root","/old","--workers","2"],"disabled":true}}}}"#;
        let migrated = migrate_command(
            Client::OpenCode,
            Path::new("/tmp/opencode.json"),
            source,
            BINARY,
        )?;
        let (updated, args) = opencode(&migrated, BINARY, &[], false, false)?;
        assert_eq!(args, ["--root", "/old", "--workers", "2"]);
        assert!(updated.contains("\"disabled\":true"));
        assert!(updated.contains(BINARY));
        let source =
            "[mcp_servers.search-mcp]\ncommand = '/old/search-mcp'\nargs = ['--root', '/old']\n";
        let migrated =
            migrate_command(Client::Codex, Path::new("/tmp/config.toml"), source, BINARY)?;
        assert_eq!(codex(&migrated, BINARY, &[])?.1, ["--root", "/old"]);
        assert!(migrate_command(Client::OpenCode, Path::new("/tmp/opencode.json"), r#"{"mcp":{"servers":{"search-mcp":{"type":"remote","url":"https://example.test"}}}}"#, BINARY).is_err());
        Ok(())
    }

    #[test]
    fn installer_retains_supported_runtime_arguments() -> Result<()> {
        let existing = [
            "--workers",
            "2",
            "--root",
            "/old",
            "--max-indexes",
            "3",
            "--memory-budget-bytes",
            "134217728",
            "--max-response-bytes",
            "4096",
        ]
        .map(str::to_owned);
        let args = merged_args(&existing, &["/new".to_owned()])?;
        assert_eq!(&args[..existing.len()], &existing);
        assert_eq!(&args[existing.len()..], ["--root", "/new"]);
        assert!(merged_args(&["--other".to_owned(), "2".to_owned()], &[]).is_err());
        Ok(())
    }

    #[test]
    fn installer_rejects_ambiguous_or_unsupported_registration() {
        let roots = ["/new".to_owned()];
        for input in [
            r#"{"mcp":{}, "mcp":{}}"#,
            r#"{"mcp":{/* comment */}}"#,
            r#"{"mcp":{"existing":{"type":"local","command":["existing"]}}}"#,
            r#"{"mcp":{"servers":{"search-mcp":{"type":"remote","url":"https://example.test"}}}}"#,
            r#"{"mcp":{"servers":{"search-mcp":{"type":"local","command":["/bin/other"]}}}}"#,
        ] {
            assert!(
                opencode(input, BINARY, &roots, false, false).is_err(),
                "{input}"
            );
        }
        assert!(
            codex(
                "[mcp_servers.search-mcp]\nurl = 'https://example.test'\n",
                BINARY,
                &roots
            )
            .is_err()
        );
    }

    #[test]
    fn installer_preview_apply_and_repeat_use_isolated_files() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let config = directory.path().join("config.toml");
        let binary = directory.path().join("server");
        let skills = directory.path().join("skills/search-mcp/SKILL.md");
        let original = "model = 'local'\n";
        fs::write(&config, original)?;
        fs::write(&binary, "")?;
        let arguments = || {
            [
                "codex".to_owned(),
                "--config".to_owned(),
                config.to_str().unwrap().to_owned(),
                "--skills-dir".to_owned(),
                directory.path().join("skills").to_str().unwrap().to_owned(),
                "--server".to_owned(),
                binary.to_str().unwrap().to_owned(),
                "--root".to_owned(),
                directory.path().to_str().unwrap().to_owned(),
            ]
            .into_iter()
        };
        install(Options::parse(arguments())?)?;
        assert_eq!(fs::read_to_string(&config)?, original);
        assert!(!skills.exists());
        let apply = || {
            Options::parse(arguments().chain(std::iter::once("--apply".to_owned())))
                .and_then(install)
        };
        apply()?;
        let installed = fs::read_to_string(&config)?;
        assert!(
            installed.contains("[mcp_servers.search-mcp]"),
            "{installed}"
        );
        assert_eq!(
            fs::read_to_string(sidecar(&config, ".search-mcp-backup-0")?)?,
            original
        );
        assert_eq!(fs::read_to_string(&skills)?, SKILL);
        apply()?;
        assert_eq!(fs::read_to_string(&config)?, installed);
        assert!(!sidecar(&config, ".search-mcp-backup-1")?.exists());
        Ok(())
    }
}
