#[path = "../build/definition_resources.rs"]
mod definition_resources;

#[test]
fn conventional_tags_follow_source_additions_and_deletions()
-> Result<(), Box<dyn std::error::Error>> {
    let assets = tempfile::tempdir()?;
    let datapack = assets.path().join("datapack");
    let stale = datapack.join("data/c/tags/item/stale.json");
    let source = assets.path().join("conventional_tags/data/c/tags/item");
    std::fs::create_dir_all(stale.parent().ok_or("Missing parent")?)?;
    std::fs::create_dir_all(&source)?;
    std::fs::write(stale, "{}")?;
    std::fs::write(source.join("first.json"), "{}")?;
    let collect = || definition_resources::collect_resources(&datapack);
    assert_eq!(
        collect()?,
        [("c:tags/item/first".to_owned(), source.join("first.json"))]
    );
    std::fs::write(source.join("second.json"), "{}")?;
    assert_eq!(collect()?.len(), 2);
    std::fs::remove_file(source.join("first.json"))?;
    assert_eq!(
        collect()?,
        [("c:tags/item/second".to_owned(), source.join("second.json"))]
    );
    Ok(())
}
