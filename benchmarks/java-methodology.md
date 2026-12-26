# Java search benchmark

The corpora contain unchanged Java files from [Apache POI 5.5.0](https://archive.apache.org/dist/poi/release/src/apache-poi-src-5.5.0-20251106.zip) and [Apache Lucene 9.12.1](https://archive.apache.org/dist/lucene/java/9.12.1/lucene-9.12.1-src.tgz). Extract the release archives and pass their top-level source directories to the benchmark. The harness selects Java files, copies them under their original relative paths to isolated temporary Git checkouts, and removes those directories on exit. Git is required to initialize each checkout so the MCP server accepts the staged directory.

```sh
cargo build --locked --release --bin search-mcp
cargo run --locked --release --example java_benchmark -- \
  /path/to/apache-poi-src-5.5.0-20251106 /path/to/lucene-9.12.1 7 \
  "$PWD/target/release/search-mcp"
```

Each corpus gets seven paired trials with alternating engine order. Each engine runs in a fresh subprocess. FFF uses the production `Index::new` and `Index::search` API. The ripgrep baseline runs the native `ignore`, `grep-regex`, and `grep-searcher` crates with four search workers. Both engines materialize, sort, and deduplicate matching paths and line numbers. The harness requires exact equality for every query in every run.

The FFF index setup time starts immediately before `Index::new`. Both engines run one untimed `package ` search, followed by five timed case-sensitive literal searches that include broad, sparse, and absent results. The warm p50 and p95 use nearest-rank percentiles across 35 searches per corpus and engine. Staging and warmups leave the OS file cache in its ordinary state. Ripgrep scans files for each query. The index setup measurement therefore represents a new FFF index over staged files.

CPU user, system, and total time cover setup, the untimed search, and five timed searches. Peak RSS is measured in each subprocess with `getrusage(RUSAGE_SELF)` before serializing results. On macOS, RSS is reported in bytes. Timing excludes setup of the parent benchmark, process launch, serialization, and MCP transport.

For the optional MCP token measurement, the release server runs against the same staged corpus and returns `grep` results for `public class` in `matches` and `files` modes, each capped at 100 rows. The benchmark counts the actual MCP text content with tiktoken's `o200k_base` encoding, then counts a pretty-printed JSON serialization of the same payload. This measures compact serialization separately from changing the requested information to paths only. Counts exclude the JSON-RPC envelope, tool schemas, and client UI text.

The optional live FFF comparison uses a captured `fff` grep response for `route_correct_terminal` in `skills/antdev/references/routing.md` in the antonillos-skills checkout. The `compare-live-fff` mode checks matching paths and line numbers and verifies any ellipsized FFF text against the corresponding MCP text. It counts the complete FFF text and the MCP text with the same tokenizer. The recorded result depends on the checkout and capture at measurement time.

[Results](java-results.json)
