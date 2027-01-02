---
name: search-mcp
description: Find filenames, literal text, and Rust syntax definitions and candidate references in a local Git checkout or linked worktree with search-mcp.
---

# Search a Git checkout

## Review current source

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

Discover the version 4 `review_inventory`, `review_risk_patterns`, `review_scenarios`, `review_coverage` and `review_finalize` operations with `tools/list`. Pass the same absolute `directory`, `scope`, `depth` and full pinned input to each. Include changed tests and resources. Inspect unchanged consumers separately to preserve the changed-path count. For `paths`, supply exact checkout-relative names; paths scope cannot establish a global CLEAN. For `branch`, supply `manifest: {complete, paths, removed_paths, base, head, file_count}` from an independently verified complete Git inventory. Include rename destinations in current paths and deletes and rename sources in removed paths. `base` and `head` are full same-width lowercase Git OIDs; `file_count` counts unique current and removed paths. The server cannot verify Git completeness; revalidate it and the checkout state independently.

Stop the automated sequence if inventory lacks a fingerprint. Read the reported gaps and index failure cause before retrying. Use `flow_group` on linked candidates to group common rule and path pairs. Retain the distinct lines, fields and proof for each variant. Only the terminal `review_finalize` page can report CLEAN. A coverage status on its own never closes the review.

1. Independently identify candidates, then investigate source, consumers and test proof before aggregating results. Match fingerprints across operations. Repeat the identical full request with `cursor: next_cursor` until the terminal cursor, collecting all rows and gaps. Paginate outputs only; never narrow or split the manifest to evade budgets. `truncated` indicates a hard scan or response failure, not ordinary pagination. Restart on stale cursor or changed source.
2. Declare `review_mode` (`independent`, `assisted`, or `reused`, default `assisted`). Pass the current `fingerprint` and `examined` rows to `review_coverage`. Each row has a scenario `id` and structured `evidence` with `source: {path, line}`, `observation`, `input`, `expected`, `observed`, `disposition` (`refuted`, `finding` or `inconclusive`) and `rationale`. Supply `corroboration: {path, line}` for cross-stage refutations at the exact downstream location. Cite actual observations and test proof, not scenario or alert IDs. Do not mass self-attest.

Set the required evidence boolean `variants_complete` to true only when each relevant variant is resolved by specific source or execution evidence. A missing field, explicit null and malformed type may follow different paths. With false, a refutation counts as inconclusive. Keep findings visible. Reclassify an unresolved case only with new evidence or a documented correction to the original reasoning. A passing suite or a previous full-branch receipt alone cannot establish coverage of a staged change.
3. Keep the ordered `page_receipt` values from every page of the four passes. Call `review_finalize` with the same pinned scope and coverage input plus `passes` keyed by those four operation names, `verified_file_count` from the independent Git inventory, `independent_review` (`passed`, `failed` or `pending`) and `hypotheses`. Each hypothesis is a row with a unique ID and the same structured evidence as a scenario. Use ASCII letters, digits, hyphens or underscores for hypothesis IDs, up to 64 characters. Use `inconclusive` for pending claims. Receipts belong to the same server process. If coverage inputs change, collect the coverage pages again. If the fingerprint changes or the server restarts, repeat all passes.
4. Reconcile the final status and paginate all findings and gaps. `FINDINGS` can include unresolved gaps. A page receipt establishes a tool response. Supply independent review provenance and verify Git scope separately. The tools do not establish exhaustive semantic review.
5. For missing tools, unsupported or truncated paths, and remote reviews, inspect the complete Git manifest and exact-revision source through authorized reads. Use the verified base for removed paths and rename sources. Record manual evidence and unresolved gaps; recheck the revision and checkout state before handoff.

## Search operations

Pass the exact absolute checkout or linked-worktree path as `directory` on every search. Use a checkout under a configured `--root`. Call `search_status` with that directory to confirm coverage and inspect index state when starting work in a new checkout or diagnosing a rejected request. Without a directory, it reports all cached indexes and limits.

- A successful `search_status` with `directory` confirms coverage. `indexes: []` means no index is cached for that checkout, including before the first search or after LRU eviction (`index_state: "not_cached"`).
- If a scoped search unexpectedly returns no results after recent changes, check `search_status` for the same directory and retry the same search once with `refresh: true`. `generation` and `index_age_seconds` cannot prove freshness. An empty result alone does not justify switching tools.

- For Rust structural questions, use `search_symbols` with the exact, case-sensitive `name`, for example `{"directory":"/absolute/checkout","name":"parseOrder","include":["src/**/*.rs"]}`. It returns paths, 1-based lines and columns, and `kind: "definition"` or `"candidate_reference"`. These are syntax matches, not resolved references: inspect source to confirm scope and identity. Check `truncated`; narrow the glob or raise `limit` (maximum 100). Files over 10 MiB or unreadable are skipped. If unavailable, use `grep` for the exact name and inspect the Rust source.
- Use `find_files` with `query` for fuzzy filename search, `grep` with `literal` for one case-sensitive literal, or `multi_grep` with `literals` for alternatives in one scan. `search_text` is a minimal literal search returning paths and line numbers.
- Narrow `find_files`, `grep`, and `multi_grep` with checkout-relative `include` and `exclude` glob arrays. For example, use `{"directory":"/absolute/checkout","literal":"struct Request","include":["src/**/*.rs"],"exclude":["**/generated/**"],"mode":"files"}` with `grep` to locate files without retrieving lines.
- For `grep` and `multi_grep`, use `mode: "files"` for paths, `"count"` for per-file matching line counts, `"matches"` (default) for matching lines, or `"context"` for surrounding lines. Context defaults to 2 lines on each side and accepts 0–5. Use `multi_grep` with `{"directory":"/absolute/checkout","literals":["Request","Response"],"include":["src/**/*.rs"],"mode":"count"}` for a single scan of both alternatives.
- Prefer `format: "compact"` with `find_files`, `grep`, and `multi_grep` to reduce response size. Paths are strings, counts are `[path, count]`, and matches are grouped as `[path, rows]`. Each row is `[line, text, shortened]`, or `[line, text, before, after, shortened]` for context. The boolean indicates snippet shortening. Compact content searches skip files larger than 10 MiB. The default `json` format retains the existing objects and warning.
- `limit` defaults to 20 and accepts 1–100. Check `truncated` for partial results caused by the row or response byte limit. Long snippets can carry `text_truncated`. Narrow the query or glob when needed and read source for complete lines.
- Use `refresh: true` on a search when the index may predate relevant edits or generated files. Searches can run concurrently and responses may arrive out of order. Verify candidate paths, lines, and structural relationships against current source using the applicable file reader or graph tool.
- When the server or operation is unavailable, the path is outside its roots, or the query requires different coverage, use scoped filesystem MCP operations. An empty result from a different checkout is inconclusive.

For installation, use `search-mcp-install` to preview a registration containing the exact required roots. Preserve existing roots and other registrations. Apply only after approval, then reload the client and verify `search_status` and a scoped search in the intended checkout. The installer never reloads a running client.
