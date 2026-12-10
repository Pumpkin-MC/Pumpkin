use pumpkin_plugin_api::{
    TextComponent,
    forms::{FormResponse, SimpleFormBuilder},
};

pub(crate) fn exercise() {
    let _form = SimpleFormBuilder::new(TextComponent::text("Title"), TextComponent::text("Body"))
        .button(TextComponent::text("OK"), None)
        .build();
    assert!(matches!(
        FormResponse::parse(Some("0".into())),
        FormResponse::Simple(0)
    ));
}
