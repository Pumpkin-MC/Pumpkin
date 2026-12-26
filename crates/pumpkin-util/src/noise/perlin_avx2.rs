#![cfg(target_arch = "x86_64")]

use std::arch::x86_64::{
    __m128, __m256, __m256i, _mm_add_ps, _mm_cvtss_f32, _mm_loadl_epi64, _mm_loadu_ps, _mm_mul_ps,
    _mm_set1_ps, _mm_shuffle_ps, _mm_storeu_ps, _mm_sub_ps, _mm256_add_epi32, _mm256_add_ps,
    _mm256_and_si256, _mm256_blendv_ps, _mm256_castps256_ps128, _mm256_castsi256_ps,
    _mm256_cvtepu8_epi32, _mm256_extractf128_ps, _mm256_i32gather_epi32, _mm256_loadu_ps,
    _mm256_mul_ps, _mm256_permutevar8x32_ps, _mm256_set1_epi32, _mm256_set1_ps, _mm256_setr_epi32,
    _mm256_setr_ps, _mm256_slli_epi32, _mm256_srli_epi32, _mm256_storeu_ps, _mm256_sub_ps,
};

use super::perlin::{Corners, Layer, PerlinNoise, StackBuf, YRun, wrap};
use crate::math::{floor_to_i32, lerp, smoothstep};

const GX_LO: [f32; 8] = [1.0, -1.0, 1.0, -1.0, 1.0, -1.0, 1.0, -1.0];
const GX_HI: [f32; 8] = [0.0, 0.0, 0.0, 0.0, 1.0, 0.0, -1.0, 0.0];
const GY_LO: [f32; 8] = [1.0, 1.0, -1.0, -1.0, 0.0, 0.0, 0.0, 0.0];
const GY_HI: [f32; 8] = [1.0, -1.0, 1.0, -1.0, 1.0, -1.0, 1.0, -1.0];
const GZ_LO: [f32; 8] = [0.0, 0.0, 0.0, 0.0, 1.0, 1.0, -1.0, -1.0];
const GZ_HI: [f32; 8] = [1.0, 1.0, -1.0, -1.0, 0.0, 1.0, 0.0, -1.0];

#[inline]
#[target_feature(enable = "avx2")]
fn lerp_ps(t: __m256, a: __m256, b: __m256) -> __m256 {
    _mm256_add_ps(a, _mm256_mul_ps(t, _mm256_sub_ps(b, a)))
}

#[inline]
#[target_feature(enable = "avx2")]
fn lerp_128(t: __m128, a: __m128, b: __m128) -> __m128 {
    _mm_add_ps(a, _mm_mul_ps(t, _mm_sub_ps(b, a)))
}

#[inline]
#[target_feature(enable = "avx2")]
#[expect(clippy::too_many_arguments)]
fn lerp3_ps(
    ax: __m256,
    ay: __m256,
    az: __m256,
    d000: __m256,
    d100: __m256,
    d010: __m256,
    d110: __m256,
    d001: __m256,
    d101: __m256,
    d011: __m256,
    d111: __m256,
) -> __m256 {
    let x00 = lerp_ps(ax, d000, d100);
    let x10 = lerp_ps(ax, d010, d110);
    let x01 = lerp_ps(ax, d001, d101);
    let x11 = lerp_ps(ax, d011, d111);
    let y0 = lerp_ps(ay, x00, x10);
    let y1 = lerp_ps(ay, x01, x11);
    lerp_ps(az, y0, y1)
}

#[inline]
#[target_feature(enable = "avx2")]
#[expect(clippy::too_many_arguments)]
fn lerp3_128(
    ax: __m128,
    ay: __m128,
    az: __m128,
    d000: __m128,
    d100: __m128,
    d010: __m128,
    d110: __m128,
    d001: __m128,
    d101: __m128,
    d011: __m128,
    d111: __m128,
) -> __m128 {
    let x00 = lerp_128(ax, d000, d100);
    let x10 = lerp_128(ax, d010, d110);
    let x01 = lerp_128(ax, d001, d101);
    let x11 = lerp_128(ax, d011, d111);
    let y0 = lerp_128(ay, x00, x10);
    let y1 = lerp_128(ay, x01, x11);
    lerp_128(az, y0, y1)
}

#[inline]
#[target_feature(enable = "avx2")]
fn lut16_ps(lo: __m256, hi: __m256, idx: __m256i, mask: __m256) -> __m256 {
    _mm256_blendv_ps(
        _mm256_permutevar8x32_ps(lo, idx),
        _mm256_permutevar8x32_ps(hi, idx),
        mask,
    )
}

#[inline]
#[target_feature(enable = "avx2")]
fn dot_corner(
    xz_lo: __m256,
    xz_hi: __m256,
    gy_lo: __m256,
    gy_hi: __m256,
    h: __m256i,
    ry: __m256,
) -> __m256 {
    let mask = _mm256_castsi256_ps(_mm256_slli_epi32(h, 28));
    let dxz = lut16_ps(xz_lo, xz_hi, h, mask);
    let gy = lut16_ps(gy_lo, gy_hi, h, mask);
    _mm256_add_ps(dxz, _mm256_mul_ps(gy, ry))
}

#[derive(Clone, Copy)]
struct SampleLuts {
    gx_lo: __m256,
    gx_hi: __m256,
    gy_lo: __m256,
    gy_hi: __m256,
    gz_lo: __m256,
    gz_hi: __m256,
    off_x: __m256,
    off_y: __m256,
    off_z: __m256,
}

impl SampleLuts {
    #[inline]
    #[target_feature(enable = "avx2")]
    fn load() -> Self {
        // SAFETY: Each LUT constant has 8 f32 elements, matching _mm256_loadu_ps.
        unsafe {
            Self {
                gx_lo: _mm256_loadu_ps(GX_LO.as_ptr()),
                gx_hi: _mm256_loadu_ps(GX_HI.as_ptr()),
                gy_lo: _mm256_loadu_ps(GY_LO.as_ptr()),
                gy_hi: _mm256_loadu_ps(GY_HI.as_ptr()),
                gz_lo: _mm256_loadu_ps(GZ_LO.as_ptr()),
                gz_hi: _mm256_loadu_ps(GZ_HI.as_ptr()),
                off_x: _mm256_setr_ps(0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0),
                off_y: _mm256_setr_ps(0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, 1.0),
                off_z: _mm256_setr_ps(0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0),
            }
        }
    }
}

#[inline]
#[target_feature(enable = "avx2")]
#[expect(clippy::too_many_arguments)]
fn sample_and_lerp_with_luts(
    perms: &[u8; 260],
    x: i32,
    y: i32,
    z: i32,
    rx: f32,
    ry: f32,
    rz: f32,
    orig_ry: f32,
    luts: &SampleLuts,
) -> f32 {
    let xm = (x & 0xFF) as usize;
    let x0 = i32::from(perms[xm]);
    let x1 = i32::from(perms[xm + 1]);
    let i0 = (x0.wrapping_add(y) & 0xFF) as usize;
    let i1 = (x1.wrapping_add(y) & 0xFF) as usize;
    let z00 = (i32::from(perms[i0]).wrapping_add(z) & 0xFF) as usize;
    let z01 = (i32::from(perms[i0 + 1]).wrapping_add(z) & 0xFF) as usize;
    let z10 = (i32::from(perms[i1]).wrapping_add(z) & 0xFF) as usize;
    let z11 = (i32::from(perms[i1 + 1]).wrapping_add(z) & 0xFF) as usize;
    let h = _mm256_setr_epi32(
        i32::from(perms[z00] & 15),
        i32::from(perms[z10] & 15),
        i32::from(perms[z01] & 15),
        i32::from(perms[z11] & 15),
        i32::from(perms[z00 + 1] & 15),
        i32::from(perms[z10 + 1] & 15),
        i32::from(perms[z01 + 1] & 15),
        i32::from(perms[z11 + 1] & 15),
    );
    let mask = _mm256_castsi256_ps(_mm256_slli_epi32(h, 28));
    let gx = lut16_ps(luts.gx_lo, luts.gx_hi, h, mask);
    let gy = lut16_ps(luts.gy_lo, luts.gy_hi, h, mask);
    let gz = lut16_ps(luts.gz_lo, luts.gz_hi, h, mask);
    let dx = _mm256_sub_ps(_mm256_set1_ps(rx), luts.off_x);
    let dy = _mm256_sub_ps(_mm256_set1_ps(ry), luts.off_y);
    let dz = _mm256_sub_ps(_mm256_set1_ps(rz), luts.off_z);
    let dots = _mm256_add_ps(
        _mm256_add_ps(_mm256_mul_ps(gx, dx), _mm256_mul_ps(gy, dy)),
        _mm256_mul_ps(gz, dz),
    );
    let lo128 = _mm256_castps256_ps128(dots);
    let hi128 = _mm256_extractf128_ps::<1>(dots);
    let lx = lerp_128(
        _mm_set1_ps(smoothstep(rx)),
        _mm_shuffle_ps::<0x88>(lo128, hi128),
        _mm_shuffle_ps::<0xDD>(lo128, hi128),
    );
    let ly = lerp_128(
        _mm_set1_ps(smoothstep(orig_ry)),
        _mm_shuffle_ps::<0x88>(lx, lx),
        _mm_shuffle_ps::<0xDD>(lx, lx),
    );
    lerp(
        smoothstep(rz),
        _mm_cvtss_f32(ly),
        _mm_cvtss_f32(_mm_shuffle_ps::<0x55>(ly, ly)),
    )
}

#[target_feature(enable = "avx2")]
#[expect(clippy::too_many_arguments)]
pub(super) unsafe fn sample_and_lerp_avx2(
    perms: &[u8; 260],
    x: i32,
    y: i32,
    z: i32,
    rx: f32,
    ry: f32,
    rz: f32,
    orig_ry: f32,
) -> f32 {
    let luts = SampleLuts::load();
    sample_and_lerp_with_luts(perms, x, y, z, rx, ry, rz, orig_ry, &luts)
}

#[target_feature(enable = "avx2")]
pub(super) unsafe fn sample_layers_avx2(
    layers: &[Layer<PerlinNoise>],
    x: f64,
    y: f64,
    z: f64,
) -> f32 {
    let luts = SampleLuts::load();
    let mut value = 0.0f32;
    for layer in layers {
        let freq = layer.frequency;
        let wx = wrap(x * freq) + layer.noise.offset_x;
        let wy = wrap(y * freq) + layer.noise.offset_y;
        let wz = wrap(z * freq) + layer.noise.offset_z;
        let (fx, fy, fz) = (floor_to_i32(wx), floor_to_i32(wy), floor_to_i32(wz));
        let (rx, ry, rz) = (
            (wx - f64::from(fx)) as f32,
            (wy - f64::from(fy)) as f32,
            (wz - f64::from(fz)) as f32,
        );
        value += layer.amplitude
            * sample_and_lerp_with_luts(layer.noise.perms(), fx, fy, fz, rx, ry, rz, ry, &luts);
    }
    value
}

#[target_feature(enable = "avx2")]
#[expect(clippy::too_many_lines)]
fn lerp_run_avx2(
    c: &Corners,
    ax_s: f32,
    az_s: f32,
    amp_s: f32,
    y_rel: &[f32],
    y_alpha: &[f32],
    out: &mut [f32],
) {
    let len = out.len().min(y_rel.len()).min(y_alpha.len());
    let mut i = 0;
    if len >= 8 {
        let (ax, az, amp, ones) = (
            _mm256_set1_ps(ax_s),
            _mm256_set1_ps(az_s),
            _mm256_set1_ps(amp_s),
            _mm256_set1_ps(1.0),
        );
        let (d000, d100, d010, d110) = (
            _mm256_set1_ps(c.d000_xz),
            _mm256_set1_ps(c.d100_xz),
            _mm256_set1_ps(c.d010_xz),
            _mm256_set1_ps(c.d110_xz),
        );
        let (d001, d101, d011, d111) = (
            _mm256_set1_ps(c.d001_xz),
            _mm256_set1_ps(c.d101_xz),
            _mm256_set1_ps(c.d011_xz),
            _mm256_set1_ps(c.d111_xz),
        );
        let (g000, g100, g010, g110) = (
            _mm256_set1_ps(c.g000_y),
            _mm256_set1_ps(c.g100_y),
            _mm256_set1_ps(c.g010_y),
            _mm256_set1_ps(c.g110_y),
        );
        let (g001, g101, g011, g111) = (
            _mm256_set1_ps(c.g001_y),
            _mm256_set1_ps(c.g101_y),
            _mm256_set1_ps(c.g011_y),
            _mm256_set1_ps(c.g111_y),
        );
        while i + 8 <= len {
            // SAFETY: Loop condition guarantees i + 8 <= len <= y_rel/y_alpha/out lengths.
            let (ry, ay, dst, cur) = unsafe {
                let dst = out.as_mut_ptr().add(i);
                (
                    _mm256_loadu_ps(y_rel.as_ptr().add(i)),
                    _mm256_loadu_ps(y_alpha.as_ptr().add(i)),
                    dst,
                    _mm256_loadu_ps(dst),
                )
            };
            let ry1 = _mm256_sub_ps(ry, ones);
            let val = lerp3_ps(
                ax,
                ay,
                az,
                _mm256_add_ps(d000, _mm256_mul_ps(g000, ry)),
                _mm256_add_ps(d100, _mm256_mul_ps(g100, ry)),
                _mm256_add_ps(d010, _mm256_mul_ps(g010, ry1)),
                _mm256_add_ps(d110, _mm256_mul_ps(g110, ry1)),
                _mm256_add_ps(d001, _mm256_mul_ps(g001, ry)),
                _mm256_add_ps(d101, _mm256_mul_ps(g101, ry)),
                _mm256_add_ps(d011, _mm256_mul_ps(g011, ry1)),
                _mm256_add_ps(d111, _mm256_mul_ps(g111, ry1)),
            );
            // SAFETY: dst points to 8 valid writable f32 elements in out.
            unsafe { _mm256_storeu_ps(dst, _mm256_add_ps(cur, _mm256_mul_ps(amp, val))) };
            i += 8;
        }
    }
    if i + 4 <= len {
        let (ax, az, amp, ones) = (
            _mm_set1_ps(ax_s),
            _mm_set1_ps(az_s),
            _mm_set1_ps(amp_s),
            _mm_set1_ps(1.0),
        );
        // SAFETY: Condition i + 4 <= len ensures 4-float loads and stores are in bounds.
        let (ry, ay, dst, cur) = unsafe {
            let dst = out.as_mut_ptr().add(i);
            (
                _mm_loadu_ps(y_rel.as_ptr().add(i)),
                _mm_loadu_ps(y_alpha.as_ptr().add(i)),
                dst,
                _mm_loadu_ps(dst),
            )
        };
        let ry1 = _mm_sub_ps(ry, ones);
        let val = lerp3_128(
            ax,
            ay,
            az,
            _mm_add_ps(
                _mm_set1_ps(c.d000_xz),
                _mm_mul_ps(_mm_set1_ps(c.g000_y), ry),
            ),
            _mm_add_ps(
                _mm_set1_ps(c.d100_xz),
                _mm_mul_ps(_mm_set1_ps(c.g100_y), ry),
            ),
            _mm_add_ps(
                _mm_set1_ps(c.d010_xz),
                _mm_mul_ps(_mm_set1_ps(c.g010_y), ry1),
            ),
            _mm_add_ps(
                _mm_set1_ps(c.d110_xz),
                _mm_mul_ps(_mm_set1_ps(c.g110_y), ry1),
            ),
            _mm_add_ps(
                _mm_set1_ps(c.d001_xz),
                _mm_mul_ps(_mm_set1_ps(c.g001_y), ry),
            ),
            _mm_add_ps(
                _mm_set1_ps(c.d101_xz),
                _mm_mul_ps(_mm_set1_ps(c.g101_y), ry),
            ),
            _mm_add_ps(
                _mm_set1_ps(c.d011_xz),
                _mm_mul_ps(_mm_set1_ps(c.g011_y), ry1),
            ),
            _mm_add_ps(
                _mm_set1_ps(c.d111_xz),
                _mm_mul_ps(_mm_set1_ps(c.g111_y), ry1),
            ),
        );
        // SAFETY: dst points to 4 valid writable f32 elements in out.
        unsafe { _mm_storeu_ps(dst, _mm_add_ps(cur, _mm_mul_ps(amp, val))) };
        i += 4;
    }
    while i < len {
        out[i] += amp_s * c.lerp(ax_s, y_alpha[i], az_s, y_rel[i]);
        i += 1;
    }
}

#[target_feature(enable = "avx2")]
#[expect(clippy::too_many_arguments)]
pub(super) unsafe fn add_to_volume_runs_avx2(
    noise: &PerlinNoise,
    buffer: &mut [f32],
    size_x: usize,
    size_y: usize,
    amplitude: f32,
    x_samples: &[(i32, i32, f32, f32)],
    z_samples: &[(i32, f32, f32)],
    runs: &[YRun],
    y_rel: &[f32],
    y_alpha: &[f32],
) {
    let mut xy_buf = StackBuf::<(u8, u8, u8, u8), 128>::new(runs.len());
    let mut corners = Corners::zero();
    for (index_x, &(x0, x1, rx, ax)) in x_samples.iter().enumerate() {
        let xy_runs = xy_buf.init_with(runs.len(), |k| noise.permute_xy(x0, x1, runs[k].floor_y));
        for (index_z, &(fz, rz, az)) in z_samples.iter().enumerate() {
            let col_start = (index_z * size_x + index_x) * size_y;
            let col = &mut buffer[col_start..col_start + size_y];
            for (run, &(xy00, xy01, xy10, xy11)) in runs.iter().zip(xy_runs.iter()) {
                let (s, e) = (run.start as usize, run.end as usize);
                noise.corners_from_xy(xy00, xy01, xy10, xy11, fz, rx, rz, &mut corners);
                lerp_run_avx2(
                    &corners,
                    ax,
                    az,
                    amplitude,
                    &y_rel[s..e],
                    &y_alpha[s..e],
                    &mut col[s..e],
                );
            }
        }
    }
}

#[derive(Clone, Copy)]
struct GatherLuts {
    xz00_lo: __m256,
    xz00_hi: __m256,
    xz10_lo: __m256,
    xz10_hi: __m256,
    xz01_lo: __m256,
    xz01_hi: __m256,
    xz11_lo: __m256,
    xz11_hi: __m256,
    gy_lo: __m256,
    gy_hi: __m256,
}

#[inline]
#[target_feature(enable = "avx2")]
#[expect(clippy::too_many_arguments)]
unsafe fn gather_eval_8(
    perms_ptr: *const i32,
    xy: [&[u8]; 4],
    offset: usize,
    fz_v: __m256i,
    ax: __m256,
    ay: __m256,
    az: __m256,
    ry: __m256,
    luts: &GatherLuts,
) -> __m256 {
    let (mask_ff, mask_0f, ones) = (
        _mm256_set1_epi32(0xFF),
        _mm256_set1_epi32(0x0F),
        _mm256_set1_ps(1.0),
    );
    // SAFETY: Caller guarantees offset + 8 <= xy[k].len(); masked indices 0..=255 fit in perms[260].
    let [r00, r01, r10, r11] = unsafe {
        xy.map(|buf| {
            let idx = _mm256_and_si256(
                _mm256_add_epi32(
                    _mm256_cvtepu8_epi32(_mm_loadl_epi64(buf.as_ptr().add(offset).cast())),
                    fz_v,
                ),
                mask_ff,
            );
            _mm256_i32gather_epi32::<1>(perms_ptr, idx)
        })
    };
    let ry1 = _mm256_sub_ps(ry, ones);
    let (gyl, gyh) = (luts.gy_lo, luts.gy_hi);
    let d000 = dot_corner(
        luts.xz00_lo,
        luts.xz00_hi,
        gyl,
        gyh,
        _mm256_and_si256(r00, mask_0f),
        ry,
    );
    let d100 = dot_corner(
        luts.xz10_lo,
        luts.xz10_hi,
        gyl,
        gyh,
        _mm256_and_si256(r10, mask_0f),
        ry,
    );
    let d010 = dot_corner(
        luts.xz00_lo,
        luts.xz00_hi,
        gyl,
        gyh,
        _mm256_and_si256(r01, mask_0f),
        ry1,
    );
    let d110 = dot_corner(
        luts.xz10_lo,
        luts.xz10_hi,
        gyl,
        gyh,
        _mm256_and_si256(r11, mask_0f),
        ry1,
    );
    let d001 = dot_corner(
        luts.xz01_lo,
        luts.xz01_hi,
        gyl,
        gyh,
        _mm256_and_si256(_mm256_srli_epi32::<8>(r00), mask_0f),
        ry,
    );
    let d101 = dot_corner(
        luts.xz11_lo,
        luts.xz11_hi,
        gyl,
        gyh,
        _mm256_and_si256(_mm256_srli_epi32::<8>(r10), mask_0f),
        ry,
    );
    let d011 = dot_corner(
        luts.xz01_lo,
        luts.xz01_hi,
        gyl,
        gyh,
        _mm256_and_si256(_mm256_srli_epi32::<8>(r01), mask_0f),
        ry1,
    );
    let d111 = dot_corner(
        luts.xz11_lo,
        luts.xz11_hi,
        gyl,
        gyh,
        _mm256_and_si256(_mm256_srli_epi32::<8>(r11), mask_0f),
        ry1,
    );
    lerp3_ps(ax, ay, az, d000, d100, d010, d110, d001, d101, d011, d111)
}

#[target_feature(enable = "avx2")]
#[expect(clippy::too_many_arguments, clippy::too_many_lines)]
pub(super) unsafe fn add_to_volume_gather_avx2(
    noise: &PerlinNoise,
    buffer: &mut [f32],
    size_x: usize,
    size_y: usize,
    amplitude: f32,
    x_samples: &[(i32, i32, f32, f32)],
    z_samples: &[(i32, f32, f32)],
    y_floor: &[i32],
    y_rel: &[f32],
    y_alpha: &[f32],
) {
    assert!(y_floor.len() >= size_y && y_rel.len() >= size_y && y_alpha.len() >= size_y);
    let padded_y = size_y.next_multiple_of(8);
    let mut b00 = StackBuf::<u8, 128>::new(padded_y);
    let mut b01 = StackBuf::<u8, 128>::new(padded_y);
    let mut b10 = StackBuf::<u8, 128>::new(padded_y);
    let mut b11 = StackBuf::<u8, 128>::new(padded_y);
    // SAFETY: Each LUT constant has 8 f32 elements, matching _mm256_loadu_ps.
    let (gx_lo, gx_hi, gy_lo, gy_hi, gz_lo, gz_hi) = unsafe {
        (
            _mm256_loadu_ps(GX_LO.as_ptr()),
            _mm256_loadu_ps(GX_HI.as_ptr()),
            _mm256_loadu_ps(GY_LO.as_ptr()),
            _mm256_loadu_ps(GY_HI.as_ptr()),
            _mm256_loadu_ps(GZ_LO.as_ptr()),
            _mm256_loadu_ps(GZ_HI.as_ptr()),
        )
    };
    let (amp, perms_ptr) = (_mm256_set1_ps(amplitude), noise.perms_ptr());
    let mut corners = Corners::zero();

    for (index_x, &(x0, x1, rx, ax_s)) in x_samples.iter().enumerate() {
        let (xy00, xy01, xy10, xy11) = (
            b00.uninit_slice(padded_y),
            b01.uninit_slice(padded_y),
            b10.uninit_slice(padded_y),
            b11.uninit_slice(padded_y),
        );
        for k in 0..size_y {
            let (a, b, c, d) = noise.permute_xy(x0, x1, y_floor[k]);
            xy00[k].write(a);
            xy01[k].write(b);
            xy10[k].write(c);
            xy11[k].write(d);
        }
        for k in size_y..padded_y {
            xy00[k].write(0);
            xy01[k].write(0);
            xy10[k].write(0);
            xy11[k].write(0);
        }
        // SAFETY: All 0..padded_y slots were written above.
        let (xy00, xy01, xy10, xy11) = unsafe {
            (
                b00.assume_init(padded_y),
                b01.assume_init(padded_y),
                b10.assume_init(padded_y),
                b11.assume_init(padded_y),
            )
        };
        let xy = [xy00, xy01, xy10, xy11];
        let ax = _mm256_set1_ps(ax_s);
        let (rx0, rx1) = (_mm256_set1_ps(rx), _mm256_set1_ps(rx - 1.0));
        let (gx0_lo, gx0_hi) = (_mm256_mul_ps(gx_lo, rx0), _mm256_mul_ps(gx_hi, rx0));
        let (gx1_lo, gx1_hi) = (_mm256_mul_ps(gx_lo, rx1), _mm256_mul_ps(gx_hi, rx1));
        for (index_z, &(fz, rz, az_s)) in z_samples.iter().enumerate() {
            let az = _mm256_set1_ps(az_s);
            let (rz0, rz1) = (_mm256_set1_ps(rz), _mm256_set1_ps(rz - 1.0));
            let (gz0_lo, gz0_hi) = (_mm256_mul_ps(gz_lo, rz0), _mm256_mul_ps(gz_hi, rz0));
            let (gz1_lo, gz1_hi) = (_mm256_mul_ps(gz_lo, rz1), _mm256_mul_ps(gz_hi, rz1));
            let luts = GatherLuts {
                xz00_lo: _mm256_add_ps(gx0_lo, gz0_lo),
                xz00_hi: _mm256_add_ps(gx0_hi, gz0_hi),
                xz10_lo: _mm256_add_ps(gx1_lo, gz0_lo),
                xz10_hi: _mm256_add_ps(gx1_hi, gz0_hi),
                xz01_lo: _mm256_add_ps(gx0_lo, gz1_lo),
                xz01_hi: _mm256_add_ps(gx0_hi, gz1_hi),
                xz11_lo: _mm256_add_ps(gx1_lo, gz1_lo),
                xz11_hi: _mm256_add_ps(gx1_hi, gz1_hi),
                gy_lo,
                gy_hi,
            };
            let fz_v = _mm256_set1_epi32(fz);
            let col_start = (index_z * size_x + index_x) * size_y;
            let col = &mut buffer[col_start..col_start + size_y];
            let mut i = 0;
            while i + 8 <= size_y {
                // SAFETY: i + 8 <= size_y <= y_rel/y_alpha/col/xy* lengths.
                let (dst, cur, val) = unsafe {
                    let dst = col.as_mut_ptr().add(i);
                    let ry = _mm256_loadu_ps(y_rel.as_ptr().add(i));
                    let ay = _mm256_loadu_ps(y_alpha.as_ptr().add(i));
                    let val = gather_eval_8(perms_ptr, xy, i, fz_v, ax, ay, az, ry, &luts);
                    (dst, _mm256_loadu_ps(dst), val)
                };
                // SAFETY: dst points to 8 valid writable f32 elements in col.
                unsafe { _mm256_storeu_ps(dst, _mm256_add_ps(cur, _mm256_mul_ps(amp, val))) };
                i += 8;
            }
            let rem = size_y - i;
            if rem >= 4 {
                let mut ry_pad = [0.0f32; 8];
                let mut ay_pad = [0.0f32; 8];
                ry_pad[..rem].copy_from_slice(&y_rel[i..size_y]);
                ay_pad[..rem].copy_from_slice(&y_alpha[i..size_y]);
                // SAFETY: xy* are padded to next_multiple_of(8) so i + 8 <= padded_y; ry_pad/ay_pad have 8 elements.
                let val = unsafe {
                    let ry = _mm256_loadu_ps(ry_pad.as_ptr());
                    let ay = _mm256_loadu_ps(ay_pad.as_ptr());
                    _mm256_mul_ps(
                        amp,
                        gather_eval_8(perms_ptr, xy, i, fz_v, ax, ay, az, ry, &luts),
                    )
                };
                let mut out_pad = [0.0f32; 8];
                // SAFETY: out_pad has 8 f32 elements.
                unsafe { _mm256_storeu_ps(out_pad.as_mut_ptr(), val) };
                for k in 0..rem {
                    col[i + k] += out_pad[k];
                }
            } else {
                let mut last_fy = i32::MIN;
                while i < size_y {
                    let fy = y_floor[i];
                    if fy != last_fy {
                        noise.corners_from_xy(
                            xy00[i],
                            xy01[i],
                            xy10[i],
                            xy11[i],
                            fz,
                            rx,
                            rz,
                            &mut corners,
                        );
                        last_fy = fy;
                    }
                    col[i] += amplitude * corners.lerp(ax_s, y_alpha[i], az_s, y_rel[i]);
                    i += 1;
                }
            }
        }
    }
}
