use std::fs;
use wit_encoder::{Enum, Interface, TypeDef, TypeDefKind};

pub fn build() -> String {
    let screens: Vec<String> =
        serde_json::from_str(&fs::read_to_string("../../assets/screens.json").unwrap())
            .expect("Failed to parse screens.json");

    let mut interface = Interface::new("screens");

    let mut screen_enum = Enum::empty();
    for screen in screens {
        screen_enum.case(screen.replace('_', "-"));
    }

    interface.type_def(TypeDef::new("screen", TypeDefKind::Enum(screen_enum)));
    super::render_interface(interface)
}
