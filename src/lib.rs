use std::path::Path;
use std::time::{Duration, Instant};

use fff_search::grep::{Casing, GrepMode, GrepSearchOptions};
use fff_search::{
    ContentCacheBudget, FFFMode, FilePicker, FilePickerOptions, FuzzySearchOptions, PaginationArgs,
    QueryParser, SharedFilePicker, SharedFrecency,
};

pub struct Index {
    picker: SharedFilePicker,
}

impl Index {
    pub fn new(root: &Path) -> Result<Self, String> {
        Self::with_budget(root, 32 * 1024 * 1024)
    }

    pub fn with_budget(root: &Path, max_bytes: u64) -> Result<Self, String> {
        let root = root.canonicalize().map_err(|error| error.to_string())?;
        if !root.is_dir() {
            return Err("index root must be a directory".into());
        }
        let base_path = root
            .to_str()
            .ok_or("index root is not valid UTF-8")?
            .to_owned();
        let picker = SharedFilePicker::default();
        let mut budget = ContentCacheBudget::with_max_files(4096);
        budget.max_bytes = max_bytes;
        FilePicker::new_with_shared_state(
            picker.clone(),
            SharedFrecency::default(),
            FilePickerOptions {
                base_path,
                mode: FFFMode::Ai,
                follow_symlinks: false,
                watch: true,
                enable_mmap_cache: max_bytes > 0,
                cache_budget: Some(budget),
                enable_content_indexing: true,
                ..Default::default()
            },
        )
        .map_err(|error| error.to_string())?;
        let index = Self { picker };
        if !index.picker.wait_for_scan(Duration::from_secs(30)) {
            return Err("index scan did not complete within 30 seconds".into());
        }
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let ready = index
                .picker
                .read()
                .map_err(|error| error.to_string())?
                .as_ref()
                .is_some_and(|picker| picker.is_watcher_ready());
            if ready {
                break;
            }
            if Instant::now() >= deadline {
                return Err("index watcher did not become ready within 30 seconds".into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(index)
    }

    pub fn cached_bytes(&self) -> u64 {
        self.picker
            .read()
            .ok()
            .and_then(|guard| {
                guard.as_ref().map(|picker| {
                    picker
                        .cache_budget()
                        .cached_bytes
                        .load(std::sync::atomic::Ordering::Relaxed)
                })
            })
            .unwrap_or(0)
    }

    pub fn find_files(
        &self,
        query: &str,
        mut select: impl FnMut(&str) -> bool,
    ) -> Result<(), String> {
        let guard = self.picker.read().map_err(|error| error.to_string())?;
        let picker = guard.as_ref().ok_or("index is not initialized")?;
        let parser = QueryParser::default();
        let query = parser.parse(query);
        let mut offset = 0;
        loop {
            let result = picker.fuzzy_search(
                &query,
                None,
                FuzzySearchOptions {
                    max_threads: 1,
                    pagination: PaginationArgs { offset, limit: 128 },
                    ..Default::default()
                },
            );
            if result.items.is_empty() {
                break;
            }
            for item in &result.items {
                if !select(&item.relative_path(picker)) {
                    return Ok(());
                }
            }
            offset += result.items.len();
            if offset >= result.total_matched {
                break;
            }
        }
        Ok(())
    }

    pub fn visit_matches(
        &self,
        literals: &[&str],
        context: usize,
        max_matches_per_file: usize,
        mut visit: impl FnMut(&str, u64, &str, &[String], &[String]) -> bool,
    ) -> Result<(), String> {
        let guard = self.picker.read().map_err(|error| error.to_string())?;
        let picker = guard.as_ref().ok_or("index is not initialized")?;
        let mut file_offset = 0;
        loop {
            let options = GrepSearchOptions {
                mode: GrepMode::PlainText,
                casing: Some(Casing::Sensitive),
                smart_case: false,
                max_file_size: 10 * 1024 * 1024,
                max_matches_per_file,
                before_context: context,
                after_context: context,
                file_offset,
                page_limit: 64,
                time_budget_ms: 0,
                enforce_time_budget: false,
                ..Default::default()
            };
            let result = picker.multi_grep(literals, &[], &options);
            for item in &result.matches {
                if !visit(
                    &result.files[item.file_index].relative_path(picker),
                    item.line_number,
                    &item.line_content,
                    &item.context_before,
                    &item.context_after,
                ) {
                    return Ok(());
                }
            }
            if result.next_file_offset == 0 {
                return Ok(());
            }
            if result.next_file_offset <= file_offset {
                return Err("search pagination did not advance".into());
            }
            file_offset = result.next_file_offset;
        }
    }

    pub fn search(&self, literal: &str) -> Result<Vec<(String, u64)>, String> {
        let guard = self.picker.read().map_err(|error| error.to_string())?;
        let picker = guard.as_ref().ok_or("index is not initialized")?;
        let mut hits = Vec::new();
        let mut file_offset = 0;
        loop {
            let options = GrepSearchOptions {
                mode: GrepMode::PlainText,
                casing: Some(Casing::Sensitive),
                smart_case: false,
                max_file_size: 10 * 1024 * 1024,
                max_matches_per_file: 0,
                file_offset,
                page_limit: 1000,
                time_budget_ms: 0,
                enforce_time_budget: false,
                ..Default::default()
            };
            let result = picker.multi_grep(&[literal], &[], &options);
            for item in &result.matches {
                hits.push((
                    result.files[item.file_index]
                        .relative_path(picker)
                        .to_owned(),
                    item.line_number,
                ));
            }
            if result.next_file_offset == 0 {
                break;
            }
            if result.next_file_offset <= file_offset {
                return Err("search pagination did not advance".into());
            }
            file_offset = result.next_file_offset;
        }
        hits.sort_unstable();
        hits.dedup();
        Ok(hits)
    }
}

impl Drop for Index {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.picker.write()
            && let Some(picker) = guard.as_mut()
        {
            picker.stop_background_monitor();
        }
    }
}
