//! Inline seqlock atomics for private hot multi-word entity math values.

use std::sync::atomic::{AtomicU64, Ordering, fence};

use pumpkin_util::math::{boundingbox::BoundingBox, vector3::Vector3};

#[inline]
pub fn lock_seq(seq: &AtomicU64) -> u64 {
    let mut s = seq.load(Ordering::Relaxed) & !1;
    loop {
        match seq.compare_exchange_weak(s, s.wrapping_add(1), Ordering::Acquire, Ordering::Relaxed)
        {
            Ok(_) => {
                fence(Ordering::Release);
                return s;
            }
            Err(cur) => {
                s = cur & !1;
                std::hint::spin_loop();
            }
        }
    }
}

#[derive(Debug)]
pub struct AtomicVec3 {
    seq: AtomicU64,
    coords: [AtomicU64; 3],
}

impl AtomicVec3 {
    #[must_use]
    pub const fn new(v: Vector3<f64>) -> Self {
        Self {
            seq: AtomicU64::new(0),
            coords: [
                AtomicU64::new(v.x.to_bits()),
                AtomicU64::new(v.y.to_bits()),
                AtomicU64::new(v.z.to_bits()),
            ],
        }
    }

    #[inline]
    #[must_use]
    pub fn load(&self) -> Vector3<f64> {
        loop {
            let s1 = self.seq.load(Ordering::Acquire);
            if s1 & 1 != 0 {
                std::hint::spin_loop();
                continue;
            }
            let x = f64::from_bits(self.coords[0].load(Ordering::Relaxed));
            let y = f64::from_bits(self.coords[1].load(Ordering::Relaxed));
            let z = f64::from_bits(self.coords[2].load(Ordering::Relaxed));
            fence(Ordering::Acquire);
            if self.seq.load(Ordering::Relaxed) == s1 {
                return Vector3::new(x, y, z);
            }
        }
    }

    #[inline]
    pub fn store(&self, v: Vector3<f64>) {
        let s = lock_seq(&self.seq);
        self.coords[0].store(v.x.to_bits(), Ordering::Relaxed);
        self.coords[1].store(v.y.to_bits(), Ordering::Relaxed);
        self.coords[2].store(v.z.to_bits(), Ordering::Relaxed);
        self.seq.store(s.wrapping_add(2), Ordering::Release);
    }

    #[inline]
    pub fn fetch_add(&self, delta: Vector3<f64>) -> Vector3<f64> {
        let s = lock_seq(&self.seq);
        let x = f64::from_bits(self.coords[0].load(Ordering::Relaxed)) + delta.x;
        let y = f64::from_bits(self.coords[1].load(Ordering::Relaxed)) + delta.y;
        let z = f64::from_bits(self.coords[2].load(Ordering::Relaxed)) + delta.z;
        self.coords[0].store(x.to_bits(), Ordering::Relaxed);
        self.coords[1].store(y.to_bits(), Ordering::Relaxed);
        self.coords[2].store(z.to_bits(), Ordering::Relaxed);
        self.seq.store(s.wrapping_add(2), Ordering::Release);
        Vector3::new(x, y, z)
    }
}

#[derive(Debug)]
pub struct AtomicBBox {
    seq: AtomicU64,
    coords: [AtomicU64; 6],
}

impl AtomicBBox {
    #[must_use]
    pub const fn new(b: BoundingBox) -> Self {
        Self {
            seq: AtomicU64::new(0),
            coords: [
                AtomicU64::new(b.min.x.to_bits()),
                AtomicU64::new(b.min.y.to_bits()),
                AtomicU64::new(b.min.z.to_bits()),
                AtomicU64::new(b.max.x.to_bits()),
                AtomicU64::new(b.max.y.to_bits()),
                AtomicU64::new(b.max.z.to_bits()),
            ],
        }
    }

    #[inline]
    #[must_use]
    pub fn load(&self) -> BoundingBox {
        loop {
            let s1 = self.seq.load(Ordering::Acquire);
            if s1 & 1 != 0 {
                std::hint::spin_loop();
                continue;
            }
            let c = std::array::from_fn::<_, 6, _>(|i| {
                f64::from_bits(self.coords[i].load(Ordering::Relaxed))
            });
            fence(Ordering::Acquire);
            if self.seq.load(Ordering::Relaxed) == s1 {
                return BoundingBox::new(
                    Vector3::new(c[0], c[1], c[2]),
                    Vector3::new(c[3], c[4], c[5]),
                );
            }
        }
    }

    #[inline]
    pub fn store(&self, b: BoundingBox) {
        let s = lock_seq(&self.seq);
        let vals = [b.min.x, b.min.y, b.min.z, b.max.x, b.max.y, b.max.z];
        for (slot, val) in self.coords.iter().zip(vals) {
            slot.store(val.to_bits(), Ordering::Relaxed);
        }
        self.seq.store(s.wrapping_add(2), Ordering::Release);
    }
}
