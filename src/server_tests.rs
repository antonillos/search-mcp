use super::*;

#[test]
fn evicts_least_recently_used_index() {
    let root = tempfile::tempdir().unwrap();
    let mut server = Server {
        roots: vec![root.path().canonicalize().unwrap()],
        indexes: VecDeque::new(),
    };
    let mut paths = Vec::new();
    for number in 0..5 {
        let path = root.path().join(number.to_string());
        std::fs::create_dir(&path).unwrap();
        std::fs::create_dir(path.join(".git")).unwrap();
        std::fs::write(path.join("file.txt"), "needle\n").unwrap();
        paths.push(path.canonicalize().unwrap());
    }
    for path in &paths[..4] {
        server
            .search(&json!({"directory": path, "literal": "needle"}))
            .unwrap();
    }
    server
        .search(&json!({"directory": paths[0], "literal": "needle"}))
        .unwrap();
    server
        .search(&json!({"directory": paths[4], "literal": "needle"}))
        .unwrap();
    let keys: Vec<_> = server.indexes.iter().map(|(path, _, _)| path).collect();
    assert_eq!(keys, vec![&paths[4], &paths[0], &paths[3], &paths[2]]);
}
