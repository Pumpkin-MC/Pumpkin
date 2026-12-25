//! The hives' occupants that are a mod's entities: the engine keeps them by their tags, and the
//! module makes them again when they come out.

use std::sync::Arc;

use pumpkin_core::{
    block::entities::beehive::{BeehiveBlockEntity, OCCUPANT_HOOK},
    entity::player::Player,
    world::World,
};
use pumpkin_data::tag::Taggable;
use pumpkin_hybrid_compat::aot::general_runtime::{array_list, list_push};
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_util::math::position::BlockPos;

use super::{MODULE, Object, add, argument, codecs, engine_hooks, position, reclaimable, string, together, values};

pub(super) fn install() {
    let _ = OCCUPANT_HOOK.set(leave);
}

/// `Occupant.IGNORED_BEE_TAGS`, 1.21.1's.
const IGNORED: [&str; 26] = [
    "Air", "ArmorDropChances", "ArmorItems", "Brain", "CanPickUpLoot", "DeathTime", "FallDistance", "FallFlying", "Fire",
    "HandDropChances", "HandItems", "HurtByTimestamp", "HurtTime", "LeftHanded", "Motion", "NoGravity", "OnGround",
    "PortalCooldown", "Pos", "Rotation", "SleepingX", "SleepingY", "SleepingZ", "CannotEnterHiveTicks",
    "TicksSincePollination", "CropsGrownSincePollination",
];

pub(super) fn serve((class, name, descriptor): (&str, &str, &str), this: Option<&Object>, arguments: &[i64]) -> Option<Option<i64>> {
    Some(match (class, name, this) {
        ("BeehiveBlockEntity", "static.IGNORED_BEE_TAGS", _) => (|| {
            let list = array_list()?;
            for tag in IGNORED.into_iter().chain(["hive_pos", "Passengers", "leash", "UUID"]) {
                list_push(list, string(tag))?;
            }
            Some(list)
        })(),
        ("HostLevel", "storeBee", _) => store(arguments),
        // A nest being generated.
        (_, "getBlockEntity", Some(Object::GenLevel(region))) if descriptor.contains("BlockEntityType;") => (|| {
            let at = position(argument(arguments[0]))?;
            // SAFETY: the region is lent for the placement that made the object, which runs now.
            let state = unsafe { &**region }.block_state(&at.0);
            let hive = pumpkin_data::Block::from_state_id(state).has_tag(&pumpkin_data::tag::Block::MINECRAFT_BEEHIVES);
            Some(if hive { add(Object::GenHive(*region, at, Default::default())) } else { 0 })
        })(),
        ("BeehiveBlockEntity" | "BlockEntity", "instanceof", Some(Object::GenHive(..))) => Some(1),
        _ => return None,
    })
}

fn occupant(arguments: &[i64]) -> Option<NbtCompound> {
    let mut kept = NbtCompound::new();
    kept.put_compound("entity_data", engine_hooks::compound(&argument(arguments[1])?, |tag| tag.clone())?);
    kept.put_int("ticks_in_hive", arguments[2] as i32);
    kept.put_int("min_ticks_in_hive", arguments[3] as i32);
    Some(kept)
}

fn store(arguments: &[i64]) -> Option<i64> {
    let kept = occupant(arguments)?;
    match argument(arguments[0])? {
        Object::EngineBlockEntity(entity, world) => {
            let hive = entity.as_any().downcast_ref::<BeehiveBlockEntity>()?;
            if hive.store(kept) {
                hive.entered(&world);
            }
        }
        Object::GenHive(region, at, bees) => {
            let mut bees = bees.borrow_mut();
            bees.push(NbtTag::Compound(kept));
            let mut nbt = NbtCompound::new();
            nbt.put_string("id", BeehiveBlockEntity::ID.to_owned());
            nbt.put_int("x", at.0.x);
            nbt.put_int("y", at.0.y);
            nbt.put_int("z", at.0.z);
            nbt.put_list("bees", bees.clone());
            // The chunk keeps the last one it is given for a position.
            // SAFETY: as in `serve`.
            unsafe { &mut *region }.add_block_entity(&at.0, nbt);
        }
        _ => return None,
    }
    Some(0)
}

fn leave(world: &Arc<World>, hive: &BlockPos, kept: &NbtCompound, angry_at: Option<&Arc<Player>>) -> bool {
    let run = || {
        let words = [
            add(Object::World(world.clone())),
            add(Object::Pos(hive.0.x, hive.0.y, hive.0.z)),
            codecs::new_compound(kept.get_compound("entity_data")?.clone()),
            kept.get_int("ticks_in_hive").unwrap_or_default().into(),
            angry_at.map_or(0, |player| add(Object::Player(player.clone()))),
        ];
        let of = "(Lnet/minecraft/world/level/Level;Lnet/minecraft/core/BlockPos;Lnet/minecraft/nbt/CompoundTag;ILnet/minecraft/world/entity/player/Player;)Z";
        values::helper("leaveHive", of, &words)
    };
    MODULE.get().and_then(|module| reclaimable(module, || together(run)).ok().flatten()).is_some_and(|out| out != 0)
}
