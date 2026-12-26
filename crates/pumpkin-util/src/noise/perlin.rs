use std::mem::MaybeUninit;

use super::volume::DensityVolume;
use crate::{
    math::{floor_to_i32, lerp3, smoothstep},
    random::{RandomDeriverImpl, RandomImpl},
};

pub(super) enum StackBuf<T: Copy, const N: usize> {
    Stack([MaybeUninit<T>; N]),
    Heap(Vec<MaybeUninit<T>>),
}

impl<T: Copy, const N: usize> StackBuf<T, N> {
    #[inline]
    pub(super) fn new(len: usize) -> Self {
        if len <= N {
            Self::Stack([const { MaybeUninit::uninit() }; N])
        } else {
            Self::Heap(vec![MaybeUninit::uninit(); len])
        }
    }

    #[inline]
    pub(super) fn uninit_slice(&mut self, len: usize) -> &mut [MaybeUninit<T>] {
        match self {
            Self::Stack(arr) => &mut arr[..len],
            Self::Heap(v) => &mut v[..len],
        }
    }

    #[inline]
    pub(super) const unsafe fn assume_init(&self, len: usize) -> &[T] {
        let ptr = match self {
            Self::Stack(arr) => arr.as_ptr().cast::<T>(),
            Self::Heap(v) => v.as_ptr().cast::<T>(),
        };
        // SAFETY: Caller guarantees len is within capacity and the first `len` slots are initialized.
        unsafe { std::slice::from_raw_parts(ptr, len) }
    }

    #[inline]
    pub(super) fn init_with(&mut self, len: usize, mut f: impl FnMut(usize) -> T) -> &[T] {
        let slots = self.uninit_slice(len);
        for (i, slot) in slots.iter_mut().enumerate() {
            slot.write(f(i));
        }
        // SAFETY: Every slot in 0..len was just initialized above.
        unsafe { self.assume_init(len) }
    }
}

const GRADIENTS: [[f32; 4]; 16] = [
    [1.0, 1.0, 0.0, 0.0],
    [-1.0, 1.0, 0.0, 0.0],
    [1.0, -1.0, 0.0, 0.0],
    [-1.0, -1.0, 0.0, 0.0],
    [1.0, 0.0, 1.0, 0.0],
    [-1.0, 0.0, 1.0, 0.0],
    [1.0, 0.0, -1.0, 0.0],
    [-1.0, 0.0, -1.0, 0.0],
    [0.0, 1.0, 1.0, 0.0],
    [0.0, -1.0, 1.0, 0.0],
    [0.0, 1.0, -1.0, 0.0],
    [0.0, -1.0, -1.0, 0.0],
    [1.0, 1.0, 0.0, 0.0],
    [0.0, -1.0, 1.0, 0.0],
    [-1.0, 1.0, 0.0, 0.0],
    [0.0, -1.0, -1.0, 0.0],
];

const ROUND_OFF: f64 = 33_554_432.0;
const HALF_ROUND_OFF: f64 = f64::from_bits(0x416F_FFFF_FFFF_FFFF);
const NOISE_OFFSET_SCALE: f64 = 256.0;
const SHIFT_UP_EPSILON: f64 = 1.0E-7f32 as f64;
const STANDARD_DEVIATION: f64 = 0.270_224_783_124_521_1;
const TARGET_DEVIATION: f64 = 0.333_333_333_333_333_3;
const INPUT_FACTOR: f64 = 1.018_126_888_217_522_7;
const PERSISTENCE: f64 = 0.5;
const LACUNARITY: f64 = 2.0;

pub trait Noise {
    fn get(&self, x: f64, y: f64, z: f64) -> f32;

    fn add_to_volume(
        &self,
        buffer: &mut [f32],
        volume: &DensityVolume,
        xz_scale: f64,
        y_scale: f64,
        amplitude: f32,
    );
}

#[inline]
fn grad_dot(hash: u8, x: f32, y: f32, z: f32) -> f32 {
    let g = &GRADIENTS[(hash & 15) as usize];
    g[0] * x + g[1] * y + g[2] * z
}

#[inline]
fn grad_dot_xz(g: &[f32; 4], x: f32, z: f32) -> f32 {
    g[0] * x + g[2] * z
}

#[inline]
#[must_use]
pub fn wrap(x: f64) -> f64 {
    if (-HALF_ROUND_OFF..HALF_ROUND_OFF).contains(&x) {
        x
    } else {
        x - (x / ROUND_OFF + 0.5).floor() * ROUND_OFF
    }
}

#[derive(Clone, Copy)]
pub(super) struct YRun {
    pub floor_y: i32,
    pub start: u16,
    pub end: u16,
}

#[derive(Clone)]
pub struct PerlinNoise {
    // 256 bytes plus 4 wrapped tail bytes (perms[256..260] == perms[0..4]) for adjacent loads and AVX2 gathers.
    perms: [u8; 260],
    pub offset_x: f64,
    pub offset_y: f64,
    pub offset_z: f64,
}

pub(super) struct Corners {
    pub d000_xz: f32,
    pub d100_xz: f32,
    pub d010_xz: f32,
    pub d110_xz: f32,
    pub d001_xz: f32,
    pub d101_xz: f32,
    pub d011_xz: f32,
    pub d111_xz: f32,
    pub g000_y: f32,
    pub g100_y: f32,
    pub g010_y: f32,
    pub g110_y: f32,
    pub g001_y: f32,
    pub g101_y: f32,
    pub g011_y: f32,
    pub g111_y: f32,
}

impl Corners {
    pub(super) const fn zero() -> Self {
        Self {
            d000_xz: 0.0,
            d100_xz: 0.0,
            d010_xz: 0.0,
            d110_xz: 0.0,
            d001_xz: 0.0,
            d101_xz: 0.0,
            d011_xz: 0.0,
            d111_xz: 0.0,
            g000_y: 0.0,
            g100_y: 0.0,
            g010_y: 0.0,
            g110_y: 0.0,
            g001_y: 0.0,
            g101_y: 0.0,
            g011_y: 0.0,
            g111_y: 0.0,
        }
    }

    #[inline]
    pub(super) fn lerp(&self, alpha_x: f32, alpha_y: f32, alpha_z: f32, relative_y: f32) -> f32 {
        lerp3(
            alpha_x,
            alpha_y,
            alpha_z,
            self.d000_xz + self.g000_y * relative_y,
            self.d100_xz + self.g100_y * relative_y,
            self.d010_xz + self.g010_y * (relative_y - 1.0),
            self.d110_xz + self.g110_y * (relative_y - 1.0),
            self.d001_xz + self.g001_y * relative_y,
            self.d101_xz + self.g101_y * relative_y,
            self.d011_xz + self.g011_y * (relative_y - 1.0),
            self.d111_xz + self.g111_y * (relative_y - 1.0),
        )
    }
}

impl PerlinNoise {
    pub fn new(random: &mut impl RandomImpl) -> Self {
        let offset_x = random.next_f64() * NOISE_OFFSET_SCALE;
        let offset_y = random.next_f64() * NOISE_OFFSET_SCALE;
        let offset_z = random.next_f64() * NOISE_OFFSET_SCALE;
        let mut perms = [0u8; 260];
        for (i, perm) in perms[..256].iter_mut().enumerate() {
            *perm = i as u8;
        }
        for i in 0..256 {
            let offset = random.next_bounded_i32((256 - i) as i32) as usize;
            perms.swap(i, offset + i);
        }
        perms[256] = perms[0];
        perms[257] = perms[1];
        perms[258] = perms[2];
        perms[259] = perms[3];
        Self {
            perms,
            offset_x,
            offset_y,
            offset_z,
        }
    }

    #[cfg(target_arch = "x86_64")]
    #[inline]
    pub(super) const fn perms(&self) -> &[u8; 260] {
        &self.perms
    }

    #[cfg(target_arch = "x86_64")]
    #[inline]
    pub(super) const fn perms_ptr(&self) -> *const i32 {
        self.perms.as_ptr().cast()
    }

    #[inline]
    pub(super) const fn permute_xy(&self, x0: i32, x1: i32, floor_y: i32) -> (u8, u8, u8, u8) {
        let i0 = (x0.wrapping_add(floor_y) & 0xFF) as usize;
        let i1 = (x1.wrapping_add(floor_y) & 0xFF) as usize;
        (
            self.perms[i0],
            self.perms[i0 + 1],
            self.perms[i1],
            self.perms[i1 + 1],
        )
    }

    #[expect(clippy::too_many_arguments)]
    fn sample_and_lerp_scalar(
        &self,
        x: i32,
        y: i32,
        z: i32,
        rx: f32,
        ry: f32,
        rz: f32,
        orig_ry: f32,
    ) -> f32 {
        let xm = (x & 0xFF) as usize;
        let (x0, x1) = (i32::from(self.perms[xm]), i32::from(self.perms[xm + 1]));
        let (i0, i1) = (
            (x0.wrapping_add(y) & 0xFF) as usize,
            (x1.wrapping_add(y) & 0xFF) as usize,
        );
        let z00 = (i32::from(self.perms[i0]).wrapping_add(z) & 0xFF) as usize;
        let z01 = (i32::from(self.perms[i0 + 1]).wrapping_add(z) & 0xFF) as usize;
        let z10 = (i32::from(self.perms[i1]).wrapping_add(z) & 0xFF) as usize;
        let z11 = (i32::from(self.perms[i1 + 1]).wrapping_add(z) & 0xFF) as usize;
        lerp3(
            smoothstep(rx),
            smoothstep(orig_ry),
            smoothstep(rz),
            grad_dot(self.perms[z00], rx, ry, rz),
            grad_dot(self.perms[z10], rx - 1.0, ry, rz),
            grad_dot(self.perms[z01], rx, ry - 1.0, rz),
            grad_dot(self.perms[z11], rx - 1.0, ry - 1.0, rz),
            grad_dot(self.perms[z00 + 1], rx, ry, rz - 1.0),
            grad_dot(self.perms[z10 + 1], rx - 1.0, ry, rz - 1.0),
            grad_dot(self.perms[z01 + 1], rx, ry - 1.0, rz - 1.0),
            grad_dot(self.perms[z11 + 1], rx - 1.0, ry - 1.0, rz - 1.0),
        )
    }

    #[inline]
    #[expect(clippy::too_many_arguments)]
    fn sample_and_lerp(
        &self,
        x: i32,
        y: i32,
        z: i32,
        rx: f32,
        ry: f32,
        rz: f32,
        orig_ry: f32,
    ) -> f32 {
        #[cfg(target_arch = "x86_64")]
        if std::arch::is_x86_feature_detected!("avx2") {
            // SAFETY: is_x86_feature_detected!("avx2") verified AVX2 support.
            return unsafe {
                super::perlin_avx2::sample_and_lerp_avx2(&self.perms, x, y, z, rx, ry, rz, orig_ry)
            };
        }
        self.sample_and_lerp_scalar(x, y, z, rx, ry, rz, orig_ry)
    }

    #[inline]
    #[expect(clippy::too_many_arguments)]
    pub(super) fn corners_from_xy(
        &self,
        xy00: u8,
        xy01: u8,
        xy10: u8,
        xy11: u8,
        fz: i32,
        rx: f32,
        rz: f32,
        c: &mut Corners,
    ) {
        let z00 = (i32::from(xy00).wrapping_add(fz) & 0xFF) as usize;
        let z10 = (i32::from(xy10).wrapping_add(fz) & 0xFF) as usize;
        let z01 = (i32::from(xy01).wrapping_add(fz) & 0xFF) as usize;
        let z11 = (i32::from(xy11).wrapping_add(fz) & 0xFF) as usize;
        let (rx1, rz1) = (rx - 1.0, rz - 1.0);
        let g = &GRADIENTS[(self.perms[z00] & 15) as usize];
        c.d000_xz = grad_dot_xz(g, rx, rz);
        c.g000_y = g[1];
        let g = &GRADIENTS[(self.perms[z00 + 1] & 15) as usize];
        c.d001_xz = grad_dot_xz(g, rx, rz1);
        c.g001_y = g[1];
        let g = &GRADIENTS[(self.perms[z10] & 15) as usize];
        c.d100_xz = grad_dot_xz(g, rx1, rz);
        c.g100_y = g[1];
        let g = &GRADIENTS[(self.perms[z10 + 1] & 15) as usize];
        c.d101_xz = grad_dot_xz(g, rx1, rz1);
        c.g101_y = g[1];
        let g = &GRADIENTS[(self.perms[z01] & 15) as usize];
        c.d010_xz = grad_dot_xz(g, rx, rz);
        c.g010_y = g[1];
        let g = &GRADIENTS[(self.perms[z01 + 1] & 15) as usize];
        c.d011_xz = grad_dot_xz(g, rx, rz1);
        c.g011_y = g[1];
        let g = &GRADIENTS[(self.perms[z11] & 15) as usize];
        c.d110_xz = grad_dot_xz(g, rx1, rz);
        c.g110_y = g[1];
        let g = &GRADIENTS[(self.perms[z11 + 1] & 15) as usize];
        c.d111_xz = grad_dot_xz(g, rx1, rz1);
        c.g111_y = g[1];
    }

    #[inline]
    fn sample_x(&self, volume: &DensityVolume, xz_scale: f64, i: usize) -> (i32, i32, f32, f32) {
        let x = wrap(f64::from(volume.block_x(i)) * xz_scale) + self.offset_x;
        let fx = floor_to_i32(x);
        let rx = (x - f64::from(fx)) as f32;
        let xm = (fx & 0xFF) as usize;
        (
            i32::from(self.perms[xm]),
            i32::from(self.perms[xm + 1]),
            rx,
            smoothstep(rx),
        )
    }

    #[inline]
    fn sample_z(&self, volume: &DensityVolume, xz_scale: f64, i: usize) -> (i32, f32, f32) {
        let z = wrap(f64::from(volume.block_z(i)) * xz_scale) + self.offset_z;
        let fz = floor_to_i32(z);
        let rz = (z - f64::from(fz)) as f32;
        (fz, rz, smoothstep(rz))
    }

    #[expect(clippy::too_many_arguments)]
    fn add_to_volume_scalar_runs(
        &self,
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
        for (ix, &(x0, x1, rx, ax)) in x_samples.iter().enumerate() {
            let xy_runs =
                xy_buf.init_with(runs.len(), |k| self.permute_xy(x0, x1, runs[k].floor_y));
            for (gz, &(fz, rz, az)) in z_samples.iter().enumerate() {
                let col = &mut buffer[(gz * size_x + ix) * size_y..(gz * size_x + ix + 1) * size_y];
                for (run, &(xy00, xy01, xy10, xy11)) in runs.iter().zip(xy_runs.iter()) {
                    self.corners_from_xy(xy00, xy01, xy10, xy11, fz, rx, rz, &mut corners);
                    for i in run.start as usize..run.end as usize {
                        col[i] += amplitude * corners.lerp(ax, y_alpha[i], az, y_rel[i]);
                    }
                }
            }
        }
    }

    #[expect(clippy::too_many_arguments)]
    fn add_to_volume_with_y(
        &self,
        buffer: &mut [f32],
        volume: &DensityVolume,
        xz_scale: f64,
        amplitude: f32,
        x_samples: &[(i32, i32, f32, f32)],
        y_floor: &[i32],
        y_rel: &[f32],
        y_alpha: &[f32],
    ) {
        let size_y = volume.size_y;
        if size_y == 0 || volume.size_x == 0 || volume.size_z == 0 {
            return;
        }
        let mut z_buf = StackBuf::<(i32, f32, f32), 32>::new(volume.size_z);
        let z_samples = z_buf.init_with(volume.size_z, |i| self.sample_z(volume, xz_scale, i));

        if u16::try_from(size_y).is_ok() {
            let mut run_buf = StackBuf::<YRun, 128>::new(size_y);
            let run_slots = run_buf.uninit_slice(size_y);
            let mut run_count = 0usize;
            let mut start = 0usize;
            while start < size_y {
                let fy = y_floor[start];
                let mut end = start + 1;
                while end < size_y && y_floor[end] == fy {
                    end += 1;
                }
                run_slots[run_count].write(YRun {
                    floor_y: fy,
                    start: start as u16,
                    end: end as u16,
                });
                run_count += 1;
                start = end;
            }
            // SAFETY: First `run_count` slots of `run_buf` were written above.
            let runs = unsafe { run_buf.assume_init(run_count) };
            #[cfg(target_arch = "x86_64")]
            if size_y >= 8 && std::arch::is_x86_feature_detected!("avx2") {
                if runs.len() * 4 <= size_y {
                    // SAFETY: is_x86_feature_detected!("avx2") verified AVX2 support.
                    #[expect(clippy::semicolon_if_nothing_returned)]
                    unsafe {
                        super::perlin_avx2::add_to_volume_runs_avx2(
                            self,
                            buffer,
                            volume.size_x,
                            size_y,
                            amplitude,
                            x_samples,
                            z_samples,
                            runs,
                            y_rel,
                            y_alpha,
                        )
                    };
                    return;
                }
                // SAFETY: is_x86_feature_detected!("avx2") verified AVX2 support.
                #[expect(clippy::semicolon_if_nothing_returned)]
                unsafe {
                    super::perlin_avx2::add_to_volume_gather_avx2(
                        self,
                        buffer,
                        volume.size_x,
                        size_y,
                        amplitude,
                        x_samples,
                        z_samples,
                        y_floor,
                        y_rel,
                        y_alpha,
                    )
                };
                return;
            }
            self.add_to_volume_scalar_runs(
                buffer,
                volume.size_x,
                size_y,
                amplitude,
                x_samples,
                z_samples,
                runs,
                y_rel,
                y_alpha,
            );
            return;
        }
        let mut corners = Corners::zero();
        let mut index = 0;
        for &(fz, rz, az) in z_samples {
            for &(x0, x1, rx, ax) in x_samples {
                let mut last_fy = i32::MIN;
                for i in 0..size_y {
                    let fy = y_floor[i];
                    if last_fy != fy {
                        let (xy00, xy01, xy10, xy11) = self.permute_xy(x0, x1, fy);
                        self.corners_from_xy(xy00, xy01, xy10, xy11, fz, rx, rz, &mut corners);
                        last_fy = fy;
                    }
                    buffer[index] += amplitude * corners.lerp(ax, y_alpha[i], az, y_rel[i]);
                    index += 1;
                }
            }
        }
    }
}

impl Noise for PerlinNoise {
    fn get(&self, x: f64, y: f64, z: f64) -> f32 {
        let (x, y, z) = (
            wrap(x) + self.offset_x,
            wrap(y) + self.offset_y,
            wrap(z) + self.offset_z,
        );
        let (fx, fy, fz) = (floor_to_i32(x), floor_to_i32(y), floor_to_i32(z));
        let (rx, ry, rz) = (
            (x - f64::from(fx)) as f32,
            (y - f64::from(fy)) as f32,
            (z - f64::from(fz)) as f32,
        );
        self.sample_and_lerp(fx, fy, fz, rx, ry, rz, ry)
    }

    fn add_to_volume(
        &self,
        buffer: &mut [f32],
        volume: &DensityVolume,
        xz_scale: f64,
        y_scale: f64,
        amplitude: f32,
    ) {
        if volume.size_y == 0 || volume.size_x == 0 || volume.size_z == 0 {
            return;
        }
        let mut x_buf = StackBuf::<(i32, i32, f32, f32), 32>::new(volume.size_x);
        let x_samples = x_buf.init_with(volume.size_x, |i| self.sample_x(volume, xz_scale, i));
        if y_scale == 0.0 || volume.size_y == 1 {
            let y = if y_scale == 0.0 {
                self.offset_y
            } else {
                wrap(f64::from(volume.block_y(0)) * y_scale) + self.offset_y
            };
            let fy = floor_to_i32(y);
            let ry = (y - f64::from(fy)) as f32;
            let ay = smoothstep(ry);
            let mut xy_buf = StackBuf::<(u8, u8, u8, u8), 32>::new(volume.size_x);
            let xy_x = xy_buf.init_with(volume.size_x, |i| {
                self.permute_xy(x_samples[i].0, x_samples[i].1, fy)
            });
            let mut corners = Corners::zero();
            let mut index = 0;
            for gz in 0..volume.size_z {
                let (fz, rz, az) = self.sample_z(volume, xz_scale, gz);
                for (&(_, _, rx, ax), &(xy00, xy01, xy10, xy11)) in
                    x_samples.iter().zip(xy_x.iter())
                {
                    self.corners_from_xy(xy00, xy01, xy10, xy11, fz, rx, rz, &mut corners);
                    let val = amplitude * corners.lerp(ax, ay, az, ry);
                    if volume.size_y == 1 {
                        buffer[index] += val;
                        index += 1;
                    } else {
                        for out in &mut buffer[index..index + volume.size_y] {
                            *out += val;
                        }
                        index += volume.size_y;
                    }
                }
            }
            return;
        }
        let size_y = volume.size_y;
        let mut fy_buf = StackBuf::<i32, 128>::new(size_y);
        let mut ry_buf = StackBuf::<f32, 128>::new(size_y);
        let mut ay_buf = StackBuf::<f32, 128>::new(size_y);
        let (fy_s, ry_s, ay_s) = (
            fy_buf.uninit_slice(size_y),
            ry_buf.uninit_slice(size_y),
            ay_buf.uninit_slice(size_y),
        );
        for gy in 0..size_y {
            let y = wrap(f64::from(volume.block_y(gy)) * y_scale) + self.offset_y;
            let fy = floor_to_i32(y);
            let ry = (y - f64::from(fy)) as f32;
            fy_s[gy].write(fy);
            ry_s[gy].write(ry);
            ay_s[gy].write(smoothstep(ry));
        }
        // SAFETY: All 0..size_y slots of fy_buf/ry_buf/ay_buf were written above.
        let (y_floor, y_rel, y_alpha) = unsafe {
            (
                fy_buf.assume_init(size_y),
                ry_buf.assume_init(size_y),
                ay_buf.assume_init(size_y),
            )
        };
        self.add_to_volume_with_y(
            buffer, volume, xz_scale, amplitude, x_samples, y_floor, y_rel, y_alpha,
        );
    }
}

#[derive(Clone)]
pub struct SmearedPerlinNoise {
    noise: PerlinNoise,
    fudge_y_scale: f64,
}

impl SmearedPerlinNoise {
    pub fn new(random: &mut impl RandomImpl, fudge_y_scale: f64) -> Self {
        Self {
            noise: PerlinNoise::new(random),
            fudge_y_scale,
        }
    }

    #[inline]
    fn compute_fudge_y(&self, original_y: f64, relative_y: f64) -> f64 {
        let fudge_limit = if original_y >= 0.0 && original_y < relative_y {
            original_y
        } else {
            relative_y
        };
        f64::from(floor_to_i32(
            fudge_limit / self.fudge_y_scale + SHIFT_UP_EPSILON,
        )) * self.fudge_y_scale
    }
}

impl Noise for SmearedPerlinNoise {
    fn get(&self, x: f64, original_y: f64, z: f64) -> f32 {
        let (x, y, z) = (
            wrap(x) + self.noise.offset_x,
            wrap(original_y) + self.noise.offset_y,
            wrap(z) + self.noise.offset_z,
        );
        let (fx, fy, fz) = (floor_to_i32(x), floor_to_i32(y), floor_to_i32(z));
        let (rx, ry, rz) = (
            (x - f64::from(fx)) as f32,
            y - f64::from(fy),
            (z - f64::from(fz)) as f32,
        );
        let fudged = (ry - self.compute_fudge_y(original_y, ry)) as f32;
        self.noise
            .sample_and_lerp(fx, fy, fz, rx, fudged, rz, ry as f32)
    }

    fn add_to_volume(
        &self,
        buffer: &mut [f32],
        volume: &DensityVolume,
        xz_scale: f64,
        y_scale: f64,
        amplitude: f32,
    ) {
        if volume.size_y == 0 || volume.size_x == 0 || volume.size_z == 0 {
            return;
        }
        let mut x_buf = StackBuf::<(i32, i32, f32, f32), 32>::new(volume.size_x);
        let x_samples =
            x_buf.init_with(volume.size_x, |i| self.noise.sample_x(volume, xz_scale, i));
        let size_y = volume.size_y;
        let mut fy_buf = StackBuf::<i32, 128>::new(size_y);
        let mut ry_buf = StackBuf::<f32, 128>::new(size_y);
        let mut ay_buf = StackBuf::<f32, 128>::new(size_y);
        let (fy_s, ry_s, ay_s) = (
            fy_buf.uninit_slice(size_y),
            ry_buf.uninit_slice(size_y),
            ay_buf.uninit_slice(size_y),
        );
        for gy in 0..size_y {
            let orig_y = f64::from(volume.block_y(gy)) * y_scale;
            let y = wrap(orig_y) + self.noise.offset_y;
            let fy = floor_to_i32(y);
            let ry = y - f64::from(fy);
            fy_s[gy].write(fy);
            ry_s[gy].write((ry - self.compute_fudge_y(orig_y, ry)) as f32);
            ay_s[gy].write(smoothstep(ry as f32));
        }
        // SAFETY: All 0..size_y slots of fy_buf/ry_buf/ay_buf were written above.
        let (y_floor, y_rel, y_alpha) = unsafe {
            (
                fy_buf.assume_init(size_y),
                ry_buf.assume_init(size_y),
                ay_buf.assume_init(size_y),
            )
        };
        self.noise.add_to_volume_with_y(
            buffer, volume, xz_scale, amplitude, x_samples, y_floor, y_rel, y_alpha,
        );
    }
}

pub struct Layer<N> {
    pub noise: N,
    pub frequency: f64,
    pub amplitude: f32,
}

pub struct NoiseStack<N> {
    pub layers: Box<[Layer<N>]>,
}

impl<N: Noise> NoiseStack<N> {
    #[must_use]
    pub fn new(layers: Vec<Layer<N>>) -> Self {
        Self {
            layers: layers.into_boxed_slice(),
        }
    }
}

impl<N: Noise> Noise for NoiseStack<N> {
    fn get(&self, x: f64, y: f64, z: f64) -> f32 {
        let mut value = 0.0f32;
        for layer in &self.layers {
            let frequency = layer.frequency;
            value += layer.amplitude * layer.noise.get(x * frequency, y * frequency, z * frequency);
        }
        value
    }

    fn add_to_volume(
        &self,
        buffer: &mut [f32],
        volume: &DensityVolume,
        xz_scale: f64,
        y_scale: f64,
        amplitude: f32,
    ) {
        if volume.size_x == 0 || volume.size_y == 0 || volume.size_z == 0 {
            return;
        }
        if y_scale == 0.0
            && volume.size_y > 1
            && self.layers.len() > 1
            && buffer[..volume.size()].iter().all(|v| v.to_bits() == 0)
        {
            let flat = DensityVolume::new(
                volume.size_x,
                1,
                volume.size_z,
                volume.min_block_x,
                0,
                volume.min_block_z,
                volume.step_block_x,
                1,
                volume.step_block_z,
            );
            let cols = volume.size_x * volume.size_z;
            let mut col_stack = [0.0f32; 256];
            let mut col_heap = Vec::new();
            let col_buf: &mut [f32] = if cols <= col_stack.len() {
                &mut col_stack[..cols]
            } else {
                col_heap.resize(cols, 0.0f32);
                &mut col_heap
            };
            for layer in &self.layers {
                let frequency = layer.frequency;
                layer.noise.add_to_volume(
                    col_buf,
                    &flat,
                    xz_scale * frequency,
                    0.0,
                    amplitude * layer.amplitude,
                );
            }
            let size_y = volume.size_y;
            for (col_idx, &val) in col_buf.iter().enumerate() {
                let start = col_idx * size_y;
                buffer[start..start + size_y].fill(val);
            }
            return;
        }
        for layer in &self.layers {
            let frequency = layer.frequency;
            layer.noise.add_to_volume(
                buffer,
                volume,
                xz_scale * frequency,
                y_scale * frequency,
                amplitude * layer.amplitude,
            );
        }
    }
}

struct OctaveInfo {
    index: i32,
    frequency: f64,
    amplitude: f64,
}

const fn amplitude_modifier(modifiers: &[f64], index: usize) -> f64 {
    if modifiers.is_empty() {
        1.0
    } else {
        modifiers[index]
    }
}

fn build_octaves(
    base_octave: i32,
    base_amplitude: f64,
    octave_count: usize,
    normalize: bool,
    modifiers: &[f64],
) -> Vec<OctaveInfo> {
    let mut frequency = LACUNARITY.powi(base_octave);
    let mut amplitude = if normalize {
        base_amplitude
            * (PERSISTENCE.powi(-(octave_count as i32 - 1))
                / (PERSISTENCE.powi(-(octave_count as i32)) - 1.0))
    } else {
        base_amplitude
    };
    let mut octaves = Vec::with_capacity(octave_count);
    for i in 0..octave_count {
        let modifier = amplitude_modifier(modifiers, i);
        if modifier != 0.0 {
            octaves.push(OctaveInfo {
                index: base_octave + i as i32,
                frequency,
                amplitude: amplitude * modifier,
            });
        }
        frequency *= LACUNARITY;
        amplitude *= PERSISTENCE;
    }
    octaves
}

fn estimate_deviation(octaves: &[OctaveInfo]) -> f64 {
    let mut variance = 0.0;
    for octave in octaves {
        let layer_deviation = STANDARD_DEVIATION * octave.amplitude.abs();
        variance += layer_deviation * layer_deviation;
    }
    variance.sqrt()
}

fn compute_normalization_factor(target_amplitude: f64, octaves: &[OctaveInfo]) -> f64 {
    let input_deviation = estimate_deviation(octaves);
    if input_deviation == 0.0 {
        0.0
    } else {
        let input_sum_deviation = input_deviation * 2.0f64.sqrt();
        let target_deviation = target_amplitude * TARGET_DEVIATION;
        target_deviation / input_sum_deviation
    }
}

fn parity_expected_deviation(octave_span: i32) -> f64 {
    0.1 * (1.0 + 1.0 / f64::from(octave_span + 1))
}

fn parity_normalization_factor(base_amplitude: f64, octave_count: usize, modifiers: &[f64]) -> f64 {
    let mut min_octave = i32::MAX;
    let mut max_octave = i32::MIN;
    for i in 0..octave_count {
        if amplitude_modifier(modifiers, i) != 0.0 {
            min_octave = min_octave.min(i as i32);
            max_octave = max_octave.max(i as i32);
        }
    }
    base_amplitude * 0.5 * TARGET_DEVIATION / parity_expected_deviation(max_octave - min_octave)
}

fn parity_base_amplitude(base_octave: i32, amplitudes: &[f64]) -> f64 {
    let octaves = build_octaves(base_octave, 1.0, amplitudes.len(), true, amplitudes);
    let target_amplitude: f64 = octaves.iter().map(|o| o.amplitude.abs()).sum();
    let new_normalization_factor = compute_normalization_factor(target_amplitude, &octaves);
    if new_normalization_factor == 0.0 {
        1.0
    } else {
        parity_normalization_factor(1.0, amplitudes.len(), amplitudes) / new_normalization_factor
    }
}

pub fn legacy_fbm(
    random: &mut impl RandomImpl,
    first_octave: i32,
    amplitudes: &[f64],
) -> NoiseStack<PerlinNoise> {
    let octaves = amplitudes.len();
    let zero_octave_index = -first_octave;
    let mut noise_levels: Vec<Option<PerlinNoise>> = (0..octaves).map(|_| None).collect();
    let zero_octave = PerlinNoise::new(random);
    if zero_octave_index >= 0
        && zero_octave_index < octaves as i32
        && amplitudes[zero_octave_index as usize] != 0.0
    {
        noise_levels[zero_octave_index as usize] = Some(zero_octave);
    }
    for i in (0..zero_octave_index).rev() {
        if i < octaves as i32 {
            if amplitudes[i as usize] == 0.0 {
                random.skip(262);
            } else {
                noise_levels[i as usize] = Some(PerlinNoise::new(random));
            }
        } else {
            random.skip(262);
        }
    }
    let mut factor = LACUNARITY.powi(-zero_octave_index);
    let mut value_factor =
        LACUNARITY.powi(octaves as i32 - 1) / (LACUNARITY.powi(octaves as i32) - 1.0);
    let mut layers = Vec::with_capacity(octaves);
    for (i, noise) in noise_levels.into_iter().enumerate() {
        if let Some(noise) = noise {
            layers.push(Layer {
                noise,
                frequency: factor,
                amplitude: (value_factor * amplitudes[i]) as f32,
            });
        }
        factor *= LACUNARITY;
        value_factor /= LACUNARITY;
    }
    NoiseStack::new(layers)
}

pub struct NormalNoise {
    stack: NoiseStack<PerlinNoise>,
    max_value: f32,
}

impl NormalNoise {
    pub fn new(
        random: &mut impl RandomImpl,
        first_octave: i32,
        amplitudes: &[f64],
        legacy: bool,
    ) -> Self {
        let octave_count = amplitudes.len();
        if legacy {
            let octaves = build_octaves(first_octave, 1.0, octave_count, true, amplitudes);
            let mut target_amplitude: f64 = octaves.iter().map(|o| o.amplitude.abs()).sum();
            let mut normalization_factor = compute_normalization_factor(target_amplitude, &octaves);
            if normalization_factor != 0.0 {
                let parity = parity_normalization_factor(1.0, octave_count, amplitudes);
                target_amplitude *= parity / normalization_factor;
                normalization_factor = parity;
            }
            let first = legacy_fbm(random, first_octave, amplitudes);
            let second = legacy_fbm(random, first_octave, amplitudes);
            let value_factor = normalization_factor as f32;
            let mut layers = Vec::new();
            for layer in first.layers {
                layers.push(Layer {
                    noise: layer.noise,
                    frequency: layer.frequency,
                    amplitude: layer.amplitude * value_factor,
                });
            }
            for layer in second.layers {
                layers.push(Layer {
                    noise: layer.noise,
                    frequency: layer.frequency * INPUT_FACTOR,
                    amplitude: layer.amplitude * value_factor,
                });
            }
            return Self {
                stack: NoiseStack::new(layers),
                max_value: (target_amplitude * TARGET_DEVIATION * 6.0) as f32,
            };
        }
        let base_amplitude = parity_base_amplitude(first_octave, amplitudes);
        let octaves = build_octaves(first_octave, base_amplitude, octave_count, true, amplitudes);
        let target_amplitude: f64 = octaves.iter().map(|o| o.amplitude.abs()).sum();
        let normalization_factor = compute_normalization_factor(target_amplitude, &octaves);
        let first_random = random.next_splitter();
        let second_random = random.next_splitter();
        let mut layers = Vec::with_capacity(octaves.len() * 2);
        for octave in &octaves {
            let seed = format!("octave_{}", octave.index);
            let value_factor = (normalization_factor * octave.amplitude) as f32;
            layers.push(Layer {
                noise: PerlinNoise::new(&mut first_random.split_string(&seed)),
                frequency: octave.frequency,
                amplitude: value_factor,
            });
            layers.push(Layer {
                noise: PerlinNoise::new(&mut second_random.split_string(&seed)),
                frequency: octave.frequency * INPUT_FACTOR,
                amplitude: value_factor,
            });
        }
        Self {
            stack: NoiseStack::new(layers),
            max_value: (target_amplitude * TARGET_DEVIATION * 6.0) as f32,
        }
    }

    #[must_use]
    pub const fn max_value(&self) -> f32 {
        self.max_value
    }
}

impl Noise for NormalNoise {
    #[inline]
    fn get(&self, x: f64, y: f64, z: f64) -> f32 {
        #[cfg(target_arch = "x86_64")]
        if std::arch::is_x86_feature_detected!("avx2") {
            // SAFETY: is_x86_feature_detected!("avx2") verified AVX2 support.
            return unsafe { super::perlin_avx2::sample_layers_avx2(&self.stack.layers, x, y, z) };
        }
        self.stack.get(x, y, z)
    }

    #[inline]
    fn add_to_volume(
        &self,
        buffer: &mut [f32],
        volume: &DensityVolume,
        xz_scale: f64,
        y_scale: f64,
        amplitude: f32,
    ) {
        self.stack
            .add_to_volume(buffer, volume, xz_scale, y_scale, amplitude);
    }
}

#[cfg(all(test, target_arch = "x86_64"))]
mod avx2_parity_tests {
    use super::*;
    use crate::random::xoroshiro128::Xoroshiro;

    #[test]
    fn avx2_sample_and_lerp_is_bit_exact() {
        if !std::arch::is_x86_feature_detected!("avx2") {
            return;
        }
        let mut rng = Xoroshiro::from_seed(0x1234_5678_9ABC_DEF0);
        let noise = PerlinNoise::new(&mut rng);
        for i in -128..128 {
            let x = f64::from(i) * 1.37 - 500.25;
            let y = f64::from(i) * 0.73 + 12.125;
            let z = f64::from(i) * -2.19 + 1024.75;
            let wx = wrap(x) + noise.offset_x;
            let wy = wrap(y) + noise.offset_y;
            let wz = wrap(z) + noise.offset_z;
            let (fx, fy, fz) = (floor_to_i32(wx), floor_to_i32(wy), floor_to_i32(wz));
            let (rx, ry, rz) = (
                (wx - f64::from(fx)) as f32,
                (wy - f64::from(fy)) as f32,
                (wz - f64::from(fz)) as f32,
            );
            let orig_ry = if i & 1 == 0 { ry } else { (ry * 0.5).fract() };
            let scalar = noise.sample_and_lerp_scalar(fx, fy, fz, rx, ry, rz, orig_ry);
            // SAFETY: AVX2 checked above.
            let avx2 = unsafe {
                super::super::perlin_avx2::sample_and_lerp_avx2(
                    &noise.perms,
                    fx,
                    fy,
                    fz,
                    rx,
                    ry,
                    rz,
                    orig_ry,
                )
            };
            assert_eq!(scalar.to_bits(), avx2.to_bits(), "mismatch at i={i}");
        }
        let normal = NormalNoise::new(&mut rng, -4, &[1.0; 7], false);
        for i in -32..32 {
            let x = f64::from(i) * 3.17;
            let y = f64::from(i) * -0.89 + 40.5;
            let z = f64::from(i) * 2.41 - 120.25;
            let scalar = normal.stack.get(x, y, z);
            // SAFETY: AVX2 checked above.
            let avx2 = unsafe {
                super::super::perlin_avx2::sample_layers_avx2(&normal.stack.layers, x, y, z)
            };
            assert_eq!(scalar.to_bits(), avx2.to_bits(), "normal mismatch at i={i}");
        }
    }

    #[test]
    #[expect(clippy::too_many_lines)]
    fn avx2_volume_runs_and_gather_are_bit_exact() {
        if !std::arch::is_x86_feature_detected!("avx2") {
            return;
        }
        let mut rng = Xoroshiro::from_seed(0xDEAD_BEEF_CAFE_BABE);
        let noise = PerlinNoise::new(&mut rng);
        for &(size_y, y_scale) in &[
            (5usize, 0.05f64),
            (5, 0.9),
            (7, 0.1),
            (7, 1.3),
            (11, 0.15),
            (11, 0.8),
            (32, 0.06),
            (32, 0.75),
        ] {
            let vol = DensityVolume::new(5, size_y, 5, -24, -64, 48, 4, 8, 4);
            let mut x_buf = StackBuf::<(i32, i32, f32, f32), 64>::new(vol.size_x);
            let x_samples = x_buf.init_with(vol.size_x, |i| noise.sample_x(&vol, 0.25, i));
            let mut z_buf = StackBuf::<(i32, f32, f32), 64>::new(vol.size_z);
            let z_samples = z_buf.init_with(vol.size_z, |i| noise.sample_z(&vol, 0.25, i));
            let mut y_floor = vec![0i32; size_y];
            let mut y_rel = vec![0.0f32; size_y];
            let mut y_alpha = vec![0.0f32; size_y];
            for gy in 0..size_y {
                let y = wrap(f64::from(vol.block_y(gy)) * y_scale) + noise.offset_y;
                let fy = floor_to_i32(y);
                let ry = (y - f64::from(fy)) as f32;
                y_floor[gy] = fy;
                y_rel[gy] = ry;
                y_alpha[gy] = smoothstep(ry);
            }
            let mut runs = Vec::new();
            let mut start = 0;
            while start < size_y {
                let fy = y_floor[start];
                let mut end = start + 1;
                while end < size_y && y_floor[end] == fy {
                    end += 1;
                }
                runs.push(YRun {
                    floor_y: fy,
                    start: start as u16,
                    end: end as u16,
                });
                start = end;
            }
            let mut ref_buf = vec![0.25f32; vol.size()];
            let mut runs_buf = ref_buf.clone();
            let mut gather_buf = ref_buf.clone();
            noise.add_to_volume_scalar_runs(
                &mut ref_buf,
                vol.size_x,
                size_y,
                0.75,
                x_samples,
                z_samples,
                &runs,
                &y_rel,
                &y_alpha,
            );
            // SAFETY: AVX2 checked above.
            #[expect(clippy::semicolon_if_nothing_returned)]
            unsafe {
                super::super::perlin_avx2::add_to_volume_runs_avx2(
                    &noise,
                    &mut runs_buf,
                    vol.size_x,
                    size_y,
                    0.75,
                    x_samples,
                    z_samples,
                    &runs,
                    &y_rel,
                    &y_alpha,
                )
            };
            // SAFETY: AVX2 checked above.
            #[expect(clippy::semicolon_if_nothing_returned)]
            unsafe {
                super::super::perlin_avx2::add_to_volume_gather_avx2(
                    &noise,
                    &mut gather_buf,
                    vol.size_x,
                    size_y,
                    0.75,
                    x_samples,
                    z_samples,
                    &y_floor,
                    &y_rel,
                    &y_alpha,
                )
            };
            for idx in 0..ref_buf.len() {
                assert_eq!(
                    ref_buf[idx].to_bits(),
                    runs_buf[idx].to_bits(),
                    "runs mismatch size_y={size_y} idx={idx}"
                );
                assert_eq!(
                    ref_buf[idx].to_bits(),
                    gather_buf[idx].to_bits(),
                    "gather mismatch size_y={size_y} idx={idx}"
                );
            }
        }
    }
}
