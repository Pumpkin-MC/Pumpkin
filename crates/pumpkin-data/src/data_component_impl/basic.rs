use crate::data_component_impl::{
    DataComponentImpl, IdOr, get_i32_hash, get_idor_hash, get_str_hash,
};
use crate::sound::Sound;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_util::text::TextComponent;
use std::borrow::Cow;

#[derive(Clone, Debug, PartialEq)]
pub struct CustomDataImpl {
    pub data: NbtCompound,
}
impl CustomDataImpl {
    #[must_use]
    pub const fn new(data: NbtCompound) -> Self {
        Self { data }
    }
    #[must_use]
    pub fn read_data(tag: &NbtTag) -> Option<Self> {
        if let NbtTag::Compound(c) = tag {
            Some(Self { data: c.clone() })
        } else {
            None
        }
    }
}
impl DataComponentImpl for CustomDataImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::Compound(self.data.clone())
    }
    fn get_hash(&self) -> i32 {
        0
    }
    default_impl!(CustomData);
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct MaxStackSizeImpl {
    pub size: u8,
}
impl MaxStackSizeImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        data.extract_int().map(|size| Self { size: size as u8 })
    }
}
impl DataComponentImpl for MaxStackSizeImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::Int(self.size as i32)
    }
    fn get_hash(&self) -> i32 {
        get_i32_hash(self.size as i32) as i32
    }
    default_impl!(MaxStackSize);
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct MaxDamageImpl {
    pub max_damage: i32,
}
impl MaxDamageImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        data.extract_int().map(|max_damage| Self { max_damage })
    }
}
impl DataComponentImpl for MaxDamageImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::Int(self.max_damage)
    }
    default_impl!(MaxDamage);
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct DamageImpl {
    pub damage: i32,
}
impl DamageImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        data.extract_int().map(|damage| Self { damage })
    }
}
impl DataComponentImpl for DamageImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::Int(self.damage)
    }
    fn get_hash(&self) -> i32 {
        get_i32_hash(self.damage) as i32
    }
    default_impl!(Damage);
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct UnbreakableImpl;
impl UnbreakableImpl {
    pub const fn read_data(_data: &NbtTag) -> Option<Self> {
        Some(Self)
    }
}
impl DataComponentImpl for UnbreakableImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::Compound(NbtCompound::new())
    }
    fn get_hash(&self) -> i32 {
        0
    }
    default_impl!(Unbreakable);
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct CustomNameImpl {
    pub name: TextComponent,
}
impl CustomNameImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        match data {
            // Vanilla accepts a string, a component compound, or list of components
            NbtTag::String(_) | NbtTag::Compound(_) | NbtTag::List(_) => Some(Self {
                name: TextComponent::from_nbt(data),
            }),
            _ => None,
        }
    }
}
impl DataComponentImpl for CustomNameImpl {
    fn write_data(&self) -> NbtTag {
        self.name
            .clone()
            .to_nbt_tag_for_version(&pumpkin_util::version::JavaMinecraftVersion::V_26_2)
    }
    fn get_hash(&self) -> i32 {
        get_str_hash(self.name.clone().get_text().as_str()) as i32
    }
    default_impl!(CustomName);
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct ItemNameImpl {
    pub name: Cow<'static, str>,
}
impl ItemNameImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        let name = match data {
            NbtTag::String(name) => name.to_string(),
            NbtTag::Compound(component) => component
                .get_string("translate")
                .or_else(|| component.get_string("text"))?
                .to_owned(),
            _ => return None,
        };
        Some(Self {
            name: Cow::Owned(name),
        })
    }
}
impl DataComponentImpl for ItemNameImpl {
    fn write_data(&self) -> NbtTag {
        let mut component = NbtCompound::new();
        component.put_string("translate", self.name.to_string());
        NbtTag::Compound(component)
    }
    fn get_hash(&self) -> i32 {
        get_str_hash(&self.name) as i32
    }
    default_impl!(ItemName);
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct ItemModelImpl {
    pub id: Cow<'static, str>,
}
impl ItemModelImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        data.extract_string().map(|id| Self {
            id: Cow::Owned(id.to_string()),
        })
    }
}
impl DataComponentImpl for ItemModelImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::String(self.id.clone().into_owned().into())
    }
    fn get_hash(&self) -> i32 {
        get_str_hash(self.id.as_ref()) as i32
    }
    default_impl!(ItemModel);
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct LoreImpl {
    pub lines: Vec<TextComponent>,
}
impl LoreImpl {
    /// Maximum number of lore lines,
    /// same as vanilla `ItemLore.MAX_LINES`
    pub const MAX_LINES: usize = 256;

    pub fn read_data(data: &NbtTag) -> Option<Self> {
        let NbtTag::List(lines) = data else {
            return None;
        };
        if lines.len() > Self::MAX_LINES {
            return None;
        }

        let mut parsed = Vec::with_capacity(lines.len());
        for line in lines {
            match line {
                // Each line is a string, compound, or a list
                NbtTag::String(_) | NbtTag::Compound(_) | NbtTag::List(_) => {
                    parsed.push(TextComponent::from_nbt(line));
                }
                _ => return None,
            }
        }

        Some(Self { lines: parsed })
    }
}
impl DataComponentImpl for LoreImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::List(
            self.lines
                .iter()
                .map(|line| {
                    line.to_nbt_tag_for_version(
                        &pumpkin_util::version::JavaMinecraftVersion::V_26_2,
                    )
                })
                .collect(),
        )
    }
    default_impl!(Lore);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Rarity {
    #[default]
    Common = 0,
    Uncommon = 1,
    Rare = 2,
    Epic = 3,
}

impl Rarity {
    #[must_use]
    pub fn from_id(id: i32) -> Option<Self> {
        match id {
            0 => Some(Self::Common),
            1 => Some(Self::Uncommon),
            2 => Some(Self::Rare),
            3 => Some(Self::Epic),
            _ => None,
        }
    }

    #[must_use]
    pub fn to_id(self) -> i32 {
        self as i32
    }

    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "common" => Some(Self::Common),
            "uncommon" => Some(Self::Uncommon),
            "rare" => Some(Self::Rare),
            "epic" => Some(Self::Epic),
            _ => None,
        }
    }

    #[must_use]
    pub fn to_name(self) -> &'static str {
        match self {
            Self::Common => "common",
            Self::Uncommon => "uncommon",
            Self::Rare => "rare",
            Self::Epic => "epic",
        }
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub struct RarityImpl {
    pub rarity: Rarity,
}

impl RarityImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        let name = data.extract_string()?;
        Some(Self {
            rarity: Rarity::from_name(name)?,
        })
    }
}

impl DataComponentImpl for RarityImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::String(self.rarity.to_name().into())
    }

    fn get_hash(&self) -> i32 {
        crate::data_component_impl::get_i32_hash(self.rarity.to_id()) as i32
    }

    default_impl!(Rarity);
}

#[derive(Clone, Debug, PartialEq)]
pub struct CustomModelDataImpl {
    pub floats: Vec<f32>,
    pub flags: Vec<bool>,
    pub strings: Vec<String>,
    pub colors: Vec<i32>,
}
impl CustomModelDataImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        let compound = data.extract_compound()?;
        let floats = compound
            .get_list("floats")
            .map(|l| l.iter().filter_map(NbtTag::extract_float).collect())
            .unwrap_or_default();
        let flags = compound
            .get_list("flags")
            .map(|l| l.iter().filter_map(NbtTag::extract_bool).collect())
            .unwrap_or_default();
        let strings = compound
            .get_list("strings")
            .map(|l| {
                l.iter()
                    .filter_map(|t| t.extract_string().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        // Vanilla encodes the color list as ints, but tolerate a packed int array too.
        let colors = if let Some(arr) = compound.get_int_array("colors") {
            arr.to_vec()
        } else if let Some(l) = compound.get_list("colors") {
            l.iter().filter_map(NbtTag::extract_int).collect()
        } else {
            Vec::new()
        };
        Some(Self {
            floats,
            flags,
            strings,
            colors,
        })
    }
}
impl DataComponentImpl for CustomModelDataImpl {
    fn write_data(&self) -> NbtTag {
        let mut compound = NbtCompound::new();
        compound.put_list(
            "floats",
            self.floats.iter().map(|f| NbtTag::Float(*f)).collect(),
        );
        compound.put_list(
            "flags",
            self.flags.iter().map(|b| NbtTag::Byte(*b as i8)).collect(),
        );
        compound.put_list(
            "strings",
            self.strings
                .iter()
                .map(|s| NbtTag::String(s.clone().into()))
                .collect(),
        );
        compound.put_list(
            "colors",
            self.colors.iter().map(|c| NbtTag::Int(*c)).collect(),
        );
        NbtTag::Compound(compound)
    }
    default_impl!(CustomModelData);
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct TooltipDisplayImpl {
    pub hide_tooltip: bool,
    pub hidden_components: Cow<'static, [crate::data_component::DataComponent]>,
}
impl Default for TooltipDisplayImpl {
    fn default() -> Self {
        Self::DEFAULT
    }
}
impl TooltipDisplayImpl {
    pub const DEFAULT: Self = Self {
        hide_tooltip: false,
        hidden_components: Cow::Borrowed(&[]),
    };

    pub fn read_data(data: &NbtTag) -> Option<Self> {
        let Some(compound) = data.extract_compound() else {
            return Some(Self::DEFAULT);
        };
        let hide_tooltip = compound.get_bool("hide_tooltip").unwrap_or(false);
        let hidden_components = compound
            .get_list("hidden_components")
            .map(|list| {
                list.iter()
                    .filter_map(|t| {
                        t.extract_string()
                            .and_then(crate::data_component::DataComponent::try_from_name)
                    })
                    .collect::<Vec<_>>()
            })
            .map_or(Cow::Borrowed(&[][..]), Cow::Owned);
        Some(Self {
            hide_tooltip,
            hidden_components,
        })
    }
}
impl DataComponentImpl for TooltipDisplayImpl {
    fn write_data(&self) -> NbtTag {
        let mut compound = NbtCompound::new();
        if self.hide_tooltip {
            compound.put_bool("hide_tooltip", true);
        }
        if !self.hidden_components.is_empty() {
            compound.put_list(
                "hidden_components",
                self.hidden_components
                    .iter()
                    .map(|c| NbtTag::String(c.to_name().into()))
                    .collect(),
            );
        }
        NbtTag::Compound(compound)
    }
    default_impl!(TooltipDisplay);
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct CreativeSlotLockImpl;
impl CreativeSlotLockImpl {
    pub const fn read_data(_data: &NbtTag) -> Option<Self> {
        Some(Self)
    }
}
impl DataComponentImpl for CreativeSlotLockImpl {
    default_impl!(CreativeSlotLock);
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub struct EnchantmentGlintOverrideImpl {
    pub glint: bool,
}
impl EnchantmentGlintOverrideImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        Some(Self {
            glint: data.extract_bool().unwrap_or(true),
        })
    }
}
impl DataComponentImpl for EnchantmentGlintOverrideImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::Byte(self.glint as i8)
    }
    default_impl!(EnchantmentGlintOverride);
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct TooltipStyleImpl {
    pub id: String,
}
impl TooltipStyleImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        data.extract_string().map(|id| Self { id: id.to_string() })
    }
}
impl DataComponentImpl for TooltipStyleImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::String(self.id.clone().into())
    }
    fn get_hash(&self) -> i32 {
        get_str_hash(&self.id) as i32
    }
    default_impl!(TooltipStyle);
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct NoteBlockSoundImpl {
    pub sound: String,
}
impl NoteBlockSoundImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        data.extract_string().map(|sound| Self {
            sound: sound.to_string(),
        })
    }
}
impl DataComponentImpl for NoteBlockSoundImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::String(self.sound.clone().into())
    }
    fn get_hash(&self) -> i32 {
        get_str_hash(&self.sound) as i32
    }
    default_impl!(NoteBlockSound);
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct BaseColorImpl {
    pub color: String,
}
impl BaseColorImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        data.extract_string().map(|color| Self {
            color: color.to_string(),
        })
    }
}
impl DataComponentImpl for BaseColorImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::String(self.color.clone().into())
    }
    fn get_hash(&self) -> i32 {
        get_str_hash(&self.color) as i32
    }
    default_impl!(BaseColor);
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct InstrumentImpl {
    pub instrument: Cow<'static, str>,
}
impl InstrumentImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        let instrument = match data {
            NbtTag::String(s) => s.to_string(),
            NbtTag::Compound(c) => c.get_string("instrument")?.to_string(),
            _ => return None,
        };
        Some(Self {
            instrument: Cow::Owned(instrument),
        })
    }
}
impl DataComponentImpl for InstrumentImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::String(self.instrument.to_string().into())
    }
    fn get_hash(&self) -> i32 {
        get_str_hash(&self.instrument) as i32
    }
    default_impl!(Instrument);
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct ProvidesTrimMaterialImpl {
    pub material: Cow<'static, str>,
}
impl ProvidesTrimMaterialImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        data.extract_string().map(|material| Self {
            material: Cow::Owned(material.to_string()),
        })
    }
}
impl DataComponentImpl for ProvidesTrimMaterialImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::String(self.material.to_string().into())
    }
    fn get_hash(&self) -> i32 {
        get_str_hash(&self.material) as i32
    }
    default_impl!(ProvidesTrimMaterial);
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct ProvidesBannerPatternsImpl {
    pub key: Cow<'static, str>,
}
impl ProvidesBannerPatternsImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        data.extract_string().map(|key| Self {
            key: Cow::Owned(key.to_string()),
        })
    }
}
impl DataComponentImpl for ProvidesBannerPatternsImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::String(self.key.to_string().into())
    }
    fn get_hash(&self) -> i32 {
        get_str_hash(&self.key) as i32
    }
    default_impl!(ProvidesBannerPatterns);
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct ProvidesPotteryPatternImpl {
    pub pattern: Cow<'static, str>,
}
impl ProvidesPotteryPatternImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        data.extract_string().map(|pattern| Self {
            pattern: Cow::Owned(pattern.to_string()),
        })
    }
}
impl DataComponentImpl for ProvidesPotteryPatternImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::String(self.pattern.to_string().into())
    }
    fn get_hash(&self) -> i32 {
        get_str_hash(&self.pattern) as i32
    }
    default_impl!(ProvidesPotteryPattern);
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub struct CushionColorImpl {
    pub color: crate::dye_color::DyeColor,
}
impl CushionColorImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        let color = if let Some(s) = data.extract_string() {
            crate::dye_color::DyeColor::by_name(s)?
        } else if let Some(id) = data.extract_int() {
            crate::dye_color::DyeColor::by_id(id as u8)?
        } else {
            return None;
        };
        Some(Self { color })
    }
}
impl DataComponentImpl for CushionColorImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::String(self.color.name().into())
    }
    fn get_hash(&self) -> i32 {
        get_str_hash(self.color.name()) as i32
    }
    default_impl!(CushionColor);
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub enum BannerPatternHolder {
    Reference(String),
    Direct {
        asset_id: String,
        translation_key: String,
    },
}

impl From<String> for BannerPatternHolder {
    fn from(key: String) -> Self {
        Self::Reference(key)
    }
}

impl From<&str> for BannerPatternHolder {
    fn from(key: &str) -> Self {
        Self::Reference(key.to_owned())
    }
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct BannerPatternLayer {
    pub pattern: BannerPatternHolder,
    pub color: crate::dye_color::DyeColor,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, Default)]
pub struct BannerPatternsImpl {
    pub layers: Vec<BannerPatternLayer>,
}

impl BannerPatternsImpl {
    pub const EMPTY: Self = Self { layers: Vec::new() };

    #[must_use]
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        let mut layers = Vec::new();
        if let NbtTag::List(list) = data {
            for tag in list {
                if let Some(compound) = tag.extract_compound() {
                    let pattern = if let Some(key) = compound.get_string("pattern") {
                        BannerPatternHolder::from(key)
                    } else {
                        let pattern = compound.get_compound("pattern")?;
                        BannerPatternHolder::Direct {
                            asset_id: pattern.get_string("asset_id")?.to_owned(),
                            translation_key: pattern.get_string("translation_key")?.to_owned(),
                        }
                    };
                    let color_str = compound.get_string("color")?;
                    let color = crate::dye_color::DyeColor::by_name(color_str).unwrap_or_default();
                    layers.push(BannerPatternLayer { pattern, color });
                }
            }
        }
        Some(Self { layers })
    }
}

impl DataComponentImpl for BannerPatternsImpl {
    fn write_data(&self) -> NbtTag {
        let mut list = Vec::new();
        for layer in &self.layers {
            let mut compound = NbtCompound::new();
            match &layer.pattern {
                BannerPatternHolder::Reference(key) => compound.put_string("pattern", key.clone()),
                BannerPatternHolder::Direct {
                    asset_id,
                    translation_key,
                } => {
                    let mut value = NbtCompound::new();
                    value.put_string("asset_id", asset_id.clone());
                    value.put_string("translation_key", translation_key.clone());
                    compound.put_compound("pattern", value);
                }
            }
            compound.put_string("color", layer.color.name().to_string());
            list.push(NbtTag::Compound(compound));
        }
        NbtTag::List(list)
    }

    default_impl!(BannerPatterns);
}

#[derive(Clone, Default)]
pub struct PotDecorationsImpl {
    pub back: Option<crate::item_stack::ItemStack>,
    pub left: Option<crate::item_stack::ItemStack>,
    pub right: Option<crate::item_stack::ItemStack>,
    pub front: Option<crate::item_stack::ItemStack>,
}
#[allow(non_upper_case_globals)]
pub const PotDecorationsImpl: PotDecorationsImpl = PotDecorationsImpl::EMPTY;

impl std::fmt::Debug for PotDecorationsImpl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PotDecorationsImpl")
            .field("back", &self.back.as_ref().map(|s| s.item.registry_key))
            .field("left", &self.left.as_ref().map(|s| s.item.registry_key))
            .field("right", &self.right.as_ref().map(|s| s.item.registry_key))
            .field("front", &self.front.as_ref().map(|s| s.item.registry_key))
            .finish()
    }
}

impl PartialEq for PotDecorationsImpl {
    fn eq(&self, other: &Self) -> bool {
        fn side_eq(
            a: &Option<crate::item_stack::ItemStack>,
            b: &Option<crate::item_stack::ItemStack>,
        ) -> bool {
            match (a, b) {
                (None, None) => true,
                (Some(sa), Some(sb)) => {
                    sa.item_count == sb.item_count && sa.are_items_and_components_equal(sb)
                }
                _ => false,
            }
        }
        side_eq(&self.back, &other.back)
            && side_eq(&self.left, &other.left)
            && side_eq(&self.right, &other.right)
            && side_eq(&self.front, &other.front)
    }
}
impl Eq for PotDecorationsImpl {}

impl PotDecorationsImpl {
    pub const EMPTY: Self = Self {
        back: None,
        left: None,
        right: None,
        front: None,
    };

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.back.is_none() && self.left.is_none() && self.right.is_none() && self.front.is_none()
    }

    #[must_use]
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        match data {
            NbtTag::Compound(compound) => Some(Self {
                back: compound
                    .get("back")
                    .and_then(crate::item_stack::ItemStack::read_item_stack_template),
                left: compound
                    .get("left")
                    .and_then(crate::item_stack::ItemStack::read_item_stack_template),
                right: compound
                    .get("right")
                    .and_then(crate::item_stack::ItemStack::read_item_stack_template),
                front: compound
                    .get("front")
                    .and_then(crate::item_stack::ItemStack::read_item_stack_template),
            }),
            // Legacy 4-element `[back, left, right, front]` list fallback.
            NbtTag::List(list) => Some(Self {
                back: list
                    .first()
                    .and_then(crate::item_stack::ItemStack::read_item_stack_template),
                left: list
                    .get(1)
                    .and_then(crate::item_stack::ItemStack::read_item_stack_template),
                right: list
                    .get(2)
                    .and_then(crate::item_stack::ItemStack::read_item_stack_template),
                front: list
                    .get(3)
                    .and_then(crate::item_stack::ItemStack::read_item_stack_template),
            }),
            _ => None,
        }
    }
}
impl DataComponentImpl for PotDecorationsImpl {
    fn write_data(&self) -> NbtTag {
        let mut compound = NbtCompound::new();
        if let Some(back) = &self.back {
            compound.put("back", back.write_item_stack_template());
        }
        if let Some(left) = &self.left {
            compound.put("left", left.write_item_stack_template());
        }
        if let Some(right) = &self.right {
            compound.put("right", right.write_item_stack_template());
        }
        if let Some(front) = &self.front {
            compound.put("front", front.write_item_stack_template());
        }
        NbtTag::Compound(compound)
    }
    default_impl!(PotDecorations);
}

/// Container/beacon lock predicate (`LockCode` / `ItemPredicate` in `26.3`).
#[derive(Clone, Debug, PartialEq)]
pub struct LockImpl {
    pub predicate: NbtCompound,
}
impl LockImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        if let Some(predicate) = data.extract_compound() {
            Some(Self {
                predicate: predicate.clone(),
            })
        } else if let Some(legacy_key) = data.extract_string() {
            if legacy_key.is_empty() {
                return None;
            }
            let mut components = NbtCompound::new();
            components.put_string("minecraft:custom_name", legacy_key.to_string());
            let mut predicate = NbtCompound::new();
            predicate.put_compound("components", components);
            Some(Self { predicate })
        } else {
            None
        }
    }

    /// Vanilla `LockCode.unlocksWith(ItemStack)` -> `ItemPredicate.test(ItemInstance)`.
    #[must_use]
    pub fn unlocks_with(&self, stack: &crate::item_stack::ItemStack) -> bool {
        if let Some(items_tag) = self.predicate.get("items") {
            let Some(item_set) = super::IDSet::<crate::item::Item>::read(items_tag) else {
                return false;
            };
            if stack.is_empty() || !item_set.contains(stack.item) {
                return false;
            }
        }
        let count = if stack.is_empty() {
            0
        } else {
            i32::from(stack.item_count)
        };
        if let Some(count_tag) = self.predicate.get("count") {
            match count_tag {
                NbtTag::Int(exact) => {
                    if count != *exact {
                        return false;
                    }
                }
                NbtTag::Compound(bounds) => {
                    if bounds.get_int("min").is_some_and(|min| count < min)
                        || bounds.get_int("max").is_some_and(|max| count > max)
                    {
                        return false;
                    }
                }
                _ => return false,
            }
        }
        if let Some(components) = self.predicate.get_compound("components") {
            for (comp_key, expected_tag) in &components.child_tags {
                let Some(dc) = crate::data_component::DataComponent::try_from_name(comp_key) else {
                    return false;
                };
                let Some(expected) = super::read_data(dc, expected_tag) else {
                    return false;
                };
                if stack.is_empty()
                    || !stack
                        .get_data_component_by_id(dc)
                        .is_some_and(|actual| actual.equal(expected.as_ref()))
                {
                    return false;
                }
            }
        }
        true
    }
}
impl DataComponentImpl for LockImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::Compound(self.predicate.clone())
    }
    default_impl!(Lock);
}

#[derive(Clone, Debug, Hash, PartialEq)]
pub struct BreakSoundImpl {
    pub sound: IdOr<SoundEvent>,
}
impl BreakSoundImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        let sound = if let Some(s) = data.extract_string() {
            let name = s.strip_prefix("minecraft:").unwrap_or(s);
            if let Some(sound) = Sound::from_name(name) {
                IdOr::Id(sound)
            } else {
                IdOr::Value(SoundEvent {
                    sound_name: s.to_string(),
                    range: None,
                })
            }
        } else if let Some(c) = data.extract_compound() {
            let sound_name = c.get_string("sound_id")?.to_string();
            let range = c.get_float("range");
            IdOr::Value(SoundEvent { sound_name, range })
        } else {
            return None;
        };
        Some(Self { sound })
    }
}
impl DataComponentImpl for BreakSoundImpl {
    fn write_data(&self) -> NbtTag {
        match &self.sound {
            IdOr::Id(sound) => NbtTag::String(format!("minecraft:{}", sound.to_name()).into()),
            IdOr::Value(event) => {
                let mut compound = NbtCompound::new();
                compound.put_string("sound_id", event.sound_name.clone());
                if let Some(range) = event.range {
                    compound.put_float("range", range);
                }
                NbtTag::Compound(compound)
            }
        }
    }
    fn get_hash(&self) -> i32 {
        get_idor_hash(&self.sound) as i32
    }
    default_impl!(BreakSound);
}

#[derive(Clone, Debug, PartialEq)]
pub struct SoundEvent {
    pub sound_name: String,
    pub range: Option<f32>,
}
impl std::hash::Hash for SoundEvent {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.sound_name.hash(state);
        if let Some(val) = self.range {
            true.hash(state);
            unsafe { (*(&raw const val).cast::<u32>()).hash(state) };
        } else {
            false.hash(state);
        }
    }
}
impl SoundEvent {
    pub const fn new(sound_name: String, range: Option<f32>) -> Self {
        Self { sound_name, range }
    }
}
