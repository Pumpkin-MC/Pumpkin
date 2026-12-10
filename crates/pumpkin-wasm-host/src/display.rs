use super::{AccessorExt, run_blocking};
use crate::pumpkin::plugin::display::{HostItemDisplayEntityWithStore, HostWithStore};

use std::sync::Arc;
use wasmtime::component::{Accessor, HasSelf, Resource};

use pumpkin_util::math::vector3::Vector3;

use crate::state::PluginHostState;
use crate::{
    pumpkin::plugin::{
        display::{
            BillboardMode, BlockDisplayEntity, DisplayEntity, DisplayMoveUpdate,
            DisplayTransformation, Host, HostBlockDisplayEntity, HostDisplayEntity,
            HostInteractionEntity, HostItemDisplayEntity, HostTextDisplayEntity, InteractionEntity,
            ItemDisplayEntity, ItemDisplayMode, Quaternionf, TextAlignment, TextDisplayEntity,
            Vector3f,
        },
        item_stack::ItemStack as WitHostItemStack,
        text::TextComponent,
        uuid::Uuid,
        world::{Entity, World},
    },
    uuid::UuidExt,
};
use pumpkin_core::entity::decoration::display::{
    BlockDisplayEntity as InternalBlockDisplayEntity, DisplayEntity as InternalDisplayEntity,
    ItemDisplayEntity as InternalItemDisplayEntity, TextDisplayEntity as InternalTextDisplayEntity,
};

impl Host for PluginHostState {}

impl HostWithStore<PluginHostState> for HasSelf<PluginHostState> {
    async fn batch_update_displays(
        accessor: &Accessor<PluginHostState, Self>,
        world_ref: Resource<World>,
        updates: Vec<DisplayMoveUpdate>,
    ) -> wasmtime::Result<u32> {
        crate::common::check_batch_len(updates.len())?;
        let world = accessor
            .with(|mut host| Ok::<_, wasmtime::Error>(host.get().get(&world_ref)?.clone()))?;
        run_blocking(accessor, move || {
            let mut updated = 0u32;
            for update in updates {
                let Some(entity) = world.get_entity_by_id(update.entity_id) else {
                    continue;
                };
                let Some(display) = get_display_entity(entity.as_ref()) else {
                    continue;
                };

                if let Some((x, y, z)) = update.position {
                    entity.teleport(
                        Vector3::new(x, y, z),
                        update.yaw,
                        update.pitch,
                        world.clone(),
                    );
                } else if update.yaw.is_some() || update.pitch.is_some() {
                    let base = entity.get_entity();
                    let yaw = update.yaw.unwrap_or_else(|| base.yaw.load());
                    let pitch = update.pitch.unwrap_or_else(|| base.pitch.load());
                    base.set_rotation(yaw, pitch);
                }

                if let Some(t) = update.transformation {
                    display.set_translation(Vector3::new(
                        t.translation.x,
                        t.translation.y,
                        t.translation.z,
                    ));
                    display.set_scale(Vector3::new(t.scale.x, t.scale.y, t.scale.z));
                    display.set_left_rotation([
                        t.left_rotation.x,
                        t.left_rotation.y,
                        t.left_rotation.z,
                        t.left_rotation.w,
                    ]);
                    display.set_right_rotation([
                        t.right_rotation.x,
                        t.right_rotation.y,
                        t.right_rotation.z,
                        t.right_rotation.w,
                    ]);
                }

                if let Some(duration) = update.interpolation_duration {
                    display.set_interpolation_duration(duration);
                }
                if let Some(start) = update.interpolation_start {
                    display.set_interpolation_start_delta_ticks(start);
                }
                if let Some(teleport_duration) = update.teleport_duration {
                    display.set_teleport_duration(teleport_duration);
                }

                updated = updated.saturating_add(1);
            }
            updated
        })
        .await
    }
}

const fn map_billboard_mode(mode: u8) -> BillboardMode {
    match mode {
        1 => BillboardMode::Vertical,
        2 => BillboardMode::Horizontal,
        3 => BillboardMode::Center,
        _ => BillboardMode::Fixed,
    }
}

const fn map_billboard_mode_rev(mode: BillboardMode) -> u8 {
    match mode {
        BillboardMode::Fixed => 0,
        BillboardMode::Vertical => 1,
        BillboardMode::Horizontal => 2,
        BillboardMode::Center => 3,
    }
}

const fn map_item_display_mode(mode: u8) -> ItemDisplayMode {
    match mode {
        1 => ItemDisplayMode::ThirdpersonLefthand,
        2 => ItemDisplayMode::ThirdpersonRighthand,
        3 => ItemDisplayMode::FirstpersonLefthand,
        4 => ItemDisplayMode::FirstpersonRighthand,
        5 => ItemDisplayMode::Head,
        6 => ItemDisplayMode::Gui,
        7 => ItemDisplayMode::Ground,
        8 => ItemDisplayMode::Fixed,
        _ => ItemDisplayMode::None,
    }
}

const fn map_item_display_mode_rev(mode: ItemDisplayMode) -> u8 {
    match mode {
        ItemDisplayMode::None => 0,
        ItemDisplayMode::ThirdpersonLefthand => 1,
        ItemDisplayMode::ThirdpersonRighthand => 2,
        ItemDisplayMode::FirstpersonLefthand => 3,
        ItemDisplayMode::FirstpersonRighthand => 4,
        ItemDisplayMode::Head => 5,
        ItemDisplayMode::Gui => 6,
        ItemDisplayMode::Ground => 7,
        ItemDisplayMode::Fixed => 8,
    }
}

const fn map_text_alignment(align: u8) -> TextAlignment {
    match align {
        1 => TextAlignment::Left,
        2 => TextAlignment::Right,
        _ => TextAlignment::Center,
    }
}

const fn map_text_alignment_rev(align: TextAlignment) -> u8 {
    match align {
        TextAlignment::Center => 0,
        TextAlignment::Left => 1,
        TextAlignment::Right => 2,
    }
}

fn get_display_entity<'a>(
    base: &'a (dyn pumpkin_core::entity::EntityBase + 'static),
) -> Option<&'a InternalDisplayEntity> {
    if let Some(b) = base.cast_any().downcast_ref::<InternalBlockDisplayEntity>() {
        return Some(&b.display);
    }
    if let Some(i) = base.cast_any().downcast_ref::<InternalItemDisplayEntity>() {
        return Some(&i.display);
    }
    if let Some(t) = base.cast_any().downcast_ref::<InternalTextDisplayEntity>() {
        return Some(&t.display);
    }
    None
}

impl HostDisplayEntity for PluginHostState {
    fn from_entity(
        &mut self,
        entity: /* borrow */ Resource<Entity>,
    ) -> wasmtime::Result<Option<Resource<DisplayEntity>>> {
        let entity = self.get(&entity)?.clone();
        if get_display_entity(entity.as_ref()).is_some() {
            Ok(Some(self.add(entity.clone())?))
        } else {
            Ok(None)
        }
    }

    fn get_entity(
        &mut self,
        display: Resource<DisplayEntity>,
    ) -> wasmtime::Result<Resource<Entity>> {
        let display_res = self.get(&display)?;
        self.add(display_res.clone())
    }

    fn get_transformation(
        &mut self,
        display: Resource<DisplayEntity>,
    ) -> wasmtime::Result<DisplayTransformation> {
        let display_res = self.get(&display)?;
        get_display_entity(display_res.as_ref()).map_or_else(
            || {
                Ok(DisplayTransformation {
                    translation: Vector3f {
                        x: 0.0,
                        y: 0.0,
                        z: 0.0,
                    },
                    scale: Vector3f {
                        x: 1.0,
                        y: 1.0,
                        z: 1.0,
                    },
                    left_rotation: Quaternionf {
                        x: 0.0,
                        y: 0.0,
                        z: 0.0,
                        w: 1.0,
                    },
                    right_rotation: Quaternionf {
                        x: 0.0,
                        y: 0.0,
                        z: 0.0,
                        w: 1.0,
                    },
                })
            },
            |d| {
                let translation = d.get_translation();
                let scale = d.get_scale();
                let left_rot = d.get_left_rotation();
                let right_rot = d.get_right_rotation();

                Ok(DisplayTransformation {
                    translation: Vector3f {
                        x: translation.x,
                        y: translation.y,
                        z: translation.z,
                    },
                    scale: Vector3f {
                        x: scale.x,
                        y: scale.y,
                        z: scale.z,
                    },
                    left_rotation: Quaternionf {
                        x: left_rot[0],
                        y: left_rot[1],
                        z: left_rot[2],
                        w: left_rot[3],
                    },
                    right_rotation: Quaternionf {
                        x: right_rot[0],
                        y: right_rot[1],
                        z: right_rot[2],
                        w: right_rot[3],
                    },
                })
            },
        )
    }

    fn set_transformation(
        &mut self,
        display: Resource<DisplayEntity>,
        transformation: DisplayTransformation,
    ) -> wasmtime::Result<()> {
        let display_res = self.get(&display)?;
        if let Some(d) = get_display_entity(display_res.as_ref()) {
            d.set_translation(Vector3::new(
                transformation.translation.x,
                transformation.translation.y,
                transformation.translation.z,
            ));
            d.set_scale(Vector3::new(
                transformation.scale.x,
                transformation.scale.y,
                transformation.scale.z,
            ));
            d.set_left_rotation([
                transformation.left_rotation.x,
                transformation.left_rotation.y,
                transformation.left_rotation.z,
                transformation.left_rotation.w,
            ]);
            d.set_right_rotation([
                transformation.right_rotation.x,
                transformation.right_rotation.y,
                transformation.right_rotation.z,
                transformation.right_rotation.w,
            ]);
        }
        Ok(())
    }

    fn get_interpolation_duration(
        &mut self,
        display: Resource<DisplayEntity>,
    ) -> wasmtime::Result<i32> {
        let display_res = self.get(&display)?;
        Ok(get_display_entity(display_res.as_ref()).map_or(
            0,
            pumpkin_core::entity::decoration::display::DisplayEntity::get_interpolation_duration,
        ))
    }

    fn set_interpolation_duration(
        &mut self,
        display: Resource<DisplayEntity>,
        duration: i32,
    ) -> wasmtime::Result<()> {
        let display_res = self.get(&display)?;
        if let Some(d) = get_display_entity(display_res.as_ref()) {
            d.set_interpolation_duration(duration);
        }
        Ok(())
    }

    fn get_interpolation_start(
        &mut self,
        display: Resource<DisplayEntity>,
    ) -> wasmtime::Result<i32> {
        let display_res = self.get(&display)?;
        Ok(get_display_entity(display_res.as_ref()).map_or(
            0,
            pumpkin_core::entity::decoration::display::DisplayEntity::get_interpolation_start_delta_ticks,
        ))
    }

    fn set_interpolation_start(
        &mut self,
        display: Resource<DisplayEntity>,
        delta_ticks: i32,
    ) -> wasmtime::Result<()> {
        let display_res = self.get(&display)?;
        if let Some(d) = get_display_entity(display_res.as_ref()) {
            d.set_interpolation_start_delta_ticks(delta_ticks);
        }
        Ok(())
    }

    fn get_teleport_duration(&mut self, display: Resource<DisplayEntity>) -> wasmtime::Result<i32> {
        let display_res = self.get(&display)?;
        Ok(get_display_entity(display_res.as_ref()).map_or(
            0,
            pumpkin_core::entity::decoration::display::DisplayEntity::get_teleport_duration,
        ))
    }

    fn set_teleport_duration(
        &mut self,
        display: Resource<DisplayEntity>,
        duration: i32,
    ) -> wasmtime::Result<()> {
        let display_res = self.get(&display)?;
        if let Some(d) = get_display_entity(display_res.as_ref()) {
            d.set_teleport_duration(duration);
        }
        Ok(())
    }

    fn get_billboard(
        &mut self,
        display: Resource<DisplayEntity>,
    ) -> wasmtime::Result<BillboardMode> {
        let display_res = self.get(&display)?;
        Ok(
            get_display_entity(display_res.as_ref()).map_or(BillboardMode::Fixed, |d| {
                map_billboard_mode(d.get_billboard())
            }),
        )
    }

    fn set_billboard(
        &mut self,
        display: Resource<DisplayEntity>,
        mode: BillboardMode,
    ) -> wasmtime::Result<()> {
        let display_res = self.get(&display)?;
        if let Some(d) = get_display_entity(display_res.as_ref()) {
            d.set_billboard(map_billboard_mode_rev(mode));
        }
        Ok(())
    }

    fn get_view_range(&mut self, display: Resource<DisplayEntity>) -> wasmtime::Result<f32> {
        let display_res = self.get(&display)?;
        get_display_entity(display_res.as_ref()).map_or_else(|| Ok(1.0), |d| Ok(d.get_view_range()))
    }

    fn set_view_range(
        &mut self,
        display: Resource<DisplayEntity>,
        range: f32,
    ) -> wasmtime::Result<()> {
        let display_res = self.get(&display)?;
        if let Some(d) = get_display_entity(display_res.as_ref()) {
            d.set_view_range(range);
        }
        Ok(())
    }

    fn get_shadow_radius(&mut self, display: Resource<DisplayEntity>) -> wasmtime::Result<f32> {
        let display_res = self.get(&display)?;
        get_display_entity(display_res.as_ref())
            .map_or_else(|| Ok(0.0), |d| Ok(d.get_shadow_radius()))
    }

    fn set_shadow_radius(
        &mut self,
        display: Resource<DisplayEntity>,
        radius: f32,
    ) -> wasmtime::Result<()> {
        let display_res = self.get(&display)?;
        if let Some(d) = get_display_entity(display_res.as_ref()) {
            d.set_shadow_radius(radius);
        }
        Ok(())
    }

    fn get_shadow_strength(&mut self, display: Resource<DisplayEntity>) -> wasmtime::Result<f32> {
        let display_res = self.get(&display)?;
        get_display_entity(display_res.as_ref())
            .map_or_else(|| Ok(1.0), |d| Ok(d.get_shadow_strength()))
    }

    fn set_shadow_strength(
        &mut self,
        display: Resource<DisplayEntity>,
        strength: f32,
    ) -> wasmtime::Result<()> {
        let display_res = self.get(&display)?;
        if let Some(d) = get_display_entity(display_res.as_ref()) {
            d.set_shadow_strength(strength);
        }
        Ok(())
    }

    fn get_display_width(&mut self, display: Resource<DisplayEntity>) -> wasmtime::Result<f32> {
        let display_res = self.get(&display)?;
        get_display_entity(display_res.as_ref())
            .map_or_else(|| Ok(0.0), |d| Ok(d.get_display_width()))
    }

    fn set_display_width(
        &mut self,
        display: Resource<DisplayEntity>,
        width: f32,
    ) -> wasmtime::Result<()> {
        let display_res = self.get(&display)?;
        if let Some(d) = get_display_entity(display_res.as_ref()) {
            d.set_display_width(width);
        }
        Ok(())
    }

    fn get_display_height(&mut self, display: Resource<DisplayEntity>) -> wasmtime::Result<f32> {
        let display_res = self.get(&display)?;
        get_display_entity(display_res.as_ref())
            .map_or_else(|| Ok(0.0), |d| Ok(d.get_display_height()))
    }

    fn set_display_height(
        &mut self,
        display: Resource<DisplayEntity>,
        height: f32,
    ) -> wasmtime::Result<()> {
        let display_res = self.get(&display)?;
        if let Some(d) = get_display_entity(display_res.as_ref()) {
            d.set_display_height(height);
        }
        Ok(())
    }

    fn get_glow_color_override(
        &mut self,
        display: Resource<DisplayEntity>,
    ) -> wasmtime::Result<i32> {
        let display_res = self.get(&display)?;
        Ok(get_display_entity(display_res.as_ref()).map_or(
            -1,
            pumpkin_core::entity::decoration::display::DisplayEntity::get_glow_color_override,
        ))
    }

    fn set_glow_color_override(
        &mut self,
        display: Resource<DisplayEntity>,
        color: i32,
    ) -> wasmtime::Result<()> {
        let display_res = self.get(&display)?;
        if let Some(d) = get_display_entity(display_res.as_ref()) {
            d.set_glow_color_override(color);
        }
        Ok(())
    }

    fn get_brightness(&mut self, display: Resource<DisplayEntity>) -> wasmtime::Result<i32> {
        let display_res = self.get(&display)?;
        Ok(get_display_entity(display_res.as_ref()).map_or(
            -1,
            pumpkin_core::entity::decoration::display::DisplayEntity::get_brightness,
        ))
    }

    fn set_brightness(
        &mut self,
        display: Resource<DisplayEntity>,
        brightness: i32,
    ) -> wasmtime::Result<()> {
        let display_res = self.get(&display)?;
        if let Some(d) = get_display_entity(display_res.as_ref()) {
            d.set_brightness(brightness);
        }
        Ok(())
    }

    fn drop(&mut self, rep: Resource<DisplayEntity>) -> wasmtime::Result<()> {
        self.drop(rep)
    }
}

impl HostBlockDisplayEntity for PluginHostState {
    fn from_entity(
        &mut self,
        entity: /* borrow */ Resource<Entity>,
    ) -> wasmtime::Result<Option<Resource<BlockDisplayEntity>>> {
        if let Ok(entity) = Arc::downcast(self.get(&entity)?.clone()) {
            Ok(Some(self.add(entity)?))
        } else {
            Ok(None)
        }
    }

    fn get_display(
        &mut self,
        block_display: Resource<BlockDisplayEntity>,
    ) -> wasmtime::Result<Resource<DisplayEntity>> {
        self.add(self.get(&block_display)?.clone() as _)
    }

    fn get_entity(
        &mut self,
        block_display: Resource<BlockDisplayEntity>,
    ) -> wasmtime::Result<Resource<Entity>> {
        self.add(self.get(&block_display)?.clone() as _)
    }

    fn get_block_state_id(
        &mut self,
        block_display: Resource<BlockDisplayEntity>,
    ) -> wasmtime::Result<u16> {
        Ok(self.get(&block_display)?.get_block_state() as u16)
    }

    fn set_block_state_id(
        &mut self,
        block_display: Resource<BlockDisplayEntity>,
        state_id: u16,
    ) -> wasmtime::Result<()> {
        self.get(&block_display)?.set_block_state(state_id as i32);
        Ok(())
    }

    fn drop(&mut self, rep: Resource<BlockDisplayEntity>) -> wasmtime::Result<()> {
        self.drop(rep)
    }
}

impl HostItemDisplayEntity for PluginHostState {
    fn from_entity(
        &mut self,
        entity: /* borrow */ Resource<Entity>,
    ) -> wasmtime::Result<Option<Resource<ItemDisplayEntity>>> {
        if let Ok(entity) = Arc::downcast(self.get(&entity)?.clone()) {
            Ok(Some(self.add(entity)?))
        } else {
            Ok(None)
        }
    }

    fn get_display(
        &mut self,
        item_display: Resource<ItemDisplayEntity>,
    ) -> wasmtime::Result<Resource<DisplayEntity>> {
        self.add(self.get(&item_display)?.clone() as _)
    }

    fn get_entity(
        &mut self,
        item_display: Resource<ItemDisplayEntity>,
    ) -> wasmtime::Result<Resource<Entity>> {
        self.add(self.get(&item_display)?.clone() as _)
    }

    fn get_item(
        &mut self,
        item_display: Resource<ItemDisplayEntity>,
    ) -> wasmtime::Result<Option<Resource<WitHostItemStack>>> {
        let item = self.get(&item_display)?.get_item();
        if *item.item == pumpkin_data::item::Item::AIR || item.item_count == 0 {
            Ok(None)
        } else {
            let res = self.add(Arc::new(tokio::sync::Mutex::new(item)))?;
            Ok(Some(res))
        }
    }

    fn get_item_display_mode(
        &mut self,
        item_display: Resource<ItemDisplayEntity>,
    ) -> wasmtime::Result<ItemDisplayMode> {
        Ok(map_item_display_mode(
            self.get(&item_display)?.get_item_display_mode(),
        ))
    }

    fn set_item_display_mode(
        &mut self,
        item_display: Resource<ItemDisplayEntity>,
        mode: ItemDisplayMode,
    ) -> wasmtime::Result<()> {
        self.get(&item_display)?
            .set_item_display_mode(map_item_display_mode_rev(mode));

        Ok(())
    }

    fn drop(&mut self, rep: Resource<ItemDisplayEntity>) -> wasmtime::Result<()> {
        self.drop(rep)
    }
}

impl HostItemDisplayEntityWithStore<PluginHostState> for HasSelf<PluginHostState> {
    async fn set_item(
        accessor: &Accessor<PluginHostState, Self>,
        item_display: Resource<ItemDisplayEntity>,
        item: Option<Resource<WitHostItemStack>>,
    ) -> wasmtime::Result<()> {
        let stack = if let Some(item_res_val) = item {
            accessor.take_res(item_res_val)?.lock().await.clone()
        } else {
            pumpkin_data::item_stack::ItemStack::new(0, &pumpkin_data::item::Item::AIR)
        };

        accessor.get_res(&item_display)?.set_item(stack);
        Ok(())
    }
}

impl HostTextDisplayEntity for PluginHostState {
    fn from_entity(
        &mut self,
        entity: /* borrow */ Resource<Entity>,
    ) -> wasmtime::Result<Option<Resource<TextDisplayEntity>>> {
        if let Ok(entity) = Arc::downcast(self.get(&entity)?.clone()) {
            Ok(Some(self.add(entity)?))
        } else {
            Ok(None)
        }
    }

    fn get_display(
        &mut self,
        text_display: Resource<TextDisplayEntity>,
    ) -> wasmtime::Result<Resource<DisplayEntity>> {
        self.add(self.get(&text_display)?.clone() as _)
    }

    fn get_entity(
        &mut self,
        text_display: Resource<TextDisplayEntity>,
    ) -> wasmtime::Result<Resource<Entity>> {
        self.add(self.get(&text_display)?.clone() as _)
    }

    fn get_text(
        &mut self,
        text_display: Resource<TextDisplayEntity>,
    ) -> wasmtime::Result<Resource<TextComponent>> {
        self.add(self.get(&text_display)?.get_text())
    }

    fn set_text(
        &mut self,
        text_display: Resource<TextDisplayEntity>,
        text: Resource<TextComponent>,
    ) -> wasmtime::Result<()> {
        let text_val = self.take(text)?;
        self.get(&text_display)?.set_text(text_val);
        Ok(())
    }

    fn get_line_width(
        &mut self,
        text_display: Resource<TextDisplayEntity>,
    ) -> wasmtime::Result<i32> {
        Ok(self.get(&text_display)?.get_line_width())
    }

    fn set_line_width(
        &mut self,
        text_display: Resource<TextDisplayEntity>,
        width: i32,
    ) -> wasmtime::Result<()> {
        self.get(&text_display)?.set_line_width(width);
        Ok(())
    }

    fn get_background(
        &mut self,
        text_display: Resource<TextDisplayEntity>,
    ) -> wasmtime::Result<i32> {
        Ok(self.get(&text_display)?.get_background_color())
    }

    fn set_background(
        &mut self,
        text_display: Resource<TextDisplayEntity>,
        color: i32,
    ) -> wasmtime::Result<()> {
        self.get(&text_display)?.set_background_color(color);
        Ok(())
    }

    fn get_text_opacity(
        &mut self,
        text_display: Resource<TextDisplayEntity>,
    ) -> wasmtime::Result<i8> {
        Ok(self.get(&text_display)?.get_text_opacity())
    }

    fn set_text_opacity(
        &mut self,
        text_display: Resource<TextDisplayEntity>,
        opacity: i8,
    ) -> wasmtime::Result<()> {
        self.get(&text_display)?.set_text_opacity(opacity);
        Ok(())
    }

    fn get_shadow(&mut self, text_display: Resource<TextDisplayEntity>) -> wasmtime::Result<bool> {
        Ok(self.get(&text_display)?.get_shadow())
    }

    fn set_shadow(
        &mut self,
        text_display: Resource<TextDisplayEntity>,
        shadow: bool,
    ) -> wasmtime::Result<()> {
        self.get(&text_display)?.set_shadow(shadow);
        Ok(())
    }

    fn get_see_through(
        &mut self,
        text_display: Resource<TextDisplayEntity>,
    ) -> wasmtime::Result<bool> {
        Ok(self.get(&text_display)?.get_see_through())
    }

    fn set_see_through(
        &mut self,
        text_display: Resource<TextDisplayEntity>,
        see_through: bool,
    ) -> wasmtime::Result<()> {
        self.get(&text_display)?.set_see_through(see_through);
        Ok(())
    }

    fn get_default_background(
        &mut self,
        text_display: Resource<TextDisplayEntity>,
    ) -> wasmtime::Result<bool> {
        Ok(self.get(&text_display)?.get_use_default_background())
    }

    fn set_default_background(
        &mut self,
        text_display: Resource<TextDisplayEntity>,
        default_background: bool,
    ) -> wasmtime::Result<()> {
        self.get(&text_display)?
            .set_use_default_background(default_background);
        Ok(())
    }

    fn get_alignment(
        &mut self,
        text_display: Resource<TextDisplayEntity>,
    ) -> wasmtime::Result<TextAlignment> {
        Ok(map_text_alignment(self.get(&text_display)?.get_alignment()))
    }

    fn set_alignment(
        &mut self,
        text_display: Resource<TextDisplayEntity>,
        alignment: TextAlignment,
    ) -> wasmtime::Result<()> {
        self.get(&text_display)?
            .set_alignment(map_text_alignment_rev(alignment));
        Ok(())
    }

    fn drop(&mut self, rep: Resource<TextDisplayEntity>) -> wasmtime::Result<()> {
        self.drop(rep)
    }
}

impl HostInteractionEntity for PluginHostState {
    fn from_entity(
        &mut self,
        entity: /* borrow */ Resource<Entity>,
    ) -> wasmtime::Result<Option<Resource<InteractionEntity>>> {
        if let Ok(entity) = Arc::downcast(self.get(&entity)?.clone()) {
            Ok(Some(self.add(entity)?))
        } else {
            Ok(None)
        }
    }

    fn get_entity(
        &mut self,
        interaction: Resource<InteractionEntity>,
    ) -> wasmtime::Result<Resource<Entity>> {
        self.add(self.get(&interaction)?.clone() as _)
    }

    fn get_width(&mut self, interaction: Resource<InteractionEntity>) -> wasmtime::Result<f32> {
        Ok(self.get(&interaction)?.get_width())
    }

    fn set_width(
        &mut self,
        interaction: Resource<InteractionEntity>,
        width: f32,
    ) -> wasmtime::Result<()> {
        self.get(&interaction)?.set_width(width);
        Ok(())
    }

    fn get_height(&mut self, interaction: Resource<InteractionEntity>) -> wasmtime::Result<f32> {
        Ok(self.get(&interaction)?.get_height())
    }

    fn set_height(
        &mut self,
        interaction: Resource<InteractionEntity>,
        height: f32,
    ) -> wasmtime::Result<()> {
        self.get(&interaction)?.set_height(height);
        Ok(())
    }

    fn get_response(&mut self, interaction: Resource<InteractionEntity>) -> wasmtime::Result<bool> {
        Ok(self.get(&interaction)?.get_response())
    }

    fn set_response(
        &mut self,
        interaction: Resource<InteractionEntity>,
        response: bool,
    ) -> wasmtime::Result<()> {
        self.get(&interaction)?.set_response(response);
        Ok(())
    }

    fn get_last_attacker(
        &mut self,
        interaction: Resource<InteractionEntity>,
    ) -> wasmtime::Result<Option<Uuid>> {
        let action = self.get(&interaction)?.get_last_attacker();
        Ok(action.map(|a| Uuid::to_wit(&a.player)))
    }

    fn get_last_interaction(
        &mut self,
        interaction: Resource<InteractionEntity>,
    ) -> wasmtime::Result<Option<Uuid>> {
        let action = self.get(&interaction)?.get_target();
        Ok(action.map(|a| Uuid::to_wit(&a.player)))
    }

    fn drop(&mut self, rep: Resource<InteractionEntity>) -> wasmtime::Result<()> {
        self.drop(rep)
    }
}
