use crate::uuid::Uuid;
use pumpkin_core::entity::{EntityBase, decoration::display, interaction};
use pumpkin_macros::api;
use pumpkin_util::math::vector3::Vector3;
use std::sync::Arc;

pub const API_SINCE: &str = "0.1.0";

#[api(resource = "world")]
pub type Entity = Arc<dyn EntityBase>;
#[api(resource = "text")]
pub type TextComponent = pumpkin_util::text::TextComponent;
#[api(resource = "item-stack")]
pub type ItemStack = crate::item_stack::SharedStack;

/// Billboard rendering constraints for display entities.
#[api]
#[derive(Clone, Copy)]
pub enum BillboardMode {
    Fixed,
    Vertical,
    Horizontal,
    Center,
}

/// Item display transformation modes for item display entities.
#[api]
#[derive(Clone, Copy)]
pub enum ItemDisplayMode {
    None,
    ThirdpersonLefthand,
    ThirdpersonRighthand,
    FirstpersonLefthand,
    FirstpersonRighthand,
    Head,
    Gui,
    Ground,
    Fixed,
}

/// Text alignment options for text display entities.
#[api]
#[derive(Clone, Copy)]
pub enum TextAlignment {
    Center,
    Left,
    Right,
}

/// 3D single-precision vector.
#[api]
#[derive(Clone, Copy)]
pub struct Vector3f {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

/// Single-precision quaternion representing a 3D rotation.
#[api]
#[derive(Clone, Copy)]
pub struct Quaternionf {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub w: f32,
}

/// Transformation (translation, scale, left and right rotations) for display entities.
#[api]
#[derive(Clone, Copy)]
pub struct DisplayTransformation {
    pub translation: Vector3f,
    pub scale: Vector3f,
    pub left_rotation: Quaternionf,
    pub right_rotation: Quaternionf,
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

// Only these concrete entities have display data. Resolve the type once per handle.
enum Kind {
    Block(Arc<display::BlockDisplayEntity>),
    Item(Arc<display::ItemDisplayEntity>),
    Text(Arc<display::TextDisplayEntity>),
}

pub struct DisplayEntity(Kind);

#[api(resource = "display-entity")]
impl DisplayEntity {
    /// Borrows an entity and returns a new handle only for block, item or text displays.
    #[must_use]
    pub fn from_entity(entity: &Entity) -> Option<Self> {
        let kind = if let Some(block) = BlockDisplayEntity::from_entity(entity) {
            Kind::Block(block.0)
        } else if let Some(item) = ItemDisplayEntity::from_entity(entity) {
            Kind::Item(item.0)
        } else {
            Kind::Text(TextDisplayEntity::from_entity(entity)?.0)
        };
        Some(Self(kind))
    }

    /// Returns a new handle to the same underlying entity.
    #[must_use]
    pub fn get_entity(&self) -> Entity {
        match &self.0 {
            Kind::Block(b) => b.clone(),
            Kind::Item(i) => i.clone(),
            Kind::Text(t) => t.clone(),
        }
    }

    fn display(&self) -> &display::DisplayEntity {
        match &self.0 {
            Kind::Block(b) => &b.display,
            Kind::Item(i) => &i.display,
            Kind::Text(t) => &t.display,
        }
    }

    /// Reads the translation, scale and rotations in local display space.
    #[must_use]
    pub fn get_transformation(&self) -> DisplayTransformation {
        let d = self.display();
        let translation = d.get_translation();
        let scale = d.get_scale();
        let rotation = |[x, y, z, w]: [f32; 4]| Quaternionf { x, y, z, w };
        DisplayTransformation {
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
            left_rotation: rotation(d.get_left_rotation()),
            right_rotation: rotation(d.get_right_rotation()),
        }
    }

    /// Replaces the transformation without changing the entity position.
    pub fn set_transformation(&self, transformation: DisplayTransformation) {
        let d = self.display();
        let vector = |v: Vector3f| Vector3::new(v.x, v.y, v.z);
        let rotation = |q: Quaternionf| [q.x, q.y, q.z, q.w];
        d.set_translation(vector(transformation.translation));
        d.set_scale(vector(transformation.scale));
        d.set_left_rotation(rotation(transformation.left_rotation));
        d.set_right_rotation(rotation(transformation.right_rotation));
    }

    /// Returns the transformation interpolation duration in ticks.
    #[must_use]
    pub fn get_interpolation_duration(&self) -> i32 {
        self.display().get_interpolation_duration()
    }

    /// Sets the transformation interpolation duration in ticks.
    pub fn set_interpolation_duration(&self, duration: i32) {
        self.display().set_interpolation_duration(duration);
    }

    /// Returns the delay in ticks before interpolation starts.
    #[must_use]
    pub fn get_interpolation_start(&self) -> i32 {
        self.display().get_interpolation_start_delta_ticks()
    }

    /// Sets the delay in ticks before interpolation starts. Sending the same delay restarts interpolation.
    pub fn set_interpolation_start(&self, delta_ticks: i32) {
        self.display()
            .set_interpolation_start_delta_ticks(delta_ticks);
    }

    /// Returns the position interpolation duration in ticks.
    #[must_use]
    pub fn get_teleport_duration(&self) -> i32 {
        self.display().get_teleport_duration()
    }

    /// Sets the position interpolation duration in ticks.
    pub fn set_teleport_duration(&self, duration: i32) {
        self.display().set_teleport_duration(duration);
    }

    /// Returns the rotation constraint relative to the viewer.
    #[must_use]
    pub fn get_billboard(&self) -> BillboardMode {
        map_billboard_mode(self.display().get_billboard())
    }

    /// Sets the rotation constraint relative to the viewer.
    pub fn set_billboard(&self, mode: BillboardMode) {
        self.display().set_billboard(map_billboard_mode_rev(mode));
    }

    /// Returns the view distance multiplier.
    #[must_use]
    pub fn get_view_range(&self) -> f32 {
        self.display().get_view_range()
    }

    /// Sets the view distance multiplier.
    pub fn set_view_range(&self, range: f32) {
        self.display().set_view_range(range);
    }

    /// Returns the shadow radius in blocks.
    #[must_use]
    pub fn get_shadow_radius(&self) -> f32 {
        self.display().get_shadow_radius()
    }

    /// Sets the shadow radius in blocks.
    pub fn set_shadow_radius(&self, radius: f32) {
        self.display().set_shadow_radius(radius);
    }

    /// Returns the shadow intensity.
    #[must_use]
    pub fn get_shadow_strength(&self) -> f32 {
        self.display().get_shadow_strength()
    }

    /// Sets the shadow intensity.
    pub fn set_shadow_strength(&self, strength: f32) {
        self.display().set_shadow_strength(strength);
    }

    /// Returns the culling box width in blocks.
    #[must_use]
    pub fn get_display_width(&self) -> f32 {
        self.display().get_display_width()
    }

    /// Sets the culling box width in blocks.
    pub fn set_display_width(&self, width: f32) {
        self.display().set_display_width(width);
    }

    /// Returns the culling box height in blocks.
    #[must_use]
    pub fn get_display_height(&self) -> f32 {
        self.display().get_display_height()
    }

    /// Sets the culling box height in blocks.
    pub fn set_display_height(&self, height: f32) {
        self.display().set_display_height(height);
    }

    /// Returns the glow color override (-1 uses the team color).
    #[must_use]
    pub fn get_glow_color_override(&self) -> i32 {
        self.display().get_glow_color_override()
    }

    /// Sets the glow color override (-1 uses the team color).
    pub fn set_glow_color_override(&self, color: i32) {
        self.display().set_glow_color_override(color);
    }

    /// Returns the packed brightness override (-1 uses world lighting).
    #[must_use]
    pub fn get_brightness(&self) -> i32 {
        self.display().get_brightness()
    }

    /// Sets the packed brightness override (-1 uses world lighting).
    pub fn set_brightness(&self, brightness: i32) {
        self.display().set_brightness(brightness);
    }
}

pub struct BlockDisplayEntity(Arc<display::BlockDisplayEntity>);

#[api(resource = "block-display-entity")]
impl BlockDisplayEntity {
    /// Returns a typed handle if the borrowed entity is a block display entity.
    #[must_use]
    pub fn from_entity(entity: &Entity) -> Option<Self> {
        Arc::downcast(entity.clone()).ok().map(Self)
    }

    /// Shares the display's transformation and rendering settings.
    #[must_use]
    pub fn get_display(&self) -> DisplayEntity {
        DisplayEntity(Kind::Block(self.0.clone()))
    }

    /// Returns a new handle to the same underlying entity.
    #[must_use]
    pub fn get_entity(&self) -> Entity {
        self.0.clone()
    }

    /// Returns the displayed block state ID.
    #[must_use]
    pub fn get_block_state_id(&self) -> u16 {
        self.0.get_block_state() as u16
    }

    /// Sets the displayed block state ID.
    pub fn set_block_state_id(&self, state_id: u16) {
        self.0.set_block_state(i32::from(state_id));
    }
}

#[repr(transparent)]
#[derive(ref_cast::RefCast)]
pub struct ItemDisplayEntity(pub Arc<display::ItemDisplayEntity>);

impl<'a> From<&'a Arc<display::ItemDisplayEntity>> for &'a ItemDisplayEntity {
    fn from(value: &'a Arc<display::ItemDisplayEntity>) -> Self {
        <ItemDisplayEntity as ref_cast::RefCast>::ref_cast(value)
    }
}

#[api(resource = "item-display-entity", mapped)]
impl ItemDisplayEntity {
    /// Returns a typed handle if the borrowed entity is an item display entity.
    #[must_use]
    pub fn from_entity(entity: &Entity) -> Option<Self> {
        Arc::downcast(entity.clone()).ok().map(Self)
    }

    /// Shares the display's transformation and rendering settings.
    #[must_use]
    pub fn get_display(&self) -> DisplayEntity {
        DisplayEntity(Kind::Item(self.0.clone()))
    }

    /// Returns a new handle to the same underlying entity.
    #[must_use]
    pub fn get_entity(&self) -> Entity {
        self.0.clone()
    }

    /// Copies the displayed stack. An empty display returns none.
    #[must_use]
    pub fn get_item(&self) -> Option<ItemStack> {
        let item = self.0.get_item();
        if *item.item == pumpkin_data::item::Item::AIR || item.item_count == 0 {
            return None;
        }
        Some(Arc::new(tokio::sync::Mutex::new(item)))
    }

    /// Takes ownership of the stack handle. Passing none clears the display.
    pub async fn set_item(&self, item: Option<ItemStack>) {
        let stack = if let Some(stack) = item {
            stack.lock().await.clone()
        } else {
            pumpkin_data::item_stack::ItemStack::new(0, &pumpkin_data::item::Item::AIR)
        };
        self.0.set_item(stack);
    }

    /// Returns the rendering transform for the displayed item.
    #[must_use]
    pub fn get_item_display_mode(&self) -> ItemDisplayMode {
        map_item_display_mode(self.0.get_item_display_mode())
    }

    /// Sets the rendering transform for the displayed item.
    pub fn set_item_display_mode(&self, mode: ItemDisplayMode) {
        self.0
            .set_item_display_mode(map_item_display_mode_rev(mode));
    }
}

pub struct TextDisplayEntity(Arc<display::TextDisplayEntity>);

#[api(resource = "text-display-entity")]
impl TextDisplayEntity {
    /// Returns a typed handle if the borrowed entity is a text display entity.
    #[must_use]
    pub fn from_entity(entity: &Entity) -> Option<Self> {
        Arc::downcast(entity.clone()).ok().map(Self)
    }

    /// Shares the display's transformation and rendering settings.
    #[must_use]
    pub fn get_display(&self) -> DisplayEntity {
        DisplayEntity(Kind::Text(self.0.clone()))
    }

    /// Returns a new handle to the same underlying entity.
    #[must_use]
    pub fn get_entity(&self) -> Entity {
        self.0.clone()
    }

    /// Returns an independent copy of the displayed text.
    #[must_use]
    pub fn get_text(&self) -> TextComponent {
        self.0.get_text()
    }

    /// Replaces the displayed text and consumes the supplied component.
    pub fn set_text(&self, text: TextComponent) {
        self.0.set_text(text);
    }

    /// Returns the line wrapping width in pixels.
    #[must_use]
    pub fn get_line_width(&self) -> i32 {
        self.0.get_line_width()
    }

    /// Sets the line wrapping width in pixels.
    pub fn set_line_width(&self, width: i32) {
        self.0.set_line_width(width);
    }

    /// Returns the packed ARGB background color.
    #[must_use]
    pub fn get_background(&self) -> i32 {
        self.0.get_background_color()
    }

    /// Sets the packed ARGB background color.
    pub fn set_background(&self, color: i32) {
        self.0.set_background_color(color);
    }

    /// Returns the text opacity as a signed byte (-1 is fully opaque).
    #[must_use]
    pub fn get_text_opacity(&self) -> i8 {
        self.0.get_text_opacity()
    }

    /// Sets the text opacity as a signed byte (-1 is fully opaque).
    pub fn set_text_opacity(&self, opacity: i8) {
        self.0.set_text_opacity(opacity);
    }

    /// Returns the text shadow flag.
    #[must_use]
    pub fn get_shadow(&self) -> bool {
        self.0.get_shadow()
    }

    /// Sets the text shadow flag.
    pub fn set_shadow(&self, shadow: bool) {
        self.0.set_shadow(shadow);
    }

    /// Returns the flag that allows viewing text through blocks.
    #[must_use]
    pub fn get_see_through(&self) -> bool {
        self.0.get_see_through()
    }

    /// Sets the flag that allows viewing text through blocks.
    pub fn set_see_through(&self, see_through: bool) {
        self.0.set_see_through(see_through);
    }

    /// Returns the flag that selects the default background.
    #[must_use]
    pub fn get_default_background(&self) -> bool {
        self.0.get_use_default_background()
    }

    /// Sets the flag that selects the default background.
    pub fn set_default_background(&self, default_background: bool) {
        self.0.set_use_default_background(default_background);
    }

    /// Returns the horizontal alignment of the text.
    #[must_use]
    pub fn get_alignment(&self) -> TextAlignment {
        map_text_alignment(self.0.get_alignment())
    }

    /// Sets the horizontal alignment of the text.
    pub fn set_alignment(&self, alignment: TextAlignment) {
        self.0.set_alignment(map_text_alignment_rev(alignment));
    }
}

pub struct InteractionEntity(Arc<interaction::InteractionEntity>);

#[api(resource = "interaction-entity")]
impl InteractionEntity {
    /// Returns a typed handle if the borrowed entity is an interaction entity.
    #[must_use]
    pub fn from_entity(entity: &Entity) -> Option<Self> {
        Arc::downcast(entity.clone()).ok().map(Self)
    }

    /// Returns a new handle to the same underlying entity.
    #[must_use]
    pub fn get_entity(&self) -> Entity {
        self.0.clone()
    }

    /// Returns the interaction box width in blocks.
    #[must_use]
    pub fn get_width(&self) -> f32 {
        self.0.get_width()
    }

    /// Sets the interaction box width in blocks.
    pub fn set_width(&self, width: f32) {
        self.0.set_width(width);
    }

    /// Returns the interaction box height in blocks.
    #[must_use]
    pub fn get_height(&self) -> f32 {
        self.0.get_height()
    }

    /// Sets the interaction box height in blocks.
    pub fn set_height(&self, height: f32) {
        self.0.set_height(height);
    }

    /// Returns the flag that enables interaction feedback.
    #[must_use]
    pub fn get_response(&self) -> bool {
        self.0.get_response()
    }

    /// Sets the flag that enables interaction feedback.
    pub fn set_response(&self, response: bool) {
        self.0.set_response(response);
    }

    /// Returns the UUID of the last player to attack this interaction entity.
    #[must_use]
    pub fn get_last_attacker(&self) -> Option<Uuid> {
        self.0
            .get_last_attacker()
            .map(|action| action.player.into())
    }

    /// Returns the UUID of the last player to use this interaction entity.
    #[must_use]
    pub fn get_last_interaction(&self) -> Option<Uuid> {
        self.0.get_target().map(|action| action.player.into())
    }
}
