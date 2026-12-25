//! Cargo consumers own separate output directories. Only the CLI publishes WIT.
use crate::{CURRENT, api, events, operations};
use heck::ToKebabCase;
use std::{
    collections::BTreeMap,
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

const API_HEADER: &str = "// Generated from pumpkin-plugin-host by pumpkin-api-compiler.\n";

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub(crate) fn write_changed(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(tmp) = stage(path, bytes)? {
        tmp.persist(path)?;
    }
    Ok(())
}

fn stage(path: &Path, bytes: &[u8]) -> io::Result<Option<tempfile::NamedTempFile>> {
    match fs::read(path) {
        Ok(old) if old == bytes => return Ok(None),
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(parent)?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    if let Ok(meta) = path.metadata() {
        tmp.as_file().set_permissions(meta.permissions())?;
    }
    tmp.write_all(bytes)?;
    Ok(Some(tmp))
}

impl events::Contract {
    pub fn wit_dir(&self) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../crates/pumpkin-plugin-wit")
            .join(format!("v{}", self.version))
    }

    /// Check or publish only the interfaces generated from plugin Rust sources.
    pub fn sync_events(&self, check: bool) -> Result<()> {
        self.sync_package(check, BTreeMap::new(), BTreeMap::new())
    }

    /// Resolve the entire candidate before replacing any WIT, ABI or host files.
    pub fn sync_package(
        &self,
        check: bool,
        mut interfaces: BTreeMap<PathBuf, String>,
        mut outputs: BTreeMap<PathBuf, String>,
    ) -> Result<()> {
        if !check {
            crate::versions::ensure_development()?;
        }
        // Event projection reads the host imports collected here.
        let modules = api::collect(Path::new(api::SOURCE))?;
        let events = events::collect()?;
        let (resolved, wit) = self.compile(&events)?;
        interfaces.insert("event.wit".into(), wit);
        let mut files = self.inputs(&modules)?;
        for (name, group) in group_modules(&modules) {
            let path = PathBuf::from(format!("{name}.wit"));
            let has_local_wit = group.iter().any(|m| m.has_local_wit());
            let has_marker = interfaces
                .get(&path)
                .is_some_and(|c| c.contains(crate::MARKER));
            if has_marker && !has_local_wit {
                return Err(format!(
                    "{} has generated operations without a matching Rust module",
                    path.display()
                )
                .into());
            }
            if (group.iter().any(|m| m.external_wit) || has_marker)
                && let Some(candidate) = interfaces.remove(&path)
            {
                files.insert(path, candidate);
            }
        }
        let extra_owners: std::collections::BTreeSet<&str> = modules
            .iter()
            .flat_map(|m| {
                m.structural
                    .iter()
                    .map(|(owner, _)| owner.as_str())
                    .chain(m.owned_types.iter().map(|(owner, _)| owner.as_str()))
                    .chain(m.operations.iter().filter_map(|o| {
                        o.resource_method.as_ref().map(|(owner, _)| owner.as_str())
                    }))
            })
            .collect();
        for owner in extra_owners {
            let path = PathBuf::from(format!("{owner}.wit"));
            if let Some(candidate) = interfaces.remove(&path) {
                files.insert(path, candidate);
            }
        }
        interfaces.extend(api_files(&modules, &files)?);
        for (name, contents) in interfaces {
            if name.file_name() != Some(name.as_os_str())
                || !name.extension().is_some_and(|e| e == "wit")
            {
                return Err(format!("invalid interface filename {}", name.display()).into());
            }
            outputs.insert(self.wit_dir().join(&name), contents.clone());
            files.insert(name, contents);
        }
        let package = resolve_package(&files)?;
        let full_version = crate::plugin_package_version(&package)?;
        if !full_version.starts_with(&format!("{}.", self.version)) {
            return Err(format!(
                "resolved package version {full_version} does not match track {}",
                self.version
            )
            .into());
        }
        events::bindings::generate(BindingTarget::Host, &resolved, &package)?;
        host_glue(&modules, &package)?;
        let registrations = events::bindings::generate(BindingTarget::Sdk, &resolved, &package)?;
        let sdk = crate::sdk::generate(&package, &modules)?;
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/pumpkin-plugin-api");
        outputs.insert(root.join("src/generated/event_bindings.rs"), registrations);
        outputs.insert(
            root.join("src/generated/sdk.rs"),
            prettyplease::unparse(&syn::parse2(sdk)?),
        );
        let settings = fs::read_to_string(root.join("bindings.rs.in"))?;
        let (bindings, wit) = assemble_sdk_snapshot(&full_version, &files, &settings)?;
        outputs.insert(root.join("src/generated/bindings.rs"), bindings);
        outputs.insert(root.join("wit/plugin.wit"), wit);
        let mut changes = Vec::new();
        for (path, contents) in outputs {
            if check {
                if fs::read(&path)? != contents.as_bytes() {
                    return Err(format!("v{} {} is stale", self.version, path.display()).into());
                }
            } else if let Some(tmp) = stage(&path, contents.as_bytes())? {
                changes.push((path, tmp));
            }
        }
        if check {
            if self.read_lock()?.len() != events.len() {
                return Err("event ABI lock is stale".into());
            }
        } else {
            let lock = Path::new(self.lock);
            let mut rollback = vec![(lock.to_owned(), Some(fs::read(lock)?))];
            for (path, _) in &changes {
                let old = match fs::read(path) {
                    Ok(bytes) => Some(bytes),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => None,
                    Err(e) => return Err(e.into()),
                };
                rollback.push((path.clone(), old));
            }
            self.resolve_and_update(&events)?;
            for (index, (path, tmp)) in changes.into_iter().enumerate() {
                if let Err(e) = tmp.persist(path) {
                    for (path, bytes) in &rollback[..=index] {
                        if let Some(bytes) = bytes {
                            write_changed(path, bytes)?
                        } else {
                            fs::remove_file(path)?
                        }
                    }
                    return Err(e.into());
                }
            }
        }
        Ok(())
    }

    fn inputs(&self, modules: &[api::Interface]) -> Result<BTreeMap<PathBuf, String>> {
        let mut files = BTreeMap::new();
        for file in fs::read_dir(self.wit_dir())? {
            let file = file?;
            let path = file.path();
            if !path.extension().is_some_and(|ext| ext == "wit")
                || path.ends_with("event.wit")
                || path.ends_with("plugin.wit")
            {
                continue;
            }
            let contents = fs::read_to_string(&path)?;
            let matching: Vec<_> = path
                .file_stem()
                .map(|name| {
                    modules
                        .iter()
                        .filter(|m| name == m.name.as_str())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let has_local_wit = matching.iter().any(|m| m.has_local_wit());
            let is_external = matching.iter().any(|m| m.external_wit)
                || (contents.contains(crate::MARKER) && has_local_wit);
            let discovered = !is_external && has_local_wit;
            if contents.contains(crate::MARKER) && !has_local_wit {
                return Err(format!(
                    "{} has generated operations without a matching Rust module",
                    path.display()
                )
                .into());
            }
            match (discovered, contents.starts_with(API_HEADER)) {
                (true, true) => continue,
                (true, false) => {
                    return Err(format!(
                        "{} conflicts with a handwritten interface",
                        path.display()
                    )
                    .into());
                }
                (false, true) => {
                    return Err(format!(
                        "{} no longer has a Rust declaration, review its removal",
                        path.display()
                    )
                    .into());
                }
                (false, false) => {
                    files.insert(file.file_name().into(), contents);
                }
            }
        }
        Ok(files)
    }
}

fn group_modules(modules: &[api::Interface]) -> BTreeMap<&str, Vec<&api::Interface>> {
    let mut grouped = BTreeMap::<&str, Vec<&api::Interface>>::new();
    for module in modules {
        grouped
            .entry(module.name.as_str())
            .or_default()
            .push(module);
    }
    grouped
}

fn api_files(
    modules: &[api::Interface],
    inputs: &BTreeMap<PathBuf, String>,
) -> Result<BTreeMap<PathBuf, String>> {
    let mut files = BTreeMap::new();
    let (prefix, suffix) = crate::template_parts(CURRENT.world)?;
    let mut world = prefix.to_owned();
    for (name, group) in group_modules(modules) {
        let path = PathBuf::from(format!("{name}.wit"));
        let external = group.iter().any(|m| m.external_wit)
            || inputs
                .get(&path)
                .is_some_and(|input| input.contains(crate::MARKER));
        if external {
            if !group.iter().any(|m| m.has_local_wit()) {
                continue;
            }
            let input = inputs
                .get(&path)
                .ok_or_else(|| format!("missing registry types in {}", path.display()))?;
            let (prefix, _) = crate::template_parts(input)?;
            let content =
                operations::append_declarations_group(&group, format!("{prefix}{}", crate::MARKER));
            files.insert(path, content);
            continue;
        }
        if !group.iter().any(|m| m.has_local_wit()) {
            continue;
        }
        if matches!(name, "plugin" | "event") {
            return Err(format!("reserved interface name {name}").into());
        }
        // A generated interface states its version, so none can appear by accident.
        if group.iter().all(|m| m.since.is_none()) {
            return Err(format!(
                "{name}: a module that creates a WIT interface must declare API_SINCE"
            )
            .into());
        }
        world.push_str(&format!(
            "    import {};\n",
            wit_encoder::Ident::new(name.to_owned())
        ));
        files.insert(
            path,
            format!("{API_HEADER}{}", operations::wit_group(&group)),
        );
    }
    world.push_str(suffix);
    let mut by_owner = BTreeMap::<PathBuf, BTreeMap<_, _>>::new();
    for (owner, def) in modules.iter().flat_map(|m| &m.structural) {
        let path = PathBuf::from(format!("{owner}.wit"));
        let name = def.name.to_kebab_case();
        if by_owner
            .entry(path)
            .or_default()
            .insert(name.clone(), def)
            .is_some()
        {
            return Err(format!("duplicate structural declaration {owner}.{name}").into());
        }
    }
    for (path, input) in inputs {
        let types = by_owner.remove(path).unwrap_or_default();
        if types.is_empty() && !input.contains("// Generated type ") {
            continue;
        }
        let source = files.get(path).unwrap_or(input);
        let rendered = operations::structural_types(source, types)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        files.insert(path.clone(), rendered);
    }
    if let Some(path) = by_owner.keys().next() {
        return Err(format!("missing structural owner {}", path.display()).into());
    }
    operations::resource_methods(modules, inputs, &mut files)?;
    files.insert("plugin.wit".into(), world);
    Ok(files)
}

fn assemble_sdk_snapshot(
    full_version: &str,
    files: &BTreeMap<PathBuf, String>,
    settings_template: &str,
) -> Result<(String, String)> {
    // Ship a self-contained snapshot. All source files belong to the same package.
    let mut wit = format!("package pumpkin:plugin@{full_version};\n");
    for (path, contents) in files {
        wit.push_str(&format!("\n// {}\n", path.display()));
        for line in contents
            .lines()
            .filter(|l| !l.trim_start().starts_with("package "))
        {
            wit.push_str(line.trim_end());
            wit.push('\n');
        }
    }
    let mut resolved = wit_parser::Resolve::default();
    resolved.push_str("plugin.wit", &wit)?;
    let actual = crate::plugin_package_version(&resolved)?;
    if actual != full_version {
        return Err(
            format!("SDK snapshot package version {actual} does not match {full_version}").into(),
        );
    }
    Ok((settings_template.replace("$VERSION", full_version), wit))
}

fn resolve_package(files: &BTreeMap<PathBuf, String>) -> Result<wit_parser::Resolve> {
    let mut sources = wit_parser::SourceMap::new();
    for (name, contents) in files {
        sources.push(name, contents.as_str());
    }
    let group = sources.parse().map_err(|(_, e)| e)?;
    let mut resolve = wit_parser::Resolve::default();
    resolve.push_group(group)?;
    Ok(resolve)
}

// WIT can resolve even when a Rust import expects a different kind of type.
// Check the same mappings before syncing the contract and when building the host.
fn host_glue(
    modules: &[api::Interface],
    package: &wit_parser::Resolve,
) -> Result<proc_macro2::TokenStream> {
    // Retained resources can have no generated methods, so WIT resolution alone
    // cannot catch a missing or incorrectly named backing handle.
    for handle in modules.iter().flat_map(|module| module.handles.values()) {
        let name = handle.name.to_kebab_case();
        let ty = package
            .interfaces
            .iter()
            .find(|(_, interface)| interface.name.as_ref() == Some(&handle.owner))
            .and_then(|(_, interface)| interface.types.get(&name));
        if !ty
            .is_some_and(|id| matches!(package.types[*id].kind, wit_parser::TypeDefKind::Resource))
        {
            return Err(format!("unresolved resource {}.{name}", handle.owner).into());
        }
    }
    let mut glue = operations::opaque_handles(modules, package)?;
    for module in modules {
        glue.extend(operations::imported_enums(module, package)?);
    }
    for group in group_modules(modules).into_values() {
        glue.extend(operations::host_group(&group)?);
    }
    Ok(glue)
}

pub(crate) enum BindingTarget {
    Host,
    Sdk,
}

/// Prepare bindings for the native and Wasmtime hosts.
pub fn prepare_bindings() -> Result<()> {
    let out = PathBuf::from(env::var_os("OUT_DIR").ok_or("Cargo did not set OUT_DIR")?);
    let dir = out.join("wit");
    println!("cargo::rerun-if-changed={}", events::SOURCE);
    println!(
        "cargo::rerun-if-changed={}/contracts",
        env!("CARGO_MANIFEST_DIR")
    );
    println!(
        "cargo::rerun-if-changed={}/../../crates/pumpkin-plugin-wit",
        env!("CARGO_MANIFEST_DIR")
    );
    crate::versions::verify_frozen()?;
    println!("cargo::rerun-if-changed={}", api::SOURCE);
    let events = events::collect()?;
    let modules = api::collect(Path::new(api::SOURCE))?;
    if crate::versions::is_frozen()? {
        CURRENT.sync_events(true)?;
    }
    let mut files = CURRENT.inputs(&modules)?;
    let stamp = out.join("api.sha256");
    let tracks = crate::versions::runtime_inputs()?;
    println!("cargo::rustc-check-cfg=cfg(legacy_managers)");
    let migrations = if tracks.len() > 1 && Path::new(crate::versions::MIGRATIONS).try_exists()? {
        println!("cargo::rerun-if-changed={}", crate::versions::MIGRATIONS);
        Some(fs::read(crate::versions::MIGRATIONS)?)
    } else {
        None
    };
    let key = fingerprint(&(
        &tracks,
        migrations,
        &events,
        &modules,
        &files,
        CURRENT.read_lock()?,
        &dir,
    ))?;
    let mut outputs = vec![
        out.join("event_bindings.rs"),
        out.join("wit_path.rs"),
        dir.join("event.wit"),
    ];
    outputs.push(dir.join("plugin.wit"));
    let mut generated_wit_count = 0usize;
    for (name, group) in group_modules(&modules) {
        let path = PathBuf::from(format!("{name}.wit"));
        let external = group.iter().any(|m| m.external_wit)
            || files
                .get(&path)
                .is_some_and(|input| input.contains(crate::MARKER));
        if !external && group.iter().any(|m| m.has_local_wit()) {
            outputs.push(dir.join(path));
            generated_wit_count += 1;
        }
    }
    outputs.push(out.join("common.wit"));
    outputs.push(out.join("api_host.rs"));
    outputs.push(out.join("runtime_tracks.rs"));
    outputs.push(out.join("legacy_managers.rs"));

    outputs.extend(files.keys().map(|p| dir.join(p)));
    for path in &outputs {
        println!("cargo::rerun-if-changed={}", path.display());
    }
    if let Ok(saved) = fs::read_to_string(&stamp)
        && saved.starts_with(&key)
        && fs::read_dir(&dir)
            .is_ok_and(|entries| entries.count() == files.len() + generated_wit_count + 2)
        && let Ok(digest) = output_digest(&outputs)
        && saved == format!("{key}:{digest}")
    {
        if fs::metadata(out.join("legacy_managers.rs"))?.len() > 0 {
            println!("cargo::rustc-cfg=legacy_managers");
        }
        return Ok(());
    }
    let (resolved, wit) = CURRENT.compile(&events)?;
    files.insert("event.wit".into(), wit);
    files.extend(api_files(&modules, &files)?);
    let package = resolve_package(&files)?;
    let glue = host_glue(&modules, &package)?;
    let registrations = events::bindings::generate(BindingTarget::Host, &resolved, &package)?;
    let (runtime, adapters) = crate::versions::runtime_bindings(&tracks, &package, &modules)?;
    fs::create_dir_all(&dir)?;
    for (name, contents) in &files {
        write_changed(&dir.join(name), contents.as_bytes())?;
    }
    // Cargo keeps OUT_DIR across builds, including interfaces removed upstream.
    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().is_some_and(|ext| ext == "wit")
            && !files.contains_key(Path::new(&entry.file_name()))
        {
            fs::remove_file(path)?;
        }
    }
    // All three bindgen macros parse a string literal before env! can expand.
    let mut bindings = format!(
        r#"macro_rules! plugin_bindgen {{
    ($($generator:ident)::+ {{ $($options:tt)* }}) => {{
        $($generator)::+!({{ path: {dir:?}, $($options)* }});
    }};
}}
"#
    );
    write_changed(&out.join("event_bindings.rs"), registrations.as_bytes())?;
    let common = out.join("common.wit");
    write_changed(
        &common,
        crate::versions::common_world(&tracks, package.clone())?.as_bytes(),
    )?;
    bindings.push_str(&format!(
        r#"macro_rules! wasm_host_bindgen {{
    ($($options:tt)*) => {{
        wasmtime::component::bindgen!({{ path: {common:?}, $($options)* }});
    }};
}}
"#
    ));
    write_changed(&out.join("wit_path.rs"), bindings.as_bytes())?;
    write_changed(&out.join("api_host.rs"), glue.to_string().as_bytes())?;
    write_changed(
        &out.join("runtime_tracks.rs"),
        runtime.to_string().as_bytes(),
    )?;
    if !adapters.is_empty() {
        println!("cargo::rustc-cfg=legacy_managers");
    }
    write_changed(
        &out.join("legacy_managers.rs"),
        adapters.to_string().as_bytes(),
    )?;
    write_changed(
        &stamp,
        format!("{key}:{}", output_digest(&outputs)?).as_bytes(),
    )?;
    Ok(())
}

// Hash the build script itself so a compiler or dependency change invalidates
// cached glue even when the parsed public signatures are identical.
fn fingerprint(inputs: &impl serde::Serialize) -> Result<String> {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash.update(output_digest(&[env::current_exe()?])?);
    hash.update(serde_json::to_vec(inputs)?);
    Ok(hex::encode(hash.finalize()))
}

fn output_digest(paths: &[PathBuf]) -> io::Result<String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut hash = Sha256::new();
    let mut buf = [0; 16384];
    for path in paths {
        let mut file = fs::File::open(path)?;
        hash.update(file.metadata()?.len().to_le_bytes());
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hash.update(&buf[..n]);
        }
    }
    Ok(hex::encode(hash.finalize()))
}

#[test]
fn templates_resolve_before_and_after_generation() -> Result<()> {
    let modules = api::collect(Path::new(api::SOURCE))?;
    let mut files = CURRENT.inputs(&modules)?;
    files.insert("event.wit".into(), CURRENT.render(&events::collect()?)?);
    files.extend(api_files(&modules, &files)?);
    files.insert(
        "event-template.wit".into(),
        CURRENT
            .prelude
            .replacen("interface event {", "interface event-template {", 1),
    );
    resolve_package(&files)?;
    files.insert("plugin.wit".into(), CURRENT.world.into());
    resolve_package(&files)?;
    CURRENT.sync_events(true)
}

#[test]
fn retained_handle_requires_a_wit_resource() -> Result<()> {
    let api = api::discover("storage", "#[api(resource)] pub type File = Data;")?;
    let mut package = wit_parser::Resolve::default();
    package.push_str(
        "storage.wit",
        "package test:files; interface storage { type file = u32; }",
    )?;
    let error = host_glue(&[api], &package).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("unresolved resource storage.file")
    );
    Ok(())
}

#[test]
fn record_cannot_use_automatic_enum_mapping() -> Result<()> {
    let module = api::discover(
        "locations",
        r#"
        #[api(import = "common", generate_from)]
        pub type Position = Coordinates;
        #[api]
        pub fn spawn() -> Position {}
    "#,
    )?;
    let mut package = wit_parser::Resolve::default();
    package.push_str(
        "locations.wit",
        &format!(
            "package test:locations; interface common {{ record position {{ x: f64 }} }} {}",
            operations::wit(&module)
        ),
    )?;
    let error = host_glue(&[module], &package).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("common.Position must be an enum")
    );
    Ok(())
}

#[test]
fn sdk_snapshot_preserves_patch_versions() -> Result<()> {
    let settings = include_str!("../../../crates/pumpkin-plugin-api/bindings.rs.in");
    for version in ["0.2.0", "0.2.1"] {
        let files = BTreeMap::from([
            (
                "uuid.wit".into(),
                format!(
                    "package pumpkin:plugin@{version};\ninterface uuid {{ record uuid {{ high: u64, low: u64 }} }}\n"
                ),
            ),
            (
                "plugin.wit".into(),
                format!("package pumpkin:plugin@{version};\nworld plugin {{ import uuid; }}\n"),
            ),
        ]);
        let (bindings, wit) = assemble_sdk_snapshot(version, &files, settings)?;
        assert!(wit.starts_with(&format!("package pumpkin:plugin@{version};\n")));
        assert!(bindings.contains(&format!("pumpkin:plugin/uuid@{version}/uuid")));
        assert!(bindings.contains(&format!("pumpkin:plugin/text@{version}#text-component")));
    }
    Ok(())
}

#[test]
fn resource_method_cycle_reports_both_owners() {
    let api = api::discover_with_resources(
        &[("actors", "actor"), ("levels", "level")],
        "actions",
        r#"
        #[api(import = "actors")] pub type Actor = crate::Actor;
        #[api(import = "levels")] pub type Level = crate::Level;
        #[api(resource_method)] pub fn level(actor: &Actor) -> Level {}
        #[api(resource_method)] pub fn actors(level: &Level) -> Vec<Actor> {}
    "#,
    )
    .unwrap();
    let inputs = BTreeMap::from([
        (
            "actors.wit".into(),
            "interface actors {\n    resource actor;\n}".into(),
        ),
        (
            "levels.wit".into(),
            "interface levels {\n    resource level;\n}".into(),
        ),
    ]);
    let err = operations::resource_methods(&[api], &inputs, &mut BTreeMap::new()).unwrap_err();
    assert!(err.contains("actors -> levels -> actors"), "{err}");
}

#[test]
fn resource_methods_inject_imports_support_empty_braces_and_are_idempotent() -> Result<()> {
    let api = api::discover_with_resources(
        &[("world", "entity")],
        "entity_state",
        r#"
        #[api(import = "world")] pub type Entity = crate::Entity;
        #[api(import = "common")] pub type Position = crate::Position;
        #[api(resource_method)] pub fn position(entity: &Entity) -> Position {}
    "#,
    )?;
    assert!(!api.has_local_wit());
    let inputs = BTreeMap::from([
        (
            "common.wit".into(),
            "package test:pkg@0.1.0;\ninterface common {\n    record position { x: f64 }\n}\n"
                .into(),
        ),
        (
            "world.wit".into(),
            "interface %world {\n    resource entity {}\n}\n".into(),
        ),
    ]);
    let mut first = BTreeMap::new();
    operations::resource_methods(std::slice::from_ref(&api), &inputs, &mut first)?;
    let rendered = first
        .get(Path::new("world.wit"))
        .ok_or("expected world.wit")?;
    assert!(rendered.contains("use common.{position};"), "{rendered}");
    assert!(
        rendered.contains("position: func() -> position;"),
        "{rendered}"
    );
    let mut resolved_files = inputs.clone();
    resolved_files.extend(first.clone());
    resolve_package(&resolved_files)?;

    // Re-running on already generated WIT is byte-for-byte idempotent.
    let mut second = BTreeMap::new();
    operations::resource_methods(std::slice::from_ref(&api), &resolved_files, &mut second)?;
    assert_eq!(second.get(Path::new("world.wit")), Some(rendered));

    // Removing the method strips both generated imports and the method block cleanly.
    let mut cleaned = BTreeMap::new();
    operations::resource_methods(&[], &resolved_files, &mut cleaned)?;
    let stripped = cleaned
        .get(Path::new("world.wit"))
        .ok_or("expected cleaned world.wit")?;
    assert!(!stripped.contains("Generated resource"), "{stripped}");
    assert!(stripped.contains("resource entity;"), "{stripped}");
    Ok(())
}

#[test]
fn resource_methods_detect_local_type_and_single_line_cycles_and_owner_resolves_them() -> Result<()>
{
    // Module-local type returned by a projected method creates a cycle when the module imports the owner.
    let cyclic = api::discover_with_resources(
        &[("player", "player")],
        "players",
        r#"
        #[api(import = "player")] pub type Player = crate::Player;
        #[api] pub struct SpawnPoint { pub x: i32 }
        #[api] pub fn online() -> Vec<Player> {}
        #[api(resource_method)] pub fn respawn_point(player: &Player) -> Option<SpawnPoint> {}
    "#,
    )?;
    let base_inputs = BTreeMap::from([(
        "player.wit".into(),
        "package test:pkg@0.1.0;\ninterface player {\n    resource player;\n}\n".into(),
    )]);
    let mut files = BTreeMap::from([("players.wit".into(), operations::wit(&cyclic))]);
    let err = operations::resource_methods(&[cyclic], &base_inputs, &mut files).unwrap_err();
    assert!(err.contains("player -> players -> player"), "{err}");

    // Single-line interface dependency cycle is detected structurally via wit-parser.
    let single_line = api::discover_with_resources(
        &[("world", "entity"), ("display", "display-entity")],
        "display_ext",
        r#"
        #[api(import = "world")] pub type Entity = crate::Entity;
        #[api(import = "display")] pub type DisplayEntity = crate::DisplayEntity;
        #[api(resource_method)] pub fn as_display(entity: &Entity) -> Option<DisplayEntity> {}
    "#,
    )?;
    let single_inputs = BTreeMap::from([
        (
            "world.wit".into(),
            "package test:pkg@0.1.0;\ninterface %world {\n    resource entity;\n}\n".into(),
        ),
        (
            "display.wit".into(),
            "interface display { use %world.{entity}; resource display-entity; }\n".into(),
        ),
    ]);
    let err = operations::resource_methods(&[single_line], &single_inputs, &mut BTreeMap::new())
        .unwrap_err();
    assert!(err.contains("display -> world -> display"), "{err}");

    // Moving SpawnPoint to #[api(owner = "player")] resolves the cycle cleanly.
    let acyclic = api::discover_with_resources(
        &[("player", "player")],
        "players",
        r#"
        #[api(import = "player")] pub type Player = crate::Player;
        #[api(owner = "player")] pub struct SpawnPoint { pub x: i32 }
        #[api] pub fn online() -> Vec<Player> {}
        #[api(resource_method)] pub fn respawn_point(player: &Player) -> Option<SpawnPoint> {}
    "#,
    )?;
    let mut acyclic_files = BTreeMap::from([("players.wit".into(), operations::wit(&acyclic))]);
    operations::resource_methods(&[acyclic], &base_inputs, &mut acyclic_files)?;
    let player_wit = acyclic_files
        .get(Path::new("player.wit"))
        .ok_or("expected player.wit")?;
    assert!(player_wit.contains("record spawn-point {"), "{player_wit}");
    assert!(
        player_wit.contains("respawn-point: func() -> option<spawn-point>;"),
        "{player_wit}"
    );
    let mut pkg = base_inputs;
    pkg.extend(acyclic_files);
    resolve_package(&pkg)?;
    Ok(())
}

#[test]
fn resource_methods_validate_collisions_aliases_and_handwritten_methods() -> Result<()> {
    // Duplicate method names across two modules report both Rust paths.
    let mod_a = api::discover_with_resources(
        &[("player", "player")],
        "alpha",
        r#"
        #[api(import = "player")] pub type Player = crate::Player;
        #[api(resource_method)] pub fn ping(player: &Player) -> u32 {}
    "#,
    )?;
    let mod_b = api::discover_with_resources(
        &[("player", "player")],
        "beta",
        r#"
        #[api(import = "player")] pub type Player = crate::Player;
        #[api(resource_method)] pub fn ping(player: &Player) -> u32 {}
    "#,
    )?;
    let inputs = BTreeMap::from([(
        "player.wit".into(),
        "package test:pkg@0.1.0;\ninterface player {\n    resource player;\n}\n".into(),
    )]);
    let err =
        operations::resource_methods(&[mod_a, mod_b], &inputs, &mut BTreeMap::new()).unwrap_err();
    assert!(
        err.contains("duplicate resource method")
            && err.contains("alpha::ping")
            && err.contains("beta::ping"),
        "{err}"
    );

    // Same-module methods with the same WIT name on distinct resources and a free function do not collide.
    let multi = api::discover_with_resources(
        &[("world", "world"), ("world", "entity")],
        "multi",
        r#"
        #[api(import = "world")] pub type World = crate::World;
        #[api(import = "world")] pub type Entity = crate::Entity;
        #[api] pub fn name() -> String {}
        #[api(resource_method, name = "name")] pub fn world_name(world: &World) -> String {}
        #[api(resource_method, name = "name")] pub fn entity_name(entity: &Entity) -> String {}
    "#,
    )?;
    let world_inputs = BTreeMap::from([(
        "world.wit".into(),
        "package test:pkg@0.1.0;\ninterface %world {\n    resource %world;\n    resource entity;\n}\n"
            .into(),
    )]);
    let mut out = BTreeMap::new();
    operations::resource_methods(&[multi], &world_inputs, &mut out)?;
    let rendered = out
        .get(Path::new("world.wit"))
        .ok_or("expected world.wit")?;
    assert_eq!(rendered.matches("name: func() -> string;").count(), 2);

    // Existing import alias is honored in projected method signatures; unaliased conflict fails.
    let clients = api::discover_with_resources(
        &[("player", "java-player"), ("player", "bedrock-player")],
        "clients",
        r#"
        #[api(import = "player")] pub type JavaPlayer = crate::JavaPlayer;
        #[api(import = "player")] pub type BedrockPlayer = crate::BedrockPlayer;
        #[api(import = "java-packets", name = "clientbound-packet")] pub type JavaPacket = crate::JavaPacket;
        #[api(import = "bedrock-packets", name = "clientbound-packet")] pub type BedrockPacket = crate::BedrockPacket;
        #[api(resource_method)] pub fn send_packet(player: &JavaPlayer, packet: JavaPacket) {}
        #[api(resource_method, name = "send-packet")] pub fn send_bedrock(player: &BedrockPlayer, packet: BedrockPacket) {}
    "#,
    )?;
    let packet_inputs = BTreeMap::from([
        (
            "java-packets.wit".into(),
            "package test:pkg@0.1.0;\ninterface java-packets {\n    record clientbound-packet { id: u32 }\n}\n"
                .into(),
        ),
        (
            "bedrock-packets.wit".into(),
            "interface bedrock-packets {\n    record clientbound-packet { id: u32 }\n}\n".into(),
        ),
        (
            "player.wit".into(),
            "interface player {\n    resource java-player;\n    resource bedrock-player;\n}\n"
                .into(),
        ),
    ]);
    let err = operations::resource_methods(
        std::slice::from_ref(&clients),
        &packet_inputs,
        &mut BTreeMap::new(),
    )
    .unwrap_err();
    assert!(
        err.contains("conflicting import clientbound-packet"),
        "{err}"
    );

    let mut aliased_inputs = packet_inputs;
    aliased_inputs.insert(
        "player.wit".into(),
        "interface player {\n    use java-packets.{clientbound-packet as java-packet};\n    use bedrock-packets.{clientbound-packet as bedrock-packet};\n\n    resource java-player;\n    resource bedrock-player;\n}\n"
            .into(),
    );
    let mut aliased_out = BTreeMap::new();
    operations::resource_methods(&[clients], &aliased_inputs, &mut aliased_out)?;
    let aliased_player = aliased_out
        .get(Path::new("player.wit"))
        .ok_or("expected player.wit")?;
    assert!(
        aliased_player.contains("send-packet: func(packet: java-packet);")
            && aliased_player.contains("send-packet: func(packet: bedrock-packet);"),
        "{aliased_player}"
    );
    aliased_inputs.extend(aliased_out);
    resolve_package(&aliased_inputs)?;

    // Handwritten resource methods cannot be silently overwritten.
    let hand = api::discover_with_resources(
        &[("player", "player")],
        "hand",
        r#"
        #[api(import = "player")] pub type Player = crate::Player;
        #[api(resource_method)] pub fn ping(player: &Player) -> u32 {}
    "#,
    )?;
    let hand_inputs = BTreeMap::from([(
        "player.wit".into(),
        "package test:pkg@0.1.0;\ninterface player {\n    resource player {\n        existing: func();\n    }\n}\n"
            .into(),
    )]);
    let err =
        operations::resource_methods(&[hand], &hand_inputs, &mut BTreeMap::new()).unwrap_err();
    assert!(err.contains("handwritten methods"), "{err}");
    Ok(())
}

#[test]
fn structural_types_preserve_leading_and_inline_comments() -> Result<()> {
    let def = crate::api::Definition {
        rust: None,
        name: "Config".into(),
        docs: None,
        variant: false,
        flags: false,
        enum_aliases: Vec::new(),
        fields: vec![
            crate::api::Field {
                rust_name: None,
                name: "rate".into(),
                docs: None,
                ty: crate::api::Value::Scalar("u32".into()),
                gate: crate::api::Gate::default(),
            },
            crate::api::Field {
                rust_name: None,
                name: "enabled".into(),
                docs: None,
                ty: crate::api::Value::Scalar("bool".into()),
                gate: crate::api::Gate::default(),
            },
        ],
        gate: crate::api::Gate::default(),
    };
    let input = "interface cfg {\n    record config {\n        /// Tick rate.\n        rate: u32, // ticks per second\n        enabled: bool, // active flag\n    }\n}\n";
    let rendered = operations::structural_types(input, BTreeMap::from([("config".into(), &def)]))?;
    assert!(rendered.contains("/// Tick rate.\n"), "{rendered}");
    assert!(
        rendered.contains("rate: u32, // ticks per second\n"),
        "{rendered}"
    );
    assert!(
        rendered.contains("enabled: bool, // active flag\n"),
        "{rendered}"
    );
    Ok(())
}

#[test]
fn explicit_api_interface_merges_multiple_rust_modules_and_detects_collisions() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    fs::write(root.join("lib.rs"), "pub mod alpha; pub mod beta;")?;
    fs::write(
        root.join("alpha.rs"),
        r#"
            use pumpkin_macros::api;
            const API_INTERFACE: &str = "realm";
            #[api] pub fn one() -> u32 { 1 }
        "#,
    )?;
    fs::write(
        root.join("beta.rs"),
        r#"
            use pumpkin_macros::api;
            const API_INTERFACE: &str = "realm";
            #[api] pub fn two() -> u32 { 2 }
        "#,
    )?;
    let modules = api::collect(root)?;
    assert_eq!(modules.len(), 2);
    assert!(modules.iter().all(|m| m.name == "realm"));
    let refs: Vec<_> = modules.iter().collect();
    let wit = format!("package test:pkg@0.1.0;\n{}", operations::wit_group(&refs));
    assert!(wit.contains("one: func() -> u32;"), "{wit}");
    assert!(wit.contains("two: func() -> u32;"), "{wit}");
    let mut pkg = wit_parser::Resolve::default();
    pkg.push_str("realm.wit", &wit)?;
    let glue = host_glue(&modules, &pkg)?.to_string();
    assert_eq!(
        glue.matches("impl realm :: Host for PluginHostState")
            .count(),
        1
    );
    assert!(glue.contains("alpha :: one") && glue.contains("beta :: two"));

    // Duplicate freestanding operation across modules sharing API_INTERFACE is rejected.
    fs::write(
        root.join("beta.rs"),
        r#"
            use pumpkin_macros::api;
            const API_INTERFACE: &str = "realm";
            #[api] pub fn one() -> u32 { 2 }
        "#,
    )?;
    let err = api::collect(root).unwrap_err();
    assert!(err.contains("duplicate operation"), "{err}");

    // Invalid API_INTERFACE names are rejected.
    for bad in ["BadName", "plugin", "event", ""] {
        fs::write(
            root.join("beta.rs"),
            format!(
                r#"
                use pumpkin_macros::api;
                const API_INTERFACE: &str = "{bad}";
                #[api] pub fn two() -> u32 {{ 2 }}
            "#
            ),
        )?;
        assert!(api::collect(root).is_err(), "expected {bad:?} to fail");
    }
    Ok(())
}
