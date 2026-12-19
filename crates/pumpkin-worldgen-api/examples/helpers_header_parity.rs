//! Prints helper results as `name hex-bits` lines over the fixed input set of
//! `crates/pumpkin-worldgen-api/tests/header_parity/helpers_parity.c`, which prints the same lines
//! from `pumpkin_worldgen_helpers.h`. `.github/scripts/worldgen_header_parity.sh` diffs the two.

use std::io::{self, BufWriter, Write};

use pumpkin_worldgen_api::helpers::{
    BiomeBlender, ColumnSurface, FeatureScatter, HeightmapChunkBuilder, PaddedColumns,
    SectionWriter, StampBuilder, SurfacePainter,
};
use pumpkin_worldgen_api::math::rng::{Xoroshiro128, hash_to_unit_f64, pos_hash_2d};
use pumpkin_worldgen_api::math::sdf::Vec3;

const SAMPLES: u32 = 300;
const MIN_Y: i32 = -64;
const SEA_LEVEL: i32 = 63;
const MIN_SECTION: i32 = -4;
const SECTIONS: usize = 24;

const FNV_OFFSET: u64 = 0xCBF2_9CE4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01B3;

struct Out<W: Write>(W);

impl<W: Write> Out<W> {
    fn line(&mut self, name: &str, value: u64) -> io::Result<()> {
        writeln!(self.0, "{name} {value:016x}")
    }
}

const fn fnv(hash: &mut u64, value: u64) {
    *hash ^= value;
    *hash = hash.wrapping_mul(FNV_PRIME);
}

fn hash_sections(sections: &[SectionWriter]) -> u64 {
    let mut hash = FNV_OFFSET;
    for section in sections {
        for &state in section.as_slice() {
            fnv(&mut hash, u64::from(state));
        }
        fnv(&mut hash, u64::from(section.is_dirty()));
    }
    hash
}

fn hash_points(points: &[(i32, i32)]) -> u64 {
    let mut hash = FNV_OFFSET;
    for &(x, z) in points {
        fnv(&mut hash, u64::from(x.cast_unsigned()));
        fnv(&mut hash, u64::from(z.cast_unsigned()));
    }
    hash
}

const fn chunk_coord(s: u64) -> i32 {
    ((s >> 8) % 2001) as i32 - 1000
}

fn painted_surface(i: u32, x: u8, z: u8) -> ColumnSurface {
    let (x, z) = (u32::from(x), u32::from(z));
    ColumnSurface {
        top: 10 + (x % 3) as u16,
        filler: 20,
        filler_depth: ((x + z + i) % 6) as u8,
        underwater: 30,
        cliff_block: (x + z).is_multiple_of(2).then_some(40),
        slope_threshold: f64::from((x * 7 + z * 13 + i) % 200),
        replaceable: (!i.is_multiple_of(3)).then_some(1),
    }
}

fn terrain_case<W: Write>(out: &mut Out<W>, rng: &mut Xoroshiro128, i: u32) -> io::Result<()> {
    let mut heights = [0i32; 256];
    for h in &mut heights {
        *h = (rng.next_u64() % 400) as i32 - 100;
    }
    let bedrock = i.is_multiple_of(2).then_some(7);
    let mut sections = vec![SectionWriter::empty(); SECTIONS];
    let mut any_hash = FNV_OFFSET;
    for (k, section) in sections.iter_mut().enumerate() {
        let any = HeightmapChunkBuilder::fill_section_from_heightmap(
            section,
            MIN_SECTION + k as i32,
            &heights,
            MIN_Y,
            SEA_LEVEL,
            1,
            2,
            bedrock,
        );
        fnv(&mut any_hash, u64::from(any));
    }
    out.line("fill_any", any_hash)?;
    out.line("fill", hash_sections(&sections))?;

    SurfacePainter::paint_sections_from_heightmap(
        &mut sections,
        MIN_SECTION,
        &heights,
        SEA_LEVEL,
        |x, z, _, _| painted_surface(i, x, z),
    );
    out.line("paint", hash_sections(&sections))?;

    SurfacePainter::paint_sections_with(
        &mut sections,
        MIN_SECTION,
        &heights,
        |x, z, surface_y, offset, current| {
            let (x, z) = (u32::from(x), u32::from(z));
            if u32::from(offset) > (x + z + i) % 20 {
                None
            } else if current == 2 {
                Some(current)
            } else {
                Some(50 + (surface_y - i32::from(offset)).rem_euclid(5) as u16)
            }
        },
    );
    out.line("layers", hash_sections(&sections))
}

fn layer_case<W: Write>(out: &mut Out<W>, rng: &mut Xoroshiro128, i: u32) -> io::Result<()> {
    let mut column = [0u16; 24];
    for state in &mut column {
        *state = [0, 1, 7][(rng.next_u64() % 3) as usize];
    }
    let column_min_y = (rng.next_u64() % 100) as i32 - 50;
    let surface_y = column_min_y + (rng.next_u64() % 40) as i32 - 8;
    let depth = i % 30;
    let changed = SurfacePainter::paint_column_slice_with(
        &mut column,
        column_min_y,
        surface_y,
        |offset, current| {
            if u32::from(offset) > depth || current == 7 {
                None
            } else if current == 0 {
                Some(0)
            } else {
                Some(100 + u16::from(offset % 3) + (i % 2) as u16)
            }
        },
    );
    let mut hash = FNV_OFFSET;
    for &state in &column {
        fnv(&mut hash, u64::from(state));
    }
    out.line("layer_slice", hash)?;
    out.line("layer_changed", u64::from(changed))
}

fn padded_case<W: Write>(out: &mut Out<W>, i: u32, s: u64, (cx, cz): (i32, i32)) -> io::Result<()> {
    let pad = (i % 5) as u8;
    let grid = PaddedColumns::sample(cx, cz, pad, |wx, wz| {
        (pos_hash_2d(s, wx, wz) % 200) as i32 - 100
    });
    let mut hash = FNV_OFFSET;
    for x in -6..22 {
        for z in -6..22 {
            fnv(&mut hash, u64::from(grid.get(x, z).cast_unsigned()));
            fnv(&mut hash, u64::from(grid.max_step(x, z, |&h| h)));
        }
    }
    for h in grid.center(|&h| h) {
        fnv(&mut hash, u64::from(h.cast_unsigned()));
    }
    out.line("padded", hash)
}

fn column_case<W: Write>(out: &mut Out<W>, rng: &mut Xoroshiro128, i: u32) -> io::Result<()> {
    let mut column = [0u16; 24];
    for state in &mut column {
        *state = [0, 1, 7][(rng.next_u64() % 3) as usize];
    }
    let column_min_y = (rng.next_u64() % 100) as i32 - 50;
    let surface_y = column_min_y + (rng.next_u64() % 30) as i32 - 3;
    let sea_level = column_min_y + (rng.next_u64() % 30) as i32;
    let slope = rng.next_f64() * 4.0;
    let surface = ColumnSurface {
        top: 10,
        filler: 20,
        filler_depth: (rng.next_u64() % 8) as u8,
        underwater: 30,
        cliff_block: i.is_multiple_of(2).then_some(40),
        slope_threshold: 2.0,
        replaceable: (!i.is_multiple_of(4)).then_some(1),
    };
    let changed = SurfacePainter::paint_column_slice(
        &mut column,
        column_min_y,
        surface_y,
        sea_level,
        slope,
        &surface,
    );
    let mut hash = FNV_OFFSET;
    for &state in &column {
        fnv(&mut hash, u64::from(state));
    }
    out.line("slice", hash)?;
    out.line("slice_changed", u64::from(changed))
}

fn blend_case<W: Write>(out: &mut Out<W>, i: u32, s: u64, (cx, cz): (i32, i32)) -> io::Result<()> {
    let sample = |wx: i32, wz: i32| hash_to_unit_f64(pos_hash_2d(s, wx, wz)) * 100.0 - 50.0;
    let grid = BiomeBlender::blend_grid(cx, cz, (i % 9) as u8, sample);
    let mut hash = FNV_OFFSET;
    for &v in &grid {
        fnv(&mut hash, v.to_bits());
    }
    out.line("blend_grid", hash)?;
    let px = cx.saturating_mul(16).saturating_add((s % 16) as i32);
    let pz = cz.saturating_mul(16).saturating_add(((s >> 4) % 16) as i32);
    let point = BiomeBlender::blend_value_at(px, pz, (i % 21) as u8, sample);
    out.line("blend_point", point.to_bits())
}

fn scatter_case<W: Write>(
    out: &mut Out<W>,
    rng: &mut Xoroshiro128,
    i: u32,
    s: u64,
    (cx, cz): (i32, i32),
) -> io::Result<()> {
    let cell_size = 1 + (i % 40) as i32;
    let points =
        FeatureScatter::jittered_grid_in_radius(s, cx, cz, cell_size, (i % 33) as i32, s >> 3);
    out.line("jitter_count", points.len() as u64)?;
    out.line("jitter", hash_points(&points))?;

    let min_dist = 0.5 + rng.next_f64() * 12.0;
    let points = FeatureScatter::poisson_disk_2d(s, cx, cz, min_dist, s >> 5);
    out.line("poisson_count", points.len() as u64)?;
    out.line("poisson", hash_points(&points))
}

fn stamp_case<W: Write>(
    out: &mut Out<W>,
    rng: &mut Xoroshiro128,
    i: u32,
    s: u64,
) -> io::Result<()> {
    let builder = if i.is_multiple_of(2) {
        StampBuilder::new()
    } else {
        StampBuilder::new_neighbor()
    };
    let mut stamp = builder.with_y_bounds(MIN_Y, 319);
    let center = Vec3::new(
        (s % 24) as f64 - 4.0 + 0.25,
        f64::from(60 + ((s >> 20) % 30) as i32),
        ((s >> 30) % 24) as f64 - 4.0 + 0.75,
    );
    let radius = 1.0 + rng.next_f64() * 6.0;
    let extent = Vec3::new(radius, radius, radius);
    stamp.stamp_sdf(
        center - extent,
        center + extent,
        5,
        |p| {
            let d = p - center;
            d.dot(d) - radius * radius
        },
        |x, y, z| (x + y + z).rem_euclid(3) != 0,
    );
    let mut hash = FNV_OFFSET;
    for e in stamp.entries() {
        fnv(&mut hash, u64::from(e.dx.cast_unsigned()));
        fnv(&mut hash, u64::from(e.dz.cast_unsigned()));
        fnv(&mut hash, u64::from(e.state_id));
        fnv(&mut hash, u64::from(e.y.cast_unsigned()));
    }
    out.line("stamp_count", stamp.len() as u64)?;
    out.line("stamp", hash)?;

    stamp.clear();
    stamp.stamp_sdf_with(
        center - extent,
        center + extent,
        |p| {
            let d = p - center;
            d.dot(d) - radius * radius
        },
        |x, y, z| ((x + y + z).rem_euclid(3) != 0).then(|| 10 + y.rem_euclid(4) as u16),
    );
    let mut hash = FNV_OFFSET;
    for e in stamp.entries() {
        fnv(&mut hash, u64::from(e.dx.cast_unsigned()));
        fnv(&mut hash, u64::from(e.dz.cast_unsigned()));
        fnv(&mut hash, u64::from(e.state_id));
        fnv(&mut hash, u64::from(e.y.cast_unsigned()));
    }
    out.line("stamp_with", hash)?;

    stamp.clear();
    stamp.stamp_ellipsoid(center, radius, radius * 0.6, radius * 1.2, 6, |x, y, z| {
        (x + y + z).rem_euclid(3) != 0
    });
    let cap_end = Vec3::new(center.x + 2.5, center.y - 1.5, center.z + 1.0);
    stamp.stamp_capsule(center, cap_end, 1.5, 7, |x, y, z| {
        (x + y + z).rem_euclid(3) != 0
    });
    let mut hash = FNV_OFFSET;
    for e in stamp.entries() {
        fnv(&mut hash, u64::from(e.dx.cast_unsigned()));
        fnv(&mut hash, u64::from(e.dz.cast_unsigned()));
        fnv(&mut hash, u64::from(e.state_id));
        fnv(&mut hash, u64::from(e.y.cast_unsigned()));
    }
    out.line("stamp_shapes", hash)
}

fn main() -> io::Result<()> {
    let mut rng = Xoroshiro128::from_seed(0x4E1F);
    let mut out = Out(BufWriter::new(io::stdout().lock()));

    for i in 0..SAMPLES {
        let s = rng.next_u64();
        let (cx, cz) = match i {
            0 => (i32::MAX, i32::MIN),
            1 => (-134_217_728, 134_217_727),
            _ => (chunk_coord(s), chunk_coord(s >> 21)),
        };
        terrain_case(&mut out, &mut rng, i)?;
        column_case(&mut out, &mut rng, i)?;
        blend_case(&mut out, i, s, (cx, cz))?;
        scatter_case(&mut out, &mut rng, i, s, (cx, cz))?;
        stamp_case(&mut out, &mut rng, i, s)?;
        layer_case(&mut out, &mut rng, i)?;
        padded_case(&mut out, i, s, (cx, cz))?;
    }
    out.0.flush()
}
