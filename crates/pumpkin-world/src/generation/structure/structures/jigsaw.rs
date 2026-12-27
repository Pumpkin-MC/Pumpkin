use super::jigsaw_placement::{
    DimensionPadding, JigsawPlacement, LiquidSettings, MaxDistance, PoolAliasLookup,
};
use crate::generation::structure::structures::{
    StructureGenerator, StructureGeneratorContext, StructurePieceBase, StructurePosition,
};
use crate::generation::structure::template::{
    BlockMirror, BlockPlacer, BlockRotation, PaletteEntry, StructureProcessor, StructureTemplate,
};
use pumpkin_util::HeightMap;
use pumpkin_util::math::block_box::BlockBox;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::random::{RandomDeriverImpl, RandomImpl};
use serde::Deserialize;
use std::sync::{Arc, OnceLock};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum JigsawProjection {
    Rigid,
    TerrainMatching,
}

impl JigsawProjection {
    /// Mirrors `StructureTemplatePool.Projection.getProcessors`.
    const fn processors(self) -> &'static [StructureProcessor] {
        const TERRAIN_MATCHING: &[StructureProcessor] = &[StructureProcessor::Gravity {
            heightmap: HeightMap::WorldSurfaceWg,
            offset: -1,
        }];
        match self {
            Self::Rigid => &[],
            Self::TerrainMatching => TERRAIN_MATCHING,
        }
    }
}

static DYNAMIC_POOLS: std::sync::LazyLock<dashmap::DashMap<String, Arc<TemplatePool>>> =
    std::sync::LazyLock::new(dashmap::DashMap::new);

/// Registers a dynamically-loaded template pool from a runtime datapack.
pub fn register_dynamic_template_pool(id: &str, pool: Arc<TemplatePool>) {
    let key = if id.contains(':') {
        id.to_string()
    } else {
        format!("minecraft:{id}")
    };
    DYNAMIC_POOLS.insert(key, pool);
}

/// Registers a dynamically-loaded template pool from raw JSON string (e.g. from an on-disk datapack).
pub fn register_dynamic_template_pool_json(
    id: &str,
    json: &str,
) -> Result<Arc<TemplatePool>, serde_json::Error> {
    let raw: RawTemplatePool = serde_json::from_str(json)?;
    let elements = raw
        .elements
        .into_iter()
        .filter_map(|weighted| {
            weighted.element.into_element().map(|(kind, projection)| {
                Arc::new(PoolElement {
                    weight: weighted.weight,
                    projection,
                    kind,
                })
            })
        })
        .collect();
    let key = if id.contains(':') {
        id.to_string()
    } else {
        format!("minecraft:{id}")
    };
    let pool = Arc::new(TemplatePool {
        id: key.clone(),
        fallback: raw.fallback,
        elements,
        max_size: OnceLock::new(),
    });
    DYNAMIC_POOLS.insert(key, Arc::clone(&pool));
    Ok(pool)
}

/// Clears all dynamically registered template pools (e.g. during datapack reload).
pub fn clear_dynamic_template_pools() {
    DYNAMIC_POOLS.clear();
}

pub struct TemplatePool {
    pub id: String,
    pub fallback: String,
    elements: Vec<Arc<PoolElement>>,
    max_size: OnceLock<i32>,
}

pub struct PoolElement {
    pub weight: u32,
    pub projection: JigsawProjection,
    pub kind: PoolElementKind,
}

pub enum PoolElementKind {
    Empty,
    Single {
        template: String,
        /// Resolved template, loaded once when the pool element is created.
        resolved_template: Option<Arc<StructureTemplate>>,
        processors: ProcessorListRef,
        legacy: bool,
    },
    List(Vec<Self>),
    Feature(pumpkin_data::placed_feature::PlacedFeature),
}

#[derive(Clone, Default)]
pub enum ProcessorListRef {
    Named(String),
    #[default]
    Empty,
}

#[derive(Deserialize)]
struct RawTemplatePool {
    fallback: String,
    elements: Vec<RawWeightedPoolElement>,
}

#[derive(Deserialize)]
struct RawWeightedPoolElement {
    element: RawPoolElement,
    weight: u32,
}

#[derive(Deserialize)]
#[serde(tag = "element_type")]
enum RawPoolElement {
    #[serde(rename = "minecraft:empty_pool_element", alias = "empty_pool_element")]
    Empty,
    #[serde(
        rename = "minecraft:single_pool_element",
        alias = "single_pool_element"
    )]
    Single {
        location: String,
        processors: RawProcessorList,
        projection: RawProjection,
    },
    #[serde(
        rename = "minecraft:legacy_single_pool_element",
        alias = "legacy_single_pool_element"
    )]
    LegacySingle {
        location: String,
        processors: RawProcessorList,
        projection: RawProjection,
    },
    #[serde(rename = "minecraft:list_pool_element", alias = "list_pool_element")]
    List {
        elements: Vec<Self>,
        projection: RawProjection,
    },
    #[serde(
        rename = "minecraft:feature_pool_element",
        alias = "feature_pool_element"
    )]
    Feature {
        feature: String,
        projection: RawProjection,
    },
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawProcessorList {
    Named(String),
    Inline { processors: Vec<serde_json::Value> },
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum RawProjection {
    Rigid,
    TerrainMatching,
}

impl From<RawProjection> for JigsawProjection {
    fn from(value: RawProjection) -> Self {
        match value {
            RawProjection::Rigid => Self::Rigid,
            RawProjection::TerrainMatching => Self::TerrainMatching,
        }
    }
}

impl RawPoolElement {
    fn single(
        location: String,
        processors: RawProcessorList,
        projection: RawProjection,
        legacy: bool,
    ) -> (PoolElementKind, JigsawProjection) {
        let processors = match processors {
            RawProcessorList::Named(name) => ProcessorListRef::Named(name),
            RawProcessorList::Inline { processors } => {
                debug_assert!(processors.is_empty());
                ProcessorListRef::Empty
            }
        };
        let resolved_template = crate::generation::structure::template::get_template(&location);
        (
            PoolElementKind::Single {
                template: location,
                resolved_template,
                processors,
                legacy,
            },
            projection.into(),
        )
    }

    fn into_element(self) -> Option<(PoolElementKind, JigsawProjection)> {
        match self {
            Self::Empty => Some((PoolElementKind::Empty, JigsawProjection::Rigid)),
            Self::Single {
                location,
                processors,
                projection,
            } => Some(Self::single(location, processors, projection, false)),
            Self::LegacySingle {
                location,
                processors,
                projection,
            } => Some(Self::single(location, processors, projection, true)),
            Self::List {
                elements,
                projection,
            } => {
                let projection = projection.into();
                let elements = elements
                    .into_iter()
                    .filter_map(|element| element.into_element().map(|(kind, _)| kind))
                    .collect();
                Some((PoolElementKind::List(elements), projection))
            }
            Self::Feature {
                feature,
                projection,
            } => {
                let feature = feature.strip_prefix("minecraft:").unwrap_or(&feature);
                pumpkin_data::placed_feature::PlacedFeature::from_name(feature)
                    .map(|feature| (PoolElementKind::Feature(feature), projection.into()))
            }
        }
    }
}

impl PoolElement {
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        matches!(self.kind, PoolElementKind::Empty)
    }

    #[must_use]
    pub fn first_template(&self) -> Option<Arc<StructureTemplate>> {
        fn find(kind: &PoolElementKind) -> Option<Arc<StructureTemplate>> {
            match kind {
                PoolElementKind::Single {
                    template,
                    resolved_template,
                    ..
                } => resolved_template
                    .clone()
                    .or_else(|| crate::generation::structure::template::get_template(template)),
                PoolElementKind::List(elements) => elements.iter().find_map(find),
                PoolElementKind::Empty | PoolElementKind::Feature(_) => None,
            }
        }

        find(&self.kind)
    }

    pub fn for_each_template(
        &self,
        mut consumer: impl FnMut(&str, &ProcessorListRef, bool, Arc<StructureTemplate>),
    ) {
        fn visit(
            kind: &PoolElementKind,
            consumer: &mut impl FnMut(&str, &ProcessorListRef, bool, Arc<StructureTemplate>),
        ) {
            match kind {
                PoolElementKind::Single {
                    template,
                    resolved_template,
                    processors,
                    legacy,
                } => {
                    let st = resolved_template.as_ref().map_or_else(
                        || crate::generation::structure::template::get_template(template),
                        |structure_template| Some(Arc::clone(structure_template)),
                    );
                    if let Some(structure_template) = st {
                        consumer(template, processors, *legacy, structure_template);
                    }
                }
                PoolElementKind::List(elements) => {
                    for element in elements {
                        visit(element, consumer);
                    }
                }
                PoolElementKind::Empty | PoolElementKind::Feature(_) => {}
            }
        }

        visit(&self.kind, &mut consumer);
    }
}

impl PoolElementKind {
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        matches!(self, Self::Empty)
    }

    #[must_use]
    pub fn get_ground_level_delta(&self) -> i32 {
        match self {
            Self::Single { .. } => 1,
            Self::List(elements) => elements.first().map_or(1, Self::get_ground_level_delta),
            Self::Feature(_) | Self::Empty => 0,
        }
    }

    #[must_use]
    pub fn get_y_size(&self) -> Option<i32> {
        match self {
            Self::Single {
                template,
                resolved_template,
                ..
            } => resolved_template.as_ref().map_or_else(
                || {
                    pumpkin_data::structure_metadata::StaticStructureMetadataList::get(template)
                        .map_or_else(
                            || {
                                crate::generation::structure::template::get_template(template)
                                    .map(|t| t.size.y)
                            },
                            |meta| Some(meta.size[1]),
                        )
                },
                |t| Some(t.size.y),
            ),
            Self::List(elements) => elements.iter().filter_map(Self::get_y_size).max(),
            Self::Feature(_) => Some(1),
            Self::Empty => None,
        }
    }

    #[must_use]
    pub fn get_bounding_box(&self, offset: BlockPos, rotation: pumpkin_data::Rotation) -> BlockBox {
        match self {
            Self::Single {
                template,
                resolved_template,
                ..
            } => {
                let size = resolved_template.as_ref().map_or_else(
                    || {
                        pumpkin_data::structure_metadata::StaticStructureMetadataList::get(template)
                            .map_or_else(
                                || {
                                    crate::generation::structure::template::get_template(template)
                                        .map(|t| t.size)
                                },
                                |meta| Some(Vector3::new(meta.size[0], meta.size[1], meta.size[2])),
                            )
                    },
                    |t| Some(t.size),
                );

                size.map_or_else(
                    || {
                        BlockBox::new(
                            offset.0.x, offset.0.y, offset.0.z, offset.0.x, offset.0.y, offset.0.z,
                        )
                    },
                    |s| super::jigsaw_placement::rotated_box(offset, s, rotation),
                )
            }
            Self::List(elements) => {
                let mut bbox: Option<BlockBox> = None;
                for element in elements {
                    if element.is_empty() {
                        continue;
                    }
                    let b = element.get_bounding_box(offset, rotation);
                    if let Some(existing) = &mut bbox {
                        existing.encompass(&b);
                    } else {
                        bbox = Some(b);
                    }
                }
                bbox.unwrap_or_else(|| {
                    BlockBox::new(
                        offset.0.x, offset.0.y, offset.0.z, offset.0.x, offset.0.y, offset.0.z,
                    )
                })
            }
            Self::Feature(_) | Self::Empty => BlockBox::new(
                offset.0.x, offset.0.y, offset.0.z, offset.0.x, offset.0.y, offset.0.z,
            ),
        }
    }

    #[must_use]
    pub fn get_shuffled_jigsaw_blocks(
        &self,
        offset: BlockPos,
        rotation: pumpkin_data::Rotation,
        random: &mut pumpkin_util::random::RandomGenerator,
    ) -> Vec<JigsawBlock> {
        match self {
            Self::Single {
                template,
                resolved_template,
                ..
            } => {
                let mut jigsaws: Vec<JigsawBlock> = if let Some(meta) =
                    pumpkin_data::structure_metadata::StaticStructureMetadataList::get(template)
                {
                    meta.jigsaws.iter().map(JigsawBlock::from).collect()
                } else if let Some(template) = resolved_template {
                    template.jigsaw_blocks().to_vec()
                } else if let Some(template) =
                    crate::generation::structure::template::get_template(template)
                {
                    template.jigsaw_blocks().to_vec()
                } else {
                    return Vec::new();
                };

                for i in (1..jigsaws.len()).rev() {
                    let j = random.next_bounded_i32(i as i32 + 1) as usize;
                    jigsaws.swap(i, j);
                }
                jigsaws.sort_by_key(|j| std::cmp::Reverse(j.selection_priority));
                for jigsaw in &mut jigsaws {
                    let rotated_pos = super::jigsaw_placement::rotate_pos(jigsaw.pos.0, rotation);
                    jigsaw.pos = offset.add(rotated_pos.x, rotated_pos.y, rotated_pos.z);
                    jigsaw.facing =
                        super::jigsaw_placement::rotate_direction(jigsaw.facing, rotation);
                    jigsaw.up = super::jigsaw_placement::rotate_direction(jigsaw.up, rotation);
                }
                jigsaws
            }
            Self::List(elements) => elements.first().map_or_else(Vec::new, |e| {
                e.get_shuffled_jigsaw_blocks(offset, rotation, random)
            }),
            Self::Feature(_) => vec![JigsawBlock {
                pos: offset,
                name: "minecraft:bottom".to_string(),
                target: "minecraft:empty".to_string(),
                pool: "minecraft:empty".to_string(),
                final_state: "minecraft:air".to_string(),
                joint: JigsawJointType::Rollable,
                facing: pumpkin_util::BlockDirection::Down,
                up: pumpkin_util::BlockDirection::South,
                selection_priority: 0,
                placement_priority: 0,
            }],
            Self::Empty => Vec::new(),
        }
    }
}

impl PoolElement {
    /// The template's processor list followed by the projection's processors, like
    /// `SinglePoolElement.getSettings`.
    fn template_processors(&self, processor_list: &ProcessorListRef) -> Arc<[StructureProcessor]> {
        let processors = match processor_list {
            ProcessorListRef::Named(name) => {
                crate::generation::structure::template::processor::load_processor_list(name)
            }
            ProcessorListRef::Empty => Arc::from([]),
        };
        let projection_processors = self.projection.processors();
        if projection_processors.is_empty() {
            return processors;
        }
        processors
            .iter()
            .chain(projection_processors)
            .cloned()
            .collect()
    }

    #[must_use]
    pub const fn feature(&self) -> Option<pumpkin_data::placed_feature::PlacedFeature> {
        match self.kind {
            PoolElementKind::Feature(feature) => Some(feature),
            _ => None,
        }
    }

    #[must_use]
    pub fn get_ground_level_delta(&self) -> i32 {
        self.kind.get_ground_level_delta()
    }

    #[must_use]
    pub fn get_y_size(&self) -> Option<i32> {
        self.kind.get_y_size()
    }

    #[must_use]
    pub fn get_bounding_box(&self, offset: BlockPos, rotation: pumpkin_data::Rotation) -> BlockBox {
        self.kind.get_bounding_box(offset, rotation)
    }

    #[must_use]
    pub fn get_shuffled_jigsaw_blocks(
        &self,
        offset: BlockPos,
        rotation: pumpkin_data::Rotation,
        random: &mut pumpkin_util::random::RandomGenerator,
    ) -> Vec<JigsawBlock> {
        self.kind
            .get_shuffled_jigsaw_blocks(offset, rotation, random)
    }
}

impl TemplatePool {
    /// The pool's weighted elements, read-only since `get_max_size` caches a value from them.
    #[must_use]
    pub fn elements(&self) -> &[Arc<PoolElement>] {
        &self.elements
    }

    #[must_use]
    pub fn get_max_size(&self) -> i32 {
        // Vanilla `StructureTemplatePool.getMaxSize` computes this once per pool.
        *self.max_size.get_or_init(|| {
            self.elements
                .iter()
                .filter_map(|element| element.get_y_size())
                .max()
                .unwrap_or(0)
        })
    }
    pub fn get_random_element(
        &self,
        random: &mut pumpkin_util::random::RandomGenerator,
    ) -> Arc<PoolElement> {
        let total_weight: u32 = self.elements.iter().map(|e| e.weight).sum();
        if total_weight == 0 {
            return Arc::clone(&self.elements[0]);
        }
        let mut r = random.next_bounded_i32(total_weight as i32) as u32;
        for element in &self.elements {
            if r < element.weight {
                return Arc::clone(element);
            }
            r -= element.weight;
        }
        Arc::clone(&self.elements[0])
    }

    #[must_use]
    pub fn from_static(
        static_pool: &'static pumpkin_data::template_pool::StaticTemplatePool,
    ) -> Self {
        let elements = static_pool
            .elements
            .iter()
            .map(|e| {
                let projection = match e.projection {
                    pumpkin_data::template_pool::TemplatePoolProjection::Rigid => {
                        JigsawProjection::Rigid
                    }
                    pumpkin_data::template_pool::TemplatePoolProjection::TerrainMatching => {
                        JigsawProjection::TerrainMatching
                    }
                };
                let kind = Self::convert_static_kind(&e.kind);
                Arc::new(PoolElement {
                    weight: e.weight,
                    projection,
                    kind,
                })
            })
            .collect();

        Self {
            id: static_pool.id.to_string(),
            fallback: static_pool.fallback.to_string(),
            elements,
            max_size: OnceLock::new(),
        }
    }

    fn convert_static_kind(
        kind: &pumpkin_data::template_pool::StaticPoolElementKind,
    ) -> PoolElementKind {
        match kind {
            pumpkin_data::template_pool::StaticPoolElementKind::Empty => PoolElementKind::Empty,
            pumpkin_data::template_pool::StaticPoolElementKind::Single {
                location,
                processors,
                legacy,
            } => {
                let proc_ref = if processors.is_empty() {
                    ProcessorListRef::Empty
                } else {
                    ProcessorListRef::Named((*processors).to_string())
                };
                PoolElementKind::Single {
                    template: (*location).to_string(),
                    resolved_template: None,
                    processors: proc_ref,
                    legacy: *legacy,
                }
            }
            pumpkin_data::template_pool::StaticPoolElementKind::List(elements) => {
                let list = elements.iter().map(Self::convert_static_kind).collect();
                PoolElementKind::List(list)
            }
            pumpkin_data::template_pool::StaticPoolElementKind::Feature(feature) => {
                let feat_name = feature.strip_prefix("minecraft:").unwrap_or(feature);
                pumpkin_data::placed_feature::PlacedFeature::from_name(feat_name)
                    .map_or(PoolElementKind::Empty, PoolElementKind::Feature)
            }
        }
    }

    /// Discovers a pool from dynamic datapacks, static codegen data, or fallback embedded assets.
    #[must_use]
    pub fn discover(id: &str) -> Option<Arc<Self>> {
        static CACHE: std::sync::LazyLock<dashmap::DashMap<String, Arc<TemplatePool>>> =
            std::sync::LazyLock::new(dashmap::DashMap::new);

        let canonical_id = if id.contains(':') {
            id.to_string()
        } else {
            format!("minecraft:{id}")
        };

        // 1. Dynamic datapack pools take precedence (allows overriding vanilla pools)
        if let Some(pool) = DYNAMIC_POOLS.get(&canonical_id) {
            return Some(Arc::clone(&pool));
        }

        // 2. Previously cached pools
        if let Some(pool) = CACHE.get(&canonical_id) {
            return Some(Arc::clone(&pool));
        }

        // 3. Special empty pool
        if canonical_id == "minecraft:empty" || id == "empty" {
            let pool = Arc::new(Self {
                id: "minecraft:empty".to_string(),
                fallback: "minecraft:empty".to_string(),
                elements: Vec::new(),
                max_size: OnceLock::new(),
            });
            CACHE.insert(canonical_id, Arc::clone(&pool));
            return Some(pool);
        }

        // 4. Static codegen template pools from pumpkin-data
        if let Some(static_pool) = pumpkin_data::template_pool::get_template_pool(&canonical_id) {
            let pool = Arc::new(Self::from_static(static_pool));
            CACHE.insert(canonical_id, Arc::clone(&pool));
            return Some(pool);
        }

        None
    }

    #[must_use]
    pub fn get_shuffled_elements(
        &self,
        random: &mut pumpkin_util::random::RandomGenerator,
    ) -> Vec<Arc<PoolElement>> {
        let mut elements = self
            .elements
            .iter()
            .flat_map(|element| std::iter::repeat_n(Arc::clone(element), element.weight as usize))
            .collect::<Vec<_>>();
        for index in (1..elements.len()).rev() {
            let other = random.next_bounded_i32(index as i32 + 1) as usize;
            elements.swap(index, other);
        }
        elements
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum JigsawJointType {
    Rollable,
    Aligned,
}

impl JigsawJointType {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Rollable => "rollable",
            Self::Aligned => "aligned",
        }
    }

    #[allow(clippy::should_implement_trait)]
    #[must_use]
    pub fn from_str(s: &str) -> Self {
        match s {
            "aligned" => Self::Aligned,
            _ => Self::Rollable,
        }
    }
}

#[derive(Clone)]
pub struct JigsawBlock {
    pub pos: BlockPos,
    pub name: String,
    pub target: String,
    pub pool: String,
    pub final_state: String,
    pub joint: JigsawJointType,
    pub facing: pumpkin_util::BlockDirection,
    pub up: pumpkin_util::BlockDirection,
    pub selection_priority: i32,
    pub placement_priority: i32,
}

impl JigsawBlock {
    #[must_use]
    pub fn from_template_block(
        block: &crate::generation::structure::template::TemplateBlock,
        palette: &PaletteEntry,
    ) -> Option<Self> {
        use pumpkin_data::block_properties::{Orientation, Property};
        use pumpkin_util::BlockDirection;

        if palette.name != "minecraft:jigsaw" {
            return None;
        }

        let nbt = block.nbt.as_ref()?;

        // Resolve facing and up from orientation property
        let orientation = palette
            .properties
            .iter()
            .find_map(|p| match p {
                Property::Orientation(o) => Some(*o),
                _ => None,
            })
            .unwrap_or(Orientation::NorthUp);

        let (facing, up) = match orientation {
            Orientation::DownEast => (BlockDirection::Down, BlockDirection::East),
            Orientation::DownNorth => (BlockDirection::Down, BlockDirection::North),
            Orientation::DownSouth => (BlockDirection::Down, BlockDirection::South),
            Orientation::DownWest => (BlockDirection::Down, BlockDirection::West),
            Orientation::UpEast => (BlockDirection::Up, BlockDirection::East),
            Orientation::UpNorth => (BlockDirection::Up, BlockDirection::North),
            Orientation::UpSouth => (BlockDirection::Up, BlockDirection::South),
            Orientation::UpWest => (BlockDirection::Up, BlockDirection::West),
            Orientation::WestUp => (BlockDirection::West, BlockDirection::Up),
            Orientation::EastUp => (BlockDirection::East, BlockDirection::Up),
            Orientation::NorthUp => (BlockDirection::North, BlockDirection::Up),
            Orientation::SouthUp => (BlockDirection::South, BlockDirection::Up),
        };

        Some(Self {
            pos: BlockPos(block.pos),
            name: nbt.get_string("name").unwrap_or_default().to_string(),
            target: nbt.get_string("target").unwrap_or_default().to_string(),
            pool: nbt.get_string("pool").unwrap_or_default().to_string(),
            final_state: nbt
                .get_string("final_state")
                .unwrap_or_default()
                .to_string(),
            joint: JigsawJointType::from_str(nbt.get_string("joint").unwrap_or_default()),
            facing,
            up,
            selection_priority: nbt.get_int("selection_priority").unwrap_or(0),
            placement_priority: nbt.get_int("placement_priority").unwrap_or(0),
        })
    }

    #[must_use]
    pub fn can_attach(
        source: &Self,
        target_facing: pumpkin_util::BlockDirection,
        target_name: &str,
    ) -> bool {
        source.facing.opposite() == target_facing && source.target == target_name
    }
}

impl From<&pumpkin_data::structure_metadata::StaticJigsawBlock> for JigsawBlock {
    fn from(static_jigsaw: &pumpkin_data::structure_metadata::StaticJigsawBlock) -> Self {
        Self {
            pos: BlockPos(pumpkin_util::math::vector3::Vector3::new(
                static_jigsaw.pos[0],
                static_jigsaw.pos[1],
                static_jigsaw.pos[2],
            )),
            name: static_jigsaw.name.to_string(),
            target: static_jigsaw.target.to_string(),
            pool: static_jigsaw.pool.to_string(),
            final_state: static_jigsaw.final_state.to_string(),
            joint: match static_jigsaw.joint {
                pumpkin_data::structure_metadata::StaticJigsawJointType::Aligned => {
                    JigsawJointType::Aligned
                }
                pumpkin_data::structure_metadata::StaticJigsawJointType::Rollable => {
                    JigsawJointType::Rollable
                }
            },
            facing: static_jigsaw.facing,
            up: static_jigsaw.up,
            selection_priority: static_jigsaw.selection_priority,
            placement_priority: static_jigsaw.placement_priority,
        }
    }
}

#[derive(Clone)]
pub struct JigsawJunction {
    pub source_x: i32,
    pub source_ground_y: i32,
    pub source_z: i32,
    pub delta_y: i32,
    pub projection: JigsawProjection,
}

pub struct PoolElementStructurePiece {
    pub piece: crate::generation::structure::structures::StructurePiece,
    pub element: Arc<PoolElement>,
    pub pos: BlockPos,
    pub rotation: BlockRotation,
    pub mirror: BlockMirror,
    pub jigsaw_blocks: Vec<JigsawBlock>,
    pub junctions: Vec<JigsawJunction>,
    pub ground_level_delta: i32,
    pub liquid_settings: LiquidSettings,
    pub projection: JigsawProjection,
}

impl StructurePieceBase for PoolElementStructurePiece {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn get_structure_piece(&self) -> &crate::generation::structure::structures::StructurePiece {
        &self.piece
    }

    fn get_structure_piece_mut(
        &mut self,
    ) -> &mut crate::generation::structure::structures::StructurePiece {
        &mut self.piece
    }

    fn place(
        &mut self,
        chunk: &mut crate::ProtoChunk,
        _block_registry: &dyn crate::world::WorldPortalExt,
        _random: &mut pumpkin_util::random::RandomGenerator,
        _seed: i64,
        chunk_box: &pumpkin_util::math::block_box::BlockBox,
    ) {
        let origin =
            pumpkin_util::math::vector3::Vector3::new(self.pos.0.x, self.pos.0.y, self.pos.0.z);

        self.element
            .for_each_template(|_name, processor_list, legacy, template| {
                let corner = self.rotation.rotate_offset(
                    template.size.x.saturating_sub(1),
                    template.size.z.saturating_sub(1),
                );
                let placement_origin = pumpkin_util::math::vector3::Vector3::new(
                    origin.x + corner.0.min(0),
                    origin.y,
                    origin.z + corner.1.min(0),
                );
                let processors = self.element.template_processors(processor_list);
                crate::generation::structure::template::place_template(
                    chunk,
                    &template,
                    placement_origin,
                    (0, 0),
                    self.rotation,
                    legacy,
                    self.liquid_settings == LiquidSettings::ApplyWaterlog,
                    processors.as_ref(),
                    Some(chunk_box),
                );
                crate::generation::structure::template::place_template_entities(
                    chunk,
                    &template,
                    placement_origin,
                    self.rotation,
                    Some(chunk_box),
                    true,
                );
            });
    }
}

pub fn place_pool_element_templates(
    piece: &PoolElementStructurePiece,
    placer: &mut impl BlockPlacer,
    chunk_box: Option<&BlockBox>,
    keep_jigsaws: bool,
) {
    let origin = Vector3::new(piece.pos.0.x, piece.pos.0.y, piece.pos.0.z);

    piece
        .element
        .for_each_template(|_name, processor_list, legacy, template| {
            let corner = piece.rotation.rotate_offset(
                template.size.x.saturating_sub(1),
                template.size.z.saturating_sub(1),
            );
            let placement_origin = Vector3::new(
                origin.x + corner.0.min(0),
                origin.y,
                origin.z + corner.1.min(0),
            );
            let processors = piece.element.template_processors(processor_list);
            crate::generation::structure::template::place_template_with_options(
                placer,
                &template,
                placement_origin,
                (0, 0),
                piece.rotation,
                legacy,
                piece.liquid_settings == LiquidSettings::ApplyWaterlog,
                processors.as_ref(),
                chunk_box,
                keep_jigsaws,
            );
            crate::generation::structure::template::place_template_entities(
                placer,
                &template,
                placement_origin,
                piece.rotation,
                chunk_box,
                true,
            );
        });
}

impl PoolElementStructurePiece {
    pub fn add_junction(&mut self, junction: JigsawJunction) {
        self.junctions.push(junction);
    }
}

pub struct JigsawGenerator {
    pub start_pool: String,
    pub size: i32,
    pub start_jigsaw_name: Option<String>,
    pub use_expansion_hack: bool,
    pub pool_aliases: &'static [pumpkin_data::structures::PoolAliasBinding],
}

impl JigsawGenerator {
    #[must_use]
    pub fn new(start_pool: &str, size: i32) -> Self {
        Self {
            start_pool: start_pool.to_string(),
            size,
            start_jigsaw_name: None,
            use_expansion_hack: false,
            pool_aliases: &[],
        }
    }

    #[must_use]
    pub fn new_with_pool(start_pool: &str, size: i32) -> Self {
        Self {
            start_pool: start_pool.to_string(),
            size,
            start_jigsaw_name: None,
            use_expansion_hack: false,
            pool_aliases: &[],
        }
    }

    #[must_use]
    pub fn with_start_jigsaw(mut self, name: &str) -> Self {
        self.start_jigsaw_name = Some(name.to_string());
        self
    }

    #[must_use]
    pub const fn with_expansion_hack(mut self, use_hack: bool) -> Self {
        self.use_expansion_hack = use_hack;
        self
    }

    #[must_use]
    pub const fn with_pool_aliases(
        mut self,
        aliases: &'static [pumpkin_data::structures::PoolAliasBinding],
    ) -> Self {
        self.pool_aliases = aliases;
        self
    }

    pub fn get_structure_position_checked(
        &self,
        context: StructureGeneratorContext<'_>,
        is_valid_biome: impl FnOnce(BlockPos) -> bool,
    ) -> Option<StructurePosition> {
        let mut context = context;
        let structure = context
            .structure_key
            .map(|key| pumpkin_data::structures::Structure::get(&key));

        let start_y = if let Some(s) = structure {
            s.start_height.map_or(context.sea_level, |hp| {
                hp.get(&mut context.random, context.min_y as i8, context.height)
            })
        } else {
            context.sea_level
        };

        let start_pos = BlockPos::new(
            crate::generation::positions::chunk_pos::start_block_x(context.chunk_x),
            start_y,
            crate::generation::positions::chunk_pos::start_block_z(context.chunk_z),
        );

        let project_start_to_heightmap = structure
            .and_then(|s| s.project_start_to_heightmap)
            .is_some();

        let max_distance = structure
            .and_then(|s| s.max_distance_from_center)
            .unwrap_or(80); // Vanilla default is 80

        let liquid_settings =
            structure
                .and_then(|s| s.liquid_settings)
                .map_or(LiquidSettings::ApplyWaterlog, |ls| match ls {
                    "ignore_waterlogging" => LiquidSettings::IgnoreWaterlogDone,
                    _ => LiquidSettings::ApplyWaterlog,
                });

        let dimension_padding =
            structure
                .and_then(|s| s.dimension_padding)
                .map_or(DimensionPadding::ZERO, |dp| DimensionPadding {
                    top: dp,
                    bottom: dp,
                });

        let use_expansion_hack = self.use_expansion_hack
            || structure
                .and_then(|s| s.use_expansion_hack)
                .unwrap_or(false);

        let start_jigsaw = self
            .start_jigsaw_name
            .as_deref()
            .or_else(|| structure.and_then(|s| s.start_jigsaw_name));

        let pool_aliases = if !self.pool_aliases.is_empty() {
            self.pool_aliases
        } else if let Some(s) = structure {
            s.pool_aliases
        } else {
            &[]
        };

        let mut alias_random =
            pumpkin_util::random::legacy_rand::LegacyRand::from_seed(context.seed as u64)
                .next_splitter()
                .split_pos(start_pos.0.x, start_pos.0.y, start_pos.0.z);
        let pool_alias_lookup = PoolAliasLookup::from_bindings(pool_aliases, &mut alias_random);

        let start_pool = if self.start_pool.is_empty() {
            structure
                .and_then(|s| s.start_pool)
                .unwrap_or(&self.start_pool)
        } else {
            &self.start_pool
        };

        JigsawPlacement::add_pieces_checked(
            &mut context,
            start_pool,
            start_jigsaw,
            self.size,
            start_pos,
            use_expansion_hack,
            project_start_to_heightmap,
            &MaxDistance::new(max_distance),
            dimension_padding,
            liquid_settings,
            &pool_alias_lookup,
            is_valid_biome,
        )
    }
}

impl StructureGenerator for JigsawGenerator {
    fn get_structure_position(
        &self,
        context: StructureGeneratorContext<'_>,
    ) -> Option<StructurePosition> {
        self.get_structure_position_checked(context, |_| true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ProtoChunk;
    use crate::chunk_system::{Chunk, generation_cache::Cache};
    use crate::generation::get_world_gen;
    use crate::generation::proto_chunk::GenerationCache;
    use crate::generation::proto_chunk_test::stage_parity::TestBlockRegistry;
    use crate::generation::structure::piece::StructurePieceType;
    use crate::generation::structure::structures::{StructurePiece, StructurePiecesCollector};
    use pumpkin_data::Block;
    use pumpkin_data::dimension::Dimension;
    use pumpkin_data::placed_feature::PlacedFeature;
    use pumpkin_util::math::block_box::BlockBox;
    use pumpkin_util::math::vector3::Vector3;
    use pumpkin_util::random::RandomGenerator;
    use pumpkin_util::random::legacy_rand::LegacyRand;
    use pumpkin_util::world_seed::Seed;

    #[test]
    fn village_trees_grow_into_neighboring_chunks() {
        let generator = get_world_gen(
            Seed(42),
            Dimension::OVERWORLD,
            false,
            Vec::new(),
            String::new(),
        );
        let mut cache = Cache::new(-1, -1, 3);

        for chunk_x in -1..=1 {
            for chunk_z in -1..=1 {
                let mut chunk = ProtoChunk::new(chunk_x, chunk_z, &generator);

                for x in 0..16 {
                    for z in 0..16 {
                        chunk.set_block_state(
                            (chunk_x << 4) + x,
                            63,
                            (chunk_z << 4) + z,
                            Block::GRASS_BLOCK.default_state,
                        );
                    }
                }

                chunk.prime_heightmaps();
                chunk.snapshot_wg_heightmaps();
                cache.chunks.push(Chunk::Proto(Box::new(chunk)));
            }
        }

        let pos = BlockPos::new(15, 64, 8);
        let mut collector = StructurePiecesCollector::new();

        collector.add_piece(Box::new(PoolElementStructurePiece {
            piece: StructurePiece::new(
                StructurePieceType::Jigsaw,
                BlockBox::new(15, 64, 8, 15, 64, 8),
                0,
            ),
            element: Arc::new(PoolElement {
                weight: 1,
                projection: JigsawProjection::Rigid,
                kind: PoolElementKind::Feature(PlacedFeature::Acacia),
            }),
            pos,
            rotation: BlockRotation::None,
            mirror: BlockMirror::None,
            jigsaw_blocks: Vec::new(),
            junctions: Vec::new(),
            ground_level_delta: 0,
            liquid_settings: LiquidSettings::ApplyWaterlog,
            projection: JigsawProjection::Rigid,
        }));

        let mut random = RandomGenerator::Legacy(LegacyRand::from_seed(42));

        collector.generate_in_chunk(&mut cache, &TestBlockRegistry, &mut random, 42);

        let has_leaves = |columns: std::ops::Range<i32>| {
            columns.into_iter().any(|x| {
                (64..80).any(|y| {
                    (0..16).any(|z| {
                        let state =
                            GenerationCache::get_block_state(&cache, &Vector3::new(x, y, z));
                        state.to_block_id() == Block::ACACIA_LEAVES.id
                    })
                })
            })
        };

        assert!(has_leaves(16..20));
        assert!(!has_leaves(0..5));
    }

    #[test]
    fn pool_element_type_defaults_to_minecraft() {
        for name in [
            "empty_pool_element",
            "single_pool_element",
            "legacy_single_pool_element",
            "list_pool_element",
            "feature_pool_element",
        ] {
            let parse = |id: &str| {
                serde_json::from_value::<RawPoolElement>(serde_json::json!({
                    "element_type": id,
                    "location": "test:house",
                    "processors": "minecraft:empty",
                    "elements": [],
                    "feature": "minecraft:oak",
                    "projection": "rigid"
                }))
            };
            let qualified = parse(&format!("minecraft:{name}")).unwrap();
            let short = parse(name).unwrap();
            assert_eq!(
                std::mem::discriminant(&short),
                std::mem::discriminant(&qualified)
            );
            assert!(parse(&format!("other:{name}")).is_err());
        }
    }

    #[test]
    fn ancient_city_pools_match_vanilla_weights() {
        let expected = [
            ("minecraft:ancient_city/city_center", 3, 3),
            ("minecraft:ancient_city/sculk", 2, 7),
            ("minecraft:ancient_city/structures", 20, 46),
            ("minecraft:ancient_city/walls", 16, 27),
            ("minecraft:ancient_city/city/entrance", 6, 6),
            ("minecraft:ancient_city/city_center/walls", 10, 10),
            ("minecraft:ancient_city/walls/no_corners", 8, 8),
        ];

        for (id, element_count, total_weight) in expected {
            let pool = TemplatePool::discover(id).unwrap_or_else(|| panic!("missing pool {id}"));
            assert_eq!(pool.elements.len(), element_count, "{id}");
            assert_eq!(
                pool.elements
                    .iter()
                    .map(|element| element.weight)
                    .sum::<u32>(),
                total_weight,
                "{id}"
            );
            assert_eq!(pool.fallback, "minecraft:empty", "{id}");
        }

        let base = TemplatePool::discover("minecraft:pillager_outpost/base_plates").unwrap();
        assert!(matches!(
            &base.elements[0].kind,
            PoolElementKind::Single { legacy: true, .. }
        ));
    }

    #[test]
    fn ancient_city_start_templates_and_anchor_exist() {
        let pool = TemplatePool::discover("minecraft:ancient_city/city_center").unwrap();
        for element in &pool.elements {
            let template = element.first_template().expect("missing start template");
            assert!(
                template.blocks.iter().any(|block| {
                    JigsawBlock::from_template_block(block, &template.palette[block.state as usize])
                        .is_some_and(|jigsaw| jigsaw.name == "minecraft:city_anchor")
                }),
                "start template has no city_anchor"
            );
        }
    }

    #[test]
    fn ancient_city_pool_templates_are_embedded() {
        fn check(kind: &PoolElementKind) {
            match kind {
                PoolElementKind::Single { template, .. } => {
                    // This entry exists in vanilla's pool data but has no corresponding
                    // template in the vanilla server jar.
                    if template == "minecraft:ancient_city/walls/intact_horizontal_wall_stairs_5" {
                        assert!(
                            crate::generation::structure::template::get_template(template)
                                .is_none()
                        );
                    } else {
                        assert!(
                            crate::generation::structure::template::get_template(template)
                                .is_some(),
                            "missing template {template}"
                        );
                    }
                }
                PoolElementKind::List(elements) => elements.iter().for_each(check),
                PoolElementKind::Empty | PoolElementKind::Feature(_) => {}
            }
        }

        for id in [
            "minecraft:ancient_city/city_center",
            "minecraft:ancient_city/structures",
            "minecraft:ancient_city/walls",
            "minecraft:ancient_city/city/entrance",
            "minecraft:ancient_city/city_center/walls",
            "minecraft:ancient_city/walls/no_corners",
        ] {
            let pool = TemplatePool::discover(id).unwrap();
            for element in &pool.elements {
                check(&element.kind);
            }
        }
    }

    #[test]
    fn ancient_city_builds_a_multi_piece_graph() {
        let generator = JigsawGenerator::new("minecraft:ancient_city/city_center", 7)
            .with_start_jigsaw("minecraft:city_anchor");
        let context = StructureGeneratorContext {
            seed: 0,
            chunk_x: 0,
            chunk_z: 0,
            random: super::super::create_chunk_random(0, 0, 0),
            sea_level: 63,
            min_y: -64,
            height: 384,
            height_sampler: None,
            structure_key: Some(pumpkin_data::structures::StructureKeys::AncientCity),
        };

        let position = generator
            .get_structure_position(context)
            .expect("ancient city graph should generate");
        let collector = position.collector.lock().unwrap();
        assert!(
            collector.pieces.len() > 10,
            "ancient city generated only {} pieces",
            collector.pieces.len()
        );
        assert_eq!(position.start_pos.0.y, -27);
    }

    #[test]
    fn pillager_outpost_pools_match_vanilla() {
        let expected = [
            ("minecraft:pillager_outpost/base_plates", 1, 1),
            ("minecraft:pillager_outpost/towers", 1, 1),
            ("minecraft:pillager_outpost/feature_plates", 1, 1),
            ("minecraft:pillager_outpost/features", 8, 13),
        ];

        for (id, element_count, total_weight) in expected {
            let pool = TemplatePool::discover(id).unwrap_or_else(|| panic!("missing pool {id}"));
            assert_eq!(pool.elements.len(), element_count, "{id}");
            assert_eq!(
                pool.elements
                    .iter()
                    .map(|element| element.weight)
                    .sum::<u32>(),
                total_weight,
                "{id}"
            );
            assert_eq!(pool.fallback, "minecraft:empty", "{id}");
        }
    }

    #[test]
    fn pillager_outpost_templates_and_caged_mobs_are_embedded() {
        for template in [
            "base_plate",
            "watchtower",
            "watchtower_overgrown",
            "feature_plate",
            "feature_cage1",
            "feature_cage2",
            "feature_cage_with_allays",
            "feature_logs",
            "feature_tent1",
            "feature_tent2",
            "feature_targets",
        ] {
            let id = format!("minecraft:pillager_outpost/{template}");
            assert!(
                crate::generation::structure::template::get_template(&id).is_some(),
                "missing template {id}"
            );
        }

        let cage = crate::generation::structure::template::get_template(
            "minecraft:pillager_outpost/feature_cage1",
        )
        .unwrap();
        assert_eq!(cage.entities.len(), 1);
        assert_eq!(
            cage.entities[0].nbt.get_string("id"),
            Some("minecraft:iron_golem")
        );

        let allay_cage = crate::generation::structure::template::get_template(
            "minecraft:pillager_outpost/feature_cage_with_allays",
        )
        .unwrap();
        assert_eq!(allay_cage.entities.len(), 2);
        assert!(
            allay_cage
                .entities
                .iter()
                .all(|entity| entity.nbt.get_string("id") == Some("minecraft:allay"))
        );
    }

    #[test]
    fn pillager_outpost_builds_the_vanilla_jigsaw_graph() {
        const SEED: i64 = 1_782_124_772_053_846_960;
        let world_gen = crate::generation::get_world_gen(
            pumpkin_util::world_seed::Seed(SEED as u64),
            pumpkin_data::dimension::Dimension::OVERWORLD,
            false,
            Vec::new(),
            String::new(),
        );
        let crate::generation::generator::WorldGenerator::Noise(world_gen) = world_gen.as_ref()
        else {
            unreachable!()
        };
        let mut height_sampler =
            crate::generation::structure::height_sampler::NoiseHeightSampler::new(world_gen);
        let generator = JigsawGenerator::new("minecraft:pillager_outpost/base_plates", 7)
            .with_expansion_hack(true);

        let context = StructureGeneratorContext {
            seed: SEED,
            chunk_x: 75,
            chunk_z: -82,
            random: super::super::create_chunk_random(SEED, 75, -82),
            sea_level: 63,
            min_y: -64,
            height: 384,
            height_sampler: Some(&mut height_sampler),
            structure_key: Some(pumpkin_data::structures::StructureKeys::PillagerOutpost),
        };

        let position = generator
            .get_structure_position(context)
            .expect("pillager outpost graph should generate");
        let (feature_plates, allay_cages, bounding_box) = {
            let mut collector = position.collector.lock().unwrap();
            let mut feature_plates = 0;
            let mut allay_cages = 0;
            for piece in &collector.pieces {
                let piece = piece
                    .as_any()
                    .downcast_ref::<PoolElementStructurePiece>()
                    .unwrap();
                piece.element.for_each_template(|name, _, _, _| {
                    feature_plates += usize::from(name.ends_with("/feature_plate"));
                    allay_cages += usize::from(name.ends_with("/feature_cage_with_allays"));
                });
            }
            let bounding_box = collector.get_bounding_box();
            (feature_plates, allay_cages, bounding_box)
        };
        assert_eq!(feature_plates, 3);
        assert_eq!(allay_cages, 2);
        assert_eq!(position.start_pos.0.y, 69);
        assert_eq!(
            (bounding_box.min.x, bounding_box.min.y, bounding_box.min.z),
            (1169, 68, -1343)
        );
        assert_eq!(
            (bounding_box.max.x, bounding_box.max.y, bounding_box.max.z),
            (1216, 97, -1296)
        );
    }
}
