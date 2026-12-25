use std::fs;
use wit_encoder::{Enum, Interface, TypeDef, TypeDefKind};

pub fn build() -> String {
    let game_events: Vec<crate::world::game_event::GameEvent> =
        serde_json::from_str(&fs::read_to_string("../../assets/game_event.json").unwrap())
            .expect("Failed to parse game_event.json");

    let mut interface = Interface::new("game-events");

    let mut game_event_enum = Enum::empty();
    for game_event in game_events {
        let game_event = game_event.name;
        let name = game_event
            .strip_prefix("minecraft:")
            .unwrap_or(&game_event)
            .replace('_', "-");
        game_event_enum.case(name);
    }

    interface.type_def(TypeDef::new(
        "game-event",
        TypeDefKind::Enum(game_event_enum),
    ));
    super::render_interface(interface)
}
