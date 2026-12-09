//! Prints results as `name hex-bits` lines over the fixed input set of
//! `crates/pumpkin-worldgen-api/tests/header_parity/parity.c`, which prints the same lines
//! from the C header. `.github/scripts/worldgen_header_parity.sh` diffs the two.

use std::io::{self, BufWriter, Write};

use pumpkin_worldgen_math::prelude::*;

const SAMPLES: u32 = 2000;
const SCALES: [f64; 5] = [1.0, 300.0, 1e6, 1e10, 1e15];
const EDGES: [u64; 18] = [
    0x0000_0000_0000_0000,
    0x8000_0000_0000_0000,
    0x3FE0_0000_0000_0000,
    0xBFE0_0000_0000_0000,
    0x3FF0_0000_0000_0000,
    0xBFF0_0000_0000_0000,
    0x406F_F800_0000_0000,
    0xC070_0400_0000_0000,
    0x41DF_FFFF_FFE0_0000,
    0xC1E0_0000_0010_0000,
    0x41F0_0000_0004_0000,
    0x7E37_E43C_8800_759C,
    0xFE37_E43C_8800_759C,
    0x0000_0000_0000_0001,
    0x8000_0000_0000_0001,
    0x7FF0_0000_0000_0000,
    0xFFF0_0000_0000_0000,
    0x7FF8_0000_0000_0000,
];

const fn f64_bits(d: f64) -> u64 {
    if d.is_nan() {
        0x7FF8_0000_0000_0000
    } else {
        d.to_bits()
    }
}

fn next_value(rng: &mut Xoroshiro128, index: &mut u32) -> f64 {
    let i = *index;
    *index += 1;
    match EDGES.get(i as usize) {
        Some(&bits) => f64::from_bits(bits),
        None => (rng.next_f64() * 2.0 - 1.0) * SCALES[(i % 5) as usize],
    }
}

const fn next_coord(s: u64) -> i32 {
    ((s >> 8) % 2_000_001) as i32 - 1_000_000
}

fn main() -> io::Result<()> {
    let perlin = Perlin::new(0x00C0_FFEE);
    let mut rng = Xoroshiro128::from_seed(0x5EED);
    let mut index = 0;
    let mut out = BufWriter::new(io::stdout().lock());
    let mut line = |name: &str, value: u64| writeln!(out, "{name} {value:016x}");

    for i in 0..SAMPLES {
        let s = rng.next_u64();
        let cx = if i == 0 { i32::MIN } else { next_coord(s) };
        let cy = if i == 0 {
            i32::MAX
        } else {
            next_coord(s >> 21)
        };
        let cz = if i == 1 {
            i32::MIN
        } else {
            next_coord(s >> 42)
        };
        let mut child = Xoroshiro128::from_seed(s);
        line("mix", SplitMix64::mix(s))?;
        line("pos2", pos_hash_2d(s, cx, cz))?;
        line("pos3", pos_hash_3d(s, cx, cy, cz))?;
        line("xoro_u64", child.next_u64())?;
        line("xoro_f64", f64_bits(child.next_f64()))?;
        line("unit_f32", u64::from(hash_to_unit_f32(s).to_bits()))?;

        let x = next_value(&mut rng, &mut index);
        let y = next_value(&mut rng, &mut index);
        let z = next_value(&mut rng, &mut index);
        let u = rng.next_f64();
        line("lerp", f64_bits(lerp(x, y, u)))?;
        line("lerp_any", f64_bits(lerp(x, y, z)))?;
        line("smoothstep", f64_bits(smoothstep(x, y, z)))?;
        line("smootherstep", f64_bits(smootherstep(x, y, z)))?;
        line("remap", f64_bits(remap(x, y, z, u, -7.0 * u)))?;
        line(
            "remap_clamped",
            f64_bits(remap_clamped(x, y, z, u, -7.0 * u)),
        )?;
        line("bias", f64_bits(bias(x, u)))?;
        line("gain", f64_bits(gain(x, u)))?;
        line("perlin_2d", f64_bits(perlin.sample_2d(x, z)))?;
        line("perlin_3d", f64_bits(perlin.sample_3d(x, y, z)))?;
        let fbm = Fbm::new(&perlin, i % 9)
            .with_lacunarity(1.5 + u)
            .with_gain(u * 4.0 - 2.0);
        line("fbm", f64_bits(fbm.sample_2d(x, z)))?;
        let ridged = Ridged::new(&perlin, i % 7)
            .with_lacunarity(2.0)
            .with_gain(u * 3.0 - 1.5);
        line("ridged", f64_bits(ridged.sample_2d(x, z)))?;
        line("smooth_union", f64_bits(op_smooth_union(x, y, u * 2.0)))?;
        let p = Vec3::new(x, y, z);
        let b = Vec3::new(0.5 + u * 5.0, 1.0 + u * 3.0, 0.25 + u * 4.0);
        line("sd_sphere", f64_bits(sd_sphere(p, 1.0 + u * 4.0)))?;
        line("sd_box", f64_bits(sd_box(p, b)))?;
    }
    emit_edge_cases(&perlin, &mut line)?;
    drop(line);
    out.flush()
}

fn emit_edge_cases(
    perlin: &Perlin,
    line: &mut impl FnMut(&str, u64) -> io::Result<()>,
) -> io::Result<()> {
    let zero = Vec3::new(0.0, 0.0, 0.0);
    let one = Vec3::new(1.0, 1.0, 1.0);
    let radii = Vec3::new(3.0, 1.5, 4.0);
    line("pos2_ref_pos", pos_hash_2d(42, 1, 1))?;
    line("pos2_ref_neg", pos_hash_2d(42, -1, -1))?;
    line("pos3_ref_pos", pos_hash_3d(42, 1, 3, 1))?;
    line("pos3_ref_neg", pos_hash_3d(42, -1, 3, -1))?;
    line(
        "sd_sphere_56",
        f64_bits(sd_sphere(Vec3::new(5.0, 6.0, 0.0), 7.810_249_675_906_655)),
    )?;
    line(
        "sd_sphere_nan0",
        f64_bits(sd_sphere(Vec3::new(f64::NAN, 0.0, 0.0), 1.0)),
    )?;
    line(
        "smooth_union_inf",
        f64_bits(op_smooth_union(f64::INFINITY, f64::INFINITY, 1.0)),
    )?;
    line(
        "smooth_union_k_inf",
        f64_bits(op_smooth_union(1.0, 2.0, f64::INFINITY)),
    )?;
    line(
        "smooth_union_nan0",
        f64_bits(op_smooth_union(f64::NAN, 1.0, 0.0)),
    )?;
    line(
        "smootherstep_hi",
        f64_bits(smootherstep(0.0, 1.0, 0.999_999_999_999_999_9)),
    )?;
    line(
        "smoothstep_eq_nan",
        f64_bits(smoothstep(1.0, 1.0, f64::NAN)),
    )?;
    line(
        "remap_eq_nan",
        f64_bits(remap(f64::NAN, 1.0, 1.0, 0.0, 10.0)),
    )?;
    line(
        "fbm_zero_1025",
        f64_bits(Fbm::new(perlin, 1025).sample_2d(0.0, 0.0)),
    )?;
    line(
        "sd_ellipsoid_inf",
        f64_bits(sd_ellipsoid(Vec3::new(f64::INFINITY, 0.0, 0.0), one)),
    )?;
    line("sd_ellipsoid_zero", f64_bits(sd_ellipsoid(zero, radii)))?;
    line(
        "sd_capsule_axis",
        f64_bits(sd_capsule(one, zero, radii, 0.5)),
    )
}
