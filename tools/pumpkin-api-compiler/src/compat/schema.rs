use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use wit_parser::{
    Function, FunctionKind, Handle, InterfaceId, Resolve, Type, TypeDefKind as Kind, TypeId,
    TypeOwner, WorldItem,
};

#[derive(Clone)]
pub(super) struct Signature {
    pub kind: FunctionKind,
    pub(super) resource: Option<String>,
    external_id: Option<String>,
    pub params: Vec<(String, String)>,
    pub result: Option<String>,
    pub callback: bool,
    pub status: bool,
}

impl Signature {
    pub fn method_to_function(&self, new: &Self) -> bool {
        !self.callback
            && !new.callback
            && matches!(
                self.kind,
                FunctionKind::Method(_) | FunctionKind::AsyncMethod(_)
            )
            && matches!(
                new.kind,
                FunctionKind::Freestanding | FunctionKind::AsyncFreestanding
            )
    }

    pub fn moves_receiver(&self, new: &Self) -> bool {
        self.method_to_function(new)
            || new.method_to_function(self)
            || (!self.callback
                && !new.callback
                && matches!(
                    self.kind,
                    FunctionKind::Method(_) | FunctionKind::AsyncMethod(_)
                )
                && matches!(
                    new.kind,
                    FunctionKind::Static(_) | FunctionKind::AsyncStatic(_)
                ))
    }

    /// The method's implicit borrow becomes the first named parameter. Only
    /// its label may change. The canonical type includes ownership and owner.
    /// Additional trailing parameters require explicit defaults from the planner.
    pub fn forwards_receiver_prefix(&self, new: &Self) -> bool {
        self.moves_receiver(new)
            && self.kind.is_async() == new.kind.is_async()
            && self.external_id == new.external_id
            && matches!((self.params.split_first(), new.params.split_first()),
                (Some(((_, receiver), args)), Some(((_, first), rest))) if receiver == first && rest.starts_with(args))
    }

    pub fn same_kind(&self, new: &Self) -> bool {
        self.callback == new.callback
            && std::mem::discriminant(&self.kind) == std::mem::discriminant(&new.kind)
            && self.resource == new.resource
            && self.external_id == new.external_id
    }

    pub fn change(&self, new: &Self) -> Option<&'static str> {
        if !self.same_kind(new) {
            Some("operation kind, direction, resource or external identity changed")
        } else if self.result != new.result {
            Some("result type or nested definition changed")
        } else if self.params != new.params {
            Some("parameter names, order, types or nested definitions changed")
        } else {
            None
        }
    }
}

#[derive(Default)]
pub(super) struct Schema {
    pub operations: BTreeMap<String, Signature>,
    pub declarations: BTreeMap<String, String>,
    pub records: BTreeMap<String, Vec<(String, String)>>,
    pub resources: HashMap<String, (String, bool)>,
    pub handles: std::collections::HashSet<String>,
    pub shapes: HashMap<String, super::types::Shape>,
    pub enums: HashMap<String, Vec<String>>,
}

// Intern each node once. Inlining definitions recursively would expand shared
// packet types once per path and per method, even for unchanged packages.
struct Graph<'a> {
    resolve: &'a Resolve,
    types: HashMap<TypeId, String>,
    interfaces: HashMap<InterfaceId, String>,
    schema: Schema,
    moves: &'a BTreeMap<String, String>,
}

impl Graph<'_> {
    fn ty(&mut self, ty: Type) -> Result<String, String> {
        let Type::Id(id) = ty else {
            return Ok(format!("{ty:?}"));
        };
        if let Some(key) = self.types.get(&id) {
            return Ok(key.clone());
        }
        let def = &self.resolve.types[id];
        if let Kind::Type(Type::Id(inner)) = def.kind
            && (def.name == self.resolve.types[inner].name
                || def.owner != self.resolve.types[inner].owner)
        {
            return self.ty(Type::Id(inner));
        }
        let owner = match def.owner {
            TypeOwner::Interface(id) => self
                .interfaces
                .get(&id)
                .ok_or("unbound WIT type owner")?
                .clone(),
            TypeOwner::World(id) => format!("world:{}", self.resolve.worlds[id].name),
            TypeOwner::None => String::new(),
        };
        let owner = if let Some(name) = &def.name {
            self.moves
                .get(&format!("{owner}/type:{name}"))
                .cloned()
                .unwrap_or(owner)
        } else {
            owner
        };
        let mut parts = vec![
            owner,
            def.name.clone().unwrap_or_default(),
            format!("{:?}", def.external_id),
            def.kind.as_str().to_owned(),
        ];
        let mut handle = None;
        match &def.kind {
            Kind::Unknown => return Err("unresolved WIT type".into()),
            Kind::Resource => {}
            Kind::Handle(kind) => {
                let (Handle::Own(resource) | Handle::Borrow(resource)) = kind;
                let identity = self.ty(Type::Id(*resource))?;
                handle = Some((identity.clone(), matches!(kind, Handle::Own(_))));
                parts.push(identity);
            }
            Kind::Record(record) => {
                for field in &record.fields {
                    parts.extend([field.name.clone(), self.ty(field.ty)?]);
                }
            }
            Kind::Enum(e) => parts.extend(e.cases.iter().map(|case| case.name.clone())),
            Kind::Flags(f) => parts.extend(f.flags.iter().map(|flag| flag.name.clone())),
            Kind::Tuple(t) => {
                for ty in &t.types {
                    parts.push(self.ty(*ty)?);
                }
            }
            Kind::Variant(v) => {
                for case in &v.cases {
                    parts.extend([case.name.clone(), self.optional(case.ty)?]);
                }
            }
            Kind::List(t) | Kind::Option(t) | Kind::Type(t) => parts.push(self.ty(*t)?),
            Kind::Map(k, v) => parts.extend([self.ty(*k)?, self.ty(*v)?]),
            Kind::FixedLengthList(t, n) => parts.extend([self.ty(*t)?, n.to_string()]),
            Kind::Future(t) | Kind::Stream(t) => parts.push(self.optional(*t)?),
            Kind::Result(r) => parts.extend([self.optional(r.ok)?, self.optional(r.err)?]),
        }
        let key = hex::encode(Sha256::digest(
            serde_json::to_vec(&parts).map_err(|e| e.to_string())?,
        ));
        if let Some(handle) = handle {
            self.schema.resources.insert(key.clone(), handle);
        }
        if let Kind::Enum(e) = &def.kind {
            self.schema.enums.insert(
                key.clone(),
                e.cases.iter().map(|case| case.name.clone()).collect(),
            );
        }
        if matches!(def.kind, Kind::Handle(_) | Kind::Resource)
            || parts[4..]
                .iter()
                .any(|part| self.schema.handles.contains(part))
        {
            self.schema.handles.insert(key.clone());
        }
        use super::types::Shape;
        if def.external_id.is_none() {
            let path = || format!("{}/type:{}", parts[0], parts[1]);
            let shape = match &def.kind {
                Kind::Enum(_) => Some(Shape::Enum(path())),
                Kind::Record(_) => Some(Shape::Record(path())),
                Kind::Variant(_) => Some(Shape::Variant(
                    path(),
                    parts[4..]
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|p| (p[0].clone(), p[1].clone()))
                        .collect(),
                )),
                Kind::Tuple(_) => Some(Shape::Tuple(parts[4..].to_vec())),
                Kind::Result(_) => Some(Shape::Result(parts[4].clone(), parts[5].clone())),
                Kind::List(_) => Some(Shape::List(
                    def.name.as_ref().map(|_| path()),
                    parts[4].clone(),
                )),
                Kind::Option(_) => Some(Shape::Option(
                    def.name.as_ref().map(|_| path()),
                    parts[4].clone(),
                )),
                Kind::Type(_) => Some(Shape::Alias(path(), parts[4].clone())),
                _ => None,
            };
            if let Some(shape) = shape {
                self.schema.shapes.insert(key.clone(), shape);
            }
        }
        self.types.insert(id, key.clone());
        Ok(key)
    }

    fn optional(&mut self, ty: Option<Type>) -> Result<String, String> {
        Ok(ty.map(|t| self.ty(t)).transpose()?.unwrap_or_default())
    }

    fn function(&mut self, path: String, f: &Function, callback: bool) -> Result<(), String> {
        let sig = Signature {
            kind: f.kind.clone(),
            resource: f
                .kind
                .resource()
                .map(|id| self.ty(Type::Id(id)))
                .transpose()?,
            params: f
                .params
                .iter()
                .map(|p| Ok((p.name.clone(), self.ty(p.ty)?)))
                .collect::<Result<_, String>>()?,
            status: match f.result {
                Some(Type::Bool) => true,
                Some(Type::Id(id)) => matches!(&self.resolve.types[id].kind,
                    Kind::Result(r) if r.ok.is_none() && r.err == Some(Type::String)),
                _ => false,
            },
            result: f.result.map(|ty| self.ty(ty)).transpose()?,
            external_id: f.external_id.clone(),
            callback,
        };
        if self.schema.operations.insert(path.clone(), sig).is_some() {
            return Err(format!("ambiguous operation {path}"));
        }
        Ok(())
    }
}

pub(super) fn schema(resolve: &Resolve) -> Result<Schema, String> {
    relocated(resolve, &BTreeMap::new())
}

pub(super) fn relocated(
    resolve: &Resolve,
    moves: &BTreeMap<String, String>,
) -> Result<Schema, String> {
    let mut graph = Graph {
        moves,
        resolve,
        types: HashMap::new(),
        interfaces: HashMap::new(),
        schema: Schema::default(),
    };
    let mut worlds = Vec::new();
    for (_, package) in resolve.packages.iter() {
        let pkg = format!("{}:{}", package.name.namespace, package.name.name);
        if graph
            .schema
            .declarations
            .insert(pkg.clone(), "package".into())
            .is_some()
        {
            return Err(format!("multiple versions of {pkg} in one contract"));
        }
        for (name, id) in &package.interfaces {
            graph.interfaces.insert(*id, format!("{pkg}/{name}"));
        }
        for (name, id) in &package.worlds {
            worlds.push((format!("{pkg}/world:{name}"), &resolve.worlds[*id]));
        }
    }
    let mut directions = HashMap::new();
    for (prefix, world) in &worlds {
        graph
            .schema
            .declarations
            .insert(prefix.clone(), "world".into());
        for (direction, items) in [("import", &world.imports), ("export", &world.exports)] {
            for (key, item) in items {
                if let WorldItem::Interface {
                    id, external_id, ..
                } = item
                {
                    let name = resolve.name_world_key(key);
                    let path = format!(
                        "{prefix}/{direction}/{}",
                        name.split('@').next().unwrap_or_default()
                    );
                    let interface = graph.interfaces.entry(*id).or_insert_with(|| path.clone());
                    graph
                        .schema
                        .declarations
                        .insert(path, format!("{interface} {external_id:?}"));
                    if let Some(previous) = directions.insert(*id, direction)
                        && previous != direction
                    {
                        return Err(format!("ambiguous import/export direction for {interface}"));
                    }
                }
            }
        }
    }
    for (prefix, world) in worlds {
        for (direction, items) in [("import", &world.imports), ("export", &world.exports)] {
            for (key, item) in items {
                let path = format!("{prefix}/{direction}/{}", resolve.name_world_key(key));
                match item {
                    WorldItem::Function(f) => graph.function(path, f, direction == "export")?,
                    WorldItem::Type { id, .. } => {
                        let key = graph.ty(Type::Id(*id))?;
                        graph.schema.declarations.insert(path, key);
                    }
                    WorldItem::Interface { .. } => {}
                }
            }
        }
    }
    for (id, interface) in resolve.interfaces.iter() {
        let Some(path) = graph.interfaces.get(&id).cloned() else {
            return Err("unbound WIT interface".into());
        };
        graph
            .schema
            .declarations
            .entry(path.clone())
            .or_insert("interface".into());
        for (name, ty) in &interface.types {
            let key = graph.ty(Type::Id(*ty))?;
            let key_path = format!("{path}/type:{name}");
            if let Kind::Record(record) = &resolve.types[*ty].kind {
                let fields = record
                    .fields
                    .iter()
                    .map(|f| Ok((f.name.clone(), graph.ty(f.ty)?)))
                    .collect::<Result<_, String>>()?;
                graph.schema.records.insert(key_path.clone(), fields);
            }
            graph.schema.declarations.insert(key_path, key);
        }
        for (name, func) in &interface.functions {
            graph.function(
                format!("{path}/{name}"),
                func,
                directions.get(&id) == Some(&"export"),
            )?;
        }
    }
    Ok(graph.schema)
}
