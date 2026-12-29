//! Read only modules reached by public signatures. No glob expansion or matching
//! by short name: every definition has a concrete Rust path.
use super::{Names, unconditional};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    rc::Rc,
};
use syn::{Item, Visibility};

pub(super) struct Module {
    pub names: Names,
    pub items: Vec<Item>,
}

#[derive(Default)]
pub(super) struct Sources {
    roots: BTreeMap<String, PathBuf>,
    modules: BTreeMap<String, Rc<Module>>,
    pub files: BTreeSet<PathBuf>,
}

impl Sources {
    pub fn new(root: &Path) -> Result<Self, String> {
        let mut sources = Self::default();
        sources
            .roots
            .insert("pumpkin_plugin_host".into(), root.to_owned());
        let Some(workspace) = root
            .ancestors()
            .skip(2)
            .find(|p| p.join("Cargo.toml").is_file())
        else {
            return Ok(sources);
        };
        let path = workspace.join("Cargo.toml");
        let manifest = fs::read_to_string(&path)
            .map_err(|e| e.to_string())?
            .parse::<toml::Table>()
            .map_err(|e| e.to_string())?;
        sources.files.insert(path);
        if let Some(deps) = manifest
            .get("workspace")
            .and_then(|w| w.get("dependencies"))
            .and_then(toml::Value::as_table)
        {
            for (name, dep) in deps {
                if let Some(folder) = dep.get("path").and_then(toml::Value::as_str) {
                    sources
                        .roots
                        .insert(name.replace('-', "_"), workspace.join(folder).join("src"));
                }
            }
        }
        Ok(sources)
    }

    fn module(&mut self, path: &str) -> Result<Rc<Module>, String> {
        if let Some(module) = self.modules.get(path) {
            return Ok(module.clone());
        }
        let (root, tail) = path.split_once("::").unwrap_or((path, ""));
        let base = self
            .roots
            .get(root)
            .ok_or_else(|| {
                format!("{path}: not a workspace dependency, declare an explicit mapping")
            })?
            .clone();
        let (file, inline) = if let Some((parent, name)) = path.rsplit_once("::") {
            let parent = self.module(parent)?;
            let entry = parent
                .items
                .iter()
                .find_map(|item| match item {
                    Item::Mod(m) if m.ident == name => Some(m),
                    _ => None,
                })
                .ok_or_else(|| format!("{path}: missing module declaration, expected an inline module, name.rs or name/mod.rs"))?;
            unconditional(&entry.attrs)?;
            if entry.attrs.iter().any(|a| a.path().is_ident("path")) {
                return Err(format!(
                    "{path}: module path overrides require an explicit mapping"
                ));
            }
            let dir = base.join(tail.replace("::", "/"));
            let file = dir.with_extension("rs");
            (
                if file.is_file() {
                    file
                } else {
                    dir.join("mod.rs")
                },
                entry.content.as_ref().map(|(_, items)| items.clone()),
            )
        } else {
            (base.join("lib.rs"), None)
        };
        let items = if let Some(items) = inline {
            items
        } else {
            let contents =
                fs::read_to_string(&file).map_err(|e| format!("{path}: cannot read {} (expected src/lib.rs and standard Rust module paths): {e}", file.display()))?;
            self.files.insert(file);
            syn::parse_file(&contents)
                .map_err(|e| format!("{path}: {e}"))?
                .items
        };
        let module = Rc::new(Module {
            names: Names::new(path, &items),
            items,
        });
        self.modules.insert(path.into(), module.clone());
        Ok(module)
    }

    pub fn resolve_macro(&mut self, mut path: String) -> Result<String, String> {
        let mut seen = BTreeSet::new();
        while path.starts_with("pumpkin_plugin_host::") {
            if !seen.insert(path.clone()) {
                return Err(format!("{path}: cyclic macro re-export"));
            }
            // Walk from the longest existing module prefix so `crate::pm::api` expands
            // even when `pm` is a re-export in an ancestor module rather than a submodule.
            let mut owner = path.as_str();
            let mut resolved = None;
            while let Some((parent, _)) = owner.rsplit_once("::") {
                owner = parent;
                let Ok(module) = self.module(owner) else {
                    continue;
                };
                let tail = &path[owner.len() + 2..];
                let id = syn::parse_str::<syn::Path>(tail).map_err(|e| e.to_string())?;
                let next = module.names.path(&id)?;
                if next == tail || next == path {
                    if module.names.glob {
                        return Err(format!("{path}: import the API macro explicitly"));
                    }
                    resolved = Some(None);
                } else {
                    resolved = Some(Some(next));
                }
                break;
            }
            match resolved {
                Some(Some(next)) => path = next,
                Some(None) => break,
                None => return Err(format!("{path}: missing module declaration")),
            }
        }
        Ok(path)
    }

    pub fn lookup(&mut self, path: &str) -> Result<(String, Rc<Module>, Item), String> {
        let mut current = path.to_owned();
        let mut seen = BTreeSet::new();
        while seen.insert(current.clone()) {
            let (owner, name) = current
                .rsplit_once("::")
                .ok_or_else(|| format!("{path}: missing qualified type"))?;
            let module = self.module(owner)?;
            let mut matches = module.items.iter().filter_map(|item| {
                let (id, vis, attrs, generics) = match item {
                    Item::Struct(v) => (&v.ident, &v.vis, &v.attrs, &v.generics),
                    Item::Enum(v) => (&v.ident, &v.vis, &v.attrs, &v.generics),
                    Item::Type(v) => (&v.ident, &v.vis, &v.attrs, &v.generics),
                    _ => return None,
                };
                (id == name).then_some((item, vis, attrs, generics))
            });
            if let Some((item, vis, attrs, generics)) = matches.next() {
                if matches.next().is_some()
                    || !matches!(vis, Visibility::Public(_))
                    || !generics.params.is_empty()
                {
                    return Err(format!("{path}: expected one public non-generic Rust type"));
                }
                unconditional(attrs)?;
                return Ok((current, module.clone(), item.clone()));
            }
            let id = syn::parse_str::<syn::Path>(name).map_err(|e| e.to_string())?;
            let next = module.names.path(&id)?;
            if next == name {
                return Err(format!("{path}: no explicit type declaration or re-export"));
            }
            current = if let Some((first, _)) = next.split_once("::")
                && module
                    .items
                    .iter()
                    .any(|item| matches!(item,Item::Mod(m) if m.ident==first))
            {
                format!("{owner}::{next}")
            } else {
                next
            };
        }
        Err(format!("{path}: cyclic re-export"))
    }
}
