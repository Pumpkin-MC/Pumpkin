//! Java item components in the aux value and NBT layout of Bedrock items.

use pumpkin_data::{
    Enchantment,
    bedrock_creative::CreativeEntry,
    data_component_impl::{
        DataComponentImpl, DyedColorImpl, EnchantmentGlintOverrideImpl, EnchantmentsImpl,
        ItemNameImpl, LoreImpl, PotionContentsImpl, RepairCostImpl, StoredEnchantmentsImpl,
        TrimImpl,
    },
    item::{BedrockItem, Item, JavaToBedrockItemMapping},
    item_stack::ItemStack,
    potion::Potion,
};
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_util::{text::TextComponent, translation::Locale};
use std::borrow::Cow;

/// The Java names of the enchantments in the order of their Bedrock ids.
const ENCHANTMENTS: [&str; 42] = [
    "protection",
    "fire_protection",
    "feather_falling",
    "blast_protection",
    "projectile_protection",
    "thorns",
    "respiration",
    "depth_strider",
    "aqua_affinity",
    "sharpness",
    "smite",
    "bane_of_arthropods",
    "knockback",
    "fire_aspect",
    "looting",
    "efficiency",
    "silk_touch",
    "unbreaking",
    "fortune",
    "power",
    "punch",
    "flame",
    "infinity",
    "luck_of_the_sea",
    "lure",
    "frost_walker",
    "mending",
    "binding_curse",
    "vanishing_curse",
    "impaling",
    "riptide",
    "loyalty",
    "channeling",
    "multishot",
    "piercing",
    "quick_charge",
    "soul_speed",
    "swift_sneak",
    "wind_burst",
    "density",
    "breach",
    "lunge",
];

/// The Java names and Bedrock ids of the potions. Bedrock has no potion of luck.
const POTIONS: [(&str, u8); 47] = [
    ("water", 0),
    ("mundane", 1),
    ("thick", 3),
    ("awkward", 4),
    ("night_vision", 5),
    ("long_night_vision", 6),
    ("invisibility", 7),
    ("long_invisibility", 8),
    ("leaping", 9),
    ("long_leaping", 10),
    ("strong_leaping", 11),
    ("fire_resistance", 12),
    ("long_fire_resistance", 13),
    ("swiftness", 14),
    ("long_swiftness", 15),
    ("strong_swiftness", 16),
    ("slowness", 17),
    ("long_slowness", 18),
    ("water_breathing", 19),
    ("long_water_breathing", 20),
    ("healing", 21),
    ("strong_healing", 22),
    ("harming", 23),
    ("strong_harming", 24),
    ("poison", 25),
    ("long_poison", 26),
    ("strong_poison", 27),
    ("regeneration", 28),
    ("long_regeneration", 29),
    ("strong_regeneration", 30),
    ("strength", 31),
    ("long_strength", 32),
    ("strong_strength", 33),
    ("weakness", 34),
    ("long_weakness", 35),
    ("turtle_master", 37),
    ("long_turtle_master", 38),
    ("strong_turtle_master", 39),
    ("slow_falling", 40),
    ("long_slow_falling", 41),
    ("strong_slowness", 42),
    ("wind_charged", 43),
    ("weaving", 44),
    ("oozing", 45),
    ("infested", 46),
    ("freezing", 47),
    ("long_freezing", 48),
];

/// Bedrock fishing rods last six times as long as Java ones.
const FISHING_ROD_DAMAGE_SCALE: i32 = 6;

/// The Bedrock id of an enchantment, or `None` if only Java has it.
fn enchantment_id(enchantment: &Enchantment) -> Option<u8> {
    let java_name = enchantment.name.trim_start_matches("minecraft:");
    ENCHANTMENTS
        .iter()
        .position(|name| *name == java_name)
        .map(|id| id as u8)
}

fn potion_id(stack: &ItemStack) -> Option<u8> {
    let id = stack
        .get_data_component::<PotionContentsImpl>()?
        .potion_id?;
    let potion = Potion::from_id(u8::try_from(id).ok()?)?;
    POTIONS
        .iter()
        .find(|(name, _)| *name == potion.name)
        .map(|(_, id)| *id)
}

/// The aux value of a stack, which holds the potion type or the color of some items.
#[must_use]
pub fn item_aux_value(stack: &ItemStack, mapping: &JavaToBedrockItemMapping) -> u32 {
    let item = stack.item;
    if item == &Item::POTION || item == &Item::SPLASH_POTION || item == &Item::LINGERING_POTION {
        potion_id(stack).unwrap_or(0).into()
    } else if item == &Item::TIPPED_ARROW {
        // 0 is the plain arrow.
        potion_id(stack).map_or(0, |id| u32::from(id) + 1)
    } else {
        mapping.bedrock_data
    }
}

/// The damage of a stack on the durability scale of Bedrock.
#[must_use]
pub fn item_damage(stack: &ItemStack) -> i32 {
    let damage = stack.get_damage();
    if stack.item == &Item::FISHING_ROD {
        damage.saturating_mul(FISHING_ROD_DAMAGE_SCALE)
    } else {
        damage
    }
}

/// A component set on the stack itself. Bedrock knows the defaults of an item on its own.
fn changed_component<T: DataComponentImpl + 'static>(stack: &ItemStack) -> Option<&T> {
    stack
        .patch
        .iter()
        .any(|(id, _)| *id == T::get_enum())
        .then(|| stack.get_data_component())
        .flatten()
}

/// Converts a text the client shows in italics unless a code resets it.
fn styled_text(text: &TextComponent, default_color: &str) -> String {
    let legacy = text.0.to_bedrock_legacy(Locale::EnUs);
    if text.0.style.italic == Some(false) {
        let color = if text.0.style.color.is_none() {
            default_color
        } else {
            ""
        };
        format!("§r{color}{legacy}")
    } else {
        legacy
    }
}

/// The name shown instead of the regular item name.
#[must_use]
#[expect(deprecated, reason = "the translation key is only known at runtime")]
pub fn item_custom_name(stack: &ItemStack) -> Option<String> {
    if let Some(name) = stack.get_custom_name() {
        return Some(styled_text(name, ""));
    }
    let name = changed_component::<ItemNameImpl>(stack)?;
    let name = TextComponent::translate(name.name.clone(), []);
    Some(format!("§r{}", name.0.to_bedrock_legacy(Locale::EnUs)))
}

fn lore_line(line: &TextComponent) -> String {
    let line = styled_text(line, "§5");
    // The client would parse such a line as JSON.
    if line.starts_with('{') {
        format!("§5{line}")
    } else {
        line
    }
}

/// The NBT of an enchantment list entry.
fn enchantment_nbt(id: u8, level: i32) -> NbtTag {
    let mut tag = NbtCompound::new();
    tag.put_short("id", id.into());
    tag.put_short("lvl", level.clamp(0, i16::MAX.into()) as i16);
    NbtTag::Compound(tag)
}

/// The components of a stack in the Bedrock NBT layout.
// TODO: Also map fireworks, banner patterns, books, charged crossbows and container contents.
#[must_use]
pub fn item_nbt(stack: &ItemStack) -> NbtCompound {
    let mut root = NbtCompound::new();
    let mut lore = Vec::new();

    let enchantments = stack
        .get_data_component::<EnchantmentsImpl>()
        .map(|enchantments| &enchantments.enchantment);
    let stored = stack
        .get_data_component::<StoredEnchantmentsImpl>()
        .map(|enchantments| &enchantments.enchantment);
    let mut enchanted = Vec::new();
    for (enchantment, level) in enchantments
        .into_iter()
        .chain(stored)
        .flat_map(|e| e.iter())
    {
        if let Some(id) = enchantment_id(enchantment) {
            enchanted.push(enchantment_nbt(id, *level));
        } else {
            let name = enchantment.get_fullname(*level);
            lore.push(format!("§r{}", name.0.to_bedrock_legacy(Locale::EnUs)));
        }
    }
    let glint =
        changed_component::<EnchantmentGlintOverrideImpl>(stack).is_some_and(|glint| glint.glint);
    // An empty list only adds the glint.
    if !enchanted.is_empty() || !lore.is_empty() || glint {
        root.put_list("ench", enchanted);
    }

    if let Some(component) = stack.get_data_component::<LoreImpl>() {
        lore.extend(component.lines.iter().map(lore_line));
    }
    let name = item_custom_name(stack);
    if name.is_some() || !lore.is_empty() {
        let mut display = NbtCompound::new();
        if let Some(name) = name {
            display.put_string("Name", name);
        }
        if !lore.is_empty() {
            let lines = lore.into_iter().map(|line| NbtTag::String(line.into()));
            display.put_list("Lore", lines.collect());
        }
        root.put_compound("display", display);
    }

    let damage = item_damage(stack);
    if damage != 0 {
        root.put_int("Damage", damage);
    }
    if let Some(cost) = stack.get_data_component::<RepairCostImpl>()
        && cost.cost != 0
    {
        root.put_int("RepairCost", cost.cost);
    }
    if stack.is_unbreakable() {
        root.put_byte("Unbreakable", 1);
    }
    if let Some(color) = stack.get_data_component::<DyedColorImpl>() {
        root.put_int("customColor", color.rgb);
    }
    if let Some(trim) = stack.get_data_component::<TrimImpl>()
        && let (Some(material), Some(pattern)) = (trim.material_enum(), trim.pattern_enum())
    {
        let mut tag = NbtCompound::new();
        tag.put_string("Material", material.to_name().to_string());
        tag.put_string("Pattern", pattern.to_name().to_string());
        root.put_compound("Trim", tag);
    }
    root
}

/// The NBT of an entry in the Bedrock creative inventory.
#[must_use]
pub fn creative_nbt(entry: &CreativeEntry) -> NbtCompound {
    let mut root = NbtCompound::new();
    if let Some((id, level)) = entry.enchantment {
        root.put_list("ench", vec![enchantment_nbt(id, level.into())]);
    }
    root
}

/// The Java stack of an entry in the Bedrock creative inventory.
#[must_use]
pub fn creative_stack(entry: &CreativeEntry) -> Option<ItemStack> {
    let (item_id, aux_value) = (entry.item_id, entry.item_aux_value);
    let potion_item = if item_id == BedrockItem::POTION.id {
        Some((&Item::POTION, aux_value))
    } else if item_id == BedrockItem::SPLASH_POTION.id {
        Some((&Item::SPLASH_POTION, aux_value))
    } else if item_id == BedrockItem::LINGERING_POTION.id {
        Some((&Item::LINGERING_POTION, aux_value))
    } else if item_id == BedrockItem::ARROW.id && aux_value > 0 {
        Some((&Item::TIPPED_ARROW, aux_value - 1))
    } else {
        None
    };
    if let Some((item, bedrock_id)) = potion_item {
        // Bedrock also has a long mundane potion.
        let bedrock_id = if bedrock_id == 2 { 1 } else { bedrock_id };
        let (name, _) = POTIONS
            .iter()
            .find(|(_, id)| u32::from(*id) == bedrock_id)?;
        let mut stack = ItemStack::new(1, item);
        stack.set_data_component(PotionContentsImpl {
            potion_id: Some(Potion::from_name(name)?.id.into()),
            custom_color: None,
            custom_effects: Vec::new(),
            custom_name: None,
        });
        return Some(stack);
    }

    let mapping = JavaToBedrockItemMapping::from_bedrock(item_id, aux_value)?;
    let mut stack = ItemStack::new(1, mapping.java_item);
    if let Some((id, level)) = entry.enchantment {
        let enchantment = Enchantment::from_name(ENCHANTMENTS.get(usize::from(id))?)?;
        stack.set_data_component(StoredEnchantmentsImpl {
            enchantment: Cow::Owned(vec![(enchantment, level.into())]),
        });
    }
    Some(stack)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        bedrock::network_item::{NetworkItemDescriptor, NetworkItemStackDescriptor},
        serial::{PacketRead, PacketWrite},
    };
    use pumpkin_data::{
        bedrock_creative::CREATIVE_ENTRIES, trim_material::TrimMaterial, trim_pattern::TrimPattern,
    };

    fn sent(stack: &ItemStack) -> NetworkItemDescriptor {
        let mut encoded = Vec::new();
        NetworkItemStackDescriptor::from(stack)
            .write(&mut encoded)
            .unwrap();
        NetworkItemDescriptor::read(&mut encoded.as_slice()).unwrap()
    }

    #[test]
    fn every_enchantment_and_potion_is_known() {
        let missing: Vec<_> = Enchantment::all()
            .filter(|enchantment| enchantment_id(enchantment).is_none())
            .map(|enchantment| enchantment.name)
            .collect();
        assert_eq!(missing, ["minecraft:sweeping_edge"]);
        assert!(
            ENCHANTMENTS
                .iter()
                .all(|name| Enchantment::from_name(name).is_some())
        );

        let missing: Vec<_> = (0..=u8::MAX)
            .filter_map(Potion::from_id)
            .filter(|potion| !POTIONS.iter().any(|(name, _)| *name == potion.name))
            .map(|potion| potion.name)
            .collect();
        assert_eq!(missing, ["luck"]);
        assert!(
            POTIONS
                .iter()
                .all(|(name, _)| Potion::from_name(name).is_some())
        );
    }

    #[test]
    fn components_reach_the_client() {
        let mut stack = ItemStack::new(1, &Item::DIAMOND_CHESTPLATE);
        assert_eq!(NetworkItemStackDescriptor::from(&stack).extra_data, [0; 10]);

        let mut upright = TextComponent::text("upright");
        upright.0.style.italic = Some(false);
        stack.set_custom_name("Shell".to_string());
        stack.set_lore(vec![TextComponent::text("plain"), upright]);
        stack.add_enchantment(&Enchantment::MENDING, 1);
        stack.set_damage(300);
        stack.set_data_component(TrimImpl::new(TrimMaterial::Gold, TrimPattern::Coast));

        let nbt = sent(&stack).nbt_data;
        let display = nbt.get_compound("display").unwrap();
        assert_eq!(display.get_string("Name"), Some("Shell"));
        assert_eq!(
            display.get_list("Lore").unwrap(),
            [
                NbtTag::String("plain".into()),
                NbtTag::String("§r§5upright".into())
            ]
        );
        assert_eq!(nbt.get_list("ench").unwrap(), [enchantment_nbt(26, 1)]);
        assert_eq!(nbt.get_int("Damage"), Some(300));
        let trim = nbt.get_compound("Trim").unwrap();
        assert_eq!(trim.get_string("Material"), Some("gold"));
        assert_eq!(trim.get_string("Pattern"), Some("coast"));
    }

    #[test]
    fn default_components_send_no_nbt() {
        for id in 0..=u16::MAX {
            let Some(item) = Item::from_id(id) else {
                continue;
            };
            let nbt = item_nbt(&ItemStack::new(1, item));
            assert!(nbt.is_empty(), "{}: {nbt:?}", item.registry_key);
        }
    }

    #[test]
    fn user_data_is_fixed_width_little_endian() {
        let mut stack = ItemStack::new(1, &Item::DIAMOND_SWORD);
        stack.set_damage(5);
        let expected = b"\xff\xff\x01\x0a\0\0\x03\x06\0Damage\x05\0\0\0\0\0\0\0\0\0\0\0\0";
        assert_eq!(
            NetworkItemStackDescriptor::from(&stack).extra_data,
            expected
        );
    }

    #[test]
    fn creative_potions_and_books_survive_the_way_to_java_and_back() {
        for entry in CREATIVE_ENTRIES {
            let is_potion = [
                BedrockItem::POTION.id,
                BedrockItem::SPLASH_POTION.id,
                BedrockItem::LINGERING_POTION.id,
                BedrockItem::ARROW.id,
            ]
            .contains(&entry.item_id);
            if !is_potion && entry.enchantment.is_none() {
                continue;
            }
            let stack = creative_stack(entry);
            // Bedrock has a potion of decay, Java does not.
            let decay = if entry.item_id == BedrockItem::ARROW.id {
                37
            } else {
                36
            };
            if is_potion && entry.item_aux_value == decay {
                assert!(stack.is_none());
                continue;
            }
            let sent = sent(&stack.unwrap());
            assert_eq!(sent.id.0, i32::from(entry.item_id));
            if !is_potion || entry.item_aux_value != 2 {
                assert_eq!(sent.aux_value.0, entry.item_aux_value);
            }
            if let Some((id, level)) = entry.enchantment {
                let list = sent.nbt_data.get_list("ench").unwrap();
                assert_eq!(list, [enchantment_nbt(id, level.into())]);
            }
        }
    }
}
