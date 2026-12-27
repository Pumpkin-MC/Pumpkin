//! Repurposed Structures 7.8.4's `MansionStructure`: vanilla's woodland mansion layout over
//! the `mansions/<type>/` pools of the pinned JAR, each piece a `MirroringSingleJigsawPiece`
//! with its jigsaw children, and the foundation pillars of its `afterPlace`. Ported from its
//! 7.8.4 sources (LGPL-3.0).

use std::sync::{Arc, Mutex};

use pumpkin_data::{Block, BlockState, Mirror, Rotation};
use pumpkin_util::{
    BlockDirection,
    math::{block_box::BlockBox, position::BlockPos, vector3::Vector3},
    random::{RandomGenerator, RandomImpl},
};
use pumpkin_world::{
    ProtoChunk,
    generation::structure::{
        CustomGenerator,
        piece::StructurePieceType,
        structures::{
            StructurePiece, StructurePieceBase, StructurePiecesCollector, StructurePosition,
            create_chunk_random,
            jigsaw::{JigsawBlock, PoolElement, PoolElementKind, ProcessorListRef, TemplatePool},
            mansion::{LaidPiece, lay_out_pooled_mansion},
        },
        template::{
            BlockStateResolver, FinalBlock, StructureProcessor, StructureTemplate,
            load_processor_list, processor::IgnoredBlock,
        },
    },
    world::WorldPortalExt,
};

use super::repurposed::{Heightmap, can_attach, free_height, shuffled_rotations, step_y};
use super::repurposed_features::{has_fluid, place_blocks, tagged, update_shape_at_edge};
use super::repurposed_processors::process_infos;

/// A `repurposed_structures:mansion_structure`, as registered.
pub(super) struct Mansion {
    pub mansion_type: String,
    pub foundation: &'static BlockState,
    pub pillar_only_to_land: bool,
    pub biome_radius: Option<i32>,
    /// Whether its liquid settings waterlog blocks put in water.
    pub waterlog: bool,
}

pub(super) fn generator(mansion: Mansion) -> CustomGenerator {
    let mansion = Arc::new(mansion);
    Box::new(move |mut context, valid_biome| {
        let mut random = create_chunk_random(context.seed, context.chunk_x, context.chunk_z);
        let rotation = Rotation::from_index(random.next_bounded_i32(4) as u8);
        let (offset_x, offset_z) = match rotation {
            Rotation::None => (5, 5),
            Rotation::Clockwise90 => (-5, 5),
            Rotation::Rotate180 => (-5, -5),
            Rotation::CounterClockwise90 => (5, -5),
        };
        let (x, z) = ((context.chunk_x << 4) + 8, (context.chunk_z << 4) + 8);
        let mut lowest = i32::MAX;
        for (x, z) in [(x, z), (x, z + offset_z), (x + offset_x, z), (x + offset_x, z + offset_z)] {
            let height = free_height(&mut context, x, z, Heightmap::WorldSurfaceWg) - 1;
            if height <= context.min_y {
                return None;
            }
            lowest = lowest.min(height);
        }
        if let Some(radius) = mansion.biome_radius {
            let quart_y = lowest >> 2;
            for chunk_x in context.chunk_x - radius..=context.chunk_x + radius {
                for chunk_z in context.chunk_z - radius..=context.chunk_z + radius {
                    if !valid_biome(BlockPos::new(chunk_x << 4, quart_y << 2, chunk_z << 4)) {
                        return None;
                    }
                }
            }
        }
        let prefix = format!("repurposed_structures:mansions/{}/", mansion.mansion_type);
        let mut pieces = Vec::new();
        lay_out_pooled_mansion(&mut random, Vector3::new(x, lowest + 1, z), rotation, &prefix, &mut |random, laid| {
            save_piece(random, &laid, mansion.waterlog, &mut pieces);
        });
        let mut collector = StructurePiecesCollector::new();
        let boxes: Vec<BlockBox> = pieces.iter().map(|piece: &MansionPiece| piece.piece.bounding_box).collect();
        for piece in pieces {
            collector.add_piece(Box::new(piece));
        }
        if let Some(foundation) = Foundation::new(boxes, &mansion) {
            collector.add_piece(Box::new(foundation));
        }
        Some(StructurePosition {
            start_pos: BlockPos::new(x, lowest + 1, z),
            collector: Arc::new(Mutex::new(collector)),
        })
    })
}

/// `StructureTemplate.transform` about the zero pivot: mirrored, then turned.
fn transform(pos: Vector3<i32>, mirror: Mirror, rotation: Rotation) -> Vector3<i32> {
    let (x, z) = match mirror {
        Mirror::LeftRight => (pos.x, -pos.z),
        Mirror::FrontBack => (-pos.x, pos.z),
        Mirror::None => (pos.x, pos.z),
    };
    let (x, z) = rotation.rotate_offset(x, z);
    Vector3::new(x, pos.y, z)
}

/// `StructureTemplate.getBoundingBox` of a template at `pos`.
fn template_box(size: Vector3<i32>, pos: BlockPos, mirror: Mirror, rotation: Rotation) -> BlockBox {
    let first = transform(Vector3::new(0, 0, 0), mirror, rotation);
    let second = transform(Vector3::new(size.x - 1, 0, size.z - 1), mirror, rotation);
    let at = pos.0;
    BlockBox::new(
        at.x + first.x.min(second.x),
        at.y,
        at.z + first.z.min(second.z),
        at.x + first.x.max(second.x),
        at.y + size.y - 1,
        at.z + first.z.max(second.z),
    )
}

fn turn(direction: BlockDirection, rotation: Rotation) -> BlockDirection {
    let mut direction = direction;
    let turns = match rotation {
        Rotation::None => 0,
        Rotation::Clockwise90 => 1,
        Rotation::Rotate180 => 2,
        Rotation::CounterClockwise90 => 3,
    };
    for _ in 0..turns {
        direction = match direction {
            BlockDirection::North => BlockDirection::East,
            BlockDirection::East => BlockDirection::South,
            BlockDirection::South => BlockDirection::West,
            BlockDirection::West => BlockDirection::North,
            vertical => vertical,
        };
    }
    direction
}

/// `getRandomTemplate`: an element of the pool's weighted list.
fn random_template(pool: &TemplatePool, random: &mut RandomGenerator) -> Option<Arc<PoolElement>> {
    let total: i32 = pool.elements().iter().map(|element| element.weight as i32).sum();
    if total <= 0 {
        return None;
    }
    let mut pick = random.next_bounded_i32(total);
    for element in pool.elements() {
        pick -= element.weight as i32;
        if pick < 0 {
            return Some(Arc::clone(element));
        }
    }
    None
}

/// A `MirroringSingleJigsawPiece` in its `PoolElementStructurePiece`.
pub(super) struct MansionPiece {
    piece: StructurePiece,
    template: Arc<StructureTemplate>,
    processors: Arc<[StructureProcessor]>,
    position: Vector3<i32>,
    rotation: Rotation,
    mirror: Mirror,
    waterlog: bool,
}

impl MansionPiece {
    /// The element's template and its settings' processors: the structure block ignore and
    /// the jigsaw replacement before the list.
    fn of(element: &PoolElement, pos: BlockPos, rotation: Rotation, mirror: Mirror, bounds: Option<BlockBox>, waterlog: bool) -> Option<Self> {
        let PoolElementKind::Single { processors, .. } = &element.kind else {
            return None;
        };
        let template = element.first_template()?;
        let list = match processors {
            ProcessorListRef::Named(name) => load_processor_list(name),
            ProcessorListRef::Inline(list) => Arc::clone(list),
            ProcessorListRef::Empty => Arc::from([]),
        };
        // shortcut: a terrain matching element's gravity processor is left out; the mansion
        // pools are rigid.
        let mut all = vec![
            StructureProcessor::BlockIgnore(vec![IgnoredBlock { block_id: Block::STRUCTURE_BLOCK.id, properties: None }]),
            StructureProcessor::JigsawReplacement,
        ];
        all.extend(list.iter().cloned());
        let bounding_box = bounds.unwrap_or_else(|| template_box(template.size, pos, mirror, rotation));
        Some(Self {
            piece: StructurePiece::new(StructurePieceType::Jigsaw, bounding_box, 0),
            template,
            processors: Arc::from(all),
            position: pos.0,
            rotation,
            mirror,
            waterlog,
        })
    }

    /// `MirroringSingleJigsawPiece.getShuffledJigsawBlocks`: mirrored positions, states only
    /// turned, shuffled without the selection priority sort.
    fn jigsaws(&self, random: &mut RandomGenerator) -> Vec<JigsawBlock> {
        let mut jigsaws: Vec<JigsawBlock> = self
            .template
            .jigsaw_blocks()
            .iter()
            .map(|jigsaw| {
                let at = transform(jigsaw.pos.0, self.mirror, self.rotation);
                let mut jigsaw = jigsaw.clone();
                jigsaw.pos = BlockPos::new(self.position.x + at.x, self.position.y + at.y, self.position.z + at.z);
                jigsaw.facing = turn(jigsaw.facing, self.rotation);
                jigsaw.up = turn(jigsaw.up, self.rotation);
                jigsaw
            })
            .collect();
        for i in (1..jigsaws.len()).rev() {
            let j = random.next_bounded_i32(i as i32 + 1) as usize;
            jigsaws.swap(i, j);
        }
        jigsaws
    }
}

/// `saveJigsawPiece`: the pool's piece, after its jigsaw children.
fn save_piece(random: &mut RandomGenerator, laid: &LaidPiece, waterlog: bool, pieces: &mut Vec<MansionPiece>) {
    let element = TemplatePool::discover(&laid.template)
        .filter(|pool| !pool.elements().is_empty())
        .and_then(|pool| random_template(&pool, random));
    let Some(element) = element else {
        tracing::warn!(
            "Repurposed Structures: Empty or nonexistent pool: {}  Will not generate mansion piece at spot.",
            laid.template
        );
        return;
    };
    let pos = BlockPos::new(laid.position.x, laid.position.y, laid.position.z);
    let Some(main) = MansionPiece::of(&element, pos, laid.rotation, laid.mirror, None, waterlog) else {
        return;
    };
    spawn_children(random, &main, laid.mirror, waterlog, pieces);
    pieces.push(main);
}

/// `spawnChildPieces`: each jigsaw of the piece takes an element of its pool's fallback, at
/// the first rotation one of whose jigsaws attaches.
fn spawn_children(random: &mut RandomGenerator, main: &MansionPiece, mirror: Mirror, waterlog: bool, pieces: &mut Vec<MansionPiece>) {
    let piece_min_y = main.piece.bounding_box.min.y;
    for jigsaw in main.jigsaws(random) {
        let target = jigsaw.pos.offset(jigsaw.facing.to_vector());
        let pool = TemplatePool::discover(&jigsaw.pool).filter(|pool| !pool.elements().is_empty() || jigsaw.pool == "minecraft:empty");
        let Some(pool) = pool else {
            tracing::warn!("Repurposed Structures: Empty or nonexistent pool: {}", jigsaw.pool);
            continue;
        };
        let Some(fallback) = TemplatePool::discover(&pool.fallback) else {
            continue;
        };
        let relative_y = jigsaw.pos.0.y - piece_min_y;
        let total: i32 = fallback.elements().iter().map(|element| element.weight as i32).sum();
        if total <= 0 {
            // Fabric throws on an empty fallback here.
            continue;
        }
        let mut weight = random.next_bounded_i32(total) + 1;
        let Some(candidate) = fallback.elements().iter().find(|element| {
            weight -= element.weight as i32;
            weight <= 0
        }) else {
            continue;
        };
        if !matches!(candidate.kind, PoolElementKind::Single { .. }) {
            return;
        }
        let mut fulfilled = false;
        for rotation in shuffled_rotations(random) {
            let candidates = candidate.get_shuffled_jigsaw_blocks(BlockPos::ZERO, rotation, random);
            if fulfilled {
                break;
            }
            for other in candidates {
                if !can_attach(&jigsaw, &other) {
                    continue;
                }
                let relative = BlockPos::new(target.0.x - other.pos.0.x, target.0.y - other.pos.0.y, target.0.z - other.pos.0.z);
                // `getBoundingBox` with the main piece's rotation, as Repurposed Structures has it.
                let bounds = candidate.get_bounding_box(relative, main.rotation);
                let offset_needed = relative_y - other.pos.0.y + step_y(jigsaw.facing);
                let piece_offset = piece_min_y + offset_needed - bounds.min.y;
                let mut moved = bounds;
                moved.move_pos(0, piece_offset, 0);
                let at = BlockPos::new(relative.0.x, relative.0.y + piece_offset, relative.0.z);
                if let Some(child) = MansionPiece::of(candidate, at, rotation, mirror, Some(moved), waterlog) {
                    pieces.push(child);
                }
                fulfilled = true;
                break;
            }
        }
    }
}

impl StructurePieceBase for MansionPiece {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn get_structure_piece(&self) -> &StructurePiece {
        &self.piece
    }

    fn get_structure_piece_mut(&mut self) -> &mut StructurePiece {
        &mut self.piece
    }

    /// `placeInWorld`: the processed blocks inside the chunk mirrored and turned, then the
    /// entities.
    fn place(&mut self, chunk: &mut ProtoChunk, _registry: &dyn WorldPortalExt, random: &mut RandomGenerator, seed: i64, chunk_box: &BlockBox) {
        let blocks: Vec<FinalBlock> = self
            .template
            .blocks
            .iter()
            .filter_map(|block| {
                let state = BlockStateResolver::resolve_simple(&self.template.palette[block.state as usize])?;
                let at = transform(block.pos, self.mirror, self.rotation);
                Some(FinalBlock {
                    template_pos: block.pos,
                    pos: Vector3::new(self.position.x + at.x, self.position.y + at.y, self.position.z + at.z),
                    state,
                    nbt: block.nbt.as_deref().cloned(),
                })
            })
            .collect();
        let piece = (seed, self.position);
        // `indexOf(this) + 1` over the whole settings list.
        let mut blocks = process_infos(&self.processors, chunk, blocks, self.rotation, Some(chunk_box), 1, Some(piece));
        blocks.retain(|block| chunk_box.contains_pos(&block.pos) && block.state.id != Block::STRUCTURE_VOID.default_state.id);
        let shape: std::collections::HashSet<Vector3<i32>> = blocks.iter().map(|block| block.pos).collect();
        place_blocks(chunk, blocks, self.mirror, self.rotation, random, self.waterlog);
        update_shape_at_edge(chunk, &shape, chunk_box);
        self.place_entities(chunk, chunk_box);
    }
}

impl MansionPiece {
    /// `placeEntities`: each entity mirrored and turned about the zero pivot.
    fn place_entities(&self, chunk: &mut ProtoChunk, chunk_box: &BlockBox) {
        use pumpkin_nbt::tag::NbtTag;
        for entity in &self.template.entities {
            let block = transform(entity.block_pos, self.mirror, self.rotation);
            let block = Vector3::new(self.position.x + block.x, self.position.y + block.y, self.position.z + block.z);
            if !chunk_box.contains_pos(&block) {
                continue;
            }
            let (mut x, y, mut z) = (entity.pos.x, entity.pos.y, entity.pos.z);
            match self.mirror {
                Mirror::LeftRight => z = 1.0 - z,
                Mirror::FrontBack => x = 1.0 - x,
                Mirror::None => {}
            }
            let (x, z) = match self.rotation {
                Rotation::None => (x, z),
                Rotation::CounterClockwise90 => (z, 1.0 - x),
                Rotation::Clockwise90 => (1.0 - z, x),
                Rotation::Rotate180 => (1.0 - x, 1.0 - z),
            };
            let mut nbt = entity.nbt.clone();
            nbt.child_tags.remove("UUID");
            nbt.put(
                "Pos",
                NbtTag::List(vec![
                    (x + f64::from(self.position.x)).into(),
                    (y + f64::from(self.position.y)).into(),
                    (z + f64::from(self.position.z)).into(),
                ]),
            );
            if let Some(angles) = nbt.get_list("Rotation")
                && angles.len() == 2
            {
                let yaw = wrap_degrees(angles[0].extract_float().unwrap_or_default());
                let yaw = match self.mirror {
                    Mirror::LeftRight => 180.0 - yaw,
                    Mirror::FrontBack => -yaw,
                    Mirror::None => yaw,
                };
                let yaw = wrap_degrees(yaw)
                    + match self.rotation {
                        Rotation::None => 0.0,
                        Rotation::Clockwise90 => 90.0,
                        Rotation::Rotate180 => 180.0,
                        Rotation::CounterClockwise90 => 270.0,
                    };
                let pitch = angles[1].extract_float().unwrap_or_default();
                nbt.put("Rotation", NbtTag::List(vec![yaw.into(), pitch.into()]));
            }
            chunk.add_structure_entity(nbt);
        }
    }
}

/// `Mth.wrapDegrees`.
fn wrap_degrees(degrees: f32) -> f32 {
    let mut wrapped = degrees % 360.0;
    if wrapped >= 180.0 {
        wrapped -= 360.0;
    }
    if wrapped < -180.0 {
        wrapped += 360.0;
    }
    wrapped
}

/// `MansionStructure.afterPlace`: under each piece's bottom layer in the chunk, the
/// foundation block down to the land.
struct Foundation {
    piece: StructurePiece,
    pieces: Vec<BlockBox>,
    block: &'static BlockState,
    only_to_land: bool,
}

impl Foundation {
    fn new(pieces: Vec<BlockBox>, mansion: &Mansion) -> Option<Self> {
        let bounding_box = BlockBox::encompass_all(pieces.iter().copied())?;
        Some(Self {
            piece: StructurePiece::new(StructurePieceType::Jigsaw, bounding_box, 0),
            pieces,
            block: mansion.foundation,
            only_to_land: mansion.pillar_only_to_land,
        })
    }
}

fn state_at(chunk: &ProtoChunk, x: i32, y: i32, z: i32) -> &'static BlockState {
    chunk.get_block_state(&Vector3::new(x, y, z)).to_state()
}

impl StructurePieceBase for Foundation {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn get_structure_piece(&self) -> &StructurePiece {
        &self.piece
    }

    fn get_structure_piece_mut(&mut self) -> &mut StructurePiece {
        &mut self.piece
    }

    fn place(&mut self, chunk: &mut ProtoChunk, _registry: &dyn WorldPortalExt, _random: &mut RandomGenerator, _seed: i64, chunk_box: &BlockBox) {
        let bounds = self.piece.bounding_box;
        let bottom = bounds.min.y;
        let min_y = i32::from(chunk.bottom_y());
        let mut terrain = i32::MIN;
        for x in bounds.min.x.max(chunk_box.min.x)..=bounds.max.x.min(chunk_box.max.x) {
            for z in bounds.min.z.max(chunk_box.min.z)..=bounds.max.z.min(chunk_box.max.z) {
                if self.only_to_land {
                    // `getFirstLandYFromPos` below the bottom.
                    let mut y = bottom - 1;
                    while y >= min_y && {
                        let state = state_at(chunk, x, y, z);
                        state.is_air() || has_fluid(state) || tagged(state, "minecraft:replaceable_by_trees")
                    } {
                        y -= 1;
                    }
                    terrain = y;
                    if terrain <= min_y {
                        continue;
                    }
                }
                let at = Vector3::new(x, bottom, z);
                if state_at(chunk, x, bottom, z).is_air() || !self.pieces.iter().any(|piece| piece.contains_pos(&at)) {
                    continue;
                }
                let mut y = bottom - 1;
                while y > min_y && (!self.only_to_land || y > terrain) {
                    let state = state_at(chunk, x, y, z);
                    if !state.is_air()
                        && !has_fluid(state)
                        && !tagged(state, "minecraft:replaceable_by_trees")
                        && !tagged(state, "minecraft:flowers")
                    {
                        break;
                    }
                    chunk.set_block_state(x, y, z, self.block);
                    y -= 1;
                }
            }
        }
    }
}
