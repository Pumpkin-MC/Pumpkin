use pumpkin_plugin_api::{IntoItemKey, ItemStack, ItemStackExt, PersistentDataHolder};

pub(crate) async fn exercise() {
    let item = ItemStack::of("diamond", 2);
    assert!(item.matches_item("diamond").await);
    assert_eq!("diamond".into_item_key(), "minecraft:diamond");
    assert_eq!("custom:item".into_item_key(), "custom:item");
    item.set_string("fixture", "owner", "guest").await;
    assert_eq!(
        item.get_string("fixture", "owner").await.as_deref(),
        Some("guest")
    );
}
