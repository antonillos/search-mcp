<p align="center">
  <img src="worktrees.svg" width="100%" alt="search-mcp lets an author find source files and a reviewer inspect tests in separate Git worktrees.">
</p>

<h1 align="center">search-mcp</h1>

`search_status` includes `runtimeIdentity`: package version, build-time Git revision (null outside the exact checkout), SHA-256 fingerprint of the shipped skill, and capabilities version 4.

<p align="center">
  Search local code from Codex or OpenCode.<br>
  Pick a Git worktree and get paths, counts, matching lines or context.
</p>

<p align="center">
  <a href="#quick-start"><strong>Quick start</strong></a> ·
  <a href="#build-and-install">Install</a> ·
  <a href="#benchmarks">Benchmarks</a> ·
  <a href="#search-tools">Tools</a>
</p>

| I want to… | Start here |
| --- | --- |
| Review a change while another agent edits it | [Two worktrees](#parallel-search) |
| Keep source lines out of the first response | [Response modes](#response-modes) |
| Compare token counts and search speed | [Benchmarks](#benchmarks) |

## Quick start

[Install and register](#build-and-install) once, then try this in a fresh agent session.

> Use search-mcp to find `parseOrder` in this worktree. List the file paths first. Then show only the test assertions around each call. Flag any truncated results.

### Parallel search

<details>
<summary>Try the two-agent workflow</summary>

An author renames `parseOrder` to `decodeOrder` while a reviewer checks the original behavior. Both agents can search in parallel under `--root /work`.

| Tool argument | Author · `multi_grep` | Reviewer · `grep` |
| --- | --- | --- |
| `directory` | `/work/orders-rename` | `/work/orders-main` |
| Search | `literals: ["parseOrder", "decodeOrder"]` | `literal: "parseOrder"` |
| `include` | `["src/**/*.ts"]` | `["tests/**/*.ts"]` |
| `mode` | `files` | `context` |
| Result | Paths to check for missed renames | Test assertions around each call |

</details>

## Build and install

**1. Install or update** from the search-mcp checkout with Bash and Cargo.

```sh
./install.sh
```

This installs both binaries and both skills. Add `~/.local/bin` to your `PATH` if needed.

`search-mcp --version` (or `-V`) prints the package version and UTC build time as `search-mcp 0.1.0 (YYYY.MM.DD.HH.MM)` without requiring `--root`.

**2. Register your client** from a trusted checkout, then reload it.

| Client | Command |
| --- | --- |
| Codex | `search-mcp agent install codex --root "$PWD"` |
| OpenCode | `search-mcp agent install opencode --root "$PWD"` |

Repeat `--root` for additional trusted directories. Existing roots are preserved.

<details>
<summary>Install paths, options and older OpenCode versions</summary>

The default binary directory is `~/.local/libexec/search-mcp`. Use `opencode-v1` for the older layout.

| Task | Command |
| --- | --- |
| Install or update binaries and skills | `./install.sh` |
| Reuse existing release binaries without checking freshness | `./install.sh --no-build` |
| Add multiple roots to Codex | `search-mcp agent install codex --root /work/repos --root /work/trees` |
| Show registration options | `search-mcp agent install --help` |

Set `PREFIX` (default `~/.local`) or `BIN_DIR` to change the binary location. The script links `search-mcp` under `PREFIX/bin` when available. Set `CODEX_SKILLS_DIR` or `OPENCODE_SKILLS_DIR` to override skill locations.

Agent registration honors `CODEX_CONFIG` and `OPENCODE_CONFIG`. Use absolute paths. If both `opencode.json` and `opencode.jsonc` exist, set `OPENCODE_CONFIG` explicitly. Use `--force` on the agent command to migrate a local registration with a numbered backup. Remote registrations require manual changes.

</details>

<details>
<summary>Manual installation and configuration preview</summary>

To configure clients individually, build both binaries without running `install.sh`.

```sh
cargo build --release --locked --bins --target-dir target
```

Use a stable absolute path to the server binary so the client can start it from any workspace. Supply the actual config and skills paths for the client you intend to change.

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

</details>

## Benchmarks

### Response tokens

![search-mcp returned 44% fewer response tokens on POI and 41% fewer on Lucene in files mode.](benchmarks/response-tokens.svg)

For `public class`, `files` omits source lines. Both modes hit the 100-row limit. Counts cover tool output only.

### Warm search latency

search-mcp uses FFF for indexed search. This benchmark compares its index API with a four-worker baseline built from ripgrep crates.

![Warm median latency on POI was 12.65 ms for FFF vs 50.83 ms for ripgrep crates (4.0×). On Lucene it was 4.27 vs 80.83 ms (18.9×).](benchmarks/latency.svg)

Both engines matched the same paths and line numbers. Timings exclude indexing, startup and MCP transport.

<details>
<summary>Trial design, p95, memory and raw results</summary>

| Java corpus | FFF index p50 / p95 | ripgrep crates p50 / p95 | Median speedup |
| --- | ---: | ---: | ---: |
| POI · 3,753 files | 12.65 / 37.34 ms | 50.83 / 52.39 ms | **4.0×** |
| Lucene · 5,682 files | 4.27 / 71.09 ms | 80.83 / 83.62 ms | **18.9×** |

Seven paired trials × five literals per corpus on macOS arm64. Speedup = ripgrep p50 ÷ FFF p50.

| Trade-off (median) | POI | Lucene |
| --- | ---: | ---: |
| FFF index setup | 86.99 ms | 137.95 ms |
| Peak RSS · FFF / ripgrep crates | 31.6 / 9.8 MB | 54.2 / 10.1 MB |

In a separate two-hit capture, FFF used 148 tokens with both lines shortened, versus 227 for search-mcp.

[Methodology](benchmarks/java-methodology.md) · [Raw results](benchmarks/java-results.json) · [Session measurements](benchmarks/session-results.json)

</details>

<details>
<summary>Earlier worktree benchmark</summary>

The older [worktree comparison results](benchmarks/results.json) record a different workload and earlier implementation. The comparison example creates a disposable clone and two linked worktrees and compares native ripgrep crates with the FFF-backed engine. These measurements do not measure simultaneous requests through the current stdio server. Run

```sh
cargo run --release --locked --example compare -- /absolute/local/repo 2000 12
```

The FFF dependency brings native git2 and LMDB dependencies. Interpret benchmark results in the context of their recorded environment and workload.

</details>

## Search tools

Pass the exact absolute Git checkout or linked-worktree path as `directory`. Use `search_status` with that directory to validate coverage and inspect its cached index, or omit it to inspect all cached indexes and limits. A status call does not build an index.

A successful scoped status returns `covered: true` and `index_state` (`not_cached`, `pending`, `building`, `ready`, or `failed`). Outside roots, the request fails. Before the first search or after LRU eviction, `indexes` is empty and `generation` is null. Each cached entry reports its build generation, UTC `last_built_at` (RFC 3339) and `index_age_seconds` (elapsed whole seconds). The timing fields are null without a ready index. Scoped responses also expose these fields at the top level. After recent edits, retry unexpected misses once with `refresh: true`.

| Tool | Required search input | Purpose |
| --- | --- | --- |
| `find_files` | `query` | Fuzzy filename search |
| `grep` | `literal` | One case-sensitive literal |
| `multi_grep` | `literals` | Any of up to 32 case-sensitive literals in one scan |
| `search_text` | `literal` | Minimal path and line results |
| `search_symbols` | `name` | Rust syntax definitions and candidate references |

`search_symbols` searches indexed `.rs` files for an exact, case-sensitive name. For example, call it with `{"directory":"/absolute/project","name":"Request","include":["src/**/*.rs"]}`. Results give a path, 1-based line and byte column, and `kind` (`definition` or `candidate_reference`). Definitions cover named items, variants and named fields; local bindings and parameters are not classified as definitions. Candidates are syntax matches, not resolved references: shadowing, imports, macros and parse errors can cause false positives or omissions. Comments and strings are excluded. Rust is the initial scope because this project is written in Rust. The usual index coverage, filters, `refresh`, limits, and 10 MiB content limit apply.

### Response modes

| Mode | What the agent gets |
| --- | --- |
| `files` | Matching paths |
| `count` | Matching line counts per file |
| `matches` (default) | Line numbers and text |
| `context` | Matches with up to five lines on either side |

Use these modes with `grep` and `multi_grep`. If `truncated` is true, narrow the search.

<details>
<summary>Filters, compact output and response limits</summary>

For `find_files`, `grep`, and `multi_grep`, optional `include` and `exclude` arrays contain checkout-relative globs. Exclusions take precedence. For `grep` and `multi_grep`, choose `mode: "files"` for paths, `"count"` for per-file matching line counts, `"matches"` (default) for lines and text, or `"context"` for surrounding lines. The `context` setting defaults to 2 lines on each side and accepts 0–5.

```json
{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"multi_grep","arguments":{"directory":"/absolute/parent/of/checkouts/project","literals":["Request","Response"],"include":["src/**/*.rs"],"mode":"count"}}}
```

Set `format: "compact"` for `find_files`, `grep`, or `multi_grep` to reduce response size. Paths are strings and counts are `[path, count]`. Matching lines are grouped as `[path, rows]`, with rows `[line, text, shortened]` or `[line, text, before, after, shortened]` in context mode. The boolean indicates snippet shortening. Compact content search skips files larger than 10 MiB without repeating the warning. The default `json` format preserves the existing response shape.

Search responses contain a text content item holding JSON with `results` and `truncated`. The default `limit` is 20 and the maximum is 100. A true `truncated` indicates the row or response byte limit was reached. Long snippets may set `text_truncated`; read the source for complete lines. Narrow the query or glob to retrieve additional results.

</details>

<details>
<summary>Run the server directly over stdio</summary>

```sh
target/release/search-mcp --root /absolute/parent/of/checkouts
```

Supply `--root` more than once to allow multiple parent directories. The server requires at least one absolute, existing root. It accepts newline-delimited JSON-RPC on standard input and writes responses to standard output. Complete the MCP initialize handshake and initialized notification before calling tools. For example,

```json
{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"grep","arguments":{"directory":"/absolute/parent/of/checkouts/project","literal":"struct Request","include":["src/**/*.rs"],"exclude":["**/generated/**"],"mode":"files"}}}
```

</details>

### Review benchmark

The session replay models 73 files, 619 leads and 1,280 scenarios with 14 accepted examinations. It checks atomic rejection, 1,266 outstanding rows, provenance and invalidation. The separate rollback fixture checks first-packet ordering. These synthetic checks do not measure production recall. On the first finish page, `metrics` reports calls through the finish request, cumulative prior escaped payload bytes and elapsed time from start to the first packet and first accepted finding. Counts exclude unrelated tools and transport envelopes. An accepted finding still needs independent confirmation.

Run the locked integration test `replay_review_sessions` via Cargo MCP. The fixture in `tests/stdio/review_sessions.json` stores anonymous parent-session counters and synthetic Java fragments. The original window covers selection, historical references, owner merges, retry outcomes and batch scaling. The follow-up covers malformed data, narrowing, lease expiry and predicate assertions. The test scans each group in two orders, checks rule and line evidence and linked probes, and rejects matches on negative controls. Historical elapsed time includes idle time. These counters describe the observations and do not estimate speedup, model accuracy or new defect counts. No private source, session IDs or conversation text are required for replay.

The false-CLEAN replay models the latest review window with 46 production files, 21 tests and 6 resources. Its 366 visible circular attestations are a lower bound from complete rows in the captured responses. One response was clipped. The replay uses synthetic sources, exercises a single oversized selector and a downstream validator in a different file, follows cursors, and checks that reused IDs and cloned evidence cannot clear the review.

### Review coverage tools

### Compact review protocol (capabilities version 6)

Prefer `review_next` with `compact: true`. Keep the returned objects in the tool bridge. Use their exact `ref` and `check_group` values directly. Never reconstruct IDs, paths, lines or prior batches in a script. Read the indicated source and downstream location before recording evidence. Use `review_record` with `checks` instead of `examined`:

```json
[{"group":"<check_group>","shared":{"expected":"<expected behavior>","rationale":"<why it applies>"},"variants":[{"ref":"<ref>","observation":"<source observation>","input":"<concrete input>","observed":"<actual behavior>","disposition":"inconclusive","variants_complete":false}]}]
```

Group only variants sharing the same check_group, expectation and rationale. Keep distinct observations and inputs. Supply a positive `line` only for file-wide variants. Rust binds the remaining anchors, validates the whole batch and credits each variant separately. Reuse shared text only where the same proof applies. Correct a rejected batch in place. Never drop corroboration to force acceptance. Record independent hypotheses as full rows in `hypotheses`.

Build the private report inventory independently from the review notes. Pass `report: {findings, hypotheses, hypothesis_findings}` on every `review_finish` page. Use scenario refs for findings, all hypothesis IDs for hypotheses and the subset confirmed as findings for hypothesis_findings. Use empty arrays for absent categories. Register findings outside the generated inventory as hypotheses. Resolve `report_only` and `engine_only` gaps against source before closure. Missing inventory or `report_consistent: false` blocks CLEAN. Never copy the engine counts over a conflicting report.

### Session lifecycle

Prefer the four session tools when advertised together (capabilities version 5). Keep the same server process and absolute checkout across calls.

1. Use `review_start` with `scope: "branch"`, depth, a complete pinned manifest, independent `verified_file_count`, `provenance` and `review_mode`. Pair a fresh `blind_full` review with `independent`. Pair `assisted` or `delta` with `assisted` or `reused`. These are caller attestations. Never label prior exposure to fixes or a six-file follow-up as blind.
2. Pass `directory` and the returned `session_id` to `review_next`. Inspect the actual source for each item. Fill its template, including the actual line for manual reviews. Keep separate evidence per variant even within a group. Mechanical counts verify source bounds and links only.
3. Use `review_record` with the handle and short batches of `examined` and/or `hypotheses`. Check `accepted` before advancing. Rejection leaves the entire batch unapplied. Correct the reported index or scenario ID. Repeated IDs across calls replace prior observations except protected findings. Recorded inconclusive rows remain unresolved at finish.
4. Use `review_finish` with the handle and `independent_review` (passed, pending or failed). Follow `next_cursor` as `cursor` with unchanged arguments. Only a terminal complete CLEAN permits closure. Check `missing` separately from listed gaps. Use next for missing rows. Revalidate Git head, base and manifest independently.
5. On drift, re-pin the branch and start again. A delta may provide `previous_session_id` for the same checkout and base. Unchanged scenarios with unchanged linked locations can supply unverified hints only. Re-examine them and all affected dependencies. The server retains four sessions in memory, up to 8 MiB of evidence per session. Restart or eviction requires a fresh start.

Use the version 4 transport below if the session tools are unavailable.

The review scan accepts 512 paths, 256 KiB per file, 16 MiB total and at most 4,096 scenarios. The stdio input ceiling is 2 MiB for `review_coverage` and `review_finalize` and 256 KiB for other requests. Pass optional `review_mode` (`independent`, `assisted` or `reused`, default `assisted`) as a caller attestation. Validate all returned gaps and links before issuing a verdict. The server verifies structural evidence, not the truth of a supplied observation. A candidate with a `downstream` location identifies a possible selector/validator conflict, not a confirmed defect.

The review operations require an absolute authorized checkout, `scope` (`paths` or `branch`) and `depth` (`standard` or `exhaustive`). Discover version 4 with `tools/list` and `search_status.runtimeIdentity.capabilitiesVersion`. Use one complete pinned input across `review_inventory`, `review_risk_patterns`, `review_scenarios` and `review_coverage`, including changed tests and resources only when they belong to the selected manifest. Inspect relevant unchanged consumers separately.

Linked Java candidates carry a `flow_group` derived from the rule and both paths. Preserve each evidence ID and line when grouping. The analysis looks for first-wins numeric keys, orphan selection, asymmetric rollback cleanup, repeated scans, typed reads, nullable version guards and supplier ordering. It uses syntax and nearby call sites. Confirm actual reachability, query cost and transaction boundaries independently.

When inventory cannot obtain an index, inspect the `cause` field of the `index_unavailable` gap and stop the automated sequence before submitting a fingerprint. A nonterminal finalizer page always has `complete: false`. Follow its cursor even when the status is INCOMPLETE. Only the terminal page can return CLEAN.

For branch scope, independently collect and verify the full Git inventory and supply `manifest: {complete, paths, removed_paths, base, head, file_count}`. Include rename destinations in current paths and deletes and rename sources in removed paths. `base` and `head` are full same-width lowercase Git OIDs; `file_count` counts unique current and removed paths. The server cannot verify Git completeness. Legacy manifests can be scanned but cannot establish CLEAN. Explicit `paths` scope also cannot establish a global CLEAN.

Identify candidates independently, investigate actual source, downstream behavior and test proof, then aggregate. Match fingerprints across operations. Each operation accepts `cursor`; repeat the same full request with `cursor: next_cursor` until the terminal cursor, collecting rows and gaps from every page. Paginate outputs only: never narrow or split the input to evade a budget. `truncated` indicates a hard scan or response failure, not ordinary pagination. Restart if source or the cursor becomes stale.

Pass the returned `fingerprint` and `examined` rows to `review_coverage`. Each row contains a scenario `id` and structured `evidence`: `source: {path, line}`, `observation`, `input`, `expected`, `observed`, `disposition` (`refuted`, `finding` or `inconclusive`), and `rationale`. Supply `corroboration: {path, line}` for cross-stage refutations at the exact downstream location. Cite observations and test proof, not scenario or alert IDs; do not mass self-attest. Reconcile all gaps and statuses: no evidence, unresolved budget, unsupported records or `UNPROVEN` is never CLEAN. A tool receipt is assisted evidence, not independent review; distinguish independent, assisted and reused work and do not upgrade it. These heuristics do not prove semantic correctness.

Set the required evidence boolean `variants_complete` to true only when each relevant variant is resolved by specific source or execution evidence. A missing field, explicit null and malformed type may follow different paths. With false, a refutation counts as inconclusive. Keep findings visible. Reclassify an unresolved case only with new evidence or a documented correction to the original reasoning. A passing suite or a previous full-branch receipt alone cannot establish coverage of a staged change.

Use `review_finalize` for the branch verdict. Submit the same pinned request and the same `fingerprint`, `examined` and `review_mode` used for coverage. Add:

- `verified_file_count` from the independent Git inventory.
- `independent_review` as `passed`, `failed` or `pending`. Use `passed` only after independently reviewing the exact scope and revision.
- `hypotheses` with at least one independently investigated claim. Each row has a unique ID of up to 64 ASCII letters, digits, hyphens or underscores and the same structured `evidence` as an examined scenario. Record pending claims as `inconclusive`.
- `passes` with one ordered array of `page_receipt` values for each of `review_inventory`, `review_risk_patterns`, `review_scenarios` and `review_coverage`. Collect receipts from first page through terminal page in the same server process. Restart the passes after a server restart or a fingerprint change. Rerun coverage when its evidence changes.

The finalizer rescans and recomputes coverage from source and submitted evidence. It requires a pinned and complete branch, matching independent count, complete passes, an independent review marked passed and resolved variants and hypotheses for `CLEAN`. `FINDINGS` preserves supported findings even when gaps remain. `INCOMPLETE` covers missing pages or scenarios, invalid evidence and inventory gaps. `UNPROVEN` covers unresolved variants, hypotheses or independence when the preceding gates pass. Follow finalizer pagination to read all gaps, evidence links and `priority_groups`. Page receipts establish returned tool pages. Independent Git verification, reviewer provenance and semantic evidence are caller attestations.

When tools are unavailable or paths unsupported or truncated, or for remote review, inspect the complete Git manifest and exact-revision source via authorized reads. Read deletes and rename sources at the verified base. Record evidence and unresolved gaps, and recheck the revision and checkout state before handoff.

## Scope and limitations

<details>
<summary>Trusted roots, file coverage and index freshness</summary>

Only canonical directories under an authorized root with a non-symlink `.git` file or directory are accepted. Root selection establishes a local trust boundary; this proof of concept is intended for trusted local clients and checkouts, not hostile concurrent filesystem mutation. A `.git` marker alone does not authenticate a repository. Content searches (`search_text`, `grep`, and `multi_grep`) skip files larger than 10 MiB and include a warning that results may be incomplete. The warning appears on every content search without scanning for oversized files. Engine indexing and traversal behavior, including ignore rules and symlink handling, also limits search coverage.

Indexes are cached with least recently used eviction and replaced when checkout directory identity changes. Watchers track changes, but use `refresh: true` on a search to explicitly rebuild a possibly stale index. Searches can run concurrently and responses may arrive out of order. Match responses to request IDs. A full search queue returns an error, and an occupied index cache may require retrying after active searches finish.

</details>

## Resource limits

The server accepts the following options alongside repeatable `--root` flags.

| Option | Default | Range |
| --- | --- | --- |
| `--max-indexes` | 4 | 1–64 |
| `--memory-budget-bytes` | 134217728 (128 MiB) | 1–68719476736 |
| `--max-response-bytes` | 32768 (32 KiB) | 512–16777216 |
| `--workers` | 4 | 1–32 |

<details>
<summary>Memory allocation and request limits</summary>

The memory budget controls content-cache allocation and metadata admission estimates per index. Each index receives an equal share of the budget. Half is reserved for the metadata admission estimate and the remainder for content caching. Metadata admission uses a per-entry estimate and may reject large checkouts. This budget is not a process RSS limit. The response byte limit applies to serialized responses, so it can truncate results before the requested row limit. Tool listings use a separate minimum allowance of 32 KiB so clients can discover tools even with a small response limit. Request lines are limited to 256 KiB.

</details>
