use super::BlockEntity;
use crate::world::World;
use pumpkin_data::data_component::DataComponent;
use pumpkin_data::data_component_impl::{
    BannerPatternsImpl, CustomNameImpl, DataComponentImpl, read_data,
};
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::{Block, BlockStateId, dye_color::DyeColor, tag};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::text::TextComponent;
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct BannerData {
    custom_name: Option<CustomNameImpl>,
    patterns: BannerPatternsImpl,
    components: Vec<Box<dyn DataComponentImpl>>,
}

pub struct BannerBlockEntity {
    pub position: BlockPos,
    data: Mutex<BannerData>,
}

impl BannerBlockEntity {
    pub const ID: &'static str = "minecraft:banner";

    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            data: Mutex::default(),
        }
    }

    #[must_use]
    pub fn get_name(&self) -> TextComponent {
        self.get_custom_name()
            .unwrap_or_else(|| TextComponent::translate("block.minecraft.banner", []))
    }

    fn collect_components(&self, stack: &mut ItemStack, loot: bool) {
        let data = self
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for component in &data.components {
            let id = component.get_self_enum();
            if loot
                && !matches!(
                    id,
                    DataComponent::ItemName | DataComponent::TooltipDisplay | DataComponent::Rarity
                )
            {
                continue;
            }
            stack.patch.retain(|(existing, _)| *existing != id);
            stack.patch.push((id, Some(component.clone_dyn())));
        }
        stack.set_data_component(data.patterns.clone());
        if let Some(name) = &data.custom_name {
            stack.set_data_component(name.clone());
        }
    }
}

impl BlockEntity for BannerBlockEntity {
    fn resource_location(&self) -> &'static str {
        Self::ID
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn from_nbt(nbt: &NbtCompound, position: BlockPos) -> Self {
        let data = BannerData {
            custom_name: nbt
                .get("CustomName")
                .and_then(TextComponent::try_from_nbt)
                .map(|name| CustomNameImpl { name }),
            patterns: nbt
                .get("patterns")
                .and_then(BannerPatternsImpl::read_data)
                .unwrap_or_default(),
            components: nbt
                .get_compound("components")
                .into_iter()
                .flat_map(|tag| &tag.child_tags)
                .filter_map(|(key, value)| {
                    let id = DataComponent::try_from_name(key)?;
                    if !id.is_persistent()
                        || matches!(
                            id,
                            DataComponent::CustomName | DataComponent::BannerPatterns
                        )
                    {
                        return None;
                    }
                    read_data(id, value)
                })
                .collect(),
        };
        Self {
            position,
            data: Mutex::new(data),
        }
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        let data = self
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(name) = &data.custom_name {
            nbt.put("CustomName", name.write_data());
        }
        if !data.patterns.layers.is_empty() {
            nbt.put("patterns", data.patterns.write_data());
        }
        let mut components = NbtCompound::new();
        for component in &data.components {
            components.put(component.get_self_enum().to_name(), component.write_data());
        }
        nbt.put_compound("components", components);
    }

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        let mut nbt = NbtCompound::new();
        self.write_nbt(&mut nbt);
        Some(nbt)
    }

    fn bedrock_block_actor_data(&self, state_id: BlockStateId) -> Option<NbtCompound> {
        let color = banner_base_color(state_id.to_block())?;
        let data = self
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let patterns = data.patterns.write_data();
        let name = data
            .custom_name
            .as_ref()
            .map(|name| name.name.clone().get_text());
        Some(build_banner_actor(
            self.position,
            color,
            patterns.extract_list().filter(|list| !list.is_empty()),
            name.as_deref(),
        ))
    }

    fn get_custom_name(&self) -> Option<TextComponent> {
        self.data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .custom_name
            .as_ref()
            .map(|name| name.name.clone())
    }

    fn collect_item_components(&self, stack: &mut ItemStack) {
        self.collect_components(stack, false);
    }

    fn collect_clone_item_components(&self, stack: &mut ItemStack) {
        self.collect_item_components(stack);
    }

    fn is_loot_item(&self, block: &Block, stack: &ItemStack) -> bool {
        stack.item.id == block.item_id
    }

    fn collect_loot_components(&self, stack: &mut ItemStack, _tool: Option<&ItemStack>) {
        self.collect_components(stack, true);
    }

    fn remove_components_from_tag(&self, nbt: &mut NbtCompound) {
        for key in ["patterns", "CustomName", "components"] {
            nbt.child_tags.remove(key);
        }
    }

    fn apply_item_components(&self, stack: &ItemStack) {
        let mut components = Vec::new();
        for (id, value) in &stack.patch {
            if !matches!(
                id,
                DataComponent::BlockEntityData
                    | DataComponent::BlockState
                    | DataComponent::CustomName
                    | DataComponent::BannerPatterns
            ) && id.is_persistent()
                && let Some(value) = value
            {
                components.push(value.clone_dyn());
            }
        }
        *self
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = BannerData {
            custom_name: stack.get_data_component::<CustomNameImpl>().cloned(),
            patterns: stack
                .get_data_component::<BannerPatternsImpl>()
                .cloned()
                .unwrap_or_default(),
            components,
        };
    }

    fn set_changed(&self, world: &Arc<World>) {
        if let Some(entity) = world.get_block_entity(&self.position) {
            world.update_block_entity(&entity);
        }
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// Converts a Java [`pumpkin_data::dye_color::DyeColor`] to Bedrock's inverted wool/banner metadata color index.
#[must_use]
pub const fn dye_color_to_bedrock_wool_color(color: pumpkin_data::dye_color::DyeColor) -> i32 {
    15 - (color.id() as i32)
}

/// Translates a Java banner pattern name (bare or namespaced) into a Bedrock short code.
#[must_use]
pub fn banner_pattern_to_bedrock_code(pattern_name: &str) -> &'static str {
    let name = pattern_name
        .strip_prefix("minecraft:")
        .unwrap_or(pattern_name);
    match name {
        "border" | "bo" => "bo",
        "bricks" | "bri" => "bri",
        "circle" | "mc" => "mc",
        "creeper" | "cre" => "cre",
        "cross" | "cr" => "cr",
        "curly_border" | "cbo" => "cbo",
        "diagonal_left" | "ld" => "ld",
        "diagonal_right" | "rd" => "rd",
        "diagonal_up_left" | "lud" => "lud",
        "diagonal_up_right" | "rud" => "rud",
        "flow" | "flw" => "flw",
        "flower" | "flo" => "flo",
        "globe" | "glb" => "glb",
        "gradient" | "gra" => "gra",
        "gradient_up" | "gru" => "gru",
        "guster" | "gus" => "gus",
        "half_horizontal" | "hh" => "hh",
        "half_horizontal_bottom" | "hhb" => "hhb",
        "half_vertical" | "vh" => "vh",
        "half_vertical_right" | "vhr" => "vhr",
        "mojang" | "moj" => "moj",
        "piglin" | "pig" => "pig",
        "rhombus" | "mr" => "mr",
        "skull" | "sku" => "sku",
        "small_stripes" | "ss" => "ss",
        "square_bottom_left" | "bl" => "bl",
        "square_bottom_right" | "br" => "br",
        "square_top_left" | "tl" => "tl",
        "square_top_right" | "tr" => "tr",
        "straight_cross" | "sc" => "sc",
        "stripe_bottom" | "bs" => "bs",
        "stripe_center" | "cs" => "cs",
        "stripe_downleft" | "dls" => "dls",
        "stripe_downright" | "drs" => "drs",
        "stripe_left" | "ls" => "ls",
        "stripe_middle" | "ms" => "ms",
        "stripe_right" | "rs" => "rs",
        "stripe_top" | "ts" => "ts",
        "triangle_bottom" | "bt" => "bt",
        "triangle_top" | "tt" => "tt",
        "triangles_bottom" | "bts" => "bts",
        "triangles_top" | "tts" => "tts",
        _ => "b",
    }
}

pub(crate) fn banner_base_color(block: &Block) -> Option<DyeColor> {
    static COLORS: std::sync::LazyLock<Vec<(&[u16], DyeColor)>> = std::sync::LazyLock::new(|| {
        DyeColor::ALL
            .iter()
            .filter_map(|&color| {
                // Vanilla `AbstractBannerBlock.getColor` goes by the block, not by a tag.
                let dyed = tag::get_latest_map(tag::RegistryKey::Block)
                    .get(format!("c:dyed/{}", color.name()).as_str())?;
                Some((dyed.built_in_ids(), color))
            })
            .collect()
    });
    COLORS
        .iter()
        .find_map(|(ids, color)| ids.contains(&block.id.as_u16()).then_some(*color))
}

/// Builds the Bedrock block-actor NBT for banners.
#[must_use]
pub fn build_banner_actor(
    position: BlockPos,
    base_color: pumpkin_data::dye_color::DyeColor,
    patterns: Option<&[NbtTag]>,
    custom_name: Option<&str>,
) -> NbtCompound {
    let mut builder = super::bedrock::BedrockBlockActorBuilder::new("Banner", position)
        .custom_name(custom_name)
        .put_int("Base", dye_color_to_bedrock_wool_color(base_color))
        .put_int("Type", 0);

    if let Some(pats) = patterns {
        let mut bedrock_pats = Vec::new();
        for tag in pats {
            if let Some(compound) = tag.extract_compound() {
                let pattern_name = compound
                    .get_string("pattern")
                    .or_else(|| compound.get_compound("pattern")?.get_string("asset_id"))
                    .unwrap_or("b");
                let color_idx = compound
                    .get_string("color")
                    .and_then(pumpkin_data::dye_color::DyeColor::by_name)
                    .map_or(0, dye_color_to_bedrock_wool_color);

                let mut pat_comp = NbtCompound::new();
                pat_comp.put_string(
                    "Pattern",
                    banner_pattern_to_bedrock_code(pattern_name).to_string(),
                );
                pat_comp.put_int("Color", color_idx);
                bedrock_pats.push(NbtTag::Compound(pat_comp));
            }
        }
        builder = builder.put_list("Patterns", bedrock_pats);
    }

    builder.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::mob::raider::create_ominous_banner;
    use pumpkin_data::item::Item;

    #[test]
    fn banner_pick_and_loot_after_reload() -> Result<(), &'static str> {
        let pos = BlockPos::new(2, 64, 2);
        let banner = BannerBlockEntity::new(pos);
        let mut expected = create_ominous_banner();
        expected.set_data_component(CustomNameImpl {
            name: TextComponent::text("Captain").bold(),
        });
        let mut placed = expected.clone();
        placed.set_lore(vec![TextComponent::text("Only on pick")]);
        banner.apply_item_components(&placed);
        let mut tag = banner.update_packet_nbt().ok_or("missing banner update")?;
        let loaded = BannerBlockEntity::from_nbt(&tag, pos);
        let mut picked = ItemStack::new(1, &Item::WHITE_BANNER);
        loaded.collect_clone_item_components(&mut picked);
        assert!(placed.are_equal(&picked));
        loaded.remove_components_from_tag(&mut tag);
        assert!(tag.is_empty());

        let mut drop = ItemStack::new(1, &Item::WHITE_BANNER);
        loaded.collect_loot_components(&mut drop, None);
        assert!(expected.are_equal(&drop));
        Ok(())
    }

    #[test]
    fn banner_actor_builder() {
        let pos = BlockPos::new(3, 64, 3);
        let mut pat_comp = NbtCompound::new();
        pat_comp.put_string("pattern", "stripe_top".to_string());
        pat_comp.put_string("color", "black".to_string());
        let mut inline = NbtCompound::new();
        inline.put_string("asset_id", "minecraft:flower".to_string());
        let mut layer = NbtCompound::new();
        layer.put_compound("pattern", inline);
        let patterns = vec![NbtTag::Compound(pat_comp), NbtTag::Compound(layer)];

        let nbt = build_banner_actor(pos, DyeColor::Red, Some(&patterns), None);
        assert_eq!(nbt.get_string("id"), Some("Banner"));
        assert_eq!(
            nbt.get_int("Base"),
            Some(dye_color_to_bedrock_wool_color(DyeColor::Red))
        );

        let pat_list = nbt.get_list("Patterns").expect("Patterns missing");
        assert_eq!(pat_list.len(), 2);
        assert_eq!(
            pat_list[1]
                .extract_compound()
                .and_then(|layer| layer.get_string("Pattern")),
            Some("flo")
        );
        let first = pat_list[0].extract_compound().expect("compound");
        assert_eq!(first.get_string("Pattern"), Some("ts"));
    }
}
