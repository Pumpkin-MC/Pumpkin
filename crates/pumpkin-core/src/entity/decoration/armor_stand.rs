use std::sync::atomic::{AtomicI32, AtomicI64, AtomicU8, Ordering};

use crate::entity::{Entity, EntityBase, living::LivingEntity};
use crossbeam::atomic::AtomicCell;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::{
    Block,
    damage::DamageType,
    data_component_impl::{EquipmentSlot, EquipmentType},
    entity::{EntityStatus, EntityType},
    game_event::GameEvent,
    item::Item,
    sound::{Sound, SoundCategory},
    tag::{self, Taggable},
};
use pumpkin_inventory::entity_equipment::EntityEquipment;
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_protocol::bedrock::server::actor_event::ActorEventID;
use pumpkin_util::math::{
    boundingbox::EntityDimensions, euler_angle::EulerAngle, vector3::Vector3,
};

#[derive(Debug, Clone, Copy)]
pub struct PackedRotation {
    pub head: EulerAngle,
    pub body: EulerAngle,
    pub left_arm: EulerAngle,
    pub right_arm: EulerAngle,
    pub left_leg: EulerAngle,
    pub right_leg: EulerAngle,
}

impl Default for PackedRotation {
    fn default() -> Self {
        Self {
            head: EulerAngle::new(0.0, 0.0, 0.0),
            body: EulerAngle::new(0.0, 0.0, 0.0),
            left_arm: EulerAngle::new(-10.0, 0.0, -10.0),
            right_arm: EulerAngle::new(-15.0, 0.0, 10.0),
            left_leg: EulerAngle::new(-1.0, 0.0, -1.0),
            right_leg: EulerAngle::new(1.0, 0.0, 1.0),
        }
    }
}

impl From<PackedRotation> for NbtTag {
    fn from(val: PackedRotation) -> Self {
        let mut compound = NbtCompound::new();
        compound.put("Head", val.head);
        compound.put("Body", val.body);
        compound.put("LeftArm", val.left_arm);
        compound.put("RightArm", val.right_arm);
        compound.put("LeftLeg", val.left_leg);
        compound.put("RightLeg", val.right_leg);
        Self::Compound(compound)
    }
}

impl From<NbtTag> for PackedRotation {
    #[expect(clippy::unnecessary_fallible_conversions)]
    fn from(tag: NbtTag) -> Self {
        if let NbtTag::Compound(compound) = tag {
            fn get_rotation(
                compound: &NbtCompound,
                key: &'static str,
                default: EulerAngle,
            ) -> EulerAngle {
                compound
                    .get(key)
                    .and_then(|tag| tag.clone().try_into().ok())
                    .unwrap_or(default)
            }

            let default = Self::default();

            Self {
                head: get_rotation(&compound, "Head", default.head),
                body: get_rotation(&compound, "Body", default.body),
                left_arm: get_rotation(&compound, "LeftArm", default.left_arm),
                right_arm: get_rotation(&compound, "RightArm", default.right_arm),
                left_leg: get_rotation(&compound, "LeftLeg", default.left_leg),
                right_leg: get_rotation(&compound, "RightLeg", default.right_leg),
            }
        } else {
            Self::default()
        }
    }
}

pub struct ArmorStandEntity {
    living_entity: LivingEntity,

    armor_stand_flags: AtomicU8,
    last_hit_time: AtomicI64,
    disabled_slots: AtomicI32,

    rotation: AtomicCell<PackedRotation>,
}

impl ArmorStandEntity {
    pub fn new(entity: Entity) -> Self {
        let living_entity = LivingEntity::new(entity);
        let packed_rotation = PackedRotation::default();

        Self {
            living_entity,
            armor_stand_flags: AtomicU8::new(0),
            last_hit_time: AtomicI64::new(0),
            disabled_slots: AtomicI32::new(0),
            rotation: AtomicCell::new(packed_rotation),
        }
    }

    pub fn set_small(&self, small: bool) {
        self.set_bit_field(ArmorStandFlags::Small, small);
    }

    pub fn is_small(&self) -> bool {
        (self.armor_stand_flags.load(Ordering::Relaxed) & ArmorStandFlags::Small as u8) != 0
    }

    pub fn set_show_arms(&self, show_arms: bool) {
        self.set_bit_field(ArmorStandFlags::ShowArms, show_arms);
    }

    pub fn should_show_arms(&self) -> bool {
        (self.armor_stand_flags.load(Ordering::Relaxed) & ArmorStandFlags::ShowArms as u8) != 0
    }

    pub fn set_hide_base_plate(&self, hide_base_plate: bool) {
        self.set_bit_field(ArmorStandFlags::HideBasePlate, hide_base_plate);
    }

    pub fn should_show_base_plate(&self) -> bool {
        (self.armor_stand_flags.load(Ordering::Relaxed) & ArmorStandFlags::HideBasePlate as u8) == 0
    }

    pub fn set_marker(&self, marker: bool) {
        self.set_bit_field(ArmorStandFlags::Marker, marker);
    }

    pub fn is_marker(&self) -> bool {
        (self.armor_stand_flags.load(Ordering::Relaxed) & ArmorStandFlags::Marker as u8) != 0
    }

    fn set_bit_field(&self, bit_field: ArmorStandFlags, set: bool) {
        let current = self.armor_stand_flags.load(Ordering::Relaxed);
        let new_value = if set {
            current | bit_field as u8
        } else {
            current & !(bit_field as u8)
        };
        self.armor_stand_flags.store(new_value, Ordering::Relaxed);
        self.update_dimensions();
    }

    /// Vanilla `ArmorStand.getDefaultDimensions`: a marker has no size, a small stand half.
    fn update_dimensions(&self) {
        let dimensions = if self.is_marker() {
            EntityDimensions::new(0.0, 0.0, 0.0)
        } else if self.is_small() {
            let size = Entity::type_dimensions(&EntityType::ARMOR_STAND).scale(0.5);
            EntityDimensions::new(size.width, size.height, 0.9875)
        } else {
            Entity::type_dimensions(&EntityType::ARMOR_STAND)
        };
        self.living_entity.entity.set_default_dimensions(dimensions);
    }

    pub fn can_use_slot(&self, slot: &EquipmentSlot) -> bool {
        !matches!(slot, EquipmentSlot::Body(_) | EquipmentSlot::Saddle(_))
            && !self.is_slot_disabled(slot)
    }

    pub fn is_slot_disabled(&self, slot: &EquipmentSlot) -> bool {
        let disabled_slots = self.disabled_slots.load(Ordering::Relaxed);

        is_slot_flag_set(disabled_slots, slot, 0)
            || (slot.slot_type() == EquipmentType::Hand && !self.should_show_arms())
    }

    pub fn set_slot_disabled(&self, slot: &EquipmentSlot, disabled: bool) {
        let slot_bit = 1 << slot.get_slot_index();
        let current = self.disabled_slots.load(Ordering::Relaxed);

        let new_val = if disabled {
            current | slot_bit
        } else {
            current & !slot_bit
        };

        self.disabled_slots.store(new_val, Ordering::Relaxed);
    }

    fn interact_with_equipment(
        &self,
        player: &std::sync::Arc<crate::entity::player::Player>,
        item_stack: &mut ItemStack,
        position: Option<Vector3<f64>>,
    ) -> bool {
        if self.is_marker()
            || item_stack.item.id == Item::NAME_TAG.id
            || player.gamemode.load() == pumpkin_util::GameMode::Spectator
            || (player.get_entity().is_sneaking() && !item_stack.is_empty())
        {
            return false;
        }

        let preferred_slot = crate::entity::mob::equipment::get_equipment_slot_for_item(item_stack);
        let mut equipment = self
            .living_entity
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut slot = if item_stack.is_empty() {
            let Some(position) = position else {
                return false;
            };
            get_clicked_slot(position.y, self.is_small(), &equipment)
        } else {
            preferred_slot.clone()
        };

        if !self.can_use_slot(&slot) {
            if !item_stack.is_empty() || !self.can_use_slot(&preferred_slot) {
                return false;
            }
            slot = preferred_slot;
        }

        let disabled_slots = self.disabled_slots.load(Ordering::Relaxed);
        let current_stack = equipment.get(&slot);
        if item_stack.is_empty() {
            if current_stack.is_empty() || is_slot_flag_set(disabled_slots, &slot, 8) {
                return false;
            }
        } else if is_slot_flag_set(disabled_slots, &slot, 16)
            || (!current_stack.is_empty()
                && (item_stack.item_count > 1 || is_slot_flag_set(disabled_slots, &slot, 8)))
        {
            return false;
        }

        let Some(updated_stand_stack) =
            exchange_equipment(&mut equipment, &slot, item_stack, player.is_creative())
        else {
            return false;
        };
        drop(equipment);

        self.living_entity
            .send_equipment_changes(&[(slot, updated_stand_stack)]);
        true
    }

    pub fn is_invisible(&self) -> bool {
        self.get_entity().invisible.load(Ordering::Relaxed)
    }

    pub fn pack_rotation(&self) -> PackedRotation {
        self.rotation.load()
    }

    pub fn unpack_rotation(&self, packed: &PackedRotation) {
        self.rotation.store(packed.to_owned());
    }

    fn break_and_drop_items(&self) {
        let entity = self.get_entity();
        //let name = entity.custom_name.unwrap_or(entity.get_name());

        //TODO: i am stupid! let armor_stand_item = ItemStack::new_with_component(1, &Item::ARMOR_STAND, vec![(DataComponent::CustomName, self.get_custom_name())]);
        let armor_stand_item = ItemStack::new(1, &Item::ARMOR_STAND);
        entity
            .world
            .load()
            .drop_stack(&entity.block_pos.load(), armor_stand_item);

        self.on_break();
    }

    fn cause_damage(&self, amount: f32, source: Option<&dyn EntityBase>) {
        let entity = self.get_entity();
        let health = self.living_entity.health.load() - amount;
        if health <= 0.5 {
            self.on_break();
            entity.remove();
        } else {
            self.living_entity.health.store(health);
            entity.world.load().emit_game_event_with_context(
                GameEvent::EntityDamage.name(),
                entity.pos.load(),
                &crate::world::game_event::GameEventContext {
                    source_entity: source,
                },
            );
        }
    }

    fn on_break(&self) {
        let entity = self.get_entity();
        let world = entity.world.load();
        world.play_sound(
            Sound::EntityArmorStandBreak,
            SoundCategory::Neutral,
            &entity.pos.load(),
        );

        let equipment_items = take_equipment_items(
            &mut self
                .living_entity
                .entity_equipment
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        let drop_pos = entity.block_pos.load().up();
        for item in equipment_items {
            world.drop_stack(&drop_pos, item);
        }
    }

    /// Spawns break particles at the armor stand's position.
    fn spawn_break_particles(entity: &Entity) {
        let world = entity.world.load();
        let pos = entity.pos.load();
        let width = entity.width();
        let height = entity.height();

        // ArmorStand.showBreakingParticles
        world.spawn_block_particle(
            Vector3::new(pos.x, pos.y + f64::from(height) / 1.5, pos.z),
            Vector3::new(width / 4.0, height / 4.0, width / 4.0),
            0.05,
            10,
            Block::OAK_PLANKS.default_state.id.as_u16(),
        );
    }
}

fn take_equipment_items(equipment: &mut EntityEquipment) -> Vec<ItemStack> {
    [
        EquipmentSlot::MAIN_HAND,
        EquipmentSlot::OFF_HAND,
        EquipmentSlot::FEET,
        EquipmentSlot::LEGS,
        EquipmentSlot::CHEST,
        EquipmentSlot::HEAD,
    ]
    .into_iter()
    .filter_map(|slot| equipment.equipment.remove(&slot))
    .filter(|item| !item.is_empty())
    .collect()
}

const fn is_slot_flag_set(disabled_slots: i32, slot: &EquipmentSlot, offset: i32) -> bool {
    disabled_slots & (1 << (slot.get_slot_index() + offset)) != 0
}

fn get_clicked_slot(y: f64, small: bool, equipment: &EntityEquipment) -> EquipmentSlot {
    let y = if small { y * 2.0 } else { y };
    for (slot, min_y, max_y) in [
        (EquipmentSlot::FEET, 0.1, 0.4),
        (EquipmentSlot::CHEST, 0.9, 1.6),
        (EquipmentSlot::LEGS, 0.4, 1.2),
        (EquipmentSlot::HEAD, 1.6, 1.975),
    ] {
        if (min_y..max_y).contains(&y) && !equipment.get(&slot).is_empty() {
            return slot;
        }
    }

    let main_hand = equipment.get(&EquipmentSlot::MAIN_HAND);
    let off_hand = equipment.get(&EquipmentSlot::OFF_HAND);
    if main_hand.is_empty() && !off_hand.is_empty() {
        EquipmentSlot::OFF_HAND
    } else {
        EquipmentSlot::MAIN_HAND
    }
}

fn exchange_equipment(
    equipment: &mut EntityEquipment,
    slot: &EquipmentSlot,
    item_stack: &mut ItemStack,
    creative: bool,
) -> Option<ItemStack> {
    let current_stack = equipment.get(slot);
    if item_stack.is_empty() {
        if current_stack.is_empty() {
            return None;
        }
        equipment.put(slot, ItemStack::EMPTY.clone());
        *item_stack = current_stack;
        return Some(ItemStack::EMPTY.clone());
    }

    if current_stack.is_empty() {
        let new_stand_stack = item_stack.copy_with_count(1);
        if !creative {
            item_stack.decrement(1);
            if item_stack.is_empty() {
                item_stack.clear();
            }
        }
        equipment.put(slot, new_stand_stack.clone());
        return Some(new_stand_stack);
    }

    if item_stack.item_count != 1 {
        return None;
    }

    let new_stand_stack = item_stack.clone();
    equipment.put(slot, new_stand_stack.clone());
    *item_stack = current_stack;
    Some(new_stand_stack)
}

impl EntityBase for ArmorStandEntity {
    fn can_hit(&self) -> bool {
        !self.get_entity().is_removed() && !self.is_marker()
    }

    fn can_be_seen_by_anyone(&self) -> bool {
        !self.is_invisible() && !self.is_marker()
    }

    fn write_custom_nbt(&self, nbt: &mut NbtCompound) {
        let disabled_slots = self.disabled_slots.load(Ordering::Relaxed);
        // ...

        nbt.put_bool("Invisible", self.is_invisible());
        nbt.put_bool("Small", self.is_small());
        nbt.put_bool("ShowArms", self.should_show_arms());
        nbt.put_int("DisabledSlots", disabled_slots);
        nbt.put_bool("NoBasePlate", !self.should_show_base_plate());
        if self.is_marker() {
            nbt.put_bool("Marker", true);
        }

        nbt.put("Pose", self.pack_rotation());
    }

    fn read_custom_nbt(&self, nbt: &NbtCompound) {
        let mut flags = 0u8;
        // ...

        if let Some(invisible) = nbt.get_bool("Invisible")
            && invisible
        {
            self.get_entity().set_invisible(invisible);
        }

        if let Some(small) = nbt.get_bool("Small")
            && small
        {
            flags |= ArmorStandFlags::Small as u8;
        }

        if let Some(show_arms) = nbt.get_bool("ShowArms")
            && show_arms
        {
            flags |= ArmorStandFlags::ShowArms as u8;
        }

        if let Some(disabled_slots) = nbt.get_int("DisabledSlots") {
            self.disabled_slots.store(disabled_slots, Ordering::Relaxed);
        }

        if let Some(no_base_plate) = nbt.get_bool("NoBasePlate") {
            if !no_base_plate {
                flags |= ArmorStandFlags::HideBasePlate as u8;
            }
        } else {
            flags |= ArmorStandFlags::HideBasePlate as u8;
        }

        if let Some(marker) = nbt.get_bool("Marker")
            && marker
        {
            flags |= ArmorStandFlags::Marker as u8;
        }

        self.armor_stand_flags.store(flags, Ordering::Relaxed);
        self.update_dimensions();

        if let Some(pose_tag) = nbt.get("Pose") {
            let packed: PackedRotation = pose_tag.clone().into();
            self.unpack_rotation(&packed);
        }
    }

    fn get_entity(&self) -> &Entity {
        &self.living_entity.entity
    }

    fn get_living_entity(&self) -> Option<&LivingEntity> {
        Some(&self.living_entity)
    }

    fn interact(
        &self,
        player: &std::sync::Arc<crate::entity::player::Player>,
        item_stack: &mut ItemStack,
    ) -> bool {
        self.interact_with_equipment(player, item_stack, None)
    }

    fn interact_with_hand(
        &self,
        player: &std::sync::Arc<crate::entity::player::Player>,
        item_stack: &mut ItemStack,
        _hand: pumpkin_util::Hand,
    ) -> Option<bool> {
        Some(self.interact_with_equipment(player, item_stack, None))
    }

    fn interact_with_hand_at(
        &self,
        player: &std::sync::Arc<crate::entity::player::Player>,
        item_stack: &mut ItemStack,
        _hand: pumpkin_util::Hand,
        position: Option<Vector3<f64>>,
    ) -> Option<bool> {
        Some(self.interact_with_equipment(player, item_stack, position))
    }

    fn kill(&self, _caller: &dyn EntityBase) {
        self.get_entity().remove();
        // TODO: emit GameEvent::ENTITY_DIE
    }

    fn damage_with_context(
        &self,
        _caller: &dyn EntityBase,
        _amount: f32,
        damage_type: DamageType,
        _position: Option<Vector3<f64>>,
        source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
    ) -> bool {
        let entity = self.get_entity();
        if entity.is_removed() {
            return false;
        }

        let world = entity.world.load();

        let mob_griefing_gamerule = {
            let game_rules = &world.level_info.load().game_rules;
            game_rules.mob_griefing
        };

        // Vanilla: only mob attackers are stopped by `mobGriefing`.
        if !mob_griefing_gamerule && cause.is_some_and(|cause| cause.get_mob().is_some()) {
            return false;
        }

        if damage_type.has_tag(&tag::DamageType::MINECRAFT_BYPASSES_INVULNERABILITY) {
            entity.remove();
            return false;
        }

        if entity.is_invulnerable_to(&damage_type, cause) || self.is_invisible() || self.is_marker()
        {
            return false;
        }

        if damage_type.has_tag(&tag::DamageType::MINECRAFT_IS_EXPLOSION) {
            self.on_break();
            entity.remove();
            return false;
        }

        let attacker = cause.or(source);
        if damage_type.has_tag(&tag::DamageType::MINECRAFT_IGNITES_ARMOR_STANDS) {
            if entity.is_on_fire() {
                self.cause_damage(0.15, attacker);
            } else {
                self.set_on_fire_for(5.0);
            }
            return false;
        }

        if damage_type.has_tag(&tag::DamageType::MINECRAFT_BURNS_ARMOR_STANDS)
            && self.living_entity.health.load() > 0.5
        {
            self.cause_damage(4.0, attacker);
            return false;
        }

        let can_break = damage_type.has_tag(&tag::DamageType::MINECRAFT_CAN_BREAK_ARMOR_STAND);
        let always_kills =
            damage_type.has_tag(&tag::DamageType::MINECRAFT_ALWAYS_KILLS_ARMOR_STANDS);

        if !can_break && !always_kills {
            return false;
        }

        if let Some(attacker) = attacker
            && let Some(player) = attacker.get_player()
        {
            if !player
                .abilities
                .try_lock()
                .is_ok_and(|a| a.allow_modify_world)
            {
                return false;
            } else if player.is_creative() {
                Self::spawn_break_particles(entity);
                entity.remove();
                return true;
            }
        }

        let time = world
            .level_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .query_gametime();

        if time - self.last_hit_time.load(Ordering::Relaxed) > 5 && !always_kills {
            world.send_entity_status(entity, EntityStatus::ArmorstandWobble, ActorEventID::None);
            world.play_sound(
                Sound::EntityArmorStandHit,
                SoundCategory::Neutral,
                &entity.block_pos.load().to_f64(),
            );
            self.last_hit_time.store(time, Ordering::Relaxed);
        } else {
            Self::spawn_break_particles(entity);
            world.play_sound(
                Sound::EntityArmorStandBreak,
                SoundCategory::Neutral,
                &entity.block_pos.load().to_f64(),
            );
            self.break_and_drop_items();
            entity.remove();
        }

        true
    }

    fn get_gravity(&self) -> f64 {
        0.08
    }

    fn cast_any(&self) -> &dyn std::any::Any {
        self
    }
}

pub enum ArmorStandFlags {
    /// Small armor stand Flag
    Small = 1,
    /// Show arms Flag
    ShowArms = 4,
    /// Hide base plate fLag
    HideBasePlate = 8,
    /// Marker Flag
    Marker = 16,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_all_equipment_once() {
        let slots = [
            EquipmentSlot::MAIN_HAND,
            EquipmentSlot::OFF_HAND,
            EquipmentSlot::FEET,
            EquipmentSlot::LEGS,
            EquipmentSlot::CHEST,
            EquipmentSlot::HEAD,
        ];
        let mut equipment = EntityEquipment::new();
        for slot in &slots {
            equipment.put(slot, ItemStack::new(1, &Item::STONE));
        }

        assert_eq!(take_equipment_items(&mut equipment).len(), slots.len());
        assert!(equipment.is_empty());
        assert!(take_equipment_items(&mut equipment).is_empty());
    }

    #[test]
    fn takes_no_items_from_empty_equipment() {
        let mut equipment = EntityEquipment::new();

        assert!(take_equipment_items(&mut equipment).is_empty());
    }

    #[test]
    fn selects_equipped_slots_from_interaction_height() {
        let mut equipment = EntityEquipment::new();
        equipment.put(&EquipmentSlot::CHEST, ItemStack::new(1, &Item::STONE));
        equipment.put(&EquipmentSlot::FEET, ItemStack::new(1, &Item::DIRT));

        assert_eq!(
            get_clicked_slot(1.0, false, &equipment).get_slot_index(),
            EquipmentSlot::CHEST.get_slot_index()
        );
        assert_eq!(
            get_clicked_slot(0.2, false, &equipment).get_slot_index(),
            EquipmentSlot::FEET.get_slot_index()
        );
        assert_eq!(
            get_clicked_slot(0.5, true, &equipment).get_slot_index(),
            EquipmentSlot::CHEST.get_slot_index()
        );
    }

    #[test]
    fn falls_back_to_off_hand_when_it_is_the_only_held_item() {
        let mut equipment = EntityEquipment::new();
        equipment.put(&EquipmentSlot::OFF_HAND, ItemStack::new(1, &Item::STONE));

        assert_eq!(
            get_clicked_slot(1.3, false, &equipment).get_slot_index(),
            EquipmentSlot::OFF_HAND.get_slot_index()
        );
    }

    #[test]
    fn equipment_exchange_preserves_items_and_stack_counts() {
        let mut equipment = EntityEquipment::new();
        let mut hand = ItemStack::new(2, &Item::STONE);
        let placed = exchange_equipment(&mut equipment, &EquipmentSlot::HEAD, &mut hand, false);
        assert!(placed.is_some());
        let placed = placed.unwrap_or_else(|| ItemStack::EMPTY.clone());

        assert_eq!(placed.item_count, 1);
        assert_eq!(hand.item_count, 1);

        equipment.put(&EquipmentSlot::HEAD, ItemStack::new(1, &Item::DIRT));
        hand = ItemStack::new(1, &Item::STONE);
        let swapped = exchange_equipment(&mut equipment, &EquipmentSlot::HEAD, &mut hand, false);
        assert!(swapped.is_some());
        let swapped = swapped.unwrap_or_else(|| ItemStack::EMPTY.clone());

        assert_eq!(swapped.item.id, Item::STONE.id);
        assert_eq!(hand.item.id, Item::DIRT.id);

        let previous = equipment.get(&EquipmentSlot::HEAD);
        hand = ItemStack::new(2, &Item::STONE);
        assert!(
            exchange_equipment(&mut equipment, &EquipmentSlot::HEAD, &mut hand, false).is_none()
        );
        assert_eq!(
            equipment.get(&EquipmentSlot::HEAD).item.id,
            previous.item.id
        );
        assert_eq!(hand.item_count, 2);
    }

    #[test]
    fn creative_equipment_exchange_does_not_consume_the_held_stack() {
        let mut equipment = EntityEquipment::new();
        let mut hand = ItemStack::new(4, &Item::STONE);

        let placed = exchange_equipment(&mut equipment, &EquipmentSlot::MAIN_HAND, &mut hand, true);
        assert!(placed.is_some());
        let placed = placed.unwrap_or_else(|| ItemStack::EMPTY.clone());

        assert_eq!(placed.item_count, 1);
        assert_eq!(hand.item_count, 4);
    }

    #[test]
    fn disabled_slot_flags_use_equipment_slot_indices() {
        let flags = 1 << (EquipmentSlot::HEAD.get_slot_index() + 16);

        assert!(is_slot_flag_set(flags, &EquipmentSlot::HEAD, 16));
        assert!(!is_slot_flag_set(flags, &EquipmentSlot::CHEST, 16));
    }
}
