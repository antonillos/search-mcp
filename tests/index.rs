use std::fs;
use std::sync::Arc;
use std::time::{Duration, Instant};

use search_mcp::Index;

#[test]
fn finds_literal_lines_with_case_and_punctuation() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("a.txt"), "a.b a.b\nA.B\naXb\n  a.b  \n").unwrap();
    let index = Index::new(root.path()).unwrap();
    assert_eq!(
        index.search("a.b").unwrap(),
        vec![("a.txt".into(), 1), ("a.txt".into(), 4)]
    );
    assert_eq!(index.search("A.B").unwrap(), vec![("a.txt".into(), 2)]);
    assert_eq!(index.search("  a.b  ").unwrap(), vec![("a.txt".into(), 4)]);
}

#[test]
fn isolates_roots_and_supports_concurrent_searches() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    fs::write(first.path().join("a.txt"), "needle\n").unwrap();
    fs::write(second.path().join("b.txt"), "needle\n").unwrap();
    let index = Arc::new(Index::new(first.path()).unwrap());
    let other = Index::new(second.path()).unwrap();
    let handles: Vec<_> = (0..4)
        .map(|_| {
            let index = Arc::clone(&index);
            std::thread::spawn(move || index.search("needle").unwrap())
        })
        .collect();
    for handle in handles {
        assert_eq!(handle.join().unwrap(), vec![("a.txt".into(), 1)]);
    }
    assert_eq!(other.search("needle").unwrap(), vec![("b.txt".into(), 1)]);
}

#[test]
fn returns_all_matching_lines_and_pages() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("many.txt"), "needle\n".repeat(1500)).unwrap();
    for i in 0..1100 {
        fs::write(root.path().join(format!("{i:04}.txt")), "needle\n").unwrap();
    }
    let index = Index::new(root.path()).unwrap();
    let hits = index.search("needle").unwrap();
    assert_eq!(hits.len(), 2600);
    assert!(hits.contains(&("many.txt".into(), 1500)));
}

#[cfg(unix)]
#[test]
fn does_not_follow_links_outside_root() {
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("secret.txt"), "needle\n").unwrap();
    std::os::unix::fs::symlink(outside.path(), root.path().join("escape")).unwrap();
    let index = Index::new(root.path()).unwrap();
    assert!(index.search("needle").unwrap().is_empty());
}

#[test]
fn sees_modified_file() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("a.txt");
    fs::write(&path, "before\n").unwrap();
    let index = Index::new(root.path()).unwrap();
    assert_eq!(index.search("before").unwrap(), vec![("a.txt".into(), 1)]);
    fs::write(&path, "after\n").unwrap();
    wait_for_hits(&index, "after", vec![("a.txt".into(), 1)]);
    let new_path = root.path().join("b.txt");
    fs::write(&new_path, "after\n").unwrap();
    wait_for_hits(
        &index,
        "after",
        vec![("a.txt".into(), 1), ("b.txt".into(), 1)],
    );
    fs::remove_file(new_path).unwrap();
    wait_for_hits(&index, "after", vec![("a.txt".into(), 1)]);
}

fn wait_for_hits(index: &Index, literal: &str, expected: Vec<(String, u64)>) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if index.search(literal).unwrap() == expected {
            break;
        }
        assert!(Instant::now() < deadline, "file change was not observed");
        std::thread::sleep(Duration::from_millis(50));
    }
}
