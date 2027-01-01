#[path = "../build/vanilla_cache.rs"]
mod vanilla_cache;

#[test]
fn cache_rejects_stale_incomplete_and_modified_data() -> Result<(), Box<dyn std::error::Error>> {
    let cache = tempfile::tempdir()?;
    let root = cache.path();
    let advancement = root.join("data/minecraft/advancement/story/root.json");
    std::fs::create_dir_all(advancement.parent().ok_or("missing parent")?)?;
    std::fs::write(&advancement, "original")?;
    assert!(!vanilla_cache::is_valid(root));
    vanilla_cache::write_manifest(root)?;
    assert!(vanilla_cache::is_valid(root));

    std::fs::write(&advancement, "modified")?;
    assert!(!vanilla_cache::is_valid(root));
    std::fs::write(&advancement, "original")?;
    std::fs::remove_file(&advancement)?;
    assert!(!vanilla_cache::is_valid(root));
    std::fs::write(&advancement, "original")?;

    let extra = root.join("data/minecraft/advancement/stale.json");
    std::fs::write(&extra, "stale")?;
    assert!(!vanilla_cache::is_valid(root));
    std::fs::remove_file(extra)?;

    let manifest_path = root.join(".pumpkin-vanilla-cache.json");
    let mut manifest: serde_json::Value = serde_json::from_slice(&std::fs::read(&manifest_path)?)?;
    manifest["version"] = serde_json::json!("26.3");
    std::fs::write(manifest_path, serde_json::to_vec(&manifest)?)?;
    assert!(!vanilla_cache::is_valid(root));
    Ok(())
}
