use super::Digest;
use crate::data_component_impl::DataComponentImpl;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;

#[derive(Clone, Debug, PartialEq)]
pub struct BlockEntityDataImpl {
    pub nbt: NbtCompound,
}
impl BlockEntityDataImpl {
    pub fn read_data(tag: &NbtTag) -> Option<Self> {
        if let NbtTag::Compound(c) = tag {
            Some(Self { nbt: c.clone() })
        } else {
            None
        }
    }
}
impl DataComponentImpl for BlockEntityDataImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::Compound(self.nbt.clone())
    }
    default_impl!(BlockEntityData);
}

/// Entity NBT carried by an item, e.g. a spawn egg (`TypedEntityData<EntityType<?>>`).
#[derive(Clone, Debug)]
pub struct EntityDataImpl {
    pub entity_type: Option<&'static crate::entity_type::EntityType>,
    pub nbt: Option<NbtCompound>,
}
impl PartialEq for EntityDataImpl {
    fn eq(&self, other: &Self) -> bool {
        if self.get_entity_type().map(|e| e.id) != other.get_entity_type().map(|e| e.id) {
            return false;
        }
        let strip_id = |opt: &Option<NbtCompound>| -> NbtCompound {
            let mut c = opt.clone().unwrap_or_default();
            c.child_tags.remove("id");
            c
        };
        strip_id(&self.nbt) == strip_id(&other.nbt)
    }
}
impl EntityDataImpl {
    #[must_use]
    pub fn get_entity_type(&self) -> Option<&'static crate::entity_type::EntityType> {
        self.entity_type.or_else(|| {
            let id = self.nbt.as_ref()?.get_string("id")?;
            crate::entity_type::EntityType::from_name(id.strip_prefix("minecraft:").unwrap_or(id))
        })
    }

    pub fn read_data(tag: &NbtTag) -> Option<Self> {
        let NbtTag::Compound(c) = tag else {
            return None;
        };
        let id = c.get_string("id")?;
        let entity_type =
            crate::entity_type::EntityType::from_name(id.strip_prefix("minecraft:").unwrap_or(id))?;
        let mut nbt = c.clone();
        nbt.child_tags.remove("id");
        Some(Self {
            entity_type: Some(entity_type),
            nbt: (!nbt.is_empty()).then_some(nbt),
        })
    }
}
impl DataComponentImpl for EntityDataImpl {
    fn write_data(&self) -> NbtTag {
        let mut out = self.nbt.clone().unwrap_or_default();
        if let Some(et) = self.get_entity_type() {
            out.put_string("id", format!("minecraft:{}", et.resource_name));
            NbtTag::Compound(out)
        } else if out.is_empty() {
            NbtTag::End
        } else {
            NbtTag::Compound(out)
        }
    }
    default_impl!(EntityData);
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct BucketEntityDataImpl {
    pub nbt: Option<NbtCompound>,
}
#[allow(non_upper_case_globals)]
pub const BucketEntityDataImpl: BucketEntityDataImpl = BucketEntityDataImpl { nbt: None };
impl BucketEntityDataImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        if let NbtTag::Compound(c) = data {
            Some(Self {
                nbt: Some(c.clone()),
            })
        } else {
            Some(Self { nbt: None })
        }
    }
}
impl DataComponentImpl for BucketEntityDataImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::Compound(self.nbt.clone().unwrap_or_default())
    }
    default_impl!(BucketEntityData);
}

#[derive(Clone)]
pub struct ContainerImpl {
    pub items: Vec<(u8, crate::item_stack::ItemStack)>,
}
impl PartialEq for ContainerImpl {
    fn eq(&self, other: &Self) -> bool {
        let left = self.slots();
        let right = other.slots();
        left.len() == right.len()
            && left.iter().zip(right).all(|(a, b)| match (a, b) {
                (Some(a), Some(b)) => a.are_equal(b),
                (None, None) => true,
                _ => false,
            })
    }
}
impl Eq for ContainerImpl {}
impl std::fmt::Debug for ContainerImpl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ContainerImpl")
    }
}
impl ContainerImpl {
    pub const MAX_SIZE: usize = 256;

    /// Returns slots through the last item, keeping the last entry for each index.
    #[must_use]
    pub fn slots(&self) -> Vec<Option<&crate::item_stack::ItemStack>> {
        let Some(max) = self.items.iter().map(|(slot, _)| *slot).max() else {
            return Vec::new();
        };
        let mut slots = vec![None; usize::from(max) + 1];
        for (slot, item) in &self.items {
            slots[usize::from(*slot)] = Some(item);
        }
        slots
    }

    pub fn read_data(tag: &NbtTag) -> Option<Self> {
        let mut items = Vec::new();
        if let NbtTag::List(l) = tag {
            for item_tag in l {
                // Vanilla keeps the item and drops the entries past the limit.
                if items.len() == Self::MAX_SIZE {
                    break;
                }
                if let NbtTag::Compound(c) = item_tag
                    && let Some(slot) = c
                        .get_numeric_int("slot")
                        .and_then(|slot| u8::try_from(slot).ok())
                    && let Some(stack) = c
                        .get("item")
                        .and_then(crate::item_stack::ItemStack::read_item_stack_template)
                {
                    items.push((slot, stack));
                }
            }
        }
        Some(Self { items })
    }
}
impl DataComponentImpl for ContainerImpl {
    fn write_data(&self) -> NbtTag {
        let mut list = Vec::new();
        for (slot, stack) in &self.items {
            let Some(item_compound) = stack.to_nbt() else {
                continue;
            };
            let mut entry = NbtCompound::new();
            entry.put_int("slot", *slot as i32);
            entry.put_compound("item", item_compound);
            list.push(NbtTag::Compound(entry));
        }
        NbtTag::List(list)
    }
    default_impl!(Container);
}

use std::borrow::Cow;

#[derive(Clone, Debug)]
pub struct BlockStateImpl {
    pub properties: Cow<'static, [(Cow<'static, str>, Cow<'static, str>)]>,
}
impl PartialEq for BlockStateImpl {
    fn eq(&self, other: &Self) -> bool {
        let mut self_props = self.properties.to_vec();
        self_props.sort_by(|a, b| a.0.cmp(&b.0));
        let mut other_props = other.properties.to_vec();
        other_props.sort_by(|a, b| a.0.cmp(&b.0));
        self_props == other_props
    }
}
impl Eq for BlockStateImpl {}
impl std::hash::Hash for BlockStateImpl {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        let mut props = self.properties.to_vec();
        props.sort_by(|a, b| a.0.cmp(&b.0));
        for (k, v) in props {
            k.hash(state);
            v.hash(state);
        }
    }
}
impl BlockStateImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        let compound = data.extract_compound()?;
        let mut properties = Vec::new();
        for (key, val) in compound.child_tags.iter() {
            if let Some(s) = val.extract_string() {
                properties.push((Cow::Owned(key.to_string()), Cow::Owned(s.to_string())));
            }
        }
        Some(Self {
            properties: Cow::Owned(properties),
        })
    }
}
impl DataComponentImpl for BlockStateImpl {
    fn write_data(&self) -> NbtTag {
        let mut compound = NbtCompound::new();
        for (k, v) in self.properties.iter() {
            compound.put_string(k.as_ref(), v.to_string());
        }
        NbtTag::Compound(compound)
    }
    fn get_hash(&self) -> i32 {
        let mut digest = Digest::new();
        let mut props = self.properties.to_vec();
        props.sort_by(|a, b| a.0.cmp(&b.0));
        for (k, v) in props {
            digest.update(k.as_ref().as_bytes());
            digest.update(v.as_ref().as_bytes());
        }
        digest.finalize() as i32
    }
    default_impl!(BlockState);
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct BeesImpl {
    pub bees: Vec<NbtTag>,
}
#[allow(non_upper_case_globals)]
pub const BeesImpl: BeesImpl = BeesImpl { bees: Vec::new() };
impl BeesImpl {
    pub const MIN_OCCUPATION_TICKS_NECTAR: i32 = 2400;
    pub const MIN_OCCUPATION_TICKS_NECTARLESS: i32 = 600;

    #[must_use]
    pub fn bee_occupant(mut data: NbtCompound, ticks_in_hive: i32) -> NbtTag {
        let minimum = if data.get_bool("HasNectar").unwrap_or(false) {
            Self::MIN_OCCUPATION_TICKS_NECTAR
        } else {
            Self::MIN_OCCUPATION_TICKS_NECTARLESS
        };
        data.put_string("id", "minecraft:bee".to_string());
        let mut occupant = NbtCompound::new();
        occupant.put_compound("entity_data", data);
        occupant.put_int("ticks_in_hive", ticks_in_hive);
        occupant.put_int("min_ticks_in_hive", minimum);
        NbtTag::Compound(occupant)
    }

    pub fn read_data(data: &NbtTag) -> Option<Self> {
        let bees = if let NbtTag::List(list) = data {
            list.clone()
        } else {
            Vec::new()
        };
        Some(Self { bees })
    }
}
impl DataComponentImpl for BeesImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::List(self.bees.clone())
    }
    default_impl!(Bees);
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct ContainerLootImpl {
    pub loot_table: String,
    pub seed: i64,
}
impl ContainerLootImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        let compound = data.extract_compound()?;
        let loot_table = compound.get_string("loot_table")?.to_string();
        let seed = compound.get_long("seed").unwrap_or(0);
        Some(Self { loot_table, seed })
    }
}
impl DataComponentImpl for ContainerLootImpl {
    fn write_data(&self) -> NbtTag {
        let mut compound = NbtCompound::new();
        compound.put_string("loot_table", self.loot_table.clone());
        compound.put_long("seed", self.seed);
        NbtTag::Compound(compound)
    }
    default_impl!(ContainerLoot);
}

#[derive(Clone)]
pub struct SulfurCubeContentImpl {
    pub item: crate::item_stack::ItemStack,
}
impl PartialEq for SulfurCubeContentImpl {
    fn eq(&self, other: &Self) -> bool {
        self.item.are_equal(&other.item)
    }
}
impl Eq for SulfurCubeContentImpl {}
impl std::fmt::Debug for SulfurCubeContentImpl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SulfurCubeContentImpl")
    }
}
impl SulfurCubeContentImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        let compound = data.extract_compound()?;
        let item = crate::item_stack::ItemStack::read_item_stack(compound)?;
        Some(Self { item })
    }
}
impl DataComponentImpl for SulfurCubeContentImpl {
    fn write_data(&self) -> NbtTag {
        // Unsaveable item: empty compound, read back as no component.
        NbtTag::Compound(self.item.to_nbt().unwrap_or_default())
    }
    default_impl!(SulfurCubeContent);
}

// Score and NBT sources are resolved by the server once it has the sign position.
// The shared TextComponent codec only represents their resolved display text.
fn has_data_source(tag: &NbtTag) -> bool {
    if let NbtTag::List(parts) = tag {
        return parts.iter().any(has_data_source);
    }
    let Some(data) = tag.extract_compound() else {
        return false;
    };
    data.get_compound("score").is_some_and(|score| {
        score.get_string("name").is_some() && score.get_string("objective").is_some()
    }) || (data.get_string("nbt").is_some()
        && ["block", "entity", "storage"]
            .iter()
            .any(|key| data.get_string(key).is_some())
        && !(data.get_bool("interpret") == Some(true) && data.get_bool("plain") == Some(true)))
        || (data.get_string("selector").is_some()
            && data
                .get("separator")
                .is_some_and(|tag| !matches!(tag, NbtTag::String(_))))
        || ["extra", "with"]
            .iter()
            .any(|key| data.get(key).is_some_and(has_data_source))
        || data
            .get_compound("hover_event")
            .and_then(|hover| hover.get("value"))
            .is_some_and(has_data_source)
}

/// Sign lines use component JSON internally, with an empty string for default lines.
#[must_use]
pub fn read_sign_line(tag: &NbtTag) -> Option<Cow<'static, str>> {
    use pumpkin_util::text::TextComponent;
    if has_data_source(tag) {
        return Some(Cow::Owned(
            pumpkin_util::text::nbt_tag_to_json(tag).to_string(),
        ));
    }
    let component = TextComponent::try_from_nbt(tag)?;
    Some(if component == TextComponent::empty() {
        Cow::Borrowed("")
    } else {
        Cow::Owned(component.to_json_for_version(&crate::packet::CURRENT_MC_VERSION))
    })
}

#[must_use]
pub fn write_sign_line(line: &str) -> NbtTag {
    use pumpkin_util::text::TextComponent;
    if let Ok(component) = serde_json::from_str::<TextComponent>(line) {
        component.to_nbt_tag_for_version(&crate::packet::CURRENT_MC_VERSION)
    } else if let Ok(value) = serde_json::from_str(line)
        && let tag = pumpkin_util::text::hover::json_to_nbt(&value)
        && has_data_source(&tag)
    {
        tag
    } else {
        NbtTag::String(line.into())
    }
}

// HashOps sees the component codec's string shorthand for plain literals and a
// map for styled lines. NBT compounds alone cannot distinguish booleans from bytes.
fn sign_text_hash(
    messages: &[Cow<'static, str>; 4],
    filtered_messages: Option<&[Cow<'static, str>; 4]>,
    color: crate::dye_color::DyeColor,
    glowing: bool,
) -> i32 {
    use super::{get_i32_hash, get_list_hash, get_map_hash, get_str_hash};
    use serde_json::Value;
    fn get_bool_hash(val: bool) -> u32 {
        crc32c::crc32c(&[13, u8::from(val)])
    }
    fn component_hash(value: &Value) -> u32 {
        match value {
            Value::String(s) => get_str_hash(s),
            Value::Bool(b) => get_bool_hash(*b),
            Value::Array(values) => get_list_hash(values.iter().map(component_hash)),
            Value::Object(map) => {
                get_map_hash(map.iter().map(|(k, v)| (k.as_str(), component_hash(v))))
            }
            Value::Number(n) => get_i32_hash(n.as_i64().unwrap_or_default() as i32),
            Value::Null => crc32c::crc32c(&[1]),
        }
    }
    let lines = |lines: &[Cow<'static, str>; 4]| {
        get_list_hash(lines.iter().map(|line| {
            serde_json::from_str::<pumpkin_util::text::TextComponent>(line).map_or_else(
                |_| {
                    serde_json::from_str::<Value>(line)
                        .map_or_else(|_| get_str_hash(line), |value| component_hash(&value))
                },
                |component| {
                    component_hash(
                        &component.to_json_value_for_version(&crate::packet::CURRENT_MC_VERSION),
                    )
                },
            )
        }))
    };
    let filtered = filtered_messages
        .filter(|filtered| *filtered != messages)
        .map(|filtered| ("filtered_messages", lines(filtered)));
    get_map_hash(
        [
            ("messages", lines(messages)),
            ("color", get_str_hash(color.name())),
            ("has_glowing_text", get_bool_hash(glowing)),
        ]
        .into_iter()
        .chain(filtered),
    ) as i32
}

fn read_sign_messages(list: &[NbtTag]) -> Option<[Cow<'static, str>; 4]> {
    let [a, b, c, d] = list else {
        return None;
    };
    Some([
        read_sign_line(a)?,
        read_sign_line(b)?,
        read_sign_line(c)?,
        read_sign_line(d)?,
    ])
}

fn write_sign_text(
    messages: &[Cow<'static, str>; 4],
    filtered_messages: Option<&[Cow<'static, str>; 4]>,
    color: crate::dye_color::DyeColor,
    has_glowing_text: bool,
) -> NbtTag {
    let mut compound = NbtCompound::new();
    compound.put_list(
        "messages",
        messages.iter().map(|m| write_sign_line(m)).collect(),
    );
    if let Some(filtered) = filtered_messages.filter(|filtered| *filtered != messages) {
        compound.put_list(
            "filtered_messages",
            filtered.iter().map(|m| write_sign_line(m)).collect(),
        );
    }
    compound.put_string("color", color.name().to_string());
    compound.put_bool("has_glowing_text", has_glowing_text);
    NbtTag::Compound(compound)
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct SignTextFrontImpl {
    pub messages: [Cow<'static, str>; 4],
    pub filtered_messages: Option<[Cow<'static, str>; 4]>,
    pub color: crate::dye_color::DyeColor,
    pub has_glowing_text: bool,
}
impl Default for SignTextFrontImpl {
    fn default() -> Self {
        Self::DEFAULT
    }
}
impl SignTextFrontImpl {
    pub const DEFAULT: Self = Self {
        messages: [
            Cow::Borrowed(""),
            Cow::Borrowed(""),
            Cow::Borrowed(""),
            Cow::Borrowed(""),
        ],
        filtered_messages: None,
        color: crate::dye_color::DyeColor::Black,
        has_glowing_text: false,
    };

    pub fn read_data(data: &NbtTag) -> Option<Self> {
        let compound = data.extract_compound()?;
        let messages = read_sign_messages(compound.get_list("messages")?)?;
        let filtered_messages = compound
            .get_list("filtered_messages")
            .and_then(|list| read_sign_messages(list))
            .filter(|lines| *lines != messages);
        let color = match compound.get("color") {
            Some(tag) => crate::dye_color::DyeColor::by_name(tag.extract_string()?)?,
            None => crate::dye_color::DyeColor::Black,
        };
        let has_glowing_text = match compound.get("has_glowing_text") {
            Some(_) => compound.get_numeric_byte("has_glowing_text")? != 0,
            None => false,
        };
        Some(Self {
            messages,
            filtered_messages,
            color,
            has_glowing_text,
        })
    }
}
impl DataComponentImpl for SignTextFrontImpl {
    fn write_data(&self) -> NbtTag {
        write_sign_text(
            &self.messages,
            self.filtered_messages.as_ref(),
            self.color,
            self.has_glowing_text,
        )
    }
    fn get_hash(&self) -> i32 {
        sign_text_hash(
            &self.messages,
            self.filtered_messages.as_ref(),
            self.color,
            self.has_glowing_text,
        )
    }
    default_impl!(SignTextFront);
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct SignTextBackImpl {
    pub messages: [Cow<'static, str>; 4],
    pub filtered_messages: Option<[Cow<'static, str>; 4]>,
    pub color: crate::dye_color::DyeColor,
    pub has_glowing_text: bool,
}
impl Default for SignTextBackImpl {
    fn default() -> Self {
        Self::DEFAULT
    }
}
impl SignTextBackImpl {
    pub const DEFAULT: Self = Self {
        messages: [
            Cow::Borrowed(""),
            Cow::Borrowed(""),
            Cow::Borrowed(""),
            Cow::Borrowed(""),
        ],
        filtered_messages: None,
        color: crate::dye_color::DyeColor::Black,
        has_glowing_text: false,
    };

    pub fn read_data(data: &NbtTag) -> Option<Self> {
        let front = SignTextFrontImpl::read_data(data)?;
        Some(Self {
            messages: front.messages,
            filtered_messages: front.filtered_messages,
            color: front.color,
            has_glowing_text: front.has_glowing_text,
        })
    }
}
impl DataComponentImpl for SignTextBackImpl {
    fn write_data(&self) -> NbtTag {
        write_sign_text(
            &self.messages,
            self.filtered_messages.as_ref(),
            self.color,
            self.has_glowing_text,
        )
    }
    fn get_hash(&self) -> i32 {
        sign_text_hash(
            &self.messages,
            self.filtered_messages.as_ref(),
            self.color,
            self.has_glowing_text,
        )
    }
    default_impl!(SignTextBack);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::item::Item;

    #[test]
    fn container_accepts_both_item_template_forms() -> Result<(), &'static str> {
        let mut short = NbtCompound::new();
        short.put_int("slot", 2);
        short.put_string("item", "minecraft:emerald".to_string());
        let mut stack = NbtCompound::new();
        stack.put_string("id", "minecraft:diamond".to_string());
        stack.put_int("count", 6);
        let mut full = NbtCompound::new();
        full.put_int("slot", 0);
        full.put_compound("item", stack);

        let contents = ContainerImpl::read_data(&NbtTag::List(vec![
            NbtTag::Compound(short),
            NbtTag::Compound(full),
        ]))
        .ok_or("missing container")?;
        let slots = contents.slots();
        let [Some(first), None, Some(last)] = slots.as_slice() else {
            return Err("lost a template or its slot");
        };
        assert_eq!((first.item, first.item_count), (&Item::DIAMOND, 6));
        assert_eq!((last.item, last.item_count), (&Item::EMERALD, 1));
        Ok(())
    }

    #[test]
    fn container_ignores_entries_past_the_limit() -> Result<(), &'static str> {
        let entries = (0..=ContainerImpl::MAX_SIZE)
            .map(|index| {
                let mut entry = NbtCompound::new();
                entry.put_int("slot", 0);
                let item = if index < ContainerImpl::MAX_SIZE {
                    "minecraft:diamond"
                } else {
                    "minecraft:emerald"
                };
                entry.put_string("item", item.to_string());
                NbtTag::Compound(entry)
            })
            .collect();

        let contents = ContainerImpl::read_data(&NbtTag::List(entries)).ok_or("lost container")?;
        let slots = contents.slots();
        let [Some(stack)] = slots.as_slice() else {
            return Err("expected one slot");
        };
        assert_eq!(stack.item, &Item::DIAMOND);
        Ok(())
    }
}
