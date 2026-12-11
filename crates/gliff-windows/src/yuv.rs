//! Decoded pictures as tight I420 or 4:4:4, and the pool their planes come
//! from.
//!
//! The display path uploads these planes as-is and converts on the GPU.
//! [`YuvFrame::to_bgra`] is upstream's CPU conversion,
//! kept as the oracle for the shader and for check PNGs, never for display.

use std::any::Any;
use std::fmt::Debug;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::Weak;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::Instant;

use gliff_sw::BgraFrame;

/// An opaque GPU-resident picture owned by the platform video backend.
pub trait GpuSurface: Send + Sync + Debug {
    fn as_any(&self) -> &dyn Any;
}

/// An opaque shared GPU device handle owned by the platform presenter.
pub trait GpuDevice: Send + Sync + Debug {
    fn as_any(&self) -> &dyn Any;
}

/// Shared handle to the presenter's current GPU device, updated whenever the
/// presenter recreates its device so live sessions can rebind without falling
/// back to the CPU.
#[derive(Debug, Clone)]
pub struct GpuDeviceSlot {
    inner: Arc<GpuDeviceSlotInner>,
}

#[derive(Debug)]
struct SlotState {
    generation: u64,
    device: Option<Arc<dyn GpuDevice>>,
}

#[derive(Debug)]
struct GpuDeviceSlotInner {
    generation: AtomicU64,
    state: Mutex<SlotState>,
}

impl GpuDeviceSlot {
    pub fn new(device: Option<Arc<dyn GpuDevice>>) -> Self {
        Self {
            inner: Arc::new(GpuDeviceSlotInner {
                generation: AtomicU64::new(1),
                state: Mutex::new(SlotState {
                    generation: 1,
                    device,
                }),
            }),
        }
    }

    /// Replaces the stored device and advances the generation counter.
    pub fn set(&self, device: Option<Arc<dyn GpuDevice>>) {
        let mut state = crate::sync::lock(&self.inner.state);
        state.generation += 1;
        state.device = device;
        self.inner
            .generation
            .store(state.generation, Ordering::Release);
    }

    /// Current generation; cheap relaxed/acquire check on the decode hot path.
    pub fn generation(&self) -> u64 {
        self.inner.generation.load(Ordering::Acquire)
    }

    /// Returns the current generation and a clone of the stored device.
    pub fn snapshot(&self) -> (u64, Option<Arc<dyn GpuDevice>>) {
        let state = crate::sync::lock(&self.inner.state);
        (state.generation, state.device.clone())
    }
}

/// Recycles plane buffers so a 3840x2400 picture does not fault in 13.8 MB
/// of fresh pages each time. Holds at most `keep` idle buffers; a buffer
/// of another length is dropped, not kept, so a resize frees the old size.
#[derive(Debug, Clone)]
pub struct YuvPool {
    shared: Arc<Shared>,
}

#[derive(Debug)]
struct Shared {
    idle: Mutex<Vec<Vec<u8>>>,
    keep: usize,
}

impl YuvPool {
    /// A pool that keeps up to `keep` idle buffers.
    pub fn new(keep: usize) -> Self {
        Self {
            shared: Arc::new(Shared {
                idle: Mutex::new(Vec::new()),
                keep,
            }),
        }
    }

    /// A buffer of exactly `len` bytes; its contents
    /// are whatever the last user left, so callers overwrite all of it.
    pub fn get(&self, len: usize) -> PooledBuf {
        let reused = {
            let mut idle = crate::sync::lock(&self.shared.idle);
            idle.iter()
                .position(|b| b.len() == len)
                .map(|i| idle.swap_remove(i))
        };
        PooledBuf {
            buf: reused.unwrap_or_else(|| vec![0; len]),
            home: Arc::downgrade(&self.shared),
        }
    }

    /// Idle buffers waiting for reuse.
    pub fn idle(&self) -> usize {
        crate::sync::lock(&self.shared.idle).len()
    }
}

/// A plane buffer that goes back to its pool when dropped (on the UI
/// thread, after the upload).
#[derive(Debug)]
pub struct PooledBuf {
    buf: Vec<u8>,
    home: Weak<Shared>,
}

impl PooledBuf {
    /// A buffer that belongs to no pool (tests, one-off frames).
    pub fn detached(buf: Vec<u8>) -> Self {
        Self {
            buf,
            home: Weak::new(),
        }
    }

    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        &mut self.buf
    }
}

impl std::ops::Deref for PooledBuf {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.buf
    }
}

impl Drop for PooledBuf {
    fn drop(&mut self) {
        let Some(home) = self.home.upgrade() else {
            return;
        };
        let mut idle = crate::sync::lock(&home.idle);
        if idle.len() < home.keep {
            idle.push(std::mem::take(&mut self.buf));
        }
    }
}

/// Recycles keyed resources (such as coded-size GPU NV12 textures) for one
/// active key at a time. Switching to a new key evicts idle items from the
/// previous key, and stale items dropped later are discarded.
#[derive(Debug)]
pub struct SizePool<K, T> {
    inner: Arc<SizePoolInner<K, T>>,
}

impl<K, T> Clone for SizePool<K, T> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

#[derive(Debug)]
struct SizePoolInner<K, T> {
    state: Mutex<SizePoolState<K, T>>,
    keep: usize,
}

#[derive(Debug)]
struct SizePoolState<K, T> {
    active: Option<K>,
    idle: Vec<T>,
}

impl<K: Copy + Eq, T> SizePool<K, T> {
    /// A pool that keeps at most `keep` idle items for the active key.
    pub fn new(keep: usize) -> Self {
        Self {
            inner: Arc::new(SizePoolInner {
                state: Mutex::new(SizePoolState {
                    active: None,
                    idle: Vec::new(),
                }),
                keep,
            }),
        }
    }

    /// Reuses an idle item for `key`, or creates one with `create`. Changing
    /// `key` evicts every idle item from the previous key.
    pub fn get<E>(&self, key: K, create: impl FnOnce() -> Result<T, E>) -> Result<Pooled<K, T>, E> {
        let reused = {
            let mut state = crate::sync::lock(&self.inner.state);
            if state.active != Some(key) {
                state.idle.clear();
                state.active = Some(key);
            }
            state.idle.pop()
        };
        let item = match reused {
            Some(item) => item,
            None => create()?,
        };
        Ok(Pooled {
            item: Some(item),
            key,
            home: Arc::downgrade(&self.inner),
        })
    }

    /// Idle items currently held for the active key.
    pub fn idle(&self) -> usize {
        crate::sync::lock(&self.inner.state).idle.len()
    }
}

/// An item checked out from a [`SizePool`]; returns to the pool on drop only
/// while its key is still active and the pool has room.
#[derive(Debug)]
pub struct Pooled<K: Copy + Eq, T> {
    item: Option<T>,
    key: K,
    home: Weak<SizePoolInner<K, T>>,
}

impl<K: Copy + Eq, T> Pooled<K, T> {
    /// The checked-out item.
    pub fn inner(&self) -> &T {
        self.item.as_ref().expect("Pooled item alive until Drop")
    }
}

impl<K: Copy + Eq, T> Drop for Pooled<K, T> {
    fn drop(&mut self) {
        let Some(item) = self.item.take() else {
            return;
        };
        let Some(home) = self.home.upgrade() else {
            return;
        };
        let mut state = crate::sync::lock(&home.state);
        if state.active == Some(self.key) && state.idle.len() < home.keep {
            state.idle.push(item);
        }
    }
}

/// Why a plane set cannot be a [`YuvFrame`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FrameError {
    #[error("odd or empty picture {0}x{1}")]
    Size(u32, u32),
    #[error("plane {plane} has {got} bytes, expected {want}")]
    Plane {
        plane: &'static str,
        got: usize,
        want: usize,
    },
}

/// How much colour a picture carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Sampling {
    /// 4:2:0: U and V are `width / 2 * height / 2`.
    Half,
    /// 4:4:4: U and V are `width * height`, as Dual420 gives once recombined.
    Full,
}

impl Sampling {
    /// The width and height of the U and V planes of a `size` picture.
    pub fn chroma_size(self, (width, height): (u32, u32)) -> (u32, u32) {
        match self {
            Self::Half => (width / 2, height / 2),
            Self::Full => (width, height),
        }
    }
}

/// One decoded picture with tight planes (rows without padding): Y is
/// `width * height` bytes, U and V are as [`Sampling::chroma_size`] says, or a
/// GPU-resident [`GpuSurface`] when decoded directly onto the presenter's
/// device. Even size only.
#[derive(Debug)]
pub struct YuvFrame {
    width: u32,
    height: u32,
    sampling: Sampling,
    y: PooledBuf,
    u: PooledBuf,
    v: PooledBuf,
    gpu: Option<Arc<dyn GpuSurface>>,
    /// When the decoder released it; present latency is measured from here.
    decoded_at: Instant,
}

impl YuvFrame {
    /// A 4:2:0 picture. Checks the size and the plane lengths.
    pub fn new(
        size: (u32, u32),
        y: PooledBuf,
        u: PooledBuf,
        v: PooledBuf,
        decoded_at: Instant,
    ) -> Result<Self, FrameError> {
        Self::sampled(Sampling::Half, size, y, u, v, decoded_at)
    }

    /// A picture of either sampling. Checks the size and the plane lengths.
    pub fn sampled(
        sampling: Sampling,
        (width, height): (u32, u32),
        y: PooledBuf,
        u: PooledBuf,
        v: PooledBuf,
        decoded_at: Instant,
    ) -> Result<Self, FrameError> {
        if width == 0 || height == 0 || !width.is_multiple_of(2) || !height.is_multiple_of(2) {
            return Err(FrameError::Size(width, height));
        }
        let luma = width as usize * height as usize;
        let (cw, ch) = sampling.chroma_size((width, height));
        let chroma = cw as usize * ch as usize;
        for (plane, got, want) in [
            ("y", y.len(), luma),
            ("u", u.len(), chroma),
            ("v", v.len(), chroma),
        ] {
            if got != want {
                return Err(FrameError::Plane { plane, got, want });
            }
        }
        Ok(Self {
            width,
            height,
            sampling,
            y,
            u,
            v,
            gpu: None,
            decoded_at,
        })
    }

    /// A picture held directly on the GPU, avoiding CPU readback and upload.
    pub fn from_gpu(
        sampling: Sampling,
        (width, height): (u32, u32),
        surface: Arc<dyn GpuSurface>,
        decoded_at: Instant,
    ) -> Result<Self, FrameError> {
        if width == 0 || height == 0 || !width.is_multiple_of(2) || !height.is_multiple_of(2) {
            return Err(FrameError::Size(width, height));
        }
        Ok(Self {
            width,
            height,
            sampling,
            y: PooledBuf::detached(Vec::new()),
            u: PooledBuf::detached(Vec::new()),
            v: PooledBuf::detached(Vec::new()),
            gpu: Some(surface),
            decoded_at,
        })
    }

    /// The GPU-resident surface when this picture bypassed CPU readback.
    pub fn gpu_surface(&self) -> Option<&dyn GpuSurface> {
        self.gpu.as_deref()
    }

    /// A frame of one flat colour, for tests and fakes.
    pub fn solid((width, height): (u32, u32), yuv: [u8; 3]) -> Result<Self, FrameError> {
        let luma = width as usize * height as usize;
        Self::new(
            (width, height),
            PooledBuf::detached(vec![yuv[0]; luma]),
            PooledBuf::detached(vec![yuv[1]; luma / 4]),
            PooledBuf::detached(vec![yuv[2]; luma / 4]),
            Instant::now(),
        )
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn sampling(&self) -> Sampling {
        self.sampling
    }

    pub fn y(&self) -> &[u8] {
        &self.y
    }

    pub fn u(&self) -> &[u8] {
        &self.u
    }

    pub fn v(&self) -> &[u8] {
        &self.v
    }

    pub fn decoded_at(&self) -> Instant {
        self.decoded_at
    }

    /// Upstream's CPU conversion (BT.709 limited range): `i420_to_bgra`,
    /// chroma repeated over each 2x2 block, or `yuv444_to_bgra`. The oracle
    /// for the shader and the source of check PNGs.
    pub fn to_bgra(&self) -> BgraFrame {
        let (w, h) = (self.width as usize, self.height as usize);
        let pixels = match self.sampling {
            Sampling::Half => {
                gliff_sw::convert::i420_to_bgra(&self.y, &self.u, &self.v, (w, w / 2, w / 2), w, h)
            }
            Sampling::Full => gliff_sw::convert::yuv444_to_bgra(&gliff_proto::chroma::Yuv444 {
                width: w,
                height: h,
                y: self.y.to_vec(),
                u: self.u.to_vec(),
                v: self.v.to_vec(),
            }),
        };
        BgraFrame {
            width: self.width,
            height: self.height,
            pixels,
        }
    }
}

impl PartialEq for YuvFrame {
    /// Same size, sampling and planes; `decoded_at` is not part of the
    /// picture.
    fn eq(&self, other: &Self) -> bool {
        self.size() == other.size()
            && self.sampling == other.sampling
            && self.y() == other.y()
            && self.u() == other.u()
            && self.v() == other.v()
    }
}

#[cfg(test)]
mod tests {
    use std::any::Any;
    use std::sync::Arc;
    use std::time::Instant;

    use super::FrameError;
    use super::GpuDevice;
    use super::GpuDeviceSlot;
    use super::PooledBuf;
    use super::SizePool;
    use super::YuvFrame;
    use super::YuvPool;

    #[test]
    fn a_dropped_buffer_is_reused_for_the_same_length() {
        let pool = YuvPool::new(4);
        let mut a = pool.get(16);
        a.as_mut_slice()[0] = 7;
        drop(a);
        assert_eq!(pool.idle(), 1, "the buffer went back");
        let b = pool.get(16);
        assert_eq!(b[0], 7, "the same allocation came out again");
        assert_eq!(pool.idle(), 0, "taken out of the pool");
    }

    #[test]
    fn another_length_allocates_and_the_pool_stays_bounded() {
        let pool = YuvPool::new(2);
        let bufs: Vec<_> = (0..3).map(|_| pool.get(8)).collect();
        drop(bufs);
        assert_eq!(pool.idle(), 2, "at most `keep` idle buffers");
        let c = pool.get(32);
        assert_eq!(c.len(), 32, "a new length is a new buffer");
        assert_eq!(pool.idle(), 2, "the 8-byte buffers are untouched");
    }

    #[test]
    fn a_buffer_outliving_its_pool_is_just_freed() {
        let pool = YuvPool::new(2);
        let a = pool.get(8);
        drop(pool);
        drop(a);
    }

    #[test]
    fn frames_check_size_and_plane_lengths() {
        let plane = |n| PooledBuf::detached(vec![0; n]);
        assert_eq!(
            YuvFrame::new((3, 2), plane(6), plane(1), plane(1), Instant::now()).err(),
            Some(FrameError::Size(3, 2))
        );
        assert_eq!(
            YuvFrame::new((4, 2), plane(8), plane(1), plane(2), Instant::now()).err(),
            Some(FrameError::Plane {
                plane: "u",
                got: 1,
                want: 2
            })
        );
        assert!(YuvFrame::new((4, 2), plane(8), plane(2), plane(2), Instant::now()).is_ok());
    }

    #[test]
    fn to_bgra_is_upstreams_conversion() {
        for (yuv, bgr) in [
            ([235, 128, 128], [255, 255, 255]),
            ([16, 128, 128], [0, 0, 0]),
            ([63, 102, 240], [0, 0, 255]),
        ] {
            let frame = YuvFrame::solid((4, 2), yuv).expect("solid frame");
            let bgra = frame.to_bgra();
            assert_eq!((bgra.width, bgra.height), (4, 2));
            let px = &bgra.pixels[..4];
            for (got, want) in px[..3].iter().zip(bgr) {
                assert!(
                    got.abs_diff(want) <= 1,
                    "yuv {yuv:?}: got {px:?}, want about {bgr:?}"
                );
            }
            assert_eq!(px[3], 255, "opaque");
        }
    }

    #[test]
    fn gpu_device_slot_bumps_generation_on_replace() {
        #[derive(Debug)]
        struct Dummy(u32);
        impl GpuDevice for Dummy {
            fn as_any(&self) -> &dyn Any {
                self
            }
        }
        let slot = GpuDeviceSlot::new(Some(Arc::new(Dummy(1))));
        let (g1, d1) = slot.snapshot();
        assert_eq!(g1, slot.generation(), "snapshot matches initial generation");
        assert_eq!(
            d1.as_ref()
                .and_then(|d| d.as_any().downcast_ref::<Dummy>())
                .map(|d| d.0),
            Some(1),
            "initial device is Dummy(1)"
        );
        slot.set(Some(Arc::new(Dummy(2))));
        let (g2, d2) = slot.snapshot();
        assert!(g2 > g1, "replacing device must advance generation");
        assert_eq!(
            d2.as_ref()
                .and_then(|d| d.as_any().downcast_ref::<Dummy>())
                .map(|d| d.0),
            Some(2),
            "updated device is Dummy(2)"
        );
        slot.set(None);
        let (g3, d3) = slot.snapshot();
        assert!(g3 > g2, "clearing device must advance generation");
        assert!(d3.is_none(), "cleared slot holds no device");
    }

    #[test]
    fn gpu_device_slot_snapshot_never_pairs_stale_device_with_new_generation() {
        #[derive(Debug)]
        struct Tagged(u64);
        impl GpuDevice for Tagged {
            fn as_any(&self) -> &dyn Any {
                self
            }
        }

        let slot = GpuDeviceSlot::new(Some(Arc::new(Tagged(1))));
        let writer_slot = slot.clone();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_writer = Arc::clone(&stop);

        let writer = std::thread::spawn(move || {
            let mut next = 2u64;
            while !stop_writer.load(std::sync::atomic::Ordering::Relaxed) {
                writer_slot.set(Some(Arc::new(Tagged(next))));
                next += 1;
            }
        });

        for _ in 0..50_000 {
            let (gen_seen, dev) = slot.snapshot();
            let id = dev
                .as_ref()
                .and_then(|d| d.as_any().downcast_ref::<Tagged>())
                .map(|t| t.0)
                .expect("tagged device");
            assert_eq!(
                gen_seen, id,
                "snapshot returned torn pair: generation {gen_seen} paired with device {id}"
            );
        }

        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        writer.join().expect("writer thread");
    }

    #[test]
    fn size_pool_reuses_active_key_and_evicts_stale_idle_on_switch() {
        let pool: SizePool<(u32, u32), u32> = SizePool::new(4);
        let mut next = 0u32;
        let a1 = pool
            .get((1920, 1080), || -> Result<u32, ()> {
                next += 1;
                Ok(next)
            })
            .expect("a1");
        assert_eq!(*a1.inner(), 1);
        drop(a1);
        assert_eq!(pool.idle(), 1);

        let a2 = pool
            .get((1920, 1080), || -> Result<u32, ()> {
                next += 1;
                Ok(next)
            })
            .expect("a2");
        assert_eq!(*a2.inner(), 1, "same key reuses idle item");
        drop(a2);
        assert_eq!(pool.idle(), 1);

        let b1 = pool
            .get((1280, 720), || -> Result<u32, ()> {
                next += 1;
                Ok(next)
            })
            .expect("b1");
        assert_eq!(*b1.inner(), 2, "new key allocates fresh item");
        assert_eq!(pool.idle(), 0, "stale idle item evicted on key switch");
    }

    #[test]
    fn stale_item_dropped_into_empty_pool_does_not_poison_new_key() {
        let pool: SizePool<(u32, u32), u32> = SizePool::new(4);
        let mut next = 0u32;
        let mut alloc = || -> Result<u32, ()> {
            next += 1;
            Ok(next)
        };

        let old_a = pool.get((1920, 1080), &mut alloc).expect("old_a");
        let new_b = pool.get((1280, 720), &mut alloc).expect("new_b");
        assert_eq!(pool.idle(), 0);

        drop(old_a);
        assert_eq!(
            pool.idle(),
            0,
            "stale item from previous key must be discarded even when pool is empty"
        );

        drop(new_b);
        assert_eq!(pool.idle(), 1, "active key item must return to pool");

        let reused_b = pool.get((1280, 720), &mut alloc).expect("reused_b");
        assert_eq!(
            *reused_b.inner(),
            2,
            "next get for active key must reuse new_b without reallocating"
        );
        assert_eq!(next, 2, "no redundant third allocation");
    }

    #[test]
    fn size_pool_bounds_idle_count_and_survives_pool_drop() {
        let pool: SizePool<u32, u32> = SizePool::new(2);
        let items: Vec<_> = (0..4)
            .map(|i| pool.get(1, || -> Result<u32, ()> { Ok(i) }).expect("item"))
            .collect();
        drop(items);
        assert_eq!(pool.idle(), 2, "at most `keep` idle items");

        let live = pool.get(1, || -> Result<u32, ()> { Ok(99) }).expect("live");
        drop(pool);
        drop(live);
    }
}
