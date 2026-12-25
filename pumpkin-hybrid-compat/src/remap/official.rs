//! The parts of an older version's official server that a mod's code runs against its own
//! objects and never the world's: the codec library, the network buffers and their codecs.
//! They are read from the instance's own server JAR, given Mojang's names, and compiled with the
//! mods (`aot::general::compile_group`), so the host serves none of them.

use std::{
    collections::HashMap,
    fs::File,
    io::{Cursor, Read, Write},
    path::Path,
};

use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

use super::{java_descriptor, remap_descriptor};
use crate::Result;

/// The classes of Minecraft taken, each with its nested ones; a name that ends in `/` is a package,
/// one that ends in `;` leaves its nested ones to the host, and one that starts with `!` is the
/// host's although its package is taken.
const MINECRAFT: [&str; 178] = [
    "net/minecraft/world/LockCode",
    "net/minecraft/network/protocol/common/custom/CustomPacketPayload;",
    "net/minecraft/network/codec/",
    "net/minecraft/util/ExtraCodecs",
    "net/minecraft/util/ByIdMap",
    "net/minecraft/util/Mth",
    "net/minecraft/world/entity/projectile/ProjectileUtil",
    "net/minecraft/world/entity/vehicle/DismountHelper",
    "net/minecraft/commands/arguments/EntityAnchorArgument$Anchor",
    "net/minecraft/world/level/entity/EntityTypeTest",
    "net/minecraft/util/StringRepresentable",
    "net/minecraft/core/UUIDUtil",
    "net/minecraft/nbt/NbtOps",
    "net/minecraft/network/VarInt",
    "net/minecraft/network/VarLong",
    "net/minecraft/network/FriendlyByteBuf",
    "net/minecraft/network/RegistryFriendlyByteBuf",
    "net/minecraft/resources/DelegatingOps",
    "net/minecraft/resources/RegistryOps",
    // What a mod's creatures are made of: their state, movement and AI run compiled, and what
    // they ask of the world is the host's.
    "net/minecraft/network/syncher/",
    "net/minecraft/util/CrudeIncrementalIntIdentityHashBiMap",
    "net/minecraft/util/ClassTreeIdRegistry",
    "net/minecraft/world/damagesource/",
    "net/minecraft/world/entity/ai/",
    "!net/minecraft/world/entity/ai/attributes/DefaultAttributes",
    "!net/minecraft/world/entity/ai/village/",
    "net/minecraft/world/entity/schedule/",
    "net/minecraft/world/level/pathfinder/",
    "!net/minecraft/world/level/pathfinder/PathComputationType",
    "net/minecraft/world/level/entity/EntityAccess",
    "net/minecraft/world/level/entity/EntityInLevelCallback",
    "net/minecraft/world/level/entity/UUIDLookup",
    "net/minecraft/world/entity/Entity",
    "net/minecraft/world/entity/LivingEntity",
    "net/minecraft/world/entity/Mob",
    "net/minecraft/world/entity/PathfinderMob",
    "net/minecraft/world/entity/AgeableMob",
    "net/minecraft/world/entity/TamableAnimal",
    "net/minecraft/world/entity/animal/Animal",
    "net/minecraft/world/entity/animal/ShoulderRidingEntity",
    "net/minecraft/world/entity/projectile/Projectile",
    "net/minecraft/world/entity/projectile/ThrowableProjectile",
    "net/minecraft/world/entity/projectile/ThrowableItemProjectile",
    "net/minecraft/world/entity/projectile/ItemSupplier",
    "net/minecraft/world/entity/projectile/FishingHook",
    "net/minecraft/world/entity/vehicle/VehicleEntity",
    "net/minecraft/world/entity/vehicle/Boat",
    "net/minecraft/world/entity/Attackable",
    "net/minecraft/world/entity/EntitySelector",
    "net/minecraft/world/entity/HasCustomInventoryScreen",
    "net/minecraft/world/entity/Leashable",
    "net/minecraft/world/entity/OwnableEntity",
    "net/minecraft/world/entity/PlayerRideable",
    "net/minecraft/world/entity/PlayerRideableJumping",
    "net/minecraft/world/entity/Shearable",
    "net/minecraft/world/entity/Targeting",
    "net/minecraft/world/entity/TraceableEntity",
    "net/minecraft/world/entity/VariantHolder",
    "net/minecraft/world/entity/WalkAnimationState",
    // Values, which cross to the host as its own (`server_mixins::values`).
    "net/minecraft/core/BlockPos",
    "net/minecraft/core/GlobalPos",
    "net/minecraft/core/Position",
    "net/minecraft/core/Rotations",
    "net/minecraft/core/SectionPos",
    "net/minecraft/core/Vec3i",
    "net/minecraft/core/dispenser/DispenseItemBehavior",
    "net/minecraft/world/entity/EntityAttachment",
    "net/minecraft/world/entity/EntityAttachments",
    "net/minecraft/world/entity/EntityDimensions",
    "net/minecraft/world/entity/EquipmentSlot",
    "net/minecraft/world/entity/EquipmentSlotGroup",
    "net/minecraft/world/entity/Pose",
    "net/minecraft/world/level/ChunkPos",
    "net/minecraft/world/level/ClipContext",
    "net/minecraft/world/phys/AABB",
    "net/minecraft/world/phys/BlockHitResult",
    "net/minecraft/world/phys/EntityHitResult",
    "net/minecraft/world/phys/HitResult",
    "net/minecraft/world/phys/Vec2",
    "net/minecraft/world/phys/Vec3",
    "net/minecraft/world/phys/shapes/",
    "net/minecraft/core/AxisCycle",
    "net/minecraft/core/Direction",
    "net/minecraft/world/entity/MoverType",
    "net/minecraft/world/entity/MobSpawnType",
    "net/minecraft/world/entity/HumanoidArm",
    "net/minecraft/world/Difficulty",
    "net/minecraft/world/DifficultyInstance",
    "net/minecraft/world/InteractionResult",
    "net/minecraft/world/InteractionResultHolder",
    "net/minecraft/world/ItemInteractionResult",
    "net/minecraft/world/effect/",
    "net/minecraft/world/entity/PortalProcessor",
    "net/minecraft/world/entity/SlotAccess",
    "net/minecraft/world/entity/projectile/ProjectileDeflection",
    "net/minecraft/world/item/ItemUtils",
    "net/minecraft/world/item/UseAnim",
    "net/minecraft/world/level/gameevent/GameEvent$Context",
    // The crops and saplings, whose growth and survival a mod's inherits.
    "net/minecraft/world/level/block/BushBlock",
    "net/minecraft/world/level/block/CropBlock",
    "net/minecraft/world/level/block/SaplingBlock",
    "net/minecraft/world/level/block/grower/TreeGrower",
    // A mod's block entities, and what places a block.
    // Mixins give a hive occupants of their own.
    "net/minecraft/world/level/block/entity/BeehiveBlockEntity$Occupant",
    "net/minecraft/world/item/component/CustomData",
    "net/minecraft/world/level/block/entity/BlockEntity",
    "net/minecraft/world/level/block/entity/BlockEntityTicker",
    "net/minecraft/world/level/block/entity/BaseContainerBlockEntity",
    "net/minecraft/world/level/block/entity/RandomizableContainerBlockEntity",
    "net/minecraft/world/level/block/entity/ContainerOpenersCounter",
    "net/minecraft/world/level/block/RenderShape",
    "net/minecraft/world/level/block/state/properties/AttachFace",
    "net/minecraft/world/level/block/state/properties/DoubleBlockHalf",
    "net/minecraft/world/item/context/",
    "net/minecraft/world/ContainerHelper",
    // The menus a mod opens and the recipes they craft (`Menus` and `RecipeManager` in
    // `pumpkin.codecs`): the engine only shows them.
    "net/minecraft/world/Container",
    "net/minecraft/world/ContainerListener",
    "net/minecraft/world/MenuProvider",
    "net/minecraft/world/RandomizableContainer",
    "net/minecraft/world/SimpleContainer",
    "net/minecraft/world/SimpleMenuProvider",
    "net/minecraft/world/WorldlyContainer",
    "net/minecraft/world/inventory/AbstractContainerMenu",
    "net/minecraft/world/inventory/ChestMenu",
    "net/minecraft/world/inventory/ClickAction",
    "net/minecraft/world/inventory/ClickType",
    "net/minecraft/world/inventory/ContainerData",
    "net/minecraft/world/inventory/ContainerListener",
    "net/minecraft/world/inventory/ContainerSynchronizer",
    "net/minecraft/world/inventory/CraftingContainer",
    "net/minecraft/world/inventory/DataSlot",
    "net/minecraft/world/inventory/MenuConstructor",
    "net/minecraft/world/inventory/RecipeBookMenu",
    "net/minecraft/world/inventory/RecipeCraftingHolder",
    "net/minecraft/world/inventory/ResultContainer",
    "net/minecraft/world/inventory/SimpleContainerData",
    "net/minecraft/world/inventory/Slot",
    "net/minecraft/world/inventory/StackedContentsCompatible",
    "net/minecraft/recipebook/",
    "net/minecraft/world/level/storage/loot/BuiltInLootTables",
    "net/minecraft/world/entity/player/StackedContents",
    "net/minecraft/world/inventory/TransientCraftingContainer",
    "net/minecraft/world/item/crafting/CraftingInput",
    "net/minecraft/world/item/crafting/Recipe",
    "net/minecraft/world/item/crafting/RecipeHolder",
    "net/minecraft/world/item/crafting/RecipeInput",
    "net/minecraft/world/item/crafting/RecipeManager$CachedCheck",
    // Only so that `Recipe.CODEC` reaches the serializers of the mods.
    "net/minecraft/world/item/crafting/RecipeSerializer",
    "net/minecraft/world/item/crafting/ShapedRecipePattern",
    // What a mod's features are given.
    "net/minecraft/world/level/levelgen/feature/FeaturePlaceContext",
    "net/minecraft/world/level/levelgen/feature/configurations/FeatureConfiguration",
    "net/minecraft/world/level/levelgen/feature/configurations/BlockStateConfiguration",
    "net/minecraft/world/level/levelgen/feature/configurations/NoneFeatureConfiguration",
    "net/minecraft/world/level/levelgen/feature/configurations/SimpleBlockConfiguration",
    // What tells the clients about them, which write their own bytes.
    "net/minecraft/server/level/ServerEntity",
    "net/minecraft/network/protocol/Packet",
    "net/minecraft/network/protocol/PacketType",
    "net/minecraft/network/protocol/PacketFlow",
    "net/minecraft/network/protocol/BundlePacket",
    "net/minecraft/network/protocol/game/GamePacketTypes",
    "net/minecraft/network/protocol/game/VecDeltaCodec",
    "net/minecraft/network/protocol/game/ClientboundAddEntityPacket",
    "net/minecraft/network/protocol/game/ClientboundAnimatePacket",
    "net/minecraft/network/protocol/game/ClientboundBundlePacket",
    "net/minecraft/network/protocol/game/ClientboundDamageEventPacket",
    "net/minecraft/network/protocol/game/ClientboundEntityEventPacket",
    "net/minecraft/network/protocol/game/ClientboundHurtAnimationPacket",
    "net/minecraft/network/protocol/game/ClientboundMoveEntityPacket",
    "net/minecraft/network/protocol/game/ClientboundPlaceGhostRecipePacket",
    "net/minecraft/network/protocol/game/ClientboundProjectilePowerPacket",
    "net/minecraft/network/protocol/game/ClientboundRemoveEntitiesPacket",
    "net/minecraft/network/protocol/game/ClientboundRotateHeadPacket",
    "net/minecraft/network/protocol/game/ClientboundSetEntityDataPacket",
    "net/minecraft/network/protocol/game/ClientboundSetEntityLinkPacket",
    "net/minecraft/network/protocol/game/ClientboundSetEntityMotionPacket",
    "net/minecraft/network/protocol/game/ClientboundSetEquipmentPacket",
    "net/minecraft/network/protocol/game/ClientboundSetPassengersPacket",
    "net/minecraft/network/protocol/game/ClientboundTeleportEntityPacket",
    "net/minecraft/network/protocol/game/ClientboundUpdateAttributesPacket",
];
/// DataFixerUpper's, without its data fixers, whose builder is the compiler's model.
const DATA_FIXER_UPPER: [&str; 6] = [
    "com/mojang/serialization/",
    "com/mojang/datafixers/kinds/",
    "com/mojang/datafixers/util/",
    "com/mojang/datafixers/Products",
    "com/mojang/datafixers/DataFixer",
    "com/mojang/datafixers/DSL$TypeReference",
];

/// JOML's without its 4x4 matrices, which only the client uses, nor its memory access
/// (`MemUtil`, `Options` and `Runtime` are the compiler's models).
const JOML: [&str; 13] = [
    "org/joml/Math",
    "org/joml/Matrix3f",
    "org/joml/Matrix3fc",
    "org/joml/Quaternionf",
    "org/joml/Quaternionfc",
    "org/joml/Vector3f",
    "org/joml/Vector3fc",
    "org/joml/Vector3d",
    "org/joml/Vector3dc",
    "org/joml/Vector4f",
    "org/joml/Vector4fc",
    "org/joml/AxisAngle4d",
    "org/joml/AxisAngle4f",
];

fn selected(name: &str, among: &[&str]) -> bool {
    let named = |one: &str| {
        if let Some(alone) = one.strip_suffix(';') {
            return name == alone;
        }
        name.strip_prefix(one)
            .is_some_and(|rest| one.ends_with('/') || rest.is_empty() || rest.starts_with('$'))
    };
    let excluded = among.iter().filter_map(|one| one.strip_prefix('!')).any(named);
    !excluded && among.iter().any(|one| named(one))
}

/// The version's own tags the server gives the mods, its biomes and its loot (`worldgen::release_tags`).
// shortcut: not what blocks and entities drop, which stays the engine's; take those when a
// difference matters.
const TAGS: [&str; 12] = [
    "data/minecraft/tags/block/",
    "data/minecraft/tags/item/",
    "data/minecraft/tags/entity_type/",
    "data/minecraft/tags/worldgen/biome/",
    "data/minecraft/worldgen/biome/",
    "data/minecraft/loot_table/archaeology/",
    "data/minecraft/loot_table/chests/",
    "data/minecraft/loot_table/dispensers/",
    "data/minecraft/loot_table/equipment/",
    "data/minecraft/loot_table/gameplay/",
    "data/minecraft/loot_table/pots/",
    "data/minecraft/loot_table/spawners/",
];

/// Whether `library_jar` takes this class of Minecraft's, which then runs compiled with the mods.
pub(crate) fn compiled(name: &str) -> bool {
    selected(name, &MINECRAFT)
}

/// What `library_jar` takes, for the name of the file that keeps it.
pub fn library_selection() -> String {
    [MINECRAFT.join(" "), DATA_FIXER_UPPER.join(" "), JOML.join(" "), TAGS.join(" ")].join(" ")
}

/// Mojang's names by the official (obfuscated) ones.
#[derive(Default)]
struct Official {
    classes: HashMap<String, String>,
    /// Official owner, name and descriptor to the name.
    members: HashMap<(String, String, String), String>,
    /// An official class's superclass and interfaces.
    parents: HashMap<String, Vec<String>>,
}

impl Official {
    fn load(proguard: &str) -> Self {
        let lines = || proguard.lines().filter(|line| !line.starts_with('#'));
        let mut official = HashMap::new(); // named -> official
        for line in lines().filter(|line| !line.starts_with(' ')) {
            if let Some((name, short)) = line.strip_suffix(':').and_then(|line| line.split_once(" -> ")) {
                official.insert(name.replace('.', "/"), short.replace('.', "/"));
            }
        }
        let short = |class: &str| official.get(class).cloned().unwrap_or_else(|| class.to_owned());
        let mut members = HashMap::new();
        let mut owner = String::new();
        for line in lines() {
            let Some(member) = line.strip_prefix("    ") else {
                owner = line.split(" -> ").next().map_or_else(String::new, |name| short(&name.replace('.', "/")));
                continue;
            };
            // `[start:end:]type name[(args)][:start:end] -> official`.
            let Some((signature, obfuscated)) = member.rsplit_once(" -> ") else { continue };
            let signature = signature.trim_start_matches(|c: char| c.is_ascii_digit() || c == ':');
            let Some((kind, rest)) = signature.split_once(' ') else { continue };
            let rest = rest.split(':').next().unwrap_or(rest);
            let (name, descriptor) = match rest.split_once('(') {
                Some((name, arguments)) => {
                    let arguments: String = arguments
                        .trim_end_matches(')')
                        .split(',')
                        .filter(|argument| !argument.is_empty())
                        .map(java_descriptor)
                        .collect();
                    (name, format!("({arguments}){}", java_descriptor(kind)))
                }
                None => (rest, java_descriptor(kind)),
            };
            members.insert(
                (owner.clone(), obfuscated.to_owned(), remap_descriptor(&descriptor, short)),
                name.to_owned(),
            );
        }
        Self {
            classes: official.into_iter().map(|(name, short)| (short, name)).collect(),
            members,
            parents: HashMap::new(),
        }
    }

    fn class(&self, name: &str) -> String {
        if name.starts_with('[') {
            return self.descriptor(name);
        }
        self.classes.get(name).cloned().unwrap_or_else(|| name.to_owned())
    }

    fn descriptor(&self, descriptor: &str) -> String {
        remap_descriptor(descriptor, |class| self.class(class))
    }

    /// A member's name, which `owner` declares or inherits.
    fn member(&self, owner: &str, name: &str, descriptor: &str) -> String {
        let mut pending = vec![owner.to_owned()];
        while let Some(class) = pending.pop() {
            let key = (class, name.to_owned(), descriptor.to_owned());
            if let Some(found) = self.members.get(&key) {
                return found.clone();
            }
            pending.extend(self.parents.get(&key.0).into_iter().flatten().cloned());
        }
        name.to_owned()
    }
}

/// A class file's constant pool: each entry's bytes, by index, and the entries added.
struct Pool {
    entries: Vec<Vec<u8>>,
}

fn word(bytes: &[u8], at: usize) -> Result<usize> {
    Ok(usize::from(u16::from_be_bytes(
        bytes.get(at..at + 2).ok_or("clase truncada")?.try_into()?,
    )))
}

impl Pool {
    /// The pool and where the rest of the class starts.
    fn read(bytes: &[u8]) -> Result<(Self, usize)> {
        let count = word(bytes, 8)?;
        let mut entries = vec![Vec::new()];
        let mut at = 10;
        while entries.len() < count {
            let tag = *bytes.get(at).ok_or("clase truncada")?;
            let size = match tag {
                1 => 3 + word(bytes, at + 1)?,
                7 | 8 | 16 | 19 | 20 => 3,
                15 => 4,
                3 | 4 | 9 | 10 | 11 | 12 | 17 | 18 => 5,
                5 | 6 => 9,
                _ => return Err(format!("constante de clase desconocida {tag}").into()),
            };
            entries.push(bytes.get(at..at + size).ok_or("clase truncada")?.to_vec());
            at += size;
            if matches!(tag, 5 | 6) {
                entries.push(Vec::new());
            }
        }
        Ok((Self { entries }, at))
    }

    fn entry(&self, index: usize) -> Result<&[u8]> {
        Ok(self.entries.get(index).ok_or("constante inexistente")?)
    }

    fn text(&self, index: usize) -> Result<String> {
        Ok(String::from_utf8_lossy(self.entry(index)?.get(3..).unwrap_or_default()).into_owned())
    }

    /// The name of the class entry `index`.
    fn class(&self, index: usize) -> Result<String> {
        self.text(word(self.entry(index)?, 1)?)
    }

    fn add(&mut self, entry: Vec<u8>) -> Result<[u8; 2]> {
        let index = match self.entries.iter().position(|one| *one == entry) {
            Some(index) => index,
            None => {
                self.entries.push(entry);
                self.entries.len() - 1
            }
        };
        Ok(u16::try_from(index)?.to_be_bytes())
    }

    fn add_text(&mut self, text: &str) -> Result<[u8; 2]> {
        let mut entry = vec![1];
        entry.extend_from_slice(&u16::try_from(text.len())?.to_be_bytes());
        entry.extend_from_slice(text.as_bytes());
        self.add(entry)
    }
}

/// The class with Mojang's names. Its generic signatures, which nothing here reads, keep theirs.
fn renamed(bytes: &[u8], names: &Official) -> Result<Vec<u8>> {
    let (original, body) = Pool::read(bytes)?;
    let mut pool = Pool { entries: original.entries.clone() };
    let this = original.class(word(bytes, body + 2)?)?;
    for index in 1..original.entries.len() {
        let entry = original.entry(index)?;
        match entry.first() {
            Some(7) => {
                let name = pool.add_text(&names.class(&original.class(index)?))?;
                pool.entries[index][1..3].copy_from_slice(&name);
            }
            Some(16) => {
                let name = pool.add_text(&names.descriptor(&original.text(word(entry, 1)?)?))?;
                pool.entries[index][1..3].copy_from_slice(&name);
            }
            Some(tag @ (9 | 10 | 11 | 17 | 18)) => {
                let pair = original.entry(word(entry, 3)?)?;
                let (name, descriptor) = (original.text(word(pair, 1)?)?, original.text(word(pair, 3)?)?);
                // A lambda's method is its interface's, which it returns.
                let owner = if matches!(tag, 17 | 18) {
                    descriptor
                        .rsplit_once(")L")
                        .map_or_else(String::new, |(_, class)| class.trim_end_matches(';').to_owned())
                } else {
                    original.class(word(entry, 1)?)?
                };
                let name = if matches!(tag, 17 | 18) {
                    names.lambda(&owner, &name)
                } else {
                    names.member(&owner, &name, &descriptor)
                };
                let mut pair = vec![12];
                pair.extend_from_slice(&pool.add_text(&name)?);
                pair.extend_from_slice(&pool.add_text(&names.descriptor(&descriptor))?);
                let pair = pool.add(pair)?;
                pool.entries[index][3..5].copy_from_slice(&pair);
            }
            _ => {}
        }
    }
    let mut rest = bytes[body..].to_vec();
    let mut at = 8 + 2 * word(&rest, 6)?;
    for _ in 0..2 {
        let members = word(&rest, at)?;
        at += 2;
        for _ in 0..members {
            let (name, descriptor) = (original.text(word(&rest, at + 2)?)?, original.text(word(&rest, at + 4)?)?);
            let named = pool.add_text(&names.member(&this, &name, &descriptor))?;
            let typed = pool.add_text(&names.descriptor(&descriptor))?;
            rest[at + 2..at + 4].copy_from_slice(&named);
            rest[at + 4..at + 6].copy_from_slice(&typed);
            let attributes = word(&rest, at + 6)?;
            at += 8;
            for _ in 0..attributes {
                let length: [u8; 4] = rest.get(at + 2..at + 6).ok_or("clase truncada")?.try_into()?;
                at += 6 + usize::try_from(u32::from_be_bytes(length))?;
            }
        }
    }
    let mut out = bytes[..8].to_vec();
    out.extend_from_slice(&u16::try_from(pool.entries.len())?.to_be_bytes());
    out.extend(pool.entries.iter().flatten());
    out.extend_from_slice(&rest);
    Ok(out)
}

impl Official {
    /// The name of the one abstract method a lambda of `interface` implements: the member of
    /// that official name whichever its descriptor, as `invokedynamic` does not give it.
    fn lambda(&self, interface: &str, name: &str) -> String {
        let mut pending = vec![interface.to_owned()];
        while let Some(class) = pending.pop() {
            if let Some(((_, _, _), found)) = self
                .members
                .iter()
                .find(|((owner, member, descriptor), _)| *owner == class && member == name && descriptor.starts_with('('))
            {
                return found.clone();
            }
            pending.extend(self.parents.get(&class).into_iter().flatten().cloned());
        }
        name.to_owned()
    }
}

fn nested(bundler: &mut ZipArchive<File>, prefix: &str) -> Result<ZipArchive<Cursor<Vec<u8>>>> {
    let name = bundler
        .file_names()
        .find(|name| name.starts_with(prefix) && name.ends_with(".jar"))
        .ok_or_else(|| format!("el servidor oficial no trae {prefix}"))?
        .to_owned();
    let mut bytes = Vec::new();
    bundler.by_name(&name)?.read_to_end(&mut bytes)?;
    Ok(ZipArchive::new(Cursor::new(bytes))?)
}

/// Writes to `target` the classes above of the official bundler `server`, named by `proguard`,
/// and the version's tags.
pub fn library_jar(server: &Path, proguard: &str, target: &Path) -> Result<()> {
    let mut names = Official::load(proguard);
    let mut bundler = ZipArchive::new(File::open(server)?)?;
    let mut classes = Vec::new();
    let mut tags = Vec::new();
    let mut game = nested(&mut bundler, "META-INF/versions/")?;
    for index in 0..game.len() {
        let mut entry = game.by_index(index)?;
        if entry.name().ends_with(".json") && TAGS.iter().any(|folder| entry.name().starts_with(folder)) {
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes)?;
            tags.push((entry.name().to_owned(), bytes));
            continue;
        }
        if !entry.name().ends_with(".class") {
            continue;
        }
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes)?;
        let Ok(parsed) = cafebabe::parse_class(&bytes) else { continue };
        let name = parsed.this_class.to_string();
        names.parents.insert(
            name.clone(),
            parsed.super_class.iter().chain(&parsed.interfaces).map(ToString::to_string).collect(),
        );
        if selected(&names.class(&name), &MINECRAFT) {
            classes.push((names.class(&name), bytes.clone()));
        }
    }
    for (name, bytes) in &mut classes {
        *bytes = renamed(bytes, &names).map_err(|error| format!("{name}: {error}"))?;
    }
    let libraries: [(&str, &[&str]); 2] = [
        ("META-INF/libraries/com/mojang/datafixerupper/", &DATA_FIXER_UPPER),
        ("META-INF/libraries/org/joml/joml/", &JOML),
    ];
    for (prefix, among) in libraries {
        let mut library = nested(&mut bundler, prefix)?;
        for index in 0..library.len() {
            let mut entry = library.by_index(index)?;
            let Some(name) = entry.name().strip_suffix(".class").map(str::to_owned) else { continue };
            if selected(&name, among) {
                let mut bytes = Vec::new();
                entry.read_to_end(&mut bytes)?;
                classes.push((name, bytes));
            }
        }
    }
    classes.sort();
    let partial = target.with_extension(format!("jar.part-{}", std::process::id()));
    let mut writer = ZipWriter::new(File::create(&partial)?);
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let classes = classes.into_iter().map(|(name, bytes)| (name + ".class", bytes));
    for (name, bytes) in classes.chain(tags) {
        writer.start_file(name, options)?;
        writer.write_all(&bytes)?;
    }
    writer.finish()?;
    std::fs::rename(partial, target)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_taken_package_leaves_its_exceptions_to_the_host() {
        let among = ["a/", "!a/Out", "b/One;"];
        assert!(selected("a/In", &among) && selected("b/One", &among));
        assert!(!selected("a/Out", &among) && !selected("a/Out$1", &among) && !selected("b/One$1", &among));
    }

    /// `class a implements b { int a; a a(int) }` of `x/Thing`, whose method `b` names `run`.
    #[test]
    fn names_an_official_class_by_owner_and_descriptor() {
        let proguard = "x.Runner -> b:\n    1:1:x.Thing run(int) -> a\nx.Thing -> a:\n    int count -> a\n";
        let mut names = Official::load(proguard);
        names.parents.insert("a".to_owned(), vec!["java/lang/Object".to_owned(), "b".to_owned()]);
        let text = |text: &str| {
            let mut entry = vec![1, 0, text.len() as u8];
            entry.extend_from_slice(text.as_bytes());
            entry
        };
        let pool: [Vec<u8>; 8] = [
            text("a"),            // 1
            vec![7, 0, 1],        // 2: class a
            text("b"),            // 3
            vec![7, 0, 3],        // 4: class b
            text("I"),            // 5
            text("(I)La;"),       // 6
            vec![12, 0, 1, 0, 6], // 7: a(I)La;
            vec![11, 0, 4, 0, 7], // 8: b.a(I)La;
        ];
        let mut class = vec![0xca, 0xfe, 0xba, 0xbe, 0, 0, 0, 65, 0, 9];
        class.extend(pool.iter().flatten());
        // abstract class a implements b, a field `int a` and a method `a a(int)`.
        class.extend([4, 0, 0, 2, 0, 0, 0, 1, 0, 4]);
        class.extend([0, 1, 0, 0, 0, 1, 0, 5, 0, 0]);
        class.extend([0, 1, 4, 0, 0, 1, 0, 6, 0, 0]);
        class.extend([0, 0]);
        let named = renamed(&class, &names).unwrap();
        let (pool, _) = Pool::read(&named).unwrap();
        let reference = pool.entry(8).unwrap();
        let pair = pool.entry(word(reference, 3).unwrap()).unwrap();
        assert_eq!(pool.class(word(reference, 1).unwrap()).unwrap(), "x/Runner");
        assert_eq!(pool.text(word(pair, 1).unwrap()).unwrap(), "run");
        let parsed = cafebabe::parse_class(&named).unwrap();
        assert_eq!(parsed.this_class.to_string(), "x/Thing");
        assert_eq!(parsed.interfaces[0].to_string(), "x/Runner");
        assert_eq!(parsed.fields[0].name, "count");
        assert_eq!(parsed.methods[0].name, "run");
        assert_eq!(parsed.methods[0].descriptor.to_string(), "(I)Lx/Thing;");
    }
}
