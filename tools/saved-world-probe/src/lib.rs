use pumpkin_plugin_api::{
    Context, Plugin, PluginMetadata, register_plugin,
    saved_world::{self, ReadError}, permissions::WORLD_SAVED_READ,
    commands::CommandHandler,
    command::{Command, CommandSender, CommandError, ConsumedArgs},
    permission::{Permission, PermissionDefault, PermissionLevel},
    text::TextComponent, Server,
};
use serde::Deserialize;

struct Probe;
struct Handler;
const PERM: &str = "saved-world-probe:run";

#[derive(Deserialize)]
struct Terrain {
    #[serde(rename = "xPos")] x: i32,
    #[serde(rename = "zPos")] z: i32,
    sections: Vec<fastnbt::Value>,
}

fn report(server: Server) -> Result<String, String> {
    let mut lines = Vec::new();
    for world in server.get_all_worlds() {
        let id = world.get_id();
        let dim = world.get_dimension();
        let regions = match saved_world::list_regions(&id, &dim) {
            Ok(v) => v,
            Err(ReadError::Denied) => return Err("DENIED: explicit per-plugin world.saved.read grant required".into()),
            Err(e) => return Err(format!("{dim}: inventory error {e:?}")),
        };
        let mut tested = false;
        let mut missing_tested = false;
        // Bounded search, favor regions away from the origin. No generation.
        for r in regions.iter().take(32) {
            let slots = saved_world::list_chunk_slots(&id, &dim, r.x, r.z).map_err(|e| format!("{dim}: slots {e:?}"))?;
            if slots.iter().any(|&s| s >= 1024) { return Err("Invalid region slot".into()); }
            if !missing_tested {
                if let Some(slot) = (0u16..1024).find(|s| !slots.contains(s)) {
                    let x = r.x * 32 + i32::from(slot % 32);
                    let z = r.z * 32 + i32::from(slot / 32);
                    if saved_world::read_chunk_nbt(&id, &dim, x, z).map_err(|e| format!("missing read: {e:?}"))?.is_some() {
                        return Err("Missing slot became present (world may be changing); retry".into());
                    }
                    missing_tested = true;
                }
            }
            if !tested {
                for slot in slots.iter().take(16) {
                    let x = r.x * 32 + i32::from(*slot % 32);
                    let z = r.z * 32 + i32::from(*slot / 32);
                    if world.get_chunk(x, z).is_some() { continue; }
                    let bytes = saved_world::read_chunk_nbt(&id, &dim, x, z).map_err(|e| format!("{dim}: read {e:?}"))?.ok_or("Saved slot disappeared; retry")?;
                    let nbt: Terrain = fastnbt::from_bytes(&bytes).map_err(|e| format!("NBT decode: {e}"))?;
                    if (nbt.x, nbt.z) != (x, z) { return Err("NBT coordinates disagree".into()); }
                    if world.get_chunk(x, z).is_some() { return Err("Chunk became loaded (possibly another player); retry on idle server".into()); }
                    lines.push(format!("{dim}: {} regions; unloaded ({x},{z}) OK, {} bytes, {} sections", regions.len(), bytes.len(), nbt.sections.len()));
                    tested = true;
                    break;
                }
            }
            if tested && missing_tested { break; }
        }
        if !tested { lines.push(format!("{dim}: {} regions; no unloaded sample found (not tested)", regions.len())); }
        lines.push(format!("{dim}: missing slot check: {}", if missing_tested {"OK"} else {"not tested"}));
        if !matches!(saved_world::list_chunk_slots(&id, &dim, i32::MIN, 0), Err(ReadError::InvalidCoordinate)) {
            return Err("Invalid coordinate was not rejected".into());
        }
    }
    if lines.is_empty() { return Err("No worlds available".into()); }
    Ok(lines.join("\n"))
}
impl CommandHandler for Handler {
    fn handle(&self, sender: CommandSender, server: Server, _args: ConsumedArgs) -> Result<i32, CommandError> {
        let message = report(server).map_err(|e| CommandError::CommandFailed(TextComponent::text(&e)))?;
        sender.send_system_message(TextComponent::text(&message));
        Ok(1)
    }
}
impl Plugin for Probe {
    fn new() -> Self { Self }
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata { name: "saved-world-probe".into(), version: "0.1.0".into(), authors: vec!["wozt".into()], description: "Read-only saved-world integration probe".into(), dependencies: vec![], permissions: vec![WORLD_SAVED_READ.into()] }
    }
    fn on_load(&self, context: Context) -> Result<(), String> {
        context.register_permission(&Permission { node: PERM.into(), description: "Run saved-world integration probe".into(), default: PermissionDefault::Op(PermissionLevel::Four), children: vec![] }).map_err(|e| format!("Permission: {e}"))?;
        context.register_command(Command::new(&["savedworldprobe".to_owned()], "Verify saved-world API").execute(Handler), PERM);
        Ok(())
    }
}
register_plugin!(Probe);
