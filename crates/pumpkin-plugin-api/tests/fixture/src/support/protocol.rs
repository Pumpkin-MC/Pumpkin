use pumpkin_plugin_api::{Context, Result};
use serde_json::{Value, json};
use std::sync::Mutex;

pub(crate) static MODE: Mutex<String> = Mutex::new(String::new());
pub(crate) static ONLY: Mutex<Option<String>> = Mutex::new(None);
pub(crate) static PROTECTED_BLOCK: Mutex<Option<[i32; 3]>> = Mutex::new(None);
pub(crate) static STATE_OVERRIDE: Mutex<Option<u16>> = Mutex::new(None);
pub(crate) static OBSERVATIONS: Mutex<Vec<Value>> = Mutex::new(Vec::new());

pub(crate) fn handler_mode(kind: &str) -> String {
    if ONLY
        .lock()
        .unwrap()
        .as_deref()
        .is_some_and(|only| only != kind)
    {
        "allow".into()
    } else {
        MODE.lock().unwrap().clone()
    }
}

pub(crate) const fn hand_name(hand: pumpkin_plugin_api::common::Hand) -> &'static str {
    use pumpkin_plugin_api::common::Hand;
    match hand {
        Hand::Left => "left",
        Hand::Right => "right",
    }
}

pub(crate) const fn face_name(face: pumpkin_plugin_api::BlockDirection) -> &'static str {
    use pumpkin_plugin_api::BlockDirection::{Down, East, North, South, Up, West};
    match face {
        Down => "down",
        Up => "up",
        North => "north",
        South => "south",
        West => "west",
        East => "east",
    }
}

pub(crate) const fn position(pos: &pumpkin_plugin_api::common::BlockPos) -> [i32; 3] {
    [pos.x, pos.y, pos.z]
}

pub(crate) fn positions(list: &[pumpkin_plugin_api::common::BlockPos]) -> Vec<[i32; 3]> {
    list.iter().map(position).collect()
}

pub(crate) async fn dispatch(context: &Context, message: &[u8]) -> Result<Vec<u8>> {
    let request: Value = serde_json::from_slice(message).map_err(|e| e.to_string())?;
    let response = if let Some(mode) = request["mode"].as_str() {
        mode.clone_into(&mut MODE.lock().unwrap());
        *ONLY.lock().unwrap() = request["only"].as_str().map(str::to_owned);
        *PROTECTED_BLOCK.lock().unwrap() =
            serde_json::from_value(request["protect"].clone()).map_err(|e| e.to_string())?;
        *STATE_OVERRIDE.lock().unwrap() =
            serde_json::from_value(request["state"].clone()).map_err(|e| e.to_string())?;
        OBSERVATIONS.lock().unwrap().clear();
        json!(null)
    } else if request["op"] == "observations" {
        json!(std::mem::take(&mut *OBSERVATIONS.lock().unwrap()))
    } else if request["op"] == "seed-reload" {
        let seed = request["seed"].as_i64().ok_or("missing custom seed")?;
        crate::server::seed_reload(context.get_server(), seed).await?
    } else if request["op"] == "worlds" {
        crate::server::worlds(context.get_server()).await
    } else {
        return Err("unknown fixture request".into());
    };
    serde_json::to_vec(&response).map_err(|e| e.to_string())
}
