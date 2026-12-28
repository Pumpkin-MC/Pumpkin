//! Manual contract lifecycle. A staged version is inert until the maintainer
//! switches the compiler and the runtime to that development contract.
use crate::{CURRENT, compat, events};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
};
use wit_parser::Resolve;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const USAGE: &str = "api check [VERSION] | draft VERSION | freeze MAJOR.MINOR | new MAJOR.MINOR | diff OLD NEW | plan OLD [INTERMEDIATE ...] NEW
freeze locks the current WIT, ABI order and event policy.
new stages a successor with migration.json containing its predecessor and empty rules. It does not publish or activate it.
draft lists unresolved migration decisions without writing files.
plan reads the migration.json in each successor's contract directory.
Event policy changes require an explicit adapter for the original event setter.";

const TEMPLATES: [&str; 3] = ["event.sha256", "prelude.wit.in", "plugin.wit.in"];

struct Layout {
    contracts: PathBuf,
    wit: PathBuf,
    bindings: compat::RustBindings,
}

fn layout() -> Layout {
    Layout {
        bindings: compat::RustBindings::default(),
        contracts: Path::new(env!("CARGO_MANIFEST_DIR")).join("contracts"),
        wit: Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/pumpkin-plugin-wit"),
    }
}

pub(crate) const MIGRATIONS: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../crates/pumpkin-wasm-host/src/runtime/migrations.rs"
);

// The first track of a major version has no legacy adapters yet.
fn host_bindings() -> Result<compat::RustBindings> {
    match fs::read_to_string(MIGRATIONS) {
        Ok(source) => migration_bindings(&source),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(compat::RustBindings::default()),
        Err(e) => Err(e.into()),
    }
}

fn migration_bindings(source: &str) -> Result<compat::RustBindings> {
    let mut bindings = compat::RustBindings::default();
    let file = syn::parse_file(source)?;
    for item in file.items {
        if let syn::Item::Fn(f) = item
            && !matches!(f.vis, syn::Visibility::Inherited)
            && !matches!(&f.vis, syn::Visibility::Restricted(vis) if vis.path.is_ident("self"))
        {
            let name = &f.sig.ident;
            if f.attrs
                .iter()
                .any(|a| a.path().is_ident("cfg") || a.path().is_ident("cfg_attr"))
                || matches!(f.sig.safety, syn::Safety::Unsafe(_))
                || f.sig.variadic.is_some()
                || bindings.adapters.contains_key(&name.to_string())
            {
                return Err(format!(
                    "{name}: expected a unique unconditional safe migration helper"
                )
                .into());
            }
            bindings.adapters.insert(
                name.to_string(),
                syn::parse_quote!(crate::runtime::migrations::#name),
            );
            bindings.signatures.insert(name.to_string(), f.sig);
        }
    }
    Ok(bindings)
}

// Only frozen predecessors reachable from the active contract can be loaded.
#[derive(Serialize)]
pub(crate) struct Track {
    label: String,
    migration: Option<Migration>,
    frozen_hash: Option<String>,
}

pub(crate) fn runtime_inputs() -> Result<Vec<Track>> {
    tracks_for(&layout(), CURRENT.version)
}

fn tracks_for(layout: &Layout, selected: &str) -> Result<Vec<Track>> {
    layout
        .chain(selected)?
        .into_iter()
        .map(|label| {
            let migration = layout.migration(&label)?;
            let frozen_hash = if label == selected {
                None
            } else {
                let frozen: Frozen = serde_json::from_slice(&fs::read(
                    layout.contract(&label).join("frozen.json"),
                )?)?;
                Some(frozen.sha256)
            };
            Ok(Track {
                label,
                migration,
                frozen_hash,
            })
        })
        .collect()
}

// Wasmtime validates these exports separately against the selected historical
// signature. Native plugins and guest SDKs still bind the entire current world.
pub(crate) fn common_world(tracks: &[Track], mut resolve: Resolve) -> Result<String> {
    let names = tracks
        .iter()
        .filter_map(|track| track.migration.as_ref())
        .flat_map(|step| step.rules.callback_context.keys())
        .filter_map(|path| path.rsplit_once("/export/").map(|(_, name)| name))
        .collect::<BTreeSet<_>>();
    let (pkg, package) = resolve
        .packages
        .iter()
        .find(|(_, p)| p.worlds.contains_key("plugin"))
        .ok_or("missing plugin world")?;
    let world = package.worlds["plugin"];
    resolve.worlds[world].exports.retain(|_,item|!matches!(item,wit_parser::WorldItem::Function(f) if names.contains(f.name.as_str())));
    let mut printer = wit_component::WitPrinter::default();
    printer.emit_docs(false).print(&resolve, pkg, &[])?;
    Ok(printer.output.to_string())
}

pub(crate) fn runtime_bindings(
    tracks: &[Track],
    current: &Resolve,
    modules: &[crate::api::Interface],
) -> Result<(proc_macro2::TokenStream, proc_macro2::TokenStream)> {
    let mut layout = layout();
    layout.bindings = host_bindings()?;
    generate(&layout, tracks, current, modules)
}

fn generate(
    layout: &Layout,
    tracks: &[Track],
    current: &Resolve,
    modules: &[crate::api::Interface],
) -> Result<(proc_macro2::TokenStream, proc_macro2::TokenStream)> {
    use quote::quote;
    let (active, previous) = tracks.split_last().ok_or("missing active world")?;
    // Wasmtime aliases stable package versions across minors. Two such
    // tracks would let a patch import resolve to the wrong adapter.
    for pair in tracks.windows(2) {
        let major = version(&pair[0].label)?.0;
        if major != 0 && major == version(&pair[1].label)?.0 {
            return Err("overlapping Wasmtime version tracks require separate linkers".into());
        }
    }
    let history = previous
        .iter()
        .map(|track| layout.resolve(&track.label))
        .collect::<Result<Vec<_>>>()?;
    let worlds = history.iter().chain([current]).collect::<Vec<_>>();
    let mut steps = Vec::new();
    for track in tracks.iter().skip(1) {
        let label = &track.label;
        let step = &track.migration;
        let step = step.as_ref().ok_or("missing migration")?;
        layout.check_event_policies(step, &layout.policies(label)?, &mut BTreeSet::new())?;
        steps.push(&step.rules);
    }
    let mut defs = BTreeMap::new();
    let mut imports = proc_macro2::TokenStream::new();
    let mut helpers = proc_macro2::TokenStream::new();
    let mut managers = proc_macro2::TokenStream::new();
    let mut callbacks = BTreeMap::new();
    let mut callback_tracks = Vec::new();
    for (i, world) in history.iter().enumerate() {
        let mut rules = steps[i..].iter().map(|r| (*r).clone()).collect::<Vec<_>>();
        for step in &mut rules {
            step.direct
                .retain(|v, _| !tracks[..i].iter().any(|t| &t.label == v));
        }
        let mut routes = compat::plan(&worlds[i..], &rules)?;
        let bindings = &layout.bindings.resolve(current, &routes)?;
        let adapted = routes
            .iter()
            .filter_map(|route| {
                route
                    .callback_context
                    .clone()
                    .map(|c| (route.source.clone(), c))
            })
            .collect::<BTreeMap<_, _>>();
        if !adapted.is_empty() {
            if !callbacks.is_empty() && callbacks != adapted {
                return Err("cannot combine distinct historical callback ABIs".into());
            }
            callbacks = adapted;
            callback_tracks.push(tracks[i].label.as_str());
        }
        for route in routes.iter().filter(|r| !r.resources.is_empty()) {
            let name = compat::tracks::resource_method(world, route)?;
            helpers.extend(
                crate::operations::resource_adapter(modules, route, &name)
                    .map_err(|e| format!("{}: {e}", route.source))?,
            );
        }
        imports.extend(compat::tracks::imports(
            world, current, &routes, bindings, &mut defs,
        )?);
        routes.retain(|route| route.receiver.is_some());
        if !routes.is_empty() {
            let body = compat::legacy::emit(world, current, modules, &routes, bindings, &mut defs)?;
            managers.extend(quote!({#body Ok::<(), wasmtime::Error>(())}?;));
        }
    }
    let labels = tracks.iter().map(|track| &track.label);
    let label = &active.label;
    let version = current
        .packages
        .iter()
        .find(|(_, p)| p.name.namespace == "pumpkin" && p.name.name == "plugin")
        .and_then(|(_, p)| p.name.version.as_ref())
        .ok_or("missing plugin package version")?
        .to_string();
    if !version.starts_with(&format!("{label}.")) {
        return Err("active WIT package version mismatch".into());
    }
    let callbacks = compat::callbacks::bindings(current, &callbacks, &callback_tracks)?;
    let definitions = compat::types::declarations(defs);
    let runtime = quote! {
        #definitions
        #helpers
        #callbacks
        #[allow(dead_code, reason = "Contract metadata precedes legacy runtime support")]
        const CURRENT_TRACK:&str=#label;
        #[allow(dead_code, reason = "Contract metadata precedes legacy runtime support")]
        const CURRENT_VERSION:&str=#version;
        #[allow(dead_code, reason = "Contract metadata precedes legacy runtime support")]
        const SUPPORTED_TRACKS:&[&str]=&[#(#labels),*];
        #[allow(dead_code, reason = "Historical imports are checked before runtime support is enabled")]
        fn register_worlds(linker:&mut Linker<PluginHostState>)->wasmtime::Result<()>{
            crate::add_to_linker(linker)?;
            #imports
            Ok(())
        }
    };
    if !managers.is_empty() {
        managers = quote! {
            pub(super) fn add_to_linker(linker:&mut Linker<PluginHostState>)->wasmtime::Result<()>{
                #managers
                Ok(())
            }
        };
    }
    Ok((runtime, managers))
}

fn version(label: &str) -> Result<(u32, u32)> {
    let Some((major, minor)) = label.split_once('.') else {
        return Err(format!("expected MAJOR.MINOR, got {label}").into());
    };
    let pair = (major.parse()?, minor.parse()?);
    if format!("{}.{}", pair.0, pair.1) != label {
        return Err(format!("noncanonical version {label}").into());
    }
    Ok(pair)
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Frozen {
    sha256: String,
    events: serde_json::Value,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Migration {
    pub(crate) from: String,
    pub(crate) rules: compat::Rules,
}

impl Layout {
    fn frozen(&self) -> Result<BTreeMap<(u32, u32), String>> {
        let mut versions = BTreeMap::new();
        for entry in fs::read_dir(&self.contracts)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() || !entry.path().join("frozen.json").try_exists()? {
                continue;
            }
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| "invalid contract name")?;
            let candidate = name
                .strip_prefix('v')
                .ok_or("invalid frozen contract")?
                .replace('_', ".");
            if self.contract(&candidate) != entry.path() {
                return Err(format!("invalid frozen directory {name}").into());
            }
            versions.insert(version(&candidate)?, candidate);
        }
        Ok(versions)
    }

    fn predecessor(&self, label: &str) -> Result<Option<String>> {
        let target = version(label)?;
        Ok(self
            .frozen()?
            .range(..target)
            .next_back()
            .map(|(_, name)| name.clone()))
    }

    fn migration(&self, label: &str) -> Result<Option<Migration>> {
        let previous = self.predecessor(label)?;
        let path = self.contract(label).join("migration.json");
        if previous.is_none() && !path.try_exists()? {
            return Ok(None);
        }
        let migration: Migration = serde_json::from_slice(
            &fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?,
        )?;
        if previous.as_deref() != Some(migration.from.as_str()) {
            return Err(format!(
                "{} must reference the preceding frozen version {previous:?}",
                path.display()
            )
            .into());
        }
        Ok(Some(migration))
    }

    fn policies(&self, label: &str) -> Result<serde_json::Value> {
        if label == CURRENT.version {
            return event_policy();
        }
        let source = if let Some(migration) = self.migration(label)?
            && !self.contract(label).join("frozen.json").try_exists()?
        {
            migration.from
        } else {
            label.to_owned()
        };
        let frozen: Frozen =
            serde_json::from_slice(&fs::read(self.contract(&source).join("frozen.json"))?)?;
        Ok(frozen.events)
    }

    fn diff(&self, from: &str, to: &str) -> Result<String> {
        let mut changes: BTreeMap<String, serde_json::Value> =
            serde_json::from_str(&compat::compare(&self.resolve(from)?, &self.resolve(to)?)?)?;
        let old = self.policies(from)?;
        let new = self.policies(to)?;
        for name in old
            .as_object()
            .ok_or("invalid old policy")?
            .keys()
            .chain(new.as_object().ok_or("invalid new policy")?.keys())
        {
            if old[name] != new[name] {
                changes.insert(
                    format!("event-policy/{name}"),
                    serde_json::json!({"before":old[name],"after":new[name]}),
                );
            }
        }
        Ok(serde_json::to_string_pretty(&changes)?)
    }

    fn check_event_policies(
        &self,
        migration: &Migration,
        current: &serde_json::Value,
        required: &mut BTreeSet<String>,
    ) -> Result<()> {
        let previous = self.policies(&migration.from)?;
        let current = current.as_object().ok_or("invalid new policy")?;
        let mut issues = Vec::new();
        // A setter's WIT signature does not describe cancellation, replacement or defaults.
        for (name, policy) in previous.as_object().ok_or("invalid old policy")? {
            let setter = format!("pumpkin:plugin/event/[method]event.set-{name}");
            if current.get(name) == Some(policy) {
                continue;
            }
            if !migration.rules.adapters.contains_key(&setter) {
                issues.push(format!(
                    "{setter} requires an adapter for the changed event policy"
                ));
            } else {
                required.insert(setter);
            }
        }
        if issues.is_empty() {
            Ok(())
        } else {
            Err(issues.join("\n").into())
        }
    }

    fn chain(&self, label: &str) -> Result<Vec<String>> {
        let mut chain = vec![label.to_owned()];
        while let Some(version) = chain.last()
            && let Some(step) = self.migration(version)?
        {
            chain.push(step.from);
        }
        chain.reverse();
        Ok(chain)
    }

    fn plan(&self, labels: &[String]) -> Result<Vec<compat::Route>> {
        let mut issues = BTreeSet::new();
        let routes = self.analyze(labels, None, &mut issues)?;
        if issues.is_empty() {
            Ok(routes)
        } else {
            Err(issues.into_iter().collect::<Vec<_>>().join("\n").into())
        }
    }

    // A malformed file or predecessor link prevents analysis. Ordinary missing
    // decisions are accumulated so one draft can show all independent paths.
    fn analyze(
        &self,
        labels: &[String],
        events: Option<&serde_json::Value>,
        issues: &mut BTreeSet<String>,
    ) -> Result<Vec<compat::Route>> {
        let check_bindings = events.is_some();
        let contracts = labels
            .iter()
            .map(|label| self.resolve(label))
            .collect::<Result<Vec<_>>>()?;
        let refs = contracts.iter().collect::<Vec<_>>();
        let mut rules = Vec::new();
        let earlier = self.chain(&labels[0])?;
        for pair in labels.windows(2) {
            let mut migration = self
                .migration(&pair[1])?
                .ok_or("missing adjacent migration")?;
            if migration.from != pair[0] {
                return Err(
                    format!("v{} follows v{}, not v{}", pair[1], migration.from, pair[0]).into(),
                );
            }
            let stored;
            let policies = if let Some(events) = events.filter(|_| Some(&pair[1]) == labels.last())
            {
                events
            } else {
                stored = self.policies(&pair[1])?;
                &stored
            };
            let mut required = BTreeSet::new();
            if let Err(error) = self.check_event_policies(&migration, policies, &mut required) {
                issues.extend(error.to_string().lines().map(str::to_owned));
            }
            // Keep the policy decisions even if another setter is missing.
            for setter in required {
                migration
                    .rules
                    .semantics
                    .entry(setter)
                    .or_insert_with(|| "changed event policy".into());
            }
            migration
                .rules
                .direct
                .retain(|v, _| !earlier[..earlier.len() - 1].contains(v));
            if check_bindings {
                let rules = &migration.rules;
                for (source, name) in rules.adapters.iter().chain(rules.direct.values().flatten()) {
                    if !self.bindings.adapters.contains_key(name) {
                        issues.insert(format!("{source}: missing adapter {name}"));
                    }
                }
            }
            rules.push(migration.rules);
        }
        let mut requested = Vec::new();
        for start in 0..rules.len() {
            let audit = start + 1 == rules.len()
                && check_bindings
                && !self
                    .contract(&labels[start + 1])
                    .join("frozen.json")
                    .try_exists()?;
            match compat::plan_checked(&refs[start..], &rules[start..], audit) {
                Ok(routes) => {
                    if check_bindings {
                        let bindings = self
                            .bindings
                            .resolve(refs.last().ok_or("missing active contract")?, &routes)?;
                        for route in &routes {
                            if let Err(error) = bindings.check_migration(route) {
                                issues.insert(error);
                            }
                        }
                    }
                    if start == 0 {
                        requested = routes;
                    }
                }
                Err(error) => issues.extend(error.lines().map(str::to_owned)),
            }
            if !check_bindings {
                break;
            }
            for step in &mut rules[start + 1..] {
                step.direct.remove(&labels[start]);
            }
        }
        Ok(requested)
    }

    fn draft(&self, label: &str) -> Result<String> {
        self.draft_with_events(label, &self.policies(label)?)
    }
    fn draft_with_events(&self, label: &str, events: &serde_json::Value) -> Result<String> {
        let chain = self.chain(label)?;
        let mut issues = BTreeSet::new();
        self.analyze(&chain, Some(events), &mut issues)?;
        if issues.is_empty() {
            let tracks = tracks_for(self, label)?;
            let current = self.resolve(label)?;
            if tracks.len() > 1 {
                let modules = crate::api::collect(Path::new(crate::api::SOURCE))?;
                if let Err(error) = generate(self, &tracks, &current, &modules) {
                    issues.insert(error.to_string());
                }
            }
        }
        Ok(issues.into_iter().collect::<Vec<_>>().join("\n"))
    }

    fn check(&self, label: &str) -> Result<()> {
        let draft = self.draft(label)?;
        if draft.is_empty() {
            Ok(())
        } else {
            Err(draft.into())
        }
    }

    fn contract(&self, label: &str) -> PathBuf {
        self.contracts.join(format!("v{}", label.replace('.', "_")))
    }

    fn package(&self, label: &str) -> PathBuf {
        self.wit.join(format!("v{label}"))
    }

    fn resolve(&self, label: &str) -> Result<Resolve> {
        let (major, minor) = version(label)?;
        let mut r = Resolve::default();
        let (id, _) = r.push_dir(self.package(label))?;
        let name = &r.packages[id].name;
        if name.namespace != "pumpkin"
            || name.name != "plugin"
            || !name
                .version
                .as_ref()
                .is_some_and(|v| v.major == u64::from(major) && v.minor == u64::from(minor))
        {
            return Err(format!("expected pumpkin:plugin@{label}.x, got {name}").into());
        }
        Ok(r)
    }

    fn files(&self, label: &str) -> Result<BTreeMap<String, String>> {
        let mut files = BTreeMap::new();
        for entry in fs::read_dir(self.package(label))? {
            let entry = entry?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| "non-UTF8 WIT filename")?;
            if name.ends_with(".wit") {
                files.insert(
                    name,
                    fs::read_to_string(entry.path())?.replace("\r\n", "\n"),
                );
            } else if entry.path().is_dir() {
                return Err(format!("unsupported nested WIT package: {name}").into());
            }
        }
        Ok(files)
    }

    fn hash(&self, label: &str, events: &serde_json::Value) -> Result<String> {
        let mut files = self.files(label)?;
        let contract = self.contract(label);
        for file in ["abi.lock", "abi.prefix", "migration.json"]
            .into_iter()
            .chain(TEMPLATES)
        {
            let path = contract.join(file);
            // Imported releases may predate the compiler's WIT templates.
            // Include every template that existed when the snapshot was frozen.
            let imported_template = label != CURRENT.version && file.ends_with(".wit.in");
            if (file == "migration.json" || imported_template) && !path.try_exists()? {
                continue;
            }
            files.insert(
                file.to_owned(),
                fs::read_to_string(path)?.replace("\r\n", "\n"),
            );
        }
        let mut events = events.clone();
        events.sort_all_objects();
        Ok(hex::encode(Sha256::digest(serde_json::to_vec(&(
            label, events, files,
        ))?)))
    }

    fn verify(&self) -> Result<()> {
        for label in self.frozen()?.into_values() {
            let marker = self.contract(&label).join("frozen.json");
            let frozen: Frozen = serde_json::from_slice(&fs::read(marker)?)?;
            self.migration(&label)?;
            if frozen.sha256 != self.hash(&label, &frozen.events)?
                || (label == CURRENT.version && frozen.events != event_policy()?)
            {
                return Err(format!("frozen v{label} WIT, ABI or policy changed").into());
            }
        }
        Ok(())
    }

    fn freeze(&self, label: &str, events: serde_json::Value) -> Result<()> {
        self.resolve(label)?;
        let contract = self.contract(label);
        let draft = self.draft_with_events(label, &events)?;
        if !draft.is_empty() {
            return Err(draft.into());
        }
        let sha256 = self.hash(label, &events)?;
        let mut file = tempfile::NamedTempFile::new_in(&contract)?;
        serde_json::to_writer_pretty(&mut file, &Frozen { sha256, events })?;
        writeln!(file)?;
        file.persist_noclobber(contract.join("frozen.json"))?;
        Ok(())
    }

    fn stage(&self, from: &str, to: &str) -> Result<()> {
        if version(to)? <= version(from)?
            || self.predecessor(to)?.as_deref() != Some(from)
            || !self.contract(from).join("frozen.json").try_exists()?
        {
            return Err(format!("freeze v{from} first and choose a newer MAJOR.MINOR").into());
        }
        self.verify()?;
        let contract = self.contract(to);
        let package = self.package(to);
        if contract.try_exists()? || package.try_exists()? {
            return Err(format!("v{to} already exists").into());
        }
        let wit = tempfile::tempdir_in(&self.wit)?;
        let metadata = tempfile::tempdir_in(&self.contracts)?;
        let old = self.resolve(from)?;
        let package_name = old
            .packages
            .iter()
            .find_map(|(_, p)| {
                (p.name.namespace == "pumpkin" && p.name.name == "plugin")
                    .then(|| p.name.to_string())
            })
            .ok_or("missing plugin package")?;
        let old_header = format!("package {package_name};");
        let new_header = format!("package pumpkin:plugin@{to}.0;");
        let rewrite = |src: &str| {
            let mut result = String::new();
            for line in src.split_inclusive('\n') {
                if line.trim() == old_header {
                    result.push_str(&line.replace(&old_header, &new_header));
                } else {
                    result.push_str(line);
                }
            }
            result
        };
        for (file, src) in self.files(from)? {
            fs::write(wit.path().join(file), rewrite(&src))?;
        }
        for file in TEMPLATES {
            let src = fs::read_to_string(self.contract(from).join(file))?;
            fs::write(metadata.path().join(file), rewrite(&src))?;
        }
        let mut candidate = Resolve::default();
        let (id, _) = candidate.push_dir(wit.path())?;
        if candidate.packages[id].name.to_string() != format!("pumpkin:plugin@{to}.0")
            || compat::compare(&old, &candidate)? != "{}"
        {
            return Err("failed to derive an identical initial contract".into());
        }
        let lock = fs::read(self.contract(from).join("abi.lock"))?;
        let entries: Vec<serde_json::Value> = serde_json::from_slice(&lock)?;
        let prefix = serde_json::json!({"entries":entries.len(),"sha256":hex::encode(Sha256::digest(serde_json::to_vec(&entries)?))});
        fs::write(metadata.path().join("abi.lock"), lock)?;
        fs::write(metadata.path().join("abi.prefix"), format!("{prefix:#}\n"))?;
        let migration = Migration {
            from: from.into(),
            rules: compat::Rules::default(),
        };
        fs::write(
            metadata.path().join("migration.json"),
            format!("{}\n", serde_json::to_string_pretty(&migration)?),
        )?;
        fs::rename(wit.path(), &package)?;
        if let Err(error) = fs::rename(metadata.path(), &contract) {
            fs::rename(package, wit.path())?;
            return Err(error.into());
        }
        Ok(())
    }
}

pub fn verify_frozen() -> Result<()> {
    layout().verify()
}

pub fn is_frozen() -> std::result::Result<bool, String> {
    layout()
        .contract(CURRENT.version)
        .join("frozen.json")
        .try_exists()
        .map_err(|e| e.to_string())
}

pub fn ensure_development() -> std::result::Result<(), String> {
    if is_frozen()? {
        return Err(format!("v{} is frozen", CURRENT.version));
    }
    Ok(())
}

fn event_policy() -> Result<serde_json::Value> {
    let events = events::collect()?;
    let mut policies = BTreeMap::new();
    for event in CURRENT.resolve(&events)? {
        let writable = event
            .fields
            .iter()
            .filter(|f| f.writable)
            .map(|f| &f.name)
            .collect::<Vec<_>>();
        policies.insert(
            event.case,
            serde_json::json!({
                "cancellable":event.core.cancellable,
                "replace":matches!(event.core.writeback,events::Writeback::Replace),
                "writable":writable,
                "defaults":event.defaults,
            }),
        );
    }
    Ok(serde_json::to_value(policies)?)
}

pub fn run(args: &[String]) -> Result<()> {
    let mut layout = layout();
    layout.bindings = host_bindings()?;
    layout.verify()?;
    match args {
        [] => println!("{USAGE}"),
        [cmd] if cmd == "help" || cmd == "--help" => println!("{USAGE}"),
        [cmd] if cmd == "check" => {
            CURRENT.sync_events(true)?;
            layout.check(CURRENT.version)?;
        }
        [cmd, label] if cmd == "draft" || cmd == "check" => {
            if label == CURRENT.version {
                CURRENT.sync_events(true)?;
            }
            if cmd == "draft" {
                let draft = layout.draft(label)?;
                if !draft.is_empty() {
                    println!("{draft}");
                }
            } else {
                layout.check(label)?;
            }
        }
        [cmd, label] if cmd == "freeze" && label == CURRENT.version => {
            ensure_development()?;
            CURRENT.sync_events(true)?;
            layout.freeze(label, event_policy()?)?;
        }
        [cmd, to] if cmd == "new" => layout.stage(CURRENT.version, to)?,
        [cmd, from, to] if cmd == "diff" => println!("{}", layout.diff(from, to)?),
        [cmd, labels @ ..] if cmd == "plan" && labels.len() >= 2 => {
            let plan = layout.plan(labels)?;
            layout.check(labels.last().ok_or("missing destination")?)?;
            println!("{}", serde_json::to_string_pretty(&plan)?);
        }
        _ => return Err(USAGE.into()),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_minors_require_distinct_linkers() {
        let tracks = ["1.0", "1.1"].map(|label| Track {
            label: label.into(),
            migration: None,
            frozen_hash: None,
        });
        let err = generate(&layout(), &tracks, &Resolve::default(), &[]).unwrap_err();
        assert!(err.to_string().contains("separate linkers"));
    }

    #[test]
    fn migration_helpers_match_the_call_site() -> Result<()> {
        assert!(migration_bindings("#[cfg(feature = \"test\")] pub fn convert() {}").is_err());
        let bindings =
            migration_bindings("pub(self) fn hidden() {} pub(super) async fn convert(n: i32) {}")?;
        assert!(!bindings.adapters.contains_key("hidden"));
        assert!(
            bindings
                .check_adapter("source", "convert", 1, false)
                .is_err()
        );
        assert!(
            bindings
                .check_adapter("source", "convert", 2, true)
                .is_err()
        );
        bindings.check_adapter("source", "convert", 1, true)?;
        Ok(())
    }

    #[test]
    fn draft_and_check_use_the_same_frozen_history() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut scratch = Layout {
            bindings: compat::RustBindings::default(),
            wit: dir.path().join("wit"),
            contracts: dir.path().join("contracts"),
        };
        let path = "pumpkin:plugin/chat/send";
        for adapter in ["from_text", "from_number", "direct_text"] {
            scratch
                .bindings
                .adapters
                .insert(adapter.into(), syn::parse_quote!(host::convert));
        }
        for (label, kind) in [("0.5", "string"), ("0.6", "u32"), ("0.7", "bool")] {
            fs::create_dir_all(scratch.package(label))?;
            fs::create_dir_all(scratch.contract(label))?;
            fs::write(
                scratch.package(label).join("plugin.wit"),
                format!(
                    "package pumpkin:plugin@{label}.0; interface chat {{ send: func(value:{kind}); }} world plugin {{ import chat; }}"
                ),
            )?;
            for file in ["abi.lock", "abi.prefix"].into_iter().chain(TEMPLATES) {
                fs::write(scratch.contract(label).join(file), "")?;
            }
        }
        let historical = scratch.contract("0.5");
        fs::remove_file(historical.join("prelude.wit.in"))?;
        fs::remove_file(historical.join("plugin.wit.in"))?;
        scratch.freeze("0.5", serde_json::json!({}))?;
        scratch.verify()?;
        fs::write(historical.join("plugin.wit.in"), "unexpected template")?;
        assert!(scratch.verify().is_err());
        fs::remove_file(historical.join("plugin.wit.in"))?;
        let first = scratch.contract("0.6").join("migration.json");
        let previous =
            serde_json::json!({"from":"0.5","rules":{"adapters":{(path):"from_text"}}}).to_string();
        fs::write(&first, &previous)?;
        scratch.freeze("0.6", serde_json::json!({}))?;
        let current = scratch.contract("0.7").join("migration.json");
        let mut metadata =
            serde_json::json!({"from":"0.6","rules":{"adapters":{(path):"from_number"}}});
        fs::write(&current, metadata.to_string())?;
        let draft = scratch.draft("0.7")?;
        assert!(draft.contains("rules.direct"));
        assert_eq!(draft, scratch.draft("0.7")?);
        assert_eq!(fs::read_to_string(&current)?, metadata.to_string());
        scratch.bindings.adapters.remove("from_number");
        let incomplete = scratch.draft("0.7")?;
        assert!(incomplete.contains("missing adapter from_number"));
        assert!(incomplete.contains("rules.direct"));
        scratch
            .bindings
            .adapters
            .insert("from_number".into(), syn::parse_quote!(host::convert));
        metadata["rules"]["direct"] = serde_json::json!({"0.5":{(path):"direct_text"}});
        fs::write(&current, metadata.to_string())?;
        let staged = scratch.package("0.7").join("plugin.wit");
        let original = fs::read_to_string(&staged)?;
        fs::write(
            &staged,
            original.replace("import chat;", "import chat; export start: func();"),
        )?;
        assert!(scratch.draft("0.7")?.contains("callback"));
        assert!(scratch.check("0.7").is_err());
        fs::write(&staged, original)?;
        scratch.check("0.7")?;
        let routes = scratch.plan(&["0.6".into(), "0.7".into()])?;
        assert_eq!(routes[0].adapter.as_deref(), Some("from_number"));
        assert_eq!(fs::read_to_string(first)?, previous);
        scratch.verify()?;
        fs::write(&current, "{")?;
        assert!(scratch.draft("0.7").is_err());
        Ok(())
    }

    #[test]
    fn stage_from_frozen_package_without_mutating_it() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut scratch = Layout {
            bindings: compat::RustBindings::default(),
            wit: dir.path().join("wit"),
            contracts: dir.path().join("contracts"),
        };
        let from = CURRENT.version;
        let (major, minor) = version(from)?;
        let to = format!("{major}.{}", minor + 1);
        fs::create_dir_all(scratch.package(from))?;
        fs::create_dir_all(scratch.contract(from))?;
        for (name, contents) in layout().files(from)? {
            fs::write(scratch.package(from).join(name), contents)?;
        }
        for file in ["abi.lock", "abi.prefix"].into_iter().chain(TEMPLATES) {
            fs::copy(
                layout().contract(from).join(file),
                scratch.contract(from).join(file),
            )?;
        }
        assert!(scratch.stage(from, &to).is_err());
        scratch.freeze(from, event_policy()?)?;
        assert!(scratch.freeze(from, serde_json::Value::Null).is_err());
        scratch.stage(from, &to)?;
        scratch.check(&to)?;
        assert_eq!(scratch.diff(from, &to)?, "{}");
        assert!(
            fs::read_to_string(scratch.contract(&to).join("plugin.wit.in"))?
                .contains(&format!("package pumpkin:plugin@{to}.0;"))
        );
        let after = format!("{major}.{}", minor + 2);
        let mut changed = event_policy()?;
        changed["player-join"]["writable"] = serde_json::json!([]);
        let setter = "pumpkin:plugin/event/[method]event.set-player-join";
        let error = scratch.freeze(&to, changed.clone()).unwrap_err();
        assert!(error.to_string().contains(setter));
        let mut migration = scratch.migration(&to)?.ok_or("missing migration")?;
        migration
            .rules
            .adapters
            .insert(setter.into(), "legacy_join".into());
        fs::write(
            scratch.contract(&to).join("migration.json"),
            serde_json::to_vec(&migration)?,
        )?;
        let error = scratch.freeze(&to, changed.clone()).unwrap_err();
        assert!(error.to_string().contains("missing adapter legacy_join"));
        scratch
            .bindings
            .adapters
            .insert("legacy_join".into(), syn::parse_quote!(host::legacy_join));
        let mut incomplete = changed.clone();
        incomplete["player-leave"] = serde_json::Value::Null;
        let draft = scratch.draft_with_events(&to, &incomplete)?;
        assert!(draft.contains("set-player-leave"));
        assert!(!draft.contains(setter));
        scratch.freeze(&to, changed)?;
        let routes = scratch.plan(&[from.into(), to.clone()])?;
        assert!(
            routes
                .iter()
                .any(|route| route.source == setter
                    && route.adapter.as_deref() == Some("legacy_join"))
        );
        assert!(
            scratch
                .diff(from, &to)?
                .contains("event-policy/player-join")
        );
        assert!(scratch.stage(from, &after).is_err());
        let step = scratch.contract(&after);
        fs::create_dir_all(&step)?;
        fs::write(
            step.join("migration.json"),
            serde_json::to_vec(&Migration {
                from: from.to_string(),
                rules: compat::Rules::default(),
            })?,
        )?;
        assert!(scratch.migration(&after).is_err());
        assert!(scratch.stage(from, &to).is_err());
        scratch.verify()?;
        fs::write(scratch.package(from).join("event.wit"), "// drift")?;
        assert!(scratch.verify().is_err());
        Ok(())
    }
}
