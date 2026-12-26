# Security policy

Report suspected vulnerabilities privately through GitHub's private vulnerability reporting feature. Do not include credentials or private checkout contents in public issues.

## Dependency exceptions

The verification workflow denies RustSec warnings. Two transitive warnings are temporarily accepted for the initial FFF 0.12.1 dependency graph.

- [RUSTSEC-2026-0706](https://rustsec.org/advisories/RUSTSEC-2026-0706.html) affects git2 0.21.0. Calling DiffBinaryFile::data can cause undefined behavior. The server does not call this API directly. Update FFF to a version using git2 0.22 or later and remove the exception.
- [RUSTSEC-2025-0141](https://rustsec.org/advisories/RUSTSEC-2025-0141.html) concerns unmaintained bincode 1.3.3, pulled in through heed and heed-types. Remove the exception when the dependency is replaced.

Run `cargo audit` locally to see the unfiltered warnings. Review these exceptions on every FFF update. The CI exceptions apply only while the listed package versions are present. New advisory IDs remain blocking.

`deny.toml` rejects unknown registries, unknown Git sources and duplicate dependencies. Its skip list contains only exact versions from the initial dependency graph that coexist with another release. Remove obsolete entries when updating the lockfile. Do not widen these ranges.

## Local access

Restrict server roots to trusted directories. A Git marker is not proof of repository ownership. Search responses may contain sensitive text from indexed files. Review output before sharing it.
