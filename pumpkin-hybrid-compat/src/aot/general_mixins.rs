//! Mixins woven into the classes before the frontend reads them, as Mixin would at load time.
//! The mod's configurations (`fabric.mod.json`, then each `*.mixins.json`) name the mixin
//! classes for a server. A mixin's fields and methods join its target, with references to the
//! mixin renamed to the target. Supported for now: `@Shadow`, `@Unique`, `@Overwrite`,
//! `@Inject` at `HEAD`, `RETURN` and `TAIL` with `CallbackInfo` and `CallbackInfoReturnable`,
//! and accessor interfaces with `@Accessor` and `@Invoker`. A mixin that uses anything else
//! refuses every method of its target, so nothing runs as vanilla where the mod changes it.

use cafebabe::attributes::{
    Annotation, AnnotationElementValue, AttributeData, AttributeInfo, CodeData, ExceptionTableEntry,
};
use cafebabe::bytecode::{ByteCode, Opcode};
use cafebabe::constant_pool::{LiteralConstant, Loadable, MemberRef, NameAndType, ObjectArrayType};
use cafebabe::descriptors::ClassName;
use cafebabe::descriptors::{FieldType, ReturnDescriptor};
use cafebabe::{ClassAccessFlags, ClassFile, MethodAccessFlags, MethodInfo};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap};

pub(super) const CALLBACK: &str = "org/spongepowered/asm/mixin/injection/callback/CallbackInfo";
pub(super) const RETURNABLE: &str =
    "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable";
/// Spacing of the renumbered offsets: any gap works, as jumps are recomputed from indexes.
const STEP: usize = 8;

/// The mixins whose injections the server does not run yet: their mod works without what they
/// change, which the server's log names. Any other injection without a hook refuses its JAR.
// shortcut: Cobblemon's changes to vanilla mobs, bees, brewing, riding and old saves are not made;
// take a class out as `SERVER_HOOKS` gets its points.
const WITHOUT_HOOK: [&str; 45] = [
    "com/cobblemon/mod/common/mixin/AbstractArrowMixin",
    "com/cobblemon/mod/common/mixin/BeeEntityMixin",
    "com/cobblemon/mod/common/mixin/BeehiveBlockEntityMixin",
    "com/cobblemon/mod/common/mixin/ChunkStorageMixin",
    "com/cobblemon/mod/common/mixin/CrashReportMixin",
    "com/cobblemon/mod/common/mixin/DecoratedPotPatternsMixin",
    "com/cobblemon/mod/common/mixin/EnderPearlItemMixin",
    "com/cobblemon/mod/common/mixin/EntityCreeperMixin",
    "com/cobblemon/mod/common/mixin/EntityFoxMixin",
    "com/cobblemon/mod/common/mixin/EntitySkeletonMixin",
    "com/cobblemon/mod/common/mixin/EntityStorageMixin",
    "com/cobblemon/mod/common/mixin/EntityVillagerMixin",
    "com/cobblemon/mod/common/mixin/ItemStackComponentizationFixMixin",
    "com/cobblemon/mod/common/mixin/LecternBlockMixin",
    "com/cobblemon/mod/common/mixin/LightningBoltMixin",
    "com/cobblemon/mod/common/mixin/LivingEntityMixin",
    "com/cobblemon/mod/common/mixin/MinecraftDedicatedServerMixin",
    "com/cobblemon/mod/common/mixin/NbtUtilsMixin",
    "com/cobblemon/mod/common/mixin/NoteBlockMixin",
    "com/cobblemon/mod/common/mixin/PhantomSweepAttackGoalMixin",
    "com/cobblemon/mod/common/mixin/PiglinBarterMixin",
    "com/cobblemon/mod/common/mixin/PiglinEntityMixin",
    "com/cobblemon/mod/common/mixin/PlayerAdvancementsMixin",
    "com/cobblemon/mod/common/mixin/PlayerMixin",
    "com/cobblemon/mod/common/mixin/PointedDripstoneBlockMixin",
    "com/cobblemon/mod/common/mixin/PowderSnowBlockMixin",
    "com/cobblemon/mod/common/mixin/ServerEntityMixin",
    "com/cobblemon/mod/common/mixin/ShearsDispenserBehaviorMixin",
    "com/cobblemon/mod/common/mixin/SimpleBlockFeatureMixin",
    "com/cobblemon/mod/common/mixin/StructureMixin",
    "com/cobblemon/mod/common/mixin/StructurePoolGeneratorMixin",
    "com/cobblemon/mod/common/mixin/StructureProcessorListMixin",
    "com/cobblemon/mod/common/mixin/SweetBerryBushBlockMixin",
    "com/cobblemon/mod/common/mixin/TargetingConditionsMixin",
    // Its slots read the level's recipes themselves.
    "com/cobblemon/mod/common/mixin/brewing/BrewingStandMenuMixin",
    "com/cobblemon/mod/common/mixin/entity/EntityMixin",
    "com/cobblemon/mod/common/mixin/entity/TameableEntityMixin",
    "com/cobblemon/mod/common/mixin/pokeball/ThrownEntityMixin",
    "com/cobblemon/mod/fabric/mixin/EntityMixin",
    // The engine's shift-click asks the slot.
    "com/cobblemon/mod/fabric/mixin/FabricBrewingStandMenuMixin",
    "com/cobblemon/mod/fabric/mixin/FabricSoundEngineMixin",
    "com/cobblemon/mod/fabric/mixin/ServerPlayerMixin",
    "com/cobblemon/mod/fabric/mixin/RecipeBookSettingsMixin",
    "com/cobblemon/mod/fabric/mixin/RecipeBookTypeMixin",
    "com/cobblemon/mod/fabric/mixin/ServerEntityMixin",
];

/// The mixins of which the server runs only these injections; the rest of their handlers go.
const PARTLY_HOOKED: [(&str, &[&str]); 3] = [
    // Its `canPlaceItem` says what the menu's slots do, which the engine asks for a hopper too.
    ("com/cobblemon/mod/common/mixin/brewing/BrewingStandBlockEntityMixin", &["cobblemon$doBrew", "cobblemon$isBrewable"]),
    // shortcut: riding a Pokémon keeps vanilla's statistics, dismount and saved mount.
    ("com/cobblemon/mod/common/mixin/ServerPlayerMixin", &["cobblemon$tickSpawner"]),
    // shortcut: a Pokémon with Lightning Rod attracts no lightning.
    ("com/cobblemon/mod/common/mixin/ServerLevelMixin", &[]),
];

/// Takes out of `PARTLY_HOOKED`'s classes the handlers the server has no hook for.
pub(super) fn drop_unhooked(parsed: &mut [ClassFile<'_>]) {
    for class in parsed {
        if let Some((_, kept)) = PARTLY_HOOKED.iter().find(|(name, _)| *name == &*class.this_class) {
            class.methods.retain(|method| {
                kept.contains(&&*method.name)
                    || !matches!(member(method, false), Member::Inject(_) | Member::Unsupported(_))
            });
        }
    }
}

/// Whether a mixin is one of those (`WITHOUT_HOOK`).
pub(super) fn without_hook(name: &str) -> bool {
    WITHOUT_HOOK.contains(&name)
}

/// The mixin classes a mod's configurations list for a server: `mixins`, `server` and `common`
/// of every configuration `fabric.mod.json` names, except those for the client alone, or for a
/// NeoForge mod (`neoforge`) those its `neoforge.mods.toml` names.
/// Diagnostic only (`PUMPKIN_AOT_SKIP_MIXINS`): a mod runs without the mixins that inject into
/// the server, to see what the rest of it asks of the host; its accessor and invoker interfaces,
/// which inject nothing and which its code calls, stay. Use a fresh instance: its `.aot-cache`
/// keeps what it compiled.
pub(super) fn skipping_injections(names: Vec<String>, parsed: &[ClassFile<'_>]) -> Vec<String> {
    let names: Vec<String> = names.into_iter().filter(|name| !without_hook(name)).collect();
    if std::env::var_os("PUMPKIN_AOT_SKIP_MIXINS").is_none() {
        return names;
    }
    names
        .into_iter()
        .filter(|name| {
            parsed.iter().any(|class| {
                *class.this_class == **name && class.access_flags.contains(cafebabe::ClassAccessFlags::INTERFACE)
            })
        })
        .collect()
}

pub(super) fn configured(resources: &HashMap<String, String>, fml: Option<Fml>) -> Vec<String> {
    let configs = match fml {
        Some(Fml::NeoForge) => neoforge_configs(resources),
        Some(Fml::Forge) => forge_configs(resources),
        // A plugin has no mixins.
        Some(Fml::Bukkit) => Vec::new(),
        None => fabric_configs(resources),
    };
    let mut classes = Vec::new();
    for config in &configs {
        let Some(config) = resources
            .get(config)
            .and_then(|text| serde_json::from_str::<serde_json::Value>(text).ok())
        else {
            continue;
        };
        let package = config["package"]
            .as_str()
            .unwrap_or_default()
            .replace('.', "/");
        for list in ["mixins", "server", "common"] {
            for name in config[list].as_array().into_iter().flatten() {
                if let Some(name) = name.as_str() {
                    classes.push(format!("{package}/{}", name.replace('.', "/")));
                }
            }
        }
    }
    classes
}

/// The mixin configurations of `fabric.mod.json`, but the client's.
fn fabric_configs(resources: &HashMap<String, String>) -> Vec<String> {
    let Some(metadata) = resources
        .get("fabric.mod.json")
        .and_then(|text| serde_json::from_str::<serde_json::Value>(text).ok())
    else {
        return Vec::new();
    };
    metadata["mixins"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| match entry {
            serde_json::Value::String(config) => Some(config.clone()),
            other => (other["environment"].as_str().unwrap_or("*") != "client")
                .then(|| other["config"].as_str().unwrap_or_default().to_owned()),
        })
        .collect()
}

/// The FML loader an instance runs its mods on: they come from their `@Mod` classes and buses.
/// `Bukkit`: the JARs are Bukkit, Spigot or Paper plugins, which come from the `main` class
/// of their `plugin.yml` and register their listeners with `@EventHandler`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fml {
    NeoForge,
    Forge,
    Bukkit,
}

/// Forge's mixin configurations: the `MixinConfigs` attribute of the JAR's manifest.
fn forge_configs(resources: &HashMap<String, String>) -> Vec<String> {
    let Some(manifest) = resources.get("META-INF/MANIFEST.MF") else {
        return Vec::new();
    };
    // A manifest line continues on the next one that starts with a space.
    let joined = manifest.replace("\r\n ", "").replace("\n ", "");
    joined
        .lines()
        .find_map(|line| line.strip_prefix("MixinConfigs:"))
        .map(|configs| {
            configs
                .split(',')
                .map(str::trim)
                .filter(|config| !config.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// The `[[mixins]] config` entries of `META-INF/neoforge.mods.toml`.
fn neoforge_configs(resources: &HashMap<String, String>) -> Vec<String> {
    let Some(metadata) = resources
        .get("META-INF/neoforge.mods.toml")
        .and_then(|text| text.parse::<toml::Table>().ok())
    else {
        return Vec::new();
    };
    metadata
        .get("mixins")
        .and_then(toml::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| Some(entry.get("config")?.as_str()?.to_owned()))
        .collect()
}

fn annotations<'p, 'a>(
    attributes: &'p [AttributeInfo<'a>],
) -> impl Iterator<Item = &'p Annotation<'a>> {
    attributes
        .iter()
        .flat_map(|attribute| match &attribute.data {
            AttributeData::RuntimeInvisibleAnnotations(list)
            | AttributeData::RuntimeVisibleAnnotations(list) => list.as_slice(),
            _ => &[],
        })
}

fn annotation_name(annotation: &Annotation<'_>) -> String {
    let name = annotation.type_descriptor.to_string();
    name.strip_prefix('L')
        .and_then(|rest| rest.strip_suffix(';'))
        .unwrap_or(&name)
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .to_owned()
}

fn element<'p, 'a>(
    annotation: &'p Annotation<'a>,
    name: &str,
) -> Option<&'p AnnotationElementValue<'a>> {
    annotation
        .elements
        .iter()
        .find(|element| element.name == name)
        .map(|element| &element.value)
}

fn strings(value: Option<&AnnotationElementValue<'_>>) -> Vec<String> {
    match value {
        Some(AnnotationElementValue::StringConstant(text)) => vec![text.to_string()],
        Some(AnnotationElementValue::ArrayValue(items)) => {
            items.iter().flat_map(|item| strings(Some(item))).collect()
        }
        _ => Vec::new(),
    }
}

/// `@Mixin`'s targets: class literals in `value` and names in `targets`.
fn targets(class: &ClassFile<'_>) -> Vec<String> {
    let Some(mixin) = annotations(&class.attributes).find(|a| annotation_name(a) == "Mixin") else {
        return Vec::new();
    };
    let mut found = Vec::new();
    let mut classes = |value: &AnnotationElementValue<'_>| {
        if let AnnotationElementValue::ClassLiteral { class_name } = value {
            let name = class_name
                .strip_prefix('L')
                .and_then(|n| n.strip_suffix(';'));
            found.push(name.unwrap_or(class_name).to_owned());
        }
    };
    match element(mixin, "value") {
        Some(AnnotationElementValue::ArrayValue(items)) => items.iter().for_each(&mut classes),
        Some(other) => classes(other),
        None => {}
    }
    found.extend(
        strings(element(mixin, "targets"))
            .into_iter()
            .map(|name| name.replace('.', "/")),
    );
    found
}

/// Where in a target method an injector acts.
#[derive(Clone, PartialEq, Eq)]
enum Point {
    Head,
    Return,
    Tail,
    /// A call: its owner when the target names one, name and descriptor, which match (all
    /// when `ordinal` is absent) and whether the code goes after it (`shift = AFTER`).
    Invoke {
        owner: Option<String>,
        name: String,
        descriptor: String,
        ordinal: Option<usize>,
        after: bool,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Inject {
        cancellable: bool,
    },
    Redirect,
    ModifyReturnValue,
    ModifyExpressionValue,
    ModifyArg {
        index: Option<usize>,
    },
    WrapOperation,
    /// A parameter, by local slot or by ordinal among those of the handler's type.
    ModifyVariable {
        index: Option<usize>,
        ordinal: Option<usize>,
    },
    WrapWithCondition,
    /// The whole method, behind the handler and an `Operation` that runs its body.
    WrapMethod,
}

struct Injection {
    /// The target method's name, and its descriptor when the selector gives one.
    method: String,
    descriptor: Option<String>,
    point: Point,
    action: Action,
    handler: String,
    handler_descriptor: String,
}

/// The `valueOf(String)` javac writes for each enum, `Enum.valueOf(C.class, name)`, as the
/// JDK's lookup over the constants: the frontend has no reflection for `Enum.valueOf`. The
/// loop compares names in `$VALUES` and throws what the JDK throws, a `NullPointerException`
/// for `null` and an `IllegalArgumentException` naming the constant otherwise.
/// `Class.getEnumConstants` and `Enum.getDeclaringClass` through `pumpkin/library/Enums`,
/// whose bodies compare the class with each enum of the JARs: `constants` returns that enum's
/// `values()`, and `declaring` the enum of a constant with its own body (`E$1 extends E`).
pub(super) fn enum_reflection(parsed: &mut [ClassFile<'_>]) {
    const ENUMS: &str = "pumpkin/library/Enums";
    let enums: Vec<String> = parsed
        .iter()
        .filter(|class| class.super_class.as_deref() == Some("java/lang/Enum"))
        .filter(|class| {
            let values = format!("()[L{};", class.this_class);
            class.methods.iter().any(|method| {
                method.name == "values" && method.descriptor.to_string() == values
            })
        })
        .map(|class| class.this_class.to_string())
        .collect();
    let bodies: Vec<(String, String)> = parsed
        .iter()
        .filter_map(|class| {
            let parent = class.super_class.as_deref()?;
            enums
                .iter()
                .any(|name| name == parent)
                .then(|| (class.this_class.to_string(), parent.to_owned()))
        })
        .collect();
    let mut rewritten = false;
    for class in parsed.iter_mut().filter(|class| *class.this_class != *ENUMS) {
        for method in &mut class.methods {
            let Some(code) = code_of(method) else {
                continue;
            };
            for bytecode in code.bytecode.iter_mut() {
                for (_, opcode) in &mut bytecode.opcodes {
                    let replacement = match &*opcode {
                        Opcode::Invokevirtual(call)
                            if call.class_name == "java/lang/Class"
                                && call.name_and_type.name == "getEnumConstants" =>
                        {
                            Some(("constants", "(Ljava/lang/Class;)[Ljava/lang/Object;"))
                        }
                        Opcode::Invokevirtual(call)
                            if call.name_and_type.name == "getDeclaringClass"
                                && call.name_and_type.descriptor == "()Ljava/lang/Class;"
                                && (call.class_name == "java/lang/Enum"
                                    || enums.iter().any(|name| *name == call.class_name)) =>
                        {
                            Some(("declaring", "(Ljava/lang/Enum;)Ljava/lang/Class;"))
                        }
                        _ => None,
                    };
                    if let Some((name, descriptor)) = replacement {
                        *opcode = Opcode::Invokestatic(member_ref(ENUMS, name, descriptor));
                        rewritten = true;
                    }
                }
                // An enum's constants are an `Enum[]`, or `null`: a cast to `Enum[]` or
                // `Object[]` right after cannot fail: it becomes the cast to `Object` every value
                // passes, which keeps the offsets.
                for at in 1..bytecode.opcodes.len() {
                    let constants = matches!(&bytecode.opcodes[at - 1].1, Opcode::Invokestatic(call)
                        if *call.class_name == *ENUMS && call.name_and_type.name == "constants");
                    let widening = matches!(&bytecode.opcodes[at].1,
                        Opcode::Checkcast(ObjectArrayType::ArrayType(target))
                            if target.dimensions == 1
                                && matches!(&target.field_type, cafebabe::descriptors::FieldType::Object(name)
                                    if name.to_string() == "java/lang/Enum" || name.to_string() == "java/lang/Object"));
                    if constants && widening {
                        bytecode.opcodes[at].1 = Opcode::Checkcast(ObjectArrayType::BinaryName(
                            Cow::Borrowed("java/lang/Object"),
                        ));
                    }
                }
            }
        }
    }
    if !rewritten {
        return;
    }
    let Some(target) = parsed.iter_mut().find(|class| *class.this_class == *ENUMS) else {
        return;
    };
    let class_info = |name: &str| Loadable::ClassInfo(Cow::Owned(name.to_owned()));
    // `if (argument == E.class) return <result>;` for each pair, then the default.
    let chain = |pairs: Vec<(String, Vec<Opcode<'static>>)>, otherwise: Vec<Opcode<'static>>| {
        let mut ops: Vec<Opcode<'static>> = Vec::new();
        for (class, result) in pairs {
            ops.push(Opcode::Aload(0));
            ops.push(Opcode::LdcW(class_info(&class)));
            let skip = result.len() as i32 + 2;
            ops.push(Opcode::IfAcmpne(skip * STEP as i32));
            ops.extend(result);
            ops.push(Opcode::Areturn);
        }
        ops.extend(otherwise);
        ops
    };
    let constants = chain(
        enums
            .iter()
            .map(|name| {
                (
                    name.clone(),
                    vec![Opcode::Invokestatic(member_ref(name, "values", &format!("()[L{name};")))],
                )
            })
            .collect(),
        vec![Opcode::AconstNull, Opcode::Areturn],
    );
    let mut declaring = vec![
        Opcode::Aload(0),
        Opcode::Invokevirtual(member_ref("java/lang/Object", "getClass", "()Ljava/lang/Class;")),
        Opcode::Astore(1),
    ];
    let mut tail = chain(
        bodies
            .iter()
            .map(|(body, parent)| (body.clone(), vec![Opcode::LdcW(class_info(parent))]))
            .collect(),
        vec![Opcode::Aload(1), Opcode::Areturn],
    );
    // The comparisons are on the class, kept in local 1.
    for op in &mut tail {
        if matches!(op, Opcode::Aload(0)) {
            *op = Opcode::Aload(1);
        }
    }
    declaring.extend(tail);
    for method in &mut target.methods {
        let ops = match &*method.name {
            "constants" => constants.clone(),
            "declaring" => declaring.clone(),
            _ => continue,
        };
        method.attributes = vec![code_attribute(ops, 2)];
    }
}

pub(super) fn enum_value_of(parsed: &mut [ClassFile<'_>]) {
    for class in parsed.iter_mut() {
        if class.super_class.as_deref() != Some("java/lang/Enum") {
            continue;
        }
        let name = class.this_class.to_string();
        let array = format!("[L{name};");
        let has_values = class
            .fields
            .iter()
            .any(|field| field.name == "$VALUES" && field.descriptor.to_string() == array);
        let descriptor = format!("(Ljava/lang/String;)L{name};");
        let Some(method) = class
            .methods
            .iter_mut()
            .find(|method| method.name == "valueOf" && method.descriptor.to_string() == descriptor)
        else {
            continue;
        };
        let Some(code) = code_of(method) else {
            continue;
        };
        let Some(bytecode) = code.bytecode.as_mut() else {
            continue;
        };
        let javac = matches!(
            bytecode.opcodes.iter().map(|(_, op)| op).collect::<Vec<_>>().as_slice(),
            [
                Opcode::Ldc(Loadable::ClassInfo(_)) | Opcode::LdcW(Loadable::ClassInfo(_)),
                Opcode::Aload(0),
                Opcode::Invokestatic(call),
                Opcode::Checkcast(_),
                Opcode::Areturn,
            ] if call.class_name == "java/lang/Enum" && call.name_and_type.name == "valueOf"
        );
        if !has_values || !javac {
            continue;
        }
        let text = |value: String| {
            Opcode::Ldc(Loadable::LiteralConstant(LiteralConstant::String(
                Cow::Owned(value),
            )))
        };
        let jump = |from: usize, to: usize| ((to as i32) - (from as i32)) * STEP as i32;
        let canonical = name.replace(['/', '$'], ".");
        let ops = vec![
            Opcode::Aload(0),
            Opcode::Ifnonnull(jump(1, 7)),
            Opcode::New(Cow::Borrowed("java/lang/NullPointerException")),
            Opcode::Dup,
            text("Name is null".to_owned()),
            Opcode::Invokespecial(member_ref(
                "java/lang/NullPointerException",
                "<init>",
                "(Ljava/lang/String;)V",
            )),
            Opcode::Athrow,
            Opcode::Getstatic(member_ref(&name, "$VALUES", &array)),
            Opcode::Astore(1),
            Opcode::Iconst0,
            Opcode::Istore(2),
            Opcode::Iload(2),
            Opcode::Aload(1),
            Opcode::Arraylength,
            Opcode::IfIcmpge(jump(14, 28)),
            Opcode::Aload(1),
            Opcode::Iload(2),
            Opcode::Aaload,
            Opcode::Invokevirtual(member_ref("java/lang/Enum", "name", "()Ljava/lang/String;")),
            Opcode::Aload(0),
            Opcode::Invokevirtual(member_ref(
                "java/lang/String",
                "equals",
                "(Ljava/lang/Object;)Z",
            )),
            Opcode::Ifeq(jump(21, 26)),
            Opcode::Aload(1),
            Opcode::Iload(2),
            Opcode::Aaload,
            Opcode::Areturn,
            Opcode::Iinc(2, 1),
            Opcode::Goto(jump(27, 11)),
            Opcode::New(Cow::Borrowed("java/lang/IllegalArgumentException")),
            Opcode::Dup,
            text(format!("No enum constant {canonical}.")),
            Opcode::Aload(0),
            Opcode::Invokevirtual(member_ref(
                "java/lang/String",
                "concat",
                "(Ljava/lang/String;)Ljava/lang/String;",
            )),
            Opcode::Invokespecial(member_ref(
                "java/lang/IllegalArgumentException",
                "<init>",
                "(Ljava/lang/String;)V",
            )),
            Opcode::Athrow,
        ];
        bytecode.opcodes = ops
            .into_iter()
            .enumerate()
            .map(|(index, op)| (index * STEP, op))
            .collect();
        code.max_locals = code.max_locals.max(3);
        code.max_stack = code.max_stack.max(4);
        code.exception_table.clear();
        code.attributes.clear();
    }
}

/// `Map.putAll` becomes the library model's `pumpkin/library/Maps.putAll(map, other)`, the
/// JDK's loop over the other map's entries, which the frontend's maps have no operation for.
pub(super) fn map_put_all(parsed: &mut [ClassFile<'_>]) {
    const MAPS: &str = "pumpkin/library/Maps";
    // The JARs' classes that implement `Map` (themselves or through a parent of the JARs) and
    // keep some of its default methods: a call to one runs the interface's body.
    let by_name: HashMap<String, (Option<String>, Vec<String>, BTreeSet<(String, String)>)> = parsed
        .iter()
        .map(|class| {
            (
                class.this_class.to_string(),
                (
                    class.super_class.as_deref().map(str::to_owned),
                    class.interfaces.iter().map(ToString::to_string).collect(),
                    class.methods.iter().map(|m| (m.name.to_string(), m.descriptor.to_string())).collect(),
                ),
            )
        })
        .collect();
    let keeps_default = |owner: &str, name: &str, descriptor: &str| -> bool {
        let mut current = Some(owner.to_owned());
        let mut is_map = false;
        while let Some(class) = current {
            let Some((parent, interfaces, methods)) = by_name.get(&class) else {
                break;
            };
            if methods.contains(&(name.to_owned(), descriptor.to_owned())) {
                return false;
            }
            is_map |= interfaces.iter().any(|i| i == "java/util/Map");
            current = parent.clone();
        }
        is_map
    };
    const DEFAULTS: [(&str, &str, &str); 8] = [
        ("getOrDefault", "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;", "(Ljava/util/Map;Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;"),
        ("putIfAbsent", "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;", "(Ljava/util/Map;Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;"),
        ("computeIfAbsent", "(Ljava/lang/Object;Ljava/util/function/Function;)Ljava/lang/Object;", "(Ljava/util/Map;Ljava/lang/Object;Ljava/util/function/Function;)Ljava/lang/Object;"),
        ("computeIfPresent", "(Ljava/lang/Object;Ljava/util/function/BiFunction;)Ljava/lang/Object;", "(Ljava/util/Map;Ljava/lang/Object;Ljava/util/function/BiFunction;)Ljava/lang/Object;"),
        ("compute", "(Ljava/lang/Object;Ljava/util/function/BiFunction;)Ljava/lang/Object;", "(Ljava/util/Map;Ljava/lang/Object;Ljava/util/function/BiFunction;)Ljava/lang/Object;"),
        ("merge", "(Ljava/lang/Object;Ljava/lang/Object;Ljava/util/function/BiFunction;)Ljava/lang/Object;", "(Ljava/util/Map;Ljava/lang/Object;Ljava/lang/Object;Ljava/util/function/BiFunction;)Ljava/lang/Object;"),
        ("remove", "(Ljava/lang/Object;Ljava/lang/Object;)Z", "(Ljava/util/Map;Ljava/lang/Object;Ljava/lang/Object;)Z"),
        ("replace", "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;", "(Ljava/util/Map;Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;"),
    ];
    // A call through `Map` itself finds the interface's body in the class that brings the
    // interface: `HashMap` and its like have their own.
    for class in parsed.iter_mut() {
        let name = class.this_class.to_string();
        if class.access_flags.contains(ClassAccessFlags::INTERFACE)
            || !class.interfaces.iter().any(|i| **i == *"java/util/Map")
            || class.super_class.as_deref().is_some_and(|parent| parent != "java/lang/Object" && !by_name.contains_key(parent))
        {
            continue;
        }
        for (method, descriptor, target) in &DEFAULTS[..6] {
            // An interface of the JARs may bring its own.
            let own = class.interfaces.iter().any(|i| {
                by_name.get(&**i).is_some_and(|(.., methods)| methods.contains(&((*method).to_owned(), (*descriptor).to_owned())))
            });
            if own || !keeps_default(&name, method, descriptor) {
                continue;
            }
            let Some(parsed_descriptor) = method_descriptor(descriptor) else {
                continue;
            };
            let words = parsed_descriptor.parameters.len() as u16 + 1;
            let mut ops: Vec<_> = (0..words).map(Opcode::Aload).collect();
            ops.extend([Opcode::Invokestatic(member_ref(MAPS, method, target)), Opcode::Areturn]);
            class.methods.push(MethodInfo {
                access_flags: MethodAccessFlags::PUBLIC | MethodAccessFlags::SYNTHETIC,
                name: Cow::Borrowed(method),
                descriptor: parsed_descriptor,
                attributes: vec![code_attribute(ops, words)],
            });
        }
    }
    for class in parsed.iter_mut().filter(|class| &*class.this_class != MAPS) {
        for method in &mut class.methods {
            let Some(code) = code_of(method) else {
                continue;
            };
            for bytecode in code.bytecode.iter_mut() {
                for (_, opcode) in &mut bytecode.opcodes {
                    let Opcode::Invokevirtual(call) = &*opcode else {
                        continue;
                    };
                    let Some(&(name, _, descriptor)) = DEFAULTS.iter().find(|(name, descriptor, _)| {
                        call.name_and_type.name == *name && call.name_and_type.descriptor == *descriptor
                    }) else {
                        continue;
                    };
                    if keeps_default(&call.class_name, name, &call.name_and_type.descriptor) {
                        let target = if name == "remove" { "removeEntry" } else { name };
                        *opcode = Opcode::Invokestatic(member_ref(MAPS, target, descriptor));
                    }
                }
            }
        }
    }
    let map_call = |call: &MemberRef<'_>| -> Option<(&'static str, &'static str)> {
        match (
            call.name_and_type.name.as_ref(),
            call.name_and_type.descriptor.as_ref(),
        ) {
            ("putAll", "(Ljava/util/Map;)V") => {
                Some(("putAll", "(Ljava/util/Map;Ljava/util/Map;)V"))
            }
            ("forEach", "(Ljava/util/function/BiConsumer;)V") => {
                Some(("forEach", "(Ljava/util/Map;Ljava/util/function/BiConsumer;)V"))
            }
            ("remove", "(Ljava/lang/Object;Ljava/lang/Object;)Z") => {
                Some(("removeEntry", "(Ljava/util/Map;Ljava/lang/Object;Ljava/lang/Object;)Z"))
            }
            ("replace", "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;") => {
                Some(("replace", "(Ljava/util/Map;Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;"))
            }
            _ => None,
        }
    };
    for class in parsed.iter_mut().filter(|class| &*class.this_class != MAPS) {
        for method in &mut class.methods {
            let Some(code) = code_of(method) else {
                continue;
            };
            for bytecode in code.bytecode.iter_mut() {
                for (_, opcode) in &mut bytecode.opcodes {
                    if let Opcode::Invokevirtual(call) = opcode
                        && matches!(
                            &*call.class_name,
                            "java/util/HashMap" | "java/util/concurrent/ConcurrentHashMap"
                        )
                        && call.name_and_type.name == "forEachValue"
                        && call.name_and_type.descriptor == "(JLjava/util/function/Consumer;)V"
                    {
                        *opcode = Opcode::Invokestatic(member_ref(
                            MAPS,
                            "forEachValue",
                            "(Ljava/util/Map;JLjava/util/function/Consumer;)V",
                        ));
                        continue;
                    }
                    let target = match opcode {
                        Opcode::Invokeinterface(call, _) if call.class_name == "java/util/Map" => {
                            map_call(call)
                        }
                        Opcode::Invokevirtual(call)
                            if matches!(
                                &*call.class_name,
                                "java/util/HashMap"
                                    | "java/util/LinkedHashMap"
                                    | "java/util/TreeMap"
                            ) =>
                        {
                            map_call(call)
                        }
                        _ => None,
                    };
                    if let Some((target_name, target_descriptor)) = target {
                        *opcode = Opcode::Invokestatic(member_ref(
                            MAPS,
                            target_name,
                            target_descriptor,
                        ));
                    }
                }
            }
        }
    }
}

/// `EnumSet` of an enum of the JAR is the library's `EnumSets`: `allOf(E.class)` the set of
/// `E.values()`, and `of` and `noneOf` theirs, `LinkedHashSet`s in ordinal order as an
/// `EnumSet` iterates; `EnumSet`'s calls on them are `Collection`'s (`collection_calls`).
/// Fields of type `EnumSet` become `Collection`s, which hold such sets.
pub(super) fn enum_sets(parsed: &mut [ClassFile<'_>]) {
    let enums: BTreeSet<String> = parsed
        .iter()
        .filter(|class| class.super_class.as_deref() == Some("java/lang/Enum"))
        .map(|class| class.this_class.to_string())
        .collect();
    const ENUM_SET: &str = "Ljava/util/EnumSet;";
    const COLLECTION: &str = "Ljava/util/Collection;";
    for class in parsed.iter_mut() {
        for field in &mut class.fields {
            if field.descriptor.to_string() == ENUM_SET
                && let Ok(collection) = ClassName::try_from(Cow::Borrowed("java/util/Collection"))
            {
                field.descriptor = cafebabe::descriptors::FieldDescriptor {
                    dimensions: 0,
                    field_type: FieldType::Object(collection),
                };
            }
        }
        for method in &mut class.methods {
            let Some(bytecode) = code_of(method).and_then(|code| code.bytecode.as_mut()) else {
                continue;
            };
            for (_, opcode) in &mut bytecode.opcodes {
                let retyped = match &*opcode {
                    Opcode::Getstatic(field)
                    | Opcode::Putstatic(field)
                    | Opcode::Getfield(field)
                    | Opcode::Putfield(field)
                        if field.name_and_type.descriptor == ENUM_SET =>
                    {
                        member_ref(&field.class_name, &field.name_and_type.name, COLLECTION)
                    }
                    _ => continue,
                };
                *opcode = match &*opcode {
                    Opcode::Getstatic(_) => Opcode::Getstatic(retyped),
                    Opcode::Putstatic(_) => Opcode::Putstatic(retyped),
                    Opcode::Getfield(_) => Opcode::Getfield(retyped),
                    _ => Opcode::Putfield(retyped),
                };
            }
            for index in 1..bytecode.opcodes.len() {
                let all_of = matches!(&bytecode.opcodes[index].1, Opcode::Invokestatic(call)
                    if call.class_name == "java/util/EnumSet"
                        && call.name_and_type.name == "allOf"
                        && call.name_and_type.descriptor == "(Ljava/lang/Class;)Ljava/util/EnumSet;");
                let target = match &bytecode.opcodes[index - 1].1 {
                    Opcode::Ldc(Loadable::ClassInfo(name))
                    | Opcode::LdcW(Loadable::ClassInfo(name))
                        if all_of && enums.contains(&**name) =>
                    {
                        name.to_string()
                    }
                    _ => continue,
                };
                bytecode.opcodes[index - 1].1 =
                    Opcode::Invokestatic(member_ref(&target, "values", &format!("()[L{target};")));
                bytecode.opcodes[index].1 = Opcode::Invokestatic(member_ref(
                    "pumpkin/library/EnumSets",
                    "allOf",
                    "([Ljava/lang/Object;)Ljava/util/Set;",
                ));
            }
            // `of` and `noneOf`: the library's, which return a `Set`.
            for (_, opcode) in &mut bytecode.opcodes {
                let made = match &*opcode {
                    Opcode::Invokestatic(call)
                        if call.class_name == "java/util/EnumSet"
                            && matches!(call.name_and_type.name.as_ref(), "of" | "noneOf") =>
                    {
                        member_ref(
                            "pumpkin/library/EnumSets",
                            &call.name_and_type.name,
                            &call.name_and_type.descriptor.replace(")Ljava/util/EnumSet;", ")Ljava/util/Set;"),
                        )
                    }
                    _ => continue,
                };
                *opcode = Opcode::Invokestatic(made);
            }
        }
    }
}

/// Gson's reflective binding of the JAR's classes, written at compile time: what the model's
/// `pumpkin/library/GsonBindings` does in place of reflection (see `com.google.gson.Gson`).
///
/// The bound classes are those a class literal names in a class that uses Gson, those made in
/// a method that serializes an object, those whose
/// fields carry Gson's annotations and the type arguments of the JAR's `TypeToken` subclasses;
/// then, until nothing changes, the classes of their fields (generic arguments included) and
/// their superclasses. A bound class gets `gson$fill(gson, json, object)`, which sets each
/// field the JSON object holds, and `gson$dump(gson, object, json)`, which writes them: in
/// declaration order, the class's own fields before its superclass's, as Gson's
/// `ReflectiveTypeAdapterFactory`, leaving out static, transient and synthetic fields, with
/// `@SerializedName`'s name and `@Expose`, through `Gson.readField` and `writeField`, which
/// bind each value by the field's generic type. `GsonBindings.read` makes the object with its
/// constructor without arguments, or without a constructor as Gson's `UnsafeAllocator` does
/// (a Kotlin data class), and fills it; `write` dumps an object of exactly a bound class; and
/// `constant` and `constantName` map a bound enum's constants to their JSON names. An
/// anonymous `TypeToken` subclass gets `pumpkin$type`, its type argument.
/// shortcut: an array field, a type variable, an interface of the JAR and a JDK class without a
/// `Class` object bind as `Object`; `@Expose`'s `serialize` and `deserialize` are not read.
pub(super) fn gson_bindings(parsed: &mut [ClassFile<'_>]) {
    use cafebabe::FieldAccessFlags;
    const GSON: &str = "com/google/gson/Gson";
    const BINDINGS: &str = "pumpkin/library/GsonBindings";
    const TYPE_TOKEN: &str = "com/google/gson/reflect/TypeToken";
    const JSON_OBJECT: &str = "Lcom/google/gson/JsonObject;";
    const READ_FIELD: &str = "(Lcom/google/gson/JsonObject;Ljava/lang/Class;Ljava/lang/String;Ljava/lang/String;ZZLjava/lang/reflect/Type;)Ljava/lang/Object;";
    const WRITE_FIELD: &str = "(Lcom/google/gson/JsonObject;Ljava/lang/Class;Ljava/lang/String;Ljava/lang/String;ZLjava/lang/Object;Ljava/lang/reflect/Type;)V";
    if !parsed.iter().any(|class| &*class.this_class == BINDINGS) {
        return;
    }
    let index: HashMap<String, usize> = parsed
        .iter()
        .enumerate()
        .filter(|(_, class)| !class.this_class.starts_with("pumpkin/library/") && !class.this_class.starts_with("com/google/gson/"))
        .map(|(at, class)| (class.this_class.to_string(), at))
        .collect();
    let signature = |attributes: &[AttributeInfo<'_>]| {
        attributes.iter().find_map(|attribute| match &attribute.data {
            AttributeData::Signature(text) => Some(text.to_string()),
            _ => None,
        })
    };
    let is_plain = |start: &str| -> bool {
        let mut current = start;
        let mut seen: BTreeSet<String> = BTreeSet::new();
        loop {
            let Some(&at) = index.get(current) else {
                return false;
            };
            if !seen.insert(current.to_owned()) {
                return false;
            }
            match parsed[at].super_class.as_deref() {
                None | Some("java/lang/Object" | "java/lang/Enum" | "java/lang/Record") => return true,
                Some(parent) => current = parent,
            }
        }
    };
    let is_anonymous = |name: &str| name.as_bytes().windows(2).any(|pair| pair[0] == b'$' && pair[1].is_ascii_digit());
    let mut subtypes: HashMap<String, Vec<String>> = HashMap::new();
    for (name, &at) in &index {
        let class = &parsed[at];
        if class.access_flags.contains(cafebabe::ClassAccessFlags::SYNTHETIC) || !is_plain(name) {
            continue;
        }
        if let Some(parent) = class.super_class.as_deref()
            && index.contains_key(parent)
        {
            subtypes.entry(parent.to_owned()).or_default().push(name.clone());
        }
        for iface in &class.interfaces {
            if index.contains_key(&**iface) {
                subtypes.entry(iface.to_string()).or_default().push(name.clone());
            }
        }
    }
    let mut all_class_literals: BTreeSet<String> = BTreeSet::new();
    for class in &*parsed {
        for method in &class.methods {
            let Some(ops) = method.attributes.iter().find_map(|attribute| match &attribute.data {
                AttributeData::Code(code) => code.bytecode.as_ref(),
                _ => None,
            }) else {
                continue;
            };
            for (_, opcode) in &ops.opcodes {
                if let Opcode::Ldc(Loadable::ClassInfo(literal)) | Opcode::LdcW(Loadable::ClassInfo(literal)) = opcode {
                    all_class_literals.insert(literal.to_string());
                }
            }
        }
    }
    // Roots: class literals in classes that call Gson, annotated classes, `TypeToken` arguments.
    let mut pending: Vec<String> = Vec::new();
    let mut tokens: Vec<(usize, String)> = Vec::new();
    let mut gson_literals: BTreeSet<String> = BTreeSet::new();
    for (name, &at) in &index {
        let class = &parsed[at];
        if class.super_class.as_deref() == Some(TYPE_TOKEN)
            && let Some(text) = signature(&class.attributes)
            && let Some(argument) = text
                .strip_prefix(&format!("L{TYPE_TOKEN}<"))
                .and_then(|rest| rest.strip_suffix(">;"))
        {
            pending.extend(signature_classes(argument));
            tokens.push((at, argument.to_owned()));
        }
        if class.fields.iter().any(|field| {
            annotations(&field.attributes)
                .any(|annotation| annotation.type_descriptor.to_string().contains("com/google/gson/annotations/"))
        }) {
            pending.push(name.clone());
        }
        let codes = || {
            class.methods.iter().filter_map(|method| {
                method.attributes.iter().find_map(|attribute| match &attribute.data {
                    AttributeData::Code(code) => code.bytecode.as_ref(),
                    _ => None,
                })
            })
        };
        // The whole class, since a method may pass the class it reads to a helper of its own, as
        // Cobblemon's mechanics do.
        let uses_gson = codes().flat_map(|ops| &ops.opcodes).any(|(_, opcode)| match opcode {
            Opcode::Invokevirtual(call) | Opcode::Invokeinterface(call, _) | Opcode::Invokestatic(call) => {
                call.class_name.starts_with("com/google/gson/")
            }
            _ => false,
        });
        for ops in codes() {
            // What a method makes and serializes by its own class, as Cobblemon's species for
            // Showdown: no literal names it.
            let serializes = ops.opcodes.iter().any(|(_, opcode)| {
                matches!(opcode, Opcode::Invokevirtual(call) if call.class_name == GSON
                    && call.name_and_type.name.starts_with("toJson")
                    && call.name_and_type.descriptor.starts_with("(Ljava/lang/Object;"))
            });
            if serializes {
                pending.extend(ops.opcodes.iter().filter_map(|(_, opcode)| match opcode {
                    Opcode::New(made) => Some(made.to_string()),
                    _ => None,
                }));
            }
            if uses_gson {
                for (_, opcode) in &ops.opcodes {
                    if let Opcode::Ldc(Loadable::ClassInfo(literal)) | Opcode::LdcW(Loadable::ClassInfo(literal)) = opcode {
                        pending.push(literal.to_string());
                        if !literal.starts_with('[') {
                            gson_literals.insert(literal.to_string());
                        }
                    }
                }
            }
        }
    }
    // The closure over field types, superclasses, and non-anonymous plain subtypes.
    let mut bound: BTreeSet<String> = BTreeSet::new();
    let mut visited_down: BTreeSet<String> = BTreeSet::new();
    while let Some(name) = pending.pop() {
        let Some(&at) = index.get(&name) else {
            continue;
        };
        if !is_plain(&name) || !bound.insert(name.clone()) {
            continue;
        }
        let class = &parsed[at];
        if let Some(parent) = class.super_class.as_deref() {
            pending.push(parent.to_owned());
        }
        for field in &class.fields {
            if field.access_flags.contains(FieldAccessFlags::STATIC) {
                continue;
            }
            match signature(&field.attributes) {
                Some(text) => pending.extend(signature_classes(&text)),
                None => {
                    if let FieldType::Object(object) = &field.descriptor.field_type
                        && field.descriptor.dimensions <= 1
                    {
                        pending.push(object.to_string());
                    }
                }
            }
        }
        let mut down = vec![name];
        while let Some(cur) = down.pop() {
            if !visited_down.insert(cur.clone()) {
                continue;
            }
            if let Some(subs) = subtypes.get(&cur) {
                for sub in subs {
                    if (!is_anonymous(sub) || all_class_literals.contains(sub)) && !bound.contains(sub) {
                        pending.push(sub.clone());
                    }
                    down.push(sub.clone());
                }
            }
        }
    }
    let is_enum = |name: &str| index.get(name).is_some_and(|&at| parsed[at].super_class.as_deref() == Some("java/lang/Enum"));
    let is_server_enum = |name: &str| -> bool {
        crate::aot::general_runtime::server_is_a(name, "java/lang/Enum")
            || matches!(
                name,
                "net/minecraft/world/item/DyeColor"
                    | "net/minecraft/core/Direction"
                    | "net/minecraft/world/entity/EquipmentSlot"
                    | "net/minecraft/world/Difficulty"
                    | "net/minecraft/world/entity/MobCategory"
                    | "net/minecraft/sounds/SoundSource"
                    | "net/minecraft/ChatFormatting"
                    | "net/minecraft/world/item/Rarity"
                    | "net/minecraft/world/level/ClipContext$Fluid"
                    | "net/minecraft/world/level/levelgen/Heightmap$Types"
            )
    };
    let mut server_enums: BTreeSet<String> = gson_literals
        .iter()
        .filter(|name| !index.contains_key(*name) && is_server_enum(name))
        .cloned()
        .collect();
    for name in &bound {
        let class = &parsed[index[name]];
        for field in &class.fields {
            if field.access_flags.contains(FieldAccessFlags::STATIC) {
                continue;
            }
            if let FieldType::Object(object) = &field.descriptor.field_type {
                let candidate = object.as_ref();
                if !index.contains_key(candidate) && is_server_enum(candidate) {
                    server_enums.insert(candidate.to_owned());
                }
            }
            if let Some(text) = signature(&field.attributes) {
                for candidate in signature_classes(&text) {
                    if !index.contains_key(&candidate) && is_server_enum(&candidate) {
                        server_enums.insert(candidate);
                    }
                }
            }
        }
    }
    let instantiable = |name: &str| {
        index.get(name).is_some_and(|&at| {
            !parsed[at]
                .access_flags
                .intersects(cafebabe::ClassAccessFlags::INTERFACE | cafebabe::ClassAccessFlags::ABSTRACT)
        })
    };
    let text = |value: &str| Opcode::LdcW(Loadable::LiteralConstant(LiteralConstant::String(Cow::Owned(value.to_owned()))));
    let class_info = |name: &str| Opcode::LdcW(Loadable::ClassInfo(Cow::Owned(name.to_owned())));
    let known = |name: &str| {
        jdk_class_object(name)
            || matches!(
                name,
                "com/google/gson/JsonElement"
                    | "com/google/gson/JsonObject"
                    | "com/google/gson/JsonArray"
                    | "com/google/gson/JsonPrimitive"
                    | "com/google/gson/JsonNull"
            )
            || bound.contains(name)
            || server_enums.contains(name)
            || (gson_literals.contains(name)
                && !name.starts_with("java/")
                && !name.starts_with("javax/"))
    };
    // Each bound class's fill and dump.
    let mut constants: Vec<(String, Vec<(String, String)>)> = Vec::new();
    let mut objects: Vec<(String, bool)> = Vec::new();
    let mut added: Vec<(usize, MethodInfo<'static>)> = Vec::new();
    for name in &bound {
        let at = index[name];
        let class = &parsed[at];
        if is_enum(name) {
            let constants_of: Vec<(String, String)> = class
                .fields
                .iter()
                .filter(|field| field.access_flags.contains(FieldAccessFlags::ENUM))
                .map(|field| {
                    let json = annotations(&field.attributes)
                        .find(|annotation| annotation.type_descriptor.to_string() == "Lcom/google/gson/annotations/SerializedName;")
                        .and_then(|annotation| strings(element(annotation, "value")).into_iter().next())
                        .unwrap_or_else(|| field.name.to_string());
                    (field.name.to_string(), json)
                })
                .collect();
            constants.push((name.clone(), constants_of));
            continue;
        }
        let parent = class.super_class.as_deref().filter(|parent| bound.contains(*parent) && !is_enum(parent)).map(str::to_owned);
        let mut fill = Vec::new();
        let mut dump = Vec::new();
        if let Some(parent) = &parent {
            fill.extend([
                Opcode::Aload(0),
                Opcode::Aload(1),
                Opcode::Aload(2),
                Opcode::Invokestatic(member_ref(parent, "gson$fill", &format!("(L{GSON};{JSON_OBJECT}Ljava/lang/Object;)V"))),
            ]);
        }
        for field in &class.fields {
            let skipped = FieldAccessFlags::STATIC | FieldAccessFlags::TRANSIENT | FieldAccessFlags::SYNTHETIC;
            if field.access_flags.intersects(skipped) || field.descriptor.dimensions > 1 {
                continue;
            }
            let array_element = if field.descriptor.dimensions == 1 {
                let FieldType::Object(elem) = &field.descriptor.field_type else {
                    continue;
                };
                if !known(elem) {
                    continue;
                }
                Some(elem.to_string())
            } else {
                None
            };
            let found: Vec<_> = annotations(&field.attributes).collect();
            let exposed = found
                .iter()
                .any(|annotation| annotation.type_descriptor.to_string() == "Lcom/google/gson/annotations/Expose;");
            let serialized = found
                .iter()
                .find(|annotation| annotation.type_descriptor.to_string() == "Lcom/google/gson/annotations/SerializedName;")
                .and_then(|annotation| strings(element(annotation, "value")).into_iter().next());
            let descriptor = field.descriptor.to_string();
            let generic = if let Some(elem) = &array_element {
                format!("Ljava/util/List<L{elem};>;")
            } else {
                signature(&field.attributes).unwrap_or_else(|| descriptor.clone())
            };
            let type_ops = type_constant(&generic, &known);
            let slot = member_ref(name, &field.name, &descriptor);
            let primitive = array_element.is_none() && descriptor.len() == 1;
            let (unbox, boxing) = primitive_conversion(&descriptor);
            let common = |ops: &mut Vec<Opcode<'static>>| {
                ops.push(class_info(name));
                ops.push(text(&field.name));
                ops.push(match &serialized {
                    Some(json) => text(json),
                    None => Opcode::AconstNull,
                });
                ops.push(if exposed { Opcode::Iconst1 } else { Opcode::Iconst0 });
            };
            // fill: slot 3 holds the value read.
            let mut read = vec![Opcode::Aload(0), Opcode::Aload(1)];
            common(&mut read);
            read.push(if primitive { Opcode::Iconst1 } else { Opcode::Iconst0 });
            read.extend(type_ops.iter().cloned());
            read.push(Opcode::Invokevirtual(member_ref(GSON, "readField", READ_FIELD)));
            read.push(Opcode::Astore(3));
            let store = if let Some(elem) = &array_element {
                vec![
                    Opcode::Aload(2),
                    Opcode::Checkcast(ObjectArrayType::BinaryName(Cow::Owned(name.clone()))),
                    Opcode::Aload(3),
                    Opcode::Ifnonnull((3 * STEP) as i32),
                    Opcode::AconstNull,
                    Opcode::Goto((8 * STEP) as i32),
                    Opcode::Aload(3),
                    Opcode::Invokestatic(member_ref(GSON, "listSize", "(Ljava/lang/Object;)I")),
                    Opcode::Anewarray(ObjectArrayType::BinaryName(Cow::Owned(elem.clone()))),
                    Opcode::Dup,
                    Opcode::Aload(3),
                    Opcode::Swap,
                    Opcode::Invokestatic(member_ref(
                        GSON,
                        "populateArray",
                        "(Ljava/lang/Object;[Ljava/lang/Object;)V",
                    )),
                    Opcode::Putfield(slot.clone()),
                ]
            } else {
                let mut store = vec![
                    Opcode::Aload(2),
                    Opcode::Checkcast(ObjectArrayType::BinaryName(Cow::Owned(name.clone()))),
                    Opcode::Aload(3),
                ];
                match unbox {
                    Some((box_class, method, method_descriptor)) => {
                        store.push(Opcode::Checkcast(ObjectArrayType::BinaryName(Cow::Borrowed(box_class))));
                        store.push(Opcode::Invokevirtual(member_ref(box_class, method, method_descriptor)));
                    }
                    None => {
                        if let FieldType::Object(object) = &field.descriptor.field_type {
                            store.push(Opcode::Checkcast(ObjectArrayType::BinaryName(Cow::Owned(object.to_string()))));
                        }
                    }
                }
                store.push(Opcode::Putfield(slot.clone()));
                store
            };
            read.extend([
                Opcode::Aload(3),
                Opcode::Getstatic(member_ref(GSON, "UNSET", "Ljava/lang/Object;")),
                Opcode::IfAcmpeq(((store.len() + 1) * STEP) as i32),
            ]);
            read.extend(store);
            fill.extend(read);
            // dump
            dump.extend([Opcode::Aload(0), Opcode::Aload(2)]);
            common(&mut dump);
            dump.extend([
                Opcode::Aload(1),
                Opcode::Checkcast(ObjectArrayType::BinaryName(Cow::Owned(name.clone()))),
                Opcode::Getfield(slot),
            ]);
            if let Some((box_class, method, method_descriptor)) = boxing {
                dump.push(Opcode::Invokestatic(member_ref(box_class, method, method_descriptor)));
            }
            dump.extend(type_ops);
            dump.push(Opcode::Invokevirtual(member_ref(GSON, "writeField", WRITE_FIELD)));
        }
        if let Some(parent) = &parent {
            dump.extend([
                Opcode::Aload(0),
                Opcode::Aload(1),
                Opcode::Aload(2),
                Opcode::Invokestatic(member_ref(parent, "gson$dump", &format!("(L{GSON};Ljava/lang/Object;{JSON_OBJECT})V"))),
            ]);
        }
        fill.push(Opcode::Return);
        dump.push(Opcode::Return);
        for (method, descriptor, ops) in [
            ("gson$fill", format!("(L{GSON};{JSON_OBJECT}Ljava/lang/Object;)V"), fill),
            ("gson$dump", format!("(L{GSON};Ljava/lang/Object;{JSON_OBJECT})V"), dump),
        ] {
            let Some(descriptor) = method_descriptor(&descriptor) else {
                continue;
            };
            added.push((
                at,
                MethodInfo {
                    access_flags: MethodAccessFlags::PUBLIC | MethodAccessFlags::STATIC | MethodAccessFlags::SYNTHETIC,
                    name: Cow::Borrowed(method),
                    descriptor,
                    attributes: vec![code_attribute(ops, 4)],
                },
            ));
        }
        if instantiable(name) {
            let constructor = class
                .methods
                .iter()
                .any(|method| method.name == "<init>" && method.descriptor.parameters.is_empty());
            objects.push((name.clone(), constructor));
        }
    }
    for (at, method) in added {
        parsed[at].methods.push(method);
    }
    // `pumpkin$type` of each anonymous `TypeToken`.
    for (at, argument) in tokens {
        let mut ops = type_constant(argument.as_str(), &known);
        ops.push(Opcode::Areturn);
        if let Some(descriptor) = method_descriptor("()Ljava/lang/reflect/Type;") {
            parsed[at].methods.push(MethodInfo {
                access_flags: MethodAccessFlags::PROTECTED | MethodAccessFlags::SYNTHETIC,
                name: Cow::Borrowed("pumpkin$type"),
                descriptor,
                attributes: vec![code_attribute(ops, 1)],
            });
        }
    }
    // `GsonBindings`' bodies.
    const CHUNK: usize = 64;
    const READ_DESC: &str = "(Ljava/lang/Class;Lcom/google/gson/Gson;Lcom/google/gson/JsonObject;)Ljava/lang/Object;";
    const WRITE_DESC: &str = "(Ljava/lang/Object;Lcom/google/gson/Gson;Lcom/google/gson/JsonObject;)Z";
    let build_read_chunk = |chunk: &[(String, bool)]| {
        let mut ops = Vec::new();
        for (name, constructor) in chunk {
            let mut make = vec![Opcode::New(Cow::Owned(name.clone()))];
            if *constructor {
                make.extend([Opcode::Dup, Opcode::Invokespecial(member_ref(name, "<init>", "()V"))]);
            }
            make.extend([
                Opcode::Astore(3),
                Opcode::Aload(1),
                Opcode::Aload(2),
                Opcode::Aload(3),
                Opcode::Invokestatic(member_ref(name, "gson$fill", &format!("(L{GSON};{JSON_OBJECT}Ljava/lang/Object;)V"))),
                Opcode::Aload(3),
                Opcode::Areturn,
            ]);
            ops.extend([Opcode::Aload(0), class_info(name), Opcode::IfAcmpne(((make.len() + 1) * STEP) as i32)]);
            ops.extend(make);
        }
        ops.extend([Opcode::AconstNull, Opcode::Areturn]);
        ops
    };
    let build_write_chunk = |chunk: &[(String, bool)]| {
        let mut ops = Vec::new();
        for (name, _) in chunk {
            let dump = [
                Opcode::Aload(1),
                Opcode::Aload(0),
                Opcode::Aload(2),
                Opcode::Invokestatic(member_ref(name, "gson$dump", &format!("(L{GSON};Ljava/lang/Object;{JSON_OBJECT})V"))),
                Opcode::Iconst1,
                Opcode::Ireturn,
            ];
            ops.extend([
                Opcode::Aload(0),
                Opcode::Invokevirtual(member_ref("java/lang/Object", "getClass", "()Ljava/lang/Class;")),
                class_info(name),
                Opcode::IfAcmpne(((dump.len() + 1) * STEP) as i32),
            ]);
            ops.extend(dump);
        }
        ops.extend([Opcode::Iconst0, Opcode::Ireturn]);
        ops
    };
    let mut extra_methods: Vec<MethodInfo<'static>> = Vec::new();
    let (read, read_locals) = if objects.len() > CHUNK {
        let mut dispatch = Vec::new();
        for (chunk_idx, chunk) in objects.chunks(CHUNK).enumerate() {
            let helper = format!("read${chunk_idx}");
            if let Some(descriptor) = method_descriptor(READ_DESC) {
                extra_methods.push(MethodInfo {
                    access_flags: MethodAccessFlags::PUBLIC | MethodAccessFlags::STATIC | MethodAccessFlags::SYNTHETIC,
                    name: Cow::Owned(helper.clone()),
                    descriptor,
                    attributes: vec![code_attribute(build_read_chunk(chunk), 4)],
                });
            }
            dispatch.extend([
                Opcode::Aload(0),
                Opcode::Aload(1),
                Opcode::Aload(2),
                Opcode::Invokestatic(member_ref(BINDINGS, &helper, READ_DESC)),
                Opcode::Dup,
                Opcode::Ifnull((2 * STEP) as i32),
                Opcode::Areturn,
                Opcode::Pop,
            ]);
        }
        dispatch.extend([Opcode::AconstNull, Opcode::Areturn]);
        (dispatch, 3)
    } else {
        (build_read_chunk(&objects), 4)
    };
    let write = if objects.len() > CHUNK {
        let mut dispatch = Vec::new();
        for (chunk_idx, chunk) in objects.chunks(CHUNK).enumerate() {
            let helper = format!("write${chunk_idx}");
            if let Some(descriptor) = method_descriptor(WRITE_DESC) {
                extra_methods.push(MethodInfo {
                    access_flags: MethodAccessFlags::PUBLIC | MethodAccessFlags::STATIC | MethodAccessFlags::SYNTHETIC,
                    name: Cow::Owned(helper.clone()),
                    descriptor,
                    attributes: vec![code_attribute(build_write_chunk(chunk), 3)],
                });
            }
            dispatch.extend([
                Opcode::Aload(0),
                Opcode::Aload(1),
                Opcode::Aload(2),
                Opcode::Invokestatic(member_ref(BINDINGS, &helper, WRITE_DESC)),
                Opcode::Ifeq((3 * STEP) as i32),
                Opcode::Iconst1,
                Opcode::Ireturn,
            ]);
        }
        dispatch.extend([Opcode::Iconst0, Opcode::Ireturn]);
        dispatch
    } else {
        build_write_chunk(&objects)
    };
    let mut constant = Vec::new();
    let mut constant_name = Vec::new();
    let mut is_enum_ops = Vec::new();
    let mut constant_ignore_case = Vec::new();
    for (name, values) in &constants {
        let mut by_name = Vec::new();
        let mut by_name_ignore_case = Vec::new();
        for (field, json) in values {
            let descriptor = format!("L{name};");
            by_name.extend([
                text(json),
                Opcode::Aload(1),
                Opcode::Invokevirtual(member_ref("java/lang/String", "equals", "(Ljava/lang/Object;)Z")),
                Opcode::Ifeq((3 * STEP) as i32),
                Opcode::Getstatic(member_ref(name, field, &descriptor)),
                Opcode::Areturn,
            ]);
            constant_name.extend([
                Opcode::Aload(0),
                Opcode::Getstatic(member_ref(name, field, &descriptor)),
                Opcode::IfAcmpne((3 * STEP) as i32),
                text(json),
                Opcode::Areturn,
            ]);
            by_name_ignore_case.extend([
                text(json),
                Opcode::Aload(1),
                Opcode::Invokevirtual(member_ref("java/lang/String", "equalsIgnoreCase", "(Ljava/lang/String;)Z")),
                Opcode::Ifeq((3 * STEP) as i32),
                Opcode::Getstatic(member_ref(name, field, &descriptor)),
                Opcode::Areturn,
            ]);
            if field != json {
                by_name_ignore_case.extend([
                    text(field),
                    Opcode::Aload(1),
                    Opcode::Invokevirtual(member_ref("java/lang/String", "equalsIgnoreCase", "(Ljava/lang/String;)Z")),
                    Opcode::Ifeq((3 * STEP) as i32),
                    Opcode::Getstatic(member_ref(name, field, &descriptor)),
                    Opcode::Areturn,
                ]);
            }
        }
        by_name.extend([Opcode::AconstNull, Opcode::Areturn]);
        constant.extend([Opcode::Aload(0), class_info(name), Opcode::IfAcmpne(((by_name.len() + 1) * STEP) as i32)]);
        constant.extend(by_name);
        by_name_ignore_case.extend([Opcode::AconstNull, Opcode::Areturn]);
        constant_ignore_case.extend([
            Opcode::Aload(0),
            class_info(name),
            Opcode::IfAcmpne(((by_name_ignore_case.len() + 1) * STEP) as i32),
        ]);
        constant_ignore_case.extend(by_name_ignore_case);
        is_enum_ops.extend([
            Opcode::Aload(0),
            class_info(name),
            Opcode::IfAcmpne((3 * STEP) as i32),
            Opcode::Iconst1,
            Opcode::Ireturn,
        ]);
    }
    for name in &server_enums {
        let by_name = [
            Opcode::Aload(1),
            Opcode::Invokestatic(member_ref(name, "valueOf", &format!("(Ljava/lang/String;)L{name};"))),
            Opcode::Areturn,
        ];
        constant.extend([
            Opcode::Aload(0),
            class_info(name),
            Opcode::IfAcmpne(((by_name.len() + 1) * STEP) as i32),
        ]);
        constant.extend(by_name);
        let by_name_ignore_case = [
            Opcode::Aload(1),
            Opcode::Invokevirtual(member_ref("java/lang/String", "toUpperCase", "()Ljava/lang/String;")),
            Opcode::Invokestatic(member_ref(name, "valueOf", &format!("(Ljava/lang/String;)L{name};"))),
            Opcode::Areturn,
        ];
        constant_ignore_case.extend([
            Opcode::Aload(0),
            class_info(name),
            Opcode::IfAcmpne(((by_name_ignore_case.len() + 1) * STEP) as i32),
        ]);
        constant_ignore_case.extend(by_name_ignore_case);
        is_enum_ops.extend([
            Opcode::Aload(0),
            class_info(name),
            Opcode::IfAcmpne((3 * STEP) as i32),
            Opcode::Iconst1,
            Opcode::Ireturn,
        ]);
    }
    constant.extend([Opcode::AconstNull, Opcode::Areturn]);
    constant_name.extend([Opcode::AconstNull, Opcode::Areturn]);
    is_enum_ops.extend([Opcode::Iconst0, Opcode::Ireturn]);
    constant_ignore_case.extend([Opcode::AconstNull, Opcode::Areturn]);
    let bodies = [
        ("read", read, read_locals),
        ("write", write, 3),
        ("constant", constant, 2),
        ("constantName", constant_name, 1),
        ("isEnum", is_enum_ops, 1),
        ("constantIgnoreCase", constant_ignore_case, 2),
    ];
    if let Some(class) = parsed.iter_mut().find(|class| &*class.this_class == BINDINGS) {
        for (method, ops, locals) in bodies {
            if let Some(found) = class.methods.iter_mut().find(|found| found.name == method) {
                found.attributes = vec![code_attribute(ops, locals)];
            }
        }
        class.methods.extend(extra_methods);
    }
}

/// The JDK classes whose `Class` object the frontend gives a generic type in a Gson binding:
/// what `Gson.deserialize` tells apart (see `objects::JDK_CLASS_OBJECTS`).
fn jdk_class_object(name: &str) -> bool {
    super::objects::JDK_CLASS_OBJECTS.contains(&name)
}

/// The classes a generic signature names (`Ljava/util/List<Lfoo/Bar;>;` names both).
fn signature_classes(signature: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = signature;
    while let Some(start) = rest.find('L') {
        let tail = &rest[start + 1..];
        let end = tail.find([';', '<']).unwrap_or(tail.len());
        found.push(tail[..end].to_owned());
        rest = &tail[end..];
    }
    found
}

/// The bytecode that pushes a field's `java.lang.reflect.Type` from its generic signature or
/// descriptor: a primitive's `TYPE`, a class literal, or `GsonType.of(raw, arguments)`.
/// A type variable, an array, or a class `known` does not hold is `Object`.
fn type_constant(signature: &str, known: &dyn Fn(&str) -> bool) -> Vec<Opcode<'static>> {
    let mut at = 0;
    let mut ops = Vec::new();
    type_ops(signature.as_bytes(), &mut at, known, &mut ops);
    ops
}

fn type_ops(text: &[u8], at: &mut usize, known: &dyn Fn(&str) -> bool, ops: &mut Vec<Opcode<'static>>) {
    let object = || Opcode::LdcW(Loadable::ClassInfo(Cow::Borrowed("java/lang/Object")));
    let Some(&first) = text.get(*at) else {
        ops.push(object());
        return;
    };
    *at += 1;
    let boxed = match first {
        b'Z' => Some("java/lang/Boolean"),
        b'B' => Some("java/lang/Byte"),
        b'C' => Some("java/lang/Character"),
        b'S' => Some("java/lang/Short"),
        b'I' => Some("java/lang/Integer"),
        b'J' => Some("java/lang/Long"),
        b'F' => Some("java/lang/Float"),
        b'D' => Some("java/lang/Double"),
        _ => None,
    };
    if let Some(boxed) = boxed {
        ops.push(Opcode::Getstatic(member_ref(boxed, "TYPE", "Ljava/lang/Class;")));
        return;
    }
    match first {
        // A wildcard's bound is the type; an unbounded one is `Object`.
        b'+' | b'-' => type_ops(text, at, known, ops),
        b'*' => ops.push(object()),
        b'[' => {
            let mut skipped = Vec::new();
            type_ops(text, at, &|_| false, &mut skipped);
            ops.push(object());
        }
        b'T' => {
            while *at < text.len() && text[*at] != b';' {
                *at += 1;
            }
            *at += 1;
            ops.push(object());
        }
        b'L' => {
            let start = *at;
            while *at < text.len() && text[*at] != b';' && text[*at] != b'<' {
                *at += 1;
            }
            let name = String::from_utf8_lossy(&text[start..*at]).into_owned();
            let raw = if known(&name) {
                Opcode::LdcW(Loadable::ClassInfo(Cow::Owned(name)))
            } else {
                object()
            };
            if text.get(*at) == Some(&b'<') {
                *at += 1;
                let mut arguments = Vec::new();
                while *at < text.len() && text[*at] != b'>' {
                    let mut argument = Vec::new();
                    type_ops(text, at, known, &mut argument);
                    arguments.push(argument);
                }
                *at += 1;
                // An inner class of a generic class: `Lfoo/Outer<…>.Inner;` is the inner one.
                while text.get(*at) == Some(&b'.') {
                    while *at < text.len() && text[*at] != b';' {
                        *at += 1;
                    }
                    arguments.clear();
                }
                ops.push(raw);
                ops.extend([
                    Opcode::Bipush(arguments.len() as i8),
                    Opcode::Anewarray(ObjectArrayType::BinaryName(Cow::Borrowed("java/lang/reflect/Type"))),
                ]);
                for (index, argument) in arguments.into_iter().enumerate() {
                    ops.extend([Opcode::Dup, Opcode::Bipush(index as i8)]);
                    ops.extend(argument);
                    ops.push(Opcode::Aastore);
                }
                ops.push(Opcode::Invokestatic(member_ref(
                    "pumpkin/library/GsonType",
                    "of",
                    "(Ljava/lang/reflect/Type;[Ljava/lang/reflect/Type;)Ljava/lang/reflect/Type;",
                )));
            } else {
                ops.push(raw);
            }
            *at += 1;
        }
        _ => ops.push(object()),
    }
}

/// A primitive field's unboxing from the value `readField` gives and its boxing for
/// `writeField`; none for a reference field.
fn primitive_conversion(
    descriptor: &str,
) -> (Option<(&'static str, &'static str, &'static str)>, Option<(&'static str, &'static str, &'static str)>) {
    match descriptor {
        "Z" => (Some(("java/lang/Boolean", "booleanValue", "()Z")), Some(("java/lang/Boolean", "valueOf", "(Z)Ljava/lang/Boolean;"))),
        "C" => (Some(("java/lang/Character", "charValue", "()C")), Some(("java/lang/Character", "valueOf", "(C)Ljava/lang/Character;"))),
        "B" => (Some(("java/lang/Number", "byteValue", "()B")), Some(("java/lang/Byte", "valueOf", "(B)Ljava/lang/Byte;"))),
        "S" => (Some(("java/lang/Number", "shortValue", "()S")), Some(("java/lang/Short", "valueOf", "(S)Ljava/lang/Short;"))),
        "I" => (Some(("java/lang/Number", "intValue", "()I")), Some(("java/lang/Integer", "valueOf", "(I)Ljava/lang/Integer;"))),
        "J" => (Some(("java/lang/Number", "longValue", "()J")), Some(("java/lang/Long", "valueOf", "(J)Ljava/lang/Long;"))),
        "F" => (Some(("java/lang/Number", "floatValue", "()F")), Some(("java/lang/Float", "valueOf", "(F)Ljava/lang/Float;"))),
        "D" => (Some(("java/lang/Number", "doubleValue", "()D")), Some(("java/lang/Double", "valueOf", "(D)Ljava/lang/Double;"))),
        _ => (None, None),
    }
}

/// Collective's `GlobalVariables.random`, read from the module's `CollectiveGlobals`: one
/// `Random` the mods share, which the host could not make. Whether a class reads it.
pub(super) fn collective_globals(parsed: &mut [ClassFile<'_>]) -> bool {
    let mut used = false;
    for class in parsed.iter_mut() {
        for method in &mut class.methods {
            let Some(code) = code_of(method) else {
                continue;
            };
            for bytecode in code.bytecode.iter_mut() {
                for (_, opcode) in &mut bytecode.opcodes {
                    if let Opcode::Getstatic(field) = opcode
                        && field.class_name.starts_with("com/natamus/collective_common_")
                        && field.class_name.ends_with("/data/GlobalVariables")
                        && field.name_and_type.name == "random"
                    {
                        *opcode = Opcode::Getstatic(member_ref(
                            "pumpkin/library/CollectiveGlobals",
                            "random",
                            "Ljava/util/Random;",
                        ));
                        used = true;
                    }
                }
            }
        }
    }
    used
}

/// Collective's `DuskConfig.init(name, modid, C.class)` gets the class's name instead of the
/// class, and `C` gets a static setter per entry field (`dusk$set$<field>`): the host loads and
/// saves the config natively and gives the fields the values it read.
pub(super) fn dusk_config_bindings(parsed: &mut [ClassFile<'_>]) {
    use crate::aot::dusk_config::{DUSK_CONFIG, INIT, INIT_BY_NAME, is_dusk_config, is_entry, setter};
    use cafebabe::FieldAccessFlags;
    let mut named = BTreeSet::new();
    for class in parsed.iter_mut() {
        for method in &mut class.methods {
            let Some(code) = code_of(method) else {
                continue;
            };
            let Some(bytecode) = code.bytecode.as_mut() else {
                continue;
            };
            for index in 1..bytecode.opcodes.len() {
                let init = matches!(&bytecode.opcodes[index].1, Opcode::Invokestatic(call)
                    if is_dusk_config(&call.class_name)
                        && call.name_and_type.name == "init"
                        && call.name_and_type.descriptor == INIT);
                let name = match &bytecode.opcodes[index - 1].1 {
                    Opcode::Ldc(Loadable::ClassInfo(name))
                    | Opcode::LdcW(Loadable::ClassInfo(name))
                        if init =>
                    {
                        name.to_string()
                    }
                    _ => continue,
                };
                bytecode.opcodes[index - 1].1 = Opcode::Ldc(Loadable::LiteralConstant(
                    LiteralConstant::String(Cow::Owned(name.clone())),
                ));
                bytecode.opcodes[index].1 =
                    Opcode::Invokestatic(member_ref(DUSK_CONFIG, "init", INIT_BY_NAME));
                named.insert(name);
            }
        }
    }
    for class in parsed.iter_mut() {
        let name = class.this_class.to_string();
        if !named.contains(&name) {
            continue;
        }
        let mut setters = Vec::new();
        for field in &class.fields {
            if !field.access_flags.contains(FieldAccessFlags::STATIC)
                || !annotations(&field.attributes)
                    .any(|annotation| is_entry(&annotation.type_descriptor.to_string()))
            {
                continue;
            }
            let (descriptor, load) =
                match (&field.descriptor.field_type, field.descriptor.dimensions) {
                    (FieldType::Boolean, 0) => ("Z", Opcode::Iload(0)),
                    (FieldType::Integer, 0) => ("I", Opcode::Iload(0)),
                    (FieldType::Object(object), 0) if **object == *"java/lang/String" => {
                        ("Ljava/lang/String;", Opcode::Aload(0))
                    }
                    // The host refuses the class when it reads its entries.
                    _ => continue,
                };
            setters.push((field.name.to_string(), descriptor, load));
        }
        for (field, descriptor, load) in setters {
            let Some(method) = method_descriptor(&format!("({descriptor})V")) else {
                continue;
            };
            class.methods.push(MethodInfo {
                access_flags: MethodAccessFlags::PUBLIC
                    | MethodAccessFlags::STATIC
                    | MethodAccessFlags::SYNTHETIC,
                name: Cow::Owned(setter(&field)),
                descriptor: method,
                attributes: vec![code_attribute(
                    vec![
                        load,
                        Opcode::Putstatic(member_ref(&name, &field, descriptor)),
                        Opcode::Return,
                    ],
                    2,
                )],
            });
        }
    }
}

/// Calls of collection methods the frontend's lists and sets lack become calls to the models of
/// `pumpkin/library`, which do what the JDK does: `addAll`, `removeIf`, `sort`,
/// `Collections.swap` and `newSetFromMap`, `Comparator.comparingDouble`, the copying
/// `ArrayList` constructor, and a collection's `stream()` with the `Stream` and `IntStream`
/// calls on it.
/// The static method that makes a Fabric entrypoint the module owns and runs its
/// `onInitialize`, as Fabric Loader does with the constructor without arguments.
pub const ENTRY_RUNNER: &str = "pumpkin$initialize";

/// Gives each entrypoint whose object cannot be the server's (it extends a class or keeps
/// instance fields) an `ENTRY_RUNNER`, so the module makes the object and the host calls it.
pub(super) fn entry_runners(parsed: &mut [ClassFile<'_>], entrypoints: &BTreeSet<String>) {
    use cafebabe::FieldAccessFlags;
    let own_interfaces = jar_interface_names(parsed);
    for class in parsed
        .iter_mut()
        .filter(|class| entrypoints.contains(&*class.this_class))
    {
        // One that implements an interface of the JAR, as XP Tome's `Platform`, is the module's:
        // its calls through that interface, defaults included, run in the module.
        let server_owned = class.super_class.as_deref() == Some("java/lang/Object")
            && class
                .fields
                .iter()
                .all(|field| field.access_flags.contains(FieldAccessFlags::STATIC))
            && !class.interfaces.iter().any(|interface| own_interfaces.contains(&**interface));
        let constructor = class
            .methods
            .iter()
            .any(|method| method.name == "<init>" && method.descriptor.to_string() == "()V");
        let name = class.this_class.to_string();
        // A Kotlin `object` is its `INSTANCE`, as the Kotlin adapter takes it.
        let instance = format!("L{name};");
        let object = class.fields.iter().any(|field| {
            field.name == "INSTANCE"
                && field.access_flags.contains(FieldAccessFlags::STATIC)
                && field.descriptor.to_string() == instance
        });
        let Some(descriptor) = method_descriptor("()V") else {
            continue;
        };
        if server_owned || !(constructor || object) {
            continue;
        }
        let mut ops = if object {
            vec![Opcode::Getstatic(member_ref(&name, "INSTANCE", &instance))]
        } else {
            vec![
                Opcode::New(Cow::Owned(name.clone())),
                Opcode::Dup,
                Opcode::Invokespecial(member_ref(&name, "<init>", "()V")),
            ]
        };
        ops.extend([
            Opcode::Invokevirtual(member_ref(&name, "onInitialize", "()V")),
            Opcode::Return,
        ]);
        class.methods.push(MethodInfo {
            access_flags: MethodAccessFlags::PUBLIC
                | MethodAccessFlags::STATIC
                | MethodAccessFlags::SYNTHETIC,
            name: Cow::Borrowed(ENTRY_RUNNER),
            descriptor,
            attributes: vec![code_attribute(ops, 0)],
        });
    }
}

/// NeoForge's mod class annotation and the event bus's listener annotation.
/// The `@Mod` annotations of NeoForge's and Forge's FML, and their `@SubscribeEvent`s.
const FML_MODS: [&str; 2] = ["Lnet/neoforged/fml/common/Mod;", "Lnet/minecraftforge/fml/common/Mod;"];
const SUBSCRIBE_EVENTS: [&str; 3] = [
    "Lnet/neoforged/bus/api/SubscribeEvent;",
    "Lnet/minecraftforge/eventbus/api/listener/SubscribeEvent;",
    BUKKIT_HANDLER,
];
/// Bukkit's listener annotation, whose `priority` is a `BUKKIT_PRIORITIES` constant and whose
/// `ignoreCancelled` skips a cancelled event.
const BUKKIT_HANDLER: &str = "Lorg/bukkit/event/EventHandler;";
/// Bukkit's `EventPriority` constants, in the order their listeners run.
pub const BUKKIT_PRIORITIES: [&str; 6] = ["LOWEST", "LOW", "NORMAL", "HIGH", "HIGHEST", "MONITOR"];
/// What FML hands a `@Mod` constructor, in the order `NEOFORGE_RUNNER_DESCRIPTOR` takes them:
/// NeoForge's mod bus, container and side, and Forge's loading context.
const NEOFORGE_ARGUMENTS: [&str; 4] = [
    "Lnet/neoforged/bus/api/IEventBus;",
    "Lnet/neoforged/fml/ModContainer;",
    "Lnet/neoforged/api/distmarker/Dist;",
    "Lnet/minecraftforge/fml/javafmlmod/FMLJavaModLoadingContext;",
];
/// The `ENTRY_RUNNER` of a `@Mod` class: it builds the mod object with what its constructor
/// asks for, as FML does.
pub const NEOFORGE_RUNNER_DESCRIPTOR: &str = "(Lnet/neoforged/bus/api/IEventBus;Lnet/neoforged/fml/ModContainer;Lnet/neoforged/api/distmarker/Dist;Lnet/minecraftforge/fml/javafmlmod/FMLJavaModLoadingContext;)V";
/// `EventPriority`'s constants, first to last.
pub const EVENT_PRIORITIES: [&str; 5] = ["HIGHEST", "HIGH", "NORMAL", "LOW", "LOWEST"];

/// A NeoForge `@Mod` class and the mod id it gives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NeoForgeMod {
    pub class: String,
    pub id: String,
}

/// A `@SubscribeEvent` method, which `IEventBus.register` of its class (if static) or of an
/// object of its class (if not) adds as a listener of the event its parameter names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Subscriber {
    pub class: String,
    pub name: String,
    pub descriptor: String,
    pub is_static: bool,
    /// The index in `EVENT_PRIORITIES`.
    pub priority: usize,
    /// `receiveCanceled`: whether it also gets an event an earlier listener cancelled.
    pub receive_canceled: bool,
}

/// The `@Mod` classes of `fml`'s loader the server runs: not those of `dist = CLIENT` only.
pub(super) fn neoforge_mods(parsed: &[ClassFile<'_>], fml: Fml) -> Vec<NeoForgeMod> {
    if fml == Fml::Bukkit {
        return Vec::new();
    }
    let wanted = FML_MODS[usize::from(fml == Fml::Forge)];
    parsed
        .iter()
        .filter_map(|class| {
            let annotation = annotations(&class.attributes)
                .find(|annotation| annotation.type_descriptor.to_string() == wanted)?;
            let server = match element(annotation, "dist") {
                Some(AnnotationElementValue::ArrayValue(sides)) => sides.iter().any(|side| {
                    matches!(side, AnnotationElementValue::EnumConstant { const_name, .. }
                        if const_name == "DEDICATED_SERVER")
                }),
                _ => true,
            };
            let id = strings(element(annotation, "value")).into_iter().next()?;
            server.then(|| NeoForgeMod {
                class: class.this_class.to_string(),
                id,
            })
        })
        .collect()
}

/// The `@SubscribeEvent` methods of the classes, with their priority.
pub(super) fn subscribers(parsed: &[ClassFile<'_>]) -> Vec<Subscriber> {
    let mut found = Vec::new();
    for class in parsed {
        for method in &class.methods {
            let Some(annotation) = annotations(&method.attributes)
                .find(|annotation| SUBSCRIBE_EVENTS.contains(&annotation.type_descriptor.to_string().as_str()))
            else {
                continue;
            };
            // NeoForge's `EventPriority` constant, or Forge's `Priority` byte (127 HIGHEST,
            // 64 HIGH, 0 NORMAL, -64 LOW, -127 LOWEST and -128 MONITOR, the last).
            // Bukkit's: its index in `BUKKIT_PRIORITIES`, and `ignoreCancelled`.
            if annotation.type_descriptor.to_string() == BUKKIT_HANDLER {
                let priority = match element(annotation, "priority") {
                    Some(AnnotationElementValue::EnumConstant { const_name, .. }) => BUKKIT_PRIORITIES
                        .iter()
                        .position(|name| *name == const_name)
                        .unwrap_or(2),
                    _ => 2,
                };
                found.push(Subscriber {
                    class: class.this_class.to_string(),
                    name: method.name.to_string(),
                    descriptor: method.descriptor.to_string(),
                    is_static: method.access_flags.contains(MethodAccessFlags::STATIC),
                    priority,
                    receive_canceled: !matches!(
                        element(annotation, "ignoreCancelled"),
                        Some(AnnotationElementValue::BooleanConstant(1))
                    ),
                });
                continue;
            }
            let priority = match element(annotation, "priority") {
                Some(AnnotationElementValue::EnumConstant { const_name, .. }) => EVENT_PRIORITIES
                    .iter()
                    .position(|name| *name == const_name)
                    .unwrap_or(2),
                Some(AnnotationElementValue::ByteConstant(byte)) => match *byte {
                    96.. => 0,
                    32..=95 => 1,
                    -31..=31 => 2,
                    -95..=-32 => 3,
                    _ => 4,
                },
                _ => 2,
            };
            let receive_canceled = matches!(
                element(annotation, "receiveCanceled"),
                Some(AnnotationElementValue::BooleanConstant(1))
            );
            found.push(Subscriber {
                class: class.this_class.to_string(),
                name: method.name.to_string(),
                descriptor: method.descriptor.to_string(),
                is_static: method.access_flags.contains(MethodAccessFlags::STATIC),
                priority,
                receive_canceled,
            });
        }
    }
    found
}

/// Gives each `@Mod` class an `ENTRY_RUNNER` that takes the bus, the container and the side and
/// calls the constructor with those it declares, in its order. A class with no such
/// constructor is refused, as FML refuses it.
pub(super) fn neoforge_runners(
    parsed: &mut [ClassFile<'_>],
    mods: &BTreeSet<String>,
) -> Result<(), String> {
    for class in parsed
        .iter_mut()
        .filter(|class| mods.contains(&*class.this_class))
    {
        let name = class.this_class.to_string();
        let parameters = class.methods.iter().find_map(|method| {
            if method.name != "<init>" {
                return None;
            }
            let indices: Option<Vec<u16>> = method
                .descriptor
                .parameters
                .iter()
                .map(|parameter| {
                    let text = parameter.to_string();
                    NEOFORGE_ARGUMENTS
                        .iter()
                        .position(|argument| *argument == text)
                        .map(|index| index as u16)
                })
                .collect();
            Some((indices?, method.descriptor.to_string()))
        });
        let Some((indices, constructor)) = parameters else {
            return Err(format!(
                "{name}: @Mod sin constructor de IEventBus, ModContainer, Dist o FMLJavaModLoadingContext"
            ));
        };
        let Some(descriptor) = method_descriptor(NEOFORGE_RUNNER_DESCRIPTOR) else {
            continue;
        };
        let mut ops = vec![Opcode::New(Cow::Owned(name.clone())), Opcode::Dup];
        ops.extend(indices.into_iter().map(Opcode::Aload));
        ops.push(Opcode::Invokespecial(member_ref(&name, "<init>", &constructor)));
        ops.push(Opcode::Pop);
        ops.push(Opcode::Return);
        class.methods.push(MethodInfo {
            access_flags: MethodAccessFlags::PUBLIC
                | MethodAccessFlags::STATIC
                | MethodAccessFlags::SYNTHETIC,
            name: Cow::Borrowed(ENTRY_RUNNER),
            descriptor,
            attributes: vec![code_attribute(ops, NEOFORGE_ARGUMENTS.len() as u16)],
        });
    }
    Ok(())
}

/// GraalVM's annotation for the methods a script may call on a host object.
const SCRIPT_EXPORT: &str = "Lorg/graalvm/polyglot/HostAccess$Export;";

/// The instance methods a script calls on the module's objects: those annotated
/// `@HostAccess.Export`, as Cobblemon's `GraalShowdownService.sendFromShowdown`. The server runs
/// the script (`org/graalvm/polyglot`) and calls them.
pub(super) fn script_exports(parsed: &[ClassFile<'_>]) -> Vec<(String, String, String)> {
    let mut found = Vec::new();
    for class in parsed {
        for method in &class.methods {
            if !method.access_flags.contains(MethodAccessFlags::STATIC)
                && annotations(&method.attributes)
                    .any(|annotation| annotation.type_descriptor.to_string() == SCRIPT_EXPORT)
            {
                found.push((class.this_class.to_string(), method.name.to_string(), method.descriptor.to_string()));
            }
        }
    }
    found
}

/// The interfaces the JARs define, not the library's.
pub(super) fn jar_interface_names(parsed: &[ClassFile<'_>]) -> BTreeSet<String> {
    parsed
        .iter()
        .filter(|class| !class.this_class.starts_with("pumpkin/library/"))
        .filter(|class| class.access_flags.contains(cafebabe::ClassAccessFlags::INTERFACE))
        .map(|class| class.this_class.to_string())
        .collect()
}

/// The static bridge the server calls to place a code mod's feature object: `Feature.place`
/// on it, as Minecraft's `ConfiguredFeature.place` does.
pub const FEATURE_PLACER: &str = "pumpkin$place";
pub const FEATURE_PLACER_DESCRIPTOR: &str = "(Ljava/lang/Object;Lnet/minecraft/world/level/WorldGenLevel;Lnet/minecraft/world/level/chunk/ChunkGenerator;Lnet/minecraft/util/RandomSource;Lnet/minecraft/core/BlockPos;)Z";
/// The static bridge the server calls to get a `Supplier`'s value, as `MapCodec.unit`'s.
pub const SUPPLIER_GETTER: &str = "pumpkin$get";
pub const SUPPLIER_GETTER_DESCRIPTOR: &str = "(Ljava/lang/Object;)Ljava/lang/Object;";

/// Bridges the server calls on a code mod's objects: `pumpkin$place` in each class of the JARs
/// that implements Minecraft's `Feature` with its own `place`, and `pumpkin$get` in each that
/// implements `Supplier` with its own `get`. Each casts its object and calls the method, so a
/// subclass's override runs.
pub(super) fn server_bridges(parsed: &mut [ClassFile<'_>]) {
    const FEATURE: &str = "net/minecraft/world/level/levelgen/feature/Feature";
    const PLACE: &str = "(Lnet/minecraft/world/level/WorldGenLevel;Lnet/minecraft/world/level/chunk/ChunkGenerator;Lnet/minecraft/util/RandomSource;Lnet/minecraft/core/BlockPos;)Z";
    for class in parsed
        .iter_mut()
        .filter(|class| !class.this_class.starts_with("pumpkin/library/"))
        .filter(|class| !class.access_flags.contains(cafebabe::ClassAccessFlags::INTERFACE))
    {
        let name = class.this_class.to_string();
        let defines = |method_name: &str, descriptor: &str| {
            class.methods.iter().any(|method| {
                method.name == method_name
                    && method.descriptor.to_string() == descriptor
                    && !method.access_flags.contains(MethodAccessFlags::ABSTRACT)
            })
        };
        let implements = |interface: &str| class.interfaces.iter().any(|i| **i == *interface);
        let mut bridges = Vec::new();
        if implements(FEATURE) && defines("place", PLACE) {
            bridges.push((
                FEATURE_PLACER,
                FEATURE_PLACER_DESCRIPTOR,
                vec![
                    Opcode::Aload(0),
                    Opcode::Checkcast(ObjectArrayType::BinaryName(Cow::Owned(name.clone()))),
                    Opcode::Aload(1),
                    Opcode::Aload(2),
                    Opcode::Aload(3),
                    Opcode::Aload(4),
                    Opcode::Invokevirtual(member_ref(&name, "place", PLACE)),
                    Opcode::Ireturn,
                ],
                5,
            ));
        }
        if implements("java/util/function/Supplier") && defines("get", "()Ljava/lang/Object;") {
            bridges.push((
                SUPPLIER_GETTER,
                SUPPLIER_GETTER_DESCRIPTOR,
                vec![
                    Opcode::Aload(0),
                    Opcode::Checkcast(ObjectArrayType::BinaryName(Cow::Owned(name.clone()))),
                    Opcode::Invokevirtual(member_ref(&name, "get", "()Ljava/lang/Object;")),
                    Opcode::Areturn,
                ],
                1,
            ));
        }
        for (bridge, descriptor, ops, locals) in bridges {
            let Some(descriptor) = method_descriptor(descriptor) else {
                continue;
            };
            class.methods.push(MethodInfo {
                access_flags: MethodAccessFlags::PUBLIC
                    | MethodAccessFlags::STATIC
                    | MethodAccessFlags::SYNTHETIC,
                name: Cow::Borrowed(bridge),
                descriptor,
                attributes: vec![code_attribute(ops, locals)],
            });
        }
    }
}

/// `Set.of`, `Map.of` and `System.getProperty` become the library's `SetsOf`, `MapsOf` and
/// `SystemProperties`, which take the same arguments; Guava's weak and strong interners become
/// `HashInterner`. Properties and interners only for Minecraft's own classes: a mod runs in a
/// server that may set properties, and shares its interners. `new Object()` makes a `Lock`,
/// and an empty fastutil array or linked map is the modelled `LinkedHashMap`.
pub(super) fn immutable_factories(parsed: &mut [ClassFile<'_>], minecraft: bool) {
    const LOCK: &str = "pumpkin/library/Lock";
    const LINKED_MAP: &str = "java/util/LinkedHashMap";
    for class in parsed
        .iter_mut()
        .filter(|class| !class.this_class.starts_with("pumpkin/library/"))
    {
        for method in &mut class.methods {
            let Some(code) = code_of(method) else {
                continue;
            };
            for bytecode in code.bytecode.iter_mut() {
                // `new Object()`, as javac writes it, makes a `Lock`; a constructor's own
                // `Object.<init>` stays.
                for at in 2..bytecode.opcodes.len() {
                    let made = matches!(&bytecode.opcodes[at - 2].1, Opcode::New(name) if name == "java/lang/Object")
                        && matches!(bytecode.opcodes[at - 1].1, Opcode::Dup)
                        && matches!(&bytecode.opcodes[at].1, Opcode::Invokespecial(call)
                            if call.class_name == "java/lang/Object" && call.name_and_type.name == "<init>");
                    if made {
                        bytecode.opcodes[at - 2].1 = Opcode::New(Cow::Borrowed(LOCK));
                        bytecode.opcodes[at].1 =
                            Opcode::Invokespecial(member_ref(LOCK, "<init>", "()V"));
                    }
                    // fastutil's insertion-ordered maps, made empty, as the modelled linked map.
                    let ordered = |name: &str| {
                        matches!(
                            name,
                            "it/unimi/dsi/fastutil/objects/Object2ObjectArrayMap"
                                | "it/unimi/dsi/fastutil/objects/Object2ObjectLinkedOpenHashMap"
                        )
                    };
                    let linked = matches!(&bytecode.opcodes[at - 2].1, Opcode::New(name) if ordered(name))
                        && matches!(bytecode.opcodes[at - 1].1, Opcode::Dup)
                        && matches!(&bytecode.opcodes[at].1, Opcode::Invokespecial(call)
                            if ordered(&call.class_name) && call.name_and_type.name == "<init>"
                                && call.name_and_type.descriptor == "()V");
                    if linked {
                        bytecode.opcodes[at - 2].1 = Opcode::New(Cow::Borrowed(LINKED_MAP));
                        bytecode.opcodes[at].1 =
                            Opcode::Invokespecial(member_ref(LINKED_MAP, "<init>", "()V"));
                    }
                }
                for (_, opcode) in &mut bytecode.opcodes {
                    // Those maps' own interface adds nothing a caller of the JDK's would miss.
                    if let Opcode::Invokeinterface(call, _) = opcode
                        && call.class_name == "it/unimi/dsi/fastutil/objects/Object2ObjectMap"
                    {
                        call.class_name = Cow::Borrowed("java/util/Map");
                    }
                    let Opcode::Invokestatic(call) = &*opcode else {
                        continue;
                    };
                    let mut name = call.name_and_type.name.to_string();
                    if !minecraft && &*call.class_name == "java/lang/System" && name == "getProperty" {
                        name = "platformProperty".to_owned();
                    }
                    let target = match (&*call.class_name, call.name_and_type.name.as_ref()) {
                        ("java/util/Set", "of") => "pumpkin/library/SetsOf",
                        ("java/util/Map", "of") => "pumpkin/library/MapsOf",
                        ("java/util/Objects", "requireNonNullElse" | "requireNonNullElseGet") => {
                            "pumpkin/library/ObjectsOf"
                        }
                        ("java/lang/System", "getProperty" | "lineSeparator") => {
                            "pumpkin/library/SystemProperties"
                        }
                        // The server's clock, for a mod's or a plugin's cooldowns.
                        ("java/lang/System", "currentTimeMillis" | "nanoTime") if !minecraft => {
                            "pumpkin/library/HostClock"
                        }
                        (
                            "com/google/common/collect/Interners",
                            "newWeakInterner" | "newStrongInterner",
                        ) if minecraft => {
                            *opcode = Opcode::Invokestatic(member_ref(
                                "pumpkin/library/HashInterner",
                                "create",
                                "()Lcom/google/common/collect/Interner;",
                            ));
                            continue;
                        }
                        _ => continue,
                    };
                    let descriptor = call.name_and_type.descriptor.to_string();
                    *opcode = Opcode::Invokestatic(member_ref(target, &name, &descriptor));
                }
            }
        }
    }
}

/// fastutil's collections that only add speed to the JDK's are the JDK's, which the frontend
/// models, and its two hashed primitive maps are the models of the array ones, hashed too.
// shortcut: their iteration order is the JDK's, not fastutil's; model them when a mod's result
// depends on it.
pub(super) fn plain_collections(parsed: &mut [ClassFile<'_>]) {
    const FASTUTIL: &str = "it/unimi/dsi/fastutil/";
    const SAME: [(&str, &str); 17] = [
        ("objects/Object2ObjectOpenHashMap", "java/util/HashMap"),
        ("objects/Object2ObjectArrayMap", "java/util/HashMap"),
        ("objects/Reference2ObjectOpenHashMap", "java/util/HashMap"),
        ("objects/Reference2ObjectArrayMap", "java/util/HashMap"),
        ("objects/Object2ObjectMap", "java/util/Map"),
        ("objects/Reference2ObjectMap", "java/util/Map"),
        ("objects/ObjectOpenHashSet", "java/util/HashSet"),
        ("objects/ObjectArraySet", "java/util/LinkedHashSet"),
        ("objects/ObjectLinkedOpenHashSet", "java/util/LinkedHashSet"),
        ("objects/ObjectSet", "java/util/Set"),
        ("objects/ObjectCollection", "java/util/Collection"),
        ("objects/ObjectArrayList", "java/util/ArrayList"),
        ("objects/ObjectList", "java/util/List"),
        ("objects/ObjectListIterator", "java/util/Iterator"),
        ("ints/Int2ObjectOpenHashMap", "it/unimi/dsi/fastutil/ints/Int2ObjectArrayMap"),
        ("ints/Int2ObjectSortedMap", "it/unimi/dsi/fastutil/ints/Int2ObjectMap"),
        ("objects/Object2IntOpenHashMap", "it/unimi/dsi/fastutil/objects/Object2IntArrayMap"),
    ];
    let same = |name: &str| {
        let name = name.strip_prefix(FASTUTIL)?;
        SAME.iter().find(|(fast, _)| *fast == name).map(|&(_, plain)| plain)
    };
    // A call on one, or on another of fastutil's: its descriptor names the JDK's too.
    let rename = |call: &MemberRef<'_>| {
        call.class_name.starts_with(FASTUTIL).then(|| {
            let mut descriptor = call.name_and_type.descriptor.to_string();
            for (fast, plain) in SAME {
                descriptor = descriptor.replace(&format!("L{FASTUTIL}{fast};"), &format!("L{plain};"));
            }
            member_ref(same(&call.class_name).unwrap_or(&call.class_name), &call.name_and_type.name, &descriptor)
        })
    };
    for class in parsed.iter_mut().filter(|class| !class.this_class.starts_with(FASTUTIL)) {
        for method in &mut class.methods {
            let Some(code) = code_of(method) else {
                continue;
            };
            for bytecode in code.bytecode.iter_mut() {
                for (_, opcode) in &mut bytecode.opcodes {
                    let renamed = match &*opcode {
                        Opcode::New(name) => same(name).map(|plain| Opcode::New(Cow::Borrowed(plain))),
                        Opcode::Checkcast(ObjectArrayType::BinaryName(name)) => {
                            same(name).map(|plain| Opcode::Checkcast(ObjectArrayType::BinaryName(Cow::Borrowed(plain))))
                        }
                        Opcode::Instanceof(ObjectArrayType::BinaryName(name)) => {
                            same(name).map(|plain| Opcode::Instanceof(ObjectArrayType::BinaryName(Cow::Borrowed(plain))))
                        }
                        Opcode::Invokespecial(call) => rename(call).map(Opcode::Invokespecial),
                        Opcode::Invokevirtual(call) => rename(call).map(Opcode::Invokevirtual),
                        Opcode::Invokestatic(call) => rename(call).map(Opcode::Invokestatic),
                        Opcode::Invokeinterface(call, count) => rename(call).map(|call| Opcode::Invokeinterface(call, *count)),
                        _ => None,
                    };
                    if let Some(renamed) = renamed {
                        *opcode = renamed;
                    }
                }
            }
        }
    }
}

/// `StringBuffer` in a mod's or a plugin's classes is the frontend's `StringBuilder`: the same
/// operations, whose locking only another thread could tell apart.
// shortcut: a method of the JAR's that takes or returns a `StringBuffer` keeps its descriptor;
// retype method descriptors when one does.
pub(super) fn string_buffers(parsed: &mut [ClassFile<'_>]) {
    const BUFFER: &str = "java/lang/StringBuffer";
    const BUILDER: &str = "java/lang/StringBuilder";
    let retype = |descriptor: &str| descriptor.replace("Ljava/lang/StringBuffer;", "Ljava/lang/StringBuilder;");
    for class in parsed
        .iter_mut()
        .filter(|class| !class.this_class.starts_with("pumpkin/library/"))
    {
        for field in &mut class.fields {
            if matches!(&field.descriptor.field_type, FieldType::Object(name) if &**name == BUFFER)
                && let Ok(builder) = ClassName::try_from(Cow::Borrowed(BUILDER))
            {
                field.descriptor.field_type = FieldType::Object(builder);
            }
        }
        for method in &mut class.methods {
            let Some(code) = code_of(method) else {
                continue;
            };
            for bytecode in code.bytecode.iter_mut() {
                for (_, opcode) in &mut bytecode.opcodes {
                    let rename = |call: &MemberRef<'_>| {
                        let owner = if call.class_name == BUFFER { BUILDER } else { call.class_name.as_ref() };
                        member_ref(owner, &call.name_and_type.name, &retype(&call.name_and_type.descriptor))
                    };
                    let touches = |call: &MemberRef<'_>| {
                        call.class_name == BUFFER || call.name_and_type.descriptor.contains("Ljava/lang/StringBuffer;")
                    };
                    *opcode = match &*opcode {
                        Opcode::New(name) if name == BUFFER => Opcode::New(Cow::Borrowed(BUILDER)),
                        Opcode::Checkcast(ObjectArrayType::BinaryName(name)) if name == BUFFER => {
                            Opcode::Checkcast(ObjectArrayType::BinaryName(Cow::Borrowed(BUILDER)))
                        }
                        Opcode::Invokespecial(call) if touches(call) => Opcode::Invokespecial(rename(call)),
                        Opcode::Invokevirtual(call) if touches(call) => Opcode::Invokevirtual(rename(call)),
                        Opcode::Invokestatic(call) if touches(call) => Opcode::Invokestatic(rename(call)),
                        Opcode::Invokeinterface(call, count) if touches(call) => Opcode::Invokeinterface(rename(call), *count),
                        Opcode::Getfield(call) if touches(call) => Opcode::Getfield(rename(call)),
                        Opcode::Putfield(call) if touches(call) => Opcode::Putfield(rename(call)),
                        Opcode::Getstatic(call) if touches(call) => Opcode::Getstatic(rename(call)),
                        Opcode::Putstatic(call) if touches(call) => Opcode::Putstatic(rename(call)),
                        _ => continue,
                    };
                }
            }
        }
    }
}

/// Kotlin's `values()` of an enum clones `$VALUES` through `Object.clone()` and casts the copy
/// to the array type, where javac calls `clone()` on the array type itself: the call names the
/// array type the cast gives, as javac's does, so the frontend's array clone takes it.
pub(super) fn object_array_clones(parsed: &mut [ClassFile<'_>]) {
    for class in parsed.iter_mut() {
        for method in &mut class.methods {
            let Some(code) = code_of(method) else {
                continue;
            };
            for bytecode in code.bytecode.iter_mut() {
                for at in 1..bytecode.opcodes.len() {
                    let target = match &bytecode.opcodes[at].1 {
                        Opcode::Checkcast(ObjectArrayType::ArrayType(target)) => target.to_string(),
                        _ => continue,
                    };
                    if let Opcode::Invokevirtual(call) = &bytecode.opcodes[at - 1].1
                        && call.class_name == "java/lang/Object"
                        && call.name_and_type.name == "clone"
                        && call.name_and_type.descriptor == "()Ljava/lang/Object;"
                    {
                        bytecode.opcodes[at - 1].1 = Opcode::Invokevirtual(member_ref(&target, "clone", "()Ljava/lang/Object;"));
                    }
                }
            }
        }
    }
}

/// Double-brace collections, as `new HashMap<>() {{ put(...); }}`: a JAR class that extends a
/// JDK collection with no fields and no instance methods but its no-argument constructor.
/// Its objects become the collection itself, and its constructor a static
/// `pumpkin$fill(collection)` that runs the body on it, as the constructor did on `this`.
pub(super) fn double_brace_collections(parsed: &mut [ClassFile<'_>]) {
    const COLLECTIONS: [&str; 4] = ["java/util/HashMap", "java/util/LinkedHashMap", "java/util/ArrayList", "java/util/HashSet"];
    let filled: HashMap<String, String> = parsed
        .iter()
        .filter(|class| {
            class.fields.is_empty()
                && class.methods.iter().all(|method| {
                    method.access_flags.contains(MethodAccessFlags::STATIC)
                        || (method.name == "<init>" && method.descriptor.to_string() == "()V")
                })
                && class.methods.iter().any(|method| method.name == "<init>")
        })
        .filter_map(|class| {
            let parent = class.super_class.as_deref()?;
            COLLECTIONS.contains(&parent).then(|| (class.this_class.to_string(), parent.to_owned()))
        })
        .collect();
    if filled.is_empty() {
        return;
    }
    for class in parsed.iter_mut() {
        let own = class.this_class.to_string();
        if let Some(parent) = filled.get(&own) {
            // The constructor: `this` is the collection, its `super()` a pop of it, and its
            // own calls the collection's.
            for method in &mut class.methods {
                if method.name != "<init>" {
                    continue;
                }
                method.name = Cow::Owned(FILL.to_owned());
                method.access_flags = MethodAccessFlags::PUBLIC | MethodAccessFlags::STATIC | MethodAccessFlags::SYNTHETIC;
                method.descriptor = method_descriptor(&format!("(L{parent};)V")).expect("descriptor");
                let Some(code) = code_of(method) else { continue };
                for bytecode in code.bytecode.iter_mut() {
                    for (_, op) in &mut bytecode.opcodes {
                        match op {
                            Opcode::Invokespecial(call) if call.class_name == parent.as_str() && call.name_and_type.name == "<init>" => {
                                *op = Opcode::Pop;
                            }
                            Opcode::Invokevirtual(call) | Opcode::Invokespecial(call) if call.class_name == own.as_str() => {
                                *op = Opcode::Invokevirtual(member_ref(parent, &call.name_and_type.name, &call.name_and_type.descriptor));
                            }
                            _ => {}
                        }
                    }
                }
            }
            class.super_class = ClassName::try_from(Cow::Borrowed("java/lang/Object")).ok();
        }
        // Its uses: `new` of the collection, then the fill.
        for method in &mut class.methods {
            let Some(code) = code_of(method) else { continue };
            let mut edits = Edits::default();
            for bytecode in code.bytecode.iter_mut() {
                for (at, (_, op)) in bytecode.opcodes.iter_mut().enumerate() {
                    match op {
                        Opcode::New(made) if filled.contains_key(made.as_ref()) => {
                            *op = Opcode::New(Cow::Owned(filled[made.as_ref()].clone()));
                        }
                        Opcode::Checkcast(ObjectArrayType::BinaryName(made)) if filled.contains_key(made.as_ref()) => {
                            *op = Opcode::Checkcast(ObjectArrayType::BinaryName(Cow::Owned(filled[made.as_ref()].clone())));
                        }
                        Opcode::Invokespecial(call) if call.name_and_type.name == "<init>" && filled.contains_key(call.class_name.as_ref()) => {
                            let made = call.class_name.to_string();
                            let parent = &filled[&made];
                            edits.replace.insert(
                                at,
                                vec![
                                    Opcode::Invokespecial(member_ref(parent, "<init>", "()V")),
                                    Opcode::Dup,
                                    Opcode::Invokestatic(member_ref(&made, FILL, &format!("(L{parent};)V"))),
                                ],
                            );
                        }
                        _ => {}
                    }
                }
            }
            if !edits.replace.is_empty() {
                code.max_stack = code.max_stack.saturating_add(1);
                splice(code, edits);
            }
        }
    }
}

/// Kotlin's full reflection (`kotlin-reflect`), which a mod uses to walk its own classes'
/// properties (Cobblemon checks its config's constraint annotations with it): its
/// `KClasses.getMemberProperties` gives no properties here.
// shortcut: no property walk, so what a mod checks through it (Cobblemon's config constraints
// and version resets) does not run; model the properties from the class file at compile time,
// as `gson_bindings` does, when a mod depends on it.
pub(super) fn kotlin_reflection(parsed: &mut [ClassFile<'_>]) {
    for class in parsed.iter_mut() {
        for method in &mut class.methods {
            let Some(code) = code_of(method) else { continue };
            let mut edits = Edits::default();
            for bytecode in code.bytecode.iter() {
                for (at, (_, op)) in bytecode.opcodes.iter().enumerate() {
                    if let Opcode::Invokestatic(call) = op
                        && call.class_name == "kotlin/reflect/full/KClasses"
                        && matches!(call.name_and_type.name.as_ref(), "getMemberProperties" | "getDeclaredMemberProperties")
                    {
                        edits.replace.insert(
                            at,
                            vec![
                                Opcode::Pop,
                                Opcode::New(Cow::Borrowed("java/util/ArrayList")),
                                Opcode::Dup,
                                Opcode::Invokespecial(member_ref("java/util/ArrayList", "<init>", "()V")),
                            ],
                        );
                    }
                }
            }
            if !edits.replace.is_empty() {
                code.max_stack = code.max_stack.saturating_add(2);
                splice(code, edits);
            }
        }
    }
}

/// The static method a double-brace collection's constructor becomes.
const FILL: &str = "pumpkin$fill";

/// `new HashMap(map)` and `new LinkedHashMap(map)`, Kotlin's `toMutableMap`: the empty map,
/// then the library's `Maps.putAll` of the source, as the copy constructor does.
pub(super) fn map_copy_constructors(parsed: &mut [ClassFile<'_>]) {
    const MAPS: [&str; 2] = ["java/util/HashMap", "java/util/LinkedHashMap"];
    const SETS: [&str; 2] = ["java/util/HashSet", "java/util/LinkedHashSet"];
    for class in parsed.iter_mut().filter(|class| !class.this_class.starts_with("pumpkin/library/")) {
        for method in &mut class.methods {
            let Some(code) = code_of(method) else {
                continue;
            };
            let mut edits = Edits::default();
            for bytecode in code.bytecode.iter() {
                for (at, (_, op)) in bytecode.opcodes.iter().enumerate() {
                    let Opcode::Invokespecial(call) = op else { continue };
                    if call.name_and_type.name != "<init>" {
                        continue;
                    }
                    let class = call.class_name.to_string();
                    if MAPS.contains(&class.as_str())
                        && call.name_and_type.descriptor == "(Ljava/util/Map;)V"
                    {
                        // [map, map, source] → [map, source, map] → [map, map, source, map]
                        // → `<init>()` → [map, map, source] → `putAll` → [map].
                        edits.replace.insert(
                            at,
                            vec![
                                Opcode::Swap,
                                Opcode::DupX1,
                                Opcode::Invokespecial(member_ref(&class, "<init>", "()V")),
                                Opcode::Invokestatic(member_ref("pumpkin/library/Maps", "putAll", "(Ljava/util/Map;Ljava/util/Map;)V")),
                            ],
                        );
                    } else if SETS.contains(&class.as_str())
                        && call.name_and_type.descriptor == "(Ljava/util/Collection;)V"
                    {
                        edits.replace.insert(
                            at,
                            vec![
                                Opcode::Swap,
                                Opcode::DupX1,
                                Opcode::Invokespecial(member_ref(&class, "<init>", "()V")),
                                Opcode::Invokestatic(member_ref("pumpkin/library/Lists", "addAll", "(Ljava/util/Collection;Ljava/util/Collection;)Z")),
                                Opcode::Pop,
                            ],
                        );
                    }
                }
            }
            if !edits.replace.is_empty() {
                code.max_stack = code.max_stack.saturating_add(1);
                splice(code, edits);
            }
        }
    }
}

/// A method that starts a thread and then waits for it in the same method (a
/// `CountDownLatch.await` or a `join` after the `start`) runs it at the start: the call becomes
/// the `Thread` model's `pumpkin$run`, as one thread runs the module and nothing else would run
/// the thread before the wait. Cobblemon's `ShowdownThread.launch` is `start()`, then
/// `latch.await()`. Other starts stay the model's, which leaves the thread pending.
pub(super) fn awaited_threads(parsed: &mut [ClassFile<'_>]) {
    let threads: BTreeSet<String> = {
        let supers: HashMap<String, String> = parsed
            .iter()
            .filter_map(|class| Some((class.this_class.to_string(), class.super_class.as_deref()?.to_owned())))
            .collect();
        parsed
            .iter()
            .map(|class| class.this_class.to_string())
            .filter(|name| {
                std::iter::successors(Some(name.clone()), |at| supers.get(at).cloned())
                    .any(|ancestor| ancestor == "java/lang/Thread")
            })
            .collect()
    };
    let starts = |opcode: &Opcode<'_>| {
        matches!(opcode, Opcode::Invokevirtual(call)
            if threads.contains(call.class_name.as_ref())
                && call.name_and_type.name == "start"
                && call.name_and_type.descriptor == "()V")
    };
    let waits = |opcode: &Opcode<'_>| {
        matches!(opcode, Opcode::Invokevirtual(call)
            if (call.class_name == "java/util/concurrent/CountDownLatch" && call.name_and_type.name == "await")
                || (threads.contains(call.class_name.as_ref()) && call.name_and_type.name == "join"))
    };
    for class in parsed
        .iter_mut()
        .filter(|class| !class.this_class.starts_with("pumpkin/library/") && !class.this_class.starts_with("java/"))
    {
        for method in &mut class.methods {
            let Some(code) = code_of(method) else {
                continue;
            };
            for bytecode in code.bytecode.iter_mut() {
                let Some(last_wait) = bytecode.opcodes.iter().rposition(|(_, opcode)| waits(opcode)) else {
                    continue;
                };
                for (_, opcode) in bytecode.opcodes[..last_wait].iter_mut() {
                    if starts(opcode)
                        && let Opcode::Invokevirtual(call) = &*opcode
                    {
                        *opcode = Opcode::Invokevirtual(member_ref(&call.class_name.clone(), "pumpkin$run", "()V"));
                    }
                }
            }
        }
    }
}

/// A plugin's `ScheduledThreadPoolExecutor` and `ScheduledExecutorService` become the library's
/// `InertExecutor`, their `TimeUnit`s `null`, and `Math.random` its `random`. Whether any class
/// uses one.
pub(super) fn inert_executors(parsed: &mut [ClassFile<'_>]) -> bool {
    const INERT: &str = "pumpkin/library/InertExecutor";
    const EXECUTORS: [&str; 3] = [
        "java/util/concurrent/ScheduledThreadPoolExecutor",
        "java/util/concurrent/ScheduledExecutorService",
        "java/util/concurrent/ExecutorService",
    ];
    let retype = |descriptor: &str| {
        let mut out = descriptor.to_owned();
        for executor in EXECUTORS {
            out = out.replace(&format!("L{executor};"), &format!("L{INERT};"));
        }
        for opaque in ["java/util/concurrent/ThreadFactory", "java/util/concurrent/TimeUnit", "java/util/concurrent/ScheduledFuture", "java/util/concurrent/Future"] {
            out = out.replace(&format!("L{opaque};"), "Ljava/lang/Object;");
        }
        out
    };
    let mut used = false;
    for class in parsed
        .iter_mut()
        .filter(|class| !class.this_class.starts_with("pumpkin/library/"))
    {
        for field in &mut class.fields {
            if matches!(&field.descriptor.field_type, FieldType::Object(name) if EXECUTORS.contains(&&**name))
                && let Ok(inert) = ClassName::try_from(Cow::Borrowed(INERT))
            {
                field.descriptor.field_type = FieldType::Object(inert);
            }
        }
        for method in &mut class.methods {
            let Some(code) = code_of(method) else {
                continue;
            };
            for bytecode in code.bytecode.iter_mut() {
                for (_, opcode) in &mut bytecode.opcodes {
                    let ours = |call: &MemberRef<'_>| EXECUTORS.contains(&call.class_name.as_ref());
                    let renamed = |call: &MemberRef<'_>| member_ref(INERT, &call.name_and_type.name, &retype(&call.name_and_type.descriptor));
                    let replacement = match &*opcode {
                        Opcode::New(name) if EXECUTORS.contains(&name.as_ref()) => Opcode::New(Cow::Borrowed(INERT)),
                        Opcode::Invokespecial(call) if ours(call) => Opcode::Invokespecial(renamed(call)),
                        Opcode::Invokevirtual(call) | Opcode::Invokeinterface(call, _) if ours(call) => Opcode::Invokevirtual(renamed(call)),
                        Opcode::Getstatic(field) if field.class_name == "java/util/concurrent/TimeUnit" => Opcode::AconstNull,
                        Opcode::Invokestatic(call)
                            if call.class_name == "java/util/concurrent/Executors"
                                && matches!(
                                    call.name_and_type.name.as_ref(),
                                    "newSingleThreadExecutor"
                                        | "newFixedThreadPool"
                                        | "newScheduledThreadPool"
                                        | "newCachedThreadPool"
                                ) =>
                        {
                            Opcode::Invokestatic(member_ref(
                                INERT,
                                &call.name_and_type.name,
                                &retype(&call.name_and_type.descriptor),
                            ))
                        }
                        Opcode::Invokestatic(call)
                            if call.class_name == "java/lang/Math" && call.name_and_type.name == "random" =>
                        {
                            Opcode::Invokestatic(member_ref(INERT, "random", "()D"))
                        }
                        Opcode::Invokestatic(call)
                            if call.class_name == "java/lang/Class"
                                && call.name_and_type.name == "forName"
                                && call.name_and_type.descriptor == "(Ljava/lang/String;)Ljava/lang/Class;" =>
                        {
                            Opcode::Invokestatic(member_ref("pumpkin/library/Classes", "forName", "(Ljava/lang/String;)Ljava/lang/Class;"))
                        }
                        Opcode::Getfield(field) | Opcode::Putfield(field) | Opcode::Getstatic(field) | Opcode::Putstatic(field)
                            if retype(&field.name_and_type.descriptor) != field.name_and_type.descriptor =>
                        {
                            let retyped = member_ref(&field.class_name, &field.name_and_type.name, &retype(&field.name_and_type.descriptor));
                            match &*opcode {
                                Opcode::Getfield(_) => Opcode::Getfield(retyped),
                                Opcode::Putfield(_) => Opcode::Putfield(retyped),
                                Opcode::Getstatic(_) => Opcode::Getstatic(retyped),
                                _ => Opcode::Putstatic(retyped),
                            }
                        }
                        _ => continue,
                    };
                    *opcode = replacement;
                    used = true;
                }
            }
        }
    }
    used
}

/// `new String(bytes)` and `C.class.getPackage().getName()` in a JAR's classes become the
/// library's `Classes.fromBytes` and `Classes.packageOf`, as bStats checks its package. Whether
/// any class uses one.
pub(super) fn byte_strings(parsed: &mut [ClassFile<'_>]) -> bool {
    const CLASSES: &str = "pumpkin/library/Classes";
    let mut used = false;
    for class in parsed
        .iter_mut()
        .filter(|class| !class.this_class.starts_with("pumpkin/library/"))
    {
        for method in &mut class.methods {
            let Some(code) = code_of(method) else {
                continue;
            };
            for bytecode in code.bytecode.iter_mut() {
                let ops = &mut bytecode.opcodes;
                for at in 0..ops.len() {
                    let rewritten_ctor = match &ops[at].1 {
                        Opcode::Invokespecial(call)
                            if call.class_name == "java/lang/String" && call.name_and_type.name == "<init>" =>
                        {
                            match call.name_and_type.descriptor.as_ref() {
                                "([B)V" => Some(("fromBytes", "([B)Ljava/lang/String;")),
                                "([C)V" => Some(("fromChars", "([C)Ljava/lang/String;")),
                                "([CII)V" => Some(("fromCharsRange", "([CII)Ljava/lang/String;")),
                                _ => None,
                            }
                        }
                        _ => None,
                    };
                    if let Some((helper, descriptor)) = rewritten_ctor {
                        // The nearest `new String; dup` before it, whose object the call fills.
                        let Some(start) = (1..at).rev().find(|&before| {
                            matches!(&ops[before - 1].1, Opcode::New(name) if name == "java/lang/String")
                                && matches!(ops[before].1, Opcode::Dup)
                        }) else {
                            continue;
                        };
                        ops[start - 1].1 = Opcode::Nop;
                        ops[start].1 = Opcode::Nop;
                        ops[at].1 = Opcode::Invokestatic(member_ref(CLASSES, helper, descriptor));
                        used = true;
                    }
                    let package = at + 1 < ops.len()
                        && matches!(&ops[at].1, Opcode::Invokevirtual(call)
                            if call.class_name == "java/lang/Class" && call.name_and_type.name == "getPackage")
                        && matches!(&ops[at + 1].1, Opcode::Invokevirtual(call)
                            if call.class_name == "java/lang/Package" && call.name_and_type.name == "getName");
                    if package {
                        ops[at].1 = Opcode::Invokevirtual(member_ref("java/lang/Class", "getName", "()Ljava/lang/String;"));
                        ops[at + 1].1 = Opcode::Invokestatic(member_ref(CLASSES, "packageOf", "(Ljava/lang/String;)Ljava/lang/String;"));
                        used = true;
                    }
                }
            }
        }
    }
    used
}

/// `JavaPlugin.getPlugin(C.class)` and `getProvidingPlugin(C.class)` in a plugin's classes become
/// the server's `JavaPlugin.pumpkin$plugin("C")`: a plugin's object is the server's, whose class
/// has no literal in the module.
pub(super) fn bukkit_plugin_lookups(parsed: &mut [ClassFile<'_>]) {
    for class in parsed.iter_mut() {
        for method in &mut class.methods {
            let Some(code) = code_of(method) else {
                continue;
            };
            for bytecode in code.bytecode.iter_mut() {
                let ops = &mut bytecode.opcodes;
                for at in 1..ops.len() {
                    let lookup = matches!(&ops[at].1, Opcode::Invokestatic(call)
                        if matches!(call.name_and_type.name.as_ref(), "getPlugin" | "getProvidingPlugin")
                            && call.name_and_type.descriptor == "(Ljava/lang/Class;)Lorg/bukkit/plugin/java/JavaPlugin;");
                    let (Opcode::Ldc(Loadable::ClassInfo(name)) | Opcode::LdcW(Loadable::ClassInfo(name))) = &ops[at - 1].1 else {
                        continue;
                    };
                    if !lookup {
                        continue;
                    }
                    let name = name.to_string();
                    ops[at - 1].1 = Opcode::Ldc(Loadable::LiteralConstant(LiteralConstant::String(Cow::Owned(name))));
                    ops[at].1 = Opcode::Invokestatic(member_ref(
                        "org/bukkit/plugin/java/JavaPlugin",
                        "pumpkin$plugin",
                        "(Ljava/lang/String;)Lorg/bukkit/plugin/java/JavaPlugin;",
                    ));
                }
            }
        }
    }
}

/// Fabric API's `EventFactory.createArrayBacked`, and `Event.register`/`invoker`, in a mod's
/// classes become the library's `ArrayEvent`, which keeps the listeners of an event the mod
/// defines and passes Fabric API's own events (server objects) on. The event's class literal
/// is not needed: an interface has none in the module. Whether any class made an event.
pub(super) fn array_events(parsed: &mut [ClassFile<'_>]) -> bool {
    const EVENT: &str = "pumpkin/library/ArrayEvent";
    // Without an event of the mods' own, their `register` and `invoker` calls stay the server's.
    let makes = parsed.iter().any(|class| {
        class.methods.iter().any(|method| {
            super::unique_code_body(method)
                .ok()
                .and_then(|body| body.bytecode.as_ref())
                .is_some_and(|code| {
                    code.opcodes.iter().any(|(_, opcode)| matches!(opcode, Opcode::Invokestatic(call)
                        if call.class_name == "net/fabricmc/fabric/api/event/EventFactory"
                            && call.name_and_type.name == "createArrayBacked"))
                })
        })
    });
    if !makes {
        return false;
    }
    let mut made = false;
    for class in parsed
        .iter_mut()
        .filter(|class| !class.this_class.starts_with("pumpkin/library/"))
    {
        for method in &mut class.methods {
            let Some(code) = code_of(method) else {
                continue;
            };
            for bytecode in code.bytecode.iter_mut() {
                for at in 0..bytecode.opcodes.len() {
                    let replacement = match &bytecode.opcodes[at].1 {
                        Opcode::Invokestatic(call)
                            if call.class_name == "net/fabricmc/fabric/api/event/EventFactory"
                                && call.name_and_type.name == "createArrayBacked" =>
                        {
                            let descriptor = match call.name_and_type.descriptor.as_ref() {
                                "(Ljava/lang/Class;Ljava/util/function/Function;)Lnet/fabricmc/fabric/api/event/Event;" => {
                                    "(Ljava/lang/Object;Ljava/util/function/Function;)Ljava/lang/Object;"
                                }
                                "(Ljava/lang/Class;Ljava/lang/Object;Ljava/util/function/Function;)Lnet/fabricmc/fabric/api/event/Event;" => {
                                    "(Ljava/lang/Object;Ljava/lang/Object;Ljava/util/function/Function;)Ljava/lang/Object;"
                                }
                                _ => continue,
                            };
                            // The class literal javac loads first, a few instructions back.
                            if let Some(literal) = bytecode.opcodes[at.saturating_sub(4)..at]
                                .iter_mut()
                                .find(|(_, op)| matches!(op, Opcode::Ldc(Loadable::ClassInfo(_)) | Opcode::LdcW(Loadable::ClassInfo(_))))
                            {
                                literal.1 = Opcode::AconstNull;
                            }
                            made = true;
                            member_ref(EVENT, "create", descriptor)
                        }
                        Opcode::Invokevirtual(call)
                            if call.class_name == "net/fabricmc/fabric/api/event/Event" =>
                        {
                            match (call.name_and_type.name.as_ref(), call.name_and_type.descriptor.as_ref()) {
                                ("register", "(Ljava/lang/Object;)V") => {
                                    member_ref(EVENT, "register", "(Ljava/lang/Object;Ljava/lang/Object;)V")
                                }
                                ("invoker", "()Ljava/lang/Object;") => {
                                    member_ref(EVENT, "invoker", "(Ljava/lang/Object;)Ljava/lang/Object;")
                                }
                                _ => continue,
                            }
                        }
                        _ => continue,
                    };
                    bytecode.opcodes[at].1 = Opcode::Invokestatic(replacement);
                }
            }
        }
    }
    made
}

/// NeoForge's `Builder.defineEnum(path, default)` in a mod's classes becomes the library's
/// `ConfigEnums.define`, which gives the server's builder the enum's constants and names.
/// Whether any class defines one.
pub(super) fn config_enums(parsed: &mut [ClassFile<'_>]) -> bool {
    const BUILDER: &str = "net/neoforged/neoforge/common/ModConfigSpec$Builder";
    let mut used = false;
    for class in parsed
        .iter_mut()
        .filter(|class| !class.this_class.starts_with("pumpkin/library/"))
    {
        for method in &mut class.methods {
            let Some(code) = code_of(method) else {
                continue;
            };
            for bytecode in code.bytecode.iter_mut() {
                for (_, opcode) in &mut bytecode.opcodes {
                    let Opcode::Invokevirtual(call) = &*opcode else {
                        continue;
                    };
                    if call.class_name == BUILDER
                        && call.name_and_type.name == "defineEnum"
                        && call.name_and_type.descriptor
                            == "(Ljava/lang/String;Ljava/lang/Enum;)Lnet/neoforged/neoforge/common/ModConfigSpec$EnumValue;"
                    {
                        *opcode = Opcode::Invokestatic(member_ref(
                            "pumpkin/library/ConfigEnums",
                            "define",
                            "(Lnet/neoforged/neoforge/common/ModConfigSpec$Builder;Ljava/lang/String;Ljava/lang/Enum;)Lnet/neoforged/neoforge/common/ModConfigSpec$EnumValue;",
                        ));
                        used = true;
                    }
                }
            }
        }
    }
    used
}

fn is_no_arg_new_instance(opcodes: &[(usize, Opcode<'_>)], i: usize) -> bool {
    if i + 6 > opcodes.len() {
        return false;
    }
    let Opcode::Iconst0 = opcodes[i].1 else { return false };
    let Opcode::Anewarray(ObjectArrayType::BinaryName(class_arr)) = &opcodes[i + 1].1 else { return false };
    if class_arr != "java/lang/Class" {
        return false;
    }
    let Opcode::Invokevirtual(get_ctor) = &opcodes[i + 2].1 else { return false };
    if get_ctor.class_name != "java/lang/Class"
        || !matches!(get_ctor.name_and_type.name.as_ref(), "getConstructor" | "getDeclaredConstructor")
        || get_ctor.name_and_type.descriptor != "([Ljava/lang/Class;)Ljava/lang/reflect/Constructor;"
    {
        return false;
    }
    let Opcode::Iconst0 = opcodes[i + 3].1 else { return false };
    let Opcode::Anewarray(ObjectArrayType::BinaryName(obj_arr)) = &opcodes[i + 4].1 else { return false };
    if obj_arr != "java/lang/Object" {
        return false;
    }
    let Opcode::Invokevirtual(new_inst) = &opcodes[i + 5].1 else { return false };
    new_inst.class_name == "java/lang/reflect/Constructor"
        && new_inst.name_and_type.name == "newInstance"
        && new_inst.name_and_type.descriptor == "([Ljava/lang/Object;)Ljava/lang/Object;"
}

/// `type.getConstructor(A.class, B.class).newInstance(a, b)` whose parameter classes are literals:
/// where both calls are and the constructor's descriptor. The constructor stays on the stack.
fn literal_constructors(opcodes: &[(usize, Opcode<'_>)]) -> Vec<(usize, usize, String)> {
    let mut found = Vec::new();
    let mut parameters: Option<(usize, String)> = None;
    let mut pending: Option<(usize, String)> = None;
    for (i, (_, opcode)) in opcodes.iter().enumerate() {
        match opcode {
            Opcode::Anewarray(ObjectArrayType::BinaryName(class)) if class == "java/lang/Class" => {
                let length = match i.checked_sub(1).map(|before| &opcodes[before].1) {
                    Some(Opcode::Iconst0) => 0,
                    Some(Opcode::Iconst1) => 1,
                    Some(Opcode::Iconst2) => 2,
                    Some(Opcode::Iconst3) => 3,
                    _ => {
                        parameters = None;
                        continue;
                    }
                };
                parameters = Some((length, String::new()));
            }
            Opcode::Ldc(Loadable::ClassInfo(name)) | Opcode::LdcW(Loadable::ClassInfo(name)) => {
                if let Some((left, types)) = &mut parameters {
                    if *left == 0 || name.starts_with('[') {
                        parameters = None;
                    } else {
                        *left -= 1;
                        types.push_str(&format!("L{name};"));
                    }
                }
            }
            Opcode::Invokevirtual(call)
                if call.class_name == "java/lang/Class"
                    && matches!(call.name_and_type.name.as_ref(), "getConstructor" | "getDeclaredConstructor") =>
            {
                pending = parameters.take().filter(|(left, _)| *left == 0).map(|(_, types)| (i, format!("({types})V")));
            }
            Opcode::Invokevirtual(call)
                if call.class_name == "java/lang/reflect/Constructor" && call.name_and_type.name == "newInstance" =>
            {
                if let Some((at, descriptor)) = pending.take() {
                    found.push((at, i, descriptor));
                }
            }
            _ => {}
        }
    }
    found
}

/// The method of `Classes` that runs the constructors of `descriptor`.
fn constructor_helper(descriptor: &str) -> String {
    let types: Vec<String> = descriptor[1..descriptor.len() - 2]
        .split_terminator(';')
        .map(|name| name[1..].replace('/', "_"))
        .collect();
    format!("newWith${}", types.join("$"))
}

/// `Class.cast` and `Class.isInstance` in a mod's classes become the library's `Classes`, whose
/// `isInstance` gets a body here: `if (type == C.class) return value instanceof C;` for each
/// class of the JARs that a class literal names, then the unsupported `unknown`. Also rewrites
/// 0-argument `Class.getConstructor().newInstance()` and `getDeclaredConstructor().newInstance()`
/// into `Classes.newNoArg(Class)` over literal plain classes with a 0-arg constructor, and those of
/// `literal_constructors` into a method for each parameter list, over the literal classes with
/// such a constructor: there the class itself stands for the constructor. Whether
/// any class called them (the caller adds `Classes` first when so; see `uses_class_casts`).
pub(super) fn class_casts(parsed: &mut [ClassFile<'_>], host: &BTreeSet<String>) {
    const CLASSES: &str = "pumpkin/library/Classes";
    const NEW_DESC: &str = "(Ljava/lang/Class;)Ljava/lang/Object;";
    const CHUNK: usize = 64;
    const CONSTRUCTOR_DESC: &str = "(Ljava/lang/Class;[Ljava/lang/Class;)Ljava/lang/Class;";
    const NEW_WITH_DESC: &str = "(Ljava/lang/Class;[Ljava/lang/Object;)Ljava/lang/Object;";
    // An interface has no `Class` object in the module: a cast to one stays unsupported. A
    // server class's literal is the module's too, and its test the server's `instanceof`.
    let mut defined: BTreeSet<String> = parsed
        .iter()
        .filter(|class| !class.this_class.starts_with("pumpkin/library/"))
        .filter(|class| !class.access_flags.contains(cafebabe::ClassAccessFlags::INTERFACE))
        .map(|class| class.this_class.to_string())
        .collect();
    defined.extend(host.iter().cloned());
    let class_meta: HashMap<String, (Option<String>, bool, BTreeSet<String>)> = parsed
        .iter()
        .filter(|class| !class.this_class.starts_with("pumpkin/library/"))
        .map(|class| {
            let super_class = class.super_class.as_ref().map(ToString::to_string);
            let non_concrete = class
                .access_flags
                .intersects(cafebabe::ClassAccessFlags::INTERFACE | cafebabe::ClassAccessFlags::ABSTRACT);
            let constructors = class
                .methods
                .iter()
                .filter(|method| method.name == "<init>")
                .map(|method| method.descriptor.to_string())
                .collect();
            (class.this_class.to_string(), (super_class, non_concrete, constructors))
        })
        .collect();
    let is_plain_concrete = |start: &str, constructor: &str| -> bool {
        let Some((_, non_concrete, constructors)) = class_meta.get(start) else {
            return false;
        };
        if *non_concrete || !constructors.contains(constructor) {
            return false;
        }
        let mut current = start;
        let mut seen: BTreeSet<String> = BTreeSet::new();
        loop {
            if host.contains(current) || !seen.insert(current.to_owned()) {
                return false;
            }
            let Some((parent, _, _)) = class_meta.get(current) else {
                return false;
            };
            match parent.as_deref() {
                None | Some("java/lang/Object" | "java/lang/Enum" | "java/lang/Record") => return true,
                Some(next) => current = next,
            }
        }
    };
    let mut literals: BTreeSet<String> = BTreeSet::new();
    let mut used_new_no_arg = false;
    let mut signatures: BTreeSet<String> = BTreeSet::new();
    for class in parsed
        .iter_mut()
        .filter(|class| !class.this_class.starts_with("pumpkin/library/"))
    {
        for method in &mut class.methods {
            let Some(code) = code_of(method) else {
                continue;
            };
            for bytecode in code.bytecode.iter_mut() {
                for (constructor, instance, descriptor) in literal_constructors(&bytecode.opcodes) {
                    if constructor >= 2 && is_no_arg_new_instance(&bytecode.opcodes, constructor - 2) {
                        continue;
                    }
                    bytecode.opcodes[constructor].1 =
                        Opcode::Invokestatic(member_ref(CLASSES, "constructor", CONSTRUCTOR_DESC));
                    bytecode.opcodes[instance].1 =
                        Opcode::Invokestatic(member_ref(CLASSES, &constructor_helper(&descriptor), NEW_WITH_DESC));
                    signatures.insert(descriptor);
                }
                let mut i = 0;
                while i < bytecode.opcodes.len() {
                    if is_no_arg_new_instance(&bytecode.opcodes, i) {
                        used_new_no_arg = true;
                        bytecode.opcodes[i].1 = Opcode::Invokestatic(member_ref(CLASSES, "newNoArg", NEW_DESC));
                        for k in 1..6 {
                            bytecode.opcodes[i + k].1 = Opcode::Nop;
                        }
                        i += 6;
                        continue;
                    }
                    // `type.isAssignableFrom(object.getClass())` is `type.isInstance(object)`.
                    if i > 0
                        && let (Opcode::Invokevirtual(of), Opcode::Invokevirtual(call)) =
                            (&bytecode.opcodes[i - 1].1, &bytecode.opcodes[i].1)
                        && of.name_and_type.name == "getClass"
                        && of.name_and_type.descriptor == "()Ljava/lang/Class;"
                        && call.class_name == "java/lang/Class"
                        && call.name_and_type.name == "isAssignableFrom"
                    {
                        bytecode.opcodes[i - 1].1 = Opcode::Nop;
                        bytecode.opcodes[i].1 =
                            Opcode::Invokestatic(member_ref(CLASSES, "isInstance", "(Ljava/lang/Class;Ljava/lang/Object;)Z"));
                    }
                    let opcode = &mut bytecode.opcodes[i].1;
                    match &*opcode {
                        Opcode::Ldc(Loadable::ClassInfo(name)) | Opcode::LdcW(Loadable::ClassInfo(name))
                            if defined.contains(name.as_ref()) =>
                        {
                            literals.insert(name.to_string());
                        }
                        Opcode::Invokevirtual(call) if call.class_name == "java/lang/Class" => {
                            let replacement = match (
                                call.name_and_type.name.as_ref(),
                                call.name_and_type.descriptor.as_ref(),
                            ) {
                                ("cast", "(Ljava/lang/Object;)Ljava/lang/Object;") => {
                                    ("cast", "(Ljava/lang/Class;Ljava/lang/Object;)Ljava/lang/Object;")
                                }
                                ("isInstance", "(Ljava/lang/Object;)Z") => {
                                    ("isInstance", "(Ljava/lang/Class;Ljava/lang/Object;)Z")
                                }
                                ("newInstance", "()Ljava/lang/Object;") => {
                                    used_new_no_arg = true;
                                    ("newNoArg", NEW_DESC)
                                }
                                _ => {
                                    i += 1;
                                    continue;
                                }
                            };
                            *opcode = Opcode::Invokestatic(member_ref(CLASSES, replacement.0, replacement.1));
                        }
                        _ => {}
                    }
                    i += 1;
                }
            }
        }
    }
    let Some(target) = parsed.iter_mut().find(|class| *class.this_class == *CLASSES) else {
        return;
    };
    let mut ops: Vec<Opcode<'static>> = Vec::new();
    for class in &literals {
        ops.push(Opcode::Aload(0));
        ops.push(Opcode::LdcW(Loadable::ClassInfo(Cow::Owned(class.clone()))));
        // Past the test and its return: the jump, two loads, `instanceof` and `ireturn`.
        ops.push(Opcode::IfAcmpne(4 * STEP as i32));
        ops.push(Opcode::Aload(1));
        ops.push(Opcode::Instanceof(ObjectArrayType::BinaryName(Cow::Owned(class.clone()))));
        ops.push(Opcode::Ireturn);
    }
    ops.extend([
        Opcode::Aload(0),
        Opcode::Aload(1),
        Opcode::Invokestatic(member_ref(
            CLASSES,
            "unknown",
            "(Ljava/lang/Class;Ljava/lang/Object;)Z",
        )),
        Opcode::Ireturn,
    ]);
    for method in &mut target.methods {
        if method.name == "isInstance" {
            method.attributes = vec![code_attribute(ops.clone(), 2)];
        }
    }
    for signature in &signatures {
        let types: Vec<&str> = signature[1..signature.len() - 2].split_terminator(';').map(|name| &name[1..]).collect();
        let mut ops: Vec<Opcode<'static>> = Vec::new();
        for class in literals.iter().filter(|name| is_plain_concrete(name, signature)) {
            ops.extend([
                Opcode::Aload(0),
                Opcode::LdcW(Loadable::ClassInfo(Cow::Owned(class.clone()))),
                Opcode::IfAcmpne(((5 + 4 * types.len()) * STEP) as i32),
                Opcode::New(Cow::Owned(class.clone())),
                Opcode::Dup,
            ]);
            for (index, name) in types.iter().enumerate() {
                ops.extend([
                    Opcode::Aload(1),
                    [Opcode::Iconst0, Opcode::Iconst1, Opcode::Iconst2][index].clone(),
                    Opcode::Aaload,
                    Opcode::Checkcast(ObjectArrayType::BinaryName(Cow::Owned((*name).to_owned()))),
                ]);
            }
            ops.extend([Opcode::Invokespecial(member_ref(class, "<init>", signature)), Opcode::Areturn]);
        }
        // One that another parameter list makes has no such constructor, which the mod catches.
        const MISSING: &str = "java/lang/NoSuchMethodException";
        for class in literals.iter().filter(|name| {
            !is_plain_concrete(name, signature) && signatures.iter().any(|other| is_plain_concrete(name, other))
        }) {
            ops.extend([
                Opcode::Aload(0),
                Opcode::LdcW(Loadable::ClassInfo(Cow::Owned(class.clone()))),
                Opcode::IfAcmpne((5 * STEP) as i32),
                Opcode::New(Cow::Borrowed(MISSING)),
                Opcode::Dup,
                Opcode::Invokespecial(member_ref(MISSING, "<init>", "()V")),
                Opcode::Athrow,
            ]);
        }
        ops.extend([
            Opcode::Aload(0),
            Opcode::Invokestatic(member_ref(CLASSES, "unknownNew", NEW_DESC)),
            Opcode::Areturn,
        ]);
        if let Some(descriptor) = method_descriptor(NEW_WITH_DESC) {
            target.methods.push(MethodInfo {
                access_flags: MethodAccessFlags::PUBLIC | MethodAccessFlags::STATIC | MethodAccessFlags::SYNTHETIC,
                name: Cow::Owned(constructor_helper(signature)),
                descriptor,
                attributes: vec![code_attribute(ops, 2)],
            });
        }
    }
    if used_new_no_arg {
        let eligible: Vec<String> = literals
            .iter()
            .filter(|name| is_plain_concrete(name, "()V"))
            .cloned()
            .collect();
        let build_new_entries = |chunk: &[String]| {
            let mut chunk_ops = Vec::new();
            for class in chunk {
                chunk_ops.extend([
                    Opcode::Aload(0),
                    Opcode::LdcW(Loadable::ClassInfo(Cow::Owned(class.clone()))),
                    Opcode::IfAcmpne((5 * STEP) as i32),
                    Opcode::New(Cow::Owned(class.clone())),
                    Opcode::Dup,
                    Opcode::Invokespecial(member_ref(class, "<init>", "()V")),
                    Opcode::Areturn,
                ]);
            }
            chunk_ops
        };
        let fallback_new = [
            Opcode::Aload(0),
            Opcode::Invokestatic(member_ref(CLASSES, "unknownNew", NEW_DESC)),
            Opcode::Areturn,
        ];
        let mut extra_methods: Vec<MethodInfo<'static>> = Vec::new();
        let new_ops = if eligible.len() > CHUNK {
            let mut dispatch = Vec::new();
            for (chunk_idx, chunk) in eligible.chunks(CHUNK).enumerate() {
                let helper = format!("newNoArg${chunk_idx}");
                let mut helper_ops = build_new_entries(chunk);
                helper_ops.extend([Opcode::AconstNull, Opcode::Areturn]);
                if let Some(descriptor) = method_descriptor(NEW_DESC) {
                    extra_methods.push(MethodInfo {
                        access_flags: MethodAccessFlags::PUBLIC | MethodAccessFlags::STATIC | MethodAccessFlags::SYNTHETIC,
                        name: Cow::Owned(helper.clone()),
                        descriptor,
                        attributes: vec![code_attribute(helper_ops, 1)],
                    });
                }
                dispatch.extend([
                    Opcode::Aload(0),
                    Opcode::Invokestatic(member_ref(CLASSES, &helper, NEW_DESC)),
                    Opcode::Dup,
                    Opcode::Ifnull((2 * STEP) as i32),
                    Opcode::Areturn,
                    Opcode::Pop,
                ]);
            }
            dispatch.extend(fallback_new);
            dispatch
        } else {
            let mut direct = build_new_entries(&eligible);
            direct.extend(fallback_new);
            direct
        };
        if let Some(method) = target.methods.iter_mut().find(|method| method.name == "newNoArg") {
            method.attributes = vec![code_attribute(new_ops, 1)];
        }
        target.methods.extend(extra_methods);
    }
}

/// Whether a mod's class calls `Class.cast`, `Class.isInstance`, or 0-arg `Class.getConstructor().newInstance()`.
pub(super) fn uses_class_casts(parsed: &[ClassFile<'_>]) -> bool {
    parsed.iter().filter(|class| !class.this_class.starts_with("pumpkin/library/")).any(|class| {
        class.methods.iter().any(|method| {
            super::unique_code_body(method)
                .ok()
                .and_then(|body| body.bytecode.as_ref())
                .is_some_and(|code| {
                    code.opcodes.iter().enumerate().any(|(i, (_, opcode))| {
                        is_no_arg_new_instance(&code.opcodes, i)
                            || matches!(opcode, Opcode::Invokevirtual(call)
                                if call.class_name == "java/lang/Class"
                                    && (matches!(call.name_and_type.name.as_ref(), "cast" | "isInstance" | "getConstructor" | "getDeclaredConstructor")
                                        || (call.name_and_type.name == "newInstance"
                                            && call.name_and_type.descriptor == "()Ljava/lang/Object;")))
                    })
                })
        })
    })
}

/// `java.util.regex` in a mod's classes becomes the library's `Regex` and `RegexMatcher`, and
/// `String.matches`, `replaceFirst` and `replaceAll` their statics. Whether any class uses them.
pub(super) fn regex_calls(parsed: &mut [ClassFile<'_>]) -> bool {
    const REGEX: &str = "pumpkin/library/Regex";
    const MATCHER: &str = "pumpkin/library/RegexMatcher";
    let retype = |descriptor: &str| {
        descriptor
            .replace("Ljava/util/regex/Pattern;", &format!("L{REGEX};"))
            .replace("Ljava/util/regex/Matcher;", &format!("L{MATCHER};"))
            .replace("Ljava/util/regex/MatchResult;", &format!("L{MATCHER};"))
    };
    let mut used = false;
    for class in parsed
        .iter_mut()
        .filter(|class| !class.this_class.starts_with("pumpkin/library/"))
    {
        for method in &mut class.methods {
            let Some(code) = code_of(method) else {
                continue;
            };
            for bytecode in code.bytecode.iter_mut() {
                for (_, opcode) in &mut bytecode.opcodes {
                    let replacement = match &*opcode {
                        Opcode::Invokestatic(call) if call.class_name == "java/util/regex/Pattern" => {
                            Some(Opcode::Invokestatic(member_ref(
                                REGEX,
                                &call.name_and_type.name,
                                &retype(&call.name_and_type.descriptor),
                            )))
                        }
                        Opcode::Invokevirtual(call) if call.class_name == "java/util/regex/Pattern" => {
                            let descriptor = retype(&call.name_and_type.descriptor).replacen('(', &format!("(L{REGEX};"), 1);
                            Some(Opcode::Invokestatic(member_ref(REGEX, &call.name_and_type.name, &descriptor)))
                        }
                        Opcode::Invokestatic(call) if call.class_name == "java/util/regex/Matcher" => {
                            Some(Opcode::Invokestatic(member_ref(
                                MATCHER,
                                &call.name_and_type.name,
                                &retype(&call.name_and_type.descriptor),
                            )))
                        }
                        Opcode::Invokevirtual(call) if call.class_name == "java/util/regex/Matcher" => {
                            Some(Opcode::Invokevirtual(member_ref(
                                MATCHER,
                                &call.name_and_type.name,
                                &retype(&call.name_and_type.descriptor),
                            )))
                        }
                        Opcode::Invokevirtual(call)
                            if call.class_name == "java/lang/String"
                                && matches!(
                                    (call.name_and_type.name.as_ref(), call.name_and_type.descriptor.as_ref()),
                                    ("matches", "(Ljava/lang/String;)Z")
                                        | ("replaceFirst" | "replaceAll", "(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;")
                                ) =>
                        {
                            let descriptor = call.name_and_type.descriptor.replacen('(', "(Ljava/lang/String;", 1);
                            Some(Opcode::Invokestatic(member_ref(REGEX, &call.name_and_type.name, &descriptor)))
                        }
                        // `MatchResult`, which `Matcher` implements (Kotlin's `MatcherMatchResult`
                        // keeps one): the matcher or its `toMatchResult` snapshot.
                        Opcode::Invokeinterface(call, _) if call.class_name == "java/util/regex/MatchResult" => {
                            Some(Opcode::Invokevirtual(member_ref(
                                MATCHER,
                                &call.name_and_type.name,
                                &retype(&call.name_and_type.descriptor),
                            )))
                        }
                        Opcode::Checkcast(ObjectArrayType::BinaryName(name)) if name.as_ref() == "java/util/regex/MatchResult" => {
                            Some(Opcode::Checkcast(ObjectArrayType::BinaryName(Cow::Borrowed(MATCHER))))
                        }
                        Opcode::Checkcast(ObjectArrayType::BinaryName(name))
                            if matches!(name.as_ref(), "java/util/regex/Pattern" | "java/util/regex/Matcher") =>
                        {
                            let to = if name.as_ref() == "java/util/regex/Pattern" { REGEX } else { MATCHER };
                            Some(Opcode::Checkcast(ObjectArrayType::BinaryName(Cow::Borrowed(to))))
                        }
                        _ => None,
                    };
                    if let Some(replacement) = replacement {
                        *opcode = replacement;
                        used = true;
                    }
                }
                // `String.split` of a constant pattern that is no literal, which the frontend's
                // own split does not take: the model's, as `Pattern.split`.
                for at in 1..bytecode.opcodes.len() {
                    let pattern = match &bytecode.opcodes[at - 1].1 {
                        Opcode::Ldc(Loadable::LiteralConstant(LiteralConstant::String(text)))
                        | Opcode::LdcW(Loadable::LiteralConstant(LiteralConstant::String(text))) => text,
                        _ => continue,
                    };
                    let literal = !pattern.contains(['.', '$', '|', '(', ')', '[', '{', '^', '?', '*', '+', '\\']);
                    let Opcode::Invokevirtual(call) = &bytecode.opcodes[at].1 else { continue };
                    if literal
                        || call.class_name != "java/lang/String"
                        || call.name_and_type.name != "split"
                        || !matches!(
                            call.name_and_type.descriptor.as_ref(),
                            "(Ljava/lang/String;)[Ljava/lang/String;" | "(Ljava/lang/String;I)[Ljava/lang/String;"
                        )
                    {
                        continue;
                    }
                    let descriptor = call.name_and_type.descriptor.replacen('(', "(Ljava/lang/String;", 1);
                    bytecode.opcodes[at].1 = Opcode::Invokestatic(member_ref(REGEX, "split", &descriptor));
                    used = true;
                }
            }
        }
    }
    used
}

/// `Files.newDirectoryStream(dir, glob)` in a mod's classes becomes the library's
/// `DirectoryListing.of`, which iterates in the module what the server lists, and
/// `File.listFiles` its `files`. Whether any class calls them.
pub(super) fn directory_streams(parsed: &mut [ClassFile<'_>]) -> bool {
    let mut used = false;
    for class in parsed
        .iter_mut()
        .filter(|class| !class.this_class.starts_with("pumpkin/library/"))
    {
        for method in &mut class.methods {
            let Some(code) = code_of(method) else {
                continue;
            };
            for bytecode in code.bytecode.iter_mut() {
                for (_, opcode) in &mut bytecode.opcodes {
                    if matches!(&*opcode, Opcode::Invokestatic(call)
                        if call.class_name == "java/nio/file/Files"
                            && call.name_and_type.name == "newDirectoryStream"
                            && call.name_and_type.descriptor
                                == "(Ljava/nio/file/Path;Ljava/lang/String;)Ljava/nio/file/DirectoryStream;")
                    {
                        *opcode = Opcode::Invokestatic(member_ref(
                            "pumpkin/library/DirectoryListing",
                            "of",
                            "(Ljava/nio/file/Path;Ljava/lang/String;)Ljava/nio/file/DirectoryStream;",
                        ));
                        used = true;
                    }
                    // `File.listFiles()` and `listFiles(FileFilter)`: the filter runs in the module.
                    let listed = match &*opcode {
                        Opcode::Invokevirtual(call)
                            if call.class_name == "java/io/File" && call.name_and_type.name == "listFiles" =>
                        {
                            match &*call.name_and_type.descriptor {
                                "()[Ljava/io/File;" => Some("(Ljava/io/File;)[Ljava/io/File;"),
                                "(Ljava/io/FileFilter;)[Ljava/io/File;" => {
                                    Some("(Ljava/io/File;Ljava/io/FileFilter;)[Ljava/io/File;")
                                }
                                _ => None,
                            }
                        }
                        _ => None,
                    };
                    if let Some(descriptor) = listed {
                        *opcode = Opcode::Invokestatic(member_ref(
                            "pumpkin/library/DirectoryListing",
                            "files",
                            descriptor,
                        ));
                        used = true;
                    }
                }
            }
        }
    }
    used
}

/// `Class.getResourceAsStream(String)` and `Files.copy(InputStream, Path, CopyOption...)`
/// route through `pumpkin/library/HostStreams` so large resources and ZIP entries stream on the
/// host without materializing inside the module arena. Whether any class calls them.
pub(super) fn stream_calls(parsed: &mut [ClassFile<'_>]) -> bool {
    let mut used = false;
    for class in parsed
        .iter_mut()
        .filter(|class| !class.this_class.starts_with("pumpkin/library/"))
    {
        for method in &mut class.methods {
            let Some(code) = code_of(method) else {
                continue;
            };
            for bytecode in code.bytecode.iter_mut() {
                for (_, opcode) in &mut bytecode.opcodes {
                    match &*opcode {
                        Opcode::Invokevirtual(call)
                            if call.class_name == "java/lang/Class"
                                && call.name_and_type.name == "getResourceAsStream"
                                && call.name_and_type.descriptor
                                    == "(Ljava/lang/String;)Ljava/io/InputStream;" =>
                        {
                            *opcode = Opcode::Invokestatic(member_ref(
                                "pumpkin/library/HostStreams",
                                "getResourceAsStream",
                                "(Ljava/lang/Class;Ljava/lang/String;)Ljava/io/InputStream;",
                            ));
                            used = true;
                        }
                        Opcode::Invokestatic(call)
                            if call.class_name == "java/nio/file/Files"
                                && call.name_and_type.name == "copy"
                                && call.name_and_type.descriptor
                                    == "(Ljava/io/InputStream;Ljava/nio/file/Path;[Ljava/nio/file/CopyOption;)J" =>
                        {
                            *opcode = Opcode::Invokestatic(member_ref(
                                "pumpkin/library/HostStreams",
                                "copy",
                                "(Ljava/io/InputStream;Ljava/nio/file/Path;[Ljava/nio/file/CopyOption;)J",
                            ));
                            used = true;
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    used
}

/// The method that makes an object of a hosted class whose constructor compiles.
pub(crate) const HOSTED_NEW: &str = "pumpkin$new";
/// The call a hosted class's constructor makes to its server superclass's.
pub(crate) const HOSTED_SUPER: &str = "pumpkin$super";

/// A NeoForge mod's class that extends a server class and whose constructor does more than call
/// its superclass's, as a block that registers its default state: `new C` becomes
/// `C.pumpkin$new()`, which the server answers with an object of class `C` whose kind its
/// nearest server superclass (the result type) tells, and the constructors then run compiled on
/// it. Their `super(...)` to the server class becomes `this.pumpkin$super(...)`, which the server
/// answers by initialising the object as that constructor would.
pub(super) fn hosted_constructors(
    parsed: &mut [ClassFile<'_>],
    host: &BTreeSet<String>,
    server_mixins: &BTreeSet<String>,
) {
    let hosted = super::host::hosted_classes(parsed, host, server_mixins, true);
    let constructible = super::host::constructible(parsed, &hosted, true);
    let parents: HashMap<String, String> = parsed
        .iter()
        .filter_map(|class| Some((class.this_class.to_string(), class.super_class.as_deref()?.to_owned())))
        .collect();
    // Each such class and its nearest server superclass.
    let made: HashMap<String, String> = hosted
        .iter()
        .filter(|class| !constructible.contains(*class) && !server_mixins.contains(*class))
        .filter_map(|class| {
            let mut current = parents.get(class)?;
            while !host.contains(current) {
                current = parents.get(current)?;
            }
            Some((class.clone(), current.clone()))
        })
        .collect();
    // A static a hosted class inherits from its server superclass, as a block's `FACING`.
    let declared: BTreeSet<(String, String)> = parsed
        .iter()
        .flat_map(|class| class.fields.iter().map(|field| (class.this_class.to_string(), field.name.to_string())))
        .collect();
    let server_owner = |owner: &str, field: &str| -> Option<String> {
        if !hosted.contains(owner) {
            return None;
        }
        let mut current = owner.to_owned();
        while !host.contains(&current) {
            if declared.contains(&(current.clone(), field.to_owned())) {
                return None;
            }
            current = parents.get(&current)?.clone();
        }
        Some(current)
    };
    for class in parsed.iter_mut() {
        for method in &mut class.methods {
            let Some(code) = code_of(method) else {
                continue;
            };
            for bytecode in code.bytecode.iter_mut() {
                for (_, op) in bytecode.opcodes.iter_mut() {
                    if let Opcode::Getstatic(field) = &*op
                        && let Some(owner) = server_owner(&field.class_name, &field.name_and_type.name)
                    {
                        *op = Opcode::Getstatic(member_ref(&owner, &field.name_and_type.name, &field.name_and_type.descriptor));
                    }
                }
            }
        }
    }
    if made.is_empty() {
        return;
    }
    for class in parsed.iter_mut() {
        let this = class.this_class.to_string();
        let server_parent = made
            .get(&this)
            .filter(|_| parents.get(&this).is_some_and(|parent| host.contains(parent)))
            .cloned();
        for method in &mut class.methods {
            let constructor = method.name == "<init>";
            let Some(code) = code_of(method) else {
                continue;
            };
            for bytecode in code.bytecode.iter_mut() {
                // Objects of the server class made inside a constructor are not `this`.
                let mut pending = 0_usize;
                for (_, op) in bytecode.opcodes.iter_mut() {
                    let replacement = match &*op {
                        Opcode::New(name) if made.contains_key(name.as_ref()) => Some(Opcode::Invokestatic(
                            member_ref(name, HOSTED_NEW, &format!("()L{};", made[name.as_ref()])),
                        )),
                        Opcode::New(name) if server_parent.as_deref() == Some(name.as_ref()) => {
                            pending += 1;
                            None
                        }
                        Opcode::Invokespecial(call)
                            if constructor
                                && call.name_and_type.name == "<init>"
                                && server_parent.as_deref() == Some(call.class_name.as_ref()) =>
                        {
                            if pending > 0 {
                                pending -= 1;
                                None
                            } else {
                                Some(Opcode::Invokevirtual(member_ref(
                                    &this,
                                    HOSTED_SUPER,
                                    &call.name_and_type.descriptor,
                                )))
                            }
                        }
                        _ => None,
                    };
                    if let Some(replacement) = replacement {
                        *op = replacement;
                    }
                }
            }
        }
    }
}

/// `new EnumMap(E.class)` becomes `new TreeMap(null)`: an enum's natural order is its
/// ordinal's, the order an `EnumMap` keeps, and both refuse a null key. Its calls go to the
/// tree, and its fields hold trees. A method with an `EnumMap` made from a class that is no literal stays as it is.
// shortcut: a key of another enum is not a `ClassCastException` until it is compared, as in an
// `EnumMap`; model the key type when a mod depends on that.
pub(super) fn enum_maps(parsed: &mut [ClassFile<'_>]) {
    const ENUM_MAP: &str = "java/util/EnumMap";
    const TREE_MAP: &str = "java/util/TreeMap";
    for class in parsed.iter_mut() {
        // Fields of type `EnumMap` hold the trees.
        for field in &mut class.fields {
            if field.descriptor.to_string() == "Ljava/util/EnumMap;"
                && let Ok(tree) = ClassName::try_from(Cow::Borrowed(TREE_MAP))
            {
                field.descriptor = cafebabe::descriptors::FieldDescriptor {
                    dimensions: 0,
                    field_type: FieldType::Object(tree),
                };
            }
        }
        for method in &mut class.methods {
            let Some(code) = code_of(method) else {
                continue;
            };
            for bytecode in code.bytecode.iter_mut() {
                let ops = &mut bytecode.opcodes;
                for (_, op) in ops.iter_mut() {
                    let retyped = match &*op {
                        Opcode::Getstatic(field)
                        | Opcode::Putstatic(field)
                        | Opcode::Getfield(field)
                        | Opcode::Putfield(field)
                            if field.name_and_type.descriptor == "Ljava/util/EnumMap;" =>
                        {
                            member_ref(&field.class_name, &field.name_and_type.name, "Ljava/util/TreeMap;")
                        }
                        _ => continue,
                    };
                    *op = match &*op {
                        Opcode::Getstatic(_) => Opcode::Getstatic(retyped),
                        Opcode::Putstatic(_) => Opcode::Putstatic(retyped),
                        Opcode::Getfield(_) => Opcode::Getfield(retyped),
                        _ => Opcode::Putfield(retyped),
                    };
                }
                let made = ops
                    .iter()
                    .filter(|(_, op)| matches!(op, Opcode::New(name) if name == ENUM_MAP))
                    .count();
                let literal_inits: Vec<usize> = (1..ops.len())
                    .filter(|&at| {
                        matches!(&ops[at].1, Opcode::Invokespecial(call)
                            if call.class_name == ENUM_MAP
                                && call.name_and_type.name == "<init>"
                                && call.name_and_type.descriptor == "(Ljava/lang/Class;)V")
                            && matches!(&ops[at - 1].1,
                                Opcode::Ldc(Loadable::ClassInfo(_)) | Opcode::LdcW(Loadable::ClassInfo(_)))
                    })
                    .collect();
                let inits = ops
                    .iter()
                    .filter(|(_, op)| matches!(op, Opcode::Invokespecial(call)
                        if call.class_name == ENUM_MAP && call.name_and_type.name == "<init>"))
                    .count();
                if made != inits || inits != literal_inits.len() {
                    continue;
                }
                for at in literal_inits {
                    ops[at - 1].1 = Opcode::AconstNull;
                    ops[at].1 = Opcode::Invokespecial(member_ref(
                        TREE_MAP,
                        "<init>",
                        "(Ljava/util/Comparator;)V",
                    ));
                }
                for (_, op) in ops.iter_mut() {
                    let replacement = match &*op {
                        Opcode::New(name) if name == ENUM_MAP => {
                            Some(Opcode::New(Cow::Borrowed(TREE_MAP)))
                        }
                        Opcode::Checkcast(ObjectArrayType::BinaryName(name)) if name == ENUM_MAP => {
                            Some(Opcode::Checkcast(ObjectArrayType::BinaryName(Cow::Borrowed(TREE_MAP))))
                        }
                        // `EnumMap.put(K, V)` erases `K` to `Enum`; the tree's takes `Object`.
                        Opcode::Invokevirtual(call) if call.class_name == ENUM_MAP => {
                            Some(Opcode::Invokevirtual(member_ref(
                                TREE_MAP,
                                &call.name_and_type.name,
                                &call.name_and_type.descriptor.replace("Ljava/lang/Enum;", "Ljava/lang/Object;"),
                            )))
                        }
                        _ => None,
                    };
                    if let Some(replacement) = replacement {
                        *op = replacement;
                    }
                }
            }
        }
    }
}

/// The static fields and methods of Minecraft's classes that give codecs, in a group whose
/// codec library is the version's own: those of `pumpkin.codecs`, each class by its simple name
/// (`$` as `_`). A server class's codec field without one there is a `HostCodec` or
/// `HostStreamCodec` of its name, which a static method made here gives.
pub(super) fn minecraft_codecs(parsed: &mut [ClassFile<'_>]) {
    const PACKAGE: &str = "pumpkin/codecs/";
    const LEVELS: [&str; 14] = [
        "net/minecraft/server/level/ServerLevel",
        "net/minecraft/world/level/BlockAndTintGetter",
        "net/minecraft/world/level/BlockGetter",
        "net/minecraft/world/level/CollisionGetter",
        "net/minecraft/world/level/CommonLevelAccessor",
        "net/minecraft/world/level/EntityGetter",
        "net/minecraft/world/level/Level",
        "net/minecraft/world/level/LevelAccessor",
        "net/minecraft/world/level/LevelHeightAccessor",
        "net/minecraft/world/level/LevelReader",
        "net/minecraft/world/level/LevelWriter",
        "net/minecraft/world/level/PathNavigationRegion",
        "net/minecraft/world/level/ServerLevelAccessor",
        "net/minecraft/world/level/WorldGenLevel",
    ];
    const TYPES: [(&str, &str, &str, &str); 3] = [
        ("Lcom/mojang/serialization/Codec;", "HostCodec", "of", "(Ljava/lang/String;)Lcom/mojang/serialization/Codec;"),
        ("Lcom/mojang/serialization/MapCodec;", "HostCodec", "mapOf", "(Ljava/lang/String;)Lcom/mojang/serialization/MapCodec;"),
        (
            "Lnet/minecraft/network/codec/StreamCodec;",
            "HostStreamCodec",
            "of",
            "(Ljava/lang/String;)Lnet/minecraft/network/codec/StreamCodec;",
        ),
    ];
    let mut fields: BTreeSet<(String, String)> = BTreeSet::new();
    let mut methods: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
    for class in parsed.iter().filter(|class| class.this_class.starts_with(PACKAGE)) {
        for field in &class.fields {
            fields.insert((class.this_class.to_string(), field.name.to_string()));
        }
        for method in &class.methods {
            if method.access_flags.contains(MethodAccessFlags::STATIC) {
                methods
                    .entry((class.this_class.to_string(), method.name.to_string()))
                    .or_default()
                    .push(method.descriptor.to_string());
            }
        }
    }
    if methods.is_empty() {
        return;
    }
    let own: BTreeSet<String> = parsed.iter().map(|class| class.this_class.to_string()).collect();
    let companion = |owner: &str| {
        let simple = owner.rsplit('/').next().unwrap_or(owner).replace('$', "_");
        format!("{PACKAGE}{simple}")
    };
    // The companion method of a call: the same parameters, after the receiver of a virtual one.
    let method = |owner: &str, name: &str, descriptor: &str, is_static: bool| -> Option<(String, String)> {
        let class = match name {
            // Inherited by whatever class the call names.
            "simpleCodec" | "propertiesCodec" => format!("{PACKAGE}Block"),
            "byNameCodec" => format!("{PACKAGE}Registry"),
            "createSerializationContext" => format!("{PACKAGE}HolderLookup_Provider"),
            // A level's queries, through whichever of its interfaces.
            _ if LEVELS.contains(&owner) => format!("{PACKAGE}Level"),
            _ => companion(owner),
        };
        if !owner.starts_with("net/minecraft/")
            && owner != "java/lang/System"
            && !(is_static && class.ends_with("/Block"))
        {
            return None;
        }
        let parameters = descriptor.strip_prefix('(')?.split_once(')')?.0;
        let found = methods.get(&(class.clone(), name.to_owned()))?.iter().find(|own| {
            let Some((theirs, _)) = own[1..].split_once(')') else { return false };
            if is_static {
                theirs == parameters
            } else {
                theirs.split_once(';').is_some_and(|(receiver, rest)| {
                    receiver.starts_with('L') && rest == parameters
                })
            }
        })?;
        Some((class, found.clone()))
    };
    let mut made: BTreeMap<String, (String, usize)> = BTreeMap::new();
    for class in parsed.iter_mut().filter(|class| !class.this_class.starts_with(PACKAGE)) {
        for one in &mut class.methods {
            let Some(code) = code_of(one) else { continue };
            for bytecode in code.bytecode.iter_mut() {
                for (_, op) in &mut bytecode.opcodes {
                    let replacement = match &*op {
                        Opcode::Getstatic(field) if field.class_name.starts_with("net/minecraft/") => {
                            let (owner, name) = (&*field.class_name, &*field.name_and_type.name);
                            let descriptor = &*field.name_and_type.descriptor;
                            let class = companion(owner);
                            if fields.contains(&(class.clone(), name.to_owned())) {
                                Some(Opcode::Getstatic(member_ref(&class, name, descriptor)))
                            } else if own.contains(owner) {
                                None
                            } else {
                                TYPES.iter().position(|(wanted, ..)| *wanted == descriptor).map(|kind| {
                                    let simple = owner.rsplit('/').next().unwrap_or(owner);
                                    let maker = format!("codec${}${name}", simple.replace('$', "_"));
                                    let call = Opcode::Invokestatic(member_ref(
                                        &format!("{PACKAGE}{}", TYPES[kind].1),
                                        &maker,
                                        &format!("(){descriptor}"),
                                    ));
                                    made.insert(maker, (format!("{simple}.{name}"), kind));
                                    call
                                })
                            }
                        }
                        Opcode::Invokestatic(call) => {
                            let named = &call.name_and_type;
                            method(&call.class_name, &named.name, &named.descriptor, true)
                                .map(|(class, descriptor)| Opcode::Invokestatic(member_ref(&class, &named.name, &descriptor)))
                        }
                        Opcode::Invokevirtual(call) | Opcode::Invokeinterface(call, _) => {
                            let named = &call.name_and_type;
                            method(&call.class_name, &named.name, &named.descriptor, false)
                                .map(|(class, descriptor)| Opcode::Invokestatic(member_ref(&class, &named.name, &descriptor)))
                        }
                        _ => None,
                    };
                    if let Some(replacement) = replacement {
                        *op = replacement;
                    }
                }
            }
        }
    }
    for (maker, (name, kind)) in made {
        let (result, owner, factory, descriptor) = TYPES[kind];
        let owner = format!("{PACKAGE}{owner}");
        let Some(signature) = method_descriptor(&format!("(){result}")) else { continue };
        if let Some(class) = parsed.iter_mut().find(|class| *class.this_class == *owner) {
            class.methods.push(MethodInfo {
                access_flags: MethodAccessFlags::PUBLIC | MethodAccessFlags::STATIC | MethodAccessFlags::SYNTHETIC,
                name: Cow::Owned(maker),
                descriptor: signature,
                attributes: vec![code_attribute(
                    vec![
                        Opcode::Ldc(Loadable::LiteralConstant(LiteralConstant::String(Cow::Owned(name)))),
                        Opcode::Invokestatic(member_ref(&owner, factory, descriptor)),
                        Opcode::Areturn,
                    ],
                    0,
                )],
            });
        }
    }
}

/// `stream()` of a server's `HolderSet`, `registryKeySet()` of a registry and `entityTags()` of
/// an entity in a mod's classes become the library's `Holders.stream`, `keySet` and
/// `entityTags`. Whether any class calls one.
pub(super) fn holder_streams(parsed: &mut [ClassFile<'_>]) -> bool {
    let mut used = false;
    for class in parsed
        .iter_mut()
        .filter(|class| !class.this_class.starts_with("pumpkin/library/"))
    {
        for method in &mut class.methods {
            let Some(code) = code_of(method) else {
                continue;
            };
            for bytecode in code.bytecode.iter_mut() {
                for (_, opcode) in &mut bytecode.opcodes {
                    // `Entity.entityTags()`: the module's set of the entity's tags.
                    if matches!(&*opcode, Opcode::Invokevirtual(call)
                        if call.class_name.starts_with("net/minecraft/")
                            && call.name_and_type.name == "entityTags"
                            && call.name_and_type.descriptor == "()Ljava/util/Set;")
                    {
                        *opcode = Opcode::Invokestatic(member_ref(
                            "pumpkin/library/Holders",
                            "entityTags",
                            "(Ljava/lang/Object;)Ljava/util/Set;",
                        ));
                        used = true;
                        continue;
                    }
                    // `Entity.getUUID()`: the module's `UUID`, which the server cannot make. Also a
                    // Bukkit entity's `getUniqueId()`.
                    if matches!(&*opcode, Opcode::Invokevirtual(call) | Opcode::Invokeinterface(call, _)
                        if (call.class_name.starts_with("net/minecraft/")
                            && call.name_and_type.name == "getUUID"
                            || call.class_name.starts_with("org/bukkit/")
                                && call.name_and_type.name == "getUniqueId")
                            && call.name_and_type.descriptor == "()Ljava/util/UUID;")
                    {
                        *opcode = Opcode::Invokestatic(member_ref(
                            "pumpkin/library/Holders",
                            "uuidOf",
                            "(Ljava/lang/Object;)Ljava/util/UUID;",
                        ));
                        used = true;
                        continue;
                    }
                    // `Registry.registryKeySet()`: the module's set of the keys the server lists.
                    if matches!(&*opcode, Opcode::Invokeinterface(call, _) | Opcode::Invokevirtual(call)
                        if call.class_name.starts_with("net/minecraft/core/")
                            && call.class_name.ends_with("Registry")
                            && call.name_and_type.name == "registryKeySet"
                            && call.name_and_type.descriptor == "()Ljava/util/Set;")
                    {
                        *opcode = Opcode::Invokestatic(member_ref(
                            "pumpkin/library/Holders",
                            "keySet",
                            "(Lnet/minecraft/core/Registry;)Ljava/util/Set;",
                        ));
                        used = true;
                        continue;
                    }
                    let streamed = match &*opcode {
                        Opcode::Invokeinterface(call, _) | Opcode::Invokevirtual(call) => {
                            call.class_name.starts_with("net/minecraft/core/HolderSet")
                                && call.name_and_type.name == "stream"
                                && call.name_and_type.descriptor == "()Ljava/util/stream/Stream;"
                        }
                        _ => false,
                    };
                    if streamed {
                        *opcode = Opcode::Invokestatic(member_ref(
                            "pumpkin/library/Holders",
                            "stream",
                            "(Lnet/minecraft/core/HolderSet;)Lpumpkin/library/ListStream;",
                        ));
                        used = true;
                    }
                }
            }
        }
    }
    used
}

/// `Integer.valueOf(String)`, `Double.valueOf(String)`, `Float.valueOf(String)` and
/// `Boolean.valueOf(String)` in a mod's classes become the library's `Parsed`, which boxes what
/// the parse gives. Whether any class calls one.
pub(super) fn parsed_boxes(parsed: &mut [ClassFile<'_>]) -> bool {
    let mut used = false;
    for class in parsed
        .iter_mut()
        .filter(|class| !class.this_class.starts_with("pumpkin/library/"))
    {
        for method in &mut class.methods {
            let Some(code) = code_of(method) else {
                continue;
            };
            for bytecode in code.bytecode.iter_mut() {
                for (_, opcode) in &mut bytecode.opcodes {
                    let Opcode::Invokestatic(call) = &*opcode else {
                        continue;
                    };
                    if (call.class_name.as_ref(), call.name_and_type.name.as_ref(), call.name_and_type.descriptor.as_ref())
                        == ("java/lang/Long", "parseLong", "(Ljava/lang/String;)J")
                    {
                        *opcode = Opcode::Invokestatic(member_ref("pumpkin/library/Parsed", "parseLong", "(Ljava/lang/String;)J"));
                        used = true;
                        continue;
                    }
                    if call.name_and_type.name != "valueOf" {
                        continue;
                    }
                    let target = match (call.class_name.as_ref(), call.name_and_type.descriptor.as_ref()) {
                        ("java/lang/Long", "(Ljava/lang/String;)Ljava/lang/Long;") => "longBox",
                        ("java/lang/Integer", "(Ljava/lang/String;)Ljava/lang/Integer;") => "integer",
                        ("java/lang/Integer", "(Ljava/lang/String;I)Ljava/lang/Integer;") => "integer",
                        ("java/lang/Double", "(Ljava/lang/String;)Ljava/lang/Double;") => "decimal",
                        ("java/lang/Float", "(Ljava/lang/String;)Ljava/lang/Float;") => "single",
                        ("java/lang/Boolean", "(Ljava/lang/String;)Ljava/lang/Boolean;") => "truth",
                        _ => continue,
                    };
                    let descriptor = call.name_and_type.descriptor.to_string();
                    *opcode = Opcode::Invokestatic(member_ref("pumpkin/library/Parsed", target, &descriptor));
                    used = true;
                }
            }
        }
    }
    used
}

/// `Character.isWhitespace(char)`, `String.join` and a `super.toString()` that is `Object`'s in a
/// mod's classes become the library's `Chars`. Whether any class calls one.
pub(super) fn char_calls(parsed: &mut [ClassFile<'_>]) -> bool {
    let mut used = false;
    for class in parsed
        .iter_mut()
        .filter(|class| !class.this_class.starts_with("pumpkin/library/"))
    {
        for method in &mut class.methods {
            let Some(code) = code_of(method) else {
                continue;
            };
            for bytecode in code.bytecode.iter_mut() {
                for (_, opcode) in &mut bytecode.opcodes {
                    // `super.toString()` that reaches `Object`'s.
                    if matches!(&*opcode, Opcode::Invokespecial(call)
                        if call.class_name == "java/lang/Object"
                            && call.name_and_type.name == "toString"
                            && call.name_and_type.descriptor == "()Ljava/lang/String;")
                    {
                        *opcode = Opcode::Invokestatic(member_ref(
                            "pumpkin/library/Chars",
                            "objectString",
                            "(Ljava/lang/Object;)Ljava/lang/String;",
                        ));
                        used = true;
                        continue;
                    }
                    // `super.equals(Object)` that reaches `Object`'s.
                    if matches!(&*opcode, Opcode::Invokespecial(call)
                        if call.class_name == "java/lang/Object"
                            && call.name_and_type.name == "equals"
                            && call.name_and_type.descriptor == "(Ljava/lang/Object;)Z")
                    {
                        *opcode = Opcode::Invokestatic(member_ref(
                            "pumpkin/library/Chars",
                            "objectEquals",
                            "(Ljava/lang/Object;Ljava/lang/Object;)Z",
                        ));
                        used = true;
                        continue;
                    }
                    if let Opcode::Invokevirtual(call) = &*opcode {
                        let rewritten = match (
                            call.class_name.as_ref(),
                            call.name_and_type.name.as_ref(),
                            call.name_and_type.descriptor.as_ref(),
                        ) {
                            (
                                "java/lang/StringBuilder",
                                "append",
                                "(Ljava/lang/CharSequence;)Ljava/lang/StringBuilder;",
                            ) => Some((
                                "appendCharSeq",
                                "(Ljava/lang/StringBuilder;Ljava/lang/CharSequence;)Ljava/lang/StringBuilder;",
                            )),
                            (
                                "java/lang/StringBuilder",
                                "append",
                                "(Ljava/lang/CharSequence;II)Ljava/lang/StringBuilder;",
                            ) => Some((
                                "appendCharSeqRange",
                                "(Ljava/lang/StringBuilder;Ljava/lang/CharSequence;II)Ljava/lang/StringBuilder;",
                            )),
                            (
                                "java/lang/String",
                                "regionMatches",
                                "(ILjava/lang/String;II)Z",
                            ) => Some((
                                "regionMatches",
                                "(Ljava/lang/String;ILjava/lang/String;II)Z",
                            )),
                            (
                                "java/lang/String",
                                "regionMatches",
                                "(ZILjava/lang/String;II)Z",
                            ) => Some((
                                "regionMatchesIgnoreCase",
                                "(Ljava/lang/String;ZILjava/lang/String;II)Z",
                            )),
                            ("java/lang/String", "getBytes", "(Ljava/nio/charset/Charset;)[B") => {
                                Some(("getBytes", "(Ljava/lang/String;Ljava/nio/charset/Charset;)[B"))
                            }
                            ("java/lang/String", "getChars", "(II[CI)V") => Some((
                                "getChars",
                                "(Ljava/lang/String;II[CI)V",
                            )),
                            _ => None,
                        };
                        if let Some((name, descriptor)) = rewritten {
                            *opcode = Opcode::Invokestatic(member_ref(
                                "pumpkin/library/Chars",
                                name,
                                descriptor,
                            ));
                            used = true;
                        }
                        continue;
                    }
                    if let Opcode::Invokeinterface(call, _) = &*opcode {
                        if call.class_name == "java/lang/Appendable" && call.name_and_type.name == "append" {
                            let descriptor = match call.name_and_type.descriptor.as_ref() {
                                "(Ljava/lang/CharSequence;)Ljava/lang/Appendable;" => {
                                    Some("(Ljava/lang/Appendable;Ljava/lang/CharSequence;)Ljava/lang/Appendable;")
                                }
                                "(Ljava/lang/CharSequence;II)Ljava/lang/Appendable;" => {
                                    Some("(Ljava/lang/Appendable;Ljava/lang/CharSequence;II)Ljava/lang/Appendable;")
                                }
                                "(C)Ljava/lang/Appendable;" => {
                                    Some("(Ljava/lang/Appendable;C)Ljava/lang/Appendable;")
                                }
                                _ => None,
                            };
                            if let Some(descriptor) = descriptor {
                                *opcode = Opcode::Invokestatic(member_ref(
                                    "pumpkin/library/Chars",
                                    "appendAppendable",
                                    descriptor,
                                ));
                                used = true;
                            }
                        } else if call.class_name == "java/lang/CharSequence" {
                            let rewritten = match (
                                call.name_and_type.name.as_ref(),
                                call.name_and_type.descriptor.as_ref(),
                            ) {
                                ("length", "()I") => {
                                    Some(("charSeqLength", "(Ljava/lang/CharSequence;)I"))
                                }
                                ("charAt", "(I)C") => {
                                    Some(("charSeqCharAt", "(Ljava/lang/CharSequence;I)C"))
                                }
                                ("subSequence", "(II)Ljava/lang/CharSequence;") => Some((
                                    "charSeqSubSequence",
                                    "(Ljava/lang/CharSequence;II)Ljava/lang/CharSequence;",
                                )),
                                ("isEmpty", "()Z") => {
                                    Some(("charSeqIsEmpty", "(Ljava/lang/CharSequence;)Z"))
                                }
                                ("toString", "()Ljava/lang/String;") => {
                                    Some(("charSeqToString", "(Ljava/lang/CharSequence;)Ljava/lang/String;"))
                                }
                                _ => None,
                            };
                            if let Some((name, descriptor)) = rewritten {
                                *opcode = Opcode::Invokestatic(member_ref(
                                    "pumpkin/library/Chars",
                                    name,
                                    descriptor,
                                ));
                                used = true;
                            }
                        }
                        continue;
                    }
                    let Opcode::Invokestatic(call) = &*opcode else {
                        continue;
                    };
                    let rewritten = match (
                        call.class_name.as_ref(),
                        call.name_and_type.name.as_ref(),
                        call.name_and_type.descriptor.as_ref(),
                    ) {
                        ("java/lang/Character", "isWhitespace", "(C)Z")
                        | ("java/lang/Character", "toLowerCase", "(C)C")
                        | ("java/lang/Character", "toUpperCase", "(C)C")
                        | ("java/lang/Character", "toTitleCase", "(C)C")
                        | ("java/lang/Character", "isDigit", "(C)Z")
                        | ("java/lang/Character", "isUpperCase", "(C)Z")
                        | ("java/lang/Character", "isLowerCase", "(C)Z")
                        | ("java/lang/Character", "isTitleCase", "(C)Z")
                        | ("java/lang/Character", "isLetter", "(C)Z")
                        | ("java/lang/Character", "isLetterOrDigit", "(C)Z")
                        | ("java/lang/Character", "isJavaIdentifierStart", "(C)Z")
                        | ("java/lang/Character", "isJavaIdentifierPart", "(C)Z")
                        | ("java/lang/Character", "isISOControl", "(C)Z")
                        | ("java/lang/Character", "digit", "(II)I")
                        | ("java/lang/Character", "isSpaceChar", "(C)Z")
                        | ("java/lang/Character", "isDefined", "(C)Z")
                        | ("java/lang/Character", "isHighSurrogate", "(C)Z")
                        | ("java/lang/Character", "isLowSurrogate", "(C)Z")
                        | ("java/lang/Character", "isSurrogate", "(C)Z")
                        | ("java/lang/Character", "isIdentifierIgnorable", "(C)Z")
                        | ("java/lang/Short", "parseShort", "(Ljava/lang/String;)S")
                        | ("java/lang/Byte", "parseByte", "(Ljava/lang/String;)B")
                        | ("java/lang/Integer", "toHexString", "(I)Ljava/lang/String;")
                        | (
                            "java/lang/String",
                            "join",
                            "(Ljava/lang/CharSequence;Ljava/lang/Iterable;)Ljava/lang/String;",
                        )
                        | (
                            "java/lang/String",
                            "join",
                            "(Ljava/lang/CharSequence;[Ljava/lang/CharSequence;)Ljava/lang/String;",
                        ) => Some((
                            call.name_and_type.name.as_ref(),
                            call.name_and_type.descriptor.as_ref(),
                        )),
                        ("java/lang/Character", "digit", "(CI)I") => Some(("digitChar", "(CI)I")),
                        ("java/lang/Short", "parseShort", "(Ljava/lang/String;I)S") => {
                            Some(("parseShortRadix", "(Ljava/lang/String;I)S"))
                        }
                        ("java/lang/Byte", "parseByte", "(Ljava/lang/String;I)B") => {
                            Some(("parseByteRadix", "(Ljava/lang/String;I)B"))
                        }
                        ("java/lang/Integer", "toString", "(II)Ljava/lang/String;") => {
                            Some(("intToStringRadix", "(II)Ljava/lang/String;"))
                        }
                        ("java/lang/Long", "toString", "(JI)Ljava/lang/String;") => {
                            Some(("longToStringRadix", "(JI)Ljava/lang/String;"))
                        }
                        ("java/lang/Long", "parseLong", "(Ljava/lang/String;I)J") => {
                            Some(("parseLongRadix", "(Ljava/lang/String;I)J"))
                        }
                        ("java/lang/Integer", "divideUnsigned", "(II)I") => {
                            Some(("divideUnsignedInt", "(II)I"))
                        }
                        ("java/lang/Integer", "remainderUnsigned", "(II)I") => {
                            Some(("remainderUnsignedInt", "(II)I"))
                        }
                        ("java/lang/Long", "divideUnsigned", "(JJ)J") => {
                            Some(("divideUnsignedLong", "(JJ)J"))
                        }
                        ("java/lang/Long", "remainderUnsigned", "(JJ)J") => {
                            Some(("remainderUnsignedLong", "(JJ)J"))
                        }
                        ("java/lang/Boolean", "compare", "(ZZ)I") => {
                            Some(("compareBoolean", "(ZZ)I"))
                        }
                        ("java/lang/Float", "min", "(FF)F") => Some(("floatMin", "(FF)F")),
                        _ => None,
                    };
                    if let Some((name, descriptor)) = rewritten {
                        *opcode = Opcode::Invokestatic(member_ref(
                            "pumpkin/library/Chars",
                            name,
                            descriptor,
                        ));
                        used = true;
                    }
                }
            }
        }
    }
    used
}

/// A static call to a method a class inherits, as javac writes `parseOresFrom(...)` in a
/// subclass, names the class that declares it, as the JVM resolves it: that class, not the
/// caller's, is the one the call initializes.
pub(super) fn inherited_statics(parsed: &mut [ClassFile<'_>]) {
    let classes: HashMap<String, (Option<String>, BTreeSet<(String, String)>)> = parsed
        .iter()
        .map(|class| {
            let statics = class
                .methods
                .iter()
                .filter(|method| method.access_flags.contains(MethodAccessFlags::STATIC))
                .map(|method| (method.name.to_string(), method.descriptor.to_string()))
                .collect();
            (
                class.this_class.to_string(),
                (class.super_class.as_deref().map(str::to_owned), statics),
            )
        })
        .collect();
    let declaring = |owner: &str, name: &str, descriptor: &str| -> Option<String> {
        let wanted = (name.to_owned(), descriptor.to_owned());
        let (mut parent, statics) = classes.get(owner)?.clone();
        if statics.contains(&wanted) {
            return None;
        }
        while let Some(class) = parent {
            let (next, statics) = classes.get(&class)?;
            if statics.contains(&wanted) {
                return Some(class);
            }
            parent = next.clone();
        }
        None
    };
    for class in parsed.iter_mut() {
        for method in &mut class.methods {
            let Some(code) = code_of(method) else {
                continue;
            };
            for bytecode in code.bytecode.iter_mut() {
                for (_, opcode) in &mut bytecode.opcodes {
                    let Opcode::Invokestatic(call) = &*opcode else {
                        continue;
                    };
                    if let Some(owner) = declaring(&call.class_name, &call.name_and_type.name, &call.name_and_type.descriptor) {
                        let (name, descriptor) = (call.name_and_type.name.to_string(), call.name_and_type.descriptor.to_string());
                        *opcode = Opcode::Invokestatic(member_ref(&owner, &name, &descriptor));
                    }
                }
            }
        }
    }
}

/// A mod's `SavedData`: when a class of the JARs extends Minecraft's, the library's models of
/// `SavedData` and `SavedDataType` join (the class is then the module's own), and
/// `SavedDataStorage.computeIfAbsent` becomes the library's `SavedDataStore`. Whether so.
pub(super) fn saved_data(parsed: &mut [ClassFile<'_>]) -> bool {
    const SAVED_DATA: &str = "net/minecraft/world/level/saveddata/SavedData";
    let used = parsed
        .iter()
        .any(|class| class.super_class.as_deref() == Some(SAVED_DATA));
    if !used {
        return false;
    }
    for class in parsed
        .iter_mut()
        .filter(|class| !class.this_class.starts_with("pumpkin/library/"))
    {
        for method in &mut class.methods {
            let Some(code) = code_of(method) else {
                continue;
            };
            for bytecode in code.bytecode.iter_mut() {
                for (_, opcode) in &mut bytecode.opcodes {
                    if matches!(&*opcode, Opcode::Invokevirtual(call)
                        if call.class_name == "net/minecraft/world/level/storage/SavedDataStorage"
                            && call.name_and_type.name == "computeIfAbsent"
                            && call.name_and_type.descriptor
                                == "(Lnet/minecraft/world/level/saveddata/SavedDataType;)Lnet/minecraft/world/level/saveddata/SavedData;")
                    {
                        *opcode = Opcode::Invokestatic(member_ref(
                            "pumpkin/library/SavedDataStore",
                            "computeIfAbsent",
                            "(Lnet/minecraft/world/level/storage/SavedDataStorage;Lnet/minecraft/world/level/saveddata/SavedDataType;)Lnet/minecraft/world/level/saveddata/SavedData;",
                        ));
                    }
                }
            }
        }
    }
    true
}

/// Calls of `java.util.Random`'s methods, which the frontend runs natively, on a receiver that
/// may be a JAR class overriding them, as Forge Endertech's `RandomWrapper`, which draws from a
/// `RandomSource`. Each such call goes through a static bridge in the first overriding class:
/// it calls the override of the receiver's class, most derived first, else `Random`'s own.
pub(super) fn random_overrides(parsed: &mut [ClassFile<'_>]) {
    const RANDOM: &str = "java/util/Random";
    const METHODS: [(&str, &str); 8] = [
        ("nextInt", "()I"),
        ("nextInt", "(I)I"),
        ("nextInt", "(II)I"),
        ("nextLong", "()J"),
        ("nextDouble", "()D"),
        ("nextFloat", "()F"),
        ("nextBoolean", "()Z"),
        ("nextGaussian", "()D"),
    ];
    let parents: HashMap<String, String> = parsed
        .iter()
        .filter_map(|class| Some((class.this_class.to_string(), class.super_class.as_deref()?.to_owned())))
        .collect();
    let depth = |name: &str| -> Option<usize> {
        let mut at = name.to_owned();
        for depth in 0..64 {
            if at == RANDOM {
                return Some(depth);
            }
            at = parents.get(&at)?.clone();
        }
        None
    };
    // Each overridden method: the classes overriding it, most derived first.
    let mut overrides: Vec<((&str, &str), Vec<String>)> = Vec::new();
    for method in METHODS {
        let mut classes: Vec<(usize, String)> = parsed
            .iter()
            .filter(|class| {
                class.methods.iter().any(|m| {
                    m.name == method.0
                        && m.descriptor.to_string() == method.1
                        && !m.access_flags.intersects(MethodAccessFlags::STATIC | MethodAccessFlags::ABSTRACT)
                })
            })
            .filter_map(|class| Some((depth(&class.this_class)?, class.this_class.to_string())))
            .filter(|(depth, _)| *depth > 0)
            .collect();
        if !classes.is_empty() {
            classes.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
            overrides.push((method, classes.into_iter().map(|(_, name)| name).collect()));
        }
    }
    let Some(home) = overrides.first().map(|(_, classes)| classes[classes.len() - 1].clone()) else {
        return;
    };
    let bridge_name = |method: (&str, &str)| format!("pumpkin$random${}${}", method.0, overrides_index(method));
    fn overrides_index(method: (&str, &str)) -> usize {
        match method.1 {
            "()I" => 0,
            "(I)I" => 1,
            "(II)I" => 2,
            _ => 3,
        }
    }
    for class in parsed.iter_mut() {
        let own = *class.this_class == *home;
        for method in &mut class.methods {
            // The bridges' own fallback calls stay `Random`'s.
            if own && method.name.starts_with("pumpkin$random$") {
                continue;
            }
            let Some(code) = code_of(method) else {
                continue;
            };
            for bytecode in code.bytecode.iter_mut() {
                for (_, opcode) in &mut bytecode.opcodes {
                    let Opcode::Invokevirtual(call) = &*opcode else {
                        continue;
                    };
                    if call.class_name != RANDOM {
                        continue;
                    }
                    let key = (call.name_and_type.name.as_ref(), call.name_and_type.descriptor.as_ref());
                    let Some((method, _)) = overrides.iter().find(|(method, _)| *method == key) else {
                        continue;
                    };
                    let (parameters, result) = method.1.strip_prefix('(').and_then(|d| d.split_once(')')).unwrap_or_default();
                    *opcode = Opcode::Invokestatic(member_ref(
                        &home,
                        &bridge_name(*method),
                        &format!("(L{RANDOM};{parameters}){result}"),
                    ));
                }
            }
        }
    }
    let Some(target) = parsed.iter_mut().find(|class| *class.this_class == *home) else {
        return;
    };
    for (method, classes) in &overrides {
        let (parameters, result) = method.1.strip_prefix('(').and_then(|d| d.split_once(')')).unwrap_or_default();
        let descriptor = format!("(L{RANDOM};{parameters}){result}");
        let Some(signature) = method_descriptor(&descriptor) else {
            continue;
        };
        let arguments: Vec<Opcode<'static>> = (1..=parameters.len() as u16).map(Opcode::Iload).collect();
        let returned = match result {
            "J" => Opcode::Lreturn,
            "D" => Opcode::Dreturn,
            "F" => Opcode::Freturn,
            _ => Opcode::Ireturn,
        };
        let mut ops: Vec<Opcode<'static>> = Vec::new();
        for class in classes {
            // Past the test: the receiver, its cast, the arguments, the call and the return.
            ops.push(Opcode::Aload(0));
            ops.push(Opcode::Instanceof(ObjectArrayType::BinaryName(Cow::Owned(class.clone()))));
            ops.push(Opcode::Ifeq(((5 + arguments.len()) * STEP) as i32));
            ops.push(Opcode::Aload(0));
            ops.push(Opcode::Checkcast(ObjectArrayType::BinaryName(Cow::Owned(class.clone()))));
            ops.extend(arguments.iter().cloned());
            ops.push(Opcode::Invokevirtual(member_ref(class, method.0, method.1)));
            ops.push(returned.clone());
        }
        ops.push(Opcode::Aload(0));
        ops.extend(arguments.iter().cloned());
        ops.push(Opcode::Invokevirtual(member_ref(RANDOM, method.0, method.1)));
        ops.push(returned);
        target.methods.push(MethodInfo {
            access_flags: MethodAccessFlags::PUBLIC | MethodAccessFlags::STATIC | MethodAccessFlags::SYNTHETIC,
            name: Cow::Owned(bridge_name(*method)),
            descriptor: signature,
            attributes: vec![code_attribute(ops, 1 + parameters.len() as u16)],
        });
    }
}

/// `String.format(format, args)` and `format.formatted(args)` in a mod's classes become the
/// library's `Formats.format`. Whether any class called them.
pub(super) fn string_formats(parsed: &mut [ClassFile<'_>]) -> bool {
    const DESCRIPTOR: &str = "(Ljava/lang/String;[Ljava/lang/Object;)Ljava/lang/String;";
    const LOCALE_DESCRIPTOR: &str = "(Ljava/util/Locale;Ljava/lang/String;[Ljava/lang/Object;)Ljava/lang/String;";
    let mut any = false;
    for class in parsed
        .iter_mut()
        .filter(|class| !class.this_class.starts_with("pumpkin/library/"))
    {
        for method in &mut class.methods {
            let Some(code) = code_of(method) else {
                continue;
            };
            for bytecode in code.bytecode.iter_mut() {
                for (_, opcode) in &mut bytecode.opcodes {
                    let formats = match &*opcode {
                        Opcode::Invokestatic(call) => {
                            call.class_name == "java/lang/String"
                                && call.name_and_type.name == "format"
                                && call.name_and_type.descriptor == DESCRIPTOR
                        }
                        Opcode::Invokevirtual(call) => {
                            call.class_name == "java/lang/String"
                                && call.name_and_type.name == "formatted"
                                && call.name_and_type.descriptor == "([Ljava/lang/Object;)Ljava/lang/String;"
                        }
                        _ => false,
                    };
                    if let Opcode::Invokestatic(call) = &*opcode
                        && call.class_name == "java/lang/String"
                        && call.name_and_type.name == "format"
                        && call.name_and_type.descriptor == LOCALE_DESCRIPTOR
                    {
                        *opcode = Opcode::Invokestatic(member_ref("pumpkin/library/Formats", "format", LOCALE_DESCRIPTOR));
                        any = true;
                    }
                    if formats {
                        *opcode = Opcode::Invokestatic(member_ref("pumpkin/library/Formats", "format", DESCRIPTOR));
                        any = true;
                    }
                }
            }
        }
    }
    any
}

/// A mod's classes that extend `LinkedHashSet`, `LinkedList`, or `HashMap`, which the frontend
/// models natively, extend the library's `LinkedHashSetBase`, `LinkedListBase`, or `HashMapBase`
/// instead, and their `super` calls go to it: the constructor call that no `new` of the JDK class
/// made, and every other `invokespecial` of the class's methods on it. The bases the classes need.
pub(super) fn collection_bases(parsed: &mut [ClassFile<'_>]) -> BTreeSet<&'static str> {
    const BASES: [(&str, &str); 3] = [
        (
            "java/util/LinkedHashSet",
            "pumpkin/library/LinkedHashSetBase",
        ),
        ("java/util/LinkedList", "pumpkin/library/LinkedListBase"),
        ("java/util/HashMap", "pumpkin/library/HashMapBase"),
    ];
    let mut used = BTreeSet::new();
    if linked_lists(parsed) {
        used.insert("pumpkin/library/LinkedListBase");
    }
    for class in parsed
        .iter_mut()
        .filter(|class| !class.this_class.starts_with("pumpkin/library/"))
    {
        let Some(&(jdk, base)) = BASES
            .iter()
            .find(|(jdk, _)| class.super_class.as_deref() == Some(*jdk))
        else {
            continue;
        };
        // Leave no-arg double-brace `new HashMap<>() {{ put(...); }}` classes for `double_brace_collections`.
        let is_double_brace = jdk == "java/util/HashMap"
            && class.fields.is_empty()
            && class.methods.iter().all(|method| {
                method.access_flags.contains(MethodAccessFlags::STATIC)
                    || (method.name == "<init>" && method.descriptor.to_string() == "()V")
            })
            && class.methods.iter().any(|method| method.name == "<init>");
        if is_double_brace {
            continue;
        }
        used.insert(base);
        class.super_class = cafebabe::descriptors::ClassName::try_from(Cow::Borrowed(base)).ok();
        for method in &mut class.methods {
            let Some(code) = code_of(method) else {
                continue;
            };
            for bytecode in code.bytecode.iter_mut() {
                // `new` of the JDK class not yet given its constructor call.
                let mut made = 0_usize;
                for (_, opcode) in &mut bytecode.opcodes {
                    match &*opcode {
                        Opcode::New(name) if *name == jdk => made += 1,
                        Opcode::Invokespecial(call)
                            if call.class_name == jdk
                                && call.name_and_type.name == "<init>"
                                && made > 0 =>
                        {
                            made -= 1;
                        }
                        Opcode::Invokespecial(call) if call.class_name == jdk => {
                            *opcode = Opcode::Invokespecial(member_ref(
                                base,
                                &call.name_and_type.name.clone(),
                                &call.name_and_type.descriptor.clone(),
                            ));
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    used
}

/// A mod's own `LinkedList`s (`new LinkedList()`, its fields, parameters and calls) are the
/// library's `LinkedListBase`, a list and a `Queue`, as a class that extends it already is.
/// Whether any class has one.
// shortcut: `instanceof LinkedList` and `checkcast` to it see the library's class; `Deque`'s
// calls stay unserved; add them to `LinkedListBase` when a mod uses one.
fn linked_lists(parsed: &mut [ClassFile<'_>]) -> bool {
    const JDK: &str = "java/util/LinkedList";
    const BASE: &str = "pumpkin/library/LinkedListBase";
    let retype = |text: &str| text.replace("Ljava/util/LinkedList;", "Lpumpkin/library/LinkedListBase;");
    let mut used = false;
    for class in parsed
        .iter_mut()
        .filter(|class| !class.this_class.starts_with("pumpkin/library/"))
    {
        for field in &mut class.fields {
            if matches!(&field.descriptor.field_type, FieldType::Object(name) if **name == *JDK)
                && let Ok(base) = ClassName::try_from(Cow::Borrowed(BASE))
            {
                field.descriptor.field_type = FieldType::Object(base);
                used = true;
            }
        }
        for method in &mut class.methods {
            let Some(code) = code_of(method) else {
                continue;
            };
            for bytecode in code.bytecode.iter_mut() {
                for (_, opcode) in &mut bytecode.opcodes {
                    let renamed = |call: &MemberRef<'_>| {
                        let owner = if call.class_name == JDK { BASE } else { &call.class_name };
                        member_ref(owner, &call.name_and_type.name, &retype(&call.name_and_type.descriptor))
                    };
                    let mentions = |call: &MemberRef<'_>| {
                        call.class_name == JDK || call.name_and_type.descriptor.contains("Ljava/util/LinkedList;")
                    };
                    let replacement = match &*opcode {
                        Opcode::New(name) if *name == JDK => Opcode::New(Cow::Borrowed(BASE)),
                        Opcode::Checkcast(cafebabe::constant_pool::ObjectArrayType::BinaryName(name)) if *name == JDK => {
                            Opcode::Checkcast(cafebabe::constant_pool::ObjectArrayType::BinaryName(Cow::Borrowed(BASE)))
                        }
                        Opcode::Invokespecial(call) if mentions(call) => Opcode::Invokespecial(renamed(call)),
                        Opcode::Invokevirtual(call) if mentions(call) => Opcode::Invokevirtual(renamed(call)),
                        Opcode::Invokestatic(call) if mentions(call) => Opcode::Invokestatic(renamed(call)),
                        Opcode::Invokeinterface(call, count) if mentions(call) => Opcode::Invokeinterface(renamed(call), *count),
                        Opcode::Getfield(call) if mentions(call) => Opcode::Getfield(renamed(call)),
                        Opcode::Putfield(call) if mentions(call) => Opcode::Putfield(renamed(call)),
                        Opcode::Getstatic(call) if mentions(call) => Opcode::Getstatic(renamed(call)),
                        Opcode::Putstatic(call) if mentions(call) => Opcode::Putstatic(renamed(call)),
                        _ => continue,
                    };
                    *opcode = replacement;
                    used = true;
                }
            }
        }
        // A method that takes or returns a `LinkedList` is called with the retyped descriptor.
        for method in &mut class.methods {
            let descriptor = method.descriptor.to_string();
            if descriptor.contains("Ljava/util/LinkedList;")
                && let Some(retyped) = method_descriptor(&retype(&descriptor))
            {
                method.descriptor = retyped;
                used = true;
            }
        }
    }
    used
}

/// Guava's `MapMaker` and the JDK's `ConcurrentHashMap` become the modelled `HashMap`, and its
/// `newKeySet()` a `HashSet`: within one
/// call nothing collects weak values and no other thread touches the map.
/// shortcut: their null keys and values do not throw and iteration follows `HashMap`'s order;
/// model them apart when a translated method depends on either.
pub(super) fn concurrent_maps(parsed: &mut [ClassFile<'_>]) {
    const MAKER: &str = "com/google/common/collect/MapMaker";
    const CONCURRENT: &str = "java/util/concurrent/ConcurrentHashMap";
    const WEAK: &str = "java/util/WeakHashMap";
    const HASH_MAP: &str = "java/util/HashMap";
    // The copy-on-write collections too: the module runs one call at a time under its lock,
    // so a list or set in insertion order is what each read sees.
    const COPY_ON_WRITE: [(&str, &str); 2] = [
        ("java/util/concurrent/CopyOnWriteArrayList", "java/util/ArrayList"),
        ("java/util/concurrent/CopyOnWriteArraySet", "java/util/LinkedHashSet"),
    ];
    let copied = |name: &str| COPY_ON_WRITE.iter().find(|(from, _)| *from == name).map(|(_, to)| *to);
    let map_class = |name: &str| {
        matches!(name, MAKER | CONCURRENT | WEAK)
            .then_some(HASH_MAP)
            .or_else(|| copied(name))
    };
    for class in parsed.iter_mut() {
        for method in &mut class.methods {
            let Some(code) = code_of(method) else {
                continue;
            };
            for bytecode in code.bytecode.iter_mut() {
                for (_, opcode) in &mut bytecode.opcodes {
                    let replacement = match &*opcode {
                        Opcode::New(name) => map_class(name).map(|to| Opcode::New(Cow::Borrowed(to))),
                        Opcode::Checkcast(ObjectArrayType::BinaryName(name)) => match &**name {
                            CONCURRENT | WEAK => Some(HASH_MAP),
                            "java/util/concurrent/ConcurrentMap" => Some("java/util/Map"),
                            other => copied(other),
                        }
                        .map(|to| Opcode::Checkcast(ObjectArrayType::BinaryName(Cow::Borrowed(to)))),
                        Opcode::Invokespecial(call) if map_class(&call.class_name).is_some() => {
                            Some(Opcode::Invokespecial(member_ref(
                                map_class(&call.class_name).unwrap_or(HASH_MAP),
                                &call.name_and_type.name,
                                &call.name_and_type.descriptor,
                            )))
                        }
                        Opcode::Invokevirtual(call) if copied(&call.class_name).is_some() => {
                            Some(Opcode::Invokevirtual(member_ref(
                                copied(&call.class_name).unwrap_or(HASH_MAP),
                                &call.name_and_type.name,
                                &call.name_and_type.descriptor,
                            )))
                        }
                        // The builder's settings return the builder, and `makeMap` the map it is.
                        Opcode::Invokevirtual(call) if &*call.class_name == MAKER => {
                            match &*call.name_and_type.descriptor {
                                "()Lcom/google/common/collect/MapMaker;"
                                | "()Ljava/util/concurrent/ConcurrentMap;" => Some(Opcode::Checkcast(
                                    ObjectArrayType::BinaryName(Cow::Borrowed(HASH_MAP)),
                                )),
                                "(I)Lcom/google/common/collect/MapMaker;" => Some(Opcode::Pop),
                                _ => None,
                            }
                        }
                        Opcode::Invokestatic(call)
                            if &*call.class_name == CONCURRENT
                                && call.name_and_type.name == "newKeySet"
                                && call.name_and_type.descriptor
                                    == "()Ljava/util/concurrent/ConcurrentHashMap$KeySetView;" =>
                        {
                            Some(Opcode::Invokestatic(member_ref(
                                "pumpkin/library/SetFromMap",
                                "newKeySet",
                                "()Ljava/util/Set;",
                            )))
                        }
                        Opcode::Invokevirtual(call) if matches!(&*call.class_name, CONCURRENT | WEAK) => {
                            Some(Opcode::Invokevirtual(member_ref(
                                HASH_MAP,
                                &call.name_and_type.name,
                                &call.name_and_type.descriptor,
                            )))
                        }
                        Opcode::Invokeinterface(call, count)
                            if &*call.class_name == "java/util/concurrent/ConcurrentMap" =>
                        {
                            Some(Opcode::Invokeinterface(
                                member_ref(
                                    "java/util/Map",
                                    &call.name_and_type.name,
                                    &call.name_and_type.descriptor,
                                ),
                                *count,
                            ))
                        }
                        _ => None,
                    };
                    if let Some(replacement) = replacement {
                        *opcode = replacement;
                    }
                }
            }
        }
    }
    // Fields, parameters and results of these types hold the modelled maps: `HashMap` and `Map`.
    let retype = |text: &str| {
        text.replace("Ljava/util/concurrent/ConcurrentHashMap;", "Ljava/util/HashMap;")
            .replace("Ljava/util/WeakHashMap;", "Ljava/util/HashMap;")
            .replace("Ljava/util/concurrent/ConcurrentMap;", "Ljava/util/Map;")
            .replace("Ljava/util/concurrent/CopyOnWriteArrayList;", "Ljava/util/ArrayList;")
            .replace("Ljava/util/concurrent/CopyOnWriteArraySet;", "Ljava/util/LinkedHashSet;")
    };
    let mentions = |text: &str| {
        text.contains("Ljava/util/concurrent/ConcurrentHashMap;")
            || text.contains("Ljava/util/WeakHashMap;")
            || text.contains("Ljava/util/concurrent/ConcurrentMap;")
            || text.contains("Ljava/util/concurrent/CopyOnWriteArray")
    };
    for class in parsed.iter_mut() {
        for field in &mut class.fields {
            let descriptor = field.descriptor.to_string();
            if mentions(&descriptor)
                && let Some(name) = retype(&descriptor).strip_prefix('L').and_then(|rest| rest.strip_suffix(';')).map(str::to_owned)
                && let Ok(name) = ClassName::try_from(Cow::Owned(name))
            {
                field.descriptor = cafebabe::descriptors::FieldDescriptor { dimensions: 0, field_type: FieldType::Object(name) };
            }
        }
        for method in &mut class.methods {
            let descriptor = method.descriptor.to_string();
            if mentions(&descriptor)
                && let Some(retyped) = method_descriptor(&retype(&descriptor))
            {
                method.descriptor = retyped;
            }
            let Some(code) = code_of(method) else {
                continue;
            };
            for bytecode in code.bytecode.iter_mut() {
                for (_, opcode) in &mut bytecode.opcodes {
                    let renamed = |call: &MemberRef<'_>| member_ref(&call.class_name, &call.name_and_type.name, &retype(&call.name_and_type.descriptor));
                    let replacement = match &*opcode {
                        Opcode::Getfield(call) if mentions(&call.name_and_type.descriptor) => Opcode::Getfield(renamed(call)),
                        Opcode::Putfield(call) if mentions(&call.name_and_type.descriptor) => Opcode::Putfield(renamed(call)),
                        Opcode::Getstatic(call) if mentions(&call.name_and_type.descriptor) => Opcode::Getstatic(renamed(call)),
                        Opcode::Putstatic(call) if mentions(&call.name_and_type.descriptor) => Opcode::Putstatic(renamed(call)),
                        Opcode::Invokevirtual(call) if mentions(&call.name_and_type.descriptor) => Opcode::Invokevirtual(renamed(call)),
                        Opcode::Invokestatic(call) if mentions(&call.name_and_type.descriptor) => Opcode::Invokestatic(renamed(call)),
                        Opcode::Invokespecial(call) if mentions(&call.name_and_type.descriptor) => Opcode::Invokespecial(renamed(call)),
                        Opcode::Invokeinterface(call, count) if mentions(&call.name_and_type.descriptor) => {
                            Opcode::Invokeinterface(renamed(call), *count)
                        }
                        _ => continue,
                    };
                    *opcode = replacement;
                }
            }
        }
    }
}

pub(super) fn collection_calls(parsed: &mut [ClassFile<'_>]) {
    const LISTS: &str = "pumpkin/library/Lists";
    const STREAM: &str = "pumpkin/library/ListStream";
    const INT_STREAM: &str = "pumpkin/library/IntListStream";
    const LONG_STREAM: &str = "pumpkin/library/LongListStream";
    const STREAM_BUILDER: &str = "pumpkin/library/StreamBuilder";
    const COLLECTIONS: [&str; 6] = [
        "java/util/Collection",
        "java/util/List",
        "java/util/Set",
        "java/util/ArrayList",
        "java/util/HashSet",
        "java/util/LinkedHashSet",
    ];
    // Guava's `Supplier` only extends the JDK's: its lambdas, casts and calls become the JDK's.
    const GUAVA_SUPPLIER: &str = "com/google/common/base/Supplier";
    const SUPPLIER: &str = "Ljava/util/function/Supplier;";
    const ABSTRACT: [&str; 2] = ["java/util/AbstractList", "java/util/AbstractCollection"];
    const GATHERED: &str = "pumpkin/library/Gathered";
    let lists = |owner: &str| matches!(owner, "java/util/List" | "java/util/ArrayList");
    // The JARs' collections that extend the modelled `AbstractCollection` and keep `Collection`'s
    // own `stream()`: theirs is the collection's stream too.
    let parents: HashMap<String, (Option<String>, bool)> = parsed
        .iter()
        .map(|class| {
            let streams = class.methods.iter().any(|method| {
                method.name == "stream" && method.descriptor.to_string() == "()Ljava/util/stream/Stream;"
            });
            (
                class.this_class.to_string(),
                (class.super_class.as_deref().map(str::to_owned), streams),
            )
        })
        .collect();
    let collected: BTreeSet<String> = parents
        .keys()
        .filter(|name| {
            let mut current = Some((*name).clone());
            while let Some(class) = current {
                if class == "java/util/AbstractCollection" {
                    return true;
                }
                match parents.get(&class) {
                    Some((_, true)) => return false,
                    Some((parent, false)) => current = parent.clone(),
                    None => return false,
                }
            }
            false
        })
        .cloned()
        .collect();
    let replacement = |opcode: &Opcode<'_>| -> Option<Opcode<'static>> {
        let (call, virtual_call) = match opcode {
            Opcode::Invokeinterface(call, _) | Opcode::Invokevirtual(call) => (call, true),
            Opcode::Invokestatic(call) | Opcode::Invokespecial(call) => (call, false),
            _ => return None,
        };
        let owner = &*call.class_name;
        let target = match (
            virtual_call,
            owner,
            &*call.name_and_type.name,
            &*call.name_and_type.descriptor,
        ) {
            // Kotlin's `compareValues`: a box or a string has no compiled `compareTo(Object)`.
            (true, "java/lang/Comparable", "compareTo", "(Ljava/lang/Object;)I") => (
                LISTS,
                "compareNatural",
                "(Ljava/lang/Object;Ljava/lang/Object;)I".to_owned(),
            ),
            // Kotlin's `buildList`: its `ListBuilder` extends the JDK's `AbstractList`.
            (false, "kotlin/collections/CollectionsKt", "createListBuilder", "()Ljava/util/List;" | "(I)Ljava/util/List;") => {
                (LISTS, "createListBuilder", call.name_and_type.descriptor.to_string())
            }
            (false, "kotlin/collections/CollectionsKt", "build", "(Ljava/util/List;)Ljava/util/List;") => {
                (LISTS, "build", call.name_and_type.descriptor.to_string())
            }
            (true, _, "addAll", "(Ljava/util/Collection;)Z")
                if COLLECTIONS.contains(&owner) || ABSTRACT.contains(&owner) =>
            (
                LISTS,
                "addAll",
                "(Ljava/util/Collection;Ljava/util/Collection;)Z".to_owned(),
            ),
            (true, _, "forEach", "(Ljava/util/function/Consumer;)V")
                if COLLECTIONS.contains(&owner)
                    || owner == "java/lang/Iterable"
                    || collected.contains(owner) =>
            {
                (
                    LISTS,
                    "forEach",
                    "(Ljava/lang/Iterable;Ljava/util/function/Consumer;)V".to_owned(),
                )
            }
            (true, _, "toArray", "()[Ljava/lang/Object;") if COLLECTIONS.contains(&owner) => (
                LISTS,
                "toArray",
                "(Ljava/util/Collection;)[Ljava/lang/Object;".to_owned(),
            ),
            (true, _, "toArray", "([Ljava/lang/Object;)[Ljava/lang/Object;")
                if COLLECTIONS.contains(&owner) =>
            {
                (
                    LISTS,
                    "toArray",
                    "(Ljava/util/Collection;[Ljava/lang/Object;)[Ljava/lang/Object;".to_owned(),
                )
            }
            (true, _, "removeIf", "(Ljava/util/function/Predicate;)Z")
                if !lists(owner) && (COLLECTIONS.contains(&owner) || collected.contains(owner)) =>
            {
                (
                    LISTS,
                    "removeIfAny",
                    "(Ljava/util/Collection;Ljava/util/function/Predicate;)Z".to_owned(),
                )
            }
            (true, _, method @ ("removeAll" | "retainAll"), "(Ljava/util/Collection;)Z")
                if COLLECTIONS.contains(&owner) || collected.contains(owner) =>
            {
                (
                    LISTS,
                    if method == "removeAll" { "removeAll" } else { "retainAll" },
                    "(Ljava/util/Collection;Ljava/util/Collection;)Z".to_owned(),
                )
            }
            (true, _, "removeIf", "(Ljava/util/function/Predicate;)Z") if lists(owner) => (
                LISTS,
                "removeIf",
                "(Ljava/util/List;Ljava/util/function/Predicate;)Z".to_owned(),
            ),
            (true, _, "sort", "(Ljava/util/Comparator;)V") if lists(owner) => (
                LISTS,
                "sort",
                "(Ljava/util/List;Ljava/util/Comparator;)V".to_owned(),
            ),
            (true, _, "add", "(ILjava/lang/Object;)V") if lists(owner) => (
                LISTS,
                "addAt",
                "(Ljava/util/List;ILjava/lang/Object;)V".to_owned(),
            ),
            (true, _, "listIterator", "()Ljava/util/ListIterator;") if lists(owner) => (
                LISTS,
                "listIterator",
                "(Ljava/util/List;)Ljava/util/ListIterator;".to_owned(),
            ),
            (true, _, "listIterator", "(I)Ljava/util/ListIterator;") if lists(owner) => (
                LISTS,
                "listIterator",
                "(Ljava/util/List;I)Ljava/util/ListIterator;".to_owned(),
            ),
            (true, _, "removeLast", "()Ljava/lang/Object;") if lists(owner) => (
                LISTS,
                "removeLast",
                "(Ljava/util/List;)Ljava/lang/Object;".to_owned(),
            ),
            (true, _, "containsAll", "(Ljava/util/Collection;)Z")
                if COLLECTIONS.contains(&owner) || collected.contains(owner) =>
            (
                LISTS,
                "containsAll",
                "(Ljava/util/Collection;Ljava/util/Collection;)Z".to_owned(),
            ),
            (true, "java/util/ArrayList", "trimToSize", "()V") => (
                LISTS,
                "noop",
                "(Ljava/util/ArrayList;)V".to_owned(),
            ),
            (true, "java/util/ArrayList", "ensureCapacity", "(I)V") => (
                LISTS,
                "noopCapacity",
                "(Ljava/util/ArrayList;I)V".to_owned(),
            ),
            (true, _, "stream", "()Ljava/util/stream/Stream;")
                if matches!(
                    owner,
                    "java/util/Collection"
                        | "java/util/List"
                        | "java/util/Set"
                        | "java/util/EnumSet"
                        | "com/google/common/collect/ImmutableList"
                        | "com/google/common/collect/ImmutableSet"
                ) || collected.contains(owner) =>
            {
                (STREAM, "of", format!("(Ljava/util/Collection;)L{STREAM};"))
            }
            (
                false,
                "com/google/common/base/Suppliers",
                "memoize",
                "(Lcom/google/common/base/Supplier;)Lcom/google/common/base/Supplier;",
            ) => (
                "pumpkin/library/Memoized",
                "of",
                format!("({SUPPLIER}){SUPPLIER}"),
            ),
            // `AbstractList`'s and `AbstractCollection`'s methods are `List`'s and
            // `Collection`'s, which the module's lists and the server's (an NBT `ListTag`)
            // answer, as `collect(ListTag::new, AbstractList::add, ...)` calls them. An
            // `EnumSet`'s are `Collection`'s too: the sets the server gives (NeoForge's
            // notified sides) are the module's lists, in the enum's order.
            (
                true,
                "java/util/AbstractList" | "java/util/AbstractCollection" | "java/util/EnumSet",
                name,
                descriptor,
            )
                if matches!(opcode, Opcode::Invokevirtual(_)) =>
            {
                let interface = if owner == "java/util/AbstractList" {
                    "java/util/List"
                } else {
                    "java/util/Collection"
                };
                let (parameters, _) = descriptor.strip_prefix('(')?.split_once(')')?;
                let mut words: u8 = 1;
                let mut rest = parameters;
                while let Some(first) = rest.chars().next() {
                    let (one, after) = match first {
                        'J' | 'D' => (2, &rest[1..]),
                        'L' => (1, rest.split_once(';')?.1),
                        '[' => {
                            let element = rest.trim_start_matches('[');
                            let after = if element.starts_with('L') {
                                element.split_once(';')?.1
                            } else {
                                &element[1..]
                            };
                            (1, after)
                        }
                        _ => (1, &rest[1..]),
                    };
                    words += one;
                    rest = after;
                }
                return Some(Opcode::Invokeinterface(member_ref(interface, name, descriptor), words));
            }
            (false, "com/google/common/collect/ImmutableList", "toImmutableList", "()Ljava/util/stream/Collector;") => {
                (GATHERED, "toUnmodifiableList", format!("()L{GATHERED};"))
            }
            (false, "com/google/common/collect/Maps", "newEnumMap", "(Ljava/lang/Class;)Ljava/util/EnumMap;") => (
                "com/google/common/collect/Maps",
                "enumMap",
                "(Ljava/lang/Class;)Ljava/util/TreeMap;".to_owned(),
            ),
            (false, "com/google/common/base/Objects", "equal", descriptor) => {
                ("java/util/Objects", "equals", descriptor.to_owned())
            }
            (true, "java/util/Comparator", "thenComparingInt", "(Ljava/util/function/ToIntFunction;)Ljava/util/Comparator;") => (
                LISTS,
                "thenComparingInt",
                "(Ljava/util/Comparator;Ljava/util/function/ToIntFunction;)Ljava/util/Comparator;".to_owned(),
            ),
            // `Collectors` and `collect` with one: the library's `Gathered`.
            (
                false,
                "java/util/stream/Collectors",
                "toList" | "toSet" | "toUnmodifiableList" | "toUnmodifiableSet" | "toMap" | "toUnmodifiableMap" | "joining",
                descriptor,
            ) if matches!(
                descriptor,
                "()Ljava/util/stream/Collector;"
                    | "(Ljava/lang/CharSequence;)Ljava/util/stream/Collector;"
                    | "(Ljava/util/function/Function;Ljava/util/function/Function;)Ljava/util/stream/Collector;"
            ) =>
            {
                return Some(Opcode::Invokestatic(member_ref(
                    GATHERED,
                    &call.name_and_type.name,
                    &descriptor.replace(")Ljava/util/stream/Collector;", &format!(")L{GATHERED};")),
                )));
            }
            (true, STREAM | "java/util/stream/Stream", "collect", "(Ljava/util/stream/Collector;)Ljava/lang/Object;") => {
                return Some(Opcode::Invokevirtual(member_ref(
                    STREAM,
                    "collect",
                    &format!("(L{GATHERED};)Ljava/lang/Object;"),
                )));
            }
            (true, GUAVA_SUPPLIER, "get", "()Ljava/lang/Object;") => {
                return Some(Opcode::Invokeinterface(
                    member_ref("java/util/function/Supplier", "get", "()Ljava/lang/Object;"),
                    1,
                ));
            }
            (
                false,
                "java/util/Comparator",
                "comparing",
                "(Ljava/util/function/Function;)Ljava/util/Comparator;",
            ) => (
                LISTS,
                "comparing",
                "(Ljava/util/function/Function;)Ljava/util/Comparator;".to_owned(),
            ),
            // The empty immutable collections, as `List.of()`, `Set.of()` and `Map.of()`.
            (false, "java/util/Collections", "emptyList", "()Ljava/util/List;") => {
                return Some(Opcode::Invokestatic(member_ref("java/util/List", "of", "()Ljava/util/List;")));
            }
            (false, "java/util/Collections", "emptySet", "()Ljava/util/Set;") => (
                "pumpkin/library/SetsOf",
                "of",
                "()Ljava/util/Set;".to_owned(),
            ),
            (false, "java/util/Collections", "emptyMap", "()Ljava/util/Map;") => (
                "pumpkin/library/MapsOf",
                "of",
                "()Ljava/util/Map;".to_owned(),
            ),
            (false, "java/util/Collections", "unmodifiableSet", "(Ljava/util/Set;)Ljava/util/Set;") => (
                "pumpkin/library/UnmodifiableSet",
                "of",
                "(Ljava/util/Set;)Ljava/util/Set;".to_owned(),
            ),
            (false, "java/util/Collections", "unmodifiableMap", "(Ljava/util/Map;)Ljava/util/Map;") => (
                "pumpkin/library/UnmodifiableMap",
                "of",
                "(Ljava/util/Map;)Ljava/util/Map;".to_owned(),
            ),
            (false, "java/util/Collections", "unmodifiableList", "(Ljava/util/List;)Ljava/util/List;") => (
                "pumpkin/library/UnmodifiableList",
                "of",
                "(Ljava/util/List;)Ljava/util/List;".to_owned(),
            ),
            (false, "java/util/List", "copyOf", "(Ljava/util/Collection;)Ljava/util/List;") => {
                (LISTS, "copyOf", "(Ljava/util/Collection;)Ljava/util/List;".to_owned())
            }
            (true, "java/util/Optional", "stream", "()Ljava/util/stream/Stream;") => {
                (STREAM, "ofOptional", format!("(Ljava/util/Optional;)L{STREAM};"))
            }
            (false, "java/util/Collections", "singletonList", "(Ljava/lang/Object;)Ljava/util/List;") => {
                (LISTS, "singletonList", "(Ljava/lang/Object;)Ljava/util/List;".to_owned())
            }
            (
                false,
                "java/util/Collections",
                name @ ("singleton" | "singletonMap" | "unmodifiableCollection" | "reverse" | "sort" | "addAll"),
                descriptor @ ("(Ljava/lang/Object;)Ljava/util/Set;"
                | "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/util/Map;"
                | "(Ljava/util/Collection;)Ljava/util/Collection;"
                | "(Ljava/util/List;)V"
                | "(Ljava/util/List;Ljava/util/Comparator;)V"
                | "(Ljava/util/Collection;[Ljava/lang/Object;)Z"),
            ) => ("pumpkin/library/CollectionsOf", name, descriptor.to_owned()),
            (false, "java/util/Collections", "swap", "(Ljava/util/List;II)V") => {
                (LISTS, "swap", "(Ljava/util/List;II)V".to_owned())
            }
            (false, "java/util/Collections", "shuffle", "(Ljava/util/List;)V") => {
                (LISTS, "shuffle", "(Ljava/util/List;)V".to_owned())
            }
            (false, "java/util/Collections", "shuffle", "(Ljava/util/List;Ljava/util/Random;)V") => {
                (LISTS, "shuffle", "(Ljava/util/List;Ljava/util/Random;)V".to_owned())
            }
            (
                false,
                "java/util/Collections",
                "newSetFromMap",
                "(Ljava/util/Map;)Ljava/util/Set;",
            ) => (
                "pumpkin/library/SetFromMap",
                "of",
                "(Ljava/util/Map;)Ljava/util/Set;".to_owned(),
            ),
            (true, "java/util/Comparator", "reversed", "()Ljava/util/Comparator;") => (
                LISTS,
                "reversed",
                "(Ljava/util/Comparator;)Ljava/util/Comparator;".to_owned(),
            ),
            (true, "java/util/Comparator", "thenComparing", "(Ljava/util/Comparator;)Ljava/util/Comparator;") => (
                LISTS,
                "thenComparing",
                "(Ljava/util/Comparator;Ljava/util/Comparator;)Ljava/util/Comparator;".to_owned(),
            ),
            (false, "java/util/function/Function" | "java/util/function/UnaryOperator", "identity", _) => (
                LISTS,
                "identity",
                "()Ljava/util/function/UnaryOperator;".to_owned(),
            ),
            (true, "java/util/function/Function", "andThen" | "compose", _) => (
                LISTS,
                call.name_and_type.name.as_ref(),
                "(Ljava/util/function/Function;Ljava/util/function/Function;)Ljava/util/function/Function;".to_owned(),
            ),
            (false, "com/google/common/base/Objects", "hashCode", descriptor) => {
                ("java/util/Objects", "hash", descriptor.to_owned())
            }
            // A spliterator is only read by `StreamSupport.stream`: it is already the stream.
            (true, _, "spliterator", "()Ljava/util/Spliterator;") => {
                (STREAM, "ofIterable", format!("(Ljava/lang/Iterable;)L{STREAM};"))
            }
            (false, "java/util/stream/StreamSupport", "stream", _) => {
                (STREAM, "same", format!("(L{STREAM};Z)L{STREAM};"))
            }
            (true, "java/util/function/Predicate", "and", "(Ljava/util/function/Predicate;)Ljava/util/function/Predicate;") => (
                LISTS,
                "andPredicate",
                "(Ljava/util/function/Predicate;Ljava/util/function/Predicate;)Ljava/util/function/Predicate;".to_owned(),
            ),
            (true, "java/util/function/Predicate", "or", "(Ljava/util/function/Predicate;)Ljava/util/function/Predicate;") => (
                LISTS,
                "orPredicate",
                "(Ljava/util/function/Predicate;Ljava/util/function/Predicate;)Ljava/util/function/Predicate;".to_owned(),
            ),
            (true, "java/util/function/Predicate", "negate", "()Ljava/util/function/Predicate;") => (
                LISTS,
                "negatePredicate",
                "(Ljava/util/function/Predicate;)Ljava/util/function/Predicate;".to_owned(),
            ),
            (
                false,
                "java/util/Comparator",
                "comparingInt",
                "(Ljava/util/function/ToIntFunction;)Ljava/util/Comparator;",
            ) => (
                LISTS,
                "comparingInt",
                "(Ljava/util/function/ToIntFunction;)Ljava/util/Comparator;".to_owned(),
            ),
            (false, "java/util/Comparator" | "java/util/Collections", "naturalOrder" | "reverseOrder", "()Ljava/util/Comparator;") => (
                LISTS,
                call.name_and_type.name.as_ref(),
                "()Ljava/util/Comparator;".to_owned(),
            ),
            (
                false,
                "java/util/Comparator",
                "comparingDouble",
                "(Ljava/util/function/ToDoubleFunction;)Ljava/util/Comparator;",
            ) => (
                LISTS,
                "comparingDouble",
                "(Ljava/util/function/ToDoubleFunction;)Ljava/util/Comparator;".to_owned(),
            ),
            (false, "java/util/ArrayList", "<init>", "(Ljava/util/Collection;)V")
                if matches!(opcode, Opcode::Invokespecial(_)) =>
            {
                (
                    LISTS,
                    "init",
                    "(Ljava/util/ArrayList;Ljava/util/Collection;)V".to_owned(),
                )
            }
            (false, "java/util/Arrays", "stream", "([Ljava/lang/Object;)Ljava/util/stream/Stream;") => {
                return Some(Opcode::Invokestatic(member_ref(
                    STREAM,
                    "of",
                    &format!("([Ljava/lang/Object;)L{STREAM};"),
                )));
            }
            (false, "java/util/stream/Stream", "builder", _) => {
                (STREAM, "builder", format!("()L{STREAM_BUILDER};"))
            }
            (true, "java/util/stream/Stream$Builder", name, descriptor) => {
                let descriptor = descriptor
                    .replace("Ljava/util/stream/Stream$Builder;", &format!("L{STREAM_BUILDER};"))
                    .replace("Ljava/util/stream/Stream;", &format!("L{STREAM};"));
                return Some(Opcode::Invokevirtual(member_ref(STREAM_BUILDER, name, &descriptor)));
            }
            (
                false,
                "java/util/stream/IntStream" | "java/util/stream/LongStream",
                name @ ("of" | "range" | "empty"),
                descriptor @ ("()Ljava/util/stream/IntStream;"
                | "()Ljava/util/stream/LongStream;"
                | "([I)Ljava/util/stream/IntStream;"
                | "(II)Ljava/util/stream/IntStream;"
                | "([J)Ljava/util/stream/LongStream;"),
            ) => {
                let class = if owner.ends_with("IntStream") { INT_STREAM } else { LONG_STREAM };
                let parameters = descriptor.split_once(')')?.0;
                return Some(Opcode::Invokestatic(member_ref(class, name, &format!("{parameters})L{class};"))));
            }
            (false, "java/util/Arrays", "stream", "([I)Ljava/util/stream/IntStream;") => {
                (INT_STREAM, "of", format!("([I)L{INT_STREAM};"))
            }
            (false, "java/util/Arrays", "stream", "([J)Ljava/util/stream/LongStream;") => {
                (LONG_STREAM, "of", format!("([J)L{LONG_STREAM};"))
            }
            // shortcut: only a `Stream`'s, not an `IntStream`'s.
            (true, "java/util/stream/BaseStream", "iterator", descriptor) => {
                return Some(Opcode::Invokevirtual(member_ref(STREAM, "iterator", descriptor)));
            }
            (false, "java/util/stream/Stream", "of" | "empty" | "concat", descriptor)
                if matches!(opcode, Opcode::Invokestatic(_)) =>
            {
                let descriptor = descriptor.replace("Ljava/util/stream/Stream;", &format!("L{STREAM};"));
                return Some(Opcode::Invokestatic(member_ref(STREAM, &call.name_and_type.name, &descriptor)));
            }
            (
                true,
                "java/util/stream/Stream" | "java/util/stream/IntStream" | "java/util/stream/LongStream",
                name,
                descriptor,
            ) => {
                let descriptor = descriptor
                    .replace("Ljava/util/stream/Stream;", &format!("L{STREAM};"))
                    .replace("Ljava/util/stream/IntStream;", &format!("L{INT_STREAM};"))
                    .replace("Ljava/util/stream/LongStream;", &format!("L{LONG_STREAM};"));
                let class = match owner {
                    "java/util/stream/Stream" => STREAM,
                    "java/util/stream/IntStream" => INT_STREAM,
                    _ => LONG_STREAM,
                };
                return Some(Opcode::Invokevirtual(member_ref(class, name, &descriptor)));
            }
            _ => return None,
        };
        Some(Opcode::Invokestatic(member_ref(
            target.0, target.1, &target.2,
        )))
    };
    for class in parsed
        .iter_mut()
        .filter(|class| !class.this_class.starts_with("pumpkin/library/"))
    {
        for method in &mut class.methods {
            let Some(code) = code_of(method) else {
                continue;
            };
            for bytecode in code.bytecode.iter_mut() {
                // `list.subList(from, to).clear()`, the JDK's idiom to cut a range out: the
                // frontend's `subList` is a copy, so the cut is the list's.
                for at in 1..bytecode.opcodes.len() {
                    if let (Opcode::Invokeinterface(part, _) | Opcode::Invokevirtual(part), Opcode::Invokeinterface(cut, _)) =
                        (&bytecode.opcodes[at - 1].1, &bytecode.opcodes[at].1)
                        && lists(&part.class_name)
                        && part.name_and_type.name == "subList"
                        && cut.class_name == "java/util/List"
                        && cut.name_and_type.name == "clear"
                    {
                        bytecode.opcodes[at - 1].1 =
                            Opcode::Invokestatic(member_ref(LISTS, "removeRange", "(Ljava/util/List;II)V"));
                        bytecode.opcodes[at].1 = Opcode::Nop;
                    }
                }
                for (_, opcode) in &mut bytecode.opcodes {
                    if let Some(call) = replacement(opcode) {
                        *opcode = call;
                    }
                    match opcode {
                        Opcode::Checkcast(ObjectArrayType::BinaryName(name))
                            if name == GUAVA_SUPPLIER =>
                        {
                            *name = Cow::Borrowed("java/util/function/Supplier");
                        }
                        // A stream the module holds is the library's.
                        Opcode::Checkcast(ObjectArrayType::BinaryName(name))
                            if name == "java/util/stream/Stream" =>
                        {
                            *name = Cow::Borrowed(STREAM);
                        }
                        Opcode::Checkcast(ObjectArrayType::BinaryName(name))
                            if name == "java/util/stream/IntStream" =>
                        {
                            *name = Cow::Borrowed(INT_STREAM);
                        }
                        Opcode::Checkcast(ObjectArrayType::BinaryName(name))
                            if name == "java/util/stream/LongStream" =>
                        {
                            *name = Cow::Borrowed(LONG_STREAM);
                        }
                        Opcode::Invokedynamic(call)
                            if call
                                .name_and_type
                                .descriptor
                                .ends_with(&format!(")L{GUAVA_SUPPLIER};")) =>
                        {
                            let descriptor = call
                                .name_and_type
                                .descriptor
                                .replace(&format!("L{GUAVA_SUPPLIER};"), SUPPLIER);
                            call.name_and_type.descriptor = Cow::Owned(descriptor);
                        }
                        _ => {}
                    }
                }
            }
        }
    }
}

/// A method descriptor as cafebabe's, for the methods the frontend writes.
fn method_descriptor(text: &str) -> Option<cafebabe::descriptors::MethodDescriptor<'static>> {
    use cafebabe::descriptors::FieldDescriptor;
    let (parameters, result) = text.strip_prefix('(')?.split_once(')')?;
    let one = |rest: &mut &str| -> Option<FieldDescriptor<'static>> {
        let dimensions = rest.bytes().take_while(|&byte| byte == b'[').count();
        *rest = &rest[dimensions..];
        let field_type = match rest.as_bytes().first()? {
            b'B' => FieldType::Byte,
            b'C' => FieldType::Char,
            b'D' => FieldType::Double,
            b'F' => FieldType::Float,
            b'I' => FieldType::Integer,
            b'J' => FieldType::Long,
            b'S' => FieldType::Short,
            b'Z' => FieldType::Boolean,
            b'L' => {
                let (name, after) = rest[1..].split_once(';')?;
                let class = ClassName::try_from(Cow::Owned(name.to_owned())).ok()?;
                *rest = after;
                return Some(FieldDescriptor {
                    dimensions: u8::try_from(dimensions).ok()?,
                    field_type: FieldType::Object(class),
                });
            }
            _ => return None,
        };
        *rest = &rest[1..];
        Some(FieldDescriptor {
            dimensions: u8::try_from(dimensions).ok()?,
            field_type,
        })
    };
    let mut rest = parameters;
    let mut list = Vec::new();
    while !rest.is_empty() {
        list.push(one(&mut rest)?);
    }
    let return_type = if result == "V" {
        ReturnDescriptor::Void
    } else {
        let mut rest = result;
        ReturnDescriptor::Return(one(&mut rest)?)
    };
    Some(cafebabe::descriptors::MethodDescriptor {
        parameters: list,
        return_type,
    })
}

/// Method references to the server's classes, as `cir::setReturnValue` or `Component::literal`,
/// become references to a static bridge in the same class that makes the call, as javac makes
/// for a lambda: the frontend compiles the bridge's call through the server's table. So do the
/// references to a JDK class the JAR has no model of, as `Integer::intValue`, whose call the
/// frontend compiles as its own, and constructor references, as `Configuration::new`.
pub(super) fn host_method_bridges(parsed: &mut [ClassFile<'_>], host: &BTreeSet<String>) {
    use cafebabe::constant_pool::{BootstrapArgument, MemberKind, ReferenceKind};
    let defined: BTreeSet<String> = parsed
        .iter()
        .map(|class| class.this_class.to_string())
        .collect();
    let bridged = |class: &str| {
        host.contains(class) || (class.starts_with("java/") && !defined.contains(class))
    };
    // The JARs' methods with a body, which a method reference can bind without dispatch.
    let concrete: BTreeSet<(String, String, String)> = parsed
        .iter()
        .flat_map(|class| {
            class
                .methods
                .iter()
                .filter(|method| !method.access_flags.contains(MethodAccessFlags::ABSTRACT))
                .map(|method| {
                    (
                        class.this_class.to_string(),
                        method.name.to_string(),
                        method.descriptor.to_string(),
                    )
                })
        })
        .collect();
    // The methods more than one class of the JARs implements: a reference to one of them, as
    // `this::onPostInit` that subclasses override, runs whichever the receiver has.
    let mut implementers: HashMap<(String, String), usize> = HashMap::new();
    for (_, name, descriptor) in &concrete {
        *implementers.entry((name.clone(), descriptor.clone())).or_default() += 1;
    }
    for class in parsed.iter_mut() {
        let owner = class.this_class.to_string();
        let mut bridges = Vec::new();
        for attribute in &mut class.attributes {
            let AttributeData::BootstrapMethods(entries) = &mut attribute.data else {
                continue;
            };
            for (index, entry) in entries.iter_mut().enumerate() {
                if entry.method.class_name != "java/lang/invoke/LambdaMetafactory"
                    || entry.method.member_ref.name != "metafactory"
                {
                    continue;
                }
                // The erased type of the interface's method: what the server passes and gets.
                let instantiated = match entry.arguments.first() {
                    Some(BootstrapArgument::MethodType(descriptor)) => Some(descriptor.to_string()),
                    _ => None,
                };
                let [_, BootstrapArgument::MethodHandle(target), _] =
                    entry.arguments.as_mut_slice()
                else {
                    continue;
                };
                // A reference to a static method of the JAR that takes or returns a primitive
                // the interface boxes, as `Codec.validate(Foo::check)` with `check(double)`: a
                // bridge of the interface's type unboxes and boxes, so the server can run it.
                if target.kind == ReferenceKind::InvokeStatic
                    && defined.contains(&*target.class_name)
                    && !bridged(&target.class_name)
                    && let Some(instantiated) = instantiated.clone()
                    && let Some(bridge) = boxing_bridge(
                        &target.class_name,
                        &target.member_ref.name,
                        &target.member_ref.descriptor,
                        &instantiated,
                    )
                {
                    let bridge_name = format!("lambda$host${index}");
                    bridges.push(MethodInfo {
                        access_flags: MethodAccessFlags::PRIVATE
                            | MethodAccessFlags::STATIC
                            | MethodAccessFlags::SYNTHETIC,
                        name: Cow::Owned(bridge_name.clone()),
                        descriptor: bridge.0,
                        attributes: vec![code_attribute(bridge.1, bridge.2)],
                    });
                    target.class_name = Cow::Owned(owner.clone());
                    target.member_kind = if class
                        .access_flags
                        .contains(cafebabe::ClassAccessFlags::INTERFACE)
                    {
                        MemberKind::InterfaceMethod
                    } else {
                        MemberKind::Method
                    };
                    target.member_ref = NameAndType {
                        name: Cow::Owned(bridge_name),
                        descriptor: Cow::Owned(instantiated),
                    };
                    continue;
                }
                // A constructor reference has no static target the server could run, as
                // `Configuration::new` passed to a builder: it gets a bridge too.
                // A reference to a method the JAR's class does not implement itself, as
                // `this::tagsUpdated` of an interface, needs the call's dispatch: a bridge too.
                let dispatched = matches!(
                    target.kind,
                    ReferenceKind::InvokeInterface | ReferenceKind::InvokeVirtual
                ) && defined.contains(&*target.class_name)
                    && (!concrete.contains(&(
                        target.class_name.to_string(),
                        target.member_ref.name.to_string(),
                        target.member_ref.descriptor.to_string(),
                    )) || implementers
                        .get(&(
                            target.member_ref.name.to_string(),
                            target.member_ref.descriptor.to_string(),
                        ))
                        .is_some_and(|&count| count > 1));
                // One whose result the interface widens, as a `float` method given as a
                // `ToDoubleFunction`: the bridge converts it.
                let widened = instantiated.as_deref().and_then(|erased| {
                    let wide = erased.rsplit_once(')')?.1;
                    let narrow = target.member_ref.descriptor.rsplit_once(')')?.1;
                    let convert = match (narrow, wide) {
                        ("F", "D") => Opcode::F2d,
                        ("I" | "S" | "B" | "C", "D") => Opcode::I2d,
                        ("I" | "S" | "B" | "C", "J") => Opcode::I2l,
                        ("J", "D") => Opcode::L2d,
                        _ => return None,
                    };
                    Some((wide.to_owned(), convert))
                });
                if !bridged(&target.class_name)
                    && target.kind != ReferenceKind::NewInvokeSpecial
                    && !dispatched
                    && widened.is_none()
                {
                    continue;
                }
                let name = &*target.member_ref.name;
                let descriptor = &*target.member_ref.descriptor;
                let (parameters, result) = descriptor
                    .strip_prefix('(')
                    .and_then(|rest| rest.split_once(')'))
                    .unwrap_or_default();
                let receiver = format!("L{};", target.class_name);
                let result = widened.as_ref().map_or(result, |(wide, _)| wide);
                let (bridge, call) = match target.kind {
                    ReferenceKind::InvokeStatic => (format!("({parameters}){result}"), None),
                    ReferenceKind::InvokeVirtual | ReferenceKind::InvokeInterface => {
                        (format!("({receiver}{parameters}){result}"), None)
                    }
                    ReferenceKind::NewInvokeSpecial => {
                        (format!("({parameters}){receiver}"), Some(()))
                    }
                    _ => continue,
                };
                let Some(signature) = method_descriptor(&bridge) else {
                    continue;
                };
                let member = member_ref(&target.class_name, name, descriptor);
                let mut ops = Vec::new();
                if call.is_some() {
                    ops.push(Opcode::New(Cow::Owned(target.class_name.to_string())));
                    ops.push(Opcode::Dup);
                }
                let mut slot = 0_u16;
                for parameter in &signature.parameters {
                    ops.push(load(&parameter.field_type, parameter.dimensions, slot));
                    slot += if parameter.dimensions == 0
                        && matches!(parameter.field_type, FieldType::Long | FieldType::Double)
                    {
                        2
                    } else {
                        1
                    };
                }
                ops.push(match target.kind {
                    ReferenceKind::InvokeStatic => Opcode::Invokestatic(member),
                    ReferenceKind::InvokeInterface => Opcode::Invokeinterface(member, 0),
                    ReferenceKind::NewInvokeSpecial => Opcode::Invokespecial(member),
                    _ => Opcode::Invokevirtual(member),
                });
                ops.extend(widened.map(|(_, convert)| convert));
                ops.push(returning(&signature.return_type));
                let bridge_name = format!("lambda$host${index}");
                bridges.push(MethodInfo {
                    access_flags: MethodAccessFlags::PRIVATE
                        | MethodAccessFlags::STATIC
                        | MethodAccessFlags::SYNTHETIC,
                    name: Cow::Owned(bridge_name.clone()),
                    descriptor: signature,
                    attributes: vec![code_attribute(ops, slot)],
                });
                target.kind = ReferenceKind::InvokeStatic;
                target.class_name = Cow::Owned(owner.clone());
                target.member_kind = if class
                    .access_flags
                    .contains(cafebabe::ClassAccessFlags::INTERFACE)
                {
                    MemberKind::InterfaceMethod
                } else {
                    MemberKind::Method
                };
                target.member_ref = NameAndType {
                    name: Cow::Owned(bridge_name),
                    descriptor: Cow::Owned(bridge),
                };
            }
        }
        class.methods.extend(bridges);
    }
}

/// Calls of server methods that return an `Optional`, as `Registry.get(key)`: the server
/// returns the value or null, which a static bridge in the calling class wraps in the
/// library's `Optional`, whose methods the frontend compiles. Likewise a `Stream`, as
/// `Direction.Plane.stream()`: the server returns its elements as an array, which the bridge
/// makes the library's `ListStream`.
pub(super) fn optional_host_results(parsed: &mut [ClassFile<'_>], host: &BTreeSet<String>) {
    const OPTIONAL: &str = "Ljava/util/Optional;";
    const STREAM: &str = "Ljava/util/stream/Stream;";
    for class in parsed.iter_mut() {
        let owner = class.this_class.to_string();
        let mut bridges: Vec<MethodInfo<'_>> = Vec::new();
        for method in &mut class.methods {
            let Some(code) = code_of(method) else {
                continue;
            };
            for bytecode in code.bytecode.iter_mut() {
                for (_, opcode) in &mut bytecode.opcodes {
                    let (call, receiver) = match opcode {
                        Opcode::Invokeinterface(call, _) | Opcode::Invokevirtual(call) => {
                            (call.clone(), true)
                        }
                        Opcode::Invokestatic(call) => (call.clone(), false),
                        _ => continue,
                    };
                    let descriptor = call.name_and_type.descriptor.to_string();
                    let Some((parameters, result)) = [OPTIONAL, STREAM].into_iter().find_map(|result| {
                        descriptor
                            .strip_prefix('(')
                            .and_then(|rest| rest.strip_suffix(&format!("){result}")))
                            .map(|parameters| (parameters.to_owned(), result))
                    }) else {
                        continue;
                    };
                    let (raw, wrap) = if result == OPTIONAL {
                        (
                            "Ljava/lang/Object;",
                            member_ref("java/util/Optional", "ofNullable", &format!("(Ljava/lang/Object;){OPTIONAL}")),
                        )
                    } else {
                        (
                            "[Ljava/lang/Object;",
                            member_ref(
                                "pumpkin/library/ListStream",
                                "of",
                                "([Ljava/lang/Object;)Lpumpkin/library/ListStream;",
                            ),
                        )
                    };
                    if !host.contains(&*call.class_name) {
                        continue;
                    }
                    let bridge = if receiver {
                        format!("(L{};{parameters}){result}", call.class_name)
                    } else {
                        descriptor.clone()
                    };
                    let Some(signature) = method_descriptor(&bridge) else {
                        continue;
                    };
                    let nullable = member_ref(
                        &call.class_name,
                        &call.name_and_type.name,
                        &format!("({parameters}){raw}"),
                    );
                    let mut ops = Vec::new();
                    let mut slot = 0_u16;
                    for parameter in &signature.parameters {
                        ops.push(load(&parameter.field_type, parameter.dimensions, slot));
                        slot += if parameter.dimensions == 0
                            && matches!(parameter.field_type, FieldType::Long | FieldType::Double)
                        {
                            2
                        } else {
                            1
                        };
                    }
                    ops.push(match opcode {
                        Opcode::Invokeinterface(..) => Opcode::Invokeinterface(nullable, 0),
                        Opcode::Invokevirtual(_) => Opcode::Invokevirtual(nullable),
                        _ => Opcode::Invokestatic(nullable),
                    });
                    ops.push(Opcode::Invokestatic(wrap));
                    ops.push(Opcode::Areturn);
                    let name = format!("optional$host${}", bridges.len());
                    bridges.push(MethodInfo {
                        access_flags: MethodAccessFlags::PRIVATE
                            | MethodAccessFlags::STATIC
                            | MethodAccessFlags::SYNTHETIC,
                        name: Cow::Owned(name.clone()),
                        descriptor: signature,
                        attributes: vec![code_attribute(ops, slot)],
                    });
                    *opcode = Opcode::Invokestatic(member_ref(&owner, &name, &bridge));
                }
            }
        }
        class.methods.extend(bridges);
    }
}

/// The box of a primitive: its class, the method that unboxes it and its descriptor letter.
fn box_of(field: &FieldType<'_>) -> Option<(&'static str, &'static str, &'static str)> {
    Some(match field {
        FieldType::Boolean => ("java/lang/Boolean", "booleanValue", "Z"),
        FieldType::Byte => ("java/lang/Byte", "byteValue", "B"),
        FieldType::Char => ("java/lang/Character", "charValue", "C"),
        FieldType::Short => ("java/lang/Short", "shortValue", "S"),
        FieldType::Integer => ("java/lang/Integer", "intValue", "I"),
        FieldType::Long => ("java/lang/Long", "longValue", "J"),
        FieldType::Float => ("java/lang/Float", "floatValue", "F"),
        FieldType::Double => ("java/lang/Double", "doubleValue", "D"),
        FieldType::Object(_) => return None,
    })
}

/// A static bridge of type `instantiated` to `class.name(descriptor)`, unboxing the arguments
/// and boxing the result where the interface boxes what the method takes as a primitive; `None`
/// when the two types need no conversion.
fn boxing_bridge<'a>(
    class: &str,
    name: &str,
    descriptor: &str,
    instantiated: &str,
) -> Option<(
    cafebabe::descriptors::MethodDescriptor<'static>,
    Vec<Opcode<'a>>,
    u16,
)> {
    let target = method_descriptor(descriptor)?;
    let bridge = method_descriptor(instantiated)?;
    if target.parameters.len() != bridge.parameters.len() {
        return None;
    }
    let primitive = |field: &cafebabe::descriptors::FieldDescriptor<'_>| {
        field.dimensions == 0 && !matches!(field.field_type, FieldType::Object(_))
    };
    let returns_primitive = |result: &ReturnDescriptor<'_>| match result {
        ReturnDescriptor::Return(field) => primitive(field),
        ReturnDescriptor::Void => false,
    };
    let differs = target
        .parameters
        .iter()
        .zip(&bridge.parameters)
        .any(|(t, b)| primitive(t) != primitive(b))
        || returns_primitive(&target.return_type) != returns_primitive(&bridge.return_type);
    if !differs {
        return None;
    }
    let mut ops = Vec::new();
    let mut slot = 0_u16;
    for (t, b) in target.parameters.iter().zip(&bridge.parameters) {
        ops.push(load(&b.field_type, b.dimensions, slot));
        slot += if primitive(b) && matches!(b.field_type, FieldType::Long | FieldType::Double) {
            2
        } else {
            1
        };
        if primitive(t) && !primitive(b) {
            let (owner, unbox, letter) = box_of(&t.field_type)?;
            ops.push(Opcode::Checkcast(ObjectArrayType::BinaryName(Cow::Owned(
                owner.to_owned(),
            ))));
            ops.push(Opcode::Invokevirtual(member_ref(
                owner,
                unbox,
                &format!("(){letter}"),
            )));
        }
    }
    ops.push(Opcode::Invokestatic(member_ref(class, name, descriptor)));
    if let ReturnDescriptor::Return(field) = &target.return_type
        && primitive(field)
        && !returns_primitive(&bridge.return_type)
    {
        let (owner, _, letter) = box_of(&field.field_type)?;
        ops.push(Opcode::Invokestatic(member_ref(
            owner,
            "valueOf",
            &format!("({letter})L{owner};"),
        )));
    }
    ops.push(returning(&bridge.return_type));
    Some((bridge, ops, slot))
}

/// An `@Inject` of a mixin whose target is a server class: the server runs its handler at
/// the injection point when it has a hook for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerInjection {
    pub mixin: String,
    pub target: String,
    pub method: String,
    /// `HEAD`, `RETURN`, `TAIL`, or `INVOKE` with the call's owner, name and descriptor; a
    /// `@Redirect` of that call is `REDIRECT` with them, and its handler replaces the call.
    pub point: String,
    pub cancellable: bool,
    pub handler: String,
    pub handler_descriptor: String,
}

/// The `@Inject`s and `@Redirect`s of the configured mixins whose single target `defined` does not know, as
/// Minecraft's classes for a mod. Such a mixin may also have `@Shadow` members, plain
/// methods and fields, which join the server's object; anything else is the error.
pub(super) fn server_injections(
    parsed: &[ClassFile<'_>],
    mixins: &[String],
    defined: &dyn Fn(&str) -> bool,
) -> std::result::Result<Vec<ServerInjection>, String> {
    let mut found = Vec::new();
    for class in parsed {
        let name = class.this_class.to_string();
        if !mixins.contains(&name) {
            continue;
        }
        let [target] = targets(class)
            .try_into()
            .map_err(|_| format!("{name}: varios objetivos"))?;
        if defined(&target) {
            continue;
        }
        // A class of a mod that is not installed: Mixin warns and leaves the mixin out.
        const SERVED: [&str; 6] =
            ["net/minecraft/", "com/mojang/", "net/fabricmc/", "net/neoforged/", "net/minecraftforge/", "com/natamus/"];
        if !SERVED.iter().any(|package| target.starts_with(package)) {
            continue;
        }
        let interface = class
            .access_flags
            .contains(cafebabe::ClassAccessFlags::INTERFACE);
        for method in &class.methods {
            match member(method, interface) {
                Member::Shadow | Member::Copy => {}
                Member::Inject(injections) => {
                    for injection in injections {
                        let (cancellable, kind) = match injection.action {
                            Action::Inject { cancellable } => (cancellable, "INVOKE"),
                            Action::Redirect => (false, "REDIRECT"),
                            Action::WrapOperation => (false, "WRAP"),
                            _ => {
                                return Err(format!("{name}.{}: inyector sin gancho", method.name));
                            }
                        };
                        // An `ordinal` names which call: ` #n` after the call's target.
                        let point = match &injection.point {
                            _ if kind == "REDIRECT"
                                && !matches!(injection.point, Point::Invoke { after: false, .. }) =>
                            {
                                return Err(format!(
                                    "{name}.{}: @Redirect sin INVOKE simple",
                                    method.name
                                ));
                            }
                            Point::Head => "HEAD".to_owned(),
                            Point::Return => "RETURN".to_owned(),
                            Point::Tail => "TAIL".to_owned(),
                            Point::Invoke {
                                owner,
                                name,
                                descriptor,
                                ordinal,
                                after: false,
                            } => format!(
                                "{kind} {}.{name}{descriptor}{}",
                                owner.as_deref().unwrap_or(&target),
                                ordinal.map(|at| format!(" #{at}")).unwrap_or_default()
                            ),
                            Point::Invoke { .. } => {
                                return Err(format!(
                                    "{name}.{}: INVOKE con AFTER",
                                    method.name
                                ));
                            }
                        };
                        found.push(ServerInjection {
                            mixin: name.clone(),
                            target: target.clone(),
                            method: injection.method,
                            point,
                            cancellable,
                            handler: injection.handler,
                            handler_descriptor: injection.handler_descriptor,
                        });
                    }
                }
                Member::Unsupported(reason) => {
                    return Err(format!("{name}.{}: {reason}", method.name));
                }
                // An accessor or invoker of a server class injects nothing (`server_accessors`).
                Member::Accessor { .. } | Member::Invoker { .. } if interface => {}
                _ => return Err(format!("{name}.{}: miembro sin gancho", method.name)),
            }
        }
    }
    Ok(found)
}

/// Whether a copied method replaces one of the target or is new to it.
enum PlanKind {
    Overwrite,
    Added,
}

/// The work for one mixin class, read before anything moves.
enum Member {
    Shadow,
    Copy,
    Overwrite,
    Inject(Vec<Injection>),
    Accessor { field: String, setter: bool },
    Invoker { method: String },
    Unsupported(String),
}

/// `@At`: one point, as the supported injectors take.
fn point(at: Option<&AnnotationElementValue<'_>>) -> Result<Point, String> {
    let at = match at {
        Some(AnnotationElementValue::AnnotationValue(at)) => at,
        Some(AnnotationElementValue::ArrayValue(items)) => match items.as_slice() {
            [AnnotationElementValue::AnnotationValue(at)] => at,
            _ => return Err("varios @At".into()),
        },
        _ => return Err("sin @At".into()),
    };
    let value = strings(element(at, "value"))
        .into_iter()
        .next()
        .unwrap_or_default();
    Ok(match value.as_str() {
        "HEAD" => Point::Head,
        "RETURN" => Point::Return,
        "TAIL" => Point::Tail,
        "INVOKE" => {
            let target = strings(element(at, "target"))
                .into_iter()
                .next()
                .unwrap_or_default();
            let (owner, rest) = match target.split_once(';') {
                Some((owner, rest)) if owner.starts_with('L') => {
                    (Some(owner[1..].to_owned()), rest)
                }
                _ => (None, target.as_str()),
            };
            let Some(open) = rest.find('(') else {
                return Err(format!("@At(INVOKE) sin descriptor: {target}"));
            };
            let ordinal = match element(at, "ordinal") {
                Some(AnnotationElementValue::IntConstant(n)) if *n >= 0 => Some(*n as usize),
                _ => None,
            };
            let after = matches!(
                element(at, "shift"),
                Some(AnnotationElementValue::EnumConstant { const_name, .. }) if const_name == "AFTER"
            );
            if matches!(
                element(at, "shift"),
                Some(AnnotationElementValue::EnumConstant { const_name, .. }) if const_name == "BY"
            ) {
                return Err("@At con shift BY".into());
            }
            Point::Invoke {
                owner,
                name: rest[..open].to_owned(),
                descriptor: rest[open..].to_owned(),
                ordinal,
                after,
            }
        }
        other => return Err(format!("@At(\"{other}\")")),
    })
}

fn member(method: &MethodInfo<'_>, interface: bool) -> Member {
    let found: Vec<&Annotation<'_>> = annotations(&method.attributes).collect();
    let named = |name: &str| found.iter().copied().find(|a| annotation_name(a) == name);
    if named("Shadow").is_some() {
        return Member::Shadow;
    }
    if named("Overwrite").is_some() {
        return Member::Overwrite;
    }
    if let Some(accessor) = named("Accessor") {
        let field = strings(element(accessor, "value"))
            .into_iter()
            .next()
            .unwrap_or_else(|| accessor_field(&method.name));
        let setter = method.descriptor.return_type == ReturnDescriptor::Void;
        return Member::Accessor { field, setter };
    }
    if let Some(invoker) = named("Invoker") {
        let name = strings(element(invoker, "value"))
            .into_iter()
            .next()
            .unwrap_or_else(|| invoker_method(&method.name));
        return Member::Invoker { method: name };
    }
    let injector = [
        "Inject",
        "Redirect",
        "ModifyReturnValue",
        "ModifyExpressionValue",
        "ModifyArg",
        "WrapOperation",
        "ModifyVariable",
        "WrapWithCondition",
        "WrapMethod",
    ]
    .into_iter()
    .find_map(|name| named(name).map(|annotation| (name, annotation)));
    if let Some((kind, annotation)) = injector {
        let at = match if kind == "WrapMethod" {
            Ok(Point::Head)
        } else {
            point(element(annotation, "at"))
        } {
            Ok(at) => at,
            Err(reason) => return Member::Unsupported(format!("@{kind}: {reason}")),
        };
        let action = match kind {
            "Inject" => Action::Inject {
                cancellable: matches!(
                    element(annotation, "cancellable"),
                    Some(AnnotationElementValue::BooleanConstant(1))
                ),
            },
            "Redirect" => Action::Redirect,
            "ModifyReturnValue" => Action::ModifyReturnValue,
            "ModifyExpressionValue" => Action::ModifyExpressionValue,
            "WrapOperation" => Action::WrapOperation,
            "WrapWithCondition" => Action::WrapWithCondition,
            "WrapMethod" => Action::WrapMethod,
            "ModifyVariable" => {
                let int = |name: &str| match element(annotation, name) {
                    Some(AnnotationElementValue::IntConstant(n)) if *n >= 0 => Some(*n as usize),
                    _ => None,
                };
                Action::ModifyVariable {
                    index: int("index"),
                    ordinal: int("ordinal"),
                }
            }
            _ => Action::ModifyArg {
                index: match element(annotation, "index") {
                    Some(AnnotationElementValue::IntConstant(n)) if *n >= 0 => Some(*n as usize),
                    _ => None,
                },
            },
        };
        let fits = matches!(
            (action, &at),
            (Action::Inject { .. }, _)
                | (Action::ModifyReturnValue, Point::Return | Point::Tail)
                | (
                    Action::Redirect
                        | Action::ModifyExpressionValue
                        | Action::ModifyArg { .. }
                        | Action::WrapOperation
                        | Action::WrapWithCondition,
                    Point::Invoke { after: false, .. }
                )
                | (
                    Action::ModifyVariable { .. } | Action::WrapMethod,
                    Point::Head
                )
        );
        if !fits || element(annotation, "locals").is_some() {
            return Member::Unsupported(format!("@{kind} en este punto"));
        }
        let mut injections = Vec::new();
        for selector in strings(element(annotation, "method")) {
            // `name`, `name(desc)ret` or `Lowner;name(desc)ret`: the owner ends before the name,
            // and the descriptor has its own `;`.
            let (head, descriptor) = match selector.find('(') {
                Some(at) => (&selector[..at], Some(selector[at..].to_owned())),
                None => (selector.as_str(), None),
            };
            let name = head.rsplit(';').next().unwrap_or_default().to_owned();
            if name.contains('*') || name.is_empty() {
                return Member::Unsupported("selector con comodín".into());
            }
            injections.push(Injection {
                method: name,
                descriptor,
                point: at.clone(),
                action,
                handler: method.name.to_string(),
                handler_descriptor: method.descriptor.to_string(),
            });
        }
        return Member::Inject(injections);
    }
    // Any other annotation of Mixin or MixinExtras changes the method in ways not woven yet.
    if let Some(other) = found.iter().find(|a| {
        let name = a.type_descriptor.to_string();
        (name.contains("spongepowered") || name.contains("llamalad7"))
            // Markers that change nothing woven here.
            && !matches!(annotation_name(a).as_str(), "Unique" | "Mutable" | "Final" | "Dynamic")
    }) {
        return Member::Unsupported(format!("@{}", annotation_name(other)));
    }
    if interface {
        return Member::Unsupported("método de interfaz sin @Accessor ni @Invoker".into());
    }
    Member::Copy
}

/// `getFoo`, `isFoo` and `setFoo` name the field `foo`.
fn accessor_field(name: &str) -> String {
    let rest = ["get", "set", "is"]
        .iter()
        .find_map(|prefix| name.strip_prefix(prefix))
        .unwrap_or(name);
    let mut chars = rest.chars();
    chars
        .next()
        .map(|first| first.to_lowercase().chain(chars).collect())
        .unwrap_or_default()
}

/// `callFoo` and `invokeFoo` name the method `foo`.
fn invoker_method(name: &str) -> String {
    accessor_field(
        name.strip_prefix("call")
            .or_else(|| name.strip_prefix("invoke"))
            .map(|rest| format!("get{rest}"))
            .as_deref()
            .unwrap_or(name),
    )
}

fn code_of<'p, 'a>(method: &'p mut MethodInfo<'a>) -> Option<&'p mut CodeData<'a>> {
    method
        .attributes
        .iter_mut()
        .find_map(|attribute| match &mut attribute.data {
            AttributeData::Code(code) => Some(code),
            _ => None,
        })
}

fn rename_member<'a>(member: &mut MemberRef<'a>, from: &str, to: &str) {
    if member.class_name == from {
        member.class_name = Cow::Owned(to.to_owned());
    }
}

/// The part of a mixin constructor after `super(...)`, or a static initializer, without its
/// `return`: straight-line code that touches no local but `this`, as field initializers are.
fn snippet<'a>(ops: Vec<Opcode<'a>>, constructor: bool) -> Option<Vec<Opcode<'a>>> {
    let start = if constructor {
        ops.iter().position(
            |op| matches!(op, Opcode::Invokespecial(m) if m.name_and_type.name == "<init>"),
        )? + 1
    } else {
        0
    };
    let mut code: Vec<Opcode<'a>> = ops.into_iter().skip(start).collect();
    if !matches!(code.pop(), Some(Opcode::Return)) {
        return None;
    }
    let straight = code.iter().all(|op| {
        !is_return(op)
            && jump(op).is_none()
            && !matches!(
                op,
                Opcode::Tableswitch(_) | Opcode::Lookupswitch(_) | Opcode::Athrow
            )
            && match op {
                Opcode::Aload(slot) => constructor && *slot == 0,
                Opcode::Iload(_)
                | Opcode::Lload(_)
                | Opcode::Fload(_)
                | Opcode::Dload(_)
                | Opcode::Astore(_)
                | Opcode::Istore(_)
                | Opcode::Lstore(_)
                | Opcode::Fstore(_)
                | Opcode::Dstore(_)
                | Opcode::Iinc(..) => false,
                _ => true,
            }
    });
    straight.then_some(code)
}

/// The relative jump of an instruction, if it has one.
const fn jump(op: &Opcode<'_>) -> Option<i32> {
    match op {
        Opcode::Goto(delta)
        | Opcode::Jsr(delta)
        | Opcode::Ifeq(delta)
        | Opcode::Ifne(delta)
        | Opcode::Iflt(delta)
        | Opcode::Ifge(delta)
        | Opcode::Ifgt(delta)
        | Opcode::Ifle(delta)
        | Opcode::IfIcmpeq(delta)
        | Opcode::IfIcmpne(delta)
        | Opcode::IfIcmplt(delta)
        | Opcode::IfIcmpge(delta)
        | Opcode::IfIcmpgt(delta)
        | Opcode::IfIcmple(delta)
        | Opcode::Ifnull(delta)
        | Opcode::Ifnonnull(delta)
        | Opcode::IfAcmpeq(delta)
        | Opcode::IfAcmpne(delta) => Some(*delta),
        _ => None,
    }
}

fn retarget_ops(ops: &mut [Opcode<'_>], mixin: &str, target: &str) {
    for opcode in ops {
        match opcode {
            Opcode::Getfield(member)
            | Opcode::Putfield(member)
            | Opcode::Getstatic(member)
            | Opcode::Putstatic(member)
            | Opcode::Invokevirtual(member)
            | Opcode::Invokespecial(member)
            | Opcode::Invokestatic(member)
            | Opcode::Invokeinterface(member, _) => rename_member(member, mixin, target),
            Opcode::Checkcast(ObjectArrayType::BinaryName(name))
            | Opcode::Instanceof(ObjectArrayType::BinaryName(name))
                if *name == mixin =>
            {
                *name = Cow::Owned(target.to_owned());
            }
            _ => {}
        }
    }
}

/// References to the mixin class become references to its target.
fn retarget(method: &mut MethodInfo<'_>, mixin: &str, target: &str) {
    let Some(code) = code_of(method) else {
        return;
    };
    for bytecode in code.bytecode.iter_mut() {
        for (_, opcode) in &mut bytecode.opcodes {
            retarget_ops(std::slice::from_mut(opcode), mixin, target);
        }
    }
}

/// A mixin's bootstrap methods, its lambdas', go after its target's; how far they move.
fn join_lambdas<'a>(mixin: &mut ClassFile<'a>, target: &mut ClassFile<'a>) -> u16 {
    let Some(mut moved) = mixin.attributes.iter_mut().find_map(|attribute| match &mut attribute.data {
        AttributeData::BootstrapMethods(entries) => Some(std::mem::take(entries)),
        _ => None,
    }) else {
        return 0;
    };
    for argument in moved.iter_mut().flat_map(|entry| &mut entry.arguments) {
        if let cafebabe::constant_pool::BootstrapArgument::MethodHandle(handle) = argument
            && *handle.class_name == *mixin.this_class
        {
            handle.class_name = Cow::Owned(target.this_class.to_string());
        }
    }
    for attribute in &mut target.attributes {
        if let AttributeData::BootstrapMethods(entries) = &mut attribute.data {
            let first = entries.len();
            entries.append(&mut moved);
            // A class file counts them in 16 bits.
            return u16::try_from(first).unwrap_or(u16::MAX);
        }
    }
    target.attributes.push(cafebabe::attributes::AttributeInfo {
        name: Cow::Borrowed("BootstrapMethods"),
        data: AttributeData::BootstrapMethods(moved),
    });
    0
}

/// The `invokedynamic`s of a mixin's code, after `join_lambdas`.
fn shift_lambdas<'o, 'a: 'o>(ops: impl Iterator<Item = &'o mut Opcode<'a>>, by: u16) {
    for op in ops {
        if let Opcode::Invokedynamic(call) = op {
            call.attr_index = call.attr_index.saturating_add(by);
        }
    }
}

fn member_ref<'a>(class: &str, name: &str, descriptor: &str) -> MemberRef<'a> {
    MemberRef {
        class_name: Cow::Owned(class.to_owned()),
        name_and_type: NameAndType {
            name: Cow::Owned(name.to_owned()),
            descriptor: Cow::Owned(descriptor.to_owned()),
        },
    }
}

/// The load and return of a value of each type.
fn load<'a>(field: &FieldType<'_>, dimensions: u8, slot: u16) -> Opcode<'a> {
    if dimensions > 0 {
        return Opcode::Aload(slot);
    }
    match field {
        FieldType::Long => Opcode::Lload(slot),
        FieldType::Float => Opcode::Fload(slot),
        FieldType::Double => Opcode::Dload(slot),
        FieldType::Object(_) => Opcode::Aload(slot),
        _ => Opcode::Iload(slot),
    }
}

fn store<'a>(field: &FieldType<'_>, dimensions: u8, slot: u16) -> Opcode<'a> {
    if dimensions > 0 {
        return Opcode::Astore(slot);
    }
    match field {
        FieldType::Long => Opcode::Lstore(slot),
        FieldType::Float => Opcode::Fstore(slot),
        FieldType::Double => Opcode::Dstore(slot),
        FieldType::Object(_) => Opcode::Astore(slot),
        _ => Opcode::Istore(slot),
    }
}

fn returning<'a>(result: &ReturnDescriptor<'_>) -> Opcode<'a> {
    match result {
        ReturnDescriptor::Void => Opcode::Return,
        ReturnDescriptor::Return(field) if field.dimensions > 0 => Opcode::Areturn,
        ReturnDescriptor::Return(field) => match field.field_type {
            FieldType::Long => Opcode::Lreturn,
            FieldType::Float => Opcode::Freturn,
            FieldType::Double => Opcode::Dreturn,
            FieldType::Object(_) => Opcode::Areturn,
            _ => Opcode::Ireturn,
        },
    }
}

const fn is_return(opcode: &Opcode<'_>) -> bool {
    matches!(
        opcode,
        Opcode::Return
            | Opcode::Ireturn
            | Opcode::Lreturn
            | Opcode::Freturn
            | Opcode::Dreturn
            | Opcode::Areturn
    )
}

const fn wide(field: &FieldType<'_>, dimensions: u8) -> bool {
    dimensions == 0 && matches!(field, FieldType::Long | FieldType::Double)
}

/// The `CallbackInfoReturnable` constructor and getter for a return type, as Mixin picks them.
fn returnable_value(result: &ReturnDescriptor<'_>) -> Option<(String, String, Option<String>)> {
    let ReturnDescriptor::Return(field) = result else {
        return None;
    };
    if field.dimensions > 0 || matches!(field.field_type, FieldType::Object(_)) {
        return Some((
            "Ljava/lang/Object;".into(),
            "getReturnValue".into(),
            Some(field.to_string()),
        ));
    }
    let code = field.to_string();
    Some((code.clone(), format!("getReturnValue{code}"), None))
}

/// The kinds and slot widths of a method descriptor's parameters.
fn parameter_slots(descriptor: &str) -> Vec<(FieldType<'static>, u8)> {
    let inner = descriptor
        .strip_prefix('(')
        .and_then(|rest| rest.split_once(')'))
        .map_or("", |(parameters, _)| parameters);
    let mut found = Vec::new();
    let mut rest = inner;
    while !rest.is_empty() {
        let dimensions = rest.len() - rest.trim_start_matches('[').len();
        rest = &rest[dimensions..];
        let field = match rest.as_bytes().first() {
            Some(b'B') => FieldType::Byte,
            Some(b'C') => FieldType::Char,
            Some(b'D') => FieldType::Double,
            Some(b'F') => FieldType::Float,
            Some(b'I') => FieldType::Integer,
            Some(b'J') => FieldType::Long,
            Some(b'S') => FieldType::Short,
            Some(b'Z') => FieldType::Boolean,
            Some(b'L') => {
                let Some((name, after)) = rest[1..].split_once(';') else {
                    return Vec::new();
                };
                let Ok(class) = ClassName::try_from(Cow::Owned(name.to_owned())) else {
                    return Vec::new();
                };
                rest = after;
                found.push((FieldType::Object(class), dimensions as u8));
                continue;
            }
            _ => return Vec::new(),
        };
        rest = &rest[1..];
        found.push((field, dimensions as u8));
    }
    found
}

fn owned_type(field: &FieldType<'_>) -> FieldType<'static> {
    match field {
        FieldType::Byte => FieldType::Byte,
        FieldType::Char => FieldType::Char,
        FieldType::Double => FieldType::Double,
        FieldType::Float => FieldType::Float,
        FieldType::Integer => FieldType::Integer,
        FieldType::Long => FieldType::Long,
        FieldType::Short => FieldType::Short,
        FieldType::Boolean => FieldType::Boolean,
        FieldType::Object(name) => match ClassName::try_from(Cow::Owned(name.to_string())) {
            Ok(class) => FieldType::Object(class),
            // A name that parsed once parses again.
            Err(_) => FieldType::Integer,
        },
    }
}

const fn width(field: &FieldType<'_>, dimensions: u8) -> u16 {
    if wide(field, dimensions) { 2 } else { 1 }
}

/// Fresh local slots past the method's own, one block per use.
struct Locals {
    next: u16,
}

impl Locals {
    fn take(&mut self, slots: u16) -> u16 {
        let at = self.next;
        self.next += slots;
        at
    }
}

/// The handler's call: `this` for an instance target, then `values`, then as many of the
/// target method's own parameters as the handler takes beyond them.
fn call_handler<'a>(
    target: &str,
    method: &MethodInfo<'_>,
    injection: &Injection,
    values: Vec<Opcode<'a>>,
    taken: usize,
) -> Vec<Opcode<'a>> {
    let is_static = method.access_flags.contains(MethodAccessFlags::STATIC);
    let mut ops = Vec::new();
    if !is_static {
        ops.push(Opcode::Aload(0));
    }
    ops.extend(values);
    let wanted = parameter_slots(&injection.handler_descriptor).len();
    let mut slot = u16::from(!is_static);
    for parameter in method
        .descriptor
        .parameters
        .iter()
        .take(wanted.saturating_sub(taken))
    {
        ops.push(load(&parameter.field_type, parameter.dimensions, slot));
        slot += width(&parameter.field_type, parameter.dimensions);
    }
    let handler = member_ref(target, &injection.handler, &injection.handler_descriptor);
    ops.push(if is_static {
        Opcode::Invokestatic(handler)
    } else {
        Opcode::Invokevirtual(handler)
    });
    ops
}

/// The `@Inject` callback: create it, call the handler with the target's arguments and,
/// when it may cancel, return what it set. `value` is the slot of a returned value.
fn injected<'a>(
    target: &str,
    method: &MethodInfo<'_>,
    injection: &Injection,
    cancellable: bool,
    callback_slot: u16,
    value: Option<u16>,
) -> Vec<Opcode<'a>> {
    let returnable = method.descriptor.return_type != ReturnDescriptor::Void;
    let callback = if returnable { RETURNABLE } else { CALLBACK };
    let mut ops: Vec<Opcode<'a>> = vec![
        Opcode::New(Cow::Owned(callback.to_owned())),
        Opcode::Dup,
        Opcode::Ldc(Loadable::LiteralConstant(LiteralConstant::String(
            Cow::Owned(method.name.to_string()),
        ))),
        if cancellable {
            Opcode::Iconst1
        } else {
            Opcode::Iconst0
        },
    ];
    let constructor = match (value, returnable_value(&method.descriptor.return_type)) {
        (Some(slot), Some((code, _, _))) => {
            if let ReturnDescriptor::Return(field) = &method.descriptor.return_type {
                ops.push(load(&field.field_type, field.dimensions, slot));
            }
            format!("(Ljava/lang/String;Z{code})V")
        }
        _ => "(Ljava/lang/String;Z)V".to_owned(),
    };
    ops.push(Opcode::Invokespecial(member_ref(
        callback,
        "<init>",
        &constructor,
    )));
    ops.push(Opcode::Astore(callback_slot));
    // The handler takes the target's parameters, then the callback.
    let is_static = method.access_flags.contains(MethodAccessFlags::STATIC);
    if !is_static {
        ops.push(Opcode::Aload(0));
    }
    let mut slot = u16::from(!is_static);
    for parameter in &method.descriptor.parameters {
        ops.push(load(&parameter.field_type, parameter.dimensions, slot));
        slot += width(&parameter.field_type, parameter.dimensions);
    }
    ops.push(Opcode::Aload(callback_slot));
    let handler = member_ref(target, &injection.handler, &injection.handler_descriptor);
    ops.push(if is_static {
        Opcode::Invokestatic(handler)
    } else {
        Opcode::Invokevirtual(handler)
    });
    if cancellable {
        let mut early = Vec::new();
        if returnable {
            early.push(Opcode::Aload(callback_slot));
            if let Some((_, getter, cast)) = returnable_value(&method.descriptor.return_type) {
                let descriptor = match &method.descriptor.return_type {
                    ReturnDescriptor::Return(_) if cast.is_some() => {
                        "()Ljava/lang/Object;".to_owned()
                    }
                    ReturnDescriptor::Return(field) => format!("(){field}"),
                    ReturnDescriptor::Void => String::new(),
                };
                early.push(Opcode::Invokevirtual(member_ref(
                    RETURNABLE,
                    &getter,
                    &descriptor,
                )));
                if let Some(cast) = cast {
                    let name = cast
                        .strip_prefix('L')
                        .and_then(|n| n.strip_suffix(';'))
                        .map_or_else(|| cast.clone(), ToOwned::to_owned);
                    if name != "java/lang/Object" {
                        early.push(Opcode::Checkcast(ObjectArrayType::BinaryName(Cow::Owned(
                            name,
                        ))));
                    }
                }
            }
        }
        early.push(returning(&method.descriptor.return_type));
        ops.push(Opcode::Aload(callback_slot));
        ops.push(Opcode::Invokevirtual(member_ref(
            CALLBACK,
            "isCancelled",
            "()Z",
        )));
        // Over the early return, to what follows.
        ops.push(Opcode::Ifeq(((early.len() + 1) * STEP) as i32));
        ops.extend(early);
    }
    if let (Some(slot), ReturnDescriptor::Return(field)) = (value, &method.descriptor.return_type) {
        ops.push(load(&field.field_type, field.dimensions, slot));
    }
    ops
}

/// Code around instruction `i`: `before` runs first and a jump to `i` lands on it, as on
/// Mixin's labels; `replace` stands for the instruction; `after` follows it, and a jump to
/// the next instruction skips it.
#[derive(Default)]
struct Edits<'a> {
    before: HashMap<usize, Vec<Opcode<'a>>>,
    replace: HashMap<usize, Vec<Opcode<'a>>>,
    after: HashMap<usize, Vec<Opcode<'a>>>,
}

/// Rebuilds a method's code with its edits: offsets are renumbered and every jump and
/// exception range follows its instruction.
fn splice<'a>(code: &mut CodeData<'a>, mut edits: Edits<'a>) {
    let Some(bytecode) = code.bytecode.as_mut() else {
        return;
    };
    let old = std::mem::take(&mut bytecode.opcodes);
    let old_offsets: Vec<usize> = old.iter().map(|(offset, _)| *offset).collect();
    let index_of = |offset: usize| old_offsets.binary_search(&offset).ok();
    // Where each old instruction's code starts (its `before`), and where the instruction or
    // its replacement sits.
    let mut starts = Vec::with_capacity(old.len() + 1);
    let mut placed = Vec::with_capacity(old.len());
    let mut next = 0;
    for index in 0..old.len() {
        starts.push(next);
        next += edits.before.get(&index).map_or(0, Vec::len);
        placed.push(next);
        next += edits.replace.get(&index).map_or(1, Vec::len);
        next += edits.after.get(&index).map_or(0, Vec::len);
    }
    starts.push(next);
    let total = next;
    let mut opcodes = Vec::with_capacity(total);
    for (index, (offset, mut opcode)) in old.into_iter().enumerate() {
        for inserted in edits.before.remove(&index).unwrap_or_default() {
            opcodes.push((opcodes.len() * STEP, inserted));
        }
        if let Some(replacement) = edits.replace.remove(&index) {
            for inserted in replacement {
                opcodes.push((opcodes.len() * STEP, inserted));
            }
        } else {
            let here = placed[index];
            let moved = |delta: i32| -> i32 {
                let target = offset.checked_add_signed(delta as isize).and_then(index_of);
                target.map_or(delta, |target| {
                    ((starts[target] as i64 - here as i64) * STEP as i64) as i32
                })
            };
            match &mut opcode {
                Opcode::Goto(delta)
                | Opcode::Ifeq(delta)
                | Opcode::Ifne(delta)
                | Opcode::Iflt(delta)
                | Opcode::Ifge(delta)
                | Opcode::Ifgt(delta)
                | Opcode::Ifle(delta)
                | Opcode::IfIcmpeq(delta)
                | Opcode::IfIcmpne(delta)
                | Opcode::IfIcmplt(delta)
                | Opcode::IfIcmpge(delta)
                | Opcode::IfIcmpgt(delta)
                | Opcode::IfIcmple(delta)
                | Opcode::Ifnull(delta)
                | Opcode::Ifnonnull(delta)
                | Opcode::IfAcmpeq(delta)
                | Opcode::IfAcmpne(delta) => *delta = moved(*delta),
                Opcode::Tableswitch(table) => {
                    table.default = moved(table.default);
                    for jump in &mut table.jumps {
                        *jump = moved(*jump);
                    }
                }
                Opcode::Lookupswitch(table) => {
                    table.default = moved(table.default);
                    for (_, jump) in &mut table.match_offsets {
                        *jump = moved(*jump);
                    }
                }
                _ => {}
            }
            opcodes.push((here * STEP, opcode));
        }
        for inserted in edits.after.remove(&index).unwrap_or_default() {
            opcodes.push((opcodes.len() * STEP, inserted));
        }
    }
    let new_offset = |offset: u16| -> u16 {
        let at = index_of(usize::from(offset)).map_or(total, |index| starts[index]);
        u16::try_from(at * STEP).unwrap_or(u16::MAX)
    };
    for entry in &mut code.exception_table {
        *entry = ExceptionTableEntry {
            start_pc: new_offset(entry.start_pc),
            end_pc: new_offset(entry.end_pc),
            handler_pc: new_offset(entry.handler_pc),
            catch_type: entry.catch_type.take(),
        };
    }
    bytecode.opcodes = opcodes;
    // Offsets of the old code no longer hold.
    code.attributes.clear();
}

/// The box of a primitive descriptor, with its unboxing method.
fn boxing(code: &str) -> Option<(&'static str, &'static str)> {
    Some(match code {
        "Z" => ("java/lang/Boolean", "booleanValue"),
        "B" => ("java/lang/Byte", "byteValue"),
        "C" => ("java/lang/Character", "charValue"),
        "S" => ("java/lang/Short", "shortValue"),
        "I" => ("java/lang/Integer", "intValue"),
        "J" => ("java/lang/Long", "longValue"),
        "F" => ("java/lang/Float", "floatValue"),
        "D" => ("java/lang/Double", "doubleValue"),
        _ => return None,
    })
}

/// `Operation.call(Object[])` for a wrapped call: each operand from the array, unboxed or
/// cast, then the call itself and its result boxed (`null` for `void`).
fn operation_body<'a>(
    call: &Opcode<'a>,
    receiver: Option<&str>,
    descriptor: &str,
) -> Vec<Opcode<'a>> {
    let mut ops = Vec::new();
    let mut operands: Vec<String> = receiver
        .map(|owner| format!("L{owner};"))
        .into_iter()
        .collect();
    for (field, dimensions) in parameter_slots(descriptor) {
        let mut text = "[".repeat(usize::from(dimensions));
        text.push_str(&field.to_string());
        operands.push(text);
    }
    for (index, operand) in operands.iter().enumerate() {
        ops.push(Opcode::Aload(1));
        ops.push(Opcode::Ldc(Loadable::LiteralConstant(
            LiteralConstant::Integer(index as i32),
        )));
        ops.push(Opcode::Aaload);
        if let Some((boxed, unbox)) = boxing(operand) {
            ops.push(Opcode::Checkcast(ObjectArrayType::BinaryName(Cow::Owned(
                boxed.to_owned(),
            ))));
            ops.push(Opcode::Invokevirtual(member_ref(
                boxed,
                unbox,
                &format!("(){operand}"),
            )));
        } else if operand != "Ljava/lang/Object;" {
            let name = operand
                .strip_prefix('L')
                .and_then(|n| n.strip_suffix(';'))
                .map_or_else(|| operand.clone(), ToOwned::to_owned);
            ops.push(Opcode::Checkcast(ObjectArrayType::BinaryName(Cow::Owned(
                name,
            ))));
        }
    }
    ops.push(call.clone());
    let result = descriptor.rsplit(')').next().unwrap_or("V");
    if result == "V" {
        ops.push(Opcode::AconstNull);
    } else if let Some((boxed, _)) = boxing(result) {
        ops.push(Opcode::Invokestatic(member_ref(
            boxed,
            "valueOf",
            &format!("({result})L{boxed};"),
        )));
    }
    ops.push(Opcode::Areturn);
    ops
}

/// The field where a `@WrapMethod` operation keeps the receiver.
const RECEIVER: &str = "receiver";

fn code_attribute<'a>(ops: Vec<Opcode<'a>>, max_locals: u16) -> AttributeInfo<'a> {
    AttributeInfo {
        name: Cow::Borrowed("Code"),
        data: AttributeData::Code(CodeData {
            max_stack: 32,
            max_locals,
            code: &[],
            bytecode: Some(ByteCode {
                opcodes: ops
                    .into_iter()
                    .enumerate()
                    .map(|(index, op)| (index * STEP, op))
                    .collect(),
            }),
            exception_table: Vec::new(),
            attributes: Vec::new(),
        }),
    }
}

/// `@WrapMethod`: the body moves to `wrapped$original$<name>`, and the method calls the
/// handler with its arguments and an `Operation` that runs that body with the arguments
/// `call` gets, on the same receiver.
fn wrap_method<'a>(
    target: &str,
    class: &mut ClassFile<'a>,
    at: usize,
    injection: &Injection,
    next_operation: &mut usize,
) -> (String, Vec<Opcode<'a>>, Option<String>) {
    let method = &mut class.methods[at];
    let is_static = method.access_flags.contains(MethodAccessFlags::STATIC);
    let original = format!("wrapped$original${}", method.name);
    let descriptor = method.descriptor.to_string();
    let operation = format!("pumpkin/mixin/Operation${}", *next_operation);
    *next_operation += 1;
    let moved = MethodInfo {
        access_flags: MethodAccessFlags::PRIVATE
            | if is_static {
                MethodAccessFlags::STATIC
            } else {
                MethodAccessFlags::empty()
            },
        name: Cow::Owned(original.clone()),
        descriptor: method.descriptor.clone(),
        attributes: std::mem::take(&mut method.attributes),
    };
    // The operation's `call`: the receiver from its field, the arguments from the array.
    let mut call = Vec::new();
    if !is_static {
        call.push(Opcode::Aload(0));
        call.push(Opcode::Getfield(member_ref(
            &operation,
            RECEIVER,
            &format!("L{target};"),
        )));
    }
    for (index, parameter) in method.descriptor.parameters.iter().enumerate() {
        let operand = parameter.to_string();
        call.push(Opcode::Aload(1));
        call.push(Opcode::Ldc(Loadable::LiteralConstant(
            LiteralConstant::Integer(index as i32),
        )));
        call.push(Opcode::Aaload);
        if let Some((boxed, unbox)) = boxing(&operand) {
            call.push(Opcode::Checkcast(ObjectArrayType::BinaryName(Cow::Owned(
                boxed.to_owned(),
            ))));
            call.push(Opcode::Invokevirtual(member_ref(
                boxed,
                unbox,
                &format!("(){operand}"),
            )));
        } else if operand != "Ljava/lang/Object;" {
            let name = operand
                .strip_prefix('L')
                .and_then(|n| n.strip_suffix(';'))
                .map_or_else(|| operand.clone(), ToOwned::to_owned);
            call.push(Opcode::Checkcast(ObjectArrayType::BinaryName(Cow::Owned(
                name,
            ))));
        }
    }
    call.push(if is_static {
        Opcode::Invokestatic(member_ref(target, &original, &descriptor))
    } else {
        Opcode::Invokevirtual(member_ref(target, &original, &descriptor))
    });
    let result = descriptor.rsplit(')').next().unwrap_or("V").to_owned();
    if result == "V" {
        call.push(Opcode::AconstNull);
    } else if let Some((boxed, _)) = boxing(&result) {
        call.push(Opcode::Invokestatic(member_ref(
            boxed,
            "valueOf",
            &format!("({result})L{boxed};"),
        )));
    }
    call.push(Opcode::Areturn);
    // The method itself: the handler with the arguments and the operation.
    let mut body = Vec::new();
    if !is_static {
        body.push(Opcode::Aload(0));
    }
    let mut slot = u16::from(!is_static);
    for parameter in &method.descriptor.parameters {
        body.push(load(&parameter.field_type, parameter.dimensions, slot));
        slot += width(&parameter.field_type, parameter.dimensions);
    }
    body.push(Opcode::New(Cow::Owned(operation.clone())));
    body.push(Opcode::Dup);
    body.push(Opcode::Invokespecial(member_ref(
        &operation, "<init>", "()V",
    )));
    if !is_static {
        body.push(Opcode::Dup);
        body.push(Opcode::Aload(0));
        body.push(Opcode::Putfield(member_ref(
            &operation,
            RECEIVER,
            &format!("L{target};"),
        )));
    }
    let handler = member_ref(target, &injection.handler, &injection.handler_descriptor);
    body.push(if is_static {
        Opcode::Invokestatic(handler)
    } else {
        Opcode::Invokevirtual(handler)
    });
    body.push(returning(&method.descriptor.return_type));
    method.attributes = vec![code_attribute(body, slot + 1)];
    class.methods.push(moved);
    (operation, call, (!is_static).then(|| target.to_owned()))
}

/// The call an `@At(INVOKE)` names, as `(owner, name, descriptor, static, receiver)`.
fn invoked<'p>(opcode: &'p Opcode<'_>) -> Option<(&'p MemberRef<'p>, bool)> {
    match opcode {
        Opcode::Invokestatic(member) => Some((member, true)),
        Opcode::Invokevirtual(member)
        | Opcode::Invokespecial(member)
        | Opcode::Invokeinterface(member, _) => Some((member, false)),
        _ => None,
    }
}

/// The classes a `@WrapOperation` needs: a name and the body of its `call`.
/// With the class of the receiver a `@WrapMethod` operation keeps in a field.
type Operations<'a> = Vec<(String, Vec<Opcode<'a>>, Option<String>)>;

/// The injectors of one target method, woven in order, and the operation classes they need.
/// `None` when one cannot apply.
fn inject<'a>(
    target: &str,
    method: &mut MethodInfo<'a>,
    injections: &[&Injection],
    next_operation: &mut usize,
) -> Option<Operations<'a>> {
    let mut operations: Operations<'a> = Vec::new();
    let snapshot = MethodInfo {
        access_flags: method.access_flags,
        name: method.name.clone(),
        descriptor: method.descriptor.clone(),
        attributes: Vec::new(),
    };
    let code = code_of(method)?;
    let mut locals = Locals {
        next: code.max_locals,
    };
    let bytecode = code.bytecode.as_ref()?;
    let returns: Vec<usize> = bytecode
        .opcodes
        .iter()
        .enumerate()
        .filter(|(_, (_, opcode))| is_return(opcode))
        .map(|(index, _)| index)
        .collect();
    let returned = match &snapshot.descriptor.return_type {
        ReturnDescriptor::Return(field) => Some((owned_type(&field.field_type), field.dimensions)),
        ReturnDescriptor::Void => None,
    };
    let mut edits = Edits::default();
    for injection in injections {
        let at: Vec<usize> = match &injection.point {
            Point::Head => vec![0],
            Point::Return => returns.clone(),
            Point::Tail => returns.last().copied().into_iter().collect(),
            Point::Invoke {
                owner,
                name,
                descriptor,
                ordinal,
                ..
            } => {
                let found: Vec<usize> = bytecode
                    .opcodes
                    .iter()
                    .enumerate()
                    .filter(|(_, (_, opcode))| {
                        invoked(opcode).is_some_and(|(member, _)| {
                            member.name_and_type.name == name.as_str()
                                && member.name_and_type.descriptor == descriptor.as_str()
                                && owner
                                    .as_ref()
                                    .is_none_or(|owner| member.class_name == owner.as_str())
                        })
                    })
                    .map(|(index, _)| index)
                    .collect();
                match ordinal {
                    Some(nth) => found.get(*nth).copied().into_iter().collect(),
                    None => found,
                }
            }
        };
        if at.is_empty() {
            return None;
        }
        for index in at {
            let opcode = &bytecode.opcodes[index].1;
            match injection.action {
                Action::Inject { cancellable } => {
                    let callback = locals.take(1);
                    let value_slot = locals.take(2);
                    let mut ops = Vec::new();
                    let value = matches!(injection.point, Point::Return | Point::Tail)
                        .then_some(())
                        .and(returned.as_ref())
                        .map(|_| value_slot);
                    if let (Some(slot), Some((field, dimensions))) = (value, &returned) {
                        ops.push(store(field, *dimensions, slot));
                    }
                    ops.extend(injected(
                        target,
                        &snapshot,
                        injection,
                        cancellable,
                        callback,
                        value,
                    ));
                    let after = matches!(injection.point, Point::Invoke { after: true, .. });
                    let list = if after {
                        &mut edits.after
                    } else {
                        &mut edits.before
                    };
                    list.entry(index).or_default().extend(ops);
                }
                // Woven by `wrap_method` before any other injector.
                Action::WrapMethod => return None,
                Action::ModifyVariable {
                    index: slot_index,
                    ordinal,
                } => {
                    // The parameter's slot: the one named, or among those of the handler's type.
                    let wanted = injection
                        .handler_descriptor
                        .rsplit(')')
                        .next()
                        .unwrap_or_default()
                        .to_owned();
                    let is_static = snapshot.access_flags.contains(MethodAccessFlags::STATIC);
                    let mut slot = u16::from(!is_static);
                    let mut fitting = Vec::new();
                    for parameter in &snapshot.descriptor.parameters {
                        if parameter.to_string() == wanted {
                            fitting.push((
                                slot,
                                parameter.field_type.clone(),
                                parameter.dimensions,
                            ));
                        }
                        slot += width(&parameter.field_type, parameter.dimensions);
                    }
                    let chosen = match (slot_index, ordinal) {
                        (Some(at), _) => fitting.iter().find(|(slot, ..)| usize::from(*slot) == at),
                        (None, Some(nth)) => fitting.get(nth),
                        (None, None) if fitting.len() == 1 => fitting.first(),
                        _ => None,
                    };
                    let (slot, field, dimensions) = chosen?.clone();
                    let mut ops = call_handler(
                        target,
                        &snapshot,
                        injection,
                        vec![load(&field, dimensions, slot)],
                        1,
                    );
                    ops.push(store(&field, dimensions, slot));
                    edits.before.entry(index).or_default().extend(ops);
                }
                Action::ModifyReturnValue => {
                    let (field, dimensions) = returned.as_ref()?;
                    let slot = locals.take(2);
                    let mut ops = vec![store(field, *dimensions, slot)];
                    ops.extend(call_handler(
                        target,
                        &snapshot,
                        injection,
                        vec![load(field, *dimensions, slot)],
                        1,
                    ));
                    edits.before.entry(index).or_default().extend(ops);
                }
                Action::Redirect
                | Action::ModifyExpressionValue
                | Action::ModifyArg { .. }
                | Action::WrapOperation
                | Action::WrapWithCondition => {
                    let (member, is_static) = invoked(opcode)?;
                    let arguments = parameter_slots(&member.name_and_type.descriptor);
                    let result = member
                        .name_and_type
                        .descriptor
                        .rsplit(')')
                        .next()
                        .unwrap_or("V")
                        .to_owned();
                    match injection.action {
                        Action::ModifyExpressionValue => {
                            let returned = parameter_slots(&format!("({result})V"));
                            let [(field, dimensions)] = returned.as_slice() else {
                                return None;
                            };
                            let slot = locals.take(2);
                            let mut ops = vec![store(field, *dimensions, slot)];
                            ops.extend(call_handler(
                                target,
                                &snapshot,
                                injection,
                                vec![load(field, *dimensions, slot)],
                                1,
                            ));
                            edits.after.entry(index).or_default().extend(ops);
                        }
                        Action::Redirect
                        | Action::ModifyArg { .. }
                        | Action::WrapOperation
                        | Action::WrapWithCondition => {
                            // The call's operands go to fresh locals, last first.
                            let mut slots = Vec::new();
                            for (field, dimensions) in &arguments {
                                slots.push(locals.take(width(field, *dimensions)));
                            }
                            let receiver = (!is_static).then(|| locals.take(1));
                            let mut ops = Vec::new();
                            for ((field, dimensions), slot) in arguments.iter().zip(&slots).rev() {
                                ops.push(store(field, *dimensions, *slot));
                            }
                            let reload = |ops: &mut Vec<Opcode<'_>>| {
                                for ((field, dimensions), slot) in arguments.iter().zip(&slots) {
                                    ops.push(load(field, *dimensions, *slot));
                                }
                            };
                            if let Action::ModifyArg { index: chosen } = injection.action {
                                let handler = parameter_slots(&injection.handler_descriptor);
                                let all = handler.len() == arguments.len() && arguments.len() > 1;
                                let changed = match chosen {
                                    Some(chosen) => chosen,
                                    None => {
                                        let wanted = injection
                                            .handler_descriptor
                                            .rsplit(')')
                                            .next()
                                            .unwrap_or_default();
                                        let mut fitting = arguments.iter().enumerate().filter(
                                            |(_, (field, dimensions))| {
                                                let mut text = "[".repeat(usize::from(*dimensions));
                                                text.push_str(&field.to_string());
                                                text == wanted
                                            },
                                        );
                                        let first = fitting.next()?.0;
                                        if fitting.next().is_some() {
                                            return None;
                                        }
                                        first
                                    }
                                };
                                let (field, dimensions) = arguments.get(changed)?;
                                let values = if all {
                                    let mut values = Vec::new();
                                    reload(&mut values);
                                    values
                                } else {
                                    vec![load(field, *dimensions, slots[changed])]
                                };
                                let taken = if all { arguments.len() } else { 1 };
                                ops.extend(call_handler(
                                    target, &snapshot, injection, values, taken,
                                ));
                                ops.push(store(field, *dimensions, slots[changed]));
                                reload(&mut ops);
                                edits.before.entry(index).or_default().extend(ops);
                            } else {
                                if let Some(receiver) = receiver {
                                    ops.push(Opcode::Astore(receiver));
                                }
                                let mut values = Vec::new();
                                if let Some(receiver) = receiver {
                                    values.push(Opcode::Aload(receiver));
                                }
                                reload(&mut values);
                                let mut taken = arguments.len() + usize::from(receiver.is_some());
                                if injection.action == Action::WrapWithCondition {
                                    // The call runs only when the handler says so; it returns
                                    // nothing, as `@WrapWithCondition` requires.
                                    if !result.ends_with('V') {
                                        return None;
                                    }
                                    ops.extend(call_handler(
                                        target, &snapshot, injection, values, taken,
                                    ));
                                    let mut call = Vec::new();
                                    if let Some(receiver) = receiver {
                                        call.push(Opcode::Aload(receiver));
                                    }
                                    reload(&mut call);
                                    call.push(opcode.clone());
                                    ops.push(Opcode::Ifeq(((call.len() + 1) * STEP) as i32));
                                    ops.extend(call);
                                    edits.replace.insert(index, ops);
                                    continue;
                                }
                                if injection.action == Action::WrapOperation {
                                    // The original call, as an object the handler may run.
                                    let class =
                                        format!("pumpkin/mixin/Operation${}", *next_operation);
                                    *next_operation += 1;
                                    operations.push((
                                        class.clone(),
                                        operation_body(
                                            opcode,
                                            receiver.map(|_| member.class_name.as_ref()),
                                            &member.name_and_type.descriptor,
                                        ),
                                        None,
                                    ));
                                    values.push(Opcode::New(Cow::Owned(class.clone())));
                                    values.push(Opcode::Dup);
                                    values.push(Opcode::Invokespecial(member_ref(
                                        &class, "<init>", "()V",
                                    )));
                                    taken += 1;
                                }
                                ops.extend(call_handler(
                                    target, &snapshot, injection, values, taken,
                                ));
                                edits.replace.insert(index, ops);
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    code.max_locals = locals.next;
    code.max_stack = code.max_stack.saturating_add(16);
    splice(code, edits);
    Some(operations)
}

/// What weaving left: the targets whose mixins use something unsupported, with the reason
/// (their methods must not compile as vanilla), and the methods it added to its targets as
/// class, name and descriptor, which are not part of their classes' API.
pub(super) struct Woven {
    pub(super) refused: Vec<(String, String)>,
    pub(super) added: BTreeSet<(String, String, String)>,
    /// Mixins whose target is not among the classes, as Minecraft's are in a mod: the
    /// server's. They stay classes of their own, by target, and the server runs their handlers.
    pub(super) server: BTreeMap<String, String>,
    /// Whether some mixin joined a class of the JAR.
    pub(super) any_woven: bool,
}

/// Weaves the configured mixins into their targets and drops the mixin classes.
/// The accessor and invoker interfaces of the configured mixins whose target is a server class
/// (no class of the JARs): what Mixin makes the target implement, resolved here into the
/// target's own members, which the server serves as any other.
/// - An instance `@Accessor` or `@Invoker` called through the interface becomes the target's
///   field read or write or method call.
/// - A static one, or an invoker of a constructor, gets a body in the interface: the target's
///   static field or method, or `new` and its constructor.
/// - A cast or test of the interface is of the target.
///
/// The names it resolved, which are no mixins to weave.
pub(super) fn server_accessors(parsed: &mut [ClassFile<'_>], mixins: &[String]) -> BTreeSet<String> {
    // (interface, method, descriptor) -> what replaces a call through it.
    let mut calls: HashMap<(String, String, String), Opcode<'static>> = HashMap::new();
    let mut retargeted: HashMap<String, String> = HashMap::new();
    let mut bodies: Vec<(String, String, String, Vec<Opcode<'static>>)> = Vec::new();
    let defined: BTreeSet<String> = parsed.iter().map(|class| class.this_class.to_string()).collect();
    for class in parsed.iter() {
        let name = class.this_class.to_string();
        if !mixins.contains(&name) || !class.access_flags.contains(cafebabe::ClassAccessFlags::INTERFACE) {
            continue;
        }
        let [target] = <[String; 1]>::try_from(targets(class)).unwrap_or_else(|_| [String::new()]);
        if target.is_empty() || defined.contains(&target) {
            continue;
        }
        let mut all = true;
        for method in &class.methods {
            let descriptor = method.descriptor.to_string();
            let is_static = method.access_flags.contains(MethodAccessFlags::STATIC);
            let returned = descriptor.rsplit_once(')').map(|(_, returned)| returned.to_owned()).unwrap_or_default();
            let key = (name.clone(), method.name.to_string(), descriptor.clone());
            match member(method, true) {
                Member::Accessor { field, setter } => {
                    let field_type = if setter {
                        descriptor.trim_start_matches('(').split_once(')').map(|(parameters, _)| parameters.to_owned()).unwrap_or_default()
                    } else {
                        returned.clone()
                    };
                    let reference = member_ref(&target, &field, &field_type);
                    let op = match (is_static, setter) {
                        (false, false) => Opcode::Getfield(reference),
                        (false, true) => Opcode::Putfield(reference),
                        (true, false) => Opcode::Getstatic(reference),
                        (true, true) => Opcode::Putstatic(reference),
                    };
                    if is_static {
                        let mut ops = Vec::new();
                        if setter && let Some(value) = method.descriptor.parameters.first() {
                            ops.push(load(&value.field_type, value.dimensions, 0));
                        }
                        ops.push(op);
                        ops.push(returning(&method.descriptor.return_type));
                        bodies.push((name.clone(), method.name.to_string(), descriptor, ops));
                    } else {
                        calls.insert(key, op);
                    }
                }
                Member::Invoker { method: invoked } if invoked == "<init>" => {
                    // A static factory: `new` of the target and its constructor with the arguments.
                    let constructor = format!("{}V", descriptor.rsplit_once(')').map(|(parameters, _)| format!("{parameters})")).unwrap_or_default());
                    let mut ops = vec![Opcode::New(Cow::Owned(target.clone())), Opcode::Dup];
                    let mut slot = 0;
                    for parameter in &method.descriptor.parameters {
                        ops.push(load(&parameter.field_type, parameter.dimensions, slot));
                        slot += if wide(&parameter.field_type, parameter.dimensions) { 2 } else { 1 };
                    }
                    ops.push(Opcode::Invokespecial(member_ref(&target, "<init>", &constructor)));
                    ops.push(Opcode::Areturn);
                    bodies.push((name.clone(), method.name.to_string(), descriptor, ops));
                }
                Member::Invoker { method: invoked } => {
                    if is_static {
                        let mut ops = Vec::new();
                        let mut slot = 0;
                        for parameter in &method.descriptor.parameters {
                            ops.push(load(&parameter.field_type, parameter.dimensions, slot));
                            slot += if wide(&parameter.field_type, parameter.dimensions) { 2 } else { 1 };
                        }
                        ops.push(Opcode::Invokestatic(member_ref(&target, &invoked, &descriptor)));
                        ops.push(returning(&method.descriptor.return_type));
                        bodies.push((name.clone(), method.name.to_string(), descriptor, ops));
                    } else {
                        calls.insert(key, Opcode::Invokevirtual(member_ref(&target, &invoked, &descriptor)));
                    }
                }
                _ => all = false,
            }
        }
        if all {
            retargeted.insert(name, target);
        }
    }
    // Bodies of the static members, in their interfaces.
    for (interface, method_name, descriptor, ops) in bodies {
        let Some(class) = parsed.iter_mut().find(|class| *class.this_class == *interface) else {
            continue;
        };
        if let Some(method) = class.methods.iter_mut().find(|m| m.name == method_name.as_str() && m.descriptor.to_string() == descriptor) {
            let locals = u16::try_from(method.descriptor.parameters.len() * 2 + 1).unwrap_or(u16::MAX);
            method.access_flags.remove(MethodAccessFlags::ABSTRACT);
            method.attributes = vec![code_attribute(ops, locals)];
        }
    }
    // Calls through the interfaces, and its casts and tests.
    for class in parsed.iter_mut() {
        for method in &mut class.methods {
            let Some(code) = code_of(method) else {
                continue;
            };
            for bytecode in code.bytecode.iter_mut() {
                for (_, opcode) in &mut bytecode.opcodes {
                    let replacement = match &*opcode {
                        Opcode::Invokeinterface(call, _) => calls
                            .get(&(call.class_name.to_string(), call.name_and_type.name.to_string(), call.name_and_type.descriptor.to_string()))
                            .cloned(),
                        Opcode::Checkcast(ObjectArrayType::BinaryName(name)) => retargeted
                            .get(name.as_ref())
                            .map(|target| Opcode::Checkcast(ObjectArrayType::BinaryName(Cow::Owned(target.clone())))),
                        Opcode::Instanceof(ObjectArrayType::BinaryName(name)) => retargeted
                            .get(name.as_ref())
                            .map(|target| Opcode::Instanceof(ObjectArrayType::BinaryName(Cow::Owned(target.clone())))),
                        _ => None,
                    };
                    if let Some(replacement) = replacement {
                        *opcode = replacement;
                    }
                }
            }
        }
    }
    retargeted.into_keys().collect()
}

pub(super) fn weave(parsed: &mut Vec<ClassFile<'_>>, mixins: &[String]) -> Woven {
    let mut refused = Vec::new();
    let mut added = BTreeSet::new();
    let mut server = BTreeMap::new();
    let mut any_woven = false;
    let mut operations: Operations<'_> = Vec::new();
    let mut next_operation = 0;
    let wanted: BTreeSet<&str> = mixins.iter().map(String::as_str).collect();
    let mut index = 0;
    while index < parsed.len() {
        let name = parsed[index].this_class.to_string();
        if !wanted.contains(name.as_str()) {
            index += 1;
            continue;
        }
        let mut mixin = parsed.remove(index);
        let found = targets(&mixin);
        let [target] = found.as_slice() else {
            refused.extend(
                found
                    .into_iter()
                    .map(|t| (t, "Mixin con varios objetivos".to_owned())),
            );
            continue;
        };
        let Some(at) = parsed
            .iter()
            .position(|class| &*class.this_class == target.as_str())
        else {
            server.insert(name, target.clone());
            parsed.insert(index, mixin);
            index += 1;
            continue;
        };
        let interface = mixin
            .access_flags
            .contains(cafebabe::ClassAccessFlags::INTERFACE);
        let plan: Vec<Member> = mixin.methods.iter().map(|m| member(m, interface)).collect();
        if let Some(reason) = plan.iter().find_map(|member| match member {
            Member::Unsupported(reason) => Some(reason.clone()),
            _ => None,
        }) {
            refused.push((target.clone(), reason));
            continue;
        }
        // A static initializer joins the target's, when it is straight-line code; a
        // constructor may only call its superclass.
        let mut static_code = None;
        let mut refusal = None;
        for method in &mixin.methods {
            let kind = match method.name.as_ref() {
                "<init>" => true,
                "<clinit>" => false,
                _ => continue,
            };
            let Some(ops) = super::unique_code_body(method)
                .ok()
                .and_then(|body| body.bytecode.as_ref())
                .map(|code| {
                    code.opcodes
                        .iter()
                        .map(|(_, op)| op.clone())
                        .collect::<Vec<_>>()
                })
            else {
                continue;
            };
            match snippet(ops, kind) {
                // Real Mixin did not merge an instance field initializer into the target's
                // constructor in the reference, so a mixin constructor with code refuses.
                Some(code) if kind && code.is_empty() => {}
                Some(_) if kind => refusal = Some("Mixin con constructor propio"),
                Some(code) => static_code = Some(code),
                None => {
                    refusal = Some(if kind {
                        "Mixin con constructor propio"
                    } else {
                        "Mixin con inicializador estático"
                    });
                }
            }
        }
        if let Some(reason) = refusal {
            refused.push((target.clone(), reason.to_owned()));
            continue;
        }
        any_woven = true;
        let target_class = &mut parsed[at];
        let moved_lambdas = join_lambdas(&mut mixin, target_class);
        if interface && let Ok(accessor) = ClassName::try_from(Cow::Owned(name.clone())) {
            target_class.interfaces.push(accessor);
        }
        // Fields not shadowed join the target.
        for field in std::mem::take(&mut mixin.fields) {
            let shadow = annotations(&field.attributes).any(|a| annotation_name(a) == "Shadow");
            if !shadow && !target_class.fields.iter().any(|f| f.name == field.name) {
                target_class.fields.push(field);
            }
        }
        let mut injections: Vec<Injection> = Vec::new();
        let mut accessors: Vec<(MethodInfo<'_>, Member)> = Vec::new();
        for (mut method, plan) in std::mem::take(&mut mixin.methods).into_iter().zip(plan) {
            match plan {
                Member::Shadow | Member::Unsupported(_) => {}
                _ if method.name == "<init>" || method.name == "<clinit>" => {}
                Member::Copy | Member::Inject(_) | Member::Overwrite => {
                    let plan_kind = if matches!(plan, Member::Overwrite) {
                        PlanKind::Overwrite
                    } else {
                        PlanKind::Added
                    };
                    retarget(&mut method, &name, target);
                    if let Some(bytecode) = code_of(&mut method).and_then(|code| code.bytecode.as_mut()) {
                        shift_lambdas(bytecode.opcodes.iter_mut().map(|(_, op)| op), moved_lambdas);
                    }
                    if let Member::Inject(found) = plan {
                        injections.extend(found);
                    }
                    if let Some(old) = target_class
                        .methods
                        .iter()
                        .position(|m| m.name == method.name && m.descriptor == method.descriptor)
                    {
                        target_class.methods.remove(old);
                    }
                    // An `@Overwrite` keeps the method the class already had.
                    if !matches!(plan_kind, PlanKind::Overwrite) {
                        added.insert((
                            target.clone(),
                            method.name.to_string(),
                            method.descriptor.to_string(),
                        ));
                    }
                    target_class.methods.push(method);
                }
                accessor @ (Member::Accessor { .. } | Member::Invoker { .. }) => {
                    accessors.push((method, accessor));
                }
            }
        }
        if let Some(mut code) = static_code {
            retarget_ops(&mut code, &name, target);
            shift_lambdas(code.iter_mut(), moved_lambdas);
            if let Some(method) = target_class
                .methods
                .iter_mut()
                .find(|m| m.name == "<clinit>")
            {
                if let Some(body) = code_of(method)
                    && let Some(bytecode) = body.bytecode.as_ref()
                {
                    let mut edits = Edits::default();
                    for (index, (_, op)) in bytecode.opcodes.iter().enumerate() {
                        if matches!(op, Opcode::Return) {
                            edits.before.insert(index, code.clone());
                        }
                    }
                    body.max_stack = body.max_stack.saturating_add(8);
                    splice(body, edits);
                }
            } else {
                code.push(Opcode::Return);
                let initializer = MethodInfo {
                    access_flags: MethodAccessFlags::STATIC,
                    name: Cow::Borrowed("<clinit>"),
                    descriptor: cafebabe::descriptors::MethodDescriptor {
                        parameters: Vec::new(),
                        return_type: ReturnDescriptor::Void,
                    },
                    attributes: vec![code_attribute(code, 0)],
                };
                target_class.methods.push(initializer);
            }
        }
        for (method, accessor) in accessors {
            if let Some(generated) = generate(target, target_class, method, &accessor) {
                target_class.methods.push(generated);
            } else {
                refused.push((
                    target.clone(),
                    "@Accessor o @Invoker sin destino".to_owned(),
                ));
            }
        }
        for injection in &injections {
            let matches: Vec<usize> = target_class
                .methods
                .iter()
                .enumerate()
                .filter(|(_, m)| {
                    m.name == injection.method
                        && injection
                            .descriptor
                            .as_ref()
                            .is_none_or(|d| m.descriptor.to_string() == *d)
                })
                .map(|(i, _)| i)
                .collect();
            if matches.is_empty() {
                refused.push((
                    target.clone(),
                    format!("@Inject sin destino {}", injection.method),
                ));
            }
            if injection.action == Action::WrapMethod {
                for found in matches {
                    let original = &target_class.methods[found];
                    added.insert((
                        target.clone(),
                        format!("wrapped$original${}", original.name),
                        original.descriptor.to_string(),
                    ));
                    let made =
                        wrap_method(target, target_class, found, injection, &mut next_operation);
                    operations.push(made);
                }
                continue;
            }
            for found in matches {
                match inject(
                    target,
                    &mut target_class.methods[found],
                    &[injection],
                    &mut next_operation,
                ) {
                    Some(made) => operations.extend(made),
                    None => refused.push((
                        target.clone(),
                        format!("@At sin coincidencia en {}", injection.method),
                    )),
                }
            }
        }
    }
    // Each wrapped operation is a copy of the template with its own name and `call`.
    for (class, body, receiver) in operations {
        let Ok(mut made) = cafebabe::parse_class(super::OPERATION_TEMPLATE) else {
            continue;
        };
        let Ok(name) = ClassName::try_from(Cow::Owned(class)) else {
            continue;
        };
        made.this_class = name;
        if let Some(owner) = receiver
            && let Ok(owner) = ClassName::try_from(Cow::Owned(owner))
        {
            made.fields.push(cafebabe::FieldInfo {
                access_flags: cafebabe::FieldAccessFlags::PRIVATE,
                name: Cow::Borrowed(RECEIVER),
                descriptor: cafebabe::descriptors::FieldDescriptor {
                    dimensions: 0,
                    field_type: FieldType::Object(owner),
                },
                attributes: Vec::new(),
            });
        }
        if let Some(call) = made.methods.iter_mut().find(|method| method.name == "call")
            && let Some(code) = code_of(call)
            && let Some(bytecode) = code.bytecode.as_mut()
        {
            bytecode.opcodes = body
                .into_iter()
                .enumerate()
                .map(|(index, op)| (index * STEP, op))
                .collect();
            code.max_locals = 2;
            code.max_stack = 16;
            code.exception_table.clear();
            code.attributes.clear();
        }
        parsed.push(made);
    }
    Woven {
        refused,
        added,
        server,
        any_woven,
    }
}

/// The method an accessor interface declares, implemented on the target.
fn generate<'a>(
    target: &str,
    class: &ClassFile<'a>,
    mut method: MethodInfo<'a>,
    accessor: &Member,
) -> Option<MethodInfo<'a>> {
    let mut ops: Vec<Opcode<'a>> = Vec::new();
    let parameters = method.descriptor.parameters.clone();
    match accessor {
        Member::Accessor { field, setter } => {
            let found = class.fields.iter().find(|f| f.name == field.as_str())?;
            let is_static = found
                .access_flags
                .contains(cafebabe::FieldAccessFlags::STATIC);
            let reference = member_ref(target, field, &found.descriptor.to_string());
            if !is_static {
                ops.push(Opcode::Aload(0));
            }
            if *setter {
                let value = parameters.first()?;
                ops.push(load(
                    &value.field_type,
                    value.dimensions,
                    u16::from(!is_static),
                ));
                ops.push(if is_static {
                    Opcode::Putstatic(reference)
                } else {
                    Opcode::Putfield(reference)
                });
                ops.push(Opcode::Return);
            } else {
                ops.push(if is_static {
                    Opcode::Getstatic(reference)
                } else {
                    Opcode::Getfield(reference)
                });
                ops.push(returning(&method.descriptor.return_type));
            }
        }
        Member::Invoker { method: name } => {
            let found = class.methods.iter().find(|m| {
                m.name == name.as_str() && m.descriptor.parameters == method.descriptor.parameters
            })?;
            let is_static = found.access_flags.contains(MethodAccessFlags::STATIC);
            let descriptor = found.descriptor.to_string();
            if !is_static {
                ops.push(Opcode::Aload(0));
            }
            let mut slot = 1;
            for parameter in &parameters {
                ops.push(load(&parameter.field_type, parameter.dimensions, slot));
                slot += if wide(&parameter.field_type, parameter.dimensions) {
                    2
                } else {
                    1
                };
            }
            ops.push(if is_static {
                Opcode::Invokestatic(member_ref(target, name, &descriptor))
            } else {
                Opcode::Invokevirtual(member_ref(target, name, &descriptor))
            });
            ops.push(returning(&method.descriptor.return_type));
        }
        _ => return None,
    }
    method.access_flags = MethodAccessFlags::PUBLIC;
    let max_locals = u16::try_from(parameters.len() * 2 + 1).unwrap_or(u16::MAX);
    method.attributes = vec![AttributeInfo {
        name: Cow::Borrowed("Code"),
        data: AttributeData::Code(CodeData {
            max_stack: max_locals + 2,
            max_locals,
            code: &[],
            bytecode: Some(ByteCode {
                opcodes: ops
                    .into_iter()
                    .enumerate()
                    .map(|(index, op)| (index * STEP, op))
                    .collect(),
            }),
            exception_table: Vec::new(),
            attributes: Vec::new(),
        }),
    }];
    Some(method)
}

const ON_RELOAD_DESCRIPTOR: &str =
    "(Lnet/minecraft/server/packs/resources/ResourceManager;)V";
const RELOAD_DESCRIPTOR: &str = "(Lnet/minecraft/server/packs/resources/PreparableReloadListener$PreparationBarrier;Lnet/minecraft/server/packs/resources/ResourceManager;Lnet/minecraft/util/profiling/ProfilerFiller;Lnet/minecraft/util/profiling/ProfilerFiller;Ljava/util/concurrent/Executor;Ljava/util/concurrent/Executor;)Ljava/util/concurrent/CompletableFuture;";

/// Adds synchronous `PreparableReloadListener.reload(...)` forwarders to classes defining
/// `ResourceManagerReloadListener.onResourceManagerReload(ResourceManager)` without their own
/// `reload(...)` implementation, returning `CompletableFuture.completedFuture(null)`.
pub(super) fn synthesize_sync_reloaders(parsed: &mut [ClassFile<'_>]) {
    let Some(descriptor) = method_descriptor(RELOAD_DESCRIPTOR) else {
        return;
    };
    for class in parsed
        .iter_mut()
        .filter(|class| !class.this_class.starts_with("pumpkin/library/"))
    {
        if class
            .access_flags
            .intersects(ClassAccessFlags::INTERFACE | ClassAccessFlags::ABSTRACT)
        {
            continue;
        }
        let has_on_reload = class.methods.iter().any(|method| {
            !method.access_flags.contains(MethodAccessFlags::STATIC)
                && method.name == "onResourceManagerReload"
                && method.descriptor.to_string() == ON_RELOAD_DESCRIPTOR
        });
        let has_reload = class.methods.iter().any(|method| {
            !method.access_flags.contains(MethodAccessFlags::STATIC)
                && method.name == "reload"
                && method.descriptor.to_string() == RELOAD_DESCRIPTOR
        });
        if !has_on_reload || has_reload {
            continue;
        }
        let this_class = class.this_class.to_string();
        let ops = vec![
            Opcode::Aload(0),
            Opcode::Aload(2),
            Opcode::Invokevirtual(member_ref(
                &this_class,
                "onResourceManagerReload",
                ON_RELOAD_DESCRIPTOR,
            )),
            Opcode::AconstNull,
            Opcode::Invokestatic(member_ref(
                "java/util/concurrent/CompletableFuture",
                "completedFuture",
                "(Ljava/lang/Object;)Ljava/util/concurrent/CompletableFuture;",
            )),
            Opcode::Areturn,
        ];
        class.methods.push(MethodInfo {
            access_flags: MethodAccessFlags::PUBLIC | MethodAccessFlags::SYNTHETIC,
            name: Cow::Borrowed("reload"),
            descriptor: descriptor.clone(),
            attributes: vec![code_attribute(ops, 7)],
        });
    }
}

/// Entry points the host invokes on registered `SERVER_DATA` reload listeners, plus the
/// `HostStreams` helpers used to build `ResourceManager` streams and result maps.
pub(super) fn reload_exports(parsed: &[ClassFile<'_>]) -> Vec<(String, String, String)> {
    let mut exports = Vec::new();
    for class in parsed
        .iter()
        .filter(|class| !class.this_class.starts_with("pumpkin/library/"))
    {
        if class
            .access_flags
            .intersects(ClassAccessFlags::INTERFACE | ClassAccessFlags::ABSTRACT)
        {
            continue;
        }
        for method in &class.methods {
            if method.access_flags.contains(MethodAccessFlags::STATIC) {
                continue;
            }
            let descriptor = method.descriptor.to_string();
            let keep = matches!(
                (method.name.as_ref(), descriptor.as_str()),
                ("reload", RELOAD_DESCRIPTOR)
                    | ("onResourceManagerReload", ON_RELOAD_DESCRIPTOR)
                    | ("getFabricId", "()Lnet/minecraft/resources/ResourceLocation;")
                    | ("getFabricDependencies", "()Ljava/util/Collection;")
            );
            if keep {
                exports.push((
                    class.this_class.to_string(),
                    method.name.to_string(),
                    descriptor,
                ));
            }
        }
    }
    // What turns the mod's values into data with its codecs.
    // and what runs its entities.
    for class in parsed.iter().filter(|class| matches!(&*class.this_class, "pumpkin/codecs/Payloads" | "pumpkin/codecs/Packets" | "pumpkin/codecs/Entities" | "pumpkin/codecs/Menus" | "pumpkin/codecs/RecipeManager" | "pumpkin/codecs/Inventory" | "net/minecraft/world/entity/Riders")) {
        exports.extend(class.methods.iter().filter(|method| method.access_flags.contains(MethodAccessFlags::STATIC)).map(
            |method| (class.this_class.to_string(), method.name.to_string(), method.descriptor.to_string()),
        ));
    }
    if parsed
        .iter()
        .any(|class| &*class.this_class == "pumpkin/library/HostStreams")
    {
        for (name, descriptor) in [
            ("openHandle", "(I)Ljava/io/InputStream;"),
            ("openReader", "(I)Ljava/io/BufferedReader;"),
            ("newLinkedHashMap", "()Ljava/util/Map;"),
            (
                "mapPut",
                "(Ljava/util/Map;Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;",
            ),
        ] {
            exports.push((
                "pumpkin/library/HostStreams".to_owned(),
                name.to_owned(),
                descriptor.to_owned(),
            ));
        }
    }
    exports
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_neoforge_mod_takes_the_mixins_of_its_mods_toml_and_not_fabric_mod_json() {
        let resources: HashMap<String, String> = [
            ("fabric.mod.json", r#"{"mixins": ["fabric.mixins.json"]}"#),
            (
                "fabric.mixins.json",
                r#"{"package": "a.fabric", "mixins": ["F"]}"#,
            ),
            (
                "META-INF/neoforge.mods.toml",
                "modLoader = \"javafml\"\n[[mixins]]\nconfig = \"neo.mixins.json\"\n",
            ),
            (
                "neo.mixins.json",
                r#"{"package": "a.neo", "mixins": ["N"], "client": ["C"]}"#,
            ),
        ]
        .into_iter()
        .map(|(name, text)| (name.to_owned(), text.to_owned()))
        .collect();
        assert_eq!(configured(&resources, None), ["a/fabric/F"]);
        assert_eq!(configured(&resources, Some(Fml::NeoForge)), ["a/neo/N"]);
    }

    #[test]
    fn synthesizes_sync_reloader_forwarder_and_exports_host_streams() {
        let streams =
            cafebabe::parse_class(include_bytes!("jdk/library/HostStreams.class")).unwrap();
        let mut dummy = cafebabe::parse_class(include_bytes!("jdk/library/HostStreams.class")).unwrap();
        dummy.access_flags = ClassAccessFlags::PUBLIC;
        dummy.this_class = ClassName::try_from(Cow::Borrowed("example/SyncReloader")).unwrap();
        dummy.methods = vec![MethodInfo {
            access_flags: MethodAccessFlags::PUBLIC,
            name: Cow::Borrowed("onResourceManagerReload"),
            descriptor: method_descriptor(ON_RELOAD_DESCRIPTOR).unwrap(),
            attributes: Vec::new(),
        }];
        let mut classes = vec![dummy, streams];
        synthesize_sync_reloaders(&mut classes);
        let exports = reload_exports(&classes);
        assert!(exports.contains(&(
            "example/SyncReloader".to_owned(),
            "reload".to_owned(),
            RELOAD_DESCRIPTOR.to_owned(),
        )));
        assert!(exports.contains(&(
            "pumpkin/library/HostStreams".to_owned(),
            "openReader".to_owned(),
            "(I)Ljava/io/BufferedReader;".to_owned(),
        )));
    }
}
