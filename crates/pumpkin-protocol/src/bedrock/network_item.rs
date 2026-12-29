use std::io::{Error, ErrorKind, Read, Write};
use std::num::NonZero;

use pumpkin_data::data_component_impl::{LoreImpl, PotionContentsImpl};
use pumpkin_data::item::{BedrockItem, Item, JavaToBedrockItemMapping};
use pumpkin_data::item_stack::ItemStack;
use pumpkin_nbt::{Nbt, compound::NbtCompound, deserializer::LeNbtReadHelper, tag::NbtTag};
use pumpkin_util::translation::Locale;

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

/// Creative and recipe outputs use a `VarInt` item ID and omit the stack network ID.
#[derive(Clone, Debug)]
pub struct NetworkItemInstanceDescriptor(pub NetworkItemDescriptor);

impl From<NetworkItemDescriptor> for NetworkItemInstanceDescriptor {
    fn from(item: NetworkItemDescriptor) -> Self {
        Self(item)
    }
}

impl PacketWrite for NetworkItemInstanceDescriptor {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        self.0.write_item_instance(writer)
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
        if self.id.0 == 0 {
            return Ok(());
        }
        self.stack_size.write(writer)?;
        self.aux_value.write(writer)?;
        self.block_runtime_id.write(writer)?;
        self.write_user_data(writer)
    }

    fn write_user_data<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        if self.id.0 == 0 {
            return VarUInt(0).write(writer);
        }

        let buf = self.user_data()?;
        VarUInt(buf.len() as u32).write(writer)?;
        writer.write_all(&buf)
    }

    fn user_data(&self) -> Result<Vec<u8>, Error> {
        let mut buf = Vec::new();
        if self.nbt_data.is_empty() {
            (0i16).write(&mut buf)?;
        } else {
            (-1i16).write(&mut buf)?;
            (1i8).write(&mut buf)?;
            self.nbt_data.clone().write_to_writer_le(&mut buf)?;
        }
        write_user_data_strings(&mut buf, &self.place_on_blocks)?;
        write_user_data_strings(&mut buf, &self.destroy_blocks)?;
        if self.id.0 == i32::from(BedrockItem::SHIELD.id) {
            self.shield_blocking_tick.write(&mut buf)?;
        }
        Ok(buf)
    }
}

/// Returns the Bedrock auxiliary value for a Java potion identifier.
#[must_use]
pub fn potion_meta(name: &str) -> Option<i32> {
    let key = name.strip_prefix("minecraft:").unwrap_or(name);
    let aux = match key {
        "water" => 0,
        "mundane" => 1,
        "long_mundane" | "luck" => 2,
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
        "freezing" => 47,
        "long_freezing" => 48,
        _ => return None,
    };
    Some(aux)
}

fn item_aux_value(stack: &ItemStack, mapping: &JavaToBedrockItemMapping) -> VarUInt {
    if [
        &Item::POTION,
        &Item::SPLASH_POTION,
        &Item::LINGERING_POTION,
        &Item::TIPPED_ARROW,
    ]
    .contains(&stack.item)
        && let Some(contents) = stack.get_data_component::<PotionContentsImpl>()
        && let Some(id) = contents.potion_id.and_then(|id| u8::try_from(id).ok())
        && let Some(potion) = pumpkin_data::potion::Potion::from_id(id)
        && let Some(aux) = potion_meta(potion.name)
    {
        // Bedrock reserves arrow metadata zero for ordinary arrows.
        return VarUInt(aux.cast_unsigned() + u32::from(stack.item == &Item::TIPPED_ARROW));
    }
    VarUInt(mapping.bedrock_data)
}

fn item_display_text(mut text: String) -> String {
    // Fixed-width little-endian NBT prefixes strings with a u16 byte length.
    text.truncate(text.floor_char_boundary(usize::from(u16::MAX)));
    text
}

fn item_display_nbt(stack: &ItemStack) -> Nbt {
    let mut tag = Nbt::default();
    let mut display = NbtCompound::new();
    if let Some(name) = stack.get_custom_name() {
        display.put_string(
            "Name",
            item_display_text(name.0.to_bedrock_legacy(Locale::EnUs)),
        );
    }

    if stack.has_foil() {
        tag.root_tag.put_list("ench", Vec::new());
    }
    if let Some(lore) = stack.get_data_component::<LoreImpl>()
        && !lore.lines.is_empty()
    {
        let lines = lore
            .lines
            .iter()
            .map(|line| {
                NbtTag::String(item_display_text(line.0.to_bedrock_legacy(Locale::EnUs)).into())
            })
            .collect();
        display.put_list("Lore", lines);
    }
    if !display.is_empty() {
        tag.root_tag.put_compound("display", display);
    }
    if stack.get_damage() > 0 {
        // Bedrock fishing rods have six times the Java durability.
        let damage = if stack.item == &Item::FISHING_ROD {
            stack.get_damage().saturating_mul(6)
        } else {
            stack.get_damage()
        };
        tag.root_tag.put_int("Damage", damage);
    }
    tag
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
                    aux_value: item_aux_value(stack, mapping),
                    block_runtime_id: VarInt::from(mapping.bedrock_block_state),
                    nbt_data: item_display_nbt(stack),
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
        let descriptor = NetworkItemDescriptor::from(stack);
        Self {
            id: descriptor.id.0 as i16,
            stack_size: descriptor.stack_size,
            aux_value: descriptor.aux_value,
            block_runtime_id: descriptor.block_runtime_id,
            nbt_data: descriptor.nbt_data,
            place_on_blocks: descriptor.place_on_blocks,
            destroy_blocks: descriptor.destroy_blocks,
            shield_blocking_tick: descriptor.shield_blocking_tick,
            net_id: (descriptor.id.0 != 0).then_some(stack.uid),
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
        let descriptor = NetworkItemDescriptor::from(stack);
        if descriptor.id.0 == 0 {
            return Self::default();
        }
        let Ok(extra_data) = descriptor.user_data() else {
            return Self::default();
        };
        Self {
            id: descriptor.id.0 as i16,
            stack_size: descriptor.stack_size,
            aux_value: descriptor.aux_value,
            block_runtime_id: VarUInt(descriptor.block_runtime_id.0.cast_unsigned()),
            extra_data,
            net_id: Some(stack.uid),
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
        let mut nbt_reader = LeNbtReadHelper::new(&mut cursor);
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
    fn item_user_data_uses_little_endian_nbt() -> Result<(), Error> {
        let mut item = NetworkItemDescriptor::default();
        item.nbt_data.root_tag.put_string("x", "é".to_string());
        let bytes = vec![
            0xff, 0xff, 1, 10, 0, 0, 8, 1, 0, b'x', 2, 0, 0xc3, 0xa9, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ];
        assert_eq!(item.user_data()?, bytes);
        assert_eq!(
            read_user_data(bytes, false)?.0.root_tag.get_string("x"),
            Some("é")
        );
        Ok(())
    }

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
    fn write_item_instance_empty_writes_only_zero_id() {
        let empty = NetworkItemDescriptor::default();
        let nonempty = NetworkItemDescriptor {
            id: VarInt(42),
            stack_size: 3,
            aux_value: VarUInt(1),
            block_runtime_id: VarInt(0),
            nbt_data: Nbt::default(),
            place_on_blocks: Vec::new(),
            destroy_blocks: Vec::new(),
            shield_blocking_tick: 0,
        };
        let marker = 0x5Au8;

        let mut buf = Vec::new();
        empty
            .write_item_instance(&mut buf)
            .expect("empty item instance should write");
        assert_eq!(
            buf,
            vec![0],
            "empty item instance must only write VarInt(0)"
        );

        nonempty
            .write_item_instance(&mut buf)
            .expect("nonempty item instance should write");
        buf.push(marker);

        let mut cursor = std::io::Cursor::new(&buf);
        let first_id = VarInt::read(&mut cursor).expect("first id");
        assert_eq!(first_id.0, 0);

        let second_id = VarInt::read(&mut cursor).expect("second id");
        assert_eq!(second_id.0, 42);
        let stack_size = u16::read(&mut cursor).expect("stack_size");
        assert_eq!(stack_size, 3);
        let aux = VarUInt::read(&mut cursor).expect("aux");
        assert_eq!(aux.0, 1);
        let runtime_id = VarInt::read(&mut cursor).expect("block_runtime_id");
        assert_eq!(runtime_id.0, 0);
        let user_data_len = VarUInt::read(&mut cursor).expect("user_data_len").0 as usize;
        let pos = cursor.position() as usize;
        assert_eq!(buf[pos + user_data_len], marker);
        assert_eq!(pos + user_data_len + 1, buf.len());
    }
}
