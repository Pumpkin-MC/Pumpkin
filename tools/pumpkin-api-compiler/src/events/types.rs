use quote::ToTokens;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use syn::{GenericArgument, Item, PathArguments, TypeParamBound, UseTree};

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Type {
    Named {
        path: String,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        args: Vec<Type>,
    },
    Tuple(Vec<Type>),
    Slice(Box<Type>),
    Array {
        element: Box<Type>,
        len: usize,
    },
    Reference {
        lifetime: Option<String>,
        mutable: bool,
        target: Box<Type>,
    },
    Dyn(Vec<String>),
}

impl Type {
    pub(super) fn named(path: &str) -> Self {
        Self::Named {
            path: path.into(),
            args: Vec::new(),
        }
    }
}

/// Expand explicit imports and local declarations without guessing through glob re-exports.
#[derive(Default)]
pub(crate) struct Names {
    root: String,
    imports: HashMap<String, String>,
    ambiguous: HashSet<String>,
    pub(crate) glob: bool,
}

impl Names {
    pub(crate) fn new(module: &str, items: &[Item]) -> Self {
        let mut names = Self {
            root: module.split("::").next().unwrap_or(module).into(),
            ..Self::default()
        };
        names.imports.insert("self".into(), module.into());
        if let Some((parent, _)) = module.rsplit_once("::") {
            names.imports.insert("super".into(), parent.into());
        }
        for item in items {
            let ident = match item {
                Item::Use(import) => {
                    let conditional = import.attrs.iter().any(|attr| {
                        attr.path().is_ident("cfg") || attr.path().is_ident("cfg_attr")
                    });
                    names.import("", &import.tree, conditional);
                    continue;
                }
                Item::Enum(e) => &e.ident,
                Item::Struct(s) => &s.ident,
                Item::Type(t) => &t.ident,
                _ => continue,
            };
            names.bind(ident.to_string(), format!("{module}::{ident}"), false);
        }
        names.expand_local();
        names
    }

    fn expand_local(&mut self) {
        let self_prefix = self.imports.get("self").map(|module| format!("{module}::"));
        let keys: Vec<String> = self.imports.keys().cloned().collect();
        for key in keys {
            if key == "self" || key == "super" {
                continue;
            }
            let mut seen = HashSet::new();
            let mut current = self.imports[&key].clone();
            loop {
                let candidate = self_prefix
                    .as_deref()
                    .and_then(|prefix| current.strip_prefix(prefix))
                    .unwrap_or(current.as_str());
                let (first, rest) = match candidate.split_once("::") {
                    Some((first, rest)) => (first, Some(rest)),
                    None => (candidate, None),
                };
                if first == "self" || first == "super" {
                    break;
                }
                if self.ambiguous.contains(first) {
                    self.ambiguous.insert(key.clone());
                    break;
                }
                let Some(target) = self.imports.get(first) else {
                    break;
                };
                let next = match rest {
                    Some(rest) => format!("{target}::{rest}"),
                    None => target.clone(),
                };
                // `use a::{self, B}` maps `a` to itself, which changes nothing.
                if next == current {
                    break;
                }
                if !seen.insert(first.to_owned()) {
                    self.ambiguous.insert(key.clone());
                    break;
                }
                current = next;
            }
            self.imports.insert(key, current);
        }
    }

    fn bind(&mut self, name: String, path: String, conditional: bool) {
        if self.imports.insert(name.clone(), path).is_some() || conditional {
            self.ambiguous.insert(name);
        }
    }

    fn import(&mut self, prefix: &str, tree: &UseTree, conditional: bool) {
        match tree {
            UseTree::Path(p) => {
                let name = p.ident.to_string();
                if name == "super"
                    && !prefix.is_empty()
                    && let Some((parent, _)) = prefix.trim_end_matches("::").rsplit_once("::")
                {
                    self.import(&format!("{parent}::"), &p.tree, conditional);
                    return;
                }
                let root = match (prefix.is_empty(), name.as_str()) {
                    (true, "crate") => &self.root,
                    (true, "super" | "self") => self.imports.get(&name).unwrap_or(&name),
                    _ => &name,
                };
                self.import(&format!("{prefix}{root}::"), &p.tree, conditional);
            }
            UseTree::Group(g) => {
                for child in &g.items {
                    self.import(prefix, child, conditional);
                }
            }
            UseTree::Name(n) if n.ident == "self" => {
                let module = prefix.trim_end_matches("::");
                if let Some(name) = module.rsplit("::").next() {
                    self.bind(name.into(), module.into(), conditional);
                }
            }
            UseTree::Name(n) => {
                self.bind(
                    n.ident.to_string(),
                    format!("{prefix}{}", n.ident),
                    conditional,
                );
            }
            UseTree::Rename(r) if r.ident == "self" => {
                self.bind(
                    r.rename.to_string(),
                    prefix.trim_end_matches("::").into(),
                    conditional,
                );
            }
            UseTree::Rename(r) => {
                self.bind(
                    r.rename.to_string(),
                    format!("{prefix}{}", r.ident),
                    conditional,
                );
            }
            UseTree::Glob(_) => self.glob = true,
        }
    }

    pub(crate) fn expand_parent(&mut self, parent: &Names) {
        let prefix = format!("{}::", self.root);
        for (name, path) in &mut self.imports {
            if let Some(tail) = path.strip_prefix(&prefix) {
                let (alias, rest) = match tail.split_once("::") {
                    Some((alias, rest)) => (alias, Some(rest)),
                    None => (tail, None),
                };
                if parent.ambiguous.contains(alias) {
                    self.ambiguous.insert(name.clone());
                } else if let Some(target) = parent.imports.get(alias) {
                    *path = match rest {
                        Some(rest) => format!("{target}::{rest}"),
                        None => target.clone(),
                    };
                }
            }
        }
    }

    pub(crate) fn macro_is(&self, path: &syn::Path, name: &str) -> Result<bool, String> {
        Ok(self.path(path)?.rsplit("::").next() == Some(name))
    }

    pub(crate) fn path(&self, path: &syn::Path) -> Result<String, String> {
        let mut segments = path.segments.iter();
        let first = segments
            .next()
            .expect("non-empty Rust path")
            .ident
            .to_string();
        let mut name = match first.as_str() {
            "crate" => self.root.clone(),
            _ if path.leading_colon.is_some() => first,
            _ if self.ambiguous.contains(&first) => {
                return Err(format!("conditional or ambiguous Rust name {first}"));
            }
            _ => self.imports.get(&first).cloned().unwrap_or(first),
        };
        for segment in segments {
            if segment.ident == "super" {
                let (parent, _) = name.rsplit_once("::").ok_or("super outside crate")?;
                name = parent.to_owned();
                continue;
            }
            name.push_str("::");
            name.push_str(&segment.ident.to_string());
        }
        if path
            .segments
            .iter()
            .rev()
            .skip(1)
            .any(|s| !s.arguments.is_none())
        {
            return Err(format!("unsupported path {}", path.to_token_stream()));
        }
        Ok(name)
    }

    pub(crate) fn lower(&self, ty: &syn::Type) -> Result<Type, String> {
        let unsupported = || format!("unsupported Rust API type {}", ty.to_token_stream());
        match ty {
            syn::Type::Path(p) if p.qself.is_none() => {
                let path = self.path(&p.path)?;
                let mut args = Vec::new();
                match &p.path.segments.last().ok_or_else(unsupported)?.arguments {
                    PathArguments::None => {}
                    PathArguments::AngleBracketed(params) => {
                        for arg in &params.args {
                            let GenericArgument::Type(inner) = arg else {
                                return Err(unsupported());
                            };
                            args.push(self.lower(inner)?);
                        }
                    }
                    PathArguments::Parenthesized(_) => return Err(unsupported()),
                }
                Ok(Type::Named { path, args })
            }
            syn::Type::Tuple(t) => t
                .elems
                .iter()
                .map(|elem| self.lower(elem))
                .collect::<Result<_, _>>()
                .map(Type::Tuple),
            syn::Type::Array(a) => {
                let syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Int(len),
                    ..
                }) = &a.len
                else {
                    return Err(unsupported());
                };
                Ok(Type::Array {
                    element: Box::new(self.lower(&a.elem)?),
                    len: len.base10_parse().map_err(|_| unsupported())?,
                })
            }
            syn::Type::Slice(s) => Ok(Type::Slice(Box::new(self.lower(&s.elem)?))),
            syn::Type::Reference(r) => Ok(Type::Reference {
                lifetime: r.lifetime.as_ref().map(ToString::to_string),
                mutable: r.mutability.is_some(),
                target: Box::new(self.lower(&r.elem)?),
            }),
            syn::Type::TraitObject(t) => {
                let mut bounds = Vec::new();
                for bound in &t.bounds {
                    let TypeParamBound::Trait(tr) = bound else {
                        return Err(unsupported());
                    };
                    if tr.lifetimes.is_some()
                        || tr.path.segments.iter().any(|s| !s.arguments.is_none())
                    {
                        return Err(unsupported());
                    }
                    bounds.push(self.path(&tr.path)?);
                }
                Ok(Type::Dyn(bounds))
            }
            _ => Err(unsupported()),
        }
    }
}
