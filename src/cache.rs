use search_mcp::Index;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Condvar, Mutex, MutexGuard,
    atomic::{AtomicU64, Ordering},
};

#[cfg(unix)]
fn identity(path: &Path) -> Result<(u64, u64), String> {
    use std::os::unix::fs::MetadataExt;
    let metadata = path
        .metadata()
        .map_err(|error| format!("invalid directory: {error}"))?;
    Ok((metadata.dev(), metadata.ino()))
}

#[cfg(not(unix))]
fn identity(path: &Path) -> Result<std::time::SystemTime, String> {
    path.metadata()
        .and_then(|metadata| metadata.created())
        .map_err(|error| format!("cannot identify directory: {error}"))
}

#[cfg(unix)]
type Identity = (u64, u64);
#[cfg(not(unix))]
type Identity = std::time::SystemTime;

#[derive(Default)]
struct Slot {
    state: Mutex<State>,
    complete: Condvar,
}

#[derive(Default)]
struct State {
    generation: u64,
    building: bool,
    built_at: Option<(String, std::time::Instant)>,
    outcome: Option<(Identity, Result<Arc<Index>, String>)>,
    active: usize,
}

pub struct Lease {
    slot: Arc<Slot>,
    index: Option<Arc<Index>>,
}

impl Lease {
    pub fn index(&self) -> &Index {
        self.index.as_deref().expect("lease owns index")
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        drop(self.index.take());
        let mut state = lock(&self.slot.state);
        state.active -= 1;
        if state.active == 0 {
            self.slot.complete.notify_all();
        }
    }
}

pub struct Cache {
    roots: Vec<PathBuf>,
    indexes: Mutex<VecDeque<(PathBuf, Arc<Slot>)>>,
    capacity: usize,
    budget: u64,
    builds: AtomicU64,
    evictions: AtomicU64,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Cache {
    pub fn new(roots: Vec<PathBuf>, capacity: usize, budget: u64) -> Self {
        Self {
            roots,
            indexes: Mutex::default(),
            capacity,
            budget,
            builds: AtomicU64::default(),
            evictions: AtomicU64::default(),
        }
    }

    pub fn directory(&self, args: &Value) -> Result<PathBuf, String> {
        let path = args
            .get("directory")
            .and_then(Value::as_str)
            .map(Path::new)
            .filter(|path| path.is_absolute())
            .ok_or("directory must be an absolute path")?;
        let path = path
            .canonicalize()
            .map_err(|error| format!("invalid directory: {error}"))?;
        if !path.is_dir() || !self.roots.iter().any(|root| path.starts_with(root)) {
            return Err("directory is outside the configured roots".into());
        }
        let git = std::fs::symlink_metadata(path.join(".git"))
            .map_err(|_| "directory must be a Git checkout")?;
        if !(git.file_type().is_file() || git.file_type().is_dir()) {
            return Err("directory must contain a non-symlink .git file or directory".into());
        }
        Ok(path)
    }

    pub fn get(&self, path: &Path, refresh: bool) -> Result<Lease, String> {
        let current = identity(path)?;
        let slot = {
            let mut entries = lock(&self.indexes);
            let existing = entries.iter().position(|(key, _)| key == path);
            let slot = if let Some(position) = existing {
                entries.remove(position).expect("position exists").1
            } else {
                if entries.len() == self.capacity {
                    let idle = entries
                        .iter()
                        .rposition(|(_, slot)| Arc::strong_count(slot) == 1)
                        .ok_or("all index slots are in use; retry when a search completes")?;
                    entries.remove(idle);
                    self.evictions.fetch_add(1, Ordering::Relaxed);
                }
                Arc::new(Slot::default())
            };
            entries.push_front((path.into(), Arc::clone(&slot)));
            slot
        };
        let mut state = lock(&slot.state);
        let starting_generation = state.generation;
        loop {
            let same_checkout = state.outcome.as_ref().is_some_and(|(id, _)| *id == current);
            let completed_in_flight = state.generation != starting_generation;
            if same_checkout
                && (completed_in_flight
                    || (!refresh
                        && state
                            .outcome
                            .as_ref()
                            .is_some_and(|(_, outcome)| outcome.is_ok())))
            {
                break;
            }
            if state.building || state.active != 0 {
                state = slot
                    .complete
                    .wait(state)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                continue;
            }

            state.building = true;
            state.built_at = None;
            let previous = state.outcome.take();
            drop(state);
            drop(previous);
            self.builds.fetch_add(1, Ordering::Relaxed);
            let result = self.build(path).and_then(|index| {
                if identity(path)? == current {
                    Ok(Arc::new(index))
                } else {
                    Err("checkout changed during index construction; retry the request".into())
                }
            });
            state = lock(&slot.state);
            if result.is_ok() {
                state.built_at = time::OffsetDateTime::now_utc()
                    .format(&time::format_description::well_known::Rfc3339)
                    .ok()
                    .map(|timestamp| (timestamp, std::time::Instant::now()));
            }
            state.outcome = Some((current, result));
            state.generation = state.generation.wrapping_add(1);
            state.building = false;
            slot.complete.notify_all();
            break;
        }
        let (_, result) = state.outcome.as_ref().expect("build completed");
        let index = Arc::clone(result.as_ref().map_err(Clone::clone)?);
        state.active += 1;
        drop(state);
        Ok(Lease {
            slot,
            index: Some(index),
        })
    }

    fn build(&self, path: &Path) -> Result<Index, String> {
        let share = self.budget / self.capacity as u64;
        let metadata_budget = share / 2;
        let mut estimated_bytes = 0u64;
        for entry in ignore::WalkBuilder::new(path).follow_links(false).build() {
            let entry =
                entry.map_err(|error| format!("cannot estimate checkout index size: {error}"))?;
            let name_length = entry.path().as_os_str().len() as u64;
            estimated_bytes += 768 + 4 * name_length;
            if estimated_bytes > metadata_budget {
                return Err(format!(
                    "checkout exceeds the per-index metadata admission budget of {metadata_budget} bytes"
                ));
            }
        }
        Index::with_budget(path, share - metadata_budget)
    }

    pub fn status(&self, path: Option<&Path>) -> Value {
        let entries = lock(&self.indexes).clone();
        let indexes: Vec<_> = entries
            .iter()
            .filter(|(key, _)| path.is_none_or(|path| key == path))
            .map(|(key, slot)| {
                let state = lock(&slot.state);
                let (status, cached_bytes) = if state.building {
                    ("building", 0)
                } else {
                    match &state.outcome {
                        Some((_, Ok(index))) => ("ready", index.cached_bytes()),
                        Some((_, Err(_))) => ("failed", 0),
                        None => ("pending", 0),
                    }
                };
                json!({"directory": key, "state": status, "cached_bytes": cached_bytes,
                "generation": state.generation,
                "last_built_at": state.built_at.as_ref().map(|(timestamp, _)| timestamp),
                "index_age_seconds": state.built_at.as_ref().map(|(_, start)| start.elapsed().as_secs())})
            })
            .collect();
        let mut report = json!({
            "index_capacity": self.capacity,
            "active_indexes": entries.len(),
            "memory_budget_bytes": self.budget,
            "content_cache_budget_per_index_bytes": (self.budget / self.capacity as u64).div_ceil(2),
            "metadata_admission_budget_per_index_bytes": self.budget / self.capacity as u64 / 2,
            "index_builds": self.builds.load(Ordering::Relaxed),
            "index_evictions": self.evictions.load(Ordering::Relaxed),
            "indexes": indexes,
        });
        if path.is_some() {
            report["covered"] = json!(true);
            let index = &report["indexes"][0];
            let state = index["state"].as_str().unwrap_or("not_cached");
            report["index_state"] = json!(state);
            for field in ["generation", "last_built_at", "index_age_seconds"] {
                report[field] = report["indexes"][0][field].clone();
            }
        }
        report
    }
}
