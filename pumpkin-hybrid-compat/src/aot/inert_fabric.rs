use super::bytecode::{code_body, read_entry};
use crate::Result;
use cafebabe::constant_pool::{LiteralConstant, Loadable};
use cafebabe::{
    ClassAccessFlags, ClassFile, MethodAccessFlags, MethodInfo, ParseOptions, bytecode::Opcode,
};
use serde_json::Value;
use std::io::{Read, Seek};
use zip::ZipArchive;

const INITIALIZER: &str = "net/fabricmc/api/ModInitializer";
const EMPTY_SIGNATURE: &str = "()V";

pub(crate) fn verify_resource_wrapper(
    jar: &mut ZipArchive<impl Read + Seek>,
    path: &str,
) -> Result<bool> {
    // Modrinth's multi-loader datapack packaging adds a Forge discovery class.
    let Some(package) = path
        .strip_prefix("com/modrinth/")
        .and_then(|path| path.strip_suffix("/ModrinthWrapper.class"))
    else {
        return Ok(false);
    };
    if package.is_empty()
        || !package
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    {
        return Ok(false);
    }
    let bytes = read_entry(jar, path, 16 * 1024)?;
    let class = cafebabe::parse_class_with_options(&bytes, &ParseOptions::default())
        .map_err(|error| format!("{path}: {error}"))?;
    Ok(path.strip_suffix(".class") == Some(&*class.this_class)
        && class.minor_version == 0
        && (52..=69).contains(&class.major_version)
        && class.super_class.as_deref() == Some("java/lang/Object")
        && class.access_flags.contains(ClassAccessFlags::PUBLIC)
        && !class
            .access_flags
            .intersects(ClassAccessFlags::INTERFACE | ClassAccessFlags::ABSTRACT)
        && class.interfaces.is_empty()
        && class.fields.is_empty()
        && class.methods.len() == 1
        && matches!(
            method(&class, "<init>", false).and_then(is_empty_constructor),
            Ok(true)
        ))
}

/// Entrypoints that Fabric Loader never runs on a dedicated server: client initializers,
/// data generators (only run by `runDatagen`) and the plugins of client mods, which only those
/// mods ask for: ModMenu screens, JEI, EMI and REI recipe viewers, mezz_config screens, AppleSkin and dynamic lights.
pub(crate) fn server_ignores(key: &str) -> bool {
    matches!(
        key,
        "client"
            | "modmenu"
            | "fabric-datagen"
            | "jei_mod_plugin"
            | "mezz_config_gui_plugin"
            | "emi"
            | "rei_client"
            | "appleskin"
            | "dynamiclights"
    )
}

pub(crate) fn verify(jar: &mut ZipArchive<impl Read + Seek>, metadata: &Value) -> Result<bool> {
    let has_initializer = verify_initializers(jar, metadata)?;
    verify_empty_mixins(jar, metadata)?;
    Ok(has_initializer)
}

/// A JAR whose code is mixins into Minecraft's classes and `main` initializers, as Alternate
/// Current's and Custom World Height's, or initializers alone: the general frontend compiles the handlers and the
/// initializers, and the host runs them at its hooks and at startup. `false` for a JAR with no such mixin; an error names an injection point the
/// host has no hook for.
pub fn verify_code_mod(path: &std::path::Path) -> Result<bool> {
    let injections = super::general::server_injections(path, None)?;
    if injections.is_empty() && fabric_initializers(path)?.is_empty() {
        return Ok(false);
    }
    let missing = super::general::unhooked(&injections);
    if !missing.is_empty() {
        return Err(format!("sin gancho del servidor para {}", missing.join(", ")).into());
    }
    let mut archive = ZipArchive::new(crate::jar_reader::JarReader::open(path)?)?;
    let metadata: Value = crate::jar_reader::read_fabric_metadata(&mut archive)?;
    if metadata
        .get("languageAdapters")
        .is_some_and(|value| !value.as_object().is_some_and(serde_json::Map::is_empty))
    {
        return Err("fabric.mod.json: languageAdapters requiere ejecutar Java".into());
    }
    // Nested JARs compile in the code group with the mod; only libraries are taken.
    nested_libraries(&mut archive, &metadata, 0)?;
    if metadata["environment"] == "client" {
        return Err("fabric.mod.json: el mod es exclusivo del cliente".into());
    }
    verify_access_widener(&mut archive, &metadata)?;
    code_initializers(&metadata)?;
    Ok(true)
}

/// Checks that the JARs nested in a mod (Fabric's `jars`) are libraries: no initializers the
/// server runs and no mixins, at any depth. Their language adapters run only for the
/// entrypoints that name them, which `code_initializers` refuses.
pub fn nested_libraries(
    archive: &mut ZipArchive<impl Read + Seek>,
    metadata: &Value,
    depth: usize,
) -> Result<()> {
    const MAX_DEPTH: usize = 8;
    const MAX_SIZE: u64 = 64 * 1024 * 1024;
    for nested in metadata["jars"].as_array().into_iter().flatten() {
        let file = nested["file"]
            .as_str()
            .ok_or("fabric.mod.json: jars sin file")?;
        if depth >= MAX_DEPTH {
            return Err(format!("{file}: JAR anidado demasiado profundo").into());
        }
        let entry = archive
            .by_name(file)
            .map_err(|error| format!("{file}: {error}"))?;
        if entry.size() > MAX_SIZE {
            return Err(format!("{file}: JAR anidado de más de 64 MiB").into());
        }
        let mut bytes = Vec::new();
        entry.take(MAX_SIZE + 1).read_to_end(&mut bytes)?;
        let mut child = ZipArchive::new(std::io::Cursor::new(bytes))?;
        let child_metadata: Value = crate::jar_reader::read_fabric_metadata(&mut child)
            .map_err(|error| format!("{file}: {error}"))?;
        let initializers = child_metadata["entrypoints"]
            .as_object()
            .is_some_and(|points| points.keys().any(|key| !server_ignores(key)));
        // MixinExtras' own mixin only hooks its init into Mixin, which the compiler replaces.
        let mixins = child_metadata["id"] != "mixinextras"
            && !child_metadata["mixins"]
                .as_array()
                .is_none_or(Vec::is_empty);
        if initializers || mixins {
            return Err(format!(
                "{file}: un JAR anidado con inicializadores o mixins es un mod, fuera del contrato"
            )
            .into());
        }
        nested_libraries(&mut child, &child_metadata, depth + 1)
            .map_err(|error| format!("{file}!/{error}"))?;
    }
    Ok(())
}

/// The server's `main` initializers of a code mod, which the host runs compiled at startup,
/// as Fabric Loader does.
pub fn code_initializers(metadata: &Value) -> Result<Vec<String>> {
    let mut found = Vec::new();
    let mut entrypoints: Vec<_> = metadata["entrypoints"]
        .as_object()
        .into_iter()
        .flatten()
        .collect();
    entrypoints.sort_by_key(|(key, _)| *key == "server");
    for (key, value) in entrypoints {
        if server_ignores(key) {
            continue;
        }
        // A dedicated server runs `main`, then `server`.
        // shortcut: Fabric runs every mod's `main` before any `server`; this keeps them per mod,
        // which differs only when a `server` initializer reads another mod's `main` state.
        if key != "main" && key != "server" {
            return Err(format!("entrypoints: {key} fuera del contrato de inicializadores").into());
        }
        for initializer in value
            .as_array()
            .ok_or("se requiere una lista de inicializadores main")?
        {
            found.push(initializer_class(initializer)?.replace('.', "/"));
        }
    }
    Ok(found)
}

/// The class an entrypoint names. Besides Fabric's own adapter, which makes the class with its
/// constructor, the Kotlin adapter of `fabric-language-kotlin` is served natively: it takes a
/// Kotlin `object`'s `INSTANCE` and otherwise the constructor (`entry_runners` does both).
fn initializer_class(initializer: &Value) -> Result<&str> {
    let (adapter, value) = match initializer {
        Value::String(value) => ("default", value.as_str()),
        Value::Object(entry) => (
            entry.get("adapter").and_then(Value::as_str).unwrap_or("default"),
            entry
                .get("value")
                .and_then(Value::as_str)
                .ok_or("entrypoints: se requiere \"value\"")?,
        ),
        _ => return Err("entrypoints: se requiere una clase inicializadora".into()),
    };
    if adapter != "default" && adapter != "kotlin" {
        return Err(format!("entrypoints: adaptador de lenguaje \"{adapter}\" fuera del perfil").into());
    }
    // shortcut: `Class::member` entrypoints (a method or a property) are refused; serve them
    // when a mod in the corpus declares one.
    if value.contains("::") {
        return Err(format!("entrypoints: {value} nombra un miembro; se requiere una clase").into());
    }
    Ok(value)
}

/// A Fabric JAR's `main` initializers: see `code_initializers`.
pub fn fabric_initializers(path: &std::path::Path) -> Result<Vec<String>> {
    let mut archive = ZipArchive::new(crate::jar_reader::JarReader::open(path)?)?;
    let metadata: Value = crate::jar_reader::read_fabric_metadata(&mut archive)?;
    code_initializers(&metadata)
}

/// Code mods in the order Fabric Loader runs their initializers here: a mod after the mods of
/// the group it `depends` on, otherwise in the given order. A dependency cycle keeps the rest
/// in the given order.
pub fn code_mod_order(jars: &[std::path::PathBuf]) -> Result<Vec<std::path::PathBuf>> {
    let mut entries = Vec::new();
    for jar in jars {
        let mut archive = ZipArchive::new(crate::jar_reader::JarReader::open(jar)?)?;
        // A version's library (Gson of the version's server) has no `fabric.mod.json`.
        let metadata: Value = if archive.by_name("fabric.mod.json").is_ok() {
            crate::jar_reader::read_fabric_metadata(&mut archive)?
        } else {
            Value::Null
        };
        let id = metadata["id"].as_str().unwrap_or_default().to_owned();
        let depends: Vec<String> = metadata["depends"]
            .as_object()
            .map(|depends| depends.keys().cloned().collect())
            .unwrap_or_default();
        entries.push((jar.clone(), id, depends));
    }
    let ids: Vec<String> = entries.iter().map(|entry| entry.1.clone()).collect();
    let mut placed: Vec<String> = Vec::new();
    let mut order = Vec::new();
    while !entries.is_empty() {
        let ready = entries
            .iter()
            .position(|(_, _, depends)| {
                depends
                    .iter()
                    .all(|id| !ids.contains(id) || placed.contains(id))
            })
            .unwrap_or(0);
        let (jar, id, _) = entries.remove(ready);
        placed.push(id);
        order.push(jar);
    }
    Ok(order)
}

/// A Fabric JAR's `id` and `version`.
pub fn fabric_identity(path: &std::path::Path) -> Result<(String, String)> {
    let mut archive = ZipArchive::new(crate::jar_reader::JarReader::open(path)?)?;
    let metadata: Value = crate::jar_reader::read_fabric_metadata(&mut archive)?;
    let field = |name: &str| metadata[name].as_str().unwrap_or_default().to_owned();
    Ok((field("id"), field("version")))
}

/// The server's initializers do nothing: whether there is one.
fn verify_initializers(jar: &mut ZipArchive<impl Read + Seek>, metadata: &Value) -> Result<bool> {
    let mut remaining = 32;
    let server_entrypoints = metadata
        .get("entrypoints")
        .map(|entrypoints| match entrypoints {
            Value::Object(entrypoints) => Value::Object(
                entrypoints
                    .iter()
                    .filter(|(key, _)| !server_ignores(key))
                    .map(|(key, value)| (key.clone(), value.clone()))
                    .collect(),
            ),
            other => other.clone(),
        });
    let has_initializer = match server_entrypoints.as_ref() {
        None => false,
        Some(Value::Object(entrypoints)) if entrypoints.is_empty() => false,
        Some(Value::Object(entrypoints)) if entrypoints.len() == 1 => {
            let main = entrypoints
                .get("main")
                .and_then(Value::as_array)
                .ok_or("se requiere una lista de inicializadores main")?;
            for initializer in main {
                let name = initializer
                    .as_str()
                    .ok_or("se requiere una clase inicializadora sin adaptador")?
                    .replace('.', "/");
                verify_method(jar, &name, "onInitialize", true, &mut remaining)?;
            }
            !main.is_empty()
        }
        _ => return Err("entrypoints fuera del contrato de inicialización vacía".into()),
    };
    Ok(has_initializer)
}

/// The JAR's access widener, if any, is well formed. Widening changes nothing the frontend or
/// the translators check: neither enforces visibility, `final` nor subclassing.
pub(crate) fn verify_access_widener(
    jar: &mut ZipArchive<impl Read + Seek>,
    metadata: &Value,
) -> Result<()> {
    for field in ["accessWidener", "classTweaker"] {
        let Some(path) = metadata.get(field) else {
            continue;
        };
        let path = path
            .as_str()
            .ok_or_else(|| format!("fabric.mod.json: {field} debe ser una ruta"))?;
        let text = String::from_utf8(read_entry(jar, path, 256 * 1024)?)
            .map_err(|_| format!("{path}: no es UTF-8"))?;
        let mut lines = text
            .lines()
            .map(|line| line.split('#').next().unwrap_or_default().trim())
            .filter(|line| !line.is_empty());
        let header: Vec<&str> = lines
            .next()
            .unwrap_or_default()
            .split_whitespace()
            .collect();
        if !matches!(
            header.as_slice(),
            ["accessWidener", "v1" | "v2", _] | ["classTweaker", "v1", _]
        ) {
            return Err(format!("{path}: cabecera de access widener no válida").into());
        }
        for line in lines {
            let tokens: Vec<&str> = line.split_whitespace().collect();
            let access = tokens
                .first()
                .map(|access| access.trim_start_matches("transitive-"));
            let valid = matches!(access, Some("accessible" | "extendable" | "mutable"))
                && matches!(
                    (tokens.get(1), tokens.len()),
                    (Some(&"class"), 3) | (Some(&"method" | &"field"), 5)
                );
            if !valid {
                return Err(format!("{path}: entrada fuera del contrato: {line}").into());
            }
        }
    }
    Ok(())
}

/// A mixin class whose only handlers are `@Inject` methods that return at once: Mixin calls
/// them and nothing changes.
fn inert_mixin(jar: &mut ZipArchive<impl Read + Seek>, class: &str) -> Result<()> {
    use cafebabe::attributes::AttributeData;
    let path = format!("{class}.class");
    let bytes = read_entry(jar, &path, 64 * 1024)?;
    let file = cafebabe::parse_class_with_options(&bytes, &ParseOptions::default())
        .map_err(|error| format!("{path}: {error}"))?;
    let fail = || format!("{class}: mixin con efectos");
    if !file.fields.is_empty() || file.super_class.as_deref() != Some("java/lang/Object") {
        return Err(fail().into());
    }
    for method in &file.methods {
        if method.name == "<init>" {
            if !matches!(is_empty_constructor(method), Ok(true)) {
                return Err(fail().into());
            }
            continue;
        }
        let injects = method
            .attributes
            .iter()
            .any(|attribute| match &attribute.data {
                AttributeData::RuntimeVisibleAnnotations(annotations)
                | AttributeData::RuntimeInvisibleAnnotations(annotations) => {
                    annotations.len() == 1
                        && annotations[0].type_descriptor.to_string()
                            == "Lorg/spongepowered/asm/mixin/injection/Inject;"
                }
                _ => false,
            });
        let returns = code_body(method).is_ok_and(|body| {
            body.bytecode
                .as_ref()
                .is_some_and(|code| matches!(code.opcodes.as_slice(), [(_, Opcode::Return)]))
        });
        if !injects || !returns {
            return Err(fail().into());
        }
    }
    Ok(())
}

/// The JAR's Mixin configurations, if any, apply no mixin, or only mixins that change nothing.
/// Client configurations are never loaded on a dedicated server.
pub(crate) fn verify_empty_mixins(
    jar: &mut ZipArchive<impl Read + Seek>,
    metadata: &Value,
) -> Result<()> {
    if let Some(mixins) = metadata.get("mixins") {
        let configs = mixins.as_array().ok_or("se requiere una lista de mixins")?;
        if configs.len() > 32 {
            return Err("demasiadas configuraciones Mixin".into());
        }
        for config in configs {
            if config.as_object().is_some_and(|entry| {
                entry.len() == 2 && entry.get("environment") == Some(&Value::from("client"))
            }) {
                continue;
            }
            let name = config
                .as_str()
                .ok_or("se requiere una ruta de configuración Mixin")?;
            let data = read_entry(jar, name, 64 * 1024)?;
            let config: serde_json::Map<String, Value> =
                serde_json::from_slice(&data).map_err(|error| format!("{name}: {error}"))?;
            let package = config
                .get("package")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .replace('.', "/");
            for (key, value) in &config {
                match key.as_str() {
                    "mixins" | "server" | "client"
                        if value.as_array().is_some_and(Vec::is_empty) => {}
                    "mixins" | "server"
                        if value.as_array().is_some_and(|classes| {
                            !package.is_empty()
                                && classes.len() <= 16
                                && classes.iter().all(Value::is_string)
                        }) =>
                    {
                        for class in value.as_array().into_iter().flatten() {
                            let class = class.as_str().unwrap_or_default().replace('.', "/");
                            inert_mixin(jar, &format!("{package}/{class}"))?;
                        }
                    }
                    "client" if value.is_array() => {}
                    "required" if value.is_boolean() => {}
                    "overwrites"
                        if value.as_object().is_some_and(|options| {
                            options.iter().all(|(key, value)| {
                                key == "requireAnnotations" && value.is_boolean()
                            })
                        }) => {}
                    "minVersion" | "package" | "compatibilityLevel" | "refmap"
                        if value.is_string() => {}
                    "injectors"
                        if value.as_object().is_some_and(|options| {
                            options
                                .iter()
                                .all(|(key, value)| key == "defaultRequire" && value.is_i64())
                        }) => {}
                    _ => {
                        return Err(
                            format!("{name}: {key} fuera del contrato de Mixin vacío").into()
                        );
                    }
                }
            }
        }
    }
    Ok(())
}

fn verify_method(
    jar: &mut ZipArchive<impl Read + Seek>,
    name: &str,
    target: &str,
    initializer: bool,
    remaining: &mut u8,
) -> Result<()> {
    let context = || format!("{name}.{target}{EMPTY_SIGNATURE}");
    *remaining = remaining.checked_sub(1).ok_or_else(|| {
        format!(
            "{}: demasiadas llamadas en el inicializador Fabric",
            context()
        )
    })?;
    if name.split('/').any(|segment| {
        segment.is_empty()
            || !segment
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'$'))
    }) {
        return Err(format!("{}: nombre de clase inválido", context()).into());
    }
    let bytes = read_entry(jar, &format!("{name}.class"), 256 * 1024)
        .map_err(|error| format!("{}: {error}", context()))?;
    let class = cafebabe::parse_class_with_options(&bytes, &ParseOptions::default())
        .map_err(|error| format!("{}: {error}", context()))?;
    if &*class.this_class != name
        || class.minor_version != 0
        || !(52..=69).contains(&class.major_version)
        || class.super_class.as_deref() != Some("java/lang/Object")
        || !class.access_flags.contains(ClassAccessFlags::PUBLIC)
        || class
            .access_flags
            .intersects(ClassAccessFlags::INTERFACE | ClassAccessFlags::ABSTRACT)
        || (initializer
            && !matches!(class.interfaces.as_slice(), [interface] if &**interface == INITIALIZER))
        || (!initializer && !class.interfaces.is_empty())
    {
        return Err(format!(
            "{}: estructura o inicialización de clase fuera del perfil",
            context()
        )
        .into());
    }
    verify_static_init(jar, &class, remaining)?;
    if initializer && !is_empty_constructor(method(&class, "<init>", false)?)? {
        return Err(
            format!("{name}.<init>{EMPTY_SIGNATURE}: se requiere un constructor vacío").into(),
        );
    }
    let body = method(&class, target, !initializer)
        .and_then(instructions)
        .map_err(|error| format!("{}: {error}", context()))?;
    let Some(((last_offset, last), calls)) = body.split_last() else {
        return Err(format!("{}: se requiere return en el inicializador", context()).into());
    };
    if !matches!(last, Opcode::Return) {
        return Err(format!("{}: se requiere return en offset {last_offset}", context()).into());
    }
    for (offset, opcode) in calls {
        if let Opcode::Invokestatic(member) = opcode
            && member.name_and_type.descriptor == EMPTY_SIGNATURE
            && !member.name_and_type.name.starts_with('<')
        {
            verify_method(
                jar,
                &member.class_name,
                &member.name_and_type.name,
                false,
                remaining,
            )?;
        } else {
            return Err(format!("{}: bytecode con efectos en offset {offset}", context()).into());
        }
    }
    Ok(())
}

/// Accepts a static initializer only when nothing it does can be observed: it stores constants,
/// loggers, static fields of classes with such initializers, and the provider that the
/// MultiLoader template's `Services.load` returns, into this class's own static fields.
fn verify_static_init(
    jar: &mut ZipArchive<impl Read + Seek>,
    class: &ClassFile<'_>,
    remaining: &mut u8,
) -> Result<()> {
    let owner = &*class.this_class;
    let mut initializers = class
        .methods
        .iter()
        .filter(|method| method.name == "<clinit>");
    let Some(initializer) = initializers.next() else {
        return Ok(());
    };
    let reject = |offset: usize| -> crate::Result<()> {
        Err(
            format!("{owner}.<clinit>: inicialización estática con efectos en offset {offset}")
                .into(),
        )
    };
    if initializers.next().is_some() {
        return reject(0);
    }
    let body = instructions(initializer)?;
    let Some(((_, Opcode::Return), mut rest)) = body.split_last() else {
        return reject(0);
    };
    while let Some(((offset, _), _)) = rest.split_first() {
        let offset = *offset;
        let consumed = match rest {
            [(_, Opcode::Invokestatic(call)), ..]
                if call.class_name == "com/mojang/logging/LogUtils"
                    && call.name_and_type.name == "getLogger"
                    && call.name_and_type.descriptor == "()Lorg/slf4j/Logger;" =>
            {
                1
            }
            [
                (
                    _,
                    Opcode::Ldc(
                        Loadable::LiteralConstant(LiteralConstant::String(_))
                        | Loadable::ClassInfo(_),
                    ),
                ),
                (_, Opcode::Invokestatic(call)),
                ..,
            ] if call.name_and_type.name == "getLogger"
                && matches!(
                    (&*call.class_name, &*call.name_and_type.descriptor),
                    (
                        "org/slf4j/LoggerFactory",
                        "(Ljava/lang/String;)Lorg/slf4j/Logger;"
                            | "(Ljava/lang/Class;)Lorg/slf4j/Logger;"
                    ) | (
                        "org/apache/logging/log4j/LogManager",
                        "(Ljava/lang/String;)Lorg/apache/logging/log4j/Logger;"
                            | "(Ljava/lang/Class;)Lorg/apache/logging/log4j/Logger;"
                    )
                ) =>
            {
                2
            }
            [
                (
                    _,
                    Opcode::IconstM1
                    | Opcode::Iconst0
                    | Opcode::Iconst1
                    | Opcode::Iconst2
                    | Opcode::Iconst3
                    | Opcode::Iconst4
                    | Opcode::Iconst5
                    | Opcode::Bipush(_)
                    | Opcode::Sipush(_),
                ),
                ..,
            ] => 1,
            [
                (
                    _,
                    Opcode::Ldc(Loadable::LiteralConstant(
                        LiteralConstant::String(_) | LiteralConstant::Integer(_),
                    )),
                ),
                ..,
            ] => 1,
            [
                (_, Opcode::Ldc(Loadable::ClassInfo(service))),
                (_, Opcode::Invokestatic(call)),
                (_, Opcode::Checkcast(cast)),
                ..,
            ] if call.class_name == owner
                && call.name_and_type.descriptor == "(Ljava/lang/Class;)Ljava/lang/Object;"
                && matches!(cast, cafebabe::constant_pool::ObjectArrayType::BinaryName(name) if name == service) =>
            {
                verify_service_load(jar, class, &call.name_and_type.name)?;
                verify_service_provider(jar, service, remaining)?;
                3
            }
            [(_, Opcode::Getstatic(field)), ..] if field.class_name != owner => {
                let bytes = read_entry(jar, &format!("{}.class", field.class_name), 256 * 1024)
                    .map_err(|error| format!("{owner}.<clinit>: {error}"))?;
                let other = cafebabe::parse_class_with_options(&bytes, &ParseOptions::default())
                    .map_err(|error| format!("{}: {error}", field.class_name))?;
                *remaining = remaining
                    .checked_sub(1)
                    .ok_or_else(|| format!("{owner}.<clinit>: demasiadas clases inicializadas"))?;
                verify_static_init(jar, &other, remaining)?;
                1
            }
            _ => return reject(offset),
        };
        let Some((_, Opcode::Putstatic(target))) = rest.get(consumed) else {
            return reject(offset);
        };
        if target.class_name != owner {
            return reject(offset);
        }
        rest = &rest[consumed + 1..];
    }
    Ok(())
}

/// The `Services.load` method of the MultiLoader template: the first provider of the service,
/// or an exception when there is none, and a debug log line.
fn verify_service_load(
    jar: &mut ZipArchive<impl Read + Seek>,
    class: &ClassFile<'_>,
    name: &str,
) -> Result<()> {
    let _ = jar;
    let owner = &*class.this_class;
    let reject = || format!("{owner}.{name}: carga de servicio fuera de la plantilla MultiLoader");
    let mut candidates = class.methods.iter().filter(|method| {
        method.name == name
            && method.descriptor.to_string() == "(Ljava/lang/Class;)Ljava/lang/Object;"
    });
    let method = candidates.next().ok_or_else(reject)?;
    if candidates.next().is_some() || !method.access_flags.contains(MethodAccessFlags::STATIC) {
        return Err(reject().into());
    }
    let is = |member: &cafebabe::constant_pool::MemberRef<'_>,
              class: &str,
              name: &str,
              descriptor: &str| {
        member.class_name == class
            && member.name_and_type.name == name
            && member.name_and_type.descriptor == descriptor
    };
    let ok = matches!(instructions(method)?, [
        (_, Opcode::Aload(0)),
        (_, Opcode::Ldc(Loadable::ClassInfo(own))),
        (_, Opcode::Invokevirtual(loader)),
        (_, Opcode::Invokestatic(load)),
        (_, Opcode::Invokevirtual(first)),
        (_, Opcode::Aload(0)),
        (_, Opcode::Invokedynamic(supplier)),
        (_, Opcode::Invokevirtual(or_else)),
        (_, Opcode::Astore(1)),
        (_, Opcode::Getstatic(logger)),
        (_, Opcode::Ldc(Loadable::LiteralConstant(LiteralConstant::String(_)))),
        (_, Opcode::Aload(1)),
        (_, Opcode::Aload(0)),
        (_, Opcode::Invokeinterface(debug, 4)),
        (_, Opcode::Aload(1)),
        (_, Opcode::Areturn),
    ] if own == owner
        && is(loader, "java/lang/Class", "getClassLoader", "()Ljava/lang/ClassLoader;")
        && is(load, "java/util/ServiceLoader", "load", "(Ljava/lang/Class;Ljava/lang/ClassLoader;)Ljava/util/ServiceLoader;")
        && is(first, "java/util/ServiceLoader", "findFirst", "()Ljava/util/Optional;")
        && supplier.name_and_type.descriptor == "(Ljava/lang/Class;)Ljava/util/function/Supplier;"
        && is(or_else, "java/util/Optional", "orElseThrow", "(Ljava/util/function/Supplier;)Ljava/lang/Object;")
        && logger.name_and_type.descriptor == "Lorg/slf4j/Logger;"
        && is(debug, "org/slf4j/Logger", "debug", "(Ljava/lang/String;Ljava/lang/Object;Ljava/lang/Object;)V"));
    if ok { Ok(()) } else { Err(reject().into()) }
}

/// The single provider listed for a service, built with an empty constructor.
fn verify_service_provider(
    jar: &mut ZipArchive<impl Read + Seek>,
    service: &str,
    remaining: &mut u8,
) -> Result<()> {
    let path = format!("META-INF/services/{}", service.replace('/', "."));
    let listing = read_entry(jar, &path, 4 * 1024)?;
    let listing = std::str::from_utf8(&listing).map_err(|error| format!("{path}: {error}"))?;
    let providers: Vec<_> = listing
        .lines()
        .map(|line| line.split('#').next().unwrap_or_default().trim())
        .filter(|line| !line.is_empty())
        .collect();
    let [provider] = providers.as_slice() else {
        return Err(format!("{path}: se requiere un único proveedor").into());
    };
    let name = provider.replace('.', "/");
    let bytes = read_entry(jar, &format!("{name}.class"), 256 * 1024)?;
    let class = cafebabe::parse_class_with_options(&bytes, &ParseOptions::default())
        .map_err(|error| format!("{name}: {error}"))?;
    if class.super_class.as_deref() != Some("java/lang/Object")
        || !class.access_flags.contains(ClassAccessFlags::PUBLIC)
        || class
            .access_flags
            .intersects(ClassAccessFlags::INTERFACE | ClassAccessFlags::ABSTRACT)
        || !class
            .interfaces
            .iter()
            .any(|interface| &**interface == service)
        || !is_empty_constructor(method(&class, "<init>", false)?)?
    {
        return Err(format!("{name}: proveedor de servicio fuera del perfil").into());
    }
    verify_static_init(jar, &class, remaining)
}

fn is_empty_constructor(method: &MethodInfo<'_>) -> Result<bool> {
    Ok(matches!(
        instructions(method)?,
        [(_, Opcode::Aload(0)), (_, Opcode::Invokespecial(member)), (_, Opcode::Return)]
            if member.class_name == "java/lang/Object"
                && member.name_and_type.name == "<init>"
                && member.name_and_type.descriptor == EMPTY_SIGNATURE
    ))
}

fn method<'a, 'bytes>(
    class: &'a ClassFile<'bytes>,
    name: &str,
    is_static: bool,
) -> Result<&'a MethodInfo<'bytes>> {
    let mut matches = class
        .methods
        .iter()
        .filter(|method| method.name == name && method.descriptor.to_string() == EMPTY_SIGNATURE);
    let method = matches.next().ok_or("método sin argumentos ausente")?;
    let flags = method.access_flags;
    if matches.next().is_some()
        || !flags.contains(MethodAccessFlags::PUBLIC)
        || flags.contains(MethodAccessFlags::STATIC) != is_static
        || flags.intersects(
            MethodAccessFlags::NATIVE
                | MethodAccessFlags::ABSTRACT
                | MethodAccessFlags::SYNCHRONIZED,
        )
    {
        return Err("método fuera del perfil de inicialización vacía".into());
    }
    Ok(method)
}

fn instructions<'a, 'bytes>(
    method: &'a MethodInfo<'bytes>,
) -> Result<&'a [(usize, Opcode<'bytes>)]> {
    Ok(&code_body(method)?
        .bytecode
        .as_ref()
        .ok_or("Faltan las instrucciones del método")?
        .opcodes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};

    fn zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, bytes) in entries {
            writer
                .start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            writer.write_all(bytes).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    #[test]
    fn kotlin_entrypoints_name_their_class() {
        let metadata: Value = serde_json::from_str(
            r#"{"entrypoints":{"main":["a.B",{"adapter":"kotlin","value":"c.D"}]}}"#,
        )
        .unwrap();
        assert_eq!(code_initializers(&metadata).unwrap(), ["a/B", "c/D"]);
        for refused in [
            r#"{"entrypoints":{"main":[{"adapter":"scala","value":"c.D"}]}}"#,
            r#"{"entrypoints":{"main":[{"adapter":"kotlin","value":"c.D::init"}]}}"#,
        ] {
            assert!(code_initializers(&serde_json::from_str(refused).unwrap()).is_err());
        }
    }

    #[test]
    fn nested_jars_must_be_libraries() {
        let check = |nested: &str| {
            let inner = zip(&[("fabric.mod.json", nested.as_bytes())]);
            let outer = zip(&[("META-INF/jars/lib.jar", &inner)]);
            let metadata = serde_json::json!({"jars": [{"file": "META-INF/jars/lib.jar"}]});
            nested_libraries(
                &mut ZipArchive::new(Cursor::new(outer)).unwrap(),
                &metadata,
                0,
            )
        };
        let library = r#"{"schemaVersion":1,"id":"kotlin","version":"2","languageAdapters":{"kotlin":"a.B"},"entrypoints":{"client":["a.C"]}}"#;
        assert!(check(library).is_ok());
        let mod_inside =
            r#"{"schemaVersion":1,"id":"cfg","version":"1","entrypoints":{"main":["a.M"]}}"#;
        assert!(
            check(mod_inside)
                .unwrap_err()
                .to_string()
                .contains("es un mod")
        );
        let mixins = r#"{"schemaVersion":1,"id":"x","version":"1","mixins":["x.mixins.json"]}"#;
        assert!(check(mixins).is_err());
        let extras = r#"{"schemaVersion":1,"id":"mixinextras","version":"0.3.2","mixins":["mixinextras.init.mixins.json"]}"#;
        assert!(check(extras).is_ok());
    }

    #[test]
    fn accepts_empty_mixins_and_rejects_transformers_even_without_an_initializer() {
        let metadata = serde_json::json!({"mixins": ["fixture.mixins.json"]});
        for (config, rejection) in [
            (
                r#"{"mixins":[],"server":[],"injectors":{"defaultRequire":1}}"#,
                None,
            ),
            (r#"{"mixins":[],"server":["Startup"]}"#, Some("server")),
            (
                r#"{"mixins":[],"plugin":"fixture.Bootstrap"}"#,
                Some("plugin"),
            ),
            (
                r#"{"mixins":[],"injectors":{"injectionPoints":["fixture.Point"]}}"#,
                Some("injectors"),
            ),
        ] {
            let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
            zip.start_file(
                "fixture.mixins.json",
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
            zip.write_all(config.as_bytes()).unwrap();
            let mut archive = ZipArchive::new(zip.finish().unwrap()).unwrap();
            let result = verify(&mut archive, &metadata);
            match rejection {
                Some(field) => {
                    let error = result.unwrap_err().to_string();
                    assert!(
                        error.contains(&format!("fixture.mixins.json: {field}")),
                        "{error}"
                    );
                }
                None => assert!(!result.unwrap()),
            }
        }
    }

    #[test]
    fn ignores_entrypoints_a_dedicated_server_never_runs() {
        let mut archive = ZipArchive::new(
            zip::ZipWriter::new(Cursor::new(Vec::new()))
                .finish()
                .unwrap(),
        )
        .unwrap();
        let client_only = serde_json::json!({"entrypoints": {
            "client": ["fixture.Client"],
            "modmenu": ["fixture.Menu"],
            "fabric-datagen": ["fixture.Data"],
        }});
        assert!(!verify(&mut archive, &client_only).unwrap());
        let custom = serde_json::json!({"entrypoints": {"client": ["fixture.Client"], "cardinal": ["fixture.Components"]}});
        assert!(verify(&mut archive, &custom).is_err());
        assert!(server_ignores("modmenu") && !server_ignores("main") && !server_ignores("server"));
    }

    #[test]
    #[ignore = "set PUMPKIN_INERT_MULTILOADER_JAR to Desert Dimension Fabric 0.0.2+26.1"]
    fn accepts_the_multiloader_services_template_and_rejects_two_providers() {
        let jar = std::env::var("PUMPKIN_INERT_MULTILOADER_JAR").expect("JAR path");
        let bytes = std::fs::read(jar).unwrap();
        let mut archive = ZipArchive::new(Cursor::new(bytes.clone())).unwrap();
        let metadata: Value = serde_json::from_slice(
            &read_entry(&mut archive, "fabric.mod.json", 64 * 1024).unwrap(),
        )
        .unwrap();
        assert!(verify(&mut archive, &metadata).unwrap());

        let mut source = ZipArchive::new(Cursor::new(bytes)).unwrap();
        let mut copy = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for index in 0..source.len() {
            let mut entry = source.by_index(index).unwrap();
            let name = entry.name().to_owned();
            let mut data = Vec::new();
            std::io::Read::read_to_end(&mut entry, &mut data).unwrap();
            if name.starts_with("META-INF/services/") && !name.ends_with('/') {
                data.extend_from_slice(b"\nfixture.SecondProvider\n");
            }
            copy.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            copy.write_all(&data).unwrap();
        }
        let mut archive = ZipArchive::new(copy.finish().unwrap()).unwrap();
        let error = verify(&mut archive, &metadata).unwrap_err().to_string();
        assert!(error.contains("se requiere un único proveedor"), "{error}");
    }
}

#[cfg(test)]
mod access_widener_tests {
    use std::io::Write;

    fn jar(widener: &str) -> zip::ZipArchive<std::io::Cursor<Vec<u8>>> {
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        writer
            .start_file(
                "mod.accesswidener",
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
        writer.write_all(widener.as_bytes()).unwrap();
        zip::ZipArchive::new(writer.finish().unwrap()).unwrap()
    }

    #[test]
    fn accepts_well_formed_wideners_only() {
        let metadata = serde_json::json!({"accessWidener": "mod.accesswidener"});
        let valid = "accessWidener v2 official\n# comment\naccessible field net/minecraft/A b Z\ntransitive-extendable class net/minecraft/C\nmutable method net/minecraft/D e ()V\n";
        assert!(super::verify_access_widener(&mut jar(valid), &metadata).is_ok());
        for invalid in [
            "accessWidener v3 official\n",
            "accessWidener v2 official\nwidened class net/minecraft/C\n",
            "accessWidener v2 official\naccessible field net/minecraft/A b\n",
        ] {
            assert!(
                super::verify_access_widener(&mut jar(invalid), &metadata).is_err(),
                "{invalid}"
            );
        }
    }
}
