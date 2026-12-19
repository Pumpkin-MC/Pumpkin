use crate::pumpkin::plugin::advancement::{
    AdvancementDisplay as WitAdvancementDisplay, AdvancementInfo as WitAdvancementInfo,
    FrameType as WitFrameType,
};
use crate::state::PluginHostState;
use pumpkin_data::advancement_data::FrameType;
use pumpkin_data::advancement_definition::AdvancementDefinition as Advancement;
use std::sync::Arc;

#[must_use]
pub fn find_advancement(
    server: &pumpkin_core::server::Server,
    id: &str,
) -> Option<Arc<Advancement>> {
    let id = pumpkin_util::identifier::Identifier::parse(id).ok()?;
    server.advancement_manager.get(&id)
}

pub fn find_player_advancement(
    player: &pumpkin_core::entity::player::Player,
    id: &str,
) -> Option<Arc<Advancement>> {
    let server = player.world().server.upgrade()?;
    find_advancement(&server, id)
}

#[must_use]
pub const fn to_wasm_frame_type(frame: FrameType) -> WitFrameType {
    match frame {
        FrameType::Task => WitFrameType::Task,
        FrameType::Challenge => WitFrameType::Challenge,
        FrameType::Goal => WitFrameType::Goal,
    }
}

pub fn to_wasm_advancement_info(
    state: &mut PluginHostState,
    advancement: &Advancement,
) -> wasmtime::Result<WitAdvancementInfo> {
    let display = if let Some(disp) = &advancement.display {
        let title = state.add(disp.title.clone())?;
        let description = state.add(disp.description.clone())?;
        Some(WitAdvancementDisplay {
            title,
            description,
            frame: to_wasm_frame_type(disp.frame),
            show_toast: disp.show_toast,
            hidden: disp.hidden,
            announce_to_chat: disp.announce_to_chat,
            background: disp.background.as_ref().map(ToString::to_string),
            x: advancement.position.0,
            y: advancement.position.1,
        })
    } else {
        None
    };

    Ok(WitAdvancementInfo {
        id: advancement.id.to_string(),
        parent_id: advancement.parent.as_ref().map(ToString::to_string),
        criteria: advancement
            .criteria
            .keys()
            .map(ToString::to_string)
            .collect(),
        display,
    })
}
