use std::fs;
use std::process::Command;

#[test]
fn agent_install_targets_one_client_and_requires_a_root() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    let codex = base.join("config.toml");
    let opencode = base.join("opencode.jsonc");
    let run = |client: &str, roots: &[&std::path::Path]| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_search-mcp"));
        cmd.args(["agent", "install", client])
            .env("CODEX_CONFIG", &codex)
            .env("OPENCODE_CONFIG", &opencode)
            .env("CODEX_SKILLS_DIR", base.join("cs"))
            .env("OPENCODE_SKILLS_DIR", base.join("os"));
        for root in roots {
            cmd.arg("--root").arg(root);
        }
        cmd.output().unwrap().status.success()
    };
    assert!(!run("codex", &[]));
    assert!(!run("codex", &[&base.join("missing")]));
    assert!(!codex.exists());
    assert!(run("codex", &[base]));
    assert!(base.join("cs/search-mcp/SKILL.md").is_file());
    assert!(!opencode.exists() && !base.join("os").exists());
    let other = base.join("other");
    fs::create_dir(&other).unwrap();
    assert!(run("codex", &[&other]));
    let saved = fs::read_to_string(&codex).unwrap();
    assert_eq!(saved.matches("--root").count(), 2);
    assert!(run("opencode", &[base, &other]));
    assert!(base.join("os/search-mcp/SKILL.md").is_file());
    assert_eq!(
        fs::read_to_string(opencode)
            .unwrap()
            .matches("--root")
            .count(),
        2
    );
    assert_eq!(fs::read_to_string(codex).unwrap(), saved);
}

#[test]
fn force_migrates_existing_registration_with_backup() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("opencode.json");
    let server = dir.path().join("server");
    let skills = dir.path().join("skills");
    fs::write(&server, "").unwrap();
    let original = r#"{"mcp":{"servers":{"search-mcp":{"type":"local","command":["/old/search-mcp","--root","/old","--workers","2"]}}}}"#;
    fs::write(&config, original).unwrap();
    let run = |force: bool| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_search-mcp-install"));
        command.args([
            "opencode",
            "--config",
            config.to_str().unwrap(),
            "--skills-dir",
            skills.to_str().unwrap(),
            "--server",
            server.to_str().unwrap(),
            "--apply",
        ]);
        if force {
            command.arg("--force");
        }
        command.output().unwrap()
    };
    assert!(!run(false).status.success());
    assert_eq!(fs::read_to_string(&config).unwrap(), original);
    assert!(run(true).status.success());
    let updated = fs::read_to_string(&config).unwrap();
    assert!(updated.contains(server.to_str().unwrap()));
    assert!(updated.contains("\"--root\",\"/old\",\"--workers\",\"2\""));
    assert_eq!(
        fs::read_to_string(dir.path().join("opencode.json.search-mcp-backup-0")).unwrap(),
        original
    );
    assert!(run(true).status.success());
    assert!(
        !dir.path()
            .join("opencode.json.search-mcp-backup-1")
            .exists()
    );
}

#[test]
fn cli_reuses_roots_and_initializes_missing_client() {
    for layout in ["opencode", "opencode-v1"] {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let server = base.join("search-mcp");
        let codex = base.join("config.toml");
        let opencode = base.join("opencode.json");
        let skills = base.join("skills");
        fs::write(&server, "").unwrap();
        let invoke = |client: &str,
                      config: &std::path::Path,
                      fallback: &str,
                      fallback_config: &std::path::Path,
                      extra: &[&str]| {
            Command::new(env!("CARGO_BIN_EXE_search-mcp-install"))
                .args([
                    client,
                    "--config",
                    config.to_str().unwrap(),
                    "--skills-dir",
                    skills.to_str().unwrap(),
                    "--server",
                    server.to_str().unwrap(),
                    "--fallback-client",
                    fallback,
                    "--fallback-config",
                    fallback_config.to_str().unwrap(),
                ])
                .args(extra)
                .output()
                .unwrap()
        };
        let empty = invoke("codex", &codex, layout, &opencode, &["--apply"]);
        assert!(!empty.status.success());
        assert!(!codex.exists() && !opencode.exists() && !skills.exists());
        assert!(
            Command::new(env!("CARGO_BIN_EXE_search-mcp-install"))
                .args(["skills", "--skills-dir"])
                .arg(&skills)
                .arg("--apply")
                .status()
                .unwrap()
                .success()
        );
        assert!(skills.join("search-mcp/SKILL.md").is_file());
        assert!(!codex.exists() && !opencode.exists());
        let root = base.to_str().unwrap();
        assert!(
            invoke(
                "codex",
                &codex,
                layout,
                &opencode,
                &["--root", root, "--apply"]
            )
            .status
            .success()
        );
        assert!(
            invoke(layout, &opencode, "codex", &codex, &["--apply"])
                .status
                .success()
        );
        let original_codex = fs::read_to_string(&codex).unwrap();
        let original_opencode = fs::read_to_string(&opencode).unwrap();
        assert!(original_opencode.contains(root));
        assert!(
            invoke("codex", &codex, layout, &opencode, &["--apply"])
                .status
                .success()
        );
        assert!(
            invoke(layout, &opencode, "codex", &codex, &["--apply"])
                .status
                .success()
        );
        assert_eq!(fs::read_to_string(&codex).unwrap(), original_codex);
        assert_eq!(fs::read_to_string(&opencode).unwrap(), original_opencode);
        let other = base.join("other");
        fs::create_dir(&other).unwrap();
        assert!(
            invoke(
                layout,
                &opencode,
                "codex",
                &codex,
                &["--root", other.to_str().unwrap(), "--apply"]
            )
            .status
            .success()
        );
        let distinct = fs::read_to_string(&opencode).unwrap();
        assert!(
            invoke("codex", &codex, layout, &opencode, &["--apply"])
                .status
                .success()
        );
        assert_eq!(fs::read_to_string(&codex).unwrap(), original_codex);
        assert!(
            invoke(layout, &opencode, "codex", &codex, &["--apply"])
                .status
                .success()
        );
        assert_eq!(fs::read_to_string(&opencode).unwrap(), distinct);
        assert!(
            !invoke(
                "codex",
                &codex,
                layout,
                &opencode,
                &["--fallback-client", "codex"]
            )
            .status
            .success()
        );
    }
}
