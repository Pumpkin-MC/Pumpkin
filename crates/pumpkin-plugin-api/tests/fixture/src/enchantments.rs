use pumpkin_plugin_api::{Context, Result, TextComponent, enchantment::EnchantmentBuilder};

pub(crate) async fn exercise(context: &Context) -> Result<()> {
    assert!(
        EnchantmentBuilder::new("", TextComponent::text("Invalid"))
            .validate()
            .is_err()
    );
    EnchantmentBuilder::new("fixture:test", TextComponent::text("Test"))
        .register_to_context(context)
        .await
        .map_err(|error| error.to_string())?;
    Ok(())
}
