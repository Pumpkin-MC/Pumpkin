//! Built-in Quick Actions dialog.
//!
//! "Quick Actions" (default keybind `G`, Minecraft 1.21.6+) is a client-side
//! dialog menu fed by the `minecraft:quick_actions` dialog tag. The server
//! decides what the menu contains: it ships a dialog in the `minecraft:dialog`
//! registry and lists it in that tag.
//!
//! This module appends one built-in dialog (`pumpkin:quick_actions`) to the
//! registry sent to the client, adds it to the quick actions tag, and handles
//! its buttons server-side. Plugins can still intercept clicks through
//! `DialogClickActionEvent` and cancel them.

use std::sync::Arc;

use pumpkin_data::registry::RegistryEntryData;
use pumpkin_protocol::java::client::dialog::{ActionButton, Dialog, DialogAction, DialogBody};
use pumpkin_protocol::java::client::play::CPlayClearDialog;
use pumpkin_util::text::TextComponent;
use pumpkin_util::version::JavaMinecraftVersion;

use crate::entity::player::Player;

/// Id of the built-in dialog in the `minecraft:dialog` registry.
pub const DIALOG_ID: &str = "pumpkin:quick_actions";
/// Tag the client reads to fill the Quick Actions menu.
pub const TAG_ID: &str = "minecraft:quick_actions";

pub const ACTION_HEAL: &str = "pumpkin:quick_actions/heal";
pub const ACTION_FEED: &str = "pumpkin:quick_actions/feed";
pub const ACTION_CLOSE: &str = "pumpkin:quick_actions/close";

fn button(label: &str, id: &str) -> ActionButton {
    ActionButton {
        text: TextComponent::text(label.to_owned()),
        tooltip: None,
        width: None,
        action: DialogAction::Custom {
            id: id.to_string(),
            payload: None,
        },
    }
}

/// The built-in dialog definition.
#[must_use]
pub fn dialog() -> Dialog {
    Dialog {
        r#type: "minecraft:multi_action".to_string(),
        title: TextComponent::text("Quick Actions"),
        body: vec![DialogBody::PlainMessage {
            contents: TextComponent::text("Wybierz akcję:"),
        }],
        inputs: vec![],
        buttons: vec![
            button("Ulecz się", ACTION_HEAL),
            button("Najedz się", ACTION_FEED),
        ],
        links: vec![],
        exit_action: Some(DialogAction::Custom {
            id: ACTION_CLOSE.to_string(),
            payload: None,
        }),
        after_action: Some("close".to_string()),
        can_close_with_escape: true,
        external_title: Some(TextComponent::text("CheatSMP")),
    }
}

/// Appends the built-in dialog to the synced dialog registry.
///
/// Returns the raw registry id of the new entry so it can be added to the
/// `minecraft:quick_actions` tag, or `None` when the registry is missing or
/// the entry already exists.
#[must_use]
pub fn append_registry(
    registries: &mut [pumpkin_data::registry::Registry],
    version: JavaMinecraftVersion,
) -> Option<u16> {
    let registry = registries
        .iter_mut()
        .find(|registry| registry.registry_id == "minecraft:dialog")?;
    if let Some(index) = registry
        .registry_entries
        .iter()
        .position(|entry| entry.entry_id == DIALOG_ID)
    {
        // Already present: reuse its raw registry id (index in wire order).
        return u16::try_from(index).ok();
    }
    let raw_id = u16::try_from(registry.registry_entries.len()).ok()?;
    let nbt = dialog().to_nbt(&version);
    let data = pumpkin_nbt::Nbt::from(nbt)
        .write_unnamed()
        .to_vec()
        .into_boxed_slice();
    registry.registry_entries.push(RegistryEntryData {
        entry_id: DIALOG_ID.to_string(),
        data: Some(data),
    });
    Some(raw_id)
}

/// Adds the built-in dialog to the quick actions tag.
pub fn merge_tag(dynamic: &mut pumpkin_protocol::java::client::play::DynamicTags, raw_id: u16) {
    use pumpkin_data::tag::RegistryKey;
    use pumpkin_protocol::java::client::play::{DynamicTag, DynamicTagCategory};

    let Some(category) = dynamic
        .categories
        .iter_mut()
        .find(|category| category.key == RegistryKey::Dialog)
    else {
        dynamic.categories.push(DynamicTagCategory {
            key: RegistryKey::Dialog,
            tags: vec![DynamicTag {
                name: TAG_ID.to_string(),
                ids: vec![raw_id],
                replace: false,
            }],
        });
        return;
    };
    if let Some(tag) = category.tags.iter_mut().find(|tag| tag.name == TAG_ID) {
        if !tag.ids.contains(&raw_id) {
            tag.ids.push(raw_id);
        }
    } else {
        category.tags.push(DynamicTag {
            name: TAG_ID.to_string(),
            ids: vec![raw_id],
            replace: false,
        });
    }
}

/// Handles a built-in quick action click. Returns true when the action was
/// recognized.
#[must_use]
pub fn handle(player: &Arc<Player>, action_id: &str) -> bool {
    match action_id {
        ACTION_HEAL => {
            player
                .living_entity
                .set_health(player.living_entity.get_max_health());
            player.send_system_message(&TextComponent::text("Quick Actions: uleczono."));
            true
        }
        ACTION_FEED => {
            player.set_food_level(20);
            player.set_food_saturation(20.0);
            player.send_system_message(&TextComponent::text("Quick Actions: najedzono."));
            true
        }
        ACTION_CLOSE => {
            player.try_send_client_packet(&CPlayClearDialog::new());
            true
        }
        _ => false,
    }
}
