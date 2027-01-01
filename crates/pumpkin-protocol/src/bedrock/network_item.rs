use std::io::{Error, ErrorKind, Read, Write};
use std::num::NonZero;

use pumpkin_data::data_component_impl::{
    CustomNameImpl, EnchantmentsImpl, LoreImpl, PotionContentsImpl, StoredEnchantmentsImpl,
};
use pumpkin_data::item::{BedrockItem, JavaToBedrockItemMapping};
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::potion::Potion;
use pumpkin_nbt::{Nbt, compound::NbtCompound, deserializer::NbtReadHelperBedrockLe, tag::NbtTag};

fn bedrock_potion_aux(stack: &ItemStack, default_aux: u32) -> u32 {
    let Some(contents) = stack.get_data_component::<PotionContentsImpl>() else {
        return default_aux;
    };
    let Some(id) = contents.potion_id else {
        return default_aux;
    };
    let Ok(id_u8) = u8::try_from(id) else {
        return default_aux;
    };
    let Some(potion) = Potion::from_id(id_u8) else {
        return default_aux;
    };
    let key = potion
        .name
        .strip_prefix("minecraft:")
        .unwrap_or(potion.name);
    let aux = match key {
        "water" => 0,
        "mundane" => 1,
        "long_mundane" => 2,
        "thick" => 3,
        "awkward" => 4,
        "night_vision" => 5,
        "long_night_vision" => 6,
        "invisibility" => 7,
        "long_invisibility" => 8,
        "leaping" => 9,
        "long_leaping" => 10,
        "strong_leaping" => 11,
        "fire_resistance" => 12,
        "long_fire_resistance" => 13,
        "swiftness" => 14,
        "long_swiftness" => 15,
        "strong_swiftness" => 16,
        "slowness" => 17,
        "long_slowness" => 18,
        "water_breathing" => 19,
        "long_water_breathing" => 20,
        "healing" => 21,
        "strong_healing" => 22,
        "harming" => 23,
        "strong_harming" => 24,
        "poison" => 25,
        "long_poison" => 26,
        "strong_poison" => 27,
        "regeneration" => 28,
        "long_regeneration" => 29,
        "strong_regeneration" => 30,
        "strength" => 31,
        "long_strength" => 32,
        "strong_strength" => 33,
        "weakness" => 34,
        "long_weakness" => 35,
        "wither" => 36,
        "turtle_master" => 37,
        "long_turtle_master" => 38,
        "strong_turtle_master" => 39,
        "slow_falling" => 40,
        "long_slow_falling" => 41,
        "strong_slowness" => 42,
        "wind_charged" => 43,
        "weaving" => 44,
        "oozing" => 45,
        "infested" => 46,
        _ => return default_aux,
    };
    if stack.get_item().registry_key == "tipped_arrow" {
        aux + 1
    } else {
        aux
    }
}

#[must_use]
pub fn bedrock_enchantment_id(name: &str) -> Option<i16> {
    let key = name.strip_prefix("minecraft:").unwrap_or(name);
    match key.as_bytes() {
        b"protection" => Some(0),
        b"fire_protection" => Some(1),
        b"feather_falling" => Some(2),
        b"blast_protection" => Some(3),
        b"projectile_protection" => Some(4),
        b"thorns" => Some(5),
        b"respiration" => Some(6),
        b"depth_strider" => Some(7),
        b"aqua_affinity" => Some(8),
        b"sharpness" => Some(9),
        b"smite" => Some(10),
        b"bane_of_arthropods" => Some(11),
        b"knockback" => Some(12),
        b"fire_aspect" => Some(13),
        b"looting" => Some(14),
        b"efficiency" => Some(15),
        b"silk_touch" => Some(16),
        b"unbreaking" => Some(17),
        b"fortune" => Some(18),
        b"power" => Some(19),
        b"punch" => Some(20),
        b"flame" => Some(21),
        b"infinity" => Some(22),
        b"luck_of_the_sea" => Some(23),
        b"lure" => Some(24),
        b"frost_walker" => Some(25),
        b"mending" => Some(26),
        b"binding_curse" => Some(27),
        b"vanishing_curse" => Some(28),
        b"impaling" => Some(29),
        b"riptide" => Some(30),
        b"loyalty" => Some(31),
        b"channeling" => Some(32),
        b"multishot" => Some(33),
        b"piercing" => Some(34),
        b"quick_charge" => Some(35),
        b"soul_speed" => Some(36),
        b"swift_sneak" => Some(37),
        b"wind_burst" => Some(38),
        b"density" => Some(39),
        b"breach" => Some(40),
        _ => None,
    }
}

/// Converts supported Java item data components (`CustomName`, `Lore`, `Enchantments`)
/// into Bedrock item NBT format.
#[must_use]
pub fn item_stack_to_bedrock_nbt(stack: &ItemStack) -> Nbt {
    let mut root = NbtCompound::new();
    let mut has_data = false;

    let mut display = NbtCompound::new();
    let has_name = stack
        .get_data_component::<CustomNameImpl>()
        .is_some_and(|custom_name| {
            display.put_string(
                "Name",
                custom_name
                    .name
                    .0
                    .to_bedrock_legacy(pumpkin_util::translation::Locale::EnUs),
            );
            true
        });
    let has_lore = stack.get_data_component::<LoreImpl>().is_some_and(|lore| {
        if lore.lines.is_empty() {
            return false;
        }
        let tags: Vec<NbtTag> = lore
            .lines
            .iter()
            .map(|line| {
                NbtTag::String(
                    line.0
                        .to_bedrock_legacy(pumpkin_util::translation::Locale::EnUs)
                        .into(),
                )
            })
            .collect();
        display.put_list("Lore", tags);
        true
    });
    if has_name || has_lore {
        root.put_compound("display", display);
        has_data = true;
    }

    let mut ench_list = Vec::new();
    if let Some(enchants) = stack.get_data_component::<EnchantmentsImpl>() {
        for (enc, level) in enchants.enchantment.iter() {
            if let Some(id) = bedrock_enchantment_id(enc.name) {
                let mut entry = NbtCompound::new();
                entry.put_short("id", id);
                entry.put_short(
                    "lvl",
                    (*level).clamp(i16::MIN as i32, i16::MAX as i32) as i16,
                );
                ench_list.push(NbtTag::Compound(entry));
            }
        }
    }
    if let Some(stored) = stack.get_data_component::<StoredEnchantmentsImpl>() {
        for (enc, level) in stored.enchantment.iter() {
            if let Some(id) = bedrock_enchantment_id(enc.name) {
                let mut entry = NbtCompound::new();
                entry.put_short("id", id);
                entry.put_short(
                    "lvl",
                    (*level).clamp(i16::MIN as i32, i16::MAX as i32) as i16,
                );
                ench_list.push(NbtTag::Compound(entry));
            }
        }
    }
    if !ench_list.is_empty() {
        root.put_list("ench", ench_list);
        has_data = true;
    }

    if has_data {
        Nbt::new(String::new(), root)
    } else {
        Nbt::default()
    }
}

use crate::{
    codec::{var_int::VarInt, var_uint::VarUInt},
    serial::{PacketRead, PacketWrite},
};

/// Describes a network item stack transmitted over the wire in Bedrock packets.
///
/// Contains the item runtime ID, count, aux/metadata value, block runtime state,
/// and variable user data including NBT, can-place, and can-destroy block filters.
#[derive(Default, Clone, Debug)]
pub struct NetworkItemDescriptor {
    /// Runtime item identifier.
    pub id: VarInt,
    /// Stack item count.
    pub stack_size: u16,
    /// Auxiliary metadata or damage value.
    pub aux_value: VarUInt,
    /// Block runtime ID associated with the item (for block items).
    pub block_runtime_id: VarInt,

    // remainder is expansion of `User Data Buffer` (ItemInstanceUserData)
    /// NBT component data (display name, enchantments, etc.).
    pub nbt_data: Nbt,
    /// Block identifiers this item can be placed against in Adventure mode.
    pub place_on_blocks: Vec<String>,
    /// Block identifiers this tool can destroy in Adventure mode.
    pub destroy_blocks: Vec<String>,

    /// Shield blocking tick counter used for shield cooldown sync.
    pub shield_blocking_tick: i64,
}

impl PacketWrite for NetworkItemDescriptor {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        (self.id.0 as i16).write(writer)?;
        self.write_stack_data(writer, None)
    }
}

impl PacketRead for NetworkItemDescriptor {
    fn read<R: Read>(buf: &mut R) -> Result<Self, Error> {
        let id = VarInt(i32::from(i16::read(buf)?));
        let stack_size = u16::read(buf)?;
        let aux_value = VarUInt::read(buf)?;

        let has_net_id = bool::read(buf)?;
        if has_net_id {
            let _net_id = VarInt::read(buf)?;
        }

        let block_runtime_id = VarInt(VarUInt::read(buf)?.0 as i32);

        let user_data_len = VarUInt::read(buf)?.0 as usize;
        if user_data_len > 1_048_576 {
            return Err(Error::new(
                ErrorKind::InvalidData,
                "user_data_len exceeds 1MB limit",
            ));
        }
        let mut user_data = vec![0u8; user_data_len];
        buf.read_exact(&mut user_data)?;

        let (nbt_data, place_on_blocks, destroy_blocks, shield_blocking_tick) =
            read_user_data(user_data, id.0 == i32::from(BedrockItem::SHIELD.id))?;

        Ok(Self {
            id,
            stack_size,
            aux_value,
            block_runtime_id,
            nbt_data,
            place_on_blocks,
            destroy_blocks,
            shield_blocking_tick,
        })
    }
}

impl NetworkItemDescriptor {
    fn write_stack_data<W: Write>(
        &self,
        writer: &mut W,
        net_id: Option<VarInt>,
    ) -> Result<(), Error> {
        self.stack_size.write(writer)?;
        self.aux_value.write(writer)?;
        net_id.is_some().write(writer)?;
        if let Some(net_id) = net_id {
            net_id.write(writer)?;
        }
        VarUInt(self.block_runtime_id.0 as u32).write(writer)?;
        self.write_user_data(writer)?;
        Ok(())
    }

    /// Writes the 1.26.40 `NetworkItemInstanceDescriptor` used by creative and
    /// crafting packets. Regular item fields use the stack descriptor instead.
    pub fn write_item_instance<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        self.id.write(writer)?;
        self.stack_size.write(writer)?;
        self.aux_value.write(writer)?;
        self.block_runtime_id.write(writer)?;
        self.write_user_data(writer)
    }

    fn write_user_data<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        if self.id.0 == 0 {
            return VarUInt(0).write(writer);
        }

        let mut buf = Vec::new();
        if self.nbt_data.is_empty() {
            (0i16).write(&mut buf)?;
        } else {
            (-1i16).write(&mut buf)?;
            (1i8).write(&mut buf)?;
            let nbt = self
                .nbt_data
                .clone()
                .try_write_bedrock_le()
                .map_err(Error::other)?;
            buf.write_all(&nbt)?;
        }
        write_user_data_strings(&mut buf, &self.place_on_blocks)?;
        write_user_data_strings(&mut buf, &self.destroy_blocks)?;
        if self.id.0 == i32::from(BedrockItem::SHIELD.id) {
            self.shield_blocking_tick.write(&mut buf)?;
        }
        VarUInt(buf.len() as u32).write(writer)?;
        writer.write_all(&buf)
    }
}

impl From<&ItemStack> for NetworkItemDescriptor {
    fn from(stack: &ItemStack) -> Self {
        if stack.is_empty() {
            Self::default()
        } else {
            JavaToBedrockItemMapping::from_java_item_id(stack.get_item().id).map_or(
                Self::default(),
                |mapping| Self {
                    id: VarInt::from(mapping.bedrock_item.id),
                    stack_size: stack.item_count as u16,
                    aux_value: VarUInt(bedrock_potion_aux(stack, mapping.bedrock_data)),
                    block_runtime_id: VarInt::from(mapping.bedrock_block_state),
                    nbt_data: item_stack_to_bedrock_nbt(stack),
                    place_on_blocks: Vec::default(),
                    destroy_blocks: Vec::default(),
                    shield_blocking_tick: 0,
                },
            )
        }
    }
}

/// Wrapped network item stack including its network ID for slot tracking.
#[derive(Default, Clone, Debug)]
pub struct ItemStackWrapper {
    /// Item runtime ID.
    pub id: i16,
    /// Stack count.
    pub stack_size: u16,
    /// Auxiliary metadata or damage value.
    pub aux_value: VarUInt,
    /// Runtime block state identifier.
    pub block_runtime_id: VarInt,
    /// Item NBT data.
    pub nbt_data: Nbt,
    /// Allowed block placement filter.
    pub place_on_blocks: Vec<String>,
    /// Allowed block destruction filter.
    pub destroy_blocks: Vec<String>,
    /// Shield blocking tick counter.
    pub shield_blocking_tick: i64,
    /// Server-assigned unique network stack ID, if present.
    pub net_id: Option<NonZero<i32>>,
}

impl PacketWrite for ItemStackWrapper {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        self.id.write(writer)?;
        self.stack_size.write(writer)?;
        self.aux_value.write(writer)?;
        self.net_id.is_some().write(writer)?;
        if let Some(id) = self.net_id {
            VarInt(id.get()).write(writer)?;
        }
        VarUInt(self.block_runtime_id.0 as u32).write(writer)?;

        let descriptor = NetworkItemDescriptor {
            id: VarInt(i32::from(self.id)),
            stack_size: self.stack_size,
            aux_value: self.aux_value,
            block_runtime_id: self.block_runtime_id,
            nbt_data: self.nbt_data.clone(),
            place_on_blocks: self.place_on_blocks.clone(),
            destroy_blocks: self.destroy_blocks.clone(),
            shield_blocking_tick: self.shield_blocking_tick,
        };
        descriptor.write_user_data(writer)
    }
}

impl PacketRead for ItemStackWrapper {
    fn read<R: Read>(buf: &mut R) -> Result<Self, Error> {
        let id = i16::read(buf)?;
        let stack_size = u16::read(buf)?;
        let aux_value = VarUInt::read(buf)?;

        let has_net_id = bool::read(buf)?;
        let net_id = if has_net_id {
            let stack_id = VarInt::read(buf)?;
            NonZero::new(stack_id.0)
        } else {
            None
        };

        let block_runtime_id = VarInt(VarUInt::read(buf)?.0 as i32);

        let user_data_len = VarUInt::read(buf)?.0 as usize;
        if user_data_len > 1_048_576 {
            return Err(Error::new(
                ErrorKind::InvalidData,
                "user_data_len exceeds 1MB limit",
            ));
        }
        let mut user_data = vec![0u8; user_data_len];
        buf.read_exact(&mut user_data)?;

        let (nbt_data, place_on_blocks, destroy_blocks, shield_blocking_tick) =
            read_user_data(user_data, id == BedrockItem::SHIELD.id)?;

        Ok(Self {
            id,
            stack_size,
            aux_value,
            block_runtime_id,
            nbt_data,
            place_on_blocks,
            destroy_blocks,
            shield_blocking_tick,
            net_id,
        })
    }
}

impl From<&ItemStack> for ItemStackWrapper {
    fn from(stack: &ItemStack) -> Self {
        if stack.is_empty() {
            Self::default()
        } else {
            JavaToBedrockItemMapping::from_java_item_id(stack.get_item().id).map_or(
                Self::default(),
                |mapping| Self {
                    id: mapping.bedrock_item.id,
                    stack_size: stack.item_count as u16,
                    aux_value: VarUInt(bedrock_potion_aux(stack, mapping.bedrock_data)),
                    block_runtime_id: VarInt::from(mapping.bedrock_block_state),
                    nbt_data: item_stack_to_bedrock_nbt(stack),
                    place_on_blocks: Vec::default(),
                    destroy_blocks: Vec::default(),
                    shield_blocking_tick: 0,
                    net_id: Some(stack.uid),
                },
            )
        }
    }
}

/// Compact network item stack descriptor with unparsed raw extra data bytes.
#[derive(Default, Clone, Debug)]
pub struct NetworkItemStackDescriptor {
    /// Item runtime ID.
    pub id: i16,
    /// Stack count.
    pub stack_size: u16,
    /// Auxiliary metadata or damage value.
    pub aux_value: VarUInt,
    /// Runtime block state identifier.
    pub block_runtime_id: VarUInt,
    /// Serialized user data buffer (NBT, filters).
    pub extra_data: Vec<u8>,
    /// Unique network stack ID.
    pub net_id: Option<NonZero<i32>>,
}

impl PacketWrite for NetworkItemStackDescriptor {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        self.id.write(writer)?;

        self.stack_size.write(writer)?;
        self.aux_value.write(writer)?;

        self.net_id.is_some().write(writer)?;
        if let Some(id) = self.net_id {
            VarInt(id.get()).write(writer)?;
        }

        self.block_runtime_id.write(writer)?;

        VarUInt(self.extra_data.len() as u32).write(writer)?;
        writer.write_all(&self.extra_data)?;

        Ok(())
    }
}

impl PacketRead for NetworkItemStackDescriptor {
    fn read<R: Read>(buf: &mut R) -> Result<Self, Error> {
        let id = i16::read(buf)?;

        let stack_size = u16::read(buf)?;
        let aux_value = VarUInt::read(buf)?;

        let has_net_id = bool::read(buf)?;
        let net_id = if has_net_id {
            let stack_id = VarInt::read(buf)?;
            NonZero::new(stack_id.0)
        } else {
            None
        };

        let block_runtime_id = VarUInt::read(buf)?;

        let extra_data_len = VarUInt::read(buf)?.0 as usize;
        if extra_data_len > 1_048_576 {
            return Err(Error::new(
                ErrorKind::InvalidData,
                "extra_data_len exceeds 1MB limit",
            ));
        }
        let mut extra_data = vec![0u8; extra_data_len];
        buf.read_exact(&mut extra_data)?;

        Ok(Self {
            id,
            stack_size,
            aux_value,
            block_runtime_id,
            extra_data,
            net_id,
        })
    }
}

impl From<&ItemStack> for NetworkItemStackDescriptor {
    fn from(stack: &ItemStack) -> Self {
        if stack.is_empty() {
            Self::default()
        } else {
            JavaToBedrockItemMapping::from_java_item_id(stack.get_item().id).map_or(
                Self::default(),
                |mapping| {
                    let nbt = item_stack_to_bedrock_nbt(stack);
                    let encoded_nbt = if nbt.is_empty() {
                        None
                    } else {
                        // Drop the metadata rather than send a truncated document.
                        nbt.try_write_bedrock_le().ok()
                    };
                    let extra_data = encoded_nbt.map_or_else(
                        // Empty NBT followed by empty can-place and can-destroy lists.
                        || vec![0; 10],
                        |nbt| {
                            let mut buf = Vec::new();
                            let _ = (-1i16).write(&mut buf);
                            let _ = (1i8).write(&mut buf);
                            buf.extend_from_slice(&nbt);
                            let _ = (0i32).write(&mut buf);
                            let _ = (0i32).write(&mut buf);
                            buf
                        },
                    );

                    Self {
                        id: mapping.bedrock_item.id,
                        stack_size: stack.item_count as u16,
                        aux_value: VarUInt(bedrock_potion_aux(stack, mapping.bedrock_data)),
                        block_runtime_id: VarUInt(mapping.bedrock_block_state as u32),
                        extra_data,
                        net_id: Some(stack.uid),
                    }
                },
            )
        }
    }
}

/// Container identifier paired with an optional dynamic session ID for complex inventories.
#[derive(PacketWrite, PacketRead, Clone, Debug, PartialEq, Eq)]
pub struct FullContainerName {
    /// Specific container slot category.
    pub container_name: ContainerName,
    /// Dynamic ID assigned to temporary containers (e.g. trading or crafting).
    pub dynamic_id: Option<u32>,
}

/// Identifies the container or inventory screen segment referenced by an item stack request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ContainerName {
    AnvilInput,
    AnvilMaterial,
    AnvilResultPreview,
    SmithingTableInput,
    SmithingTableMaterial,
    SmithingTableResultPreview,
    Armor,
    LevelEntity,
    BeaconPayment,
    BrewingStandInput,
    BrewingStandResult,
    BrewingStandFuel,
    CombinedHotBarAndInventory,
    CraftingInput,
    CraftingOutputPreview,
    RecipeConstruction,
    RecipeNature,
    RecipeItems,
    RecipeSearch,
    RecipeSearchBar,
    RecipeEquipment,
    RecipeBook,
    EnchantingInput,
    EnchantingMaterial,
    FurnaceFuel,
    FurnaceIngredient,
    FurnaceResult,
    HorseEquip,
    HotBar,
    Inventory,
    ShulkerBox,
    TradeIngredient1,
    TradeIngredient2,
    TradeResultPreview,
    Offhand,
    CompoundCreatorInput,
    CompoundCreatorOutputPreview,
    ElementConstructorOutputPreview,
    MaterialReducerInput,
    MaterialReducerOutput,
    LabTableInput,
    LoomInput,
    LoomDye,
    LoomMaterial,
    LoomResultPreview,
    BlastFurnaceIngredient,
    SmokerIngredient,
    Trade2Ingredient1,
    Trade2Ingredient2,
    Trade2ResultPreview,
    GrindstoneInput,
    GrindstoneAdditional,
    GrindstoneResultPreview,
    StonecutterInput,
    StonecutterResultPreview,
    CartographyInput,
    CartographyAdditional,
    CartographyResultPreview,
    Barrel,
    Cursor,
    CreatedOutput,
    SmithingTableTemplate,
    CrafterLevelEntity,
    Dynamic,
    RecipeFood,
    RecipeBlocks,
    RecipeFurnaceItems,
    DiscPressBlock,
    DiscPressDye,
    DiscPressDisc,
    DiscPressResultPreview,
    VirtualContainer,
}

impl TryFrom<u8> for ContainerName {
    type Error = Error;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::AnvilInput),
            1 => Ok(Self::AnvilMaterial),
            2 => Ok(Self::AnvilResultPreview),
            3 => Ok(Self::SmithingTableInput),
            4 => Ok(Self::SmithingTableMaterial),
            5 => Ok(Self::SmithingTableResultPreview),
            6 => Ok(Self::Armor),
            7 => Ok(Self::LevelEntity),
            8 => Ok(Self::BeaconPayment),
            9 => Ok(Self::BrewingStandInput),
            10 => Ok(Self::BrewingStandResult),
            11 => Ok(Self::BrewingStandFuel),
            12 => Ok(Self::CombinedHotBarAndInventory),
            13 => Ok(Self::CraftingInput),
            14 => Ok(Self::CraftingOutputPreview),
            15 => Ok(Self::RecipeConstruction),
            16 => Ok(Self::RecipeNature),
            17 => Ok(Self::RecipeItems),
            18 => Ok(Self::RecipeSearch),
            19 => Ok(Self::RecipeSearchBar),
            20 => Ok(Self::RecipeEquipment),
            21 => Ok(Self::RecipeBook),
            22 => Ok(Self::EnchantingInput),
            23 => Ok(Self::EnchantingMaterial),
            24 => Ok(Self::FurnaceFuel),
            25 => Ok(Self::FurnaceIngredient),
            26 => Ok(Self::FurnaceResult),
            27 => Ok(Self::HorseEquip),
            28 => Ok(Self::HotBar),
            29 => Ok(Self::Inventory),
            30 => Ok(Self::ShulkerBox),
            31 => Ok(Self::TradeIngredient1),
            32 => Ok(Self::TradeIngredient2),
            33 => Ok(Self::TradeResultPreview),
            34 => Ok(Self::Offhand),
            35 => Ok(Self::CompoundCreatorInput),
            36 => Ok(Self::CompoundCreatorOutputPreview),
            37 => Ok(Self::ElementConstructorOutputPreview),
            38 => Ok(Self::MaterialReducerInput),
            39 => Ok(Self::MaterialReducerOutput),
            40 => Ok(Self::LabTableInput),
            41 => Ok(Self::LoomInput),
            42 => Ok(Self::LoomDye),
            43 => Ok(Self::LoomMaterial),
            44 => Ok(Self::LoomResultPreview),
            45 => Ok(Self::BlastFurnaceIngredient),
            46 => Ok(Self::SmokerIngredient),
            47 => Ok(Self::Trade2Ingredient1),
            48 => Ok(Self::Trade2Ingredient2),
            49 => Ok(Self::Trade2ResultPreview),
            50 => Ok(Self::GrindstoneInput),
            51 => Ok(Self::GrindstoneAdditional),
            52 => Ok(Self::GrindstoneResultPreview),
            53 => Ok(Self::StonecutterInput),
            54 => Ok(Self::StonecutterResultPreview),
            55 => Ok(Self::CartographyInput),
            56 => Ok(Self::CartographyAdditional),
            57 => Ok(Self::CartographyResultPreview),
            58 => Ok(Self::Barrel),
            59 => Ok(Self::Cursor),
            60 => Ok(Self::CreatedOutput),
            61 => Ok(Self::SmithingTableTemplate),
            62 => Ok(Self::CrafterLevelEntity),
            63 => Ok(Self::Dynamic),
            64 => Ok(Self::RecipeFood),
            65 => Ok(Self::RecipeBlocks),
            66 => Ok(Self::RecipeFurnaceItems),
            67 => Ok(Self::DiscPressBlock),
            68 => Ok(Self::DiscPressDye),
            69 => Ok(Self::DiscPressDisc),
            70 => Ok(Self::DiscPressResultPreview),
            71 => Ok(Self::VirtualContainer),
            _ => Err(Error::new(
                std::io::ErrorKind::InvalidData,
                format!("Invalid ContainerName ID: {value}"),
            )),
        }
    }
}

impl PacketWrite for ContainerName {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        (*self as u8).write(writer)?;
        Ok(())
    }
}

impl PacketRead for ContainerName {
    fn read<R: Read>(buf: &mut R) -> Result<Self, Error> {
        let value = u8::read(buf)?;
        Self::try_from(value)
    }
}

/// Compact representation of an item stack in network transactions with raw extra data bytes.
#[derive(Debug, Clone)]
pub struct NetworkItemStack {
    /// Runtime item ID.
    pub id: VarInt,
    /// Stack count.
    pub count: u16,
    /// Auxiliary metadata or damage value.
    pub aux_value: VarUInt,
    /// Runtime block state identifier.
    pub block_runtime_id: VarInt,
    /// Raw unparsed extra user data buffer.
    pub extra_data: Vec<u8>,
}

impl PacketRead for NetworkItemStack {
    fn read<R: Read>(buf: &mut R) -> Result<Self, Error> {
        let id = VarInt::read(buf)?;
        let count = u16::read(buf)?;
        let aux_value = VarUInt::read(buf)?;
        let block_runtime_id = VarInt::read(buf)?;

        let extra_data_len = VarUInt::read(buf)?.0 as usize;
        if extra_data_len > 1_048_576 {
            return Err(Error::new(
                ErrorKind::InvalidData,
                "extra_data_len exceeds 1MB limit",
            ));
        }
        let mut extra_data = vec![0u8; extra_data_len];
        buf.read_exact(&mut extra_data)?;

        Ok(Self {
            id,
            count,
            aux_value,
            block_runtime_id,
            extra_data,
        })
    }
}

fn write_user_data_strings<W: Write>(writer: &mut W, values: &[String]) -> Result<(), Error> {
    (values.len() as i32).write(writer)?;
    for value in values {
        let bytes = value.as_bytes();
        let len = u16::try_from(bytes.len())
            .map_err(|_| Error::new(std::io::ErrorKind::InvalidInput, "item string too long"))?;
        writer.write_all(&len.to_be_bytes())?;
        writer.write_all(bytes)?;
    }
    Ok(())
}

fn read_user_data_strings<R: Read>(reader: &mut R) -> Result<Vec<String>, Error> {
    let len = i32::read(reader)?;
    if !(0..=1024).contains(&len) {
        return Err(Error::new(
            std::io::ErrorKind::InvalidData,
            "item string array length out of bounds",
        ));
    }
    let mut values = Vec::with_capacity((len as usize).min(32));
    for _ in 0..len {
        let mut length = [0; 2];
        reader.read_exact(&mut length)?;
        let str_len = usize::from(u16::from_be_bytes(length));
        if str_len > 32767 {
            return Err(Error::new(
                std::io::ErrorKind::InvalidData,
                "item string too long",
            ));
        }
        let mut bytes = vec![0; str_len];
        reader.read_exact(&mut bytes)?;
        values.push(
            String::from_utf8(bytes)
                .map_err(|error| Error::new(std::io::ErrorKind::InvalidData, error))?,
        );
    }
    Ok(values)
}

fn read_user_data(
    user_data: Vec<u8>,
    is_shield: bool,
) -> Result<(Nbt, Vec<String>, Vec<String>, i64), Error> {
    if user_data.is_empty() {
        return Ok((Nbt::default(), Vec::new(), Vec::new(), 0));
    }

    let mut cursor = std::io::Cursor::new(user_data);
    let nbt_version = i16::read(&mut cursor)?;
    let nbt_data = if nbt_version == -1 {
        let _version = i8::read(&mut cursor)?;
        let mut nbt_reader = NbtReadHelperBedrockLe::new(&mut cursor);
        Nbt::read(&mut nbt_reader)
            .map_err(|error| Error::new(std::io::ErrorKind::InvalidData, error))?
    } else {
        Nbt::default()
    };
    let place_on_blocks = read_user_data_strings(&mut cursor)?;
    let destroy_blocks = read_user_data_strings(&mut cursor)?;
    let shield_blocking_tick = if is_shield {
        i64::read(&mut cursor)?
    } else {
        0
    };
    Ok((
        nbt_data,
        place_on_blocks,
        destroy_blocks,
        shield_blocking_tick,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_disc_press_and_virtual_container_names() {
        assert_eq!(
            ContainerName::try_from(67).unwrap(),
            ContainerName::DiscPressBlock
        );
        assert_eq!(
            ContainerName::try_from(68).unwrap(),
            ContainerName::DiscPressDye
        );
        assert_eq!(
            ContainerName::try_from(69).unwrap(),
            ContainerName::DiscPressDisc
        );
        assert_eq!(
            ContainerName::try_from(70).unwrap(),
            ContainerName::DiscPressResultPreview
        );
        assert_eq!(
            ContainerName::try_from(71).unwrap(),
            ContainerName::VirtualContainer
        );
    }

    #[test]
    fn encodes_custom_name_lore_and_enchantments_to_bedrock_nbt() {
        use pumpkin_data::Enchantment;
        use pumpkin_data::item::Item;
        use pumpkin_util::text::TextComponent;
        use std::borrow::Cow;

        let mut stack = ItemStack::new(1, &Item::NETHERITE_HELMET);
        stack.set_data_component(CustomNameImpl {
            name: TextComponent::text("Freshlol God Helmet"),
        });
        stack.set_data_component(LoreImpl {
            lines: vec![TextComponent::text("Freshlol God Armour")],
        });
        stack.set_data_component(EnchantmentsImpl {
            enchantment: Cow::Owned(vec![
                (&Enchantment::PROTECTION, 4),
                (&Enchantment::MENDING, 1),
            ]),
        });

        let nbt = item_stack_to_bedrock_nbt(&stack);
        assert!(!nbt.is_empty());

        let display = nbt.root_tag.get_compound("display").unwrap();
        assert_eq!(display.get_string("Name"), Some("Freshlol God Helmet"));
        let lore = display.get_list("Lore").unwrap();
        assert_eq!(lore.len(), 1);

        let ench = nbt.root_tag.get_list("ench").unwrap();
        assert_eq!(ench.len(), 2);

        // Verify wire round-trip through Bedrock user_data encoding.
        let desc = NetworkItemDescriptor::from(&stack);
        let mut wire = Vec::new();
        desc.write_user_data(&mut wire).unwrap();
        let mut cursor = std::io::Cursor::new(wire);
        let data_len = VarUInt::read(&mut cursor).unwrap().0 as usize;
        let mut payload = vec![0u8; data_len];
        cursor.read_exact(&mut payload).unwrap();
        let (decoded, _, _, _) = read_user_data(payload, false).unwrap();
        assert_eq!(
            decoded
                .root_tag
                .get_compound("display")
                .unwrap()
                .get_string("Name"),
            Some("Freshlol God Helmet")
        );
        assert_eq!(decoded.root_tag.get_list("ench").unwrap().len(), 2);
    }

    #[test]
    fn encodes_stored_enchantments_for_enchanted_books() {
        use pumpkin_data::Enchantment;
        use pumpkin_data::item::Item;
        use std::borrow::Cow;

        let mut book = ItemStack::new(1, &Item::ENCHANTED_BOOK);
        book.set_data_component(StoredEnchantmentsImpl {
            enchantment: Cow::Owned(vec![(&Enchantment::FEATHER_FALLING, 2)]),
        });

        let nbt = item_stack_to_bedrock_nbt(&book);
        let ench = nbt.root_tag.get_list("ench").unwrap();
        assert_eq!(ench.len(), 1);
        let NbtTag::Compound(first) = &ench[0] else {
            panic!("expected compound");
        };
        assert_eq!(first.get_short("id"), Some(2));
        assert_eq!(first.get_short("lvl"), Some(2));
    }

    #[test]
    fn maps_potion_contents_to_bedrock_aux_value() {
        use pumpkin_data::item::Item;

        let check = |name: &str, expected_aux: u32| {
            let potion = Potion::from_name(name).unwrap();
            let mut stack = ItemStack::new(1, &Item::SPLASH_POTION);
            stack.set_data_component(PotionContentsImpl {
                potion_id: Some(potion.id as i32),
                custom_color: None,
                custom_effects: Vec::new(),
                custom_name: None,
            });
            let wrapper = ItemStackWrapper::from(&stack);
            assert_eq!(wrapper.aux_value.0, expected_aux, "potion {name}");
        };

        check("water", 0);
        check("healing", 21);
        check("strong_healing", 22);
        check("strength", 31);
        check("strong_strength", 33);
        check("swiftness", 14);
    }

    #[test]
    fn plain_item_has_empty_bedrock_nbt() {
        use pumpkin_data::item::Item;

        let stack = ItemStack::new(1, &Item::DIAMOND_BLOCK);
        assert!(item_stack_to_bedrock_nbt(&stack).is_empty());
    }

    #[test]
    fn heart_item_extra_data_uses_fixed_little_endian_nbt() {
        use pumpkin_data::item::Item;
        use pumpkin_util::text::TextComponent;

        let mut heart = ItemStack::new(1, &Item::GOLDEN_APPLE);
        heart.set_data_component(CustomNameImpl {
            name: TextComponent::text("Heart (+1 Max Heart)"),
        });
        heart.set_data_component(LoreImpl {
            lines: vec![TextComponent::text(
                "Right-click to gain +1 max heart (max 20). Kept on death!",
            )],
        });

        let desc = NetworkItemStackDescriptor::from(&heart);
        let extra = &desc.extra_data;

        // Header: -1i16 LE (0xFF, 0xFF), version 1 (0x01)
        assert_eq!(&extra[0..3], &[0xFF, 0xFF, 0x01]);
        // Root TAG_Compound (0x0A) with fixed u16 LE empty name length (0x00, 0x00)
        assert_eq!(&extra[3..6], &[0x0A, 0x00, 0x00]);
        // Lore TAG_List of TAG_String must encode length 1 as fixed i32 LE (not ZigZag 0x02)
        let lore_marker = b"\x09\x04\x00Lore\x08\x01\x00\x00\x00";
        assert!(
            extra.windows(lore_marker.len()).any(|w| w == lore_marker),
            "expected fixed little-endian Lore list header in extra_data: {extra:?}"
        );

        let (decoded, place_on, destroy, _) = read_user_data(extra.clone(), false).unwrap();
        assert!(place_on.is_empty());
        assert!(destroy.is_empty());
        let display = decoded.root_tag.get_compound("display").unwrap();
        assert_eq!(display.get_string("Name"), Some("Heart (+1 Max Heart)"));
        assert_eq!(display.get_list("Lore").unwrap().len(), 1);
    }
}
