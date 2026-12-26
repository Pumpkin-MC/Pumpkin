use super::dynamic_registry_loader::json_to_nbt_tag;
use super::tag_loader::DynamicTagEntry;
use pumpkin_data::{
    data_component::DataComponent,
    data_component_impl::{ConsumeEffect, IdOr, StatusEffectInstance, TrimImpl, get_optional_idor},
    effect::StatusEffect,
    item::Item,
    item_stack::{ItemStack, MAX_NBT_COUNT},
    recipes::RecipeCategoryTypes,
    tag::{RegistryKey, get_tag_ids},
    trim_pattern::TrimPattern,
};
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_protocol::codec::recipe::{
    DynamicRecipe, OwnedBrewingRecipe, OwnedCookingRecipe, OwnedCookingRecipeType,
    OwnedCraftingRecipe, OwnedRecipeIngredient, OwnedRecipeResult, OwnedSmithingTransformRecipe,
    OwnedSmithingTrimRecipe, OwnedSpecialCraftingRecipe, OwnedStonecutterRecipe,
};
use pumpkin_util::{identifier::Identifier, text::color::ARGBColor};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

pub fn parse_recipe(namespace: &str, name: &str, json_str: &str) -> Option<DynamicRecipe> {
    let value: Value = serde_json::from_str(json_str).ok()?;
    let recipe_id = format!("{namespace}:{name}");
    let raw_type = value.get("type")?.as_str()?;
    let recipe_type = raw_type.strip_prefix("minecraft:").unwrap_or(raw_type);

    match recipe_type {
        "crafting_shaped" => parse_shaped(recipe_id, &value).map(DynamicRecipe::Crafting),
        "crafting_shapeless" => parse_shapeless(recipe_id, &value).map(DynamicRecipe::Crafting),
        "crafting_transmute" => parse_transmute(recipe_id, &value).map(DynamicRecipe::Crafting),
        "crafting_dye" => parse_dye(recipe_id, &value).map(DynamicRecipe::Crafting),
        "crafting_decorated_pot" => {
            parse_decorated_pot(recipe_id, &value).map(DynamicRecipe::Crafting)
        }
        "crafting_imbue" => parse_imbue(recipe_id, &value).map(DynamicRecipe::Crafting),
        "stonecutting" => parse_stonecutting(recipe_id, &value).map(DynamicRecipe::Stonecutting),
        "smithing_transform" => {
            parse_smithing_transform(recipe_id, &value).map(DynamicRecipe::SmithingTransform)
        }
        "smithing_trim" => parse_smithing_trim(recipe_id, &value).map(DynamicRecipe::SmithingTrim),
        s if s.starts_with("crafting_special_") => {
            let category = parse_category(value.get("category"));
            Some(DynamicRecipe::SpecialCrafting(OwnedSpecialCraftingRecipe {
                recipe_id,
                category,
            }))
        }
        "smelting" => parse_cooking(recipe_id, &value, 200)
            .map(|c| DynamicRecipe::Cooking(OwnedCookingRecipeType::Smelting(c))),
        "blasting" => parse_cooking(recipe_id, &value, 100)
            .map(|c| DynamicRecipe::Cooking(OwnedCookingRecipeType::Blasting(c))),
        "smoking" => parse_cooking(recipe_id, &value, 100)
            .map(|c| DynamicRecipe::Cooking(OwnedCookingRecipeType::Smoking(c))),
        "campfire_cooking" => parse_cooking(recipe_id, &value, 600)
            .map(|c| DynamicRecipe::Cooking(OwnedCookingRecipeType::CampfireCooking(c))),
        "brewing" => parse_brewing(recipe_id, &value).map(DynamicRecipe::Brewing),
        _ => None,
    }
}

fn normalize_id(id: &str) -> String {
    if id.contains(':') {
        id.to_string()
    } else {
        format!("minecraft:{id}")
    }
}

fn parse_ingredient(value: &Value) -> Option<OwnedRecipeIngredient> {
    match value {
        Value::String(s) => Some(OwnedRecipeIngredient::Simple(normalize_id(s))),
        Value::Object(map) => map
            .get("tag")
            .and_then(Value::as_str)
            .map(|tag| OwnedRecipeIngredient::Tagged(normalize_id(tag)))
            .or_else(|| {
                map.get("item")
                    .and_then(Value::as_str)
                    .map(|item| OwnedRecipeIngredient::Simple(normalize_id(item)))
            }),
        Value::Array(arr) => {
            let mut ids = Vec::new();
            for item in arr {
                if let Some(s) = item.as_str() {
                    ids.push(normalize_id(s));
                } else if let Some(obj_item) = item.get("item").and_then(Value::as_str) {
                    ids.push(normalize_id(obj_item));
                }
            }
            if ids.is_empty() {
                None
            } else {
                Some(OwnedRecipeIngredient::OneOf(ids))
            }
        }
        _ => None,
    }
}

fn parse_result(value: &Value) -> Option<OwnedRecipeResult> {
    match value {
        Value::String(s) => Some(OwnedRecipeResult {
            item_id: normalize_id(s),
            count: 1,
        }),
        Value::Object(map) => {
            let id = map
                .get("id")
                .or_else(|| map.get("item"))
                .and_then(Value::as_str)?;
            let count = map
                .get("count")
                .and_then(Value::as_u64)
                .unwrap_or(1)
                .min(99) as u8;
            Some(OwnedRecipeResult {
                item_id: normalize_id(id),
                count,
            })
        }
        _ => None,
    }
}

fn parse_category(value: Option<&Value>) -> RecipeCategoryTypes {
    let Some(val) = value.and_then(Value::as_str) else {
        return RecipeCategoryTypes::Misc;
    };
    match val.to_ascii_lowercase().as_str() {
        "equipment" => RecipeCategoryTypes::Equipment,
        "building" => RecipeCategoryTypes::Building,
        "redstone" | "restone" => RecipeCategoryTypes::Restone,
        "food" => RecipeCategoryTypes::Food,
        "blocks" => RecipeCategoryTypes::Blocks,
        _ => RecipeCategoryTypes::Misc,
    }
}

/// Vanilla `ShapedRecipePattern.MAX_SIZE`.
const MAX_SIZE: usize = 3;

/// Vanilla `ShapedRecipePattern.shrink`. Returns `None` for patterns vanilla rejects: more than
/// three rows or columns, rows of different widths, or no ingredients.
fn shrink(pattern: &[&str]) -> Option<Vec<String>> {
    if pattern.len() > MAX_SIZE {
        return None;
    }
    let rows: Vec<Vec<char>> = pattern.iter().map(|row| row.chars().collect()).collect();
    let width = rows.first()?.len();
    if width > MAX_SIZE || rows.iter().any(|row| row.len() != width) {
        return None;
    }

    let is_filled = |c: &char| *c != ' ';
    let top = rows.iter().position(|row| row.iter().any(is_filled))?;
    let bottom = rows.iter().rposition(|row| row.iter().any(is_filled))?;
    let left = rows
        .iter()
        .filter_map(|row| row.iter().position(is_filled))
        .min()?;
    let right = rows
        .iter()
        .filter_map(|row| row.iter().rposition(is_filled))
        .max()?;
    Some(
        rows[top..=bottom]
            .iter()
            .map(|row| row[left..=right].iter().collect())
            .collect(),
    )
}

fn parse_shaped(recipe_id: String, value: &Value) -> Option<OwnedCraftingRecipe> {
    let pattern = value
        .get("pattern")?
        .as_array()?
        .iter()
        .map(Value::as_str)
        .collect::<Option<Vec<_>>>()?;
    let pattern = shrink(&pattern)?;

    let key_map = value.get("key")?.as_object()?;
    let mut key = Vec::new();
    for (k, v) in key_map {
        let ch = k.chars().next()?;
        let ingredient = parse_ingredient(v)?;
        key.push((ch, ingredient));
    }

    let result = parse_result(value.get("result")?)?;
    let category = parse_category(value.get("category"));
    let group = value
        .get("group")
        .and_then(Value::as_str)
        .map(ToString::to_string);
    let show_notification = value
        .get("show_notification")
        .and_then(Value::as_bool)
        .unwrap_or(true);

    Some(OwnedCraftingRecipe::Shaped {
        recipe_id: Some(recipe_id),
        category,
        group,
        show_notification,
        key,
        pattern,
        result,
    })
}

fn parse_shapeless(recipe_id: String, value: &Value) -> Option<OwnedCraftingRecipe> {
    let ingredients_arr = value.get("ingredients")?.as_array()?;
    let mut ingredients = Vec::new();
    for ing_val in ingredients_arr {
        ingredients.push(parse_ingredient(ing_val)?);
    }

    let result = parse_result(value.get("result")?)?;
    let category = parse_category(value.get("category"));
    let group = value
        .get("group")
        .and_then(Value::as_str)
        .map(ToString::to_string);

    Some(OwnedCraftingRecipe::Shapeless {
        recipe_id: Some(recipe_id),
        category,
        group,
        ingredients,
        result,
    })
}

fn parse_cooking(
    recipe_id: String,
    value: &Value,
    default_cooking_time: i32,
) -> Option<OwnedCookingRecipe> {
    let ingredient = parse_ingredient(value.get("ingredient")?)?;
    let result = parse_result(value.get("result")?)?;
    let category = parse_category(value.get("category"));
    let group = value
        .get("group")
        .and_then(Value::as_str)
        .map(ToString::to_string);
    let cooking_time = value
        .get("cookingtime")
        .and_then(Value::as_i64)
        .map_or(default_cooking_time, |t| t as i32);
    let experience = value
        .get("experience")
        .and_then(Value::as_f64)
        .map_or(0.0, |e| e as f32);

    Some(OwnedCookingRecipe {
        recipe_id,
        category,
        group,
        ingredient,
        cooking_time,
        experience,
        result,
    })
}

fn parse_brewing(recipe_id: String, value: &Value) -> Option<OwnedBrewingRecipe> {
    let input = value.get("input")?;
    let input_item = normalize_id(input.get("item")?.as_str()?);
    let input_potion = input
        .get("potion_contents")
        .and_then(|pc| pc.get("potions").or_else(|| pc.get("potion")))
        .and_then(Value::as_str)
        .map(normalize_id);

    let reagent = normalize_id(value.get("reagent")?.get("item")?.as_str()?);

    let output = value.get("output")?;
    let output_item = normalize_id(output.get("id").or_else(|| output.get("item"))?.as_str()?);
    let output_potion = output
        .get("components")
        .and_then(|c| c.get("minecraft:potion_contents"))
        .and_then(|pc| pc.get("potion"))
        .and_then(Value::as_str)
        .map(normalize_id);

    Some(OwnedBrewingRecipe {
        recipe_id,
        input_item,
        input_potion,
        reagent,
        output_item,
        output_potion,
    })
}

fn parse_transmute(recipe_id: String, value: &Value) -> Option<OwnedCraftingRecipe> {
    let category = parse_category(value.get("category"));
    let group = value
        .get("group")
        .and_then(Value::as_str)
        .map(ToString::to_string);
    let input = parse_ingredient(value.get("input")?)?;
    let material = parse_ingredient(value.get("material")?)?;
    let result = parse_result(value.get("result")?).unwrap_or(OwnedRecipeResult {
        item_id: "minecraft:filled_map".to_string(),
        count: 1,
    });
    Some(OwnedCraftingRecipe::Shapeless {
        recipe_id: Some(recipe_id),
        category,
        group,
        ingredients: vec![input, material],
        result,
    })
}

fn parse_dye(recipe_id: String, value: &Value) -> Option<OwnedCraftingRecipe> {
    let category = parse_category(value.get("category"));
    let group = value
        .get("group")
        .and_then(Value::as_str)
        .map(ToString::to_string);
    let target = parse_ingredient(value.get("target")?)?;
    let dye = parse_ingredient(value.get("dye")?)?;
    let result = parse_result(value.get("result")?)?;
    Some(OwnedCraftingRecipe::Shapeless {
        recipe_id: Some(recipe_id),
        category,
        group,
        ingredients: vec![target, dye],
        result,
    })
}

fn parse_decorated_pot(recipe_id: String, value: &Value) -> Option<OwnedCraftingRecipe> {
    let category = parse_category(value.get("category"));
    let group = value
        .get("group")
        .and_then(Value::as_str)
        .map(ToString::to_string);
    let back = parse_ingredient(value.get("back")?)?;
    let left = parse_ingredient(value.get("left")?)?;
    let right = parse_ingredient(value.get("right")?)?;
    let front = parse_ingredient(value.get("front")?)?;
    let result = parse_result(value.get("result")?)?;
    Some(OwnedCraftingRecipe::Shaped {
        recipe_id: Some(recipe_id),
        category,
        group,
        show_notification: true,
        key: vec![('B', back), ('L', left), ('R', right), ('F', front)],
        pattern: vec![" B ".to_string(), "L R".to_string(), " F ".to_string()],
        result,
    })
}

fn parse_imbue(recipe_id: String, value: &Value) -> Option<OwnedCraftingRecipe> {
    let category = parse_category(value.get("category"));
    let group = value
        .get("group")
        .and_then(Value::as_str)
        .map(ToString::to_string);
    let material = parse_ingredient(value.get("material")?)?;
    let source = parse_ingredient(value.get("source")?)?;
    let result = parse_result(value.get("result")?)?;
    Some(OwnedCraftingRecipe::Shaped {
        recipe_id: Some(recipe_id),
        category,
        group,
        show_notification: true,
        key: vec![('#', material), ('X', source)],
        pattern: vec!["###".to_string(), "#X#".to_string(), "###".to_string()],
        result,
    })
}

fn parse_stonecutting(recipe_id: String, value: &Value) -> Option<OwnedStonecutterRecipe> {
    let group = value
        .get("group")
        .and_then(Value::as_str)
        .map(ToString::to_string);
    let ingredient = parse_ingredient(value.get("ingredient")?)?;
    let result = parse_result(value.get("result")?)?;
    Some(OwnedStonecutterRecipe {
        recipe_id,
        group,
        ingredient,
        result,
    })
}

fn parse_smithing_ingredient(value: &Value) -> Option<OwnedRecipeIngredient> {
    let item_id = |value: &Value| {
        let id = value.as_str().or_else(|| value.get("item")?.as_str())?;
        (Item::from_registry_key(id)? != &Item::AIR).then(|| normalize_id(id))
    };
    if let Some(tag) = value
        .as_str()
        .and_then(|id| id.strip_prefix('#'))
        .or_else(|| value.get("tag")?.as_str())
    {
        return Some(OwnedRecipeIngredient::Tagged(normalize_id(tag)));
    }
    if let Some(items) = value.as_array() {
        let ids = items.iter().map(item_id).collect::<Option<Vec<_>>>()?;
        return (!ids.is_empty()).then_some(OwnedRecipeIngredient::OneOf(ids));
    }
    item_id(value).map(OwnedRecipeIngredient::Simple)
}

struct SmithingTagResolver<'a> {
    tags: Option<&'a HashMap<String, DynamicTagEntry>>,
    dependencies: HashMap<String, HashSet<String>>,
    cache: HashMap<String, Option<Vec<String>>>,
}

impl<'a> SmithingTagResolver<'a> {
    fn new(tags: Option<&'a HashMap<String, DynamicTagEntry>>) -> Self {
        fn reaches(
            dependencies: &HashMap<String, HashSet<String>>,
            from: &str,
            target: &str,
        ) -> bool {
            let mut pending = vec![from];
            let mut visited = HashSet::new();
            while let Some(tag) = pending.pop() {
                if tag == target {
                    return true;
                }
                if visited.insert(tag) {
                    pending.extend(
                        dependencies
                            .get(tag)
                            .into_iter()
                            .flatten()
                            .map(String::as_str),
                    );
                }
            }
            false
        }

        let mut dependencies = HashMap::<String, HashSet<String>>::new();
        if let Some(tags) = tags {
            let mut ordered: Vec<_> = tags.iter().collect();
            ordered.sort_unstable_by_key(|(tag, _)| *tag);
            // Vanilla's DependencySorter adds required edges first and rejects cycle-closing edges.
            for required in [true, false] {
                for (tag, entry) in &ordered {
                    for value in &entry.values {
                        if entry.required_values.contains(value) != required {
                            continue;
                        }
                        if let Some(nested) = value.strip_prefix('#') {
                            let nested = normalize_id(nested);
                            if tags.contains_key(&nested) && !reaches(&dependencies, &nested, tag) {
                                dependencies
                                    .entry((*tag).clone())
                                    .or_default()
                                    .insert(nested);
                            }
                        }
                    }
                }
            }
        }
        Self {
            tags,
            dependencies,
            cache: HashMap::new(),
        }
    }

    fn resolve_tag(&mut self, tag: &str) -> Option<Vec<String>> {
        if let Some(items) = self.cache.get(tag) {
            return items.clone();
        }
        let values = self.resolve_values(tag);
        self.cache.insert(tag.to_owned(), values.clone());
        values
    }

    fn resolve_values(&mut self, tag: &str) -> Option<Vec<String>> {
        let tags = self.tags;
        let dynamic = tags.and_then(|tags| tags.get(tag));
        let vanilla = get_tag_ids(RegistryKey::Item, tag);
        let mut values = Vec::new();
        if dynamic.is_none_or(|entry| !entry.replace) {
            values.extend(
                vanilla.into_iter().flatten().filter_map(|id| {
                    Item::from_id(*id).map(|item| normalize_id(item.registry_key))
                }),
            );
        }
        if let Some(entry) = dynamic {
            for id in &entry.values {
                let resolved = id.strip_prefix('#').map_or_else(
                    || {
                        Item::from_registry_key(id)
                            .map(|item| vec![normalize_id(item.registry_key)])
                    },
                    |nested| {
                        let nested = normalize_id(nested);
                        // Static tags are leaves; a rejected dynamic edge must stay missing.
                        if tags.is_some_and(|tags| tags.contains_key(&nested))
                            && !self
                                .dependencies
                                .get(tag)
                                .is_some_and(|edges| edges.contains(&nested))
                        {
                            return None;
                        }
                        self.resolve_tag(&nested)
                    },
                );
                match resolved {
                    Some(items) => values.extend(items),
                    None if entry.required_values.contains(id) => return None,
                    None => {}
                }
            }
        } else if vanilla.is_none() {
            return None;
        }
        values.sort_unstable();
        values.dedup();
        Some(values)
    }
}

// Resolve after every enabled pack has contributed its tags.
pub(super) fn resolve_smithing_tags(
    recipes: &mut Vec<DynamicRecipe>,
    tags: Option<&HashMap<String, DynamicTagEntry>>,
) {
    let mut resolver = SmithingTagResolver::new(tags);
    let mut resolve = |ingredient: &mut OwnedRecipeIngredient| {
        if let OwnedRecipeIngredient::Tagged(tag) = ingredient {
            if let Some(items) = resolver.resolve_tag(tag).filter(|items| !items.is_empty()) {
                *ingredient = OwnedRecipeIngredient::OneOf(items);
            } else {
                return false;
            }
        }
        true
    };

    recipes.retain_mut(|recipe| match recipe {
        DynamicRecipe::SmithingTransform(r) => {
            [r.template.as_mut(), Some(&mut r.base), r.addition.as_mut()]
                .into_iter()
                .flatten()
                .all(&mut resolve)
        }
        DynamicRecipe::SmithingTrim(r) => [&mut r.template, &mut r.base, &mut r.addition]
            .into_iter()
            .all(&mut resolve),
        _ => true,
    });
}

fn normalize_status_effect_id(tag: &mut NbtTag) -> Option<()> {
    let NbtTag::String(id) = tag else {
        return None;
    };
    let normalized = Identifier::parse(id).ok()?.to_string();
    StatusEffect::from_minecraft_name(&normalized)?;
    *id = normalized.into();
    Some(())
}

fn validate_smithing_sound(compound: &NbtCompound) -> Option<()> {
    if let IdOr::Value(sound) = get_optional_idor(compound, "sound")? {
        // A plain name refers to the registry, so only an inline definition may be custom.
        compound.get_compound("sound")?;
        Identifier::parse(&sound.sound_name).ok()?;
    }
    Some(())
}

fn prepare_smithing_consume_effect(effect: &mut NbtTag) -> Option<()> {
    let NbtTag::Compound(fields) = effect else {
        return None;
    };
    let kind = fields.get_string("type")?;
    match kind.strip_prefix("minecraft:").unwrap_or(kind) {
        "apply_effects" => {
            let Some(NbtTag::List(statuses)) = fields.child_tags.get_mut("effects") else {
                return None;
            };
            for status in statuses {
                let NbtTag::Compound(fields) = status else {
                    return None;
                };
                normalize_status_effect_id(fields.child_tags.get_mut("id")?)?;
                StatusEffectInstance::read_data(status)?;
            }
        }
        "remove_effects" => match fields.child_tags.get_mut("effects")? {
            NbtTag::List(ids) => {
                for id in ids {
                    normalize_status_effect_id(id)?;
                }
            }
            // Effect tags are not loaded, and a client disconnects on an unknown one.
            id => normalize_status_effect_id(id)?,
        },
        "play_sound" => validate_smithing_sound(fields)?,
        _ => {}
    }
    // Use the shared decoder after validating any entries it normally skips.
    match ConsumeEffect::read_data(effect)? {
        ConsumeEffect::ApplyEffects((_, probability)) if !(0.0..=1.0).contains(&probability) => {
            None
        }
        ConsumeEffect::TeleportRandomly(diameter) if diameter <= 0.0 => None,
        _ => Some(()),
    }
}

fn prepare_smithing_consumable(compound: &mut NbtCompound) -> Option<()> {
    const DEFAULT_CONSUME_SECONDS: f32 = 1.6;
    if compound.get("consume_seconds").is_none() {
        compound.put_float("consume_seconds", DEFAULT_CONSUME_SECONDS);
    }
    let consume_seconds = compound.get_numeric_float("consume_seconds")?;
    if !consume_seconds.is_finite() || consume_seconds < 0.0 {
        return None;
    }
    if compound.get("animation").is_none() {
        compound.put_string("animation", "eat".into());
    }
    if compound.get("has_consume_particles").is_none() {
        compound.put_bool("has_consume_particles", true);
    }
    compound.get_bool("has_consume_particles")?;
    if compound.get("sound").is_some() {
        validate_smithing_sound(compound)?;
    }
    if let Some(effects) = compound.child_tags.get_mut("on_consume_effects") {
        let NbtTag::List(effects) = effects else {
            return None;
        };
        for effect in effects {
            prepare_smithing_consume_effect(effect)?;
        }
    }
    Some(())
}

/// `ExtraCodecs.RGB_COLOR_CODEC`: a packed int or `[r, g, b]` floats.
fn parse_smithing_rgb_color(color: &Value) -> Option<i32> {
    // `Codec.INT` also takes a float, through `Number.intValue`.
    if color.is_f64() {
        return color
            .as_f64()
            .map(|color| (color % 2f64.powi(32)) as i64 as i32);
    }
    let mut color = color.clone();
    if let Value::Array(channels) = &mut color {
        (channels.len() == 3).then_some(())?;
        channels.push(1.0.into());
    }
    serde_json::from_value::<ARGBColor>(color)
        .ok()
        .map(|color| color.to_argb_int())
}

/// Rejects what vanilla rejects and the NBT reader would skip, shifting later indices.
fn prepare_smithing_custom_model_data(value: &Value, data: &mut NbtCompound) -> Option<()> {
    let list = |name| {
        value
            .get(name)
            .map_or_else(|| Some(&[][..]), |list| list.as_array().map(Vec::as_slice))
    };
    for float in list("floats")? {
        (float.as_f64()? as f32).is_finite().then_some(())?;
    }
    for flag in list("flags")? {
        flag.as_bool()?;
    }
    for string in list("strings")? {
        string.as_str()?;
    }
    if value.get("colors").is_some() {
        let colors = list("colors")?
            .iter()
            .map(|color| parse_smithing_rgb_color(color).map(NbtTag::Int))
            .collect::<Option<_>>()?;
        data.put("colors", NbtTag::List(colors));
    }
    Some(())
}

fn smithing_component<'a>(result: &'a mut NbtTag, key: &str) -> Option<&'a mut NbtCompound> {
    let NbtTag::Compound(result) = result else {
        return None;
    };
    let NbtTag::Compound(components) = result.child_tags.get_mut("components")? else {
        return None;
    };
    let NbtTag::Compound(component) = components.child_tags.get_mut(key)? else {
        return None;
    };
    Some(component)
}

fn parse_smithing_result(value: &Value) -> Option<ItemStack> {
    if let Some(count) = value.get("count") {
        let count = u8::try_from(count.as_u64()?).ok()?;
        if !(1..=MAX_NBT_COUNT).contains(&count) {
            return None;
        }
    }
    let mut result_nbt = json_to_nbt_tag(value);
    if let NbtTag::Compound(result) = &mut result_nbt
        && result.get("id").is_none()
        && let Some(item) = value.get("item").and_then(Value::as_str)
    {
        result.put_string("id", item.to_owned());
    }
    if let Some(components) = value.get("components") {
        for (key, value) in components.as_object()? {
            let component = DataComponent::try_from_name(key.trim_start_matches('!'))?;
            if !component.is_persistent() {
                return None;
            }
            if key.starts_with('!') {
                if !value.as_object()?.is_empty() {
                    return None;
                }
                continue;
            }
            // Validate before the NBT reader narrows max_stack_size to u8.
            match component {
                DataComponent::MaxStackSize
                    if !(1..=u64::from(MAX_NBT_COUNT)).contains(&value.as_u64()?) =>
                {
                    return None;
                }
                DataComponent::MaxDamage if value.as_u64()? == 0 => return None,
                DataComponent::Damage if value.as_i64()? < 0 => return None,
                DataComponent::Consumable => {
                    prepare_smithing_consumable(smithing_component(&mut result_nbt, key)?)?;
                }
                DataComponent::CustomModelData => {
                    let data = smithing_component(&mut result_nbt, key)?;
                    prepare_smithing_custom_model_data(value, data)?;
                }
                _ => {}
            }
        }
    }
    let result = ItemStack::read_item_stack_template(&result_nbt)?;
    if let Some(trim) = result.get_data_component::<TrimImpl>() {
        trim.pattern_enum()?;
        trim.material_enum()?;
    }
    Some(result)
}

fn parse_smithing_transform(
    recipe_id: String,
    value: &Value,
) -> Option<OwnedSmithingTransformRecipe> {
    let template = match value.get("template") {
        Some(value) => Some(parse_smithing_ingredient(value)?),
        None => None,
    };
    let base = parse_smithing_ingredient(value.get("base")?)?;
    let addition = match value.get("addition") {
        Some(value) => Some(parse_smithing_ingredient(value)?),
        None => None,
    };
    let result = parse_smithing_result(value.get("result")?)?;
    Some(OwnedSmithingTransformRecipe {
        recipe_id,
        template,
        base,
        addition,
        result,
    })
}

fn parse_smithing_trim(recipe_id: String, value: &Value) -> Option<OwnedSmithingTrimRecipe> {
    let template = parse_smithing_ingredient(value.get("template")?)?;
    let base = parse_smithing_ingredient(value.get("base")?)?;
    let addition = parse_smithing_ingredient(value.get("addition")?)?;
    let pattern = TrimPattern::from_name(value.get("pattern")?.as_str()?)?;
    Some(OwnedSmithingTrimRecipe {
        recipe_id,
        template,
        base,
        addition,
        pattern,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smithing_rejects_invalid_result_components() {
        for size in [0, 100, 257] {
            let recipe = serde_json::json!({
                "type": "smithing_transform", "base": "stick",
                "result": {"id": "oak_planks", "components": {"minecraft:max_stack_size": size}}
            });
            assert!(parse_recipe("test", "bad_size", &recipe.to_string()).is_none());
        }
        for (reach, valid) in [(64, true), (65, false)] {
            let result = serde_json::json!({
                "id": "stick", "components": {"minecraft:attack_range": {"max_reach": reach}}
            });
            assert_eq!(parse_smithing_result(&result).is_some(), valid, "{reach}");
        }
    }

    #[test]
    fn smithing_preserves_custom_model_data_floats() {
        use pumpkin_data::data_component_impl::CustomModelDataImpl;

        let result = serde_json::json!({
            "id": "oak_planks",
            "components": {"minecraft:custom_model_data": {"floats": [1.5, 2]}}
        });
        let stack = parse_smithing_result(&result).expect("valid smithing output");
        let model = stack
            .get_data_component::<CustomModelDataImpl>()
            .expect("custom model data");
        assert_eq!(model.floats, [1.5, 2.0]);
    }

    #[test]
    fn smithing_reads_custom_model_data_like_vanilla() {
        use pumpkin_data::data_component_impl::CustomModelDataImpl;

        let parse = |data: serde_json::Value| {
            parse_smithing_result(&serde_json::json!({
                "id": "oak_planks",
                "components": {"minecraft:custom_model_data": data}
            }))
        };
        for data in [
            serde_json::json!({"flags": [true, "x", false]}),
            serde_json::json!({"flags": true}),
            serde_json::json!({"strings": [1]}),
            serde_json::json!({"colors": ["red"]}),
            serde_json::json!({"colors": [[1.0, 0.0]]}),
        ] {
            assert!(parse(data.clone()).is_none(), "{data}");
        }
        let stack = parse(serde_json::json!({"colors": [[1.0, 0.0, 0.0], 5, 7.0, 1e20]}))
            .expect("valid smithing output");
        let model = stack
            .get_data_component::<CustomModelDataImpl>()
            .expect("custom model data");
        assert_eq!(model.colors, [-65536, 5, 7, 1_661_992_960]);
    }

    #[test]
    fn smithing_resolves_shared_nested_tags() {
        let mut tags = HashMap::new();
        for level in 0..25 {
            let values = if level == 0 {
                vec!["minecraft:stick".into()]
            } else {
                vec![
                    format!("#test:a{}", level - 1),
                    format!("#test:b{}", level - 1),
                ]
            };
            for prefix in ["a", "b"] {
                let name = format!("test:{prefix}{level}");
                let mut entries = values.clone();
                if level == 0 {
                    entries.push(format!("#{name}"));
                }
                tags.insert(
                    name,
                    DynamicTagEntry {
                        required_values: values.clone(),
                        values: entries,
                        ..DynamicTagEntry::default()
                    },
                );
            }
        }
        let input = r##"{"type":"smithing_transform","base":"#test:a24","result":{"id":"minecraft:gold_ingot"}}"##;
        let mut recipes = vec![parse_recipe("test", "shared_tags", input).unwrap()];
        resolve_smithing_tags(&mut recipes, Some(&tags));
        let [DynamicRecipe::SmithingTransform(recipe)] = recipes.as_slice() else {
            panic!("expected resolved smithing recipe");
        };
        assert!(recipe.base.match_item(&Item::STICK));
        assert!(!recipe.base.match_item(&Item::CARROT));
        // A required self-reference remains invalid.
        let tag = tags.get_mut("test:a0").unwrap();
        tag.required_values.push("#test:a0".into());
        let mut recipes = vec![parse_recipe("test", "required_cycle", input).unwrap()];
        resolve_smithing_tags(&mut recipes, Some(&tags));
        assert!(recipes.is_empty());
    }

    #[test]
    fn smithing_accepts_legacy_ingredients() {
        let input = r#"{"type":"smithing_transform","template":{"item":"stick"},"base":[{"item":"diamond_sword"},"iron_sword"],"addition":{"tag":"minecraft:trimmable_armor"},"result":{"item":"minecraft:netherite_sword"}}"#;
        let mut recipes = vec![parse_recipe("test", "legacy", input).unwrap()];
        resolve_smithing_tags(&mut recipes, None);
        let [DynamicRecipe::SmithingTransform(recipe)] = recipes.as_slice() else {
            panic!("expected legacy smithing recipe");
        };
        assert!(recipe.template.as_ref().unwrap().match_item(&Item::STICK));
        assert!(recipe.base.match_item(&Item::DIAMOND_SWORD));
        assert!(recipe.base.match_item(&Item::IRON_SWORD));
        assert_eq!(recipe.result.item, &Item::NETHERITE_SWORD);
        assert!(
            recipe
                .addition
                .as_ref()
                .unwrap()
                .match_item(&Item::DIAMOND_CHESTPLATE)
        );
    }

    #[test]
    fn smithing_preserves_float_components() {
        use pumpkin_data::data_component_impl::{
            ConsumableImpl, ConsumeEffect, FoodImpl, PotionDurationScaleImpl, ToolImpl,
            UseCooldownImpl, UseEffectsImpl,
        };

        let recipe = serde_json::json!({
            "type": "smithing_transform", "base": "stick",
            "result": {"id": "apple", "components": {
                "minecraft:food": {"nutrition": 1, "saturation": 0.6},
                "minecraft:consumable": {"animation": "eat", "consume_seconds": 0.5, "on_consume_effects": [
                    {"type":"teleport_randomly","diameter":16.0},
                    {"type":"minecraft:apply_effects","probability":0.25,"effects":[{"id":"minecraft:speed","amplifier":0,"duration":20}]},
                    {"type":"teleport_randomly"},
                    {"type":"apply_effects","effects":[]}
                ]},
                "minecraft:use_effects": {"speed_multiplier": 0.75},
                "minecraft:use_cooldown": {"seconds": 0.5},
                "minecraft:potion_duration_scale": 0.5,
                "minecraft:tool": {"rules": [], "default_mining_speed": 2.5}
            }}
        });
        let Some(DynamicRecipe::SmithingTransform(recipe)) =
            parse_recipe("test", "food", &recipe.to_string())
        else {
            panic!("expected smithing recipe with food");
        };
        let food = recipe
            .result
            .get_data_component::<FoodImpl>()
            .expect("food component");
        assert_eq!(food.nutrition, 1);
        assert_eq!(food.saturation, 0.6f32);
        let consumable = recipe
            .result
            .get_data_component::<ConsumableImpl>()
            .expect("consumable");
        let [
            ConsumeEffect::TeleportRandomly(diameter),
            ConsumeEffect::ApplyEffects((effects, probability)),
            ConsumeEffect::TeleportRandomly(default_diameter),
            ConsumeEffect::ApplyEffects((_, default_probability)),
        ] = consumable.effects.as_ref()
        else {
            panic!("expected four valid consume effects");
        };
        assert_eq!(*diameter, 16.0);
        assert_eq!(*probability, 0.25);
        assert_eq!(*default_diameter, 16.0);
        assert_eq!(*default_probability, 1.0);
        assert_eq!(effects.len(), 1);
        assert_eq!(effects[0].effect_id, "minecraft:speed");
        assert_eq!(effects[0].duration, 20);
        assert!(!effects[0].ambient);
        assert!(effects[0].show_particles && effects[0].show_icon);
        assert_eq!(
            recipe
                .result
                .get_data_component::<ConsumableImpl>()
                .expect("consumable")
                .consume_seconds,
            0.5
        );
        assert_eq!(
            recipe
                .result
                .get_data_component::<UseEffectsImpl>()
                .expect("use effects")
                .speed_multiplier,
            0.75
        );
        let cooldown = recipe.result.get_data_component::<UseCooldownImpl>();
        assert_eq!(cooldown.expect("use cooldown").seconds, 0.5);
        let scale = recipe
            .result
            .get_data_component::<PotionDurationScaleImpl>();
        assert_eq!(scale.expect("potion duration scale").scale, 0.5);
        let tool = recipe.result.get_data_component::<ToolImpl>();
        assert_eq!(tool.expect("tool").default_mining_speed, 2.5);
    }

    #[test]
    fn smithing_rejects_invalid_consume_effects() {
        for effects in [
            serde_json::json!([{"type":"apply_effects","effects":[{"id":"minecraft:speed"},{"duration":20}]}]),
            serde_json::json!([{"type":"apply_effects","effects":[{"id":"minecraft:speed","duration":"invalid"}]}]),
            serde_json::json!([{"type":"apply_effects"}]),
            serde_json::json!([{"type":"apply_effects","effects":{}}]),
            serde_json::json!([{"type":"apply_effects","probability":"invalid","effects":[]}]),
            serde_json::json!([{"type":"teleport_randomly","diameter":"invalid"}]),
            serde_json::json!([{"type":"apply_effects","effects":[{"id":"test:missing"}]}]),
            serde_json::json!([{"type":"apply_effects","probability":1.1,"effects":[]}]),
            serde_json::json!([{"type":"teleport_randomly","diameter":0}]),
            serde_json::json!([{"type":"remove_effects","effects":["minecraft:speed",42]}]),
            serde_json::json!([{"type":"remove_effects","effects":["test:missing"]}]),
            serde_json::json!([{"type":"play_sound"}]),
            serde_json::json!([{"type":"play_sound","sound":{"range":2.5}}]),
            serde_json::json!([{"type":"play_sound","sound":"test:chime"}]),
            serde_json::json!([{"type":"remove_effects","effects":"#test:effects"}]),
            serde_json::json!({}),
        ] {
            let recipe = serde_json::json!({
                "type": "smithing_transform", "base": "stick",
                "result": {"id": "apple", "components": {
                    "minecraft:consumable": {
                        "animation": "eat", "consume_seconds": 0.5,
                        "on_consume_effects": effects
                    }
                }}
            });
            assert!(
                parse_recipe("test", "bad_effect", &recipe.to_string()).is_none(),
                "{recipe}"
            );
        }
    }

    #[test]
    fn smithing_consumable_defaults_and_sound_events() {
        use pumpkin_data::data_component_impl::{ConsumableImpl, ConsumeAnimation, IDSet};
        let recipe = serde_json::json!({
            "id": "apple", "components": {"minecraft:consumable": {}}
        });
        let stack = parse_smithing_result(&recipe).unwrap();
        let consumable = stack.get_data_component::<ConsumableImpl>().unwrap();
        assert_eq!(consumable.consume_seconds, 1.6);
        assert_eq!(consumable.animation, ConsumeAnimation::Eat);
        assert!(consumable.consume_particles);
        assert!(consumable.sound_event.is_none());
        assert!(consumable.effects.is_empty());

        let recipe = serde_json::json!({
            "id": "apple", "components": {"minecraft:consumable": {
                "has_consume_particles": false,
                "on_consume_effects": [
                    {"type":"play_sound","sound":"entity.player.burp"},
                    {"type":"play_sound","sound":{"sound_id":"test:ring","range":2.5}},
                    {"type":"remove_effects","effects":"speed"},
                    {"type":"remove_effects","effects":["minecraft:speed","haste"]},
                    {"type":"apply_effects","effects":[{"id":"speed"}]}
                ]
            }}
        });
        let stack = parse_smithing_result(&recipe).unwrap();
        let consumable = stack.get_data_component::<ConsumableImpl>().unwrap();
        assert!(!consumable.consume_particles);
        let [
            ConsumeEffect::PlaySound(IdOr::Id(burp)),
            ConsumeEffect::PlaySound(IdOr::Value(ring)),
            ConsumeEffect::RemoveEffects(IDSet::IDs(single)),
            ConsumeEffect::RemoveEffects(IDSet::IDs(list)),
            ConsumeEffect::ApplyEffects((applied, probability)),
        ] = consumable.effects.as_ref()
        else {
            panic!("expected all declared consume effects");
        };
        assert_eq!(*burp, pumpkin_data::sound::Sound::EntityPlayerBurp);
        assert_eq!(ring.sound_name, "test:ring");
        assert_eq!(ring.range, Some(2.5));
        assert_eq!(single.as_ref(), [&StatusEffect::SPEED]);
        assert_eq!(list.as_ref(), [&StatusEffect::SPEED, &StatusEffect::HASTE]);
        assert_eq!(applied[0].effect_id, "minecraft:speed");
        assert_eq!(*probability, 1.0);

        for invalid in [
            serde_json::json!({"consume_seconds":"invalid"}),
            serde_json::json!({"consume_seconds":-1}),
            serde_json::json!({"animation":"invalid"}),
            serde_json::json!({"has_consume_particles":"invalid"}),
            serde_json::json!({"sound":"test:chime"}),
        ] {
            let result = serde_json::json!({
                "id":"apple","components":{"minecraft:consumable":invalid}
            });
            assert!(parse_smithing_result(&result).is_none(), "{result}");
        }
    }

    #[test]
    fn smithing_trim_requires_a_known_pattern() {
        let mut recipe = serde_json::json!({
            "type": "smithing_trim", "template": "stick", "base": "iron_helmet",
            "addition": "gold_ingot", "pattern": "test:missing"
        });
        assert!(parse_recipe("test", "trim", &recipe.to_string()).is_none());
        recipe["pattern"] = "sentry".into();
        assert!(parse_recipe("test", "trim", &recipe.to_string()).is_some());
    }

    #[test]
    fn smithing_transform_allows_omitted_ingredients_but_rejects_malformed_ones() {
        let input = r#"{"type":"smithing_transform","base":"minecraft:diamond_sword","result":{"id":"minecraft:netherite_sword"}}"#;
        let Some(DynamicRecipe::SmithingTransform(recipe)) =
            parse_recipe("test", "smithing", input)
        else {
            panic!("expected a smithing transform recipe");
        };
        assert!(recipe.template.is_none());
        assert!(recipe.addition.is_none());
        let tagged = input.replace("minecraft:diamond_sword", "#minecraft:trimmable_armor");
        let Some(DynamicRecipe::SmithingTransform(tagged_recipe)) =
            parse_recipe("test", "smithing", &tagged)
        else {
            panic!("expected a smithing transform recipe with a tag");
        };
        assert!(
            matches!(tagged_recipe.base, OwnedRecipeIngredient::Tagged(tag) if tag == "minecraft:trimmable_armor")
        );
        for invalid in [
            "42",
            "[]",
            r#"["stick",42]"#,
            r#""air""#,
            r#""test:missing""#,
        ] {
            let malformed = input.replace(r#""base""#, &format!(r#""template":{invalid},"base""#));
            assert!(parse_recipe("test", "smithing", &malformed).is_none());
        }
    }

    #[test]
    fn parse_shaped_recipe() {
        let json = r##"{
            "type": "minecraft:crafting_shaped",
            "group": "sword",
            "pattern": [" X ", " X ", " # "],
            "key": {
                "#": "minecraft:stick",
                "X": "minecraft:diamond"
            },
            "result": {
                "id": "minecraft:diamond_sword",
                "count": 1
            }
        }"##;

        let parsed = parse_recipe("test", "diamond_sword", json);
        assert!(parsed.is_some());
        if let Some(DynamicRecipe::Crafting(OwnedCraftingRecipe::Shaped {
            recipe_id,
            result,
            pattern,
            ..
        })) = parsed
        {
            assert_eq!(recipe_id.as_deref(), Some("test:diamond_sword"));
            assert_eq!(result.item_id, "minecraft:diamond_sword");
            assert_eq!(pattern, ["X", "X", "#"]);
        } else {
            panic!("Expected shaped recipe");
        }
    }

    #[test]
    fn shaped_pattern_is_shrunk_like_vanilla() {
        assert_eq!(
            shrink(&[" # ", " I "]),
            Some(vec!["#".to_string(), "I".to_string()])
        );
        assert_eq!(
            shrink(&["###", "   ", "###"]),
            Some(vec![
                "###".to_string(),
                "   ".to_string(),
                "###".to_string()
            ])
        );
        assert_eq!(shrink(&["   ", "  #"]), Some(vec!["#".to_string()]));
        assert_eq!(shrink(&["##", "#"]), None);
        assert_eq!(shrink(&["   "]), None);
        assert_eq!(shrink(&["  # "]), None);
        assert_eq!(shrink(&["#", "#", "#", "#"]), None);
    }

    #[test]
    fn parse_shapeless_recipe() {
        let json = r#"{
            "type": "minecraft:crafting_shapeless",
            "ingredients": ["minecraft:oak_log"],
            "result": {
                "id": "minecraft:oak_planks",
                "count": 4
            }
        }"#;

        let parsed = parse_recipe("minecraft", "oak_planks_from_oak_log", json);
        assert!(parsed.is_some());
        if let Some(DynamicRecipe::Crafting(OwnedCraftingRecipe::Shapeless {
            recipe_id,
            result,
            ingredients,
            ..
        })) = parsed
        {
            assert_eq!(
                recipe_id.as_deref(),
                Some("minecraft:oak_planks_from_oak_log")
            );
            assert_eq!(result.item_id, "minecraft:oak_planks");
            assert_eq!(result.count, 4);
            assert_eq!(ingredients.len(), 1);
        } else {
            panic!("Expected shapeless recipe");
        }
    }

    #[test]
    fn parse_smelting_recipe() {
        let json = r#"{
            "type": "minecraft:smelting",
            "ingredient": "minecraft:raw_iron",
            "result": {
                "id": "minecraft:iron_ingot"
            },
            "experience": 0.7,
            "cookingtime": 200
        }"#;

        let parsed = parse_recipe("minecraft", "iron_ingot_from_smelting_raw_iron", json);
        assert!(parsed.is_some());
        if let Some(DynamicRecipe::Cooking(OwnedCookingRecipeType::Smelting(cooking))) = parsed {
            assert_eq!(
                cooking.recipe_id,
                "minecraft:iron_ingot_from_smelting_raw_iron"
            );
            assert_eq!(cooking.result.item_id, "minecraft:iron_ingot");
            assert_eq!(cooking.cooking_time, 200);
        } else {
            panic!("Expected smelting recipe");
        }
    }

    #[test]
    fn parse_brewing_recipe() {
        let json = r#"{
            "type": "minecraft:brewing",
            "input": {
                "item": "minecraft:potion",
                "potion_contents": {
                    "potions": "minecraft:water"
                }
            },
            "output": {
                "components": {
                    "minecraft:potion_contents": {
                        "potion": "minecraft:awkward"
                    }
                },
                "id": "minecraft:potion"
            },
            "reagent": {
                "item": "minecraft:nether_wart"
            }
        }"#;

        let parsed = parse_recipe("minecraft", "brewing/potion_water_nether_wart", json);
        assert!(parsed.is_some());
        if let Some(DynamicRecipe::Brewing(brewing)) = parsed {
            assert_eq!(
                brewing.recipe_id,
                "minecraft:brewing/potion_water_nether_wart"
            );
            assert_eq!(brewing.input_item, "minecraft:potion");
            assert_eq!(brewing.input_potion.as_deref(), Some("minecraft:water"));
            assert_eq!(brewing.reagent, "minecraft:nether_wart");
            assert_eq!(brewing.output_item, "minecraft:potion");
            assert_eq!(brewing.output_potion.as_deref(), Some("minecraft:awkward"));
        } else {
            panic!("Expected brewing recipe");
        }
    }
}
