//! The v0.2 functions whose shape differs from v0.3's: they take or return a v0.2 registry enum,
//! or a value holding one, where v0.3 has a registry id. Each shim raises its arguments, calls the
//! v0.3 host function and lowers the result.

#![expect(
    clippy::too_many_arguments,
    reason = "a shim takes the arguments of its WIT function"
)]

use wasmtime::component::{Accessor, HasSelf, Linker, Resource};

use super::{
    BlockFlags, DataComponentValue, EnchantItemEvent, Enchantment, EnchantmentValue,
    EntityDamageEvent, InventoryClickEvent, InventoryCloseEvent, InventoryOpenEvent,
    ItemAttributeModifier, uplift::Uplift,
};
use crate::bindings::v0_2::pumpkin::plugin::{
    attributes::Attribute,
    biomes::Biome,
    damage_types::DamageType,
    data_components::DataComponent,
    entity_types::EntityType,
    game_rules::GameRule,
    particles::Particle,
    screens::Screen,
    sounds::Sound,
    statistics::{CustomStatistic, StatisticCategory},
};
use crate::pumpkin::plugin::{
    attributes::AttributeModifier,
    common::{BlockPos, Position},
    event::{Event, HostEvent},
    game_rules::GameRuleValue,
    gui::{Gui, HostGui, HostGuiWithStore},
    item_stack::{HostItemStackWithStore, ItemStack},
    player::{HostPlayer, HostPlayerWithStore, Player},
    sounds::SoundCategory,
    text::TextComponent,
    uuid::Uuid,
    world::{
        Block, Chunk, ChunkBuffer, Entity, HostChunk, HostChunkBuffer, HostEntity,
        HostLivingEntity, HostLivingEntityWithStore, HostWorld, HostWorldWithStore, LivingEntity,
        World,
    },
};
use crate::state::PluginHostState;

type Host = HasSelf<PluginHostState>;

/// Every v0.2 function whose shape differs from v0.3's, by interface: its call mode, import name,
/// shim and signature, and the v0.3 host function the shim calls. Wasm plugins link the shims
/// through [`link`], native plugins through the `overrides` of their bindings, so both come from
/// this one list. Expands to `$callback! { $args <the table> }`.
macro_rules! shim_table {
    ($callback:ident! $args:tt) => {
        $callback! { $args
            "pumpkin:plugin/item-stack@0.2.0" {
                async "[method]item-stack.get-enchantments" fn item_stack_get_enchantments(stack: Resource<ItemStack>) -> Vec<EnchantmentValue>
                    = HostItemStackWithStore::get_enchantments;
                async "[method]item-stack.add-enchantment" fn item_stack_add_enchantment(stack: Resource<ItemStack>, enchantment: Enchantment, level: u32)
                    = HostItemStackWithStore::add_enchantment;
                async "[method]item-stack.remove-enchantment" fn item_stack_remove_enchantment(stack: Resource<ItemStack>, enchantment: Enchantment)
                    = HostItemStackWithStore::remove_enchantment;
                async "[method]item-stack.get-attribute-modifiers" fn item_stack_get_attribute_modifiers(stack: Resource<ItemStack>) -> Vec<ItemAttributeModifier>
                    = HostItemStackWithStore::get_attribute_modifiers;
                async "[method]item-stack.add-attribute-modifier" fn item_stack_add_attribute_modifier(stack: Resource<ItemStack>, modifier: ItemAttributeModifier)
                    = HostItemStackWithStore::add_attribute_modifier;
                async "[method]item-stack.remove-attribute-modifiers" fn item_stack_remove_attribute_modifiers(stack: Resource<ItemStack>, attribute: Attribute)
                    = HostItemStackWithStore::remove_attribute_modifiers;
                async "[method]item-stack.get-components" fn item_stack_get_components(stack: Resource<ItemStack>) -> Vec<DataComponentValue>
                    = HostItemStackWithStore::get_components;
                async "[method]item-stack.set-component" fn item_stack_set_component(stack: Resource<ItemStack>, component: DataComponent, value: Vec<u8>)
                    = HostItemStackWithStore::set_component;
                async "[method]item-stack.remove-component" fn item_stack_remove_component(stack: Resource<ItemStack>, component: DataComponent)
                    = HostItemStackWithStore::remove_component;
            }
            "pumpkin:plugin/gui@0.2.0" {
                sync "[constructor]gui" fn gui_new(screen: Screen, title: Resource<TextComponent>) -> Resource<Gui>
                    = HostGui::new;
                async "[method]gui.get-type" fn gui_get_type(gui: Resource<Gui>) -> Screen
                    = HostGuiWithStore::get_type;
            }
            "pumpkin:plugin/world@0.2.0" {
                sync "[method]entity.get-type" fn entity_get_type(entity: Resource<Entity>) -> EntityType
                    = HostEntity::get_type;
                async "[method]living-entity.damage" fn living_entity_damage(entity: Resource<LivingEntity>, amount: f32, damage_type: DamageType)
                    = HostLivingEntityWithStore::damage;
                sync "[method]living-entity.get-attribute-value" fn living_entity_get_attribute_value(entity: Resource<LivingEntity>, attribute: Attribute) -> f64
                    = HostLivingEntity::get_attribute_value;
                sync "[method]living-entity.get-attribute-base" fn living_entity_get_attribute_base(entity: Resource<LivingEntity>, attribute: Attribute) -> f64
                    = HostLivingEntity::get_attribute_base;
                sync "[method]living-entity.set-attribute-base" fn living_entity_set_attribute_base(entity: Resource<LivingEntity>, attribute: Attribute, value: f64)
                    = HostLivingEntity::set_attribute_base;
                sync "[method]living-entity.add-attribute-modifier" fn living_entity_add_attribute_modifier(entity: Resource<LivingEntity>, attribute: Attribute, modifier: AttributeModifier)
                    = HostLivingEntity::add_attribute_modifier;
                sync "[method]living-entity.remove-attribute-modifier" fn living_entity_remove_attribute_modifier(entity: Resource<LivingEntity>, attribute: Attribute, id: String)
                    = HostLivingEntity::remove_attribute_modifier;
                sync "[method]living-entity.get-attribute-modifiers" fn living_entity_get_attribute_modifiers(entity: Resource<LivingEntity>, attribute: Attribute) -> Vec<AttributeModifier>
                    = HostLivingEntity::get_attribute_modifiers;
                sync "[method]living-entity.reset-attribute" fn living_entity_reset_attribute(entity: Resource<LivingEntity>, attribute: Attribute)
                    = HostLivingEntity::reset_attribute;
                sync "[method]chunk.get-biome" fn chunk_get_biome(chunk: Resource<Chunk>, pos: BlockPos) -> Biome
                    = HostChunk::get_biome;
                sync "[method]chunk.set-biome" fn chunk_set_biome(chunk: Resource<Chunk>, pos: BlockPos, biome: Biome)
                    = HostChunk::set_biome;
                async "[method]world.set-block-state" fn world_set_block_state(world: Resource<World>, pos: BlockPos, state: u16, flags: BlockFlags)
                    = HostWorldWithStore::set_block_state;
                async "[method]world.break-block" fn world_break_block(world: Resource<World>, pos: BlockPos, drop_items: bool, flags: BlockFlags) -> bool
                    = HostWorldWithStore::break_block;
                async "[method]world.break-block-as" fn world_break_block_as(world: Resource<World>, pos: BlockPos, cause: Option<Resource<Entity>>, flags: BlockFlags) -> bool
                    = HostWorldWithStore::break_block_as;
                async "[method]world.break-block-naturally" fn world_break_block_naturally(world: Resource<World>, pos: BlockPos, tool: Option<Resource<ItemStack>>, trigger_effect: bool, flags: BlockFlags) -> bool
                    = HostWorldWithStore::break_block_naturally;
                async "[method]world.set-block" fn world_set_block(world: Resource<World>, pos: BlockPos, block: Block, flags: BlockFlags)
                    = HostWorldWithStore::set_block;
                async "[method]world.set-block-by-id" fn world_set_block_by_id(world: Resource<World>, pos: BlockPos, block_id: u16, flags: BlockFlags)
                    = HostWorldWithStore::set_block_by_id;
                async "[method]world.set-block-by-name" fn world_set_block_by_name(world: Resource<World>, pos: BlockPos, name: String, flags: BlockFlags) -> bool
                    = HostWorldWithStore::set_block_by_name;
                sync "[method]world.play-sound" fn world_play_sound(world: Resource<World>, sound: Sound, category: SoundCategory, pos: Position, volume: f32, pitch: f32)
                    = HostWorld::play_sound;
                sync "[method]world.spawn-particle" fn world_spawn_particle(world: Resource<World>, particle: Particle, pos: Position, offset: Position, max_speed: f32, count: i32)
                    = HostWorld::spawn_particle;
                sync "[method]world.get-biome" fn world_get_biome(world: Resource<World>, pos: BlockPos) -> Biome
                    = HostWorld::get_biome;
                sync "[method]world.set-biome" fn world_set_biome(world: Resource<World>, pos: BlockPos, biome: Biome)
                    = HostWorld::set_biome;
                async "[method]world.spawn-entity" fn world_spawn_entity(world: Resource<World>, entity_type: EntityType, pos: Position) -> Resource<Entity>
                    = HostWorldWithStore::spawn_entity;
                sync "[method]world.get-game-rule" fn world_get_game_rule(world: Resource<World>, rule: GameRule) -> GameRuleValue
                    = HostWorld::get_game_rule;
                sync "[method]world.set-game-rule" fn world_set_game_rule(world: Resource<World>, rule: GameRule, value: GameRuleValue)
                    = HostWorld::set_game_rule;
                sync "[method]world.play-sound-with-seed" fn world_play_sound_with_seed(world: Resource<World>, sound: Sound, category: SoundCategory, pos: Position, volume: f32, pitch: f32, seed: i64)
                    = HostWorld::play_sound_with_seed;
                sync "[method]world.spawn-particle-raw" fn world_spawn_particle_raw(world: Resource<World>, particle: Particle, force: bool, pos: Position, offset: Position, max_speed: f32, count: i32, data: Vec<u8>)
                    = HostWorld::spawn_particle_raw;
                async "[method]world.spawn-entity-with-uuid" fn world_spawn_entity_with_uuid(world: Resource<World>, entity_type: EntityType, pos: Position, id: Uuid, yaw: f32, pitch: f32) -> Option<Resource<Entity>>
                    = HostWorldWithStore::spawn_entity_with_uuid;
                sync "[method]chunk-buffer.set-biome" fn chunk_buffer_set_biome(buffer: Resource<ChunkBuffer>, x: u8, y: i32, z: u8, biome: Biome)
                    = HostChunkBuffer::set_biome;
                sync "[method]chunk-buffer.fill-biome" fn chunk_buffer_fill_biome(buffer: Resource<ChunkBuffer>, biome: Biome)
                    = HostChunkBuffer::fill_biome;
            }
            "pumpkin:plugin/player@0.2.0" {
                sync "[method]player.play-sound" fn player_play_sound(player: Resource<Player>, sound: Sound, category: SoundCategory, volume: f32, pitch: f32)
                    = HostPlayer::play_sound;
                sync "[method]player.play-sound-at" fn player_play_sound_at(player: Resource<Player>, pos: Position, sound: Sound, category: SoundCategory, volume: f32, pitch: f32)
                    = HostPlayer::play_sound_at;
                sync "[method]player.stop-sound" fn player_stop_sound(player: Resource<Player>, sound: Option<Sound>, category: Option<SoundCategory>)
                    = HostPlayer::stop_sound;
                sync "[method]player.spawn-particles" fn player_spawn_particles(player: Resource<Player>, particle: Particle, pos: Position, count: u32, offset: Position, max_speed: f32)
                    = HostPlayer::spawn_particles;
                async "[method]player.damage" fn player_damage(player: Resource<Player>, amount: f32, damage_type: DamageType)
                    = HostPlayerWithStore::damage;
                sync "[method]player.get-statistic" fn player_get_statistic(player: Resource<Player>, category: StatisticCategory, stat_id: i32) -> i32
                    = HostPlayer::get_statistic;
                sync "[method]player.set-statistic" fn player_set_statistic(player: Resource<Player>, category: StatisticCategory, stat_id: i32, value: i32)
                    = HostPlayer::set_statistic;
                sync "[method]player.increment-statistic" fn player_increment_statistic(player: Resource<Player>, category: StatisticCategory, stat_id: i32, amount: i32)
                    = HostPlayer::increment_statistic;
                sync "[method]player.get-custom-statistic" fn player_get_custom_statistic(player: Resource<Player>, stat: CustomStatistic) -> i32
                    = HostPlayer::get_custom_statistic;
                sync "[method]player.set-custom-statistic" fn player_set_custom_statistic(player: Resource<Player>, stat: CustomStatistic, value: i32)
                    = HostPlayer::set_custom_statistic;
                sync "[method]player.increment-custom-statistic" fn player_increment_custom_statistic(player: Resource<Player>, stat: CustomStatistic, amount: i32)
                    = HostPlayer::increment_custom_statistic;
                sync "[method]player.play-sound-at-with-seed" fn player_play_sound_at_with_seed(player: Resource<Player>, pos: Position, sound: Sound, category: SoundCategory, volume: f32, pitch: f32, seed: i64)
                    = HostPlayer::play_sound_at_with_seed;
                sync "[method]player.play-entity-sound" fn player_play_entity_sound(player: Resource<Player>, entity_id: i32, sound: Sound, category: SoundCategory, volume: f32, pitch: f32, seed: i64)
                    = HostPlayer::play_entity_sound;
                sync "[method]player.spawn-particle-raw" fn player_spawn_particle_raw(player: Resource<Player>, particle: Particle, force: bool, pos: Position, offset: Position, max_speed: f32, count: i32, data: Vec<u8>)
                    = HostPlayer::spawn_particle_raw;
            }
            "pumpkin:plugin/event@0.2.0" {
                sync "[method]event.get-inventory-click" fn event_get_inventory_click(event: Resource<Event>) -> Result<InventoryClickEvent, ()>
                    = HostEvent::get_inventory_click;
                sync "[method]event.set-inventory-click" fn event_set_inventory_click(event: Resource<Event>, data: InventoryClickEvent) -> Result<(), ()>
                    = HostEvent::set_inventory_click;
                sync "[method]event.get-inventory-close" fn event_get_inventory_close(event: Resource<Event>) -> Result<InventoryCloseEvent, ()>
                    = HostEvent::get_inventory_close;
                sync "[method]event.set-inventory-close" fn event_set_inventory_close(event: Resource<Event>, data: InventoryCloseEvent) -> Result<(), ()>
                    = HostEvent::set_inventory_close;
                sync "[method]event.get-entity-damage" fn event_get_entity_damage(event: Resource<Event>) -> Result<EntityDamageEvent, ()>
                    = HostEvent::get_entity_damage;
                sync "[method]event.set-entity-damage" fn event_set_entity_damage(event: Resource<Event>, data: EntityDamageEvent) -> Result<(), ()>
                    = HostEvent::set_entity_damage;
                sync "[method]event.get-inventory-open" fn event_get_inventory_open(event: Resource<Event>) -> Result<InventoryOpenEvent, ()>
                    = HostEvent::get_inventory_open;
                sync "[method]event.set-inventory-open" fn event_set_inventory_open(event: Resource<Event>, data: InventoryOpenEvent) -> Result<(), ()>
                    = HostEvent::set_inventory_open;
                sync "[method]event.get-enchant-item" fn event_get_enchant_item(event: Resource<Event>) -> Result<EnchantItemEvent, ()>
                    = HostEvent::get_enchant_item;
                sync "[method]event.set-enchant-item" fn event_set_enchant_item(event: Resource<Event>, data: EnchantItemEvent) -> Result<(), ()>
                    = HostEvent::set_enchant_item;
            }
        }
    };
}
pub(crate) use shim_table;

/// Defines the shims of [`shim_table`] and [`link`].
macro_rules! define_shims {
    (() $($iface:tt {
        $($mode:tt $name:tt fn $shim:ident ($($arg:ident: $ty:ty),*) $(-> $ret:ty)?
            = $host:ident::$method:ident;)*
    })*) => {
        $($(define_shims!(@shim $mode $shim ($($arg: $ty),*) ($($ret)?) $host::$method);)*)*

        /// Registers the shims in place of the v0.3 functions linked under their names.
        pub(super) fn link(linker: &mut Linker<PluginHostState>) -> wasmtime::Result<()> {
            $({
                let mut inst = linker.instance($iface)?;
                $(super::wrap!(inst, $name, $mode $shim, ($($arg: $ty),*) $(-> $ret)?);)*
            })*
            Ok(())
        }
    };
    (@shim sync $shim:ident ($($arg:ident: $ty:ty),*) ($($ret:ty)?) $host:ident::$method:ident) => {
        pub fn $shim(
            state: &mut PluginHostState,
            $($arg: $ty),*
        ) -> wasmtime::Result<define_shims!(@ret $($ret)?)> {
            Uplift::lower($host::$method(state, $($arg.raise()?),*)?)
        }
    };
    (@shim async $shim:ident ($($arg:ident: $ty:ty),*) ($($ret:ty)?) $host:ident::$method:ident) => {
        pub async fn $shim(
            accessor: &Accessor<PluginHostState, Host>,
            $($arg: $ty),*
        ) -> wasmtime::Result<define_shims!(@ret $($ret)?)> {
            Uplift::lower(<Host as $host<_>>::$method(accessor, $($arg.raise()?),*).await?)
        }
    };
    (@ret) => { () };
    (@ret $ret:ty) => { $ret };
}

shim_table!(define_shims!());
