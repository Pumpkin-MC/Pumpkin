//! Lower an explicit receiver migration into the ordinary adjacent route plan.
use super::{
    Rules,
    schema::{self, Schema, Signature},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use wit_parser::{FunctionKind, Handle, Resolve, Type, TypeDefKind as Kind};

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Service {
    pub to: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub getter: Option<String>,
    /// Host marker for a removed resource whose acquisition needs a custom adapter.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub legacy_marker: Option<String>,
    #[serde(default)]
    pub suspend: bool,
}

impl Service {
    pub(crate) fn marker(&self) -> Result<Option<syn::Path>, String> {
        self.legacy_marker.as_deref().map(marker_path).transpose()
    }
}

pub(super) fn marker_path(marker: &str) -> Result<syn::Path, String> {
    let path = syn::parse_str::<syn::Path>(marker)
        .map_err(|_| format!("invalid legacy marker {marker}"))?;
    if path.leading_colon.is_some()
        || path.segments.len() < 2
        || path.segments[0].ident != "crate"
        || path.segments.iter().any(|s| !s.arguments.is_none())
    {
        return Err(format!(
            "expected a crate-relative legacy marker, got {marker}"
        ));
    }
    Ok(path)
}

#[derive(Clone, Debug, Serialize)]
pub struct Receiver {
    pub resource: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub getter: Option<String>,
    pub asynchronous: bool,
}

#[derive(Default)]
pub(super) struct Services {
    pub getters: BTreeSet<String>,
    pub methods: BTreeMap<String, Method>,
}

pub(super) struct Method {
    pub target: String,
    pub receiver: Receiver,
    pub(super) signature: Signature,
    suspend: bool,
}

impl Method {
    pub fn check(
        &self,
        path: &str,
        current: Option<&Signature>,
        rules: &Rules,
        old: &Signature,
    ) -> Result<(), String> {
        if rules.adapters.contains_key(path) {
            return Ok(());
        }
        let current =
            current.ok_or_else(|| format!("{path}: missing service target {}", self.target))?;
        let valid_target = !old.callback
            && !current.callback
            && matches!(
                old.kind,
                FunctionKind::Method(_) | FunctionKind::AsyncMethod(_)
            )
            && matches!(
                current.kind,
                FunctionKind::Freestanding
                    | FunctionKind::AsyncFreestanding
                    | FunctionKind::Method(_)
                    | FunctionKind::AsyncMethod(_)
            );
        if !valid_target || rules.semantics.contains_key(path) {
            return Err(format!(
                "{path}: expected a host method and an ambient function or target method"
            ));
        }
        if old.kind.is_async() != current.kind.is_async() && (old.kind.is_async() || !self.suspend)
        {
            return Err(format!(
                "{path}: execution change requires explicit suspension policy"
            ));
        }
        if old.params[1..] != current.params || old.result != current.result {
            return Err(format!(
                "{path}: incompatible parameter or return type, requires a custom adapter"
            ));
        }
        Ok(())
    }
}

pub(super) fn canonical(resolve: &Resolve, mut id: wit_parser::TypeId) -> wit_parser::TypeId {
    while let Kind::Type(Type::Id(inner)) = resolve.types[id].kind {
        id = inner;
    }
    id
}

pub(super) fn expand(
    old: &Resolve,
    new: &Schema,
    rules: &Rules,
    issues: &mut BTreeSet<String>,
) -> Result<Services, String> {
    let mut result = Services::default();
    if rules.services.is_empty() {
        return Ok(result);
    }
    let mut moves = BTreeMap::new();
    let mut methods = Vec::new();
    let mut markers = BTreeSet::new();
    for (source, service) in &rules.services {
        let start = methods.len();
        let check = (|| -> Result<(), String> {
            let (owner, name) = source
                .split_once("/type:")
                .ok_or_else(|| format!("invalid resource {source}"))?;
            let interface = interface(old, owner)?;
            let resource = *interface
                .types
                .get(name)
                .ok_or_else(|| format!("unknown resource {source}"))?;
            let retained = new.declarations.contains_key(source);
            if !matches!(old.types[resource].kind, Kind::Resource) {
                return Err(format!("{source}: expected a resource"));
            }
            if let Some(marker) = service.marker()? {
                if retained || service.getter.is_some() {
                    return Err(format!(
                        "{source}: legacy_marker requires a removed resource without a getter"
                    ));
                }
                super::legacy::binding(old, owner)?;
                if !markers.insert(quote::quote!(#marker).to_string()) {
                    return Err(format!("{source}: duplicate legacy marker"));
                }
            } else if retained == service.getter.is_some() {
                return Err(format!(
                    "{source}: removed resources require a getter or legacy_marker"
                ));
            }
            if let Some(path) = &service.getter {
                let (provider, getter) = path.rsplit_once('/').ok_or("invalid getter")?;
                let get = interface_fn(old, provider, getter)?;
                let owned = matches!(get.result,Some(Type::Id(id)) if matches!(old.types[id].kind,Kind::Handle(Handle::Own(r)) if canonical(old,r)==resource));
                if !matches!(get.kind, FunctionKind::Method(_))
                    || get.params.len() != 1
                    || !owned
                    || !result.getters.insert(path.clone())
                    || new.operations.contains_key(path)
                    || rules.renames.contains_key(path)
                    || rules.discard_status.contains_key(path)
                    || rules.adapters.contains_key(path)
                    || rules.semantics.contains_key(path)
                {
                    return Err(format!(
                        "{}: expected a unique removed getter returning own<{name}>",
                        path
                    ));
                }
            }
            // Only local value declarations can move with their interface.
            // Imported aliases keep the identity of their original definition.
            for (ty, id) in &interface.types {
                let def = &old.types[*id];
                if matches!(def.kind, Kind::Resource)
                    || matches!(def.kind, Kind::Type(Type::Id(inner)) if def.owner != old.types[inner].owner)
                {
                    continue;
                }
                let key = format!("{owner}/type:{ty}");
                if !new.declarations.contains_key(&key)
                    && new
                        .declarations
                        .contains_key(&format!("{}/type:{ty}", service.to))
                    && let Some(previous) = moves.insert(key.clone(), service.to.clone())
                    && previous != service.to
                {
                    return Err(format!("ambiguous type move for {key}"));
                }
            }
            let before = methods.len();
            for (method, f) in &interface.functions {
                if f.kind.resource() != Some(resource)
                    || (retained && new.operations.contains_key(&format!("{owner}/{method}")))
                {
                    continue;
                }
                if !matches!(
                    f.kind,
                    FunctionKind::Method(_) | FunctionKind::AsyncMethod(_)
                ) {
                    return Err(format!(
                        "{source}: unsupported static method or constructor"
                    ));
                }
                methods.push((
                    format!("{owner}/{method}"),
                    service,
                    format!("{}/{}", service.to, f.item_name()),
                    Receiver {
                        resource: source.clone(),
                        getter: service.getter.clone(),
                        asynchronous: f.kind.is_async(),
                    },
                ));
            }
            if before == methods.len() {
                return Err(format!("{source}: no methods to migrate"));
            }
            Ok(())
        })();
        if let Err(error) = check {
            issues.insert(error);
            methods.truncate(start);
        }
    }
    let mut relocated = schema::relocated(old, &moves)?;
    for (path, service, target, receiver) in methods {
        let signature = relocated.operations.remove(&path).ok_or("unknown method")?;
        result.methods.insert(
            path,
            Method {
                target,
                receiver,
                signature,
                suspend: service.suspend,
            },
        );
    }
    Ok(result)
}

// Full-operation manual adapters can lift removed or updated records/variants
// with generated historical layouts as long as every nested handle binds to a
// live resource. Results still reject removed handle-bearing records.
pub(super) fn adapter_input(
    old: &Resolve,
    info: &mut wit_bindgen_core::Types,
    ty: Type,
    original: &Schema,
    new: &Schema,
    route: &super::Route,
) -> Result<(), String> {
    if route.receiver.is_none() && route.adapter.is_some() {
        return retained_handles(old, info, ty, original, new, &route.layout, true);
    }
    let Type::Id(id) = ty else { return Ok(()) };
    let def = &old.types[canonical(old, id)];
    match &def.kind {
        Kind::Variant(variant) if route.receiver.is_some() => variant
            .cases
            .iter()
            .filter_map(|case| case.ty)
            .try_for_each(|payload| retained(old, payload, original, new, &route.layout)),
        Kind::Record(record)
            if binding_key(old, def)?.is_some_and(|key| {
                route.layout.contains_key(&key) && !new.declarations.contains_key(&key)
            }) =>
        {
            record
                .fields
                .iter()
                .try_for_each(|field| retained(old, field.ty, original, new, &route.layout))
        }
        _ => retained(old, ty, original, new, &route.layout),
    }
}

pub(super) fn adapter_result(
    old: &Resolve,
    info: &mut wit_bindgen_core::Types,
    ty: Type,
    original: &Schema,
    new: &Schema,
    route: &super::Route,
) -> Result<(), String> {
    if route.receiver.is_none() && route.adapter.is_some() {
        retained_handles(old, info, ty, original, new, &route.layout, false)
    } else {
        retained(old, ty, original, new, &route.layout)
    }
}

fn retained_handles(
    old: &Resolve,
    info: &mut wit_bindgen_core::Types,
    ty: Type,
    original: &Schema,
    new: &Schema,
    layout: &super::types::Layout,
    allow_removed: bool,
) -> Result<(), String> {
    let ty_info = info.type_info(old, &ty);
    if !ty_info.has_own_handle && !ty_info.has_borrow_handle {
        return Ok(());
    }
    let Type::Id(id) = ty else { return Ok(()) };
    let def = &old.types[canonical(old, id)];
    if let Some(key) = binding_key(old, def)?
        && (matches!(def.kind, Kind::Resource)
            || !layout.contains_key(&key)
            || (!allow_removed && !new.declarations.contains_key(&key)))
    {
        return retained(old, ty, original, new, layout);
    }
    match &def.kind {
        Kind::Record(record) => record.fields.iter().try_for_each(|field| {
            retained_handles(old, info, field.ty, original, new, layout, allow_removed)
        }),
        Kind::Variant(variant) => variant
            .cases
            .iter()
            .filter_map(|case| case.ty)
            .try_for_each(|payload| {
                retained_handles(old, info, payload, original, new, layout, allow_removed)
            }),
        Kind::Tuple(tuple) => tuple.types.iter().try_for_each(|t| {
            retained_handles(old, info, *t, original, new, layout, allow_removed)
        }),
        Kind::List(t) | Kind::Option(t) => {
            retained_handles(old, info, *t, original, new, layout, allow_removed)
        }
        Kind::Result(result) => {
            result.ok.into_iter().chain(result.err).try_for_each(|t| {
                retained_handles(old, info, t, original, new, layout, allow_removed)
            })
        }
        Kind::Handle(Handle::Own(id) | Handle::Borrow(id)) => {
            retained(old, Type::Id(*id), original, new, layout)
        }
        _ => retained(old, ty, original, new, layout),
    }
}

fn binding_key(old: &Resolve, def: &wit_parser::TypeDef) -> Result<Option<String>, String> {
    if let (wit_parser::TypeOwner::Interface(owner), Some(name)) = (def.owner, &def.name) {
        let i = &old.interfaces[owner];
        let pkg = &old.packages[i.package.ok_or("unbound package")?].name;
        let key = format!(
            "{}:{}/{}/type:{name}",
            pkg.namespace,
            pkg.name,
            i.name.as_deref().ok_or("anonymous interface")?
        );
        return Ok(Some(key));
    }
    Ok(None)
}

// Handwritten operations use the historical Rust signature. A bindgen type
// can stand in for it only while the complete named layout is unchanged.
pub(super) fn retained(
    old: &Resolve,
    ty: Type,
    original: &Schema,
    new: &Schema,
    layout: &super::types::Layout,
) -> Result<(), String> {
    let Type::Id(id) = ty else { return Ok(()) };
    let def = &old.types[canonical(old, id)];
    if let Some(key) = binding_key(old, def)? {
        if matches!(def.kind, Kind::Resource)
            && matches!(layout.get(&key), Some(super::types::Historical::Marker(_)))
        {
            return Ok(());
        }
        if original.declarations.get(&key) != new.declarations.get(&key) {
            return Err(format!("{key} changed"));
        }
        return Ok(());
    }
    match &def.kind {
        Kind::Tuple(tuple) => tuple
            .types
            .iter()
            .try_for_each(|t| retained(old, *t, original, new, layout)),
        Kind::List(t) | Kind::Option(t) => retained(old, *t, original, new, layout),
        Kind::Result(r) => {
            r.ok.into_iter()
                .chain(r.err)
                .try_for_each(|t| retained(old, t, original, new, layout))
        }
        Kind::Handle(Handle::Own(id) | Handle::Borrow(id)) => {
            retained(old, Type::Id(*id), original, new, layout)
        }
        _ => Err("requires a retained binding".into()),
    }
}

pub(super) fn interface<'a>(
    resolve: &'a Resolve,
    path: &str,
) -> Result<&'a wit_parser::Interface, String> {
    let (pkg, name) = path.split_once('/').ok_or("invalid interface path")?;
    resolve
        .packages
        .iter()
        .find_map(|(_, p)| {
            (format!("{}:{}", p.name.namespace, p.name.name) == pkg)
                .then(|| p.interfaces.get(name))
                .flatten()
        })
        .map(|id| &resolve.interfaces[*id])
        .ok_or_else(|| format!("unknown interface {path}"))
}
pub(super) fn interface_fn<'a>(
    resolve: &'a Resolve,
    owner: &str,
    name: &str,
) -> Result<&'a wit_parser::Function, String> {
    interface(resolve, owner)?
        .functions
        .get(name)
        .ok_or_else(|| format!("missing operation {owner}/{name}"))
}
