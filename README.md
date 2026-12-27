# search-mcp

A native Rust MCP server for filename and literal text search over local Git checkouts and linked worktrees.

## Build and run

```sh
cargo build --release --locked --bins
target/release/search-mcp --root /absolute/parent/of/checkouts
```

Supply `--root` more than once to allow multiple parent directories. The server requires at least one absolute, existing root. It accepts newline-delimited JSON-RPC on standard input and writes responses to standard output. Complete the MCP initialize handshake and initialized notification before calling tools. For example,

```json
{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"grep","arguments":{"directory":"/absolute/parent/of/checkouts/project","literal":"struct Request","include":["src/**/*.rs"],"exclude":["**/generated/**"],"mode":"files"}}}
```

## Search tools

Pass the exact absolute Git checkout or linked-worktree path as `directory`. Use `search_status` with that directory to validate coverage and inspect its cached index, or omit it to inspect all cached indexes and limits. A status call does not build an index.

| Tool | Required search input | Purpose |
| --- | --- | --- |
| `find_files` | `query` | Fuzzy filename search |
| `grep` | `literal` | One case-sensitive literal |
| `multi_grep` | `literals` | Any of up to 32 case-sensitive literals in one scan |
| `search_text` | `literal` | Minimal path and line results |

For `find_files`, `grep`, and `multi_grep`, optional `include` and `exclude` arrays contain checkout-relative globs. Exclusions take precedence. For `grep` and `multi_grep`, choose `mode: "files"` for paths, `"count"` for per-file matching line counts, `"matches"` (default) for lines and text, or `"context"` for surrounding lines. The `context` setting defaults to 2 lines on each side and accepts 0–5.

```json
{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"multi_grep","arguments":{"directory":"/absolute/parent/of/checkouts/project","literals":["Request","Response"],"include":["src/**/*.rs"],"mode":"count"}}}
```

Set `format: "compact"` for `find_files`, `grep`, or `multi_grep` to reduce response size. Paths are strings and counts are `[path, count]`. Matching lines are grouped as `[path, rows]`, with rows `[line, text, shortened]` or `[line, text, before, after, shortened]` in context mode. The boolean indicates snippet shortening. Compact content search skips files larger than 10 MiB without repeating the warning. The default `json` format preserves the existing response shape.

Search responses contain a text content item holding JSON with `results` and `truncated`. The default `limit` is 20 and the maximum is 100. A true `truncated` indicates the row or response byte limit was reached. Long snippets may set `text_truncated`; read the source for complete lines. Narrow the query or glob to retrieve additional results.

## Register and install the skill

To build and install both binaries in `~/.local/libexec/search-mcp` and register
both Codex and OpenCode, run:

```sh
./install.sh --root /absolute/parent/of/checkouts
```

Repeat `--root` for additional existing directories. On reinstall, omit `--root`
to preserve each client's configured roots. If only one client has roots, the
other is initialized with those roots. A first installation requires `--root`.
The script previews both
registrations before applying either, retains existing roots and settings, and
uses the Rust installer below for skills and numbered backups. It installs the
binaries before previewing registrations; a conflict leaves those binaries in
place but prevents configuration changes. Each subsequent file update is
independent, so a later I/O error can leave a partial installation; correct the
error and rerun. Restart or reload both clients afterward.

Set `PREFIX` (default `~/.local`) or `BIN_DIR` to change the stable binary
location. A `search-mcp` command link is installed under `PREFIX/bin` when
that path is available. `CODEX_CONFIG`, `CODEX_SKILLS_DIR`, `OPENCODE_CONFIG`, and
`OPENCODE_SKILLS_DIR` override client paths; all paths must be absolute. The
default OpenCode config is `~/.config/opencode/opencode.json`, or the existing
`opencode.jsonc` if JSON is absent. If both exist, set `OPENCODE_CONFIG`
explicitly. Use `--opencode-v1` for the older
layout, or `--no-build` to reuse `target/release` without checking freshness.
Use `--force` to migrate an existing local registration to the installed binary while retaining its arguments and creating a configuration backup. Remote registrations require manual changes. Run `./install.sh --help` for all options.

For individual clients or a preview without applying changes, use the Rust
installer directly:

Build both binaries with `cargo build --release --locked --bins`. Use a stable absolute path to the server binary so the client can start it from any workspace. Supply the actual config and skills paths for the client you intend to change.

For a standard Codex setup, preview the registration and skill installation:

```sh
target/release/search-mcp-install codex \
  --config "${CODEX_HOME:-$HOME/.codex}/config.toml" \
  --skills-dir "$HOME/.agents/skills" \
  --server "$PWD/target/release/search-mcp" \
  --root /absolute/parent/of/checkouts
```

For OpenCode V2, point `--config` at the active `opencode.json` or `opencode.jsonc`:

```sh
target/release/search-mcp-install opencode \
  --config "$HOME/.config/opencode/opencode.jsonc" \
  --skills-dir "$HOME/.config/opencode/skills" \
  --server "$PWD/target/release/search-mcp" \
  --root /absolute/parent/of/checkouts
```

Use `opencode-v1` for the older registration layout. The installer targets `mcp_servers.search-mcp` for [Codex](https://developers.openai.com/codex/mcp/), `mcp.servers.search-mcp` for [OpenCode V2](https://opencode.ai/docs/mcp-servers/), and `mcp.search-mcp` for OpenCode V1. It installs the bundled [skill](skills/search-mcp/SKILL.md) under the supplied skills directory.

Review the reported files and command, then repeat with `--apply`. The installer retains existing roots and other settings, preserves OpenCode comments and trailing commas outside edits, and creates a numbered sibling backup before replacing each existing file. Repeating the same invocation produces no additional changes. A conflicting command, unexpected registration structure, or invalid configuration requires a manual merge. Each file is updated independently. If the config update fails after the skill was installed, correct the reported problem and rerun the installer.

Restart or reload the selected client after applying, then invoke `search_status` with the exact absolute checkout as `directory`. Use `find_files`, `grep`, and `multi_grep` for filename search, one literal, and alternative literals respectively. Send the actual linked-worktree directory when searching a worktree. If the registered roots do not cover the target, preview an additional root with the same installer.

## Scope and limitations

Only canonical directories under an authorized root with a non-symlink `.git` file or directory are accepted. Root selection establishes a local trust boundary; this proof of concept is intended for trusted local clients and checkouts, not hostile concurrent filesystem mutation. A `.git` marker alone does not authenticate a repository. Content searches (`search_text`, `grep`, and `multi_grep`) skip files larger than 10 MiB and include a warning that results may be incomplete. The warning appears on every content search without scanning for oversized files. Engine indexing and traversal behavior, including ignore rules and symlink handling, also limits search coverage.

Indexes are cached with least recently used eviction and replaced when checkout directory identity changes. Watchers track changes, but use `refresh: true` on a search to explicitly rebuild a possibly stale index. Searches can run concurrently and responses may arrive out of order. Match responses to request IDs. A full search queue returns an error, and an occupied index cache may require retrying after active searches finish.

## Resource limits

The server accepts the following options alongside repeatable `--root` flags.

| Option | Default | Range |
| --- | --- | --- |
| `--max-indexes` | 4 | 1–64 |
| `--memory-budget-bytes` | 134217728 (128 MiB) | 1–68719476736 |
| `--max-response-bytes` | 32768 (32 KiB) | 512–16777216 |
| `--workers` | 4 | 1–32 |

The memory budget controls content-cache allocation and metadata admission estimates per index. Each index receives an equal share of the budget. Half is reserved for the metadata admission estimate and the remainder for content caching. Metadata admission uses a per-entry estimate and may reject large checkouts. This budget is not a process RSS limit. The response byte limit applies to serialized responses, so it can truncate results before the requested row limit. Tool listings use a separate minimum allowance of 32 KiB so clients can discover tools even with a small response limit. Request lines are limited to 256 KiB.

## Benchmarks

The [Java benchmark methodology](benchmarks/java-methodology.md) describes the Apache POI and Lucene corpora, paired trials, parity checks, RSS, CPU, and MCP token measurements. The [Java results](benchmarks/java-results.json) record the measured workload. Run the harness with the commands in the methodology.

The older [worktree comparison results](benchmarks/results.json) record a different workload and earlier implementation. The comparison example creates a disposable clone and two linked worktrees and compares native ripgrep crates with the FFF-backed engine. These measurements do not measure simultaneous requests through the current stdio server. Run

```sh
cargo run --release --locked --example compare -- /absolute/local/repo 2000 12
```

The FFF dependency brings native git2 and LMDB dependencies. Interpret benchmark results in the context of their recorded environment and workload.
