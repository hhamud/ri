use ri_cage::registry::{load, save};

pub fn registry(data: &[u8]) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("registry.json");
    std::fs::write(&path, data).ok();
    let entries = load(&path);
    if save(&path, &entries).is_ok() {
        let entries2 = load(&path);
        assert_eq!(entries.len(), entries2.len());
    }
    let nested = dir.path().join("a/b/registry.json");
    let _ = save(&nested, &entries);
    let mut hostile = Vec::from(data);
    hostile.extend_from_slice(b"\n");
    hostile.extend_from_slice(data);
    std::fs::write(&path, &hostile).ok();
    let _ = load(&path);
}
