fn git_output(args: &[&str]) -> Option<String> {
    let output = std::process::Command::new("git").args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8(output.stdout).ok()?.trim().to_owned())
}

fn git_revision() -> Option<String> {
    let root = std::fs::canonicalize(git_output(&["rev-parse", "--show-toplevel"])?).ok()?;
    let manifest = std::fs::canonicalize(std::env::var_os("CARGO_MANIFEST_DIR")?).ok()?;
    if root != manifest {
        return None;
    }
    track_git_refs();
    valid_revision(git_output(&["rev-parse", "HEAD"])?)
}

fn track_git_refs() {
    for name in ["HEAD", "packed-refs"] {
        if let Some(path) = git_output(&["rev-parse", "--git-path", name]) {
            println!("cargo:rerun-if-changed={path}");
        }
    }
    if let Some(reference) = git_output(&["symbolic-ref", "-q", "HEAD"])
        && let Some(path) = git_output(&["rev-parse", "--git-path", &reference])
    {
        println!("cargo:rerun-if-changed={path}");
    }
}

fn valid_revision(revision: String) -> Option<String> {
    if matches!(revision.len(), 40 | 64) && revision.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Some(revision)
    } else {
        None
    }
}

fn main() {
    if let Some(revision) = git_revision() {
        println!("cargo:rustc-env=SEARCH_MCP_REVISION={revision}");
    }
    use sha2::{Digest, Sha256};
    let skill = include_bytes!("skills/search-mcp/SKILL.md");
    println!("cargo:rerun-if-changed=skills/search-mcp/SKILL.md");
    println!(
        "cargo:rustc-env=SEARCH_MCP_SKILLS_FINGERPRINT={:x}",
        Sha256::digest(skill)
    );
    let now = time::OffsetDateTime::now_utc();
    println!(
        "cargo:rustc-env=SEARCH_MCP_BUILD_DATE={:04}.{:02}.{:02}.{:02}.{:02}",
        now.year(),
        now.month() as u8,
        now.day(),
        now.hour(),
        now.minute()
    );
}
