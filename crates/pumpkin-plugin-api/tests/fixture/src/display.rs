use pumpkin_plugin_api::TransformationBuilder;

pub(crate) fn exercise() {
    assert_eq!(
        TransformationBuilder::new()
            .uniform_scale(2.0)
            .build()
            .scale
            .x,
        2.0
    );
}
