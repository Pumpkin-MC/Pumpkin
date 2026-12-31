use std::io::{Error, ErrorKind, Read, Write};
use std::num::NonZero;

use pumpkin_data::bedrock_recipe as generated;
use pumpkin_data::item::{BedrockItem, JavaToBedrockItemMapping};
use pumpkin_data::item_stack::ItemStack;
use pumpkin_macros::TryFromRepr;
use pumpkin_nbt::{Nbt, deserializer::NbtReadHelperLittleEndian};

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
    pub id: i32,
    /// Stack item count.
    pub stack_size: u16,
    /// Auxiliary metadata or damage value.
    pub aux_value: u32,
    /// Block runtime ID associated with the item (for block items).
    pub block_runtime_id: i32,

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
        (self.id as i16).write(writer)?;
        self.write_stack_data(writer, None)
    }
}

impl PacketRead for NetworkItemDescriptor {
    fn read<R: Read>(buf: &mut R) -> Result<Self, Error> {
        let id = i32::from(i16::read(buf)?);
        let stack_size = u16::read(buf)?;
        let aux_value = VarUInt::read(buf)?.0;

        let has_net_id = bool::read(buf)?;
        if has_net_id {
            let _net_id = VarInt::read(buf)?;
        }

        let block_runtime_id = VarUInt::read(buf)?.0 as i32;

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
            read_user_data(user_data, id == i32::from(BedrockItem::SHIELD.id))?;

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

impl From<&generated::NetworkItemDescriptor> for NetworkItemDescriptor {
    fn from(value: &generated::NetworkItemDescriptor) -> Self {
        Self {
            id: value.id,
            stack_size: value.stack_size,
            aux_value: value.aux_value,
            block_runtime_id: value.block_runtime_id,
            // TODO: fix once NbtInit is in place
            nbt_data: Nbt::default(),
            place_on_blocks: Vec::new(),
            destroy_blocks: Vec::new(),
            shield_blocking_tick: 0,
        }
    }
}

impl NetworkItemDescriptor {
    fn write_stack_data<W: Write>(&self, writer: &mut W, net_id: Option<i32>) -> Result<(), Error> {
        self.stack_size.write(writer)?;
        VarUInt(self.aux_value).write(writer)?;
        net_id.is_some().write(writer)?;
        if let Some(net_id) = net_id {
            VarInt(net_id).write(writer)?;
        }
        VarUInt(self.block_runtime_id as u32).write(writer)?;
        self.write_user_data(writer)?;
        Ok(())
    }

    /// Writes the 1.26.40 `NetworkItemInstanceDescriptor` used by creative and
    /// crafting packets. Regular item fields use the stack descriptor instead.
    pub fn write_item_instance<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        VarInt(self.id).write(writer)?;
        self.stack_size.write(writer)?;
        VarUInt(self.aux_value).write(writer)?;
        VarInt(self.block_runtime_id).write(writer)?;
        self.write_user_data(writer)
    }

    fn write_user_data<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        if self.id == 0 {
            return VarUInt(0).write(writer);
        }

        let mut buf = Vec::new();
        if self.nbt_data.is_empty() {
            (0i16).write(&mut buf)?;
        } else {
            (-1i16).write(&mut buf)?;
            (1i8).write(&mut buf)?;
            self.nbt_data
                .clone()
                .write_to_writer_little_endian(&mut buf)?;
        }
        write_user_data_strings(&mut buf, &self.place_on_blocks)?;
        write_user_data_strings(&mut buf, &self.destroy_blocks)?;
        if self.id == i32::from(BedrockItem::SHIELD.id) {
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
                    id: i32::from(mapping.bedrock_item.id),
                    stack_size: stack.item_count as u16,
                    aux_value: mapping.bedrock_data,
                    block_runtime_id: i32::from(mapping.bedrock_block_state),
                    nbt_data: Nbt::default(),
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
    pub aux_value: u32,
    /// Runtime block state identifier.
    pub block_runtime_id: i32,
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
        VarUInt(self.aux_value).write(writer)?;
        self.net_id.is_some().write(writer)?;
        if let Some(id) = self.net_id {
            VarInt(id.get()).write(writer)?;
        }
        VarUInt(self.block_runtime_id as u32).write(writer)?;

        let descriptor = NetworkItemDescriptor {
            id: i32::from(self.id),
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
        let aux_value = VarUInt::read(buf)?.0;

        let has_net_id = bool::read(buf)?;
        let net_id = if has_net_id {
            let stack_id = VarInt::read(buf)?;
            NonZero::new(stack_id.0)
        } else {
            None
        };

        let block_runtime_id = VarUInt::read(buf)?.0 as i32;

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
                    aux_value: mapping.bedrock_data,
                    block_runtime_id: i32::from(mapping.bedrock_block_state),
                    nbt_data: Nbt::default(),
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
    pub aux_value: u32,
    /// Runtime block state identifier.
    pub block_runtime_id: u32,
    /// Serialized user data buffer (NBT, filters).
    pub extra_data: Vec<u8>,
    /// Unique network stack ID.
    pub net_id: Option<NonZero<i32>>,
}

impl PacketWrite for NetworkItemStackDescriptor {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        self.id.write(writer)?;

        self.stack_size.write(writer)?;
        VarUInt(self.aux_value).write(writer)?;

        self.net_id.is_some().write(writer)?;
        if let Some(id) = self.net_id {
            VarInt(id.get()).write(writer)?;
        }

        VarUInt(self.block_runtime_id).write(writer)?;

        VarUInt(self.extra_data.len() as u32).write(writer)?;
        writer.write_all(&self.extra_data)?;

        Ok(())
    }
}

impl PacketRead for NetworkItemStackDescriptor {
    fn read<R: Read>(buf: &mut R) -> Result<Self, Error> {
        let id = i16::read(buf)?;

        let stack_size = u16::read(buf)?;
        let aux_value = VarUInt::read(buf)?.0;

        let has_net_id = bool::read(buf)?;
        let net_id = if has_net_id {
            let stack_id = VarInt::read(buf)?;
            NonZero::new(stack_id.0)
        } else {
            None
        };

        let block_runtime_id = VarUInt::read(buf)?.0;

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
                    // Empty NBT followed by empty can-place and can-destroy lists.
                    let mut extra_data = vec![0; 10];
                    if mapping.bedrock_item.id == BedrockItem::SHIELD.id {
                        // Shield blocking tick.
                        extra_data.extend([0; 8]);
                    }

                    Self {
                        id: mapping.bedrock_item.id,
                        stack_size: stack.item_count as u16,
                        aux_value: mapping.bedrock_data,
                        block_runtime_id: mapping.bedrock_block_state as u32,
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
#[derive(Clone, Copy, Debug, PartialEq, Eq, PacketRead, PacketWrite, TryFromRepr)]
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

/// Compact representation of an item stack in network transactions with raw extra data bytes.
#[derive(Debug, Clone, PacketRead)]
pub struct NetworkItemStack {
    /// Runtime item ID.
    #[serial(varint)]
    pub id: i32,
    /// Stack count.
    pub count: u16,
    /// Auxiliary metadata or damage value.
    #[serial(varint)]
    pub aux_value: u32,
    /// Runtime block state identifier.
    #[serial(varint)]
    pub block_runtime_id: i32,
    /// Raw unparsed extra user data buffer.
    #[serial(max_items = 1_048_576)]
    pub extra_data: Vec<u8>,
}

fn write_user_data_strings<W: Write>(writer: &mut W, values: &[String]) -> Result<(), Error> {
    (values.len() as i32).write(writer)?;
    for value in values {
        let bytes = value.as_bytes();
        let len = u16::try_from(bytes.len())
            .map_err(|_| Error::new(std::io::ErrorKind::InvalidInput, "item string too long"))?;
        writer.write_all(&len.to_le_bytes())?;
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
        let str_len = usize::from(u16::from_le_bytes(length));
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
    use super::*;
    use pumpkin_data::item::Item;
    use pumpkin_nbt::compound::NbtCompound;

    #[test]
    fn stack_and_crafting_item_ids_use_different_encodings() {
        let item = NetworkItemDescriptor {
            id: 300,
            stack_size: 1,
            aux_value: 128,
            block_runtime_id: 65,
            ..Default::default()
        };
        let mut stack = Vec::new();
        item.write(&mut stack).unwrap();
        assert!(stack.starts_with(&[0x2c, 1, 1, 0, 0x80, 1, 0, 65]));
        let decoded = NetworkItemDescriptor::read(&mut stack.as_slice()).unwrap();
        assert_eq!(decoded.id, item.id);
        assert_eq!(decoded.aux_value, item.aux_value);
        assert_eq!(decoded.block_runtime_id, item.block_runtime_id);

        let mut crafting = Vec::new();
        item.write_item_instance(&mut crafting).unwrap();
        assert!(crafting.starts_with(&[0xd8, 4, 1, 0, 0x80, 1, 0x82, 1]));
    }

    #[test]
    fn transaction_stack_uses_signed_ids_and_unsigned_aux_value() {
        let bytes = [1, 2, 0, 0xac, 2, 0x81, 1, 2, 7, 8];
        let stack = NetworkItemStack::read(&mut bytes.as_slice()).unwrap();
        assert_eq!(stack.id, -1);
        assert_eq!(stack.count, 2);
        assert_eq!(stack.aux_value, 300);
        assert_eq!(stack.block_runtime_id, -65);
        assert_eq!(stack.extra_data, [7, 8]);
    }

    #[test]
    fn transaction_stack_rejects_extra_data_over_one_mib_before_reading_it() {
        let bytes = [0, 0, 0, 0, 0, 0x81, 0x80, 0x40];
        let err = NetworkItemStack::read(&mut bytes.as_slice()).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidData);
    }

    #[test]
    fn user_data_nbt_is_fixed_width_little_endian() {
        let mut nbt = NbtCompound::new();
        nbt.put_int("Damage", 5);
        let item = NetworkItemDescriptor {
            id: i32::from(BedrockItem::DIAMOND_SWORD.id),
            stack_size: 1,
            nbt_data: nbt.into(),
            ..Default::default()
        };
        let mut encoded = Vec::new();
        item.write(&mut encoded).unwrap();
        let user_data = b"\xff\xff\x01\x0a\0\0\x03\x06\0Damage\x05\0\0\0\0\0\0\0\0\0\0\0\0";
        assert!(encoded.ends_with(user_data));

        let decoded = NetworkItemDescriptor::read(&mut encoded.as_slice()).unwrap();
        assert_eq!(decoded.nbt_data.get_int("Damage"), Some(5));
    }

    #[test]
    fn shields_carry_their_blocking_tick() {
        let stack = ItemStack::new(1, &Item::SHIELD);
        let mut encoded = Vec::new();
        NetworkItemStackDescriptor::from(&stack)
            .write(&mut encoded)
            .unwrap();
        let mut data = encoded.as_slice();
        NetworkItemDescriptor::read(&mut data).unwrap();
        assert!(data.is_empty());
    }

    #[test]
    fn can_place_names_have_little_endian_lengths() {
        let names = ["minecraft:stone".to_string()];
        let mut encoded = Vec::new();
        write_user_data_strings(&mut encoded, &names).unwrap();
        assert_eq!(encoded[..6], [1, 0, 0, 0, 15, 0]);
        assert_eq!(
            read_user_data_strings(&mut encoded.as_slice()).unwrap(),
            names
        );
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
}
