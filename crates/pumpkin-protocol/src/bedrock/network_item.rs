use std::io::{Error, ErrorKind, Read, Write};
use std::num::NonZero;

use pumpkin_data::item::{BedrockItem, JavaToBedrockItemMapping};
use pumpkin_data::item_stack::ItemStack;
use pumpkin_nbt::{Nbt, compound::NbtCompound, deserializer::NbtReadHelperLittleEndian};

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
        write_user_data_nbt(&mut buf, &self.nbt_data)?;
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
                    aux_value: VarUInt(mapping.bedrock_data),
                    block_runtime_id: VarInt::from(mapping.bedrock_block_state),
                    nbt_data: item_nbt(stack),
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
                    aux_value: VarUInt(mapping.bedrock_data),
                    block_runtime_id: VarInt::from(mapping.bedrock_block_state),
                    nbt_data: item_nbt(stack),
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
                    let extra_data = item_extra_data(stack);

                    Self {
                        id: mapping.bedrock_item.id,
                        stack_size: stack.item_count as u16,
                        aux_value: VarUInt(mapping.bedrock_data),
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

/// Builds the Bedrock item NBT for the parts of `stack` a client has to know about.
fn item_nbt(stack: &ItemStack) -> Nbt {
    let mut nbt = NbtCompound::new();
    let damage = stack.get_damage();
    if damage > 0 && stack.is_damageable() {
        nbt.put_int("Damage", damage);
    }
    nbt.into()
}

/// Encodes the user data of `stack` with empty can-place and can-destroy lists.
fn item_extra_data(stack: &ItemStack) -> Vec<u8> {
    let nbt = item_nbt(stack);
    let mut extra_data = Vec::with_capacity(10);
    if write_user_data_nbt(&mut extra_data, &nbt).is_err() {
        // Fall back to the marker for an item without NBT.
        extra_data.clear();
        extra_data.extend([0; 2]);
    }
    extra_data.extend([0; 8]);
    extra_data
}

/// Writes the NBT section of the item user data: a marker and version, then little-endian NBT.
fn write_user_data_nbt<W: Write>(writer: &mut W, nbt: &Nbt) -> Result<(), Error> {
    if nbt.is_empty() {
        return (0i16).write(writer);
    }
    let bytes = nbt
        .clone()
        .try_write_little_endian()
        .map_err(|error| Error::new(ErrorKind::InvalidData, error))?;
    (-1i16).write(writer)?;
    (1i8).write(writer)?;
    writer.write_all(&bytes)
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
        let mut nbt_reader = NbtReadHelperLittleEndian::new(&mut cursor);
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
    use pumpkin_data::item::Item;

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

    /// User data of an item with 18 damage, spelled out so that the reader and the writer can't
    /// agree on a wrong layout.
    const DAMAGED_USER_DATA: &[u8] = &[
        0xff, 0xff, 1, // NBT marker and version
        10, 0, 0, // unnamed root compound
        3, 6, 0, b'D', b'a', b'm', b'a', b'g', b'e', 18, 0, 0, 0, // Int "Damage"
        0, // end of the root compound
        0, 0, 0, 0, // can place on
        0, 0, 0, 0, // can destroy
    ];

    fn pickaxe(damage: i32) -> ItemStack {
        let mut stack = ItemStack::new(1, &Item::STONE_PICKAXE);
        stack.set_damage(damage);
        stack
    }

    #[test]
    fn damage_is_sent_in_item_user_data() {
        let stack = pickaxe(18);
        assert_eq!(
            NetworkItemStackDescriptor::from(&stack).extra_data,
            DAMAGED_USER_DATA
        );

        let mut user_data = Vec::new();
        NetworkItemDescriptor::from(&stack)
            .write_user_data(&mut user_data)
            .unwrap();
        assert_eq!(usize::from(user_data[0]), DAMAGED_USER_DATA.len());
        assert_eq!(&user_data[1..], DAMAGED_USER_DATA);
        assert_eq!(
            ItemStackWrapper::from(&stack).nbt_data.get_int("Damage"),
            Some(18)
        );
    }

    #[test]
    fn undamaged_items_have_empty_user_data() {
        for stack in [pickaxe(0), ItemStack::new(3, &Item::STONE)] {
            assert_eq!(NetworkItemStackDescriptor::from(&stack).extra_data, [0; 10]);
        }
    }

    #[test]
    fn damaged_item_sent_back_by_the_client_is_read() {
        let mut bytes = Vec::new();
        NetworkItemDescriptor::from(&pickaxe(18))
            .write(&mut bytes)
            .unwrap();
        bytes.push(0x7f);

        let mut reader = bytes.as_slice();
        let item = NetworkItemDescriptor::read(&mut reader).unwrap();
        assert_eq!(item.nbt_data.get_int("Damage"), Some(18));
        assert_eq!(reader, [0x7f]);
    }
}
