use super::{Argument, Route};
use heck::{ToSnakeCase, ToUpperCamelCase};
use proc_macro2::{Literal, TokenStream};
use quote::format_ident;
use quote::quote;
use serde_json::Value;
use std::collections::BTreeMap;

/// Rust paths supplied by the binding generator. Migration files can only
/// select existing paths, never inject Rust expressions.
#[derive(Clone, Default)]
pub struct RustBindings {
    pub operations: BTreeMap<String, syn::ExprPath>,
    pub adapters: BTreeMap<String, syn::Path>,
    pub(crate) signatures: BTreeMap<String, syn::Signature>,
    /// Indexed by target operation, parameter name and WIT enum case.
    pub cases: BTreeMap<(String, String, String), syn::Path>,
}

pub(super) fn literal(value: &Value) -> Result<TokenStream, String> {
    Ok(match value {
        Value::Null => quote!(None),
        Value::String(s) => quote!(::std::string::String::from(#s)),
        Value::Bool(b) => quote!(#b),
        Value::Number(n) => {
            let n = if let Some(u) = n.as_u64() {
                Literal::u64_unsuffixed(u)
            } else {
                Literal::i64_unsuffixed(n.as_i64().ok_or("expected integer default")?)
            };
            quote!(#n)
        }
        _ => return Err("unsupported default".into()),
    })
}

impl RustBindings {
    pub(crate) fn resolve(
        &self,
        package: &wit_parser::Resolve,
        routes: &[Route],
    ) -> Result<Self, String> {
        let mut bindings = self.clone();
        for route in routes {
            let target = route.args.last() == Some(&Argument::Target);
            if !target && route.enum_params.is_empty() {
                continue;
            }
            let (owner, name) = route
                .target
                .rsplit_once('/')
                .ok_or("missing operation owner")?;
            let function = super::services::interface_fn(package, owner, name)?;
            if target {
                let module = format_ident!("{}", owner.rsplit('/').next().unwrap().to_snake_case());
                let method = format_ident!("{}", function.item_name().to_snake_case());
                let path = if function.kind.is_async() {
                    syn::parse_quote!(<wasmtime::component::HasSelf<PluginHostState> as crate::pumpkin::plugin::#module::HostWithStore<PluginHostState>>::#method)
                } else {
                    syn::parse_quote!(<PluginHostState as crate::pumpkin::plugin::#module::Host>::#method)
                };
                bindings.operations.insert(route.target.clone(), path);
            }
            for (&index, param) in &route.enum_params {
                let Some(Argument::Default(Value::String(case))) = route.args.get(index) else {
                    return Err(format!("{}: invalid default for {param}", route.source));
                };
                let ty = function
                    .params
                    .get(index)
                    .ok_or_else(|| format!("{}: missing {param}", route.target))?
                    .ty;
                let wit_parser::Type::Id(id) = ty else {
                    return Err(format!("{}: expected enum {param}", route.target));
                };
                let id = super::services::canonical(package, id);
                if !matches!(&package.types[id].kind, wit_parser::TypeDefKind::Enum(e) if e.cases.iter().any(|c| c.name == *case))
                {
                    return Err(format!(
                        "{}: invalid enum default {param}.{case}",
                        route.target
                    ));
                }
                let ty = super::legacy::wire_type(package, wit_parser::Type::Id(id))?;
                let variant = format_ident!("{}", case.to_upper_camel_case());
                bindings.cases.insert(
                    (route.target.clone(), param.clone(), case.clone()),
                    syn::parse_quote!(#ty::#variant),
                );
            }
        }
        Ok(bindings)
    }

    fn operation(&self, target: &str) -> Result<&syn::ExprPath, String> {
        self.operations
            .get(target)
            .ok_or_else(|| format!("missing Rust binding for {target}"))
    }

    pub(super) fn adapter(&self, source: &str, name: &str) -> Result<&syn::Path, String> {
        self.adapters
            .get(name)
            .ok_or_else(|| format!("{source}: missing adapter {name}"))
    }

    pub(crate) fn check_adapter(
        &self,
        source: &str,
        name: &str,
        arity: usize,
        asynchronous: bool,
    ) -> Result<&syn::Path, String> {
        let path = self.adapter(source, name)?;
        if let Some(sig) = self.signatures.get(name)
            && (sig.inputs.len() != arity || sig.asyncness.is_some() != asynchronous)
        {
            let kind = if asynchronous { "async" } else { "sync" };
            return Err(format!(
                "{source}: expected {kind} adapter {name} with {arity} arguments"
            ));
        }
        Ok(path)
    }

    fn enum_case(&self, route: &Route, name: &str, value: &str) -> Result<&syn::Path, String> {
        let key = (route.target.clone(), name.to_owned(), value.to_owned());
        self.cases
            .get(&key)
            .ok_or_else(|| format!("{}: missing enum mapping for {name}.{value}", route.target))
    }

    pub(crate) fn check_migration(&self, route: &Route) -> Result<(), String> {
        for conversion in route.inputs.values().chain(&route.output) {
            conversion.validate(self)?;
        }
        if let Some(name) = &route.adapter {
            self.check_adapter(
                &route.source,
                name,
                route.args.len() + 1,
                route.source_async,
            )?;
            if route.args.last() == Some(&Argument::Target) {
                self.operation(&route.target)?;
            }
        }
        for (&index, name) in &route.enum_params {
            let Some(Argument::Default(Value::String(value))) = route.args.get(index) else {
                return Err(format!("{}: invalid enum default for {name}", route.source));
            };
            self.enum_case(route, name, value)?;
        }
        Ok(())
    }

    /// Generate a call with each original argument consumed once. The caller
    /// owns the surrounding async context and host resource handling.
    pub fn call(&self, route: &Route, inputs: &[TokenStream]) -> Result<TokenStream, String> {
        if !route.resources.is_empty()
            || !route.inputs.is_empty()
            || route.output.is_some()
            || route.discard_status
        {
            return Err("type adapters require historical wire bindings".into());
        }
        if route.receiver.is_some() {
            return Err("resource migration requires a validated host receiver".into());
        }
        let callable: &dyn quote::ToTokens = match &route.adapter {
            Some(name) => self.adapter(&route.source, name)?,
            None => self.operation(&route.target)?,
        };
        let args = self.arguments(route, inputs)?;
        Ok(quote!(#callable(#(#args),*)))
    }

    pub(super) fn arguments(
        &self,
        route: &Route,
        inputs: &[TokenStream],
    ) -> Result<Vec<TokenStream>, String> {
        let mut args = Vec::with_capacity(route.args.len());
        let offset = usize::from(route.receiver.is_some());
        let mut consumed = offset;
        for (index, argument) in route.args.iter().enumerate() {
            let expr = match argument {
                Argument::Target if route.adapter.is_some() => {
                    let target = self.operation(&route.target)?;
                    quote!(#target)
                }
                Argument::Input(i) if *i == consumed && *i - offset < inputs.len() => {
                    consumed += 1;
                    inputs[*i - offset].clone()
                }
                Argument::Default(Value::String(value))
                    if route.enum_params.contains_key(&index) =>
                {
                    let case = self.enum_case(route, &route.enum_params[&index], value)?;
                    quote!(#case)
                }
                Argument::Default(value) => literal(value)?,
                _ => return Err(format!("{}: invalid argument {index}", route.source)),
            };
            args.push(expr);
        }
        if consumed != inputs.len() + offset {
            return Err(format!("{}: unused input arguments", route.source));
        }
        Ok(args)
    }
}

/// Emit only assignments approved by `merge_fields`. The caller supplies
/// the concrete Rust fields and already converted, typed values.
pub fn assignments(
    fields: &[String],
    target: &syn::Ident,
    bindings: &BTreeMap<String, (syn::Ident, TokenStream)>,
) -> Result<TokenStream, String> {
    let mut result = TokenStream::new();
    for name in fields {
        let (field, value) = bindings
            .get(name)
            .ok_or_else(|| format!("missing writeback binding for {name}"))?;
        result.extend(quote!(#target.#field = #value;));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compat::{Rules, plan};
    use std::{fs, process::Command};
    use wit_parser::Resolve;

    #[test]
    fn direct_calls_compile_and_preserve_unrelated_abilities()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut old = Resolve::default();
        old.push_str(
            "before.wit",
            "package fixture:api@0.2.0; interface player {
            teleport: func(x: s32); set-flying: func(bits: u8, flying: bool);
        }",
        )?;
        let mut new = Resolve::default();
        new.push_str(
            "after.wit",
            "package fixture:api@0.3.0; interface player {
            enum cause { plugin, game } travel: func(x: s32, reason: cause);
        }",
        )?;
        let rules = Rules {
            renames: BTreeMap::from([(
                "fixture:api/player/teleport".into(),
                "fixture:api/player/travel".into(),
            )]),
            defaults: BTreeMap::from([(
                "fixture:api/player/teleport/reason".into(),
                Value::from("plugin"),
            )]),
            adapters: BTreeMap::from([(
                "fixture:api/player/set-flying".into(),
                "legacy_flight".into(),
            )]),
            ..Rules::default()
        };
        let routes = plan(&[&old, &new], &[rules])?;
        let [flight, travel] = routes.as_slice() else {
            return Err("expected both routes".into());
        };
        let mut bindings = RustBindings::default();
        bindings
            .operations
            .insert(travel.target.clone(), syn::parse_quote!(travel));
        RustBindings::default()
            .resolve(&new, &routes)?
            .check_migration(travel)?;
        let inputs = [quote!(&mut flags), quote!(true)];
        assert!(bindings.call(flight, &inputs).is_err());
        assert!(bindings.check_migration(travel).is_err());
        assert!(bindings.call(travel, &[quote!(7)]).is_err());
        bindings
            .adapters
            .insert("legacy_flight".into(), syn::parse_quote!(set_flying));
        bindings.cases.insert(
            (travel.target.clone(), "reason".into(), "plugin".into()),
            syn::parse_quote!(Cause::Plugin),
        );
        bindings.check_migration(travel)?;
        let flight_call = bindings.call(flight, &inputs)?;
        let travel_call = bindings.call(travel, &[quote!(7)])?;
        let source = quote! {
            enum Cause { Plugin }
            fn travel(x:i32, cause:Cause) { assert_eq!(x,7); assert!(matches!(cause,Cause::Plugin)); }
            fn set_flying(flags:&mut u8, flying:bool) { *flags=(*flags & !2) | ((flying as u8)<<1); }
            fn main() {
                let mut flags=5;
                #flight_call;
                assert_eq!(flags,7);
                #travel_call;
            }
        };
        compile_and_run(source)
    }

    #[test]
    fn moving_a_method_keeps_the_legacy_capability() -> Result<(), Box<dyn std::error::Error>> {
        let declaration = "is-enabled: func(name: string) -> bool;";
        let mut old = Resolve::default();
        old.push_str(
            "old.wit",
            &format!(
                "package fixture:api@0.2.0; interface packs {{
                resource manager {{ {declaration} }}
            }}"
            ),
        )?;
        let mut new = Resolve::default();
        new.push_str(
            "new.wit",
            &format!("package fixture:api@0.3.0; interface packs {{ {declaration} }}"),
        )?;
        let method = "fixture:api/packs/[method]manager.is-enabled";
        let function = "fixture:api/packs/is-enabled";
        let mut rules = Rules::default();
        rules.renames.insert(method.into(), function.into());
        let versions = [&old, &new];
        let error = plan(&versions, std::slice::from_ref(&rules)).unwrap_err();
        assert!(error.contains(method) && error.contains("borrowed receiver"));
        rules
            .adapters
            .insert(method.into(), "legacy_enabled".into());
        // An explicit adapter still needs the receiver's resource binding.
        let error = plan(&versions, std::slice::from_ref(&rules)).unwrap_err();
        assert!(error.contains(method) && error.contains("type:manager"));
        let mut retained = Resolve::default();
        retained.push_str(
            "new.wit",
            &format!(
                "package fixture:api@0.3.0; interface packs {{ resource manager; {declaration} }}"
            ),
        )?;
        let routes = plan(&[&old, &retained], &[rules])?;
        let route = routes
            .iter()
            .find(|r| r.source == method)
            .ok_or("missing route")?;
        let resolved = RustBindings::default().resolve(&retained, &routes)?;
        resolved.operation(function)?;
        let mut bindings = RustBindings::default();
        assert!(
            bindings
                .check_migration(route)
                .unwrap_err()
                .contains("missing adapter legacy_enabled")
        );
        bindings
            .adapters
            .insert("legacy_enabled".into(), syn::parse_quote!(validate));
        assert!(
            bindings
                .check_migration(route)
                .unwrap_err()
                .contains(function)
        );
        bindings
            .operations
            .insert(function.into(), syn::parse_quote!(is_enabled));
        bindings.check_migration(route)?;
        let call = bindings.call(route, &[quote!(&manager), quote!(name)])?;
        compile_and_run(quote! {
            struct Manager { allowed: bool }
            fn is_enabled(name: String) -> bool {
                assert_eq!(name, "active");
                true
            }
            fn validate(manager: &Manager, name: String, lookup: fn(String) -> bool) -> Result<bool, ()> {
                if !manager.allowed { return Err(()); }
                Ok(lookup(name))
            }
            fn main() {
                let mut manager = Manager { allowed: false };
                let name = String::from("denied");
                assert_eq!(#call, Err(()));
                manager.allowed = true;
                let name = String::from("active");
                assert_eq!(#call, Ok(true));
                drop(manager);
            }
        })
    }

    #[test]
    fn nested_fields_follow_adjacent_rules_in_both_directions()
    -> Result<(), Box<dyn std::error::Error>> {
        let fixture = |minor, fields: &str| {
            let mut r = Resolve::default();
            r.push_str(
                "fixture.wit",
                &format!(
                    "package fixture:api@0.{minor}.0;
                interface probe {{
                    record entry {{ {fields} }}
                    variant message {{ empty, payload(tuple<entry, u32>) }}
                    record envelope {{ batch: list<option<result<message, entry>>> }}
                    submit: func(data: envelope) -> envelope;
                }}"
                ),
            )?;
            Ok::<_, Box<dyn std::error::Error>>(r)
        };
        let old = fixture(2, "id: u32, obsolete: bool")?;
        let mid = fixture(3, "stamp: u8, key: u32")?;
        let new = fixture(4, "number: u64, stamp: u8")?;
        let mut rules: Vec<Rules> = serde_json::from_value(serde_json::json!([
            {"creates":["fixture:api/probe/submit"],
             "type_adapters":{"fixture:api/probe/type:entry":{"fields":{
                 "id":{"rename":"key"}, "obsolete":{"remove":true}
             }}},
             "defaults":{"fixture:api/probe/type:entry/stamp":7,"fixture:api/probe/type:entry/obsolete":false}},
            {"type_adapters":{"fixture:api/probe/type:entry":{"fields":{
                 "key":{"rename":"number","to_current":"up","to_legacy":"down"}
             }}}}
        ]))?;
        let versions = [&old, &mid, &new];
        let routes = plan(&versions, &rules)?;
        let mut bindings = RustBindings::default();
        bindings.adapters.insert("up".into(), syn::parse_quote!(up));
        bindings
            .adapters
            .insert("down".into(), syn::parse_quote!(down));
        let input = routes[0].inputs[&0].emit(quote!(original), &bindings)?;
        let output = routes[0]
            .output
            .as_ref()
            .ok_or("missing output")?
            .emit(quote!(changed), &bindings)?;
        compile_and_run(quote! {
            macro_rules! types {
                ($name:ident,$($field:ident:$ty:ty),*)=>{
                    pub mod $name{
                        pub struct Entry{ $(pub $field:$ty,)* }
                        pub enum Message{Empty,Payload((Entry,u32))}
                        pub struct Envelope{pub batch:Vec<Option<Result<Message,Entry>>>}
                    }
                }
            }
            mod runtime{
                types!(v0_2_probe,id:u32,obsolete:bool);
                types!(v0_3_probe,stamp:u8,key:u32);
            }
            mod pumpkin{pub mod plugin{types!(probe,number:u64,stamp:u8);}}
            fn up(id:u32)->u64{u64::from(id)+10}
            fn down(n:u64)->u32{(n-10) as u32}
            fn main(){
                use runtime::v0_2_probe as old;
                use pumpkin::plugin::probe as new;
                let entry=||old::Entry{id:42,obsolete:true};
                let original=old::Envelope{batch:vec![None,Some(Ok(old::Message::Payload((entry(),9)))),Some(Err(entry()))]};
                let changed:new::Envelope=#input;
                assert!(matches!(changed.batch.as_slice(),[None,Some(Ok(new::Message::Payload((new::Entry{number:52,stamp:7},9)))),Some(Err(new::Entry{number:52,stamp:7}))]));
                let result:old::Envelope=#output;
                assert!(matches!(result.batch.as_slice(),[None,Some(Ok(old::Message::Payload((old::Entry{id:42,obsolete:false},9)))),Some(Err(old::Entry{id:42,obsolete:false}))]));
            }
        })?;
        rules[1].direct.insert(
            "0.2".into(),
            BTreeMap::from([("fixture:api/probe/submit".into(), "manual".into())]),
        );
        let direct = plan(&versions, &rules)?;
        assert_eq!(direct[0].adapter.as_deref(), Some("manual"));
        assert!(direct[0].inputs.is_empty() && direct[0].output.is_none());
        Ok(())
    }

    #[test]
    fn rejected_receiver_releases_only_owned_result_and_tuple_members()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::compat::{legacy, services, types};

        let mut old = Resolve::default();
        old.push_str(
            "old.wit",
            "package fixture:api@0.2.0; interface probe {
            resource text;
            record batch {
                items: list<result<tuple<text, borrow<text>, option<text>>, text>>,
                success: result<text>,
                failure: result<_, text>,
            }
            resource actor { submit: func(input: batch); }
        }",
        )?;
        let method = services::interface_fn(&old, "fixture:api/probe", "[method]actor.submit")?;
        let cleanup = legacy::discard(
            &old,
            method.params[1].ty,
            quote!(input),
            &types::Layout::default(),
            &mut types::Definitions::new(),
        )?;
        compile_and_run(quote! {
            struct Handle(u32);
            struct State(Vec<u32>);
            impl State {
                fn discard(&mut self, handle: Handle) { self.0.push(handle.0); }
            }
            struct Batch {
                items: Vec<Result<(Handle, Handle, Option<Handle>), Handle>>,
                success: Result<Handle, ()>,
                failure: Result<(), Handle>,
            }
            fn main() {
                let mut state = State(Vec::new());
                let input = Batch {
                    items: vec![Ok((Handle(1), Handle(99), Some(Handle(2)))), Err(Handle(3))],
                    success: Ok(Handle(4)),
                    failure: Err(Handle(5)),
                };
                #cleanup
                assert_eq!(state.0, vec![1, 2, 3, 4, 5]);
            }
        })
    }

    fn compile_and_run(source: TokenStream) -> Result<(), Box<dyn std::error::Error>> {
        let scratch = tempfile::tempdir()?;
        let file = scratch.path().join("calls.rs");
        let binary = scratch
            .path()
            .join(format!("calls{}", std::env::consts::EXE_SUFFIX));
        fs::write(&file, source.to_string())?;
        let output = Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
            .arg(&file)
            .arg("-o")
            .arg(&binary)
            .output()?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(Command::new(binary).status()?.success());
        Ok(())
    }
}
