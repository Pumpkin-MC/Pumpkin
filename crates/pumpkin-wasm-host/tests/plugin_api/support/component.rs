use std::{collections::BTreeMap, path::PathBuf, sync::OnceLock, time::UNIX_EPOCH};

pub(crate) fn directory() -> PathBuf {
    static DIRECTORY: OnceLock<PathBuf> = OnceLock::new();
    DIRECTORY.get_or_init(|| {
        let path = std::env::var_os("PUMPKIN_PLUGIN_FIXTURES").map_or_else(|| {
            let target = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
            let pointer = target.parent().unwrap().join("plugin-api-fixtures/prepared.json");
            let prepared = std::fs::read(&pointer).expect(
                "prepare fixtures first: python3 .github/scripts/plugin_api_tests.py --prepare-only",
            );
            serde_json::from_slice(&prepared).expect("prepared fixture directory")
        }, PathBuf::from);
        let sources = std::fs::read(path.join("sources.json")).expect("fixture source metadata");
        let sources: BTreeMap<PathBuf, [u64; 2]> = serde_json::from_slice(&sources)
            .expect("fixture source metadata");
        let workspace = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize()
            .expect("fixture workspace");
        assert!(sources.contains_key(&workspace.join("Cargo.lock")),
            "fixtures belong to another checkout; prepare them again with python3 .github/scripts/plugin_api_tests.py --prepare-only");
        for (source, expected) in sources {
            let metadata = std::fs::metadata(&source).expect("fixture source file");
            let modified = u64::try_from(metadata.modified().unwrap().duration_since(UNIX_EPOCH)
                .unwrap().as_nanos()).unwrap();
            assert_eq!([metadata.len(), modified], expected,
                "{} changed; prepare fixtures again with python3 .github/scripts/plugin_api_tests.py --prepare-only",
                source.display());
        }
        path
    }).clone()
}

pub(crate) fn fixture_path(fixture: &str) -> PathBuf {
    let path = directory().join(format!("{fixture}.wasm"));
    assert!(
        path.is_file(),
        "missing prepared fixture: {}",
        path.display()
    );
    path
}
