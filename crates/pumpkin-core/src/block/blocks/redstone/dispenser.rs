use crate::entity::projectile::owner::ProjectileOwner;
use pumpkin_data::data_component_impl::DispenseBehaviorImpl;
use pumpkin_data::dispense_behavior::{
    DEFAULT_PROJECTILE, DispenseBehaviorKind, ShootProjectile, behavior_kinds, shoot_projectile,
};
use pumpkin_util::random::{RandomGenerator, RandomImpl, get_seed, xoroshiro128::Xoroshiro};
use rand::{Rng, RngExt, rng};
use std::sync::Arc;
use std::sync::Mutex;
use uuid::Uuid;

use crate::block::blocks::carved_pumpkin::can_spawn_golem;
use crate::block::blocks::redstone::block_receives_redstone_power;
use crate::block::blocks::redstone::rails::rails_tag_shape;
use crate::block::blocks::tnt::TNTBlock;
use crate::block::blocks::wither_skull;
use crate::block::registry::BlockActionResult;
use crate::block::{
    BlockBehaviour, GetComparatorOutputArgs, GetScreenHandlerFactoryArgs, NormalUseArgs,
    OnNeighborUpdateArgs, OnPlaceArgs, OnScheduledTickArgs,
};
use crate::entity::decoration::armor_stand::ArmorStandEntity;
use crate::entity::item::ItemEntity;
use crate::entity::mob::Mob;
use crate::entity::mob::sulfur_cube::{SulfurCubeEntity, is_swallowable_item};
use crate::entity::passive::abstract_horse::try_equip_dispenser_chest;
use crate::entity::passive::armadillo::{ArmadilloEntity, BRUSH_DURABILITY_COST};
use crate::entity::projectile::ThrownItemEntity;
use crate::entity::projectile::arrow::{ArrowEntity, ArrowPickup};
use crate::entity::projectile::egg::EggEntity;
use crate::entity::projectile::experience_bottle::ExperienceBottleEntity;
use crate::entity::projectile::firework_rocket::FireworkRocketEntity;
use crate::entity::projectile::ice_ball::IceBallEntity;
use crate::entity::projectile::lingering_potion::LingeringPotionEntity;
use crate::entity::projectile::small_fireball::SmallFireballEntity;
use crate::entity::projectile::snowball::SnowballEntity;
use crate::entity::projectile::splash_potion::SplashPotionEntity;
use crate::entity::projectile::wind_charge::{WIND_CHARGE_GRAVITY, WindChargeEntity};
use crate::entity::tnt::TNTEntity;
use crate::entity::r#type::from_type;
use crate::entity::vehicle::boat::BoatEntity;
use crate::entity::vehicle::minecart::{AbstractMinecart, MinecartType};
use crate::entity::{Entity, EntityBase};
use crate::item::items::boat::BoatItem;
use crate::item::items::bone_meal::BoneMealItem;
use crate::item::items::bucket::{dispense_filled_bucket_at, try_pickup_fluid_at};
use crate::item::items::honeycomb::try_wax_block;
use crate::item::items::ignite::ignition::Ignition;
use crate::item::items::spawn_egg::prepare_egg_mob;
use crate::plugin::api::events::block::block_shear_entity::BlockShearEntityEvent;
use crate::plugin::api::events::entity::creature_spawn::CreatureSpawnReason;
use crate::world::{VehiclePlacementError, World};

use crate::block::entities::dispenser::DispenserBlockEntity;
use crate::block::entities::hopper::HopperBlockEntity;
use pumpkin_data::block_properties::{
    BeeNestLikeProperties, EndRodLikeProperties, Facing, RespawnAnchorLikeProperties,
    SkeletonSkullLikeProperties,
};
use pumpkin_data::data_component::DataComponent;
use pumpkin_data::data_component_impl::{EquippableImpl, IDSet, PotionContentsImpl};
use pumpkin_data::entity::{EntityType, entity_from_egg};
use pumpkin_data::fluid::Fluid;
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::particle::Particle;
use pumpkin_data::potion::Potion;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::translation;
use pumpkin_data::world::WorldEvent;
use pumpkin_data::{Block, BlockStateId, FacingExt};
use pumpkin_inventory::Inventory;
use pumpkin_inventory::generic_container_screen_handler::create_generic_3x3;
use pumpkin_inventory::player::player_inventory::PlayerInventory;
use pumpkin_inventory::screen_handler::{
    InventoryPlayer, ScreenHandlerFactory, SharedScreenHandler,
};
use pumpkin_macros::pumpkin_block;
use pumpkin_util::math::boundingbox::{BoundingBox, EntityDimensions};
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::math::wrap_degrees;
use pumpkin_util::text::TextComponent;
use pumpkin_world::tick::TickPriority;
use pumpkin_world::world::BlockFlags;

struct DispenserScreenFactory(Arc<dyn Inventory>);

impl ScreenHandlerFactory for DispenserScreenFactory {
    fn create_screen_handler(
        &self,
        sync_id: u8,
        player_inventory: &Arc<PlayerInventory>,
        player: &dyn InventoryPlayer,
    ) -> Option<SharedScreenHandler> {
        let handler = create_generic_3x3(sync_id, player_inventory, self.0.clone(), player);
        let screen_handler_arc = Arc::new(Mutex::new(handler));

        Some(screen_handler_arc as SharedScreenHandler)
    }

    fn get_display_name(&self) -> TextComponent {
        pumpkin_macros::translate_cross!(
            translation::java::CONTAINER_DISPENSER,
            translation::bedrock::CONTAINER_DISPENSER
        )
    }
}

#[pumpkin_block("minecraft:dispenser")]
pub struct DispenserBlock;

type DispenserLikeProperties = pumpkin_data::block_properties::DispenserLikeProperties;

struct DispenseContext<'a> {
    world: &'a Arc<World>,
    position: &'a BlockPos,
    facing: Facing,
}

fn triangle<R: Rng>(rng: &mut R, min: f64, max: f64) -> f64 {
    (rng.random::<f64>() - rng.random::<f64>()).mul_add(max, min)
}

const fn to_normal(facing: Facing) -> Vector3<f64> {
    match facing {
        Facing::North => Vector3::new(0., 0., -1.),
        Facing::East => Vector3::new(1., 0., 0.),
        Facing::South => Vector3::new(0., 0., 1.),
        Facing::West => Vector3::new(-1., 0., 0.),
        Facing::Up => Vector3::new(0., 1., 0.),
        Facing::Down => Vector3::new(0., -1., 0.),
    }
}

const fn to_data3d(facing: Facing) -> i32 {
    match facing {
        Facing::North => 2,
        Facing::East => 5,
        Facing::South => 3,
        Facing::West => 4,
        Facing::Up => 1,
        Facing::Down => 0,
    }
}

const fn to_rotation16(facing: Facing) -> u8 {
    match facing {
        Facing::South | Facing::Up | Facing::Down => 0,
        Facing::West => 4,
        Facing::North => 8,
        Facing::East => 12,
    }
}

fn is_allowed_entity(
    allowed: Option<&IDSet<EntityType>>,
    entity_type: &'static EntityType,
) -> bool {
    match allowed {
        None => true,
        Some(IDSet::Tag(tag)) => entity_type.is_tagged_with(tag).unwrap_or(false),
        Some(IDSet::IDs(types)) => types.contains(&entity_type),
    }
}

/// Vanilla wants both the tag and a `BeehiveBlock`.
fn is_beehive(block: &Block) -> bool {
    block.has_tag(&tag::Block::MINECRAFT_BEEHIVES)
        && block.has_built_in_tag(&tag::Block::MINECRAFT_BEEHIVES)
}

fn water_bottle() -> ItemStack {
    ItemStack::new_with_component(
        1,
        &Item::POTION,
        vec![(
            DataComponent::PotionContents,
            Some(Box::new(PotionContentsImpl {
                potion_id: Some(i32::from(Potion::WATER.id)),
                custom_color: None,
                custom_effects: Vec::new(),
                custom_name: None,
            }) as Box<_>),
        )],
    )
}

fn is_water_bottle(stack: &ItemStack) -> bool {
    stack.item.id == Item::POTION.id
        && stack
            .get_data_component::<PotionContentsImpl>()
            .and_then(|contents| contents.potion_id)
            == Some(i32::from(Potion::WATER.id))
}

impl BlockBehaviour for DispenserBlock {
    fn normal_use(&self, args: NormalUseArgs<'_>) -> BlockActionResult {
        if let Some(factory) = self.get_screen_handler_factory(GetScreenHandlerFactoryArgs {
            server: args.server,
            world: args.world,
            block: args.block,
            position: args.position,
            player: args.player,
        }) {
            args.player.increment_stat(
                pumpkin_data::statistic::StatisticCategory::Custom,
                pumpkin_data::statistic::CustomStatistic::InspectDispenser as i32,
                1,
            );
            args.player
                .open_handled_screen(factory.as_ref(), Some(*args.position));
        }
        BlockActionResult::Success
    }

    fn get_screen_handler_factory(
        &self,
        args: GetScreenHandlerFactoryArgs<'_>,
    ) -> Option<Box<dyn ScreenHandlerFactory>> {
        let block_entity = args.world.get_block_entity(args.position)?;
        let inventory = block_entity.get_inventory()?;
        Some(Box::new(DispenserScreenFactory(inventory)))
    }

    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let mut props = DispenserLikeProperties::default(args.block);
        props.facing = args.player.get_entity().get_facing().opposite();
        props.to_state_id(args.block)
    }

    fn on_neighbor_update(&self, args: OnNeighborUpdateArgs<'_>) {
        let powered = block_receives_redstone_power(args.world, args.position)
            || block_receives_redstone_power(args.world, &args.position.up());

        let state_id = args.world.get_block_state(args.position).id;
        let mut props = DispenserLikeProperties::from_state_id(state_id);

        if powered == props.triggered {
            return;
        }
        let Some(powered) = crate::block::blocks::redstone::fire_block_redstone_event(
            args.world,
            *args.position,
            state_id,
            props.triggered,
            powered,
        ) else {
            return;
        };

        if powered && !props.triggered {
            props.triggered = true;
            if args
                .world
                .set_block_state_if(
                    args.position,
                    props.to_state_id(args.block),
                    BlockFlags::NOTIFY_LISTENERS,
                    |current| current == state_id,
                )
                .is_some()
            {
                args.world
                    .schedule_block_tick(args.block, *args.position, 4, TickPriority::Normal);
            }
        } else if !powered && props.triggered {
            props.triggered = false;
            args.world.set_block_state_if(
                args.position,
                props.to_state_id(args.block),
                BlockFlags::NOTIFY_LISTENERS,
                |current| current == state_id,
            );
        }
    }

    fn on_scheduled_tick(&self, args: OnScheduledTickArgs<'_>) {
        let (_block, state) = args.world.get_block_and_state(args.position);
        if let Some(block_entity) = args.world.get_block_entity(args.position) {
            let Some(dispenser) = block_entity.as_any().downcast_ref::<DispenserBlockEntity>()
            else {
                return;
            };

            if let Some((slot_index, item)) = dispenser.get_random_slot() {
                let props = DispenserLikeProperties::from_state_id(state.id);
                let ctx = DispenseContext {
                    world: args.world,
                    position: args.position,
                    facing: props.facing,
                };
                Self::dispense(&ctx, dispenser, slot_index, item);
            } else {
                args.world
                    .sync_world_event(WorldEvent::SoundDispenserFail, *args.position, 0);
                args.world.emit_game_event(
                    GameEvent::BlockActivate.name(),
                    args.position.to_centered_f64(),
                );
            }
        }
    }

    fn get_comparator_output(&self, args: GetComparatorOutputArgs<'_>) -> Option<u8> {
        crate::block::container_comparator_output(&args)
    }
}

const DEFAULT_LAUNCH_VOLUME: f32 = 1.0;
const DEFAULT_LAUNCH_PITCH: f32 = 1.2;

enum DispenseResult {
    Success,
    Failure,
    StoppingFailure,
    Vehicle(Arc<dyn EntityBase>, f64),
}

impl From<bool> for DispenseResult {
    fn from(success: bool) -> Self {
        if success {
            Self::Success
        } else {
            Self::Failure
        }
    }
}

impl DispenserBlock {
    fn dispense(
        ctx: &DispenseContext<'_>,
        dispenser: &DispenserBlockEntity,
        slot: usize,
        item: ItemStack,
    ) {
        let mut event = crate::plugin::api::events::block::block_dispense::BlockDispenseEvent::new(
            *ctx.position,
            item.item.registry_key.to_string(),
        );
        if let Some(server) = ctx.world.server.upgrade() {
            event = server.plugin_manager.fire_blocking(&server, event);
        }
        if event.cancelled {
            ctx.world
                .sync_world_event(WorldEvent::SoundDispenserFail, *ctx.position, 0);
            return;
        }

        Self::run_behaviors(ctx, dispenser, slot, item);
    }

    fn run_behaviors(
        ctx: &DispenseContext<'_>,
        dispenser: &DispenserBlockEntity,
        slot: usize,
        mut item: ItemStack,
    ) {
        let kinds = item
            .get_data_component::<DispenseBehaviorImpl>()
            .and_then(|behavior| behavior_kinds(&behavior.behavior))
            .unwrap_or(&[]);
        let shoot_config = Self::shoot_config(&item);
        for &kind in kinds {
            if kind == DispenseBehaviorKind::DropItem
                && (kinds.contains(&DispenseBehaviorKind::PlaceBoat)
                    || kinds.contains(&DispenseBehaviorKind::PlaceMinecart))
            {
                let entity: Arc<dyn EntityBase> =
                    Self::create_ejected_item(ctx, item.copy_with_count(1), 0);
                Self::commit_dispensed_vehicle(ctx, dispenser, slot, &item, &entity, None);
                return;
            }
            let result = Self::execute(kind, ctx, dispenser, &mut item);
            if matches!(result, DispenseResult::Failure) {
                continue;
            }
            if let DispenseResult::Vehicle(vehicle, offset) = result {
                Self::commit_dispensed_vehicle(ctx, dispenser, slot, &item, &vehicle, Some(offset));
                return;
            }
            if kind != DispenseBehaviorKind::InsertIntoContainer {
                Self::play_animation(ctx);
                if matches!(result, DispenseResult::Success) {
                    Self::play_success_sound(kind, ctx, shoot_config);
                } else {
                    Self::play_default_sound(ctx, WorldEvent::SoundDispenserFail);
                }
            }
            dispenser.set_stack(slot, item);
            return;
        }
        Self::play_default_sound(ctx, WorldEvent::SoundDispenserFail);
        Self::play_animation(ctx);
        dispenser.set_stack(slot, item);
    }

    fn execute(
        kind: DispenseBehaviorKind,
        ctx: &DispenseContext<'_>,
        dispenser: &DispenserBlockEntity,
        item: &mut ItemStack,
    ) -> DispenseResult {
        match kind {
            DispenseBehaviorKind::EquipSulfurCube => {
                (is_swallowable_item(item) && Self::dispense_sulfur_cube_block(ctx, item)).into()
            }
            DispenseBehaviorKind::Equip => Self::dispense_equipment(ctx, item).into(),
            DispenseBehaviorKind::ChargeRespawnAnchor => {
                match Self::dispense_glowstone(ctx, item) {
                    Some(true) => DispenseResult::Success,
                    Some(false) => DispenseResult::StoppingFailure,
                    None => DispenseResult::Failure,
                }
            }
            DispenseBehaviorKind::ConvertToMud => {
                (is_water_bottle(item) && Self::dispense_water_bottle(ctx, dispenser, item)).into()
            }
            DispenseBehaviorKind::DropItem => {
                Self::drop_item(ctx, item);
                DispenseResult::Success
            }
            DispenseBehaviorKind::ShootProjectile => {
                Self::try_dispense_projectile(ctx, item).into()
            }
            DispenseBehaviorKind::PlaceBoat => Self::create_dispensed_boat(ctx, item)
                .map_or(DispenseResult::Failure, |(vehicle, offset)| {
                    DispenseResult::Vehicle(vehicle, offset)
                }),
            DispenseBehaviorKind::PlaceMinecart => Self::create_dispensed_minecart(ctx, item)
                .map_or(DispenseResult::Failure, |(vehicle, offset)| {
                    DispenseResult::Vehicle(vehicle, offset)
                }),
            DispenseBehaviorKind::PlaceArmorStand => {
                Self::dispense_armor_stand(ctx, item);
                DispenseResult::Success
            }
            DispenseBehaviorKind::SpawnTnt => Self::dispense_tnt(ctx, item).into(),
            DispenseBehaviorKind::FillBucket => {
                Self::dispense_empty_bucket(ctx, dispenser, item).into()
            }
            DispenseBehaviorKind::EmptyBucket => {
                Self::dispense_filled_bucket(ctx, dispenser, item).into()
            }
            DispenseBehaviorKind::Ignite => Self::dispense_flint_and_steel(ctx, item).into(),
            DispenseBehaviorKind::GrowPlant => Self::dispense_bone_meal(ctx, item).into(),
            DispenseBehaviorKind::BrushArmadillo => Self::dispense_brush(ctx, item).into(),
            DispenseBehaviorKind::EquipChest => Self::dispense_chest(ctx, item).into(),
            DispenseBehaviorKind::TransformBlock => Self::dispense_honeycomb(ctx, item).into(),
            DispenseBehaviorKind::SpawnMob => {
                (crate::item::items::spawn_egg::entity_type_from_spawn_egg_stack(item).is_some()
                    && entity_from_egg(item.item.id).is_some()
                    && Self::dispense_spawn_egg(ctx, item))
                .into()
            }
            DispenseBehaviorKind::Shear => Self::dispense_shears(ctx, item).into(),
            DispenseBehaviorKind::FillBottle => {
                Self::dispense_glass_bottle(ctx, dispenser, item).into()
            }
            DispenseBehaviorKind::SpawnGolemFromCarvedPumpkin => {
                Self::dispense_mob_head(ctx, item, &Block::CARVED_PUMPKIN).into()
            }
            DispenseBehaviorKind::SpawnWitherFromWitherSkeletonSkull => {
                Self::dispense_mob_head(ctx, item, &Block::WITHER_SKELETON_SKULL).into()
            }
            DispenseBehaviorKind::PlaceBlock => Self::dispense_shulker_box(ctx, item).into(),
            DispenseBehaviorKind::InsertIntoContainer => {
                Self::insert_into_container(ctx, dispenser, item)
            }
        }
    }

    fn play_success_sound(
        kind: DispenseBehaviorKind,
        ctx: &DispenseContext<'_>,
        shoot_config: &ShootProjectile,
    ) {
        match kind {
            DispenseBehaviorKind::ShootProjectile => Self::play_launch_sound(ctx, shoot_config),
            DispenseBehaviorKind::Ignite => {
                let pitch = rand::rng().random::<f32>() * 0.4 + 0.8;
                ctx.world.play_sound_fine(
                    Sound::ItemFlintandsteelUse,
                    SoundCategory::Blocks,
                    &Self::target_position(ctx).to_centered_f64(),
                    1.0,
                    pitch,
                );
            }
            DispenseBehaviorKind::FillBottle => Self::play_fill_bottle_success(ctx),
            _ => Self::play_default_sound(ctx, WorldEvent::SoundDispenserDispense),
        }
    }

    fn insert_into_container(
        ctx: &DispenseContext<'_>,
        dispenser: &DispenserBlockEntity,
        item: &mut ItemStack,
    ) -> DispenseResult {
        let Some(container) =
            HopperBlockEntity::get_container_at(ctx.world, &Self::target_position(ctx))
        else {
            return DispenseResult::Failure;
        };
        let remaining = HopperBlockEntity::add_item(
            Some(dispenser),
            container.as_ref(),
            item.copy_with_count(1),
            Some(ctx.facing.to_block_direction().opposite()),
        );
        if !remaining.is_empty() {
            return DispenseResult::StoppingFailure;
        }
        item.decrement(1);
        DispenseResult::Success
    }

    fn try_dispense_projectile(ctx: &DispenseContext<'_>, item: &mut ItemStack) -> bool {
        let id = item.item.id;
        if id == Item::ARROW.id || id == Item::TIPPED_ARROW.id || id == Item::SPECTRAL_ARROW.id {
            Self::fire_arrow(ctx, item);
        } else if id == Item::SNOWBALL.id {
            Self::dispense_snowball(ctx, item);
        } else if id == Item::ICE_BALL.id {
            Self::dispense_ice_ball(ctx, item);
        } else if id == Item::EGG.id || id == Item::BLUE_EGG.id || id == Item::BROWN_EGG.id {
            Self::dispense_egg(ctx, item);
        } else if id == Item::SPLASH_POTION.id {
            Self::dispense_splash_potion(ctx, item);
        } else if id == Item::LINGERING_POTION.id {
            Self::dispense_lingering_potion(ctx, item);
        } else if id == Item::FIRE_CHARGE.id {
            Self::dispense_fire_charge(ctx, item);
        } else if id == Item::WIND_CHARGE.id {
            Self::dispense_wind_charge(ctx, item);
        } else if id == Item::FIREWORK_ROCKET.id {
            Self::dispense_firework_rocket(ctx, item);
        } else if id == Item::EXPERIENCE_BOTTLE.id {
            Self::dispense_experience_bottle(ctx, item);
        } else {
            return false;
        }
        true
    }

    pub(crate) fn shoot_config(item: &ItemStack) -> &'static ShootProjectile {
        item.get_data_component::<DispenseBehaviorImpl>()
            .and_then(|behavior| shoot_projectile(&behavior.behavior))
            .unwrap_or(&DEFAULT_PROJECTILE)
    }

    fn dispense_position(ctx: &DispenseContext<'_>, config: &ShootProjectile) -> Vector3<f64> {
        let [x, y, z] = config.offset;
        let facing = to_normal(ctx.facing);
        ctx.position.to_centered_f64().add(&Vector3::new(
            config.scale * facing.x + x,
            config.scale * facing.y + y,
            config.scale * facing.z + z,
        ))
    }

    fn launch_thrown(
        ctx: &DispenseContext<'_>,
        thrown: &ThrownItemEntity,
        config: &ShootProjectile,
    ) {
        let facing = to_normal(ctx.facing);
        thrown.set_velocity(
            facing.x,
            facing.y,
            facing.z,
            f64::from(config.power),
            f64::from(config.uncertainty),
        );
    }

    fn play_launch_sound(ctx: &DispenseContext<'_>, config: &ShootProjectile) {
        let position = ctx
            .position
            .to_centered_f64()
            .add(&(to_normal(ctx.facing) * 0.5));
        let mut random = RandomGenerator::Xoroshiro(Xoroshiro::from_seed(get_seed()));
        let (sound, volume, pitch) = config.sound.as_ref().map_or(
            (
                Sound::BlockDispenserLaunch,
                DEFAULT_LAUNCH_VOLUME,
                DEFAULT_LAUNCH_PITCH,
            ),
            |sound| {
                (
                    sound.sound,
                    sound.volume.get(&mut random),
                    sound.pitch.get(&mut random),
                )
            },
        );
        ctx.world
            .play_sound_fine(sound, SoundCategory::Blocks, &position, volume, pitch);
    }

    fn play_default_sound(ctx: &DispenseContext<'_>, sound_event: WorldEvent) {
        ctx.world.sync_world_event(sound_event, *ctx.position, 0);
    }

    fn play_animation(ctx: &DispenseContext<'_>) {
        ctx.world.sync_world_event(
            WorldEvent::ParticlesShootSmoke,
            *ctx.position,
            to_data3d(ctx.facing),
        );
    }

    fn fire_arrow(ctx: &DispenseContext<'_>, item: &mut ItemStack) {
        let config = Self::shoot_config(item);
        let projectile = item.split(1);

        let facing = to_normal(ctx.facing);
        let arrow_entity = Entity::new(
            ctx.world.clone(),
            Self::dispense_position(ctx, config),
            ArrowEntity::entity_type_for_item(projectile.item),
        );
        let arrow =
            ArrowEntity::new_with_item(arrow_entity, None, &projectile, ArrowPickup::Allowed);
        // `ArrowItem.asProjectile` allows survival pickup even when spawned from an intangible stack.
        arrow.pickup.store(ArrowPickup::Allowed);
        arrow.apply_on_projectile_spawned(&projectile);

        arrow.set_velocity(
            facing.x,
            facing.y,
            facing.z,
            f64::from(config.power),
            f64::from(config.uncertainty),
        );

        ctx.world.spawn_entity(Arc::new(arrow));
    }

    fn target_position(ctx: &DispenseContext<'_>) -> BlockPos {
        let facing = to_normal(ctx.facing);
        ctx.position.offset(Vector3::new(
            facing.x as i32,
            facing.y as i32,
            facing.z as i32,
        ))
    }

    fn has_room_for(
        ctx: &DispenseContext<'_>,
        spawn_pos: Vector3<f64>,
        size: &EntityDimensions,
    ) -> bool {
        let bounding_box = BoundingBox::new_from_pos(spawn_pos.x, spawn_pos.y, spawn_pos.z, size);
        ctx.world.is_space_empty(bounding_box)
            && ctx.world.get_entities_at_box(&bounding_box).is_empty()
    }

    fn commit_dispensed_vehicle(
        ctx: &DispenseContext<'_>,
        dispenser: &DispenserBlockEntity,
        slot: usize,
        item: &ItemStack,
        entity: &Arc<dyn EntityBase>,
        offset: Option<f64>,
    ) {
        let debit = || {
            // EntitySpawnEvent can redirect the dispenser or invalidate the
            // chosen placement, including the dry item fallback.
            let (block, state) = ctx.world.get_block_and_state_id(ctx.position);
            if block != &Block::DISPENSER
                || DispenserLikeProperties::from_state_id(state).facing != ctx.facing
            {
                return false;
            }
            let current = item
                .get_data_component::<DispenseBehaviorImpl>()
                .and_then(|behavior| behavior_kinds(&behavior.behavior))
                .and_then(|kinds| {
                    kinds.iter().find_map(|kind| match kind {
                        DispenseBehaviorKind::PlaceBoat => {
                            BoatItem::entity_type(item).and_then(|_| Self::boat_offset(ctx))
                        }
                        DispenseBehaviorKind::PlaceMinecart => MinecartType::from_item(item.item)
                            .and_then(|_| Self::minecart_offset(ctx)),
                        _ => None,
                    })
                });
            if offset != current {
                return false;
            }
            let Some(entities) = ctx.world.block_entities.get(&ctx.position.chunk_position())
            else {
                return false;
            };
            let live = entities
                .get(ctx.position)
                .and_then(|entity| entity.as_any().downcast_ref::<DispenserBlockEntity>());
            if !live.is_some_and(|live| std::ptr::eq(live, dispenser)) {
                return false;
            }
            let consumed = dispenser.update_stack(slot, &mut |current| {
                if current.uid != item.uid || !current.are_equal(item) {
                    return false;
                }
                current.decrement(1);
                if current.is_empty() {
                    current.clear();
                }
                true
            });
            if consumed {
                dispenser.mark_dirty();
            }
            consumed
        };

        let consumed = match ctx
            .world
            .spawn_placed_vehicle(entity, || debit().then_some(()))
        {
            Ok(()) => true,
            // A spawn veto consumes the unchanged source stack.
            Err(VehiclePlacementError::SpawnVetoed) => debit(),
            Err(VehiclePlacementError::UuidUnavailable | VehiclePlacementError::CommitRejected) => {
                false
            }
        };
        if consumed {
            Self::play_vehicle_dispense_effects(ctx);
        }
    }

    fn play_vehicle_dispense_effects(ctx: &DispenseContext<'_>) {
        use pumpkin_protocol::bedrock::client::level_event::{CLevelEvent, LevelEvent};
        use pumpkin_protocol::java::client::play::CWorldEvent;

        const RANGE: f64 = 64.0;
        let java_origin = ctx.position.0.to_f64();
        let center = ctx.position.to_centered_f64();
        let sound = CWorldEvent::new(
            WorldEvent::SoundDispenserDispense as i32,
            *ctx.position,
            0,
            false,
        );
        let smoke = CWorldEvent::new(
            WorldEvent::ParticlesShootSmoke as i32,
            *ctx.position,
            to_data3d(ctx.facing),
            false,
        );
        let (dx, dy, dz, smoke_direction) = match ctx.facing {
            Facing::Down => (0.0, -0.9, 0.0, 4),
            Facing::Up => (0.0, 0.5, 0.0, 4),
            Facing::North => (0.0, -0.2, -0.7, 1),
            Facing::South => (0.0, -0.2, 0.7, 7),
            Facing::West => (-0.7, -0.2, 0.0, 3),
            Facing::East => (0.7, -0.2, 0.0, 5),
        };
        let bedrock_sound = CLevelEvent {
            event_id: (LevelEvent::SoundClick as i32).into(),
            position: center.to_f32_lossy(),
            data: 0.into(),
        };
        let bedrock_smoke = CLevelEvent {
            event_id: (LevelEvent::ParticlesShoot as i32).into(),
            position: center.add_raw(dx, dy, dz).to_f32_lossy(),
            data: smoke_direction.into(),
        };
        // Level events use a spherical range for each edition's origin.
        for (java_packet, bedrock_packet) in [(&smoke, &bedrock_smoke), (&sound, &bedrock_sound)] {
            for player in ctx.world.players.load_full().iter() {
                let entity = player.get_entity();
                let bedrock = player.client.bedrock();
                let origin = if bedrock.is_some() {
                    &center
                } else {
                    &java_origin
                };
                if Arc::ptr_eq(ctx.world, &entity.world.load())
                    && entity.pos.load().squared_distance_to_vec(origin) < RANGE * RANGE
                {
                    crate::world::entity_islands::check_reached(player.entity_id());
                    if let Some(client) = bedrock {
                        World::broadcast_bedrock_grouped(bedrock_packet, std::iter::once(client));
                    } else {
                        World::broadcast_java_players(java_packet, std::iter::once(player));
                    }
                }
            }
        }
    }

    fn boat_offset(ctx: &DispenseContext<'_>) -> Option<f64> {
        let target = Self::target_position(ctx);
        let is_water = |id: u16| Fluid::same_fluid_type(id, Fluid::WATER.id);
        let water_offset = if is_water(ctx.world.get_fluid(&target).id) {
            1.0
        } else if ctx.world.get_block_state(&target).is_air()
            && is_water(ctx.world.get_fluid(&target.down()).id)
        {
            0.0
        } else {
            return None;
        };
        Some(water_offset)
    }

    fn create_dispensed_boat(
        ctx: &DispenseContext<'_>,
        item: &ItemStack,
    ) -> Option<(Arc<dyn EntityBase>, f64)> {
        let water_offset = Self::boat_offset(ctx)?;
        let entity_type = BoatItem::entity_type(item)?;
        // PlaceBoatDispenseBehavior offsets the hull from the dispenser center.
        let horizontal = f64::from(entity_type.dimension[0]) / 2.0 + 0.5625;
        let facing = to_normal(ctx.facing);
        let spawn_pos = ctx.position.to_centered_f64().add_raw(
            facing.x * horizontal,
            facing.y.mul_add(1.125, water_offset),
            facing.z * horizontal,
        );
        let entity = Entity::new(ctx.world.clone(), spawn_pos, entity_type);
        let boat = Arc::new(BoatEntity::new(entity));
        crate::item::items::spawn_egg::apply_entity_variant(item, boat.as_ref(), None);
        // Java Direction.toYRot uses 270 degrees for both vertical directions.
        let yaw = match ctx.facing {
            Facing::North => 180.0,
            Facing::South => 0.0,
            Facing::West => 90.0,
            Facing::East | Facing::Up | Facing::Down => 270.0,
        };
        let entity = boat.get_entity();
        entity.set_rotation(yaw, entity.pitch.load());
        Some((boat, water_offset))
    }

    fn dispense_armor_stand(ctx: &DispenseContext<'_>, item: &mut ItemStack) {
        let target = Self::target_position(ctx);
        let spawn_pos = target.to_f64();
        let dimensions = EntityDimensions::new(
            EntityType::ARMOR_STAND.dimension[0],
            EntityType::ARMOR_STAND.dimension[1],
            EntityType::ARMOR_STAND.eye_height,
        );
        if !Self::has_room_for(ctx, spawn_pos, &dimensions) {
            return;
        }

        let dispensed = item.split(1);
        let facing = to_normal(ctx.facing);
        let entity = Entity::new(ctx.world.clone(), spawn_pos, &EntityType::ARMOR_STAND);
        entity.set_rotation(facing.x.atan2(facing.z) as f32 * 57.295_776, 0.0);

        let armor_stand = Arc::new(ArmorStandEntity::new(entity));
        crate::item::items::spawn_egg::apply_entity_variant(&dispensed, armor_stand.as_ref(), None);
        ctx.world.spawn_entity(armor_stand);
        ctx.world.play_sound_fine(
            Sound::EntityArmorStandPlace,
            SoundCategory::Blocks,
            &spawn_pos,
            0.75,
            0.8,
        );
    }

    fn dispense_sulfur_cube_block(ctx: &DispenseContext<'_>, item: &mut ItemStack) -> bool {
        let target_box = BoundingBox::from_block(&Self::target_position(ctx));
        for entity in ctx.world.get_entities_at_box(&target_box) {
            let Some(sulfur_cube) = entity.cast_any().downcast_ref::<SulfurCubeEntity>() else {
                continue;
            };
            if sulfur_cube.equip_item(item) {
                item.decrement(1);
                return true;
            }
        }
        false
    }

    fn dispense_tnt(ctx: &DispenseContext<'_>, item: &mut ItemStack) -> bool {
        if !ctx.world.level_info.load().game_rules.tnt_explodes {
            return false;
        }

        let _ = item.split(1);
        let target = Self::target_position(ctx);

        let tnt = TNTEntity::primed(ctx.world, &target, TNTEntity::DEFAULT_FUSE, None);
        let spawn_pos = tnt.get_entity().pos.load();
        ctx.world.spawn_entity(tnt);
        ctx.world
            .play_sound(Sound::EntityTntPrimed, SoundCategory::Blocks, &spawn_pos);
        ctx.world
            .emit_game_event(GameEvent::EntityPlace.name(), target.to_centered_f64());
        true
    }

    fn dispense_spawn_egg(ctx: &DispenseContext<'_>, item: &mut ItemStack) -> bool {
        let Some(entity_type) =
            crate::item::items::spawn_egg::entity_type_from_spawn_egg_stack(item)
        else {
            return false;
        };

        let spawn_pos = Self::target_position(ctx).to_f64();

        let mob = from_type(entity_type, spawn_pos, ctx.world, Uuid::new_v4());
        let yaw = wrap_degrees(rng().random::<f32>() * 360.0) % 360.0;
        mob.get_entity().set_rotation(yaw, 0.0);
        // A dispenser has no acting player, matching vanilla's null `user` for this source.
        prepare_egg_mob(
            item,
            &mob,
            ctx.world,
            crate::entity::mob::spawn::EntitySpawnReason::Dispenser,
            None,
        );

        if !ctx
            .world
            .spawn_creature(mob, CreatureSpawnReason::DispenseEgg, None)
        {
            return false;
        }
        item.decrement(1);
        ctx.world
            .game_event(None, GameEvent::EntityPlace, ctx.position.to_centered_f64());
        true
    }

    fn dispense_snowball(ctx: &DispenseContext<'_>, item: &mut ItemStack) {
        let config = Self::shoot_config(item);
        let projectile = item.split(1);
        let entity = Entity::new(
            ctx.world.clone(),
            Self::dispense_position(ctx, config),
            &EntityType::SNOWBALL,
        );
        let snowball = SnowballEntity::new(entity);
        snowball.set_item_stack(projectile);
        Self::launch_thrown(ctx, &snowball.thrown, config);
        ctx.world.spawn_entity(Arc::new(snowball));
    }

    fn dispense_ice_ball(ctx: &DispenseContext<'_>, item: &mut ItemStack) {
        let config = Self::shoot_config(item);
        let projectile = item.split(1);
        let entity = Entity::new(
            ctx.world.clone(),
            Self::dispense_position(ctx, config),
            &EntityType::ICE_BALL,
        );
        let ice_ball = IceBallEntity::new(entity);
        ice_ball.set_item_stack(projectile);
        Self::launch_thrown(ctx, &ice_ball.thrown, config);
        ctx.world.spawn_entity(Arc::new(ice_ball));
    }

    fn dispense_egg(ctx: &DispenseContext<'_>, item: &mut ItemStack) {
        let config = Self::shoot_config(item);
        let projectile = item.split(1);
        let entity = Entity::new(
            ctx.world.clone(),
            Self::dispense_position(ctx, config),
            &EntityType::EGG,
        );
        let egg = EggEntity::new(entity);
        egg.set_item_stack(projectile);
        Self::launch_thrown(ctx, &egg.thrown, config);
        ctx.world.spawn_entity(Arc::new(egg));
    }

    fn dispense_splash_potion(ctx: &DispenseContext<'_>, item: &mut ItemStack) {
        let config = Self::shoot_config(item);
        let projectile = item.split(1);
        let entity = Entity::new(
            ctx.world.clone(),
            Self::dispense_position(ctx, config),
            &EntityType::SPLASH_POTION,
        );
        let potion = SplashPotionEntity::new(entity);
        potion.set_item_stack(projectile);
        Self::launch_thrown(ctx, &potion.thrown, config);
        ctx.world.spawn_entity(Arc::new(potion));
    }

    fn dispense_lingering_potion(ctx: &DispenseContext<'_>, item: &mut ItemStack) {
        let config = Self::shoot_config(item);
        let projectile = item.split(1);
        let entity = Entity::new(
            ctx.world.clone(),
            Self::dispense_position(ctx, config),
            &EntityType::LINGERING_POTION,
        );
        let potion = LingeringPotionEntity::new(entity);
        potion.set_item_stack(projectile);
        Self::launch_thrown(ctx, &potion.thrown, config);
        ctx.world.spawn_entity(Arc::new(potion));
    }

    fn dispense_fire_charge(ctx: &DispenseContext<'_>, item: &mut ItemStack) {
        let config = Self::shoot_config(item);
        let _ = item.split(1);
        let entity = Entity::new(
            ctx.world.clone(),
            Self::dispense_position(ctx, config),
            &EntityType::SMALL_FIREBALL,
        );
        let fireball = SmallFireballEntity::new(entity);
        let facing = to_normal(ctx.facing);
        let dir = Vector3::new(
            triangle(&mut rng(), facing.x, 0.114_850_000_000_000_01),
            triangle(&mut rng(), facing.y, 0.114_850_000_000_000_01),
            triangle(&mut rng(), facing.z, 0.114_850_000_000_000_01),
        )
        .normalize();
        fireball.thrown.assign_directional_movement(dir);
        ctx.world.spawn_entity(Arc::new(fireball));
    }

    fn dispense_wind_charge(ctx: &DispenseContext<'_>, item: &mut ItemStack) {
        let config = Self::shoot_config(item);
        let _ = item.split(1);
        let entity = Entity::new(
            ctx.world.clone(),
            Self::dispense_position(ctx, config),
            &EntityType::WIND_CHARGE,
        );
        let thrown = ThrownItemEntity {
            entity,
            owner: ProjectileOwner::none(),
            gravity: WIND_CHARGE_GRAVITY,
        };
        Self::launch_thrown(ctx, &thrown, config);
        ctx.world
            .spawn_entity(Arc::new(WindChargeEntity::new_normal(thrown)));
    }

    fn dispense_firework_rocket(ctx: &DispenseContext<'_>, item: &mut ItemStack) {
        let config = Self::shoot_config(item);
        let launched_stack = item.split(1);
        let facing = to_normal(ctx.facing);
        let entity = Entity::new(
            ctx.world.clone(),
            Self::dispense_position(ctx, config),
            &EntityType::FIREWORK_ROCKET,
        );
        let rocket = FireworkRocketEntity::new_with_stack(entity, launched_stack);
        rocket.set_shot_at_angle(true);

        // `FireworkRocketEntity` does not expose its inner projectile, so replicate
        // `ThrownItemEntity::set_velocity` here.
        let deviation = 0.017_227_5 * f64::from(config.uncertainty);
        let power = f64::from(config.power);
        let velocity = Vector3::new(facing.x, facing.y, facing.z)
            .normalize()
            .add_raw(
                triangle(&mut rng(), 0.0, deviation),
                triangle(&mut rng(), 0.0, deviation),
                triangle(&mut rng(), 0.0, deviation),
            )
            .multiply(power, power, power);
        let rocket_entity = rocket.get_entity();
        rocket_entity.set_velocity(velocity);
        rocket_entity.set_rotation(
            velocity.x.atan2(velocity.z) as f32 * 57.295_776,
            velocity.y.atan2(velocity.horizontal_length()) as f32 * 57.295_776,
        );

        ctx.world.spawn_entity(Arc::new(rocket));
    }

    fn dispense_empty_bucket(
        ctx: &DispenseContext<'_>,
        dispenser: &DispenserBlockEntity,
        item: &mut ItemStack,
    ) -> bool {
        let front = Self::target_position(ctx);
        let Some(filled) = try_pickup_fluid_at(ctx.world, front) else {
            return false;
        };

        Self::consume_with_remainder(ctx, dispenser, item, ItemStack::new(1, filled));
        true
    }

    /// Places `stack` into the first empty slot, returning it back if every slot is occupied.
    /// The slot currently being dispensed from still holds its pre-dispense stack, so it is
    /// never considered free.
    fn add_to_first_free_slot(
        dispenser: &DispenserBlockEntity,
        stack: ItemStack,
    ) -> Option<ItemStack> {
        let mut items = dispenser
            .items
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for slot in items.iter_mut() {
            if slot.is_empty() {
                *slot = stack;
                dispenser.mark_dirty();
                return None;
            }
        }
        Some(stack)
    }

    fn dispense_filled_bucket(
        ctx: &DispenseContext<'_>,
        dispenser: &DispenserBlockEntity,
        item: &mut ItemStack,
    ) -> bool {
        if !dispense_filled_bucket_at(
            ctx.world,
            *ctx.position,
            ctx.facing.to_block_direction(),
            item,
        ) {
            return false;
        }
        Self::consume_with_remainder(ctx, dispenser, item, ItemStack::new(1, &Item::BUCKET));
        true
    }

    fn try_ignite_explosive_entities(world: &Arc<World>, pos: &BlockPos) -> bool {
        let target_box = BoundingBox::from_block(pos);
        for entity in world.get_entities_at_box(&target_box) {
            let Some(sulfur_cube) = entity.cast_any().downcast_ref::<SulfurCubeEntity>() else {
                continue;
            };
            if sulfur_cube.can_explode() {
                sulfur_cube.prime_time(false);
                return true;
            }
        }
        false
    }

    fn dispense_flint_and_steel(ctx: &DispenseContext<'_>, item: &mut ItemStack) -> bool {
        let front = Self::target_position(ctx);
        let front_block = ctx.world.get_block(&front);

        let ignited = if Self::try_ignite_explosive_entities(ctx.world, &front) {
            true
        } else if front_block == &Block::TNT {
            TNTBlock::prime(ctx.world, &front)
        } else {
            Ignition::ignite_block(
                |world: Arc<World>, pos: BlockPos, new_state_id: BlockStateId| {
                    world.set_block_state(&pos, new_state_id, BlockFlags::NOTIFY_ALL);
                },
                ctx.world,
                front,
                front,
                front_block,
            )
        };

        if ignited {
            // `damage_item` already consumes the tool from the stack when it breaks.
            let _ = item.damage_item(1);
        }
        ignited
    }

    fn dispense_bone_meal(ctx: &DispenseContext<'_>, item: &mut ItemStack) -> bool {
        let target = Self::target_position(ctx);
        if !BoneMealItem::grow_crop(item, ctx.world, &target)
            && !BoneMealItem::grow_water_plant(item, ctx.world, &target, None)
        {
            return false;
        }
        ctx.world
            .sync_world_event(WorldEvent::ParticlesAndSoundPlantGrowth, target, 15);
        true
    }

    fn dispense_brush(ctx: &DispenseContext<'_>, item: &mut ItemStack) -> bool {
        let target_box = BoundingBox::from_block(&Self::target_position(ctx));
        for entity in ctx.world.get_entities_at_box(&target_box) {
            if entity.is_spectator() {
                continue;
            }
            let Some(armadillo) = entity.cast_any().downcast_ref::<ArmadilloEntity>() else {
                continue;
            };
            if armadillo.brush_off_scute(None, item) {
                let _ = item.damage_item(BRUSH_DURABILITY_COST);
                return true;
            }
        }
        false
    }

    fn dispense_chest(ctx: &DispenseContext<'_>, item: &mut ItemStack) -> bool {
        let target = Self::target_position(ctx);
        for entity in ctx
            .world
            .get_entities_at_box(&BoundingBox::from_block(&target))
        {
            if let Some(sound) = try_equip_dispenser_chest(entity.as_ref()) {
                let mut random = rng();
                let pitch = (random.random::<f32>() - random.random::<f32>()).mul_add(0.2, 1.0);
                ctx.world.play_sound_fine(
                    sound,
                    SoundCategory::Blocks,
                    &target.to_centered_f64(),
                    1.0,
                    pitch,
                );
                item.decrement(1);
                return true;
            }
        }
        false
    }

    fn dispense_honeycomb(ctx: &DispenseContext<'_>, item: &mut ItemStack) -> bool {
        let front = Self::target_position(ctx);
        let front_block = ctx.world.get_block(&front);
        if !try_wax_block(ctx.world, None, front, front_block) {
            return false;
        }
        item.decrement(1);
        true
    }

    /// Vanilla `PlaceMinecartDispenseBehavior.execute`.
    fn minecart_offset(ctx: &DispenseContext<'_>) -> Option<f64> {
        let shape_at = |pos: &BlockPos| {
            let (block, state_id) = ctx.world.get_block_and_state_id(pos);
            rails_tag_shape(block, state_id)
        };

        let target = Self::target_position(ctx);
        let height = if let Some(shape) = shape_at(&target) {
            if shape.is_ascending() { 0.6 } else { 0.1 }
        } else if ctx.world.get_block_state(&target).is_air()
            && let Some(shape) = shape_at(&target.down())
        {
            if shape.is_ascending() && ctx.facing != Facing::Down {
                -0.4
            } else {
                -0.9
            }
        } else {
            return None;
        };
        Some(height)
    }

    fn create_dispensed_minecart(
        ctx: &DispenseContext<'_>,
        item: &ItemStack,
    ) -> Option<(Arc<dyn EntityBase>, f64)> {
        let kind = MinecartType::from_item(item.item)?;
        let height = Self::minecart_offset(ctx)?;
        let normal = to_normal(ctx.facing);
        let center = ctx.position.to_centered_f64();
        let spawn_pos = Vector3::new(
            normal.x.mul_add(1.125, center.x),
            f64::from(ctx.position.0.y) + normal.y + height,
            normal.z.mul_add(1.125, center.z),
        );

        Some((
            Arc::new(AbstractMinecart::create(
                ctx.world.clone(),
                spawn_pos,
                kind,
                item,
                None,
            )),
            height,
        ))
    }

    fn dispense_shears(ctx: &DispenseContext<'_>, item: &mut ItemStack) -> bool {
        if !Self::shear_beehive(ctx, item) && !Self::shear_entity_in_front(ctx, item) {
            return false;
        }
        // `damage_item` already consumes the tool from the stack when it breaks.
        let _ = item.damage_item(1);
        true
    }

    fn shear_beehive(ctx: &DispenseContext<'_>, tool: &ItemStack) -> bool {
        const FULL_HONEY_LEVEL: u8 = 5;

        let target = Self::target_position(ctx);
        let (block, state_id) = ctx.world.get_block_and_state_id(&target);
        if !is_beehive(block) {
            return false;
        }

        let mut props = BeeNestLikeProperties::from_state_id(state_id);
        if props.honey_level < FULL_HONEY_LEVEL {
            return false;
        }

        ctx.world
            .play_block_sound(Sound::BlockBeehiveShear, SoundCategory::Blocks, target);
        if let Some(table) = ctx.world.get_loot_table("minecraft:harvest/beehive") {
            let params = crate::world::loot::LootContextParameters {
                world: Some(ctx.world),
                position: Some(target.to_f64()),
                block_state: Some(pumpkin_data::BlockState::from_id(state_id)),
                tool: Some(tool.clone()),
                ..Default::default()
            };
            for stack in
                crate::world::loot::generate_loot_from_handle(&table, rand::random(), &params)
            {
                Self::drop_at(ctx.world, target.to_centered_f64(), stack);
            }
        }

        props.honey_level = 0;
        ctx.world
            .set_block_state(&target, props.to_state_id(block), BlockFlags::NOTIFY_ALL);

        ctx.world
            .game_event(None, GameEvent::Shear, target.to_centered_f64());
        true
    }

    fn shear_entity_in_front(ctx: &DispenseContext<'_>, tool: &ItemStack) -> bool {
        let target = Self::target_position(ctx);
        let target_box = BoundingBox::from_block(&target);

        for entity in ctx.world.get_entities_at_box(&target_box) {
            if entity.is_spectator() {
                continue;
            }

            match entity
                .get_entity()
                .shear_off_all_leash_connections(entity.as_ref(), None)
            {
                Some(true) => return true,
                Some(false) => continue,
                None => {}
            }

            // Vanilla `LivingEntity.isAlive` also needs health left, so mobs in their death animation are skipped.
            if !entity.get_entity().is_alive()
                || entity
                    .get_living_entity()
                    .is_some_and(|living| living.health.load() <= 0.0)
            {
                continue;
            }
            let Some(shearable) = entity.get_mob().and_then(Mob::as_shearable) else {
                continue;
            };
            if !shearable.ready_for_shearing() {
                continue;
            }

            if let Some(server) = ctx.world.server.upgrade() {
                let event = BlockShearEntityEvent::new(
                    *ctx.position,
                    ctx.world.clone(),
                    entity.clone(),
                    tool.clone(),
                );
                let event = server.plugin_manager.fire_blocking(&server, event);
                if event.cancelled {
                    continue;
                }
            }

            if !shearable.shear(SoundCategory::Blocks, tool) {
                continue;
            }
            ctx.world
                .emit_game_event(GameEvent::Shear.name(), target.to_centered_f64());
            return true;
        }

        false
    }

    fn dispense_glass_bottle(
        ctx: &DispenseContext<'_>,
        dispenser: &DispenserBlockEntity,
        item: &mut ItemStack,
    ) -> bool {
        const FULL_HONEY_LEVEL: u8 = 5;

        let target = Self::target_position(ctx);
        let (block, state_id) = ctx.world.get_block_and_state_id(&target);

        let filled = if is_beehive(block) {
            let mut props = BeeNestLikeProperties::from_state_id(state_id);
            if props.honey_level < FULL_HONEY_LEVEL {
                return false;
            }

            props.honey_level = 0;
            ctx.world
                .set_block_state(&target, props.to_state_id(block), BlockFlags::NOTIFY_ALL);
            ItemStack::new(1, &Item::HONEY_BOTTLE)
        } else if ctx.world.get_fluid(&target).matches_type(&Fluid::WATER) {
            water_bottle()
        } else {
            return false;
        };
        ctx.world
            .game_event(None, GameEvent::FluidPickup, ctx.position.to_centered_f64());
        Self::consume_with_remainder(ctx, dispenser, item, filled);
        true
    }

    fn play_fill_bottle_success(ctx: &DispenseContext<'_>) {
        let position = ctx
            .position
            .to_centered_f64()
            .add(&(to_normal(ctx.facing) * 0.5));
        ctx.world.play_sound_fine(
            Sound::ItemBottleFill,
            SoundCategory::Blocks,
            &position,
            1.0,
            1.0,
        );
    }

    fn dispense_water_bottle(
        ctx: &DispenseContext<'_>,
        dispenser: &DispenserBlockEntity,
        item: &mut ItemStack,
    ) -> bool {
        let target = Self::target_position(ctx);
        if !ctx
            .world
            .get_block(&target)
            .has_tag(&tag::Block::MINECRAFT_CONVERTIBLE_TO_MUD)
        {
            return false;
        }

        ctx.world.spawn_particle(
            target.to_centered_f64(),
            Vector3::new(0.5, 0.5, 0.5),
            1.0,
            5,
            Particle::Splash,
        );
        ctx.world
            .play_block_sound(Sound::ItemBottleEmpty, SoundCategory::Blocks, *ctx.position);
        ctx.world
            .emit_game_event(GameEvent::FluidPlace.name(), ctx.position.to_centered_f64());
        ctx.world
            .set_block_state(&target, Block::MUD.default_state.id, BlockFlags::NOTIFY_ALL);

        Self::consume_with_remainder(ctx, dispenser, item, ItemStack::new(1, &Item::GLASS_BOTTLE));
        true
    }

    fn dispense_glowstone(ctx: &DispenseContext<'_>, item: &mut ItemStack) -> Option<bool> {
        const MAX_CHARGES: u8 = 4;

        let target = Self::target_position(ctx);
        let (block, state_id) = ctx.world.get_block_and_state_id(&target);
        if block != &Block::RESPAWN_ANCHOR {
            return None;
        }

        let mut props = RespawnAnchorLikeProperties::from_state_id(state_id);
        if props.charges >= MAX_CHARGES {
            return Some(false);
        }

        props.charges += 1;
        let _ = item.split(1);
        ctx.world
            .set_block_state(&target, props.to_state_id(block), BlockFlags::NOTIFY_ALL);
        ctx.world.play_block_sound(
            Sound::BlockRespawnAnchorCharge,
            SoundCategory::Blocks,
            target,
        );

        Some(true)
    }

    fn dispense_experience_bottle(ctx: &DispenseContext<'_>, item: &mut ItemStack) {
        let config = Self::shoot_config(item);
        let projectile = item.split(1);
        let entity = Entity::new(
            ctx.world.clone(),
            Self::dispense_position(ctx, config),
            &EntityType::EXPERIENCE_BOTTLE,
        );
        let bottle = ExperienceBottleEntity::new(entity);
        bottle.set_item_stack(projectile);
        Self::launch_thrown(ctx, &bottle.thrown, config);
        ctx.world.spawn_entity(Arc::new(bottle));
    }

    fn dispense_mob_head(
        ctx: &DispenseContext<'_>,
        item: &mut ItemStack,
        block: &'static Block,
    ) -> bool {
        let target = Self::target_position(ctx);

        let summons_mob = ctx.world.get_block_state(&target).is_air()
            && if block == &Block::WITHER_SKELETON_SKULL {
                item.item.id == Item::WITHER_SKELETON_SKULL.id
                    && wither_skull::can_spawn_wither(ctx.world, &target)
            } else {
                can_spawn_golem(ctx.world, &target)
            };

        if !summons_mob {
            return false;
        }
        let state_id = if block == &Block::WITHER_SKELETON_SKULL {
            let mut props = SkeletonSkullLikeProperties::default(block);
            props.rotation = to_rotation16(ctx.facing);
            props.to_state_id(block)
        } else {
            block.default_state.id
        };

        ctx.world
            .set_block_state(&target, state_id, BlockFlags::NOTIFY_ALL);
        ctx.world
            .game_event(None, GameEvent::BlockPlace, target.to_centered_f64());
        if block == &Block::WITHER_SKELETON_SKULL {
            wither_skull::check_spawn(ctx.world, &target);
        }
        let _ = item.split(1);
        true
    }

    fn dispense_shulker_box(ctx: &DispenseContext<'_>, item: &mut ItemStack) -> bool {
        let Some(block) = Block::from_item_id(item.item.id) else {
            return false;
        };

        let target = Self::target_position(ctx);
        if !ctx.world.get_block_state(&target).replaceable() {
            return false;
        }

        let mut props = EndRodLikeProperties::default(block);
        props.facing = if ctx.world.get_block_state(&target.down()).is_air() {
            ctx.facing
        } else {
            Facing::Up
        };

        let placed = item.split(1);
        ctx.world
            .set_block_state(&target, props.to_state_id(block), BlockFlags::NOTIFY_ALL);
        if let Some(block_entity) = ctx.world.get_block_entity(&target) {
            block_entity.apply_item_components(&placed);
        }

        true
    }

    fn dispense_equipment(ctx: &DispenseContext<'_>, item: &mut ItemStack) -> bool {
        let (slot, allowed_entities, equip_sound) = {
            let Some(equippable) = item.get_data_component::<EquippableImpl>() else {
                return false;
            };
            if !equippable.dispensable {
                return false;
            }
            (
                equippable.slot,
                equippable.allowed_entities.clone(),
                equippable.equip_sound.clone(),
            )
        };

        let target_box = BoundingBox::from_block(&Self::target_position(ctx));
        let players = ctx
            .world
            .get_players_at_box(&target_box)
            .into_iter()
            .map(|player| player as Arc<dyn EntityBase>);

        for entity in ctx
            .world
            .get_entities_at_box(&target_box)
            .into_iter()
            .chain(players)
        {
            let Some(living) = entity.get_living_entity() else {
                continue;
            };
            if !living.is_alive()
                || entity.is_spectator()
                || !is_allowed_entity(allowed_entities.as_ref(), entity.get_entity().entity_type)
                || entity.get_mob().is_some_and(|mob| {
                    !mob.can_use_slot(slot) || !mob.can_dispenser_equip_into_slot(slot)
                })
            {
                continue;
            }

            let Some(stack) =
                living.try_equip_empty_slot(slot, entity.get_mob().is_some(), || item.split(1))
            else {
                continue;
            };
            if let Some(mob) = entity.get_mob() {
                let mob_entity = mob.get_mob_entity();
                mob_entity
                    .persistence_required
                    .store(true, std::sync::atomic::Ordering::Relaxed);
            }
            living.send_equipment_changes(&[(slot.clone(), stack)]);
            let pos = entity.get_entity().pos.load();
            if let Some(mob) = entity.get_mob() {
                match mob.get_equip_sound(slot) {
                    Some(sound) => ctx.world.play_sound(sound, SoundCategory::Neutral, &pos),
                    None => {
                        if let Some(equip_sound) = &equip_sound {
                            ctx.world
                                .play_sound_event(equip_sound, SoundCategory::Blocks, &pos);
                        }
                    }
                }
            } else if let Some(equip_sound) = &equip_sound {
                ctx.world
                    .play_sound_event(equip_sound, SoundCategory::Blocks, &pos);
            }

            return true;
        }

        false
    }

    fn consume_with_remainder(
        ctx: &DispenseContext<'_>,
        dispenser: &DispenserBlockEntity,
        item: &mut ItemStack,
        remainder: ItemStack,
    ) {
        item.decrement(1);
        if item.is_empty() {
            *item = remainder;
        } else if let Some(rest) = Self::add_to_first_free_slot(dispenser, remainder) {
            Self::eject_item(ctx, rest);
        }
    }

    fn drop_at(world: &Arc<World>, position: Vector3<f64>, stack: ItemStack) {
        let entity = Entity::new(world.clone(), position, &EntityType::ITEM);
        world.spawn_entity(Arc::new(ItemEntity::new(entity, stack)));
    }

    fn drop_item(ctx: &DispenseContext<'_>, item: &mut ItemStack) {
        let drop_item = item.split(1);
        Self::eject_item(ctx, drop_item);
    }

    fn eject_item(ctx: &DispenseContext<'_>, stack: ItemStack) {
        ctx.world
            .spawn_entity(Self::create_ejected_item(ctx, stack, 40));
    }

    fn create_ejected_item(
        ctx: &DispenseContext<'_>,
        stack: ItemStack,
        pickup_delay: u8,
    ) -> Arc<ItemEntity> {
        let facing = to_normal(ctx.facing);
        let position = ctx.position.to_centered_f64().add(&(facing * 0.7));
        let entity = Self::ejected_entity(ctx.world, ctx.facing, position);
        Self::moving_item(entity, stack, 6.0, ctx.facing, pickup_delay)
    }

    pub(crate) fn spawn_item(
        world: &Arc<World>,
        stack: ItemStack,
        accuracy: f64,
        direction: Facing,
        position: Vector3<f64>,
        pickup_delay: u8,
        can_spawn: impl FnOnce(&Entity, &ItemStack) -> bool,
    ) -> bool {
        let entity = Self::ejected_entity(world, direction, position);
        can_spawn(&entity, &stack)
            && world.spawn_entity(Self::moving_item(
                entity,
                stack,
                accuracy,
                direction,
                pickup_delay,
            ))
    }

    fn ejected_entity(world: &Arc<World>, direction: Facing, mut position: Vector3<f64>) -> Entity {
        position.y -= match direction {
            Facing::Up | Facing::Down => 0.125,
            _ => 0.15625,
        };
        Entity::new(world.clone(), position, &EntityType::ITEM)
    }

    fn moving_item(
        entity: Entity,
        stack: ItemStack,
        accuracy: f64,
        direction: Facing,
        pickup_delay: u8,
    ) -> Arc<ItemEntity> {
        let facing = to_normal(direction);
        let deviation = 0.017_227_5 * accuracy;
        let velocity = {
            let world = entity.world.load();
            let mut random = world
                .random
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let power = random.next_f64() * 0.1 + 0.2;
            Vector3::new(
                random.next_triangular(facing.x * power, deviation),
                random.next_triangular(0.2, deviation),
                random.next_triangular(facing.z * power, deviation),
            )
        };

        Arc::new(ItemEntity::new_with_velocity(
            entity,
            stack,
            velocity,
            pickup_delay,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::ageable::AgeableMob;
    use crate::entity::ai::test_support::world;
    use crate::entity::mob::skeleton::bogged::BoggedSkeletonEntity;
    use crate::entity::passive::abstract_horse::AbstractHorse;
    use crate::entity::passive::copper_golem::CopperGolemEntity;
    use crate::entity::passive::copper_golem::EQUIPMENT_SLOT_ANTENNA;
    use crate::entity::passive::donkey::DonkeyEntity;
    use crate::entity::passive::snow_golem::SnowGolemEntity;
    use crate::entity::shearable::Shearable;
    use crate::test_support::TestWorld;
    use pumpkin_data::data_component_impl::SulfurCubeContentImpl;

    #[tokio::test]
    async fn dispenser_cuts_leash_connections_before_shearing_the_pumpkin()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let golem = SnowGolemEntity::new(Entity::new(
            world.clone(),
            Vector3::new(1.5, 64.0, 0.5),
            &EntityType::SNOW_GOLEM,
        ));
        let holder = SnowGolemEntity::new(Entity::new(
            world.clone(),
            Vector3::new(8.5, 64.0, 0.5),
            &EntityType::SNOW_GOLEM,
        ));
        let attached = SnowGolemEntity::new(Entity::new(
            world.clone(),
            Vector3::new(10.5, 64.0, 0.5),
            &EntityType::SNOW_GOLEM,
        ));
        let outside = SnowGolemEntity::new(Entity::new(
            world.clone(),
            Vector3::new(17.9, 64.0, 0.5),
            &EntityType::SNOW_GOLEM,
        ));
        world.spawn_entity(golem.clone());
        world.spawn_entity(holder.clone());
        world.spawn_entity(attached.clone());
        world.spawn_entity(outside.clone());
        golem
            .get_entity()
            .attach_leash(&(holder as Arc<dyn EntityBase>));
        let golem_base: Arc<dyn EntityBase> = golem.clone();
        attached.get_entity().attach_leash(&golem_base);
        outside.get_entity().attach_leash(&golem_base);
        let position = BlockPos::new(0, 64, 0);
        let ctx = DispenseContext {
            world: &world,
            position: &position,
            facing: Facing::East,
        };
        let mut shears = ItemStack::new(1, &Item::SHEARS);
        DispenserBlock::dispense_shears(&ctx, &mut shears);
        assert!(golem.has_pumpkin());
        assert!(golem.get_entity().get_leash_holder().is_none());
        assert!(attached.get_entity().get_leash_holder().is_none());
        assert!(outside.get_entity().get_leash_holder().is_some());
        assert_eq!(shears.get_damage(), 1);
        let leads: usize = world
            .entities
            .load()
            .iter()
            .filter_map(|entity| entity.cast_any().downcast_ref::<ItemEntity>())
            .map(|item| {
                let stack = item.get_item_stack().lock().unwrap();
                if stack.item == &Item::LEAD {
                    usize::from(stack.item_count)
                } else {
                    0
                }
            })
            .sum();
        assert_eq!(leads, 2);
        DispenserBlock::dispense_shears(&ctx, &mut shears);
        assert!(!golem.has_pumpkin());
        assert_eq!(shears.get_damage(), 2);
        world.level.shutdown().await;
        Ok(())
    }

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn fire_dispenser(
        world: &Arc<World>,
        pos: BlockPos,
        facing: Facing,
        stack: ItemStack,
    ) -> ItemStack {
        let dispenser = DispenserBlockEntity::new(pos);
        dispenser.set_stack(0, stack);
        let dispensed = dispenser.get_stack(0);
        let ctx = DispenseContext {
            world,
            position: &pos,
            facing,
        };
        DispenserBlock::dispense(&ctx, &dispenser, 0, dispensed);
        dispenser.get_stack(0)
    }

    #[tokio::test]
    async fn dispenser_summons_a_sideways_wither_with_wall_skulls() -> TestResult {
        use crate::entity::boss::wither::WitherEntity;
        use pumpkin_util::Difficulty;
        use pumpkin_world::chunk::ChunkData;

        let world = TestWorld::new();
        let target = BlockPos::new(6, 64, 6);
        world
            .level
            .loaded_chunks
            .insert(target.chunk_position(), ChunkData::empty_sync(0, 0));
        let base = target.add(0, 0, 2);
        for x in -1..=1 {
            world.set_block_state(
                &target.add(x, 0, 1),
                Block::SOUL_SOIL.default_state.id,
                BlockFlags::empty(),
            );
            if x != 0 {
                world.set_block_state(
                    &target.add(x, 0, 0),
                    Block::WITHER_SKELETON_WALL_SKULL.default_state.id,
                    BlockFlags::empty(),
                );
            }
        }
        world.set_block_state(
            &base,
            Block::SOUL_SAND.default_state.id,
            BlockFlags::empty(),
        );
        world.set_difficulty(Difficulty::Peaceful);
        assert!(!wither_skull::can_spawn_wither(&world, &target));
        world.set_difficulty(Difficulty::Normal);
        let rest = fire_dispenser(
            &world,
            target.up(),
            Facing::Down,
            ItemStack::new(2, &Item::WITHER_SKELETON_SKULL),
        );
        assert_eq!(rest.item_count, 1);
        assert!(world.get_block_state(&base).is_air());
        let entities = world.entities.load();
        let wither = entities
            .iter()
            .find_map(|entity| entity.cast_any().downcast_ref::<WitherEntity>())
            .ok_or("missing wither")?;
        assert_eq!(wither.get_invulnerable_ticks(), 220);
        assert_eq!(
            wither.get_entity().pos.load(),
            base.to_f64().add_raw(0.0, 0.55, 0.0)
        );
        Ok(())
    }

    #[tokio::test]
    async fn dispenser_sulfur_cube_swallows_tnt_primes_with_flint_and_shears() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let dispenser_pos = BlockPos::new(0, 64, 0);
        let target_pos = BlockPos::new(0, 64, 1);

        let cube = SulfurCubeEntity::new(Entity::new(
            world.clone(),
            target_pos.to_centered_f64(),
            &EntityType::SULFUR_CUBE,
        ));
        cube.set_size(2, true);
        world.spawn_entity(cube.clone());

        // Dispensing TNT into an adult SulfurCube feeds TNT to the cube instead of spawning PrimedTnt
        let remaining_tnt = fire_dispenser(
            &world,
            dispenser_pos,
            Facing::South,
            ItemStack::new(2, &Item::TNT),
        );
        assert_eq!(remaining_tnt.item_count, 1);
        assert!(cube.has_body_item());
        assert!(cube.can_explode());
        let has_primed_tnt = world
            .get_entities_at_box(&BoundingBox::from_block(&target_pos).expand_all(2.0))
            .iter()
            .any(|e| e.get_entity().entity_type == &EntityType::TNT);
        assert!(!has_primed_tnt);

        // Dispensing Shears ejects the body item from the SulfurCube and damages shears by 1
        let remaining_shears = fire_dispenser(
            &world,
            dispenser_pos,
            Facing::South,
            ItemStack::new(1, &Item::SHEARS),
        );
        assert!(!cube.has_body_item());
        assert_eq!(remaining_shears.get_damage(), 1);

        // Dispensing TNT again and then Flint & Steel primes the SulfurCube
        let _ = fire_dispenser(
            &world,
            dispenser_pos,
            Facing::South,
            ItemStack::new(1, &Item::TNT),
        );
        assert!(cube.can_explode());
        let remaining_flint = fire_dispenser(
            &world,
            dispenser_pos,
            Facing::South,
            ItemStack::new(1, &Item::FLINT_AND_STEEL),
        );
        assert!(cube.is_primed());
        assert_eq!(remaining_flint.get_damage(), 1);

        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn dispenser_shears_bogged_copper_golem_snow_golem_and_leash() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let dispenser_pos = BlockPos::new(10, 64, 0);
        let target_pos = BlockPos::new(10, 64, 1);

        let bogged = BoggedSkeletonEntity::new(Entity::new(
            world.clone(),
            target_pos.to_centered_f64(),
            &EntityType::BOGGED,
        ));
        world.spawn_entity(bogged.clone());
        assert!(!bogged.is_sheared());
        let shears = fire_dispenser(
            &world,
            dispenser_pos,
            Facing::South,
            ItemStack::new(1, &Item::SHEARS),
        );
        assert!(bogged.is_sheared());
        assert_eq!(shears.get_damage(), 1);
        bogged.get_entity().remove();

        let golem = CopperGolemEntity::new(Entity::new(
            world.clone(),
            target_pos.to_centered_f64(),
            &EntityType::COPPER_GOLEM,
        ));
        golem
            .mob_entity
            .set_item_slot(&EQUIPMENT_SLOT_ANTENNA, ItemStack::new(1, &Item::POPPY));
        world.spawn_entity(golem.clone());
        assert!(golem.ready_for_shearing());
        let shears = fire_dispenser(&world, dispenser_pos, Facing::South, shears);
        assert!(!golem.ready_for_shearing());
        assert_eq!(shears.get_damage(), 2);

        // Leash golem to snow golem and verify shears snip the leash first before shearing pumpkin
        let snow_golem = SnowGolemEntity::new(Entity::new(
            world.clone(),
            target_pos.to_centered_f64(),
            &EntityType::SNOW_GOLEM,
        ));
        world.spawn_entity(snow_golem.clone());
        snow_golem.get_entity().leash_to(golem.clone());
        assert!(snow_golem.get_entity().is_leashed());

        let shears = fire_dispenser(&world, dispenser_pos, Facing::South, shears);
        assert!(!snow_golem.get_entity().is_leashed());
        assert!(snow_golem.has_pumpkin());
        assert_eq!(shears.get_damage(), 3);

        let shears = fire_dispenser(&world, dispenser_pos, Facing::South, shears);
        assert!(!snow_golem.has_pumpkin());
        assert_eq!(shears.get_damage(), 4);

        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn dispensed_armor_does_not_assign_mob_drop_chances_to_stands() -> TestResult {
        use pumpkin_data::data_component_impl::EquipmentSlot;

        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let stand = Arc::new(ArmorStandEntity::new(Entity::new(
            world.clone(),
            BlockPos::new(0, 64, 1).to_centered_f64(),
            &EntityType::ARMOR_STAND,
        )));
        world.spawn_entity_non_save(stand.clone());
        let living = stand.get_living_entity().ok_or("missing living stand")?;
        let head_chance = || {
            living
                .equipment_drop_chances
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&EquipmentSlot::HEAD)
                .copied()
        };
        let before = head_chance();
        let remaining = fire_dispenser(
            &world,
            BlockPos::new(0, 64, 0),
            Facing::South,
            ItemStack::new(1, &Item::IRON_HELMET),
        );
        assert!(remaining.is_empty());
        assert_eq!(
            living
                .entity_equipment
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&EquipmentSlot::HEAD)
                .item,
            &Item::IRON_HELMET
        );
        assert_eq!(head_chance(), before);
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dispensed_saddle_is_preserved_before_the_equip_event() -> TestResult {
        use crate::plugin::{
            BoxFuture, EventPriority, EventRwHandler,
            api::events::world::generic_game::GenericGameEvent,
        };
        use crate::server::Server;
        use pumpkin_data::{damage::DamageType, data_component_impl::EquipmentSlot};
        use std::sync::atomic::{AtomicBool, Ordering};
        struct KillOnEquip(Arc<DonkeyEntity>, AtomicBool);
        impl EventRwHandler<GenericGameEvent> for KillOnEquip {
            fn handle<'a>(
                &'a self,
                _: &'a Arc<Server>,
                event: &'a mut GenericGameEvent,
            ) -> BoxFuture<'a, ()> {
                Box::pin(async move {
                    if event.event_key == GameEvent::Equip.name()
                        && !self.1.swap(true, Ordering::Relaxed)
                    {
                        let mob = &self.0.mob_entity;
                        assert!(mob.drop_chance(&EquipmentSlot::SADDLE) > 1.0);
                        assert!(mob.persistence_required.load(Ordering::Relaxed));
                        mob.living_entity.set_health(0.0);
                        mob.living_entity.on_death(DamageType::GENERIC, None, None);
                    }
                })
            }
        }
        let folder = tempfile::tempdir()?;
        let (server, world) = crate::world::vehicle_tests::vehicle_world(&folder).await?;
        let donkey = DonkeyEntity::new(Entity::new(
            world.clone(),
            BlockPos::new(0, 64, 1).to_centered_f64(),
            &EntityType::DONKEY,
        ));
        donkey.set_tamed(true);
        assert!(world.spawn_entity(donkey.clone()));
        // LivingEntity.onEquipItem suppresses events during the initial tick.
        donkey
            .get_entity()
            .first_tick
            .store(false, Ordering::Relaxed);
        let listener = Arc::new(KillOnEquip(donkey, AtomicBool::new(false)));
        server
            .plugin_manager
            .register_blocking::<GenericGameEvent, _>(
                listener.clone(),
                EventPriority::Normal,
                None,
            );
        let source = fire_dispenser(
            &world,
            BlockPos::new(0, 64, 0),
            Facing::South,
            ItemStack::new(1, &Item::SADDLE),
        );
        assert!(source.is_empty());
        assert!(listener.1.load(Ordering::Relaxed));
        let saddles: u32 = world
            .entities
            .load()
            .iter()
            .filter_map(|entity| entity.cast_any().downcast_ref::<ItemEntity>())
            .map(|item| {
                let stack = item
                    .get_item_stack()
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if stack.get_item() != &Item::SADDLE {
                    return 0;
                }
                assert_eq!(stack.get_damage(), 0);
                u32::from(stack.item_count)
            })
            .sum();
        assert_eq!(saddles, 1);
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn dispenser_chest_brush_colored_eggs_and_sulfur_cube_bucket() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let dispenser_pos = BlockPos::new(20, 64, 0);
        let target_pos = BlockPos::new(20, 64, 1);

        // Tamed donkey receives chest from dispenser
        let donkey = DonkeyEntity::new(Entity::new(
            world.clone(),
            target_pos.to_centered_f64(),
            &EntityType::DONKEY,
        ));
        donkey.set_tamed(true);
        world.spawn_entity(donkey.clone());
        let remaining_chest = fire_dispenser(
            &world,
            dispenser_pos,
            Facing::South,
            ItemStack::new(2, &Item::CHEST),
        );
        assert!(donkey.has_chest());
        assert_eq!(remaining_chest.item_count, 1);
        donkey.get_entity().remove();

        // Baby armadillo is skipped; adult armadillo is brushed and damages brush by 16
        let baby_armadillo = ArmadilloEntity::new(Entity::new(
            world.clone(),
            target_pos.to_centered_f64(),
            &EntityType::ARMADILLO,
        ));
        baby_armadillo.set_baby(true);
        world.spawn_entity(baby_armadillo.clone());
        let untouched_brush = fire_dispenser(
            &world,
            dispenser_pos,
            Facing::South,
            ItemStack::new(1, &Item::BRUSH),
        );
        assert_eq!(untouched_brush.get_damage(), 0);

        let adult_armadillo = ArmadilloEntity::new(Entity::new(
            world.clone(),
            target_pos.to_centered_f64(),
            &EntityType::ARMADILLO,
        ));
        world.spawn_entity(adult_armadillo.clone());
        let used_brush = fire_dispenser(&world, dispenser_pos, Facing::South, untouched_brush);
        assert_eq!(used_brush.get_damage(), 16);
        baby_armadillo.get_entity().remove();
        adult_armadillo.get_entity().remove();

        // Blue egg launches EggEntity carrying Item::BLUE_EGG
        let remaining_eggs = fire_dispenser(
            &world,
            dispenser_pos,
            Facing::South,
            ItemStack::new(2, &Item::BLUE_EGG),
        );
        assert_eq!(remaining_eggs.item_count, 1);
        let launched_egg = world
            .get_entities_at_box(&BoundingBox::from_block(&target_pos).expand_all(2.0))
            .into_iter()
            .find(|e| e.get_entity().entity_type == &EntityType::EGG);
        assert!(launched_egg.is_some());

        // Sulfur cube bucket spawns SulfurCube with stored body item and returns empty bucket
        let mut bucket = ItemStack::new(1, &Item::SULFUR_CUBE_BUCKET);
        bucket.set_data_component(SulfurCubeContentImpl {
            item: ItemStack::new(1, &Item::TNT),
        });
        let result_bucket = fire_dispenser(&world, dispenser_pos, Facing::South, bucket);
        assert_eq!(result_bucket.item.id, Item::BUCKET.id);
        let spawned_cube = world
            .get_entities_at_box(&BoundingBox::from_block(&target_pos).expand_all(2.0))
            .into_iter()
            .find_map(|e| {
                e.cast_any()
                    .downcast_ref::<SulfurCubeEntity>()
                    .map(|c| (c.has_body_item(), c.can_explode()))
            });
        assert_eq!(spawned_cube, Some((true, true)));

        world.level.shutdown().await;
        Ok(())
    }
}
