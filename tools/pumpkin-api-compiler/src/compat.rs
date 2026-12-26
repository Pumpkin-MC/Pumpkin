//! Compare resolved guest contracts and compose explicit migrations at build time.
//! No WIT parser IDs or version-specific Rust paths escape into a migration plan.
pub(crate) mod callbacks;
mod emit;
pub(crate) mod legacy;
mod resources;
mod schema;
pub(crate) use resources::ResourceInput;
pub(crate) mod types;
pub use types::{FieldRule, TypeAdapter};
pub(crate) mod services;
pub(crate) mod tracks;
pub use emit::{RustBindings, assignments};
use schema::{Schema, schema};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use services::{Receiver, Service};
use std::collections::{BTreeMap, BTreeSet};
use wit_parser::Resolve;

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Rules {
    /// Deliberate ABI breaks, of operations that are gone or changed. Guests importing the
    /// historical one fail at link time.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub removed: BTreeSet<String>,
    /// Entire historical imports that only ever reported "not implemented".
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub retired_stubs: BTreeSet<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub services: BTreeMap<String, Service>,
    /// Historical world export to the owned service parameter it no longer receives.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub callback_context: BTreeMap<String, String>,
    /// Original version and operation path to a typed historical-to-current adapter.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub direct: BTreeMap<String, BTreeMap<String, String>>,
    /// Historical nominal type path (`pkg/iface/type:name`) moved or renamed to another nominal type path.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub type_renames: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub type_adapters: BTreeMap<String, TypeAdapter>,
    /// Historical operations allowed to synthesize newly required record fields.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub creates: BTreeSet<String>,
    /// Legacy void methods forwarding their borrow to a function whose guest
    /// status was never observable. Host failures still propagate.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub discard_status: BTreeMap<String, String>,
    /// Keys below identify a historical operation and its parameter, including self.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub parameter_renames: BTreeMap<String, String>,
    /// A current operation explicitly chosen to project a borrowed resource.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub resource_projections: BTreeMap<String, String>,
    /// Consume a historical own<T> and lend its value to the current operation.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub take_inputs: BTreeSet<String>,
    pub renames: BTreeMap<String, String>,
    pub defaults: BTreeMap<String, Value>,
    pub adapters: BTreeMap<String, String>,
    pub semantics: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Argument {
    Input(usize),
    Default(Value),
    /// Pass the new function to the adapter after all legacy arguments,
    /// including the borrowed receiver used to validate the capability.
    Target,
}

#[derive(Debug, Serialize)]
pub struct Route {
    #[serde(skip)]
    layout: types::Layout,
    pub source: String,
    pub target: String,
    pub args: Vec<Argument>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) resources: BTreeMap<usize, ResourceInput>,
    pub adapter: Option<String>,
    #[serde(skip)]
    source_async: bool,
    pub callback: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub retired_stub: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub discard_status: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) callback_context: Option<callbacks::Context>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub receiver: Option<Receiver>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    enum_params: BTreeMap<usize, String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    inputs: BTreeMap<usize, types::Conversion>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output: Option<types::Conversion>,
}

/// Return the changed declarations and all operations affected indirectly.
pub fn compare(old: &Resolve, new: &Resolve) -> Result<String, String> {
    let old = schema(old)?;
    let new = schema(new)?;
    let mut changes = BTreeMap::new();
    for (path, ty) in &old.declarations {
        match new.declarations.get(path) {
            None => {
                changes.insert(path, ("incompatible", "declaration removed"));
            }
            Some(new) if ty != new => {
                changes.insert(
                    path,
                    (
                        "requires_adapter",
                        "type layout, dependency or world binding changed",
                    ),
                );
            }
            _ => {}
        }
    }
    for path in new.declarations.keys() {
        if !old.declarations.contains_key(path) {
            changes.insert(
                path,
                ("compatible", "new declaration confined to newer contract"),
            );
        }
    }
    for (path, signature) in &old.operations {
        if let Some(next) = new.operations.get(path) {
            if let Some(reason) = signature.change(next) {
                changes.insert(path, ("requires_adapter", reason));
            }
        } else {
            changes.insert(path, ("requires_adapter", "operation removed or renamed"));
        }
    }
    for (path, signature) in &new.operations {
        if !old.operations.contains_key(path) {
            let reason = if signature.callback {
                "new callback must only be requested from newer guests"
            } else {
                "added host operation"
            };
            changes.insert(path, ("compatible", reason));
        }
    }
    serde_json::to_string_pretty(&changes).map_err(|e| e.to_string())
}

/// Assign only fields visible and writable in both schemas. The host must
/// update the existing value, retaining all fields the guest cannot see.
pub fn merge_fields(
    old: &Resolve,
    new: &Resolve,
    path: &str,
    old_writable: &[&str],
    current_writable: &[&str],
    handler_writable: bool,
) -> Result<Vec<String>, String> {
    let old = schema(old)?;
    let new = schema(new)?;
    let previous = old
        .records
        .get(path)
        .ok_or_else(|| format!("missing old record {path}"))?;
    let current = new
        .records
        .get(path)
        .ok_or_else(|| format!("missing current record {path}"))?;
    let mut fields = Vec::new();
    for field in previous {
        if !current.contains(field) {
            return Err(format!("{path}.{} needs a field adapter", field.0));
        }
        if handler_writable
            && old_writable.contains(&field.0.as_str())
            && current_writable.contains(&field.0.as_str())
        {
            fields.push(field.0.clone());
        }
    }
    Ok(fields)
}

fn valid_default(schema: &Schema, ty: &str, value: &Value) -> bool {
    match ty {
        _ if value.is_null() => matches!(schema.shapes.get(ty), Some(types::Shape::Option(..))),
        "Bool" => value.is_boolean(),
        "String" => value.is_string(),
        "U8" => value.as_u64().is_some_and(|n| u8::try_from(n).is_ok()),
        "U16" => value.as_u64().is_some_and(|n| u16::try_from(n).is_ok()),
        "U32" => value.as_u64().is_some_and(|n| u32::try_from(n).is_ok()),
        "U64" => value.is_u64(),
        "S8" => value.as_i64().is_some_and(|n| i8::try_from(n).is_ok()),
        "S16" => value.as_i64().is_some_and(|n| i16::try_from(n).is_ok()),
        "S32" => value.as_i64().is_some_and(|n| i32::try_from(n).is_ok()),
        "S64" => value.is_i64(),
        _ => schema
            .enums
            .get(ty)
            .is_some_and(|cases| cases.iter().any(|case| value == case)),
    }
}

/// Compose validated adjacent decisions without changing a frozen predecessor.
pub fn plan(versions: &[&Resolve], rules: &[Rules]) -> Result<Vec<Route>, String> {
    plan_checked(versions, rules, false)
}

pub(crate) fn plan_checked(
    versions: &[&Resolve],
    rules: &[Rules],
    audit: bool,
) -> Result<Vec<Route>, String> {
    if versions.len() < 2 || rules.len() + 1 != versions.len() {
        return Err("expected one rule set per adjacent pair of contracts".into());
    }
    let schemas = versions
        .iter()
        .map(|v| schema(v))
        .collect::<Result<Vec<_>, _>>()?;
    let first = &schemas[0];
    let mut old = first;
    let mut layouts = vec![types::Layout::default(); versions.len()];
    for i in (0..rules.len()).rev() {
        let mut layout = layouts[i + 1].clone();
        for (path, key) in &schemas[i].declarations {
            if path.contains("/type:")
                && schemas[i + 1].declarations.get(path) != Some(key)
                && let Some(version) = version_of(versions[i], path)
            {
                let binding = match rules[i]
                    .services
                    .get(path)
                    .and_then(|s| s.legacy_marker.clone())
                {
                    Some(marker) => types::Historical::Marker(marker),
                    None => types::Historical::Version(version),
                };
                std::sync::Arc::make_mut(&mut layout).insert(path.clone(), binding);
            }
        }
        layouts[i] = layout;
    }
    let mut routes: BTreeMap<String, Vec<Route>> = BTreeMap::new();
    let mut detached = Vec::new();
    let mut issues = BTreeSet::new();
    let mut history = BTreeSet::new();
    for (index, step) in rules.iter().enumerate() {
        let new = &schemas[index + 1];
        let hops = adjacent(
            versions[index],
            old,
            new,
            [&layouts[index], &layouts[index + 1]],
            step,
            &mut issues,
        )?;
        let mut next: BTreeMap<String, Vec<Route>> = BTreeMap::new();
        let mut direct = BTreeMap::new();
        for (version, entries) in &step.direct {
            if !history.contains(version) || entries.is_empty() {
                issues.insert(format!("invalid direct adapter origin {version}"));
                continue;
            }
            for (path, adapter) in entries {
                if syn::parse_str::<syn::Ident>(adapter).is_err() {
                    issues.insert(format!("{path}: invalid adapter {adapter}"));
                }
                if !versions[..index]
                    .iter()
                    .any(|v| version_of(v, path).as_ref() == Some(version))
                {
                    issues.insert(format!("unknown direct adapter source {path} in {version}"));
                }
                if version_of(versions[0], path).as_ref() == Some(version) {
                    direct.insert(path, adapter);
                }
            }
        }
        // Test only the declared destination. A matching signature elsewhere says
        // nothing about the behavior of a removed operation.
        if audit && index + 1 == rules.len() && issues.is_empty() {
            for hop in &hops {
                let Some(adapter) = &hop.adapter else {
                    continue;
                };
                if !new.operations.contains_key(&hop.target)
                    || step
                        .semantics
                        .get(&hop.source)
                        .is_some_and(|reason| !reason.trim().is_empty())
                {
                    continue;
                }
                let mut probe = step.clone();
                probe.adapters.remove(&hop.source);
                let mut errors = BTreeSet::new();
                if adjacent(
                    versions[index],
                    old,
                    new,
                    [&layouts[index], &layouts[index + 1]],
                    &probe,
                    &mut errors,
                )
                .is_ok()
                    && errors.is_empty()
                {
                    issues.insert(format!("{}: redundant manual adapter {adapter}. Remove it or document custom behavior in semantics",hop.source));
                }
            }
        }
        // A projector is itself a versioned operation. Follow only exact forwards.
        for route in routes.values_mut().flatten() {
            if direct.contains_key(&route.source) {
                continue;
            }
            for input in route.resources.values_mut() {
                let ResourceInput::Project(path) = input else {
                    continue;
                };
                if let Some(hop) = hops.iter().find(|h| h.source == *path)
                    && hop.adapter.is_none()
                    && let Some(to) = new.operations.get(&hop.target)
                    && old.operations[path].change(to).is_none()
                {
                    path.clone_from(&hop.target);
                } else {
                    issues.insert(format!(
                        "{}: changed projection {path} requires rules.direct",
                        route.source
                    ));
                }
            }
        }
        let mut getters = BTreeMap::new();
        if index > 0 {
            for hop in &hops {
                if let Some(path) = hop.receiver.as_ref().and_then(|r| r.getter.as_ref()) {
                    getters.entry(path.clone()).or_insert_with(|| {
                        match routes.get(path).map(Vec::as_slice) {
                            Some([route])
                                if route.adapter.is_none()
                                    && route.receiver.is_none()
                                    && route.resources.is_empty()
                                    && route.inputs.is_empty()
                                    && route.output.is_none()
                                    && !route.discard_status
                                    && !route.retired_stub
                                    && matches!(
                                        first.operations.get(&route.source).map(|s| &s.kind),
                                        Some(wit_parser::FunctionKind::Method(_))
                                    )
                                    && route
                                        .args
                                        .iter()
                                        .all(|a| matches!(a, Argument::Input(_))) =>
                            {
                                Ok(route.source.clone())
                            }
                            _ => Err(format!(
                                "{path}: changed service getter cannot be composed across versions"
                            )),
                        }
                    });
                }
            }
        }
        for mut hop in hops {
            // Distinct legacy receivers may converge on one ambient operation.
            let incoming = if index == 0 {
                vec![hop]
            } else {
                let Some(mut incoming) = routes.remove(&hop.source) else {
                    continue;
                };
                if let Some(receiver) = &mut hop.receiver
                    && let Some(path) = receiver.getter.as_mut()
                {
                    match getters.get(path) {
                        Some(Ok(source)) => path.clone_from(source),
                        Some(Err(error)) => {
                            issues.insert(error.clone());
                            continue;
                        }
                        None => {}
                    }
                }
                for route in &mut incoming {
                    if let Err(error) = compose(route, &hop, &mut direct) {
                        issues.insert(error);
                    }
                }
                incoming
            };
            for route in incoming {
                if new.operations.contains_key(&route.target) {
                    next.entry(route.target.clone()).or_default().push(route);
                } else {
                    detached.push(route);
                }
            }
        }
        for source in direct.keys() {
            issues.insert(format!("unused direct migration for {source}"));
        }
        for (_, pkg) in versions[index].packages.iter() {
            if let Some(v) = &pkg.name.version {
                history.insert(format!("{}.{}", v.major, v.minor));
            }
        }
        routes = next;
        old = new;
    }
    let mut types = wit_bindgen_core::Types::default();
    for route in routes.values().flatten().chain(&detached) {
        if let Some(receiver) = &route.receiver {
            let provider = receiver.getter.as_ref().unwrap_or(&route.source);
            let (module, getter) = provider
                .rsplit_once('/')
                .ok_or("missing receiver operation")?;
            let handle = services::interface_fn(versions[0], module, getter)?
                .kind
                .resource()
                .ok_or("missing receiver")?;
            if let Err(e) = services::retained(
                versions[0],
                wit_parser::Type::Id(handle),
                first,
                old,
                &route.layout,
            ) {
                issues.insert(format!("{provider}: invalid legacy receiver: {e}"));
            }
        }
        if route.adapter.is_none() && !route.retired_stub {
            continue;
        }
        let (owner, name) = route
            .source
            .rsplit_once('/')
            .ok_or("missing adapter source")?;
        let f = services::interface_fn(versions[0], owner, name)?;
        let sig = &first.operations[&route.source];
        // Service converters use current bindings. Full-operation adapters can
        // use historical layouts except where a handle needs a live resource.
        let service = route.receiver.is_some();
        for (param, (_, key)) in f.params.iter().zip(&sig.params).skip(usize::from(service)) {
            if route.retired_stub && !types.type_info(versions[0], &param.ty).has_own_handle {
                continue;
            }
            if !service && !first.handles.contains(key) {
                continue;
            }
            if let Err(e) =
                services::adapter_input(versions[0], &mut types, param.ty, first, old, route)
            {
                issues.insert(format!(
                    "{}: converter input {}: {e}",
                    route.source, param.name
                ));
            }
        }
        if route.retired_stub {
            continue;
        }
        if let (Some(ty), Some(key)) = (f.result, &sig.result)
            && (service || first.handles.contains(key))
            && let Err(e) = services::adapter_result(versions[0], &mut types, ty, first, old, route)
        {
            issues.insert(format!("{}: result: {e}", route.source));
        }
    }
    if !issues.is_empty() {
        return Err(issues.into_iter().collect::<Vec<_>>().join("\n"));
    }
    let mut all: Vec<_> = routes.into_values().flatten().chain(detached).collect();
    all.sort_by(|a, b| a.target.cmp(&b.target));
    Ok(all)
}

fn version_of(resolve: &Resolve, path: &str) -> Option<String> {
    let (package, _) = path.split_once('/')?;
    let (_, p) = resolve
        .packages
        .iter()
        .find(|(_, p)| format!("{}:{}", p.name.namespace, p.name.name) == package)?;
    p.name
        .version
        .as_ref()
        .map(|v| format!("{}.{}", v.major, v.minor))
}

fn compose(
    route: &mut Route,
    hop: &Route,
    direct: &mut BTreeMap<&String, &String>,
) -> Result<(), String> {
    if hop.retired_stub {
        if !tracks::unchanged(route) {
            return Err(format!(
                "{}: cannot retire an adapted operation as a stub",
                route.source
            ));
        }
        route.retired_stub = true;
    }
    if let Some(context) = &hop.callback_context
        && route.callback_context.replace(context.clone()).is_some()
    {
        return Err(format!(
            "{}: multiple callback context migrations",
            route.source
        ));
    }
    let incoming = !route.resources.is_empty()
        || route.discard_status
        || !route.inputs.is_empty()
        || route.output.is_some();
    let outgoing = !hop.resources.is_empty()
        || hop.discard_status
        || !hop.inputs.is_empty()
        || hop.output.is_some();
    let changing_receiver = hop.receiver.is_some()
        && (incoming
            || route.adapter.is_some()
            || (hop.adapter.is_some()
                && route
                    .args
                    .iter()
                    .any(|arg| !matches!(arg, Argument::Input(_)))));
    if (changing_receiver || outgoing && route.receiver.is_some())
        && !direct.contains_key(&route.source)
    {
        return Err(format!(
            "{}: cannot compose a resource receiver migration with changed value types. An existing service receiver requires rules.direct",
            route.source
        ));
    }
    if (incoming || outgoing || changing_receiver) && direct.contains_key(&route.source) {
        if let Some(receiver) = &hop.receiver {
            route.receiver = Some(receiver.clone());
            route.args.remove(0);
        }
        route.adapter = direct.remove(&route.source).cloned();
        route.inputs.clear();
        route.resources.clear();
        route.output = None;
        route.discard_status = false;
        route.args.retain(|a| matches!(a, Argument::Input(_)));
        route.enum_params.clear();
        route.target.clone_from(&hop.target);
        return Ok(());
    }
    if outgoing
        && (route.adapter.is_some()
            || hop
                .inputs
                .keys()
                .any(|i| !matches!(route.args.get(*i), Some(Argument::Input(_)))))
        || incoming && hop.adapter.is_some()
    {
        return Err(format!(
            "{}: cannot compose type and operation adapters through {}. Supply rules.direct for the original version and operation",
            route.source, hop.source
        ));
    }
    if route.discard_status && hop.output.is_some() {
        return Err(format!(
            "{}: changed status requires rules.direct",
            route.source
        ));
    }
    for (index, input) in &hop.resources {
        if !matches!(route.args.get(*index), Some(Argument::Input(_)))
            || route.resources.insert(*index, input.clone()).is_some()
        {
            return Err(format!(
                "{}: chained resource conversions require rules.direct",
                route.source
            ));
        }
    }
    route.discard_status |= hop.discard_status;
    for (&i, next) in &hop.inputs {
        let conv = if let Some(first) = route.inputs.remove(&i) {
            first.then(next.clone())
        } else {
            next.clone()
        };
        route.inputs.insert(i, conv);
    }
    if let Some(next) = &hop.output {
        route.output = Some(if let Some(first) = route.output.take() {
            next.clone().then(first)
        } else {
            next.clone()
        });
    }
    let additions = hop
        .args
        .iter()
        .position(|a| !matches!(a, Argument::Input(_)))
        .unwrap_or(hop.args.len());
    if let Some(receiver) = &hop.receiver {
        if route.receiver.is_some()
            || route.args.first() != Some(&Argument::Input(0))
            || route.args.len() != hop.args.len() + 1
            || route.adapter.is_some()
            || (hop.adapter.is_some() && route.args[1..] != hop.args)
        {
            return Err(format!(
                "{}: cannot compose service receiver through {}. Supply rules.direct for the original version and operation",
                route.source, hop.source
            ));
        }
        route.args.remove(0);
        route.enum_params = std::mem::take(&mut route.enum_params)
            .into_iter()
            .map(|(i, name)| (i - 1, name))
            .collect();
        route.receiver = Some(receiver.clone());
        route.adapter.clone_from(&hop.adapter);
    } else if (route.adapter.is_some() || route.receiver.is_some())
        && (hop.adapter.is_some() || additions < hop.args.len())
    {
        let adapter=direct.remove(&route.source).ok_or_else(||format!(
            "{}: cannot compose through {}. Supply rules.direct for the original version and operation",route.source,hop.source
        ))?;
        route.adapter = Some(adapter.clone());
        route.args.retain(|a| matches!(a, Argument::Input(_)));
        route.enum_params.clear();
    } else {
        route.args.extend_from_slice(&hop.args[additions..]);
        route.enum_params.extend(hop.enum_params.clone());
        if hop.adapter.is_some() {
            route.adapter.clone_from(&hop.adapter);
        }
    }
    route.target.clone_from(&hop.target);
    Ok(())
}

fn adjacent(
    resolve: &Resolve,
    old: &Schema,
    new: &Schema,
    layouts: [&types::Layout; 2],
    rules: &Rules,
    issues: &mut BTreeSet<String>,
) -> Result<Vec<Route>, String> {
    for path in &rules.removed {
        let operation = old.operations.get(path).is_some_and(|old| {
            new.operations
                .get(path)
                .is_none_or(|new| old.change(new).is_some())
        });
        let import = path.contains("/world:plugin/import/")
            && old.declarations.contains_key(path)
            && !new.declarations.contains_key(path);
        if !(operation || import)
            || rules.renames.contains_key(path)
            || rules.adapters.contains_key(path)
        {
            issues.insert(format!(
                "{path}: expected a removed or changed operation or a removed world import without an adapter"
            ));
        }
    }
    for (path, binding) in &old.declarations {
        if rules.removed.contains(path) {
            continue;
        }
        if (binding == "package" || path.contains("/world:") && !path.contains("/type:"))
            && new.declarations.get(path) != Some(binding)
            && !(path.contains("/import/")
                && !new.declarations.contains_key(path)
                && (rules.services.iter().any(|(key, service)| {
                    service.legacy_marker.is_some() && old.declarations.get(key) == Some(binding)
                }) || binding.split_once(' ').is_some_and(|(owner, _)| {
                    !new.declarations.contains_key(owner)
                        && old.operations.keys().any(|key| {
                            key.rsplit_once('/')
                                .is_some_and(|(module, _)| module == owner)
                        })
                })))
        {
            issues.insert(format!(
                "{path} requires an explicit world or package adapter"
            ));
        }
    }
    for owner in &rules.retired_stubs {
        if !old
            .operations
            .keys()
            .any(|p| p.rsplit_once('/').is_some_and(|(m, _)| m == owner))
        {
            issues.insert(format!("{owner}: unknown retired stub interface"));
        }
    }
    for key in rules.callback_context.keys() {
        if !key.contains("/world:plugin/export/")
            || !old.operations.get(key).is_some_and(|sig| sig.callback)
        {
            issues.insert(format!("{key}: expected a plugin world callback"));
        }
    }
    let services = services::expand(resolve, new, rules, issues)?;
    for key in rules
        .renames
        .keys()
        .chain(rules.adapters.keys())
        .chain(rules.discard_status.keys())
        .chain(rules.callback_context.keys())
        .chain(rules.semantics.keys())
    {
        if !old.operations.contains_key(key) {
            issues.insert(format!("unknown migration source {key}"));
        }
    }
    for (from, to) in &rules.type_renames {
        if from == to {
            issues.insert(format!("{from}: redundant type rename"));
        }
        if !old.declarations.contains_key(from) {
            issues.insert(format!("unknown type rename source {from}"));
        }
        if !new.declarations.contains_key(to) {
            issues.insert(format!("unknown type rename target {to}"));
        }
    }
    let mut conversions = types::Planner {
        layouts,
        old,
        new,
        rules,
        used: BTreeSet::new(),
        used_type_renames: BTreeSet::new(),
        defaults: BTreeSet::new(),
        adapters: BTreeSet::new(),
    };
    let mut adjusted = resources::parameters(old, new, rules, &services, issues);
    let mut defaults = BTreeSet::new();
    let mut routes = Vec::new();
    for (path, sig) in &old.operations {
        if services.getters.contains(path) || rules.removed.contains(path) {
            continue;
        }
        let service = services.methods.get(path);
        let target = rules
            .renames
            .get(path)
            .or_else(|| rules.discard_status.get(path))
            .or_else(|| service.map(|m| &m.target))
            .unwrap_or(path);
        if rules.renames.get(path) == Some(path) {
            issues.insert(format!("{path}: redundant rename"));
        }
        let adjustment = adjusted.remove(path);
        if adjustment.is_some() && (sig.callback || rules.adapters.contains_key(path)) {
            issues.insert(format!(
                "{path}: parameter rules conflict with a callback or manual adapter"
            ));
        }
        let (sig, resources) = match adjustment.as_ref() {
            Some((changed, inputs)) => (changed, inputs.clone()),
            None => (sig, BTreeMap::new()),
        };
        let mut route = Route {
            layout: layouts[0].clone(),
            resources,
            source: path.clone(),
            target: target.clone(),
            args: (0..sig.params.len()).map(Argument::Input).collect(),
            adapter: rules.adapters.get(path).cloned(),
            source_async: sig.kind.is_async(),
            callback: sig.callback,
            retired_stub: false,
            discard_status: rules.discard_status.contains_key(path),
            callback_context: None,
            receiver: None,
            enum_params: BTreeMap::new(),
            inputs: BTreeMap::new(),
            output: None,
        };
        let current = new.operations.get(target);
        if route.discard_status {
            if sig.callback
                || rules.renames.contains_key(path)
                || route.adapter.is_some()
                || service.is_some()
                || rules.semantics.contains_key(path)
                || rules.callback_context.contains_key(path)
                || path
                    .rsplit_once('/')
                    .is_some_and(|(owner, _)| rules.retired_stubs.contains(owner))
                || sig.result.is_some()
                || !current.is_some_and(|c| {
                    c.status
                        && sig.params.len() == c.params.len()
                        && (sig.forwards_receiver_prefix(c)
                            || (sig.same_kind(c) && sig.params == c.params))
                })
            {
                issues.insert(format!("{path}: discard_status requires a void method forwarding its exact borrow and arguments to a bool or result<_, string> function without other rules"));
            } else {
                routes.push(route);
            }
            continue;
        }
        if path
            .rsplit_once('/')
            .is_some_and(|(m, _)| rules.retired_stubs.contains(m))
        {
            if sig.callback
                || sig.kind.is_async()
                || current.is_some()
                || target != path
                || route.adapter.is_some()
                || service.is_some()
                || rules.semantics.contains_key(path)
            {
                issues.insert(format!(
                    "{path}: expected a removed synchronous stub without other migrations"
                ));
            }
            route.retired_stub = true;
            routes.push(route);
            continue;
        }
        if let Some(param) = rules.callback_context.get(path) {
            if rules.renames.contains_key(path)
                || route.adapter.is_some()
                || rules.semantics.contains_key(path)
            {
                issues.insert(format!("{path}: conflicting callback migration"));
            } else {
                match current
                    .ok_or_else(|| "missing callback".to_string())
                    .and_then(|next| callbacks::validate(resolve, path, param, sig, next, rules))
                {
                    Ok(context) => {
                        route.callback_context = Some(context);
                        routes.push(route);
                    }
                    Err(e) => {
                        issues.insert(format!("{path}: {e}"));
                    }
                }
            }
            continue;
        }
        if sig.callback
            && (target != path
                || route.adapter.is_some()
                || current.is_none_or(|c| sig.change(c).is_some()))
        {
            issues.insert(format!(
                "{path}: callback signature changes are unsupported"
            ));
            continue;
        }
        if let Some(adapter) = &route.adapter
            && syn::parse_str::<syn::Ident>(adapter).is_err()
        {
            issues.insert(format!("{path}: invalid adapter reference {adapter}"));
        }
        if let Some(method) = service {
            let checked = method.check(
                path,
                current,
                rules,
                adjustment.as_ref().map_or(&method.signature, |(s, _)| s),
            );
            if rules.renames.contains_key(path) && current.is_none() {
                issues.insert(format!("{path}: missing explicit target {target}"));
            }
            if let Err(reason) = checked {
                issues.insert(reason);
                continue;
            }
            route.args.remove(0);
            route.receiver = Some(method.receiver.clone());
        } else if route.adapter.is_some() {
            if rules.renames.contains_key(path) {
                match current {
                    Some(c) if sig.method_to_function(c) => route.args.push(Argument::Target),
                    Some(c) if sig.same_kind(c) => {}
                    _ => {
                        issues.insert(format!(
                            "{path}: missing or incompatible adapter target {target}"
                        ));
                    }
                }
            }
        } else if let Some(reason) = rules.semantics.get(path) {
            issues.insert(format!("{path} requires an adapter: {reason}"));
        } else if let Some(c) = current {
            if let Some(reason) = sig.change(c) {
                let moved = sig.moves_receiver(c);
                if moved
                    && !(rules.renames.contains_key(path)
                        && sig.result == c.result
                        && sig.forwards_receiver_prefix(c))
                {
                    issues.insert(format!(
                        "{path} -> {target} requires an adapter to validate the borrowed receiver"
                    ));
                } else if !moved
                    && (sig.callback
                        || c.params.len() < sig.params.len()
                        || sig.params.iter().zip(&c.params).any(|(a, b)| a.0 != b.0)
                        || sig.result.is_some() != c.result.is_some()
                        || !sig.same_kind(c))
                {
                    issues.insert(format!("{path} requires an adapter: {reason}"));
                } else {
                    for (i, ((name, a), (_, b))) in sig.params.iter().zip(&c.params).enumerate() {
                        if a != b {
                            match conversions.input(a, b, path) {
                                Ok(conv) => {
                                    route.inputs.insert(i, conv);
                                }
                                Err(e) => {
                                    issues
                                        .insert(format!("{path}/{name} requires an adapter: {e}"));
                                }
                            }
                        }
                    }
                    if let (Some(a), Some(b)) = (&sig.result, &c.result)
                        && a != b
                    {
                        match conversions.convert(a, b, false) {
                            Ok(conv) => route.output = Some(conv),
                            Err(e) => {
                                issues.insert(format!("{path} requires an adapter: {e}"));
                            }
                        }
                    }
                    for (name, ty) in &c.params[sig.params.len()..] {
                        let key = format!("{path}/{name}");
                        defaults.insert(key.clone());
                        let Some(value) = rules
                            .defaults
                            .get(&key)
                            .filter(|v| valid_default(new, ty, v))
                        else {
                            issues.insert(format!("{key} needs a valid explicit default"));
                            continue;
                        };
                        if new.enums.contains_key(ty) {
                            route.enum_params.insert(route.args.len(), name.clone());
                        }
                        route.args.push(Argument::Default(value.clone()));
                    }
                }
            }
        } else {
            issues.insert(format!("{path} was removed without an adapter"));
        }
        routes.push(route);
    }
    conversions.unused(issues);
    defaults.extend(conversions.defaults);
    for unused in rules.defaults.keys().filter(|key| !defaults.contains(*key)) {
        issues.insert(format!("unused migration default {unused}"));
    }
    Ok(routes)
}

#[cfg(test)]
mod tests;
