use super::BlockEntity;
use crate::entity::Entity;
use crate::entity::item::ItemEntity;
use crate::plugin::api::events::block::{
    block_cook::BlockCookEvent, campfire_start::CampfireStartEvent,
};
use crate::server::ResolvedCookingRecipe;
use crate::world::World;
use pumpkin_data::Block;
use pumpkin_data::block_properties::CampfireLikeProperties;
use pumpkin_data::entity::EntityType;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::recipes::{CookingRecipeKind, get_cooking_recipe_with_ingredient};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::chunk::io::Dirtiable;
use rand::{RngExt, rng};
use std::sync::{Arc, Mutex};

pub struct CampfireBlockEntity {
    pub position: BlockPos,
    pub items: [Arc<Mutex<ItemStack>>; Self::SLOT_COUNT],
    pub cooking_times: [Mutex<i32>; Self::SLOT_COUNT],
    pub cooking_total_times: [Mutex<i32>; Self::SLOT_COUNT],
}

impl BlockEntity for CampfireBlockEntity {
    fn resource_location(&self) -> &'static str {
        Self::ID
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn from_nbt(nbt: &NbtCompound, position: BlockPos) -> Self
    where
        Self: Sized,
    {
        let mut entity = Self::new(position);

        if let Some(list) = nbt.get_list("Items") {
            for tag in list {
                if let Some(compound) = tag.extract_compound() {
                    let slot = compound.get_byte("Slot").unwrap_or(0) as usize;
                    if slot < Self::SLOT_COUNT
                        && let Some(stack) = ItemStack::read_item_stack(compound)
                    {
                        entity.items[slot] = Arc::new(Mutex::new(stack));
                    }
                }
            }
        }

        if let Some(arr) = nbt.get_int_array("CookingTimes") {
            for (slot, &value) in arr.iter().enumerate().take(Self::SLOT_COUNT) {
                entity.cooking_times[slot] = Mutex::new(value);
            }
        }
        if let Some(arr) = nbt.get_int_array("CookingTotalTimes") {
            for (slot, &value) in arr.iter().enumerate().take(Self::SLOT_COUNT) {
                entity.cooking_total_times[slot] = Mutex::new(value);
            }
        }

        entity
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        self.write_cooking_nbt(nbt);
    }

    fn bedrock_block_actor_data(
        &self,
        _state_id: pumpkin_data::BlockStateId,
    ) -> Option<NbtCompound> {
        let items: [ItemStack; Self::SLOT_COUNT] = std::array::from_fn(|i| {
            self.items[i]
                .lock()
                .map_or_else(|_| ItemStack::EMPTY.clone(), |g| g.clone())
        });
        Some(build_campfire_actor(self.position, &items))
    }

    fn is_ticking(&self) -> bool {
        true
    }

    fn tick(&self, world: &Arc<World>) {
        let block = world.get_block(&self.position);
        if block != &Block::CAMPFIRE && block != &Block::SOUL_CAMPFIRE {
            return;
        }

        let state_id = world.get_block_state(&self.position).id;
        let properties = CampfireLikeProperties::from_state_id(state_id);

        if !properties.lit {
            if self.cool_down() {
                self.mark_chunk_dirty(world);
            }
            return;
        }

        let server = world.server.upgrade();
        let mut changed = false;
        let mut completed = false;

        for slot in 0..Self::SLOT_COUNT {
            let stack = self.items[slot]
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            if stack.is_empty() {
                continue;
            }

            let mut total = *self.cooking_total_times[slot]
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if total <= 0
                && let Some(recipe) = Self::resolve_recipe(server.as_ref(), &stack)
            {
                total = recipe.cooking_time;
                if let Some(server) = &server {
                    let event = CampfireStartEvent::new(
                        self.position,
                        world.clone(),
                        stack.clone(),
                        slot as u8,
                        total,
                    );
                    let event = server.plugin_manager.fire_blocking(server, event);
                    if event.cancelled {
                        continue;
                    }
                    total = event.cooking_time;
                }
                *self.cooking_total_times[slot]
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = total;
            }

            let finished = {
                let mut progress = self.cooking_times[slot]
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                *progress = progress.saturating_add(1);
                changed = true;
                *progress >= total
            };

            if !finished {
                continue;
            }

            // CampfireBlockEntity.cookTick returns the input if the recipe disappeared.
            let mut result = Self::resolve_recipe(server.as_ref(), &stack)
                .map_or_else(|| stack.clone(), |recipe| recipe.result);
            if let Some(server) = &server {
                let event = BlockCookEvent::new(self.position, world.clone(), stack, result);
                let event = server.plugin_manager.fire_blocking(server, event);
                if event.cancelled {
                    continue;
                }
                result = event.result;
            }
            Self::spawn_cooked_item(world, self.position, result);

            *self.items[slot]
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = ItemStack::EMPTY.clone();
            *self.cooking_times[slot]
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = 0;
            *self.cooking_total_times[slot]
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = 0;
            world.block_change_event(None, &self.position, state_id.to_state());
            completed = true;
        }

        if completed {
            if let Some(block_entity) = world.get_block_entity(&self.position) {
                world.update_block_entity(&block_entity);
            }
        } else if changed {
            self.mark_chunk_dirty(world);
        }
    }

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        let mut nbt = NbtCompound::new();
        self.write_cooking_nbt(&mut nbt);
        Some(nbt)
    }

    fn apply_item_components(&self, stack: &ItemStack) {
        if let Some(container) =
            stack.get_data_component::<pumpkin_data::data_component_impl::ContainerImpl>()
        {
            for (slot, item) in &container.items {
                if let Some(cell) = self.items.get(*slot as usize) {
                    *cell
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) = item.clone();
                }
            }
        }
    }

    fn collect_pick_item_components(&self, stack: &mut ItemStack) {
        let items: [ItemStack; Self::SLOT_COUNT] = std::array::from_fn(|i| {
            self.items[i]
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        });
        super::collect_container_items_from_slice(&items, stack);
    }

    fn on_block_replaced(self: Arc<Self>, world: &Arc<World>, _position: &BlockPos) {
        for item in &self.items {
            let stack = std::mem::replace(
                &mut *item
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
                ItemStack::EMPTY.clone(),
            );
            if !stack.is_empty() {
                world.scatter_stack(
                    f64::from(self.position.0.x),
                    f64::from(self.position.0.y),
                    f64::from(self.position.0.z),
                    stack,
                );
            }
        }
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

impl CampfireBlockEntity {
    pub const ID: &'static str = "minecraft:campfire";
    pub const SLOT_COUNT: usize = 4;

    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            items: std::array::from_fn(|_| Arc::new(Mutex::new(ItemStack::EMPTY.clone()))),
            cooking_times: std::array::from_fn(|_| Mutex::new(0)),
            cooking_total_times: std::array::from_fn(|_| Mutex::new(0)),
        }
    }

    fn resolve_recipe(
        server: Option<&Arc<crate::server::Server>>,
        stack: &ItemStack,
    ) -> Option<ResolvedCookingRecipe> {
        server.map_or_else(
            || {
                get_cooking_recipe_with_ingredient(stack.item, CookingRecipeKind::CampfireCooking)
                    .and_then(ResolvedCookingRecipe::from_vanilla)
            },
            |server| {
                server
                    .recipe_manager
                    .find_cooking_recipe_for_stack(stack, &CookingRecipeKind::CampfireCooking)
            },
        )
    }

    fn write_cooking_nbt(&self, nbt: &mut NbtCompound) {
        let mut items = Vec::new();
        for (slot, item) in self.items.iter().enumerate() {
            let stack = item
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(mut item_nbt) = stack.to_nbt() {
                item_nbt.put_byte("Slot", slot as i8);
                items.push(NbtTag::Compound(item_nbt));
            }
        }
        nbt.put_list("Items", items);

        let cooking_times = self
            .cooking_times
            .iter()
            .map(|time| {
                *time
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
            })
            .collect();
        nbt.put("CookingTimes", NbtTag::IntArray(cooking_times));

        let cooking_total_times = self
            .cooking_total_times
            .iter()
            .map(|time| {
                *time
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
            })
            .collect();
        nbt.put("CookingTotalTimes", NbtTag::IntArray(cooking_total_times));
    }

    fn cool_down(&self) -> bool {
        let mut changed = false;
        for progress in &self.cooking_times {
            let mut progress = progress
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let cooled = (*progress - 2).max(0);
            if cooled != *progress {
                *progress = cooled;
                changed = true;
            }
        }
        changed
    }

    fn mark_chunk_dirty(&self, world: &Arc<World>) {
        let chunk_position = self.position.chunk_position();
        let _ = world.level.read_chunk_sync(&chunk_position, |chunk| {
            chunk.mark_dirty(true);
        });
    }

    fn spawn_cooked_item(world: &Arc<World>, position: BlockPos, stack: ItemStack) {
        let spawn_position = Vector3::new(
            f64::from(position.0.x) + 0.5 + rng().random_range(-0.35..0.35),
            f64::from(position.0.y) + 1.01,
            f64::from(position.0.z) + 0.5 + rng().random_range(-0.35..0.35),
        );
        let entity = Entity::new(world.clone(), spawn_position, &EntityType::ITEM);
        world.spawn_entity(Arc::new(ItemEntity::new(entity, stack)));
    }
}

/// Builds the Bedrock block-actor NBT for campfires.
#[must_use]
pub fn build_campfire_actor(position: BlockPos, items: &[ItemStack; 4]) -> NbtCompound {
    let mut builder = super::bedrock::BedrockBlockActorBuilder::new("Campfire", position);
    for (i, item) in items.iter().enumerate() {
        if !item.is_empty() {
            let mut item_comp = NbtCompound::new();
            item_comp.put_string(
                "Name",
                super::bedrock::bedrock_item_name(item.item.registry_key),
            );
            item_comp.put_byte("Count", item.item_count as i8);
            item_comp.put_short("Damage", 0);
            item_comp.put_byte("Slot", i as i8);
            let key = match i {
                0 => "Item1",
                1 => "Item2",
                2 => "Item3",
                _ => "Item4",
            };
            builder = builder.put_compound(key, item_comp);
        }
    }
    builder.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_data::item::Item;

    #[test]
    fn campfire_actor_builder() {
        let pos = BlockPos::new(5, 65, 5);
        let beef = ItemStack::new(1, &Item::BEEF);
        let pork = ItemStack::new(1, &Item::PORKCHOP);
        let items = [
            beef,
            ItemStack::EMPTY.clone(),
            pork,
            ItemStack::EMPTY.clone(),
        ];
        let nbt = build_campfire_actor(pos, &items);

        assert_eq!(nbt.get_string("id"), Some("Campfire"));
        let item1 = nbt.get_compound("Item1").expect("Item1 missing");
        assert_eq!(item1.get_string("Name"), Some("minecraft:beef"));
        assert_eq!(item1.get_byte("Count"), Some(1));
        assert_eq!(item1.get_byte("Slot"), Some(0));

        assert!(nbt.get_compound("Item2").is_none());

        let item3 = nbt.get_compound("Item3").expect("Item3 missing");
        assert_eq!(item3.get_string("Name"), Some("minecraft:porkchop"));
        assert_eq!(item3.get_byte("Count"), Some(1));
        assert_eq!(item3.get_byte("Slot"), Some(2));
    }
}
