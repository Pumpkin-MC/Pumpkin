use pumpkin_plugin_api::{
    Context, ItemStack, ItemStackExt, Result,
    recipe::{Ingredient, ShapedRecipeBuilder},
};

pub(crate) async fn exercise(context: &Context) -> Result<()> {
    let item = ItemStack::of("diamond", 2);
    assert!(
        ShapedRecipeBuilder::new("fixture:invalid", item)
            .pattern(["DD"])
            .key('D', "minecraft:diamond")
            .validate()
            .is_ok()
    );
    assert_eq!(
        Ingredient::tag("planks"),
        Ingredient::Tag("minecraft:planks".into())
    );
    assert_eq!(
        Ingredient::from("custom:ruby"),
        Ingredient::Item("custom:ruby".into())
    );
    assert_eq!(
        Ingredient::from("#logs"),
        Ingredient::Tag("minecraft:logs".into())
    );
    assert_eq!(
        Ingredient::from("#minecraft:planks"),
        Ingredient::Tag("minecraft:planks".into())
    );
    assert_eq!(
        Ingredient::from(["coal", "charcoal"]),
        Ingredient::OneOf(vec!["minecraft:coal".into(), "minecraft:charcoal".into()])
    );
    ShapedRecipeBuilder::new("fixture:diamond", ItemStack::of("diamond", 2))
        .pattern(["   ", " D ", " D "])
        .key('D', "diamond")
        .register_to_context(context)
        .await
        .map_err(|error| error.to_string())?;
    Ok(())
}
