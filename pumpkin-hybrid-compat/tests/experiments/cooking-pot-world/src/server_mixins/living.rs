//! A code mod's entities in the server's world. The entity is the module's object, of its class
//! over Minecraft's own (`remap::official`), which moves, thinks and saves itself; the engine
//! holds a `ModEntity` for it, whose place follows the object's, and the packets of vanilla's
//! `ServerEntity` tell the clients.

use super::{MODULE, Object, add, argument, codecs, constant, engine_hooks, networking, together, values::helper, warn};
use pumpkin_core::{
    entity::{Entity, EntityBase, dismount_helper, living::LivingEntity, player::Player, r#type::DynamicEntityFactory},
    net::java::JavaClient,
    server::Server,
    world::{World, entity_tracker::{JavaEntityProjection, TrackedEntity}},
};
use pumpkin_data::{damage::DamageType, entity::EntityType, item_stack::ItemStack, tag::Taggable};
use pumpkin_hybrid_compat::aot::general_runtime::{in_permanent, read_array, read_byte_array, read_string, retain_word, string};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::{Hand, math::vector3::Vector3};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex, PoisonError, RwLock, Weak, atomic::{AtomicBool, Ordering::Relaxed}};

const PACKETS: &str = "pumpkin/codecs/Packets";
const RIDERS: &str = "net/minecraft/world/entity/Riders";
const OBJECT_TO_VOID: &str = "(Ljava/lang/Object;)V";

/// The entity in a world of each module's object, by its address inverted: the place an entry
/// leaves keeps its key, which the module's collector must not take for the object in use.
static LIVE: LazyLock<Mutex<HashMap<i64, Weak<ModEntity>>>> = LazyLock::new(Mutex::default);
/// Their ids, whose packets are the module's and not the engine's (`multiversion`).
static IDS: LazyLock<RwLock<HashSet<i32>>> = LazyLock::new(RwLock::default);
/// The module's objects whose entity the server dropped, until the tick's end tells the module.
static UNLOADED: Mutex<Vec<i64>> = Mutex::new(Vec::new());

pub(super) struct ModEntity {
    entity: Entity,
    word: i64,
    /// `Entities.Tracker`, 0 when it could not be made.
    tracker: i64,
    seen: Mutex<HashSet<uuid::Uuid>>,
    /// Whether its tick failed, which the log names once.
    failed: AtomicBool,
    /// Its save, when the mod could not read it: it is written back as it came.
    unread: Mutex<Option<NbtCompound>>,
    /// Where the module's object last was: anywhere else is where the engine put it since.
    followed: Mutex<Option<(Vector3<f64>, f32, f32)>>,
}

impl Drop for ModEntity {
    fn drop(&mut self) {
        let mut live = LIVE.lock().unwrap_or_else(PoisonError::into_inner);
        // Not when the object has another entity since, as in another world.
        if live.get(&!self.word).is_some_and(|entity| entity.strong_count() == 0) {
            live.remove(&!self.word);
        }
        drop(live);
        IDS.write().unwrap_or_else(PoisonError::into_inner).remove(&self.entity.entity_id);
        UNLOADED.lock().unwrap_or_else(PoisonError::into_inner).push(self.word);
    }
}

/// Runs it while no entity the server drops leaves its object's word to `UNLOADED`.
pub(super) fn still(calls: &mut dyn FnMut()) {
    let _unloaded = UNLOADED.lock().unwrap_or_else(PoisonError::into_inner);
    calls();
}

/// Tells the module of the entities the server dropped since the last tick.
pub(super) fn ticked() {
    static TRACED: LazyLock<bool> = LazyLock::new(|| std::env::var_os("PUMPKIN_AOT_TRACE_ARENA").is_some());
    static TICKS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
    if *TRACED && TICKS.fetch_add(1, Relaxed).is_multiple_of(600) {
        let live: Vec<_> = LIVE.lock().unwrap_or_else(PoisonError::into_inner).values().filter_map(Weak::upgrade).collect();
        let removed = live.iter().filter(|entity| entity.entity.is_removed()).count();
        eprintln!("ENTITIES {} of the module, {removed} of them removed", live.len());
    }
    // They stay in the list, where the collector looks, until the module was told.
    let mut gone = UNLOADED.lock().unwrap_or_else(PoisonError::into_inner).clone();
    for &word in &gone {
        if of_word(word).is_none() {
            passing(|| helper("unloaded", OBJECT_TO_VOID, &[word]));
        }
    }
    let mut unloaded = UNLOADED.lock().unwrap_or_else(PoisonError::into_inner);
    let told = gone.len();
    // Nor must it take what the lists leave behind for an object in use.
    for word in unloaded[..told].iter_mut().chain(&mut gone) {
        // SAFETY: a plain word of a list; volatile so that the write is not left out.
        unsafe { std::ptr::write_volatile(word, 0) };
    }
    unloaded.drain(..told);
}

/// Whether the engine's packets about this entity must not go.
pub(crate) fn is_module_entity(id: i32) -> bool {
    IDS.read().unwrap_or_else(PoisonError::into_inner).contains(&id)
}

/// The engine's entity of the module's object, when it is in a world.
pub(super) fn of_word(word: i64) -> Option<Arc<dyn EntityBase>> {
    let live = LIVE.lock().unwrap_or_else(PoisonError::into_inner);
    live.get(&!word)?.upgrade().map(|entity| entity as Arc<dyn EntityBase>)
}

/// The module's object of the engine's entity.
pub(super) fn word_of(entity: &dyn EntityBase) -> Option<i64> {
    entity.cast_any().downcast_ref::<ModEntity>().map(|entity| entity.word)
}

/// The entity a host object is.
pub(super) fn base(object: &Object) -> Option<Arc<dyn EntityBase>> {
    match object {
        Object::Entity(entity) => Some(entity.clone()),
        Object::Player(player) => Some(player.clone()),
        _ => None,
    }
}

/// The word of any entity of the server's.
pub(super) fn word(entity: &dyn EntityBase) -> i64 {
    if let Some(word) = word_of(entity) {
        return word;
    }
    let base = entity.get_entity();
    let (world, id) = (base.world.load_full(), base.entity_uuid);
    if let Some(player) = world.get_player_by_uuid(id) {
        return add(Object::Player(player));
    }
    world.get_entity_by_uuid(id).map_or(0, |entity| add(Object::Entity(entity)))
}

/// A `java.util.UUID` of the module.
pub(super) fn uuid_of(word: i64) -> Option<uuid::Uuid> {
    let module = MODULE.get()?;
    let half = |field: &str| module.field(word, "java/util/UUID", field).map(|half| half as u64);
    Some(uuid::Uuid::from_u64_pair(half("mostSigBits")?, half("leastSigBits")?))
}

/// Runs calls that make what the server keeps as long as the entity.
fn lasting<R>(calls: impl FnOnce() -> Option<R>) -> Option<R> {
    MODULE.get()?.in_permanent_arena(|| together(calls)).ok()?
}

/// Runs calls on an entity: what they make goes unless the entity or another object keeps it.
fn passing<R>(calls: impl FnOnce() -> Option<R>) -> Option<R> {
    super::reclaimable(MODULE.get()?, || together(calls)).ok()?
}

/// `Entities.state`: see there for what each number is.
fn state(word: i64) -> Option<[f64; 16]> {
    let read = read_array(helper("state", "(Ljava/lang/Object;)[D", &[word])?)?;
    let numbers: Vec<f64> = read.into_iter().map(|bits| f64::from_bits(bits as u64)).collect();
    numbers.try_into().ok()
}

impl ModEntity {
    /// The entity of `word` as the engine's `entity`, known to the module by its id and UUID.
    fn of(entity: Entity, word: i64, interval: i32) -> Option<Arc<Self>> {
        let world = entity.world.load_full();
        let id = string(&entity.entity_uuid.to_string());
        helper("identify", "(Ljava/lang/Object;ILjava/lang/String;)V", &[word, entity.entity_id.into(), id])?;
        let tracker = helper(
            "tracker",
            "(Lnet/minecraft/server/level/ServerLevel;Ljava/lang/Object;II)Ljava/lang/Object;",
            &[add(Object::World(world)), word, interval.into(), 1],
        )
        .unwrap_or(0);
        [word, tracker].into_iter().for_each(retain_word);
        IDS.write().unwrap_or_else(PoisonError::into_inner).insert(entity.entity_id);
        let made = Arc::new(Self { entity, word, tracker, seen: Mutex::default(), failed: AtomicBool::new(false), unread: Mutex::default(), followed: Mutex::default() });
        LIVE.lock().unwrap_or_else(PoisonError::into_inner).insert(!word, Arc::downgrade(&made));
        Some(made)
    }

    fn place(&self) -> (Vector3<f64>, f32, f32) {
        (self.entity.pos.load(), self.entity.yaw.load(), self.entity.pitch.load())
    }

    /// The module's object where the engine put its entity: a driver's client moves its vehicle.
    fn lead(&self) {
        let place = self.place();
        let mut followed = self.followed.lock().unwrap_or_else(PoisonError::into_inner);
        if followed.replace(place) == Some(place) {
            return;
        }
        drop(followed);
        let (at, yaw, pitch) = place;
        let at = [at.x, at.y, at.z].map(|at| at.to_bits() as i64);
        helper("place", "(Ljava/lang/Object;DDDFF)V", &[self.word, at[0], at[1], at[2], yaw.to_bits().into(), pitch.to_bits().into()]);
    }

    /// Calls one of `Riders`, on the vehicle and `passenger`.
    fn rider(&self, name: &str, result: &str, passenger: &dyn EntityBase) -> Option<i64> {
        let descriptor = format!("(Ljava/lang/Object;Ljava/lang/Object;){result}");
        passing(|| super::values::helper_of(RIDERS, name, &descriptor, &[self.word, word(passenger)]))
    }

    /// The engine's entity where the module's now is.
    fn follow(&self) -> Option<()> {
        let [x, y, z, dx, dy, dz, yaw, pitch, head, body, ground, removed, _, width, height, eyes] = state(self.word)?;
        let entity = &self.entity;
        entity.last_pos.store(entity.pos.load());
        let mut size = entity.entity_dimension.load();
        if (size.width, size.height) != (width as f32, height as f32) {
            (size.width, size.height, size.eye_height) = (width as f32, height as f32, eyes as f32);
            entity.entity_dimension.store(size);
            entity.bounding_box.store(Entity::make_bounding_box(entity.entity_type, entity.pos.load(), &size));
        }
        // One its driver's client moved meanwhile stays there, and the module's goes to it.
        let mut followed = self.followed.lock().unwrap_or_else(PoisonError::into_inner);
        if !entity.has_passengers() || followed.is_none_or(|followed| followed == self.place()) {
            entity.set_pos(Vector3::new(x, y, z));
            entity.yaw.store(yaw as f32);
            entity.pitch.store(pitch as f32);
            *followed = Some(self.place());
        }
        drop(followed);
        entity.velocity.store(Vector3::new(dx, dy, dz));
        entity.head_yaw.store(head as f32);
        entity.body_yaw.store(body as f32);
        entity.on_ground.store(ground != 0.0, Relaxed);
        if removed != 0.0 && !entity.is_removed() {
            entity.remove();
        }
        Some(())
    }

    fn send_all(&self, packets: i64, player: &Player) {
        for packet in read_array(packets).unwrap_or_default() {
            send(player, packet);
        }
    }
}

/// Sends a client one of the module's packets: its own payload, or Minecraft's by its bytes.
pub(super) fn send(player: &Player, packet: i64) -> Option<()> {
    let payload = helper("payload", "(Ljava/lang/Object;)Ljava/lang/Object;", &[packet])?;
    if payload != 0 {
        return networking::send(player, payload);
    }
    let (name, bytes) = written(packet)?;
    send_raw(player, &name, &bytes)
}

/// A packet's name and body.
fn written(packet: i64) -> Option<(String, Vec<u8>)> {
    let module = MODULE.get()?;
    let call = |name: &str, descriptor: &str, words: &[i64]| match module.call(PACKETS, name, descriptor, words) {
        Ok((0, word)) => Some(word),
        Ok((status, _)) => {
            warn(&format!("Packets.{name} terminó con el estado {status}"));
            None
        }
        Err(error) => {
            warn(&format!("Packets.{name}: {error}"));
            None
        }
    };
    let name = read_string(call("name", "(Ljava/lang/Object;)Ljava/lang/String;", &[packet])?)?;
    let registries = constant(Object::RegistryAccess, |known| matches!(known, Object::RegistryAccess));
    let bytes = call("bytes", "(Ljava/lang/Object;Lnet/minecraft/core/RegistryAccess;)[B", &[packet, registries])?;
    if bytes == 0 {
        warn(&format!("Entidad del mod: el paquete {name} no tiene códec"));
        return None;
    }
    Some((name, read_byte_array(bytes)?))
}

pub(super) fn send_raw(player: &Player, name: &str, bytes: &[u8]) -> Option<()> {
    let client = player.client.java()?;
    let Some(id) = crate::multiversion::entity_packet_id(name, client.version.load()) else {
        warn(&format!("Entidad del mod: el paquete {name} no tiene id"));
        return None;
    };
    if super::trace_on() {
        eprintln!("PAQUETE {name} {} bytes {:02x?}", bytes.len(), &bytes[..bytes.len().min(12)]);
    }
    client.try_enqueue_raw_packet_direct(id, bytes).then_some(())
}

/// `HostLevel.broadcast`: to who sees the entity.
pub(super) fn broadcast(id: i32, itself: bool, name: &str, bytes: &[u8]) {
    let live: Vec<Arc<ModEntity>> =
        LIVE.lock().unwrap_or_else(PoisonError::into_inner).values().filter_map(Weak::upgrade).collect();
    if let Some(entity) = live.iter().find(|entity| entity.entity.entity_id == id) {
        let world = entity.entity.world.load();
        let seen = entity.seen.lock().unwrap_or_else(PoisonError::into_inner).clone();
        for player in world.players.load().iter().filter(|player| seen.contains(&player.gameprofile.id)) {
            send_raw(player, name, bytes);
        }
        return;
    }
    // A player or an entity of the engine's: to who is near it.
    let worlds = super::SERVER.get().and_then(Weak::upgrade).map(|server| server.worlds.load_full());
    for world in worlds.iter().flat_map(|worlds| worlds.iter()) {
        if let Some(entity) = world.get_entity_by_id(id) {
            for player in world.get_nearby_players(entity.get_entity().pos.load(), 128.0) {
                if itself || player.get_entity().entity_id != id {
                    send_raw(&player, name, bytes);
                }
            }
        }
    }
}

impl JavaEntityProjection for ModEntity {
    fn part_ids(&self) -> std::ops::Range<i32> {
        0..0
    }

    fn spawn(&self, _owner: &Entity, client: &JavaClient) {
        let player = client.player.load_full();
        let Some(player) = player.as_ref() else { return };
        self.seen.lock().unwrap_or_else(PoisonError::into_inner).insert(player.gameprofile.id);
        passing(|| {
            let packets = helper(
                "pair",
                "(Ljava/lang/Object;Lnet/minecraft/server/level/ServerPlayer;)[Ljava/lang/Object;",
                &[self.tracker, add(Object::Player(player.clone()))],
            )?;
            self.send_all(packets, player);
            Some(())
        });
    }

    fn sync(&self, _owner: &Entity, tracked: &TrackedEntity, world: &World) {
        if self.tracker == 0 {
            return;
        }
        let players = world.players.load();
        let (seen, gone): (Vec<_>, Vec<_>) = {
            let mut known = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
            let gone: Vec<_> = known.extract_if(|id| !tracked.is_seen_by(id)).collect();
            (players.iter().filter(|player| known.contains(&player.gameprofile.id)).cloned().collect(), gone)
        };
        passing(|| {
            for player in players.iter().filter(|player| gone.contains(&player.gameprofile.id)) {
                helper(
                    "unpair",
                    "(Ljava/lang/Object;Lnet/minecraft/server/level/ServerPlayer;)V",
                    &[self.tracker, add(Object::Player(player.clone()))],
                );
            }
            let packets = helper("changes", "(Ljava/lang/Object;)[Ljava/lang/Object;", &[self.tracker])?;
            for player in &seen {
                self.send_all(packets, player);
            }
            Some(())
        });
    }
}

impl EntityBase for ModEntity {
    fn java_projection(&self) -> Option<&dyn JavaEntityProjection> {
        (self.tracker != 0).then_some(self as &dyn JavaEntityProjection)
    }

    fn get_entity(&self) -> &Entity {
        &self.entity
    }

    fn get_living_entity(&self) -> Option<&LivingEntity> {
        None
    }

    fn cast_any(&self) -> &dyn std::any::Any {
        self
    }

    fn tick(&self, _caller: &dyn EntityBase, _server: &Server) {
        let Some(module) = MODULE.get() else { return };
        let ran = passing(|| {
            self.lead();
            let ran = module.call(super::values::HELPERS, "tick", OBJECT_TO_VOID, &[self.word]);
            self.follow();
            Some(ran)
        });
        let failure = match ran {
            Some(Ok((0, _))) => return,
            Some(Ok((status, _))) => format!("terminó con el estado {status}"),
            Some(Err(error)) => error.to_string(),
            None => "no se pudo ejecutar".to_owned(),
        };
        if !self.failed.swap(true, Relaxed) {
            warn(&format!("El tick de {} {failure}", self.entity.entity_type.resource_name));
            super::trace_last_calls();
        }
    }

    fn can_add_passenger(&self, passenger: &dyn EntityBase) -> bool {
        self.rider("accepts", "Z", passenger).is_some_and(|accepts| accepts != 0)
    }

    /// As many as `can_add_passenger` takes.
    fn max_passengers(&self) -> usize {
        usize::MAX
    }

    fn on_passenger_added(&self, passenger: &dyn EntityBase, _is_first_passenger: bool) {
        self.rider("add", "V", passenger);
    }

    fn on_passenger_removed(&self, passenger: &dyn EntityBase, _is_last_passenger: bool) {
        self.rider("remove", "V", passenger);
    }

    /// On its top until `on_rider_positioned` seats it.
    fn passenger_attachment_point(&self, _passenger: &dyn EntityBase, _index: usize) -> Option<Vector3<f64>> {
        Some(Vector3::new(0.0, self.entity.entity_dimension.load().height.into(), 0.0))
    }

    fn on_rider_positioned(&self, passenger: &dyn EntityBase) {
        passing(|| {
            self.lead();
            helper("seat", "(Ljava/lang/Object;Ljava/lang/Object;)V", &[self.word, word(passenger)])
        });
    }

    fn get_controlling_passenger(&self) -> Option<Arc<dyn EntityBase>> {
        if !self.entity.has_passengers() {
            return None;
        }
        passing(|| {
            let driver = helper("driver", "(Ljava/lang/Object;)Ljava/lang/Object;", &[self.word])?;
            of_word(driver).or_else(|| base(&argument(driver)?))
        })
    }

    fn dismount_location_for_passenger(&self, passenger: &dyn EntityBase) -> Vector3<f64> {
        let at = passing(|| {
            self.lead();
            read_array(helper("dismount", "(Ljava/lang/Object;Ljava/lang/Object;)[D", &[self.word, word(passenger)])?)
        });
        match at.as_deref() {
            Some(&[x, y, z]) => Vector3::new(f64::from_bits(x as u64), f64::from_bits(y as u64), f64::from_bits(z as u64)),
            _ => dismount_helper::vehicle_top(&self.entity),
        }
    }

    fn check_fall_damage(&self, _caller: &dyn EntityBase, y_motion: f64, on_ground: bool) {
        passing(|| {
            self.lead();
            super::values::helper_of(RIDERS, "moved", "(Ljava/lang/Object;DZ)V", &[self.word, y_motion.to_bits() as i64, on_ground.into()])
        });
    }

    fn set_paddle_state(&self, left: bool, right: bool) {
        passing(|| helper("paddle", "(Ljava/lang/Object;ZZ)V", &[self.word, left.into(), right.into()]));
    }

    fn teleport(&self, position: Vector3<f64>, yaw: Option<f32>, pitch: Option<f32>, world: Arc<World>) {
        let (yaw, pitch) = (yaw.unwrap_or_else(|| self.entity.yaw.load()), pitch.unwrap_or_else(|| self.entity.pitch.load()));
        passing(|| {
            let at = [position.x, position.y, position.z].map(|at| at.to_bits() as i64);
            let turned = [yaw, pitch].map(|angle| i64::from(angle.to_bits()));
            helper("place", "(Ljava/lang/Object;DDDFF)V", &[self.word, at[0], at[1], at[2], turned[0], turned[1]])
        });
        self.entity.teleport(position, Some(yaw), Some(pitch), &world);
    }

    fn damage_with_context(
        &self,
        _caller: &dyn EntityBase,
        amount: f32,
        damage_type: DamageType,
        _position: Option<Vector3<f64>>,
        source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
    ) -> bool {
        passing(|| {
            let kind = damage_holder(&format!("minecraft:{}", damage_type.registry_key()));
            let (direct, by) = (source.or(cause).map_or(0, word), cause.or(source).map_or(0, word));
            helper(
                "hurt",
                "(Ljava/lang/Object;Lnet/minecraft/core/Holder;Ljava/lang/Object;Ljava/lang/Object;F)Z",
                &[self.word, kind, direct, by, amount.to_bits().into()],
            )
        })
        .is_some_and(|hurt| hurt != 0)
    }

    fn interact_with_hand(&self, player: &Arc<Player>, item_stack: &mut ItemStack, hand: Hand) -> Option<bool> {
        let used = passing(|| {
            let hand = i64::from(!matches!(hand, Hand::Right));
            helper(
                "interact",
                "(Ljava/lang/Object;Lnet/minecraft/world/entity/player/Player;IDDD)Z",
                &[self.word, add(Object::Player(player.clone())), hand, 0, 0, 0],
            )
        });
        // The module changes the player's own stack, which the engine sets from this one.
        *item_stack = player.inventory().get_stack_in_hand(hand);
        Some(used.is_some_and(|used| used != 0))
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        if let Some(unread) = &*self.unread.lock().unwrap_or_else(PoisonError::into_inner) {
            *nbt = unread.clone();
            return;
        }
        self.entity.write_nbt(nbt);
        let saved = passing(|| {
            let tag = codecs::new_compound(NbtCompound::new());
            let failed = helper("save", "(Ljava/lang/Object;Lnet/minecraft/nbt/CompoundTag;)Ljava/lang/String;", &[self.word, tag])?;
            if let Some(why) = read_string(failed) {
                warn(&format!("Entidad del mod: {} no se guardó entera: {why}", self.entity.entity_type.resource_name));
            }
            engine_hooks::compound(&argument(tag)?, |tag| tag.clone())
        });
        for (name, tag) in saved.into_iter().flat_map(|saved| saved.child_tags) {
            nbt.put(&name, tag);
        }
    }

    fn read_nbt_non_mut(&self, nbt: &NbtCompound) {
        let read = passing(|| {
            let tag = codecs::new_compound(nbt.clone());
            helper("load", "(Ljava/lang/Object;Lnet/minecraft/nbt/CompoundTag;)V", &[self.word, tag])?;
            // The engine's id and UUID stay: it made the entity with those of the tag.
            let id = string(&self.entity.entity_uuid.to_string());
            helper("identify", "(Ljava/lang/Object;ILjava/lang/String;)V", &[self.word, self.entity.entity_id.into(), id])?;
            self.follow()
        });
        if read.is_none() {
            warn(&format!("Entidad del mod: {} no se pudo leer; se guardará como estaba", self.entity.entity_type.resource_name));
            *self.unread.lock().unwrap_or_else(PoisonError::into_inner) = Some(nbt.clone());
        }
    }
}

/// `ServerLevel.addFreshEntity`: whether the module's entity joined the world.
pub(super) fn join(world: &Arc<World>, word: i64) -> Option<bool> {
    if !in_permanent() {
        warn("Entidad del mod creada fuera de la memoria permanente: no entra en el mundo");
        return None;
    }
    let Some(Object::ModEntityType(kind)) = argument(helper("type", "(Ljava/lang/Object;)Ljava/lang/Object;", &[word])?) else {
        warn("Entidad del mod de un tipo que el servidor no conoce");
        return None;
    };
    let (key, interval) = (super::entities::key(kind)?, super::entities::update_interval(kind));
    let made = EntityType::from_name(&key)?;
    let id = read_string(helper("uuid", "(Ljava/lang/Object;)Ljava/lang/String;", &[word])?)?;
    let [x, y, z, ..] = state(word)?;
    let entity = Entity::from_uuid(uuid::Uuid::parse_str(&id).ok()?, world.clone(), Vector3::new(x, y, z), made);
    let entity = ModEntity::of(entity, word, interval)?;
    entity.follow()?;
    Some(world.spawn_entity(entity))
}

/// How the engine makes each of the mods' entities, from a save or a command.
pub(super) fn factories(types: Vec<(usize, &'static str)>) -> HashMap<&'static str, DynamicEntityFactory> {
    types
        .into_iter()
        .map(|(kind, key)| {
            let factory: DynamicEntityFactory = Box::new(move |entity| {
                let made = lasting(|| {
                    let level = add(Object::World(entity.world.load_full()));
                    let word = super::entities::create(kind, level)?;
                    let at = entity.pos.load();
                    let at = [at.x, at.y, at.z].map(|at| at.to_bits() as i64);
                    helper("place", "(Ljava/lang/Object;DDDFF)V", &[word, at[0], at[1], at[2], 0, 0])?;
                    Some(word)
                });
                let Some(word) = made else {
                    warn(&format!("{key}: el mod no creó la entidad"));
                    return Arc::new(entity);
                };
                // Read before `of` takes the entity: one it could not name stays the engine's.
                let (id, world, at, of) = (entity.entity_uuid, entity.world.load_full(), entity.pos.load(), entity.entity_type);
                match lasting(|| ModEntity::of(entity, word, super::entities::update_interval(kind))) {
                    Some(made) => made,
                    None => Arc::new(Entity::from_uuid(id, world, at, of)),
                }
            });
            (key, factory)
        })
        .collect()
}

/// The holder of a damage type.
pub(super) fn damage_holder(key: &str) -> i64 {
    constant(Object::DamageHolder(key.to_owned()), |known| matches!(known, Object::DamageHolder(other) if other == key))
}

/// The module's `DamageType` of a key, one for each.
fn damage_type(key: &str) -> Option<i64> {
    static KNOWN: LazyLock<Mutex<HashMap<String, i64>>> = LazyLock::new(Mutex::default);
    if let Some(&word) = KNOWN.lock().unwrap_or_else(PoisonError::into_inner).get(key) {
        return Some(word);
    }
    use pumpkin_data::damage::{DamageEffects, DamageScaling};
    let kind = DamageType::from_name(key.strip_prefix("minecraft:").unwrap_or(key))?;
    let scaling = match kind.scaling {
        DamageScaling::Never => "NEVER",
        DamageScaling::WhenCausedByLivingNonPlayer => "WHEN_CAUSED_BY_LIVING_NON_PLAYER",
        DamageScaling::Always => "ALWAYS",
    };
    let effects = match kind.effects {
        None | Some(DamageEffects::Hurt) => "HURT",
        Some(DamageEffects::Thorns) => "THORNS",
        Some(DamageEffects::Drowning) => "DROWNING",
        Some(DamageEffects::Burning) => "BURNING",
        Some(DamageEffects::Poking) => "POKING",
        Some(DamageEffects::Freezing) => "FREEZING",
    };
    let word = lasting(|| {
        helper(
            "damageType",
            "(Ljava/lang/String;Ljava/lang/String;FLjava/lang/String;)Ljava/lang/Object;",
            &[string(kind.message_id), string(scaling), kind.exhaustion.to_bits().into(), string(effects)],
        )
    })?;
    retain_word(word);
    KNOWN.lock().unwrap_or_else(PoisonError::into_inner).insert(key.to_owned(), word);
    Some(word)
}

pub(super) fn serve((class, name): (&str, &str), this: Option<&Object>, arguments: &[i64]) -> Option<Option<i64>> {
    let first = || arguments.first().and_then(|&word| argument(word));
    Some(match (class, name, this) {
        ("DamageTypes", field, None) if field.starts_with("static.") => {
            Some(add(Object::ResourceKey(format!("minecraft:{}", field[7..].to_ascii_lowercase()))))
        }
        ("Registry", "getHolderOrThrow" | "getHolder" | "getOrThrow" | "get", Some(Object::BuiltInRegistry("minecraft:damage_type"))) => {
            let Some(Object::ResourceKey(key) | Object::Identifier(key)) = first() else { return Some(None) };
            match name {
                "getHolderOrThrow" => Some(damage_holder(&key)),
                "getHolder" => return None,
                _ => damage_type(&key),
            }
        }
        ("Holder" | "Holder$Reference", _, Some(Object::DamageHolder(key))) => match name {
            "value" => damage_type(key),
            "is" => Some(i64::from(match first() {
                Some(Object::ResourceKey(other) | Object::Identifier(other)) => other == *key,
                Some(Object::Tag(_, tag)) => {
                    let id = u16::from(DamageType::from_name(key.strip_prefix("minecraft:").unwrap_or(key))?.id);
                    super::items::tagged(pumpkin_data::tag::RegistryKey::DamageType, id, &tag)
                }
                _ => return Some(None),
            })),
            "getRegisteredName" => Some(string(key)),
            "unwrapKey" | "key" => Some(add(Object::ResourceKey(key.clone()))),
            "isBound" | "instanceof" => Some(1),
            _ => return None,
        },
        // A registry as the numbers its entries have for the client.
        ("Registry" | "DefaultedRegistry" | "IdMap", "asHolderIdMap", Some(Object::BuiltInRegistry(registry))) => {
            Some(constant(Object::BuiltInRegistry(registry), |known| matches!(known, Object::BuiltInRegistry(other) if other == registry)))
        }
        ("IdMap", "instanceof", Some(Object::BuiltInRegistry(_))) => Some(1),
        ("Registry" | "DefaultedRegistry" | "IdMap", "byId" | "byIdOrThrow", Some(Object::BuiltInRegistry("minecraft:mob_effect"))) => {
            crate::multiversion::client_key("minecraft:mob_effect", arguments[0] as i32).map(super::effects::holder)
        }
        ("Registry" | "DefaultedRegistry" | "IdMap", "getId" | "getIdOrThrow", Some(Object::BuiltInRegistry(registry))) => {
            let key = match first() {
                Some(Object::ModEntityType(kind)) => super::entities::key(kind),
                Some(Object::Attribute(key) | Object::Effect(key) | Object::DamageHolder(key) | Object::SoundEvent(key)) => Some(key),
                _ => super::items::serve(
                    ("net/minecraft/core/Registry", "Registry", "getKey", "(Ljava/lang/Object;)Lnet/minecraft/resources/Identifier;"),
                    this.cloned(),
                    arguments,
                )
                .flatten()
                .and_then(|key| match argument(key) {
                    Some(Object::Identifier(key)) => Some(key),
                    _ => None,
                }),
            };
            // The name 1.21.9 gave `chain`.
            let key = key.map(|key| if key == "minecraft:iron_chain" { "minecraft:chain".to_owned() } else { key });
            let id = key.and_then(|key| crate::multiversion::client_id(registry, &key));
            if id.is_none() {
                warn(&format!("{registry}: un valor sin id para el cliente"));
            }
            id.map(i64::from)
        }
        _ => return None,
    })
}
