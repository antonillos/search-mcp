---
name: search-mcp
description: Find filenames, literal text, and Rust syntax definitions and candidate references in a local Git checkout or linked worktree with search-mcp.
---

# Search a Git checkout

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
