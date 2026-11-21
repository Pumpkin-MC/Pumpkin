use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use pumpkin_core::{
    block::entities::{
        BlockEntity, ContainerMetadata, DynamicBlockEntityRegistration,
        apply_container_items_to_slice,
    },
    entity::{EntityBase, mob::piglin_ai::PiglinAi, player::Player},
    world::World,
};
use pumpkin_data::{Block, screen::WindowType};
use pumpkin_hybrid_compat::{Result, worldgen::filament::DecorationContainer};
use pumpkin_inventory::{
    Inventory,
    generic_container_screen_handler::{GenericContainerScreenHandler, create_hopper},
    inventory::{SimpleInventory, sync_read_items_from_nbt, sync_write_items_to_nbt},
    player::player_inventory::PlayerInventory,
    screen_handler::{InventoryPlayer, ScreenHandlerFactory, SharedScreenHandler},
};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::{GameMode, math::position::BlockPos, text::TextComponent};

static CONTAINERS: OnceLock<HashMap<&'static str, DecorationContainer>> = OnceLock::new();

pub(super) fn register(
    containers: Vec<(&'static Block, DecorationContainer)>,
    entities: &mut Vec<DynamicBlockEntityRegistration>,
) -> Result<()> {
    if containers.is_empty() {
        return Ok(());
    }
    let mut definitions = HashMap::new();
    for (block, container) in containers {
        if definitions.insert(block.name, container).is_some() {
            return Err(format!("contenedor de decoración {} duplicado", block.name).into());
        }
        entities.push(DynamicBlockEntityRegistration {
            block,
            id: block.name,
            create: |nbt, position| Arc::new(FilamentContainer::from_nbt(nbt, position)),
        });
    }
    CONTAINERS
        .set(definitions)
        .map_err(|_| "contenedores de Filament ya registrados")?;
    Ok(())
}

pub(super) fn use_at(
    player: &Player,
    position: BlockPos,
    inventory_position: BlockPos,
    expected: &'static Block,
    allow_adventure_mode: bool,
) -> bool {
    let world = player.world();
    if player.get_entity().is_sneaking()
        || (player.gamemode.load() == GameMode::Adventure && !allow_adventure_mode)
        || world.get_block(&position).id != expected.id
        || !player.can_interact_with_block_at(&position, 1.0)
        || world.is_in_spawn_protection(player, &position)
    {
        return false;
    }
    world
        .get_block_entity(&inventory_position)
        .is_some_and(|entity| entity.on_use(player))
}

struct FilamentContainer {
    id: &'static str,
    definition: &'static DecorationContainer,
    position: BlockPos,
    inventory: Arc<SimpleInventory>,
    metadata: ContainerMetadata,
}

impl BlockEntity for FilamentContainer {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn from_nbt(nbt: &NbtCompound, position: BlockPos) -> Self {
        // The dynamic block entity registry selects this factory by the same ID.
        let id = nbt.get_string("id").expect("decoration container ID");
        let (&id, definition) = CONTAINERS
            .get()
            .and_then(|entries| entries.get_key_value(id))
            .expect("registered decoration container");
        let inventory = SimpleInventory::new(usize::from(definition.size));
        if let Some(data) = nbt.get_compound("Container") {
            sync_read_items_from_nbt(
                data,
                inventory
                    .stacks
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .as_mut_slice(),
            );
        }
        Self {
            id,
            definition,
            position,
            inventory: Arc::new(inventory),
            metadata: ContainerMetadata::from_nbt(nbt),
        }
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        self.metadata.write_nbt(nbt);
        let mut data = NbtCompound::new();
        let items = self
            .inventory
            .stacks
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        sync_write_items_to_nbt(&items, &mut data);
        nbt.put_compound("Container", data);
    }

    fn resource_location(&self) -> &'static str {
        self.id
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn get_inventory(self: Arc<Self>) -> Option<Arc<dyn Inventory>> {
        Some(self.inventory.clone())
    }

    fn on_use(self: Arc<Self>, player: &Player) -> bool {
        let opened = player
            .open_handled_screen(self.as_ref(), Some(self.position))
            .is_some();
        if self.definition.anger_piglins {
            PiglinAi::anger_nearby_piglins(player);
        }
        opened && self.definition.consume_interaction
    }

    fn apply_item_components(&self, stack: &pumpkin_data::item_stack::ItemStack) {
        self.metadata.apply_item_components(stack);
        let mut items = self
            .inventory
            .stacks
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        apply_container_items_to_slice(stack, items.as_mut_slice());
    }

    fn on_block_replaced(self: Arc<Self>, world: &Arc<World>, position: &BlockPos) {
        world.close_container_screens_at(position);
        let inventory: Arc<dyn Inventory> = self.inventory.clone();
        world.scatter_inventory(position, &inventory);
    }
}

impl ScreenHandlerFactory for FilamentContainer {
    fn create_screen_handler(
        &self,
        sync_id: u8,
        player_inventory: &Arc<PlayerInventory>,
        player: &dyn InventoryPlayer,
    ) -> Option<SharedScreenHandler> {
        let grid = match self.definition.size {
            5 => {
                return Some(Arc::new(Mutex::new(create_hopper(
                    sync_id,
                    player_inventory,
                    self.inventory.clone(),
                    player,
                ))));
            }
            9 => WindowType::Generic9x1,
            18 => WindowType::Generic9x2,
            27 => WindowType::Generic9x3,
            36 => WindowType::Generic9x4,
            45 => WindowType::Generic9x5,
            54 => WindowType::Generic9x6,
            _ => return None,
        };
        let handler = GenericContainerScreenHandler::new(
            grid,
            sync_id,
            player_inventory,
            self.inventory.clone(),
            self.definition.size / 9,
            9,
            player.is_spectator(),
        );
        Some(Arc::new(Mutex::new(handler)))
    }

    fn get_display_name(&self) -> TextComponent {
        let name = if self.definition.show_custom_name {
            self.metadata.get_custom_name()
        } else {
            None
        }
        .unwrap_or_else(|| TextComponent::text(self.definition.name.clone()));
        if self.definition.title_prefix.is_empty() {
            name
        } else {
            TextComponent::text(self.definition.title_prefix.clone()).add_child(name)
        }
    }
}
