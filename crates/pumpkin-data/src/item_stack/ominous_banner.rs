use super::ItemStack;
use crate::{data_component::DataComponent, item::Item};
use pumpkin_nbt::compound::NbtCompound;

const OMINOUS_BANNER_NAME: &str = "block.minecraft.ominous_banner";

static OMINOUS_BANNER: std::sync::LazyLock<ItemStack> = std::sync::LazyLock::new(|| {
    use crate::banner_pattern::BannerPattern;
    use crate::data_component_impl::{
        BannerPatternLayer, BannerPatternsImpl, ItemNameImpl, Rarity, RarityImpl,
        TooltipDisplayImpl,
    };
    use crate::dye_color::DyeColor;

    let mut stack = ItemStack::new(1, &Item::WHITE_BANNER);
    let layers = [
        (BannerPattern::Rhombus, DyeColor::Cyan),
        (BannerPattern::StripeBottom, DyeColor::LightGray),
        (BannerPattern::StripeCenter, DyeColor::Gray),
        (BannerPattern::Border, DyeColor::LightGray),
        (BannerPattern::StripeMiddle, DyeColor::Black),
        (BannerPattern::HalfHorizontal, DyeColor::LightGray),
        (BannerPattern::Circle, DyeColor::LightGray),
        (BannerPattern::Border, DyeColor::Black),
    ]
    .map(|(pattern, color)| BannerPatternLayer {
        pattern: pattern.asset_id().into(),
        color,
    });
    stack.set_data_component(BannerPatternsImpl {
        layers: layers.into(),
    });
    stack.set_data_component(TooltipDisplayImpl {
        hidden_components: std::borrow::Cow::Borrowed(&[DataComponent::BannerPatterns]),
        ..TooltipDisplayImpl::DEFAULT
    });
    stack.set_data_component(ItemNameImpl {
        name: OMINOUS_BANNER_NAME.into(),
    });
    stack.set_data_component(RarityImpl {
        rarity: Rarity::Uncommon,
    });
    stack
});

#[must_use]
pub fn create_ominous_banner() -> ItemStack {
    OMINOUS_BANNER.copy_with_count(1)
}

#[must_use]
pub fn is_ominous_banner(stack: &ItemStack) -> bool {
    stack.are_equal(&OMINOUS_BANNER)
}

/// Older Pumpkin saves used only this translated custom name for the captain's banner.
pub(super) fn is_legacy_banner(components: &NbtCompound) -> bool {
    components.child_tags.len() == 1
        && components
            .get_compound(DataComponent::CustomName.to_name())
            .is_some_and(|name| {
                name.child_tags.len() == 1
                    && name.get_string("translate") == Some(OMINOUS_BANNER_NAME)
            })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upgrades_only_the_old_pumpkin_captain_banner() {
        let mut saved = NbtCompound::new();
        saved.put_string("id", "minecraft:white_banner".to_owned());
        saved.put_int("count", 3);
        let mut name = NbtCompound::new();
        name.put_string("translate", OMINOUS_BANNER_NAME.to_owned());
        let mut components = NbtCompound::new();
        components.put_compound("minecraft:custom_name", name.clone());
        saved.put_compound("components", components.clone());

        let banner = ItemStack::read_item_stack(&saved).unwrap();
        assert!(banner.are_equal(&create_ominous_banner().copy_with_count(3)));
        let rewritten = banner.to_nbt().unwrap();
        assert!(
            !rewritten
                .get_compound("components")
                .unwrap()
                .has("minecraft:custom_name")
        );
        assert!(
            ItemStack::read_item_stack(&rewritten)
                .unwrap()
                .are_equal(&banner)
        );

        name.put_bool("italic", false);
        components.put_compound("minecraft:custom_name", name);
        saved.put_compound("components", components);
        assert!(
            !ItemStack::read_item_stack(&saved)
                .unwrap()
                .are_items_and_components_equal(&banner)
        );

        let plain = ItemStack::new(1, &Item::WHITE_BANNER);
        assert!(
            ItemStack::read_item_stack(&plain.to_nbt().unwrap())
                .unwrap()
                .are_equal(&plain)
        );
    }
}
