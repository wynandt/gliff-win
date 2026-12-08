//! GPU decode: the Windows H.264 decoder (Media Foundation's
//! `CLSID_MSH264DecoderMFT`) on a D3D11 device, so it decodes with D3D11
//! video (DXVA).
//!
//! When given the presenter's shared D3D11 device (`GpuDecoder::with_device`),
//! decoded NV12 textures stay on VRAM (`Nv12Picture`) and are converted in the
//! presenter's HLSL shader with zero CPU readback, zero fence stalls and zero
//! PCIe re-upload. When created standalone (`GpuDecoder::new`, e.g. for
//! `gwin-verify decode`), pictures are copied back into tight I420 or fused
//! 4:4:4 `YuvFrame` planes that are byte-identical to OpenH264's.
//!
//! The decoder refuses to run in software: a sample that is not a D3D11
//! texture (`IMFDXGIBuffer`) is an error, and `decode::VideoDecoder` falls
//! back to the CPU.

use std::any::Any;
use std::cell::Cell;
use std::fmt;
use std::mem::ManuallyDrop;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::Weak;
use std::time::Instant;

use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Foundation::WAIT_OBJECT_0;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
use windows::Win32::Graphics::Direct3D::D3D_SRV_DIMENSION_TEXTURE2D;
use windows::Win32::Graphics::Direct3D11::D3D11_BIND_SHADER_RESOURCE;
use windows::Win32::Graphics::Direct3D11::D3D11_CPU_ACCESS_READ;
use windows::Win32::Graphics::Direct3D11::D3D11_CREATE_DEVICE_BGRA_SUPPORT;
use windows::Win32::Graphics::Direct3D11::D3D11_CREATE_DEVICE_VIDEO_SUPPORT;
use windows::Win32::Graphics::Direct3D11::D3D11_FENCE_FLAG_NONE;
use windows::Win32::Graphics::Direct3D11::D3D11_MAP_READ;
use windows::Win32::Graphics::Direct3D11::D3D11_MAPPED_SUBRESOURCE;
use windows::Win32::Graphics::Direct3D11::D3D11_SDK_VERSION;
use windows::Win32::Graphics::Direct3D11::D3D11_SHADER_RESOURCE_VIEW_DESC;
use windows::Win32::Graphics::Direct3D11::D3D11_SHADER_RESOURCE_VIEW_DESC_0;
use windows::Win32::Graphics::Direct3D11::D3D11_TEX2D_SRV;
use windows::Win32::Graphics::Direct3D11::D3D11_TEXTURE2D_DESC;
use windows::Win32::Graphics::Direct3D11::D3D11_USAGE_DEFAULT;
use windows::Win32::Graphics::Direct3D11::D3D11_USAGE_STAGING;
use windows::Win32::Graphics::Direct3D11::D3D11CreateDevice;
use windows::Win32::Graphics::Direct3D11::ID3D11Device;
use windows::Win32::Graphics::Direct3D11::ID3D11Device5;
use windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext;
use windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext4;
use windows::Win32::Graphics::Direct3D11::ID3D11Fence;
use windows::Win32::Graphics::Direct3D11::ID3D11Multithread;
use windows::Win32::Graphics::Direct3D11::ID3D11ShaderResourceView;
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_NV12;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8_UNORM;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8G8_UNORM;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Media::MediaFoundation::CLSID_MSH264DecoderMFT;
use windows::Win32::Media::MediaFoundation::CODECAPI_AVLowLatencyMode;
use windows::Win32::Media::MediaFoundation::IMFDXGIBuffer;
use windows::Win32::Media::MediaFoundation::IMFDXGIDeviceManager;
use windows::Win32::Media::MediaFoundation::IMFSample;
use windows::Win32::Media::MediaFoundation::IMFTransform;
use windows::Win32::Media::MediaFoundation::MF_E_NOTACCEPTING;
use windows::Win32::Media::MediaFoundation::MF_E_TRANSFORM_NEED_MORE_INPUT;
use windows::Win32::Media::MediaFoundation::MF_E_TRANSFORM_STREAM_CHANGE;
use windows::Win32::Media::MediaFoundation::MF_MT_FRAME_SIZE;
use windows::Win32::Media::MediaFoundation::MF_MT_MAJOR_TYPE;
use windows::Win32::Media::MediaFoundation::MF_MT_SUBTYPE;
use windows::Win32::Media::MediaFoundation::MF_SA_D3D11_AWARE;
use windows::Win32::Media::MediaFoundation::MF_VERSION;
use windows::Win32::Media::MediaFoundation::MFCreateDXGIDeviceManager;
use windows::Win32::Media::MediaFoundation::MFCreateMediaType;
use windows::Win32::Media::MediaFoundation::MFCreateMemoryBuffer;
use windows::Win32::Media::MediaFoundation::MFCreateSample;
use windows::Win32::Media::MediaFoundation::MFMediaType_Video;
use windows::Win32::Media::MediaFoundation::MFSTARTUP_LITE;
use windows::Win32::Media::MediaFoundation::MFStartup;
use windows::Win32::Media::MediaFoundation::MFT_MESSAGE_NOTIFY_BEGIN_STREAMING;
use windows::Win32::Media::MediaFoundation::MFT_MESSAGE_NOTIFY_START_OF_STREAM;
use windows::Win32::Media::MediaFoundation::MFT_MESSAGE_SET_D3D_MANAGER;
use windows::Win32::Media::MediaFoundation::MFT_OUTPUT_DATA_BUFFER;
use windows::Win32::Media::MediaFoundation::MFT_OUTPUT_STREAM_PROVIDES_SAMPLES;
use windows::Win32::Media::MediaFoundation::MFVideoFormat_H264;
use windows::Win32::Media::MediaFoundation::MFVideoFormat_NV12;
use windows::Win32::System::Com::CLSCTX_INPROC_SERVER;
use windows::Win32::System::Com::COINIT_MULTITHREADED;
use windows::Win32::System::Com::CoCreateInstance;
use windows::Win32::System::Com::CoInitializeEx;
use windows::Win32::System::Threading::CreateEventW;
use windows::Win32::System::Threading::WaitForSingleObject;
use windows::core::Interface;

use gliff_proto::msg::ChromaMode;

use crate::h264;
use crate::yuv::GpuDevice;
use crate::yuv::GpuSurface;
use crate::yuv::Sampling;
use crate::yuv::YuvFrame;
use crate::yuv::YuvPool;

/// Shared D3D11 device created by `Presenter` with video support and
/// multithread protection enabled.
pub(crate) struct SharedD3d11 {
    pub(crate) device: ID3D11Device,
    pub(crate) context: ID3D11DeviceContext,
    pub(crate) adapter: String,
    pub(crate) generation: u64,
}

impl fmt::Debug for SharedD3d11 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SharedD3d11")
            .field("adapter", &self.adapter)
            .field("generation", &self.generation)
            .finish()
    }
}

// SAFETY: `ID3D11Device` and `ID3D11DeviceContext` are COM interfaces on a
// device with `ID3D11Multithread::SetMultithreadProtected(true)` enabled.
unsafe impl Send for SharedD3d11 {}
// SAFETY: as above; D3D11 serializes immediate-context access internally.
unsafe impl Sync for SharedD3d11 {}

impl GpuDevice for SharedD3d11 {
    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Creates a standalone hardware D3D11 video device suitable for offscreen
/// zero-copy GPU decoding (e.g. `gwin-verify decode --decoder gpu-zero-copy`).
pub fn shared_device() -> Result<Arc<dyn GpuDevice>, GpuError> {
    com_and_mf()?;
    let gpu = Gpu::new()?;
    Ok(Arc::new(SharedD3d11 {
        device: gpu.device,
        context: gpu.context,
        adapter: gpu.adapter,
        generation: 1,
    }))
}

/// One VRAM-resident NV12 texture with pre-built luma (`R8_UNORM`) and chroma
/// (`R8G8_UNORM`) shader resource views.
pub(crate) struct Nv12Texture {
    texture: ID3D11Texture2D,
    pub(crate) y_srv: ID3D11ShaderResourceView,
    pub(crate) uv_srv: ID3D11ShaderResourceView,
    coded: (u32, u32),
}

// SAFETY: immutable COM references on a multithread-protected D3D11 device.
unsafe impl Send for Nv12Texture {}
// SAFETY: as above.
unsafe impl Sync for Nv12Texture {}

impl Nv12Texture {
    fn new(device: &ID3D11Device, width: u32, height: u32) -> Result<Self, GpuError> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut texture = None;
        // SAFETY: `desc` is a live local; no initial data.
        unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture)) }
            .at("zero-copy NV12 texture")?;
        let texture = texture.ok_or_else(|| GpuError::new("zero-copy NV12 texture", "none"))?;
        let y_srv = nv12_srv(device, &texture, DXGI_FORMAT_R8_UNORM)?;
        let uv_srv = nv12_srv(device, &texture, DXGI_FORMAT_R8G8_UNORM)?;
        Ok(Self {
            texture,
            y_srv,
            uv_srv,
            coded: (width, height),
        })
    }
}

fn nv12_srv(
    device: &ID3D11Device,
    texture: &ID3D11Texture2D,
    format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
) -> Result<ID3D11ShaderResourceView, GpuError> {
    let desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
        Format: format,
        ViewDimension: D3D_SRV_DIMENSION_TEXTURE2D,
        Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2D: D3D11_TEX2D_SRV {
                MostDetailedMip: 0,
                MipLevels: 1,
            },
        },
    };
    let mut srv = None;
    // SAFETY: `desc` describes a valid plane view of the live NV12 texture.
    unsafe { device.CreateShaderResourceView(texture, Some(&desc), Some(&mut srv)) }
        .at("NV12 shader view")?;
    srv.ok_or_else(|| GpuError::new("NV12 shader view", "none"))
}

/// Idle pool of VRAM NV12 textures; returning a texture on drop keeps per-frame
/// allocations at zero and guarantees a texture is never overwritten while held
/// by `FrameSlot` or `Presenter`.
struct Nv12Pool {
    idle: Mutex<Vec<Nv12Texture>>,
    keep: usize,
}

impl Nv12Pool {
    fn new(keep: usize) -> Arc<Self> {
        Arc::new(Self {
            idle: Mutex::new(Vec::new()),
            keep,
        })
    }

    fn get(
        self: &Arc<Self>,
        device: &ID3D11Device,
        width: u32,
        height: u32,
    ) -> Result<PooledNv12, GpuError> {
        let reused = {
            let mut idle = crate::sync::lock(&self.idle);
            idle.retain(|t| t.coded == (width, height));
            idle.pop()
        };
        let tex = match reused {
            Some(t) => t,
            None => Nv12Texture::new(device, width, height)?,
        };
        Ok(PooledNv12 {
            tex: Some(tex),
            home: Arc::downgrade(self),
        })
    }
}

/// An NV12 GPU texture that returns to its [`Nv12Pool`] when dropped.
pub(crate) struct PooledNv12 {
    tex: Option<Nv12Texture>,
    home: Weak<Nv12Pool>,
}

impl PooledNv12 {
    pub(crate) fn inner(&self) -> &Nv12Texture {
        self.tex.as_ref().expect("PooledNv12 alive until Drop")
    }
}

impl Drop for PooledNv12 {
    fn drop(&mut self) {
        let Some(tex) = self.tex.take() else {
            return;
        };
        let Some(home) = self.home.upgrade() else {
            return;
        };
        let mut idle = crate::sync::lock(&home.idle);
        if idle.first().is_some_and(|t| t.coded != tex.coded) {
            return;
        }
        if idle.len() < home.keep {
            idle.push(tex);
        }
    }
}

/// Zero-copy GPU picture handed directly from `GpuDecoder` to `Presenter`.
pub(crate) struct Nv12Picture {
    pub(crate) generation: u64,
    pub(crate) main: PooledNv12,
    pub(crate) aux: Option<PooledNv12>,
}

impl fmt::Debug for Nv12Picture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Nv12Picture")
            .field("generation", &self.generation)
            .field("dual", &self.aux.is_some())
            .finish()
    }
}

impl GpuSurface for Nv12Picture {
    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Why the GPU decoder could not start or stopped; a plain sentence for
/// the log.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{what}: {detail}")]
pub struct GpuError {
    what: &'static str,
    detail: String,
}

impl GpuError {
    fn new(what: &'static str, detail: impl ToString) -> Self {
        Self {
            what,
            detail: detail.to_string(),
        }
    }
}

trait Context<T> {
    fn at(self, what: &'static str) -> Result<T, GpuError>;
}

impl<T> Context<T> for windows::core::Result<T> {
    fn at(self, what: &'static str) -> Result<T, GpuError> {
        self.map_err(|e| GpuError::new(what, format!("{:#010x} {}", e.code().0, e.message())))
    }
}

/// Idle CPU plane buffers kept for the standalone readback path.
const POOL_KEEP: usize = 9;
/// Idle VRAM NV12 textures kept for the zero-copy path (main + aux across
/// in-flight slot, last shown picture, and current decode).
const NV12_POOL_KEEP: usize = 8;

/// One D3D11 device and its Media Foundation device manager, shared by
/// the main and aux decoders.
struct Gpu {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    manager: IMFDXGIDeviceManager,
    adapter: String,
    /// Waits for standalone CPU copy-back without spinning; unused in
    /// zero-copy mode.
    fence: Option<Fence>,
    /// `Some` when sharing `Presenter`'s device for zero-copy presentation.
    zero_copy: Option<ZeroCopy>,
}

struct ZeroCopy {
    generation: u64,
    pool: Arc<Nv12Pool>,
}

/// A D3D11 fence and an event, to sleep until the GPU has done the work
/// queued so far. `Map` on a busy staging texture spins a CPU core in some
/// drivers for as long as the decode takes.
struct Fence {
    fence: ID3D11Fence,
    context: ID3D11DeviceContext4,
    event: HANDLE,
    value: Cell<u64>,
}

impl Fence {
    fn new(device: &ID3D11Device, context: &ID3D11DeviceContext) -> Result<Self, GpuError> {
        let device: ID3D11Device5 = device.cast().at("fence device")?;
        let context: ID3D11DeviceContext4 = context.cast().at("fence context")?;
        let mut fence: Option<ID3D11Fence> = None;
        // SAFETY: the out pointer is a live local; a null name and no
        // attributes make an unnamed auto-reset event.
        let event = unsafe {
            device
                .CreateFence(0, D3D11_FENCE_FLAG_NONE, &mut fence)
                .at("fence")?;
            CreateEventW(None, false, false, windows::core::PCWSTR::null()).at("fence event")?
        };
        let Some(fence) = fence else {
            // SAFETY: the event was just made and is not used again.
            let _ = unsafe { CloseHandle(event) };
            return Err(GpuError::new("fence", "none"));
        };
        Ok(Self {
            fence,
            context,
            event,
            value: Cell::new(0),
        })
    }

    /// Sleeps until the GPU has done everything queued on the context.
    fn wait(&self) -> Result<(), GpuError> {
        let value = self.value.get() + 1;
        self.value.set(value);
        // SAFETY: plain calls on live interfaces and an event we own.
        unsafe {
            self.context.Signal(&self.fence, value).at("fence signal")?;
            self.fence
                .SetEventOnCompletion(value, self.event)
                .at("fence event")?;
            self.context.Flush();
            match WaitForSingleObject(self.event, 2000) {
                WAIT_OBJECT_0 => Ok(()),
                other => Err(GpuError::new(
                    "copy-back",
                    format!("the GPU did not finish in 2 s ({other:?})"),
                )),
            }
        }
    }
}

impl Drop for Fence {
    fn drop(&mut self) {
        // SAFETY: the event is ours and closed once.
        let _ = unsafe { CloseHandle(self.event) };
    }
}

/// The GPU decoder: one Media Foundation decoder per stream on one
/// device, with the `CpuDecoder` API.
pub struct GpuDecoder {
    main: Stream,
    aux: Option<Stream>,
    gpu: Gpu,
    pool: YuvPool,
    /// Pictures fed but not yet handed out.
    held: u32,
    /// Units in a row after which a picture was still held.
    held_units: u32,
    /// The held-pictures note was written; it is written once.
    held_noted: bool,
}

/// Units in a row (one second at 60 fps) with a picture held before the
/// decoder notes it: the pictures then show that many units late.
const HELD_NOTE_UNITS: u32 = 60;

impl GpuDecoder {
    /// A Single420 decoder on the default adapter (standalone readback mode).
    pub fn new() -> Result<Self, GpuError> {
        com_and_mf()?;
        let gpu = Gpu::new()?;
        let main = Stream::new(&gpu)?;
        Ok(Self {
            main,
            aux: None,
            gpu,
            pool: YuvPool::new(POOL_KEEP),
            held: 0,
            held_units: 0,
            held_noted: false,
        })
    }

    /// A zero-copy decoder sharing `Presenter`'s D3D11 device so decoded NV12
    /// textures stay on VRAM with no CPU readback or PCIe re-upload.
    pub fn with_device(shared: Arc<dyn GpuDevice>) -> Result<Self, GpuError> {
        com_and_mf()?;
        let Some(d3d) = shared.as_any().downcast_ref::<SharedD3d11>() else {
            return Err(GpuError::new("shared device", "not a D3D11 device"));
        };
        let gpu = Gpu::from_shared(d3d)?;
        let main = Stream::new(&gpu)?;
        Ok(Self {
            main,
            aux: None,
            gpu,
            pool: YuvPool::new(POOL_KEEP),
            held: 0,
            held_units: 0,
            held_noted: false,
        })
    }

    /// Whether this decoder outputs zero-copy GPU surfaces.
    pub fn is_zero_copy(&self) -> bool {
        self.gpu.zero_copy.is_some()
    }

    /// The adapter's name, for the log.
    pub fn adapter(&self) -> &str {
        &self.gpu.adapter
    }

    /// As `CpuDecoder::decode`. For Dual420, both access units are fed to the
    /// hardware decoders before draining outputs so NVDEC can overlap them.
    pub fn decode(&mut self, main: &[u8], aux: &[u8]) -> Result<Option<YuvFrame>, GpuError> {
        let frame = match &mut self.aux {
            None => {
                let pre = self.main.feed(main)?;
                let sample = self.main.drain_sample()?.or(pre);
                match sample {
                    Some(sample) => Some(self.finish_single(&sample)?),
                    None => None,
                }
            }
            Some(second) => {
                let pre_m = self.main.feed(main)?;
                let pre_a = second.feed(aux)?;
                let sm = self.main.drain_sample()?.or(pre_m);
                let sa = second.drain_sample()?.or(pre_a);
                match (sm, sa) {
                    (Some(m), Some(a)) => Some(self.finish_dual(&m, &a)?),
                    (None, None) => None,
                    _ => {
                        return Err(GpuError::new(
                            "decode",
                            "main and aux streams fell out of step",
                        ));
                    }
                }
            }
        };
        self.held = (self.held + 1).saturating_sub(self.main.take_released());
        self.held_units = if self.held > 0 {
            self.held_units + 1
        } else {
            0
        };
        Ok(frame)
    }

    fn finish_single(&mut self, sample: &IMFSample) -> Result<YuvFrame, GpuError> {
        let nv12 = extract_nv12(sample, self.main.display)?;
        if let Some(zc) = &self.gpu.zero_copy {
            let dst = zc.pool.get(&self.gpu.device, nv12.coded.0, nv12.coded.1)?;
            // SAFETY: both textures belong to this device; dimensions match.
            unsafe {
                self.gpu.context.CopySubresourceRegion(
                    &dst.inner().texture,
                    0,
                    0,
                    0,
                    0,
                    &nv12.texture,
                    nv12.subresource,
                    None,
                );
                self.gpu.context.Flush();
            }
            let surface = Arc::new(Nv12Picture {
                generation: zc.generation,
                main: dst,
                aux: None,
            });
            return YuvFrame::from_gpu(
                Sampling::Half,
                (nv12.display.0 as u32, nv12.display.1 as u32),
                surface,
                Instant::now(),
            )
            .map_err(|e| GpuError::new("decoded picture", e));
        }
        let staging = self.main.staging(&self.gpu, nv12.coded.0, nv12.coded.1)?;
        // SAFETY: staging matches coded size; fence/Map synchronizes before reading.
        unsafe {
            self.gpu.context.CopySubresourceRegion(
                &staging,
                0,
                0,
                0,
                0,
                &nv12.texture,
                nv12.subresource,
                None,
            );
            if let Some(fence) = &self.gpu.fence {
                fence.wait()?;
            }
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.gpu
                .context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .at("map the copy-back texture")?;
            let pitch = mapped.RowPitch as usize;
            let rows = nv12.coded.1 as usize;
            let base = mapped.pData as *const u8;
            let luma = std::slice::from_raw_parts(base, pitch * rows);
            let chroma = std::slice::from_raw_parts(base.add(pitch * rows), pitch * rows / 2);
            let frame = nv12_to_i420(
                &self.pool,
                luma,
                chroma,
                pitch,
                nv12.display.0,
                nv12.display.1,
            );
            self.gpu.context.Unmap(&staging, 0);
            frame
        }
    }

    fn finish_dual(
        &mut self,
        main_sample: &IMFSample,
        aux_sample: &IMFSample,
    ) -> Result<YuvFrame, GpuError> {
        let main_nv12 = extract_nv12(main_sample, self.main.display)?;
        let aux_display = self.aux.as_ref().and_then(|s| s.display);
        let aux_nv12 = extract_nv12(aux_sample, aux_display)?;
        if main_nv12.display != aux_nv12.display {
            return Err(GpuError::new(
                "recombine",
                format!(
                    "main picture is {:?} but aux picture is {:?}",
                    main_nv12.display, aux_nv12.display
                ),
            ));
        }
        let (w, h) = main_nv12.display;
        if let Some(zc) = &self.gpu.zero_copy {
            let main_dst = zc
                .pool
                .get(&self.gpu.device, main_nv12.coded.0, main_nv12.coded.1)?;
            let aux_dst = zc
                .pool
                .get(&self.gpu.device, aux_nv12.coded.0, aux_nv12.coded.1)?;
            // SAFETY: all textures belong to this device; coded dimensions match.
            unsafe {
                self.gpu.context.CopySubresourceRegion(
                    &main_dst.inner().texture,
                    0,
                    0,
                    0,
                    0,
                    &main_nv12.texture,
                    main_nv12.subresource,
                    None,
                );
                self.gpu.context.CopySubresourceRegion(
                    &aux_dst.inner().texture,
                    0,
                    0,
                    0,
                    0,
                    &aux_nv12.texture,
                    aux_nv12.subresource,
                    None,
                );
                self.gpu.context.Flush();
            }
            let surface = Arc::new(Nv12Picture {
                generation: zc.generation,
                main: main_dst,
                aux: Some(aux_dst),
            });
            return YuvFrame::from_gpu(
                Sampling::Full,
                (w as u32, h as u32),
                surface,
                Instant::now(),
            )
            .map_err(|e| GpuError::new("decoded picture", e));
        }
        let main_staging = self
            .main
            .staging(&self.gpu, main_nv12.coded.0, main_nv12.coded.1)?;
        let aux_staging = self
            .aux
            .as_mut()
            .expect("aux stream present for dual decode")
            .staging(&self.gpu, aux_nv12.coded.0, aux_nv12.coded.1)?;
        // SAFETY: both staging textures match their coded sizes; one fence
        // synchronizes both copies before mapping and unmapping both.
        unsafe {
            self.gpu.context.CopySubresourceRegion(
                &main_staging,
                0,
                0,
                0,
                0,
                &main_nv12.texture,
                main_nv12.subresource,
                None,
            );
            self.gpu.context.CopySubresourceRegion(
                &aux_staging,
                0,
                0,
                0,
                0,
                &aux_nv12.texture,
                aux_nv12.subresource,
                None,
            );
            if let Some(fence) = &self.gpu.fence {
                fence.wait()?;
            }
            let mut m_map = D3D11_MAPPED_SUBRESOURCE::default();
            self.gpu
                .context
                .Map(&main_staging, 0, D3D11_MAP_READ, 0, Some(&mut m_map))
                .at("map the main copy-back texture")?;
            let mut a_map = D3D11_MAPPED_SUBRESOURCE::default();
            let aux_map_res = self
                .gpu
                .context
                .Map(&aux_staging, 0, D3D11_MAP_READ, 0, Some(&mut a_map))
                .at("map the aux copy-back texture");
            if let Err(e) = aux_map_res {
                self.gpu.context.Unmap(&main_staging, 0);
                return Err(e);
            }
            let m_pitch = m_map.RowPitch as usize;
            let m_rows = main_nv12.coded.1 as usize;
            let m_base = m_map.pData as *const u8;
            let main_y = std::slice::from_raw_parts(m_base, m_pitch * m_rows);
            let main_uv =
                std::slice::from_raw_parts(m_base.add(m_pitch * m_rows), m_pitch * m_rows / 2);

            let a_pitch = a_map.RowPitch as usize;
            let a_rows = aux_nv12.coded.1 as usize;
            let a_base = a_map.pData as *const u8;
            let aux_y = std::slice::from_raw_parts(a_base, a_pitch * a_rows);
            let aux_uv =
                std::slice::from_raw_parts(a_base.add(a_pitch * a_rows), a_pitch * a_rows / 2);

            let frame = nv12_pair_to_yuv444(
                &self.pool, main_y, main_uv, m_pitch, aux_y, aux_uv, a_pitch, w, h,
            );
            self.gpu.context.Unmap(&aux_staging, 0);
            self.gpu.context.Unmap(&main_staging, 0);
            frame
        }
    }

    /// Once per decoder, a note when pictures have stayed held for
    /// [`HELD_NOTE_UNITS`] units in a row. They are never drained (see
    /// `VideoDecoder::has_pending`), so they show late rather than not at all.
    pub fn take_held_note(&mut self) -> Option<String> {
        if self.held_noted || self.held_units < HELD_NOTE_UNITS {
            return None;
        }
        self.held_noted = true;
        Some(format!(
            "decoder: gpu holds {} pictures after {} units in a row; they show that many units late",
            self.held, self.held_units
        ))
    }

    /// As `CpuDecoder::reset`: new decoders on the same device.
    pub fn reset(&mut self, chroma: ChromaMode) -> Result<(), GpuError> {
        self.main = Stream::new(&self.gpu)?;
        self.aux = match chroma {
            ChromaMode::Dual420 => Some(Stream::new(&self.gpu)?),
            _ => None,
        };
        self.held = 0;
        self.held_units = 0;
        Ok(())
    }
}

struct ExtractedNv12 {
    texture: ID3D11Texture2D,
    subresource: u32,
    coded: (u32, u32),
    display: (usize, usize),
}

fn extract_nv12(
    sample: &IMFSample,
    display: Option<(u32, u32)>,
) -> Result<ExtractedNv12, GpuError> {
    // SAFETY: plain COM queries on a live MFT output sample; raw interface
    // pointer from `GetResource` is checked and adopted once.
    unsafe {
        let buffer = sample.GetBufferByIndex(0).at("output buffer")?;
        let dxgi: IMFDXGIBuffer = buffer.cast().map_err(|_| {
            GpuError::new("decoder", "output is not a GPU texture (software decode)")
        })?;
        let mut raw = std::ptr::null_mut();
        dxgi.GetResource(&ID3D11Texture2D::IID, &mut raw)
            .at("output texture")?;
        let texture = ID3D11Texture2D::from_raw(raw);
        let subresource = dxgi.GetSubresourceIndex().at("output subresource")?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        texture.GetDesc(&mut desc);
        if desc.Format != DXGI_FORMAT_NV12 {
            return Err(GpuError::new(
                "decoder",
                format!("output is {:?}, not NV12", desc.Format),
            ));
        }
        let (dw, dh) = display.unwrap_or((desc.Width, desc.Height));
        let w = dw.min(desc.Width) as usize & !1;
        let h = dh.min(desc.Height) as usize & !1;
        Ok(ExtractedNv12 {
            texture,
            subresource,
            coded: (desc.Width, desc.Height),
            display: (w, h),
        })
    }
}

/// COM for this thread (multithreaded) and Media Foundation for the
/// process, once.
fn com_and_mf() -> Result<(), GpuError> {
    // SAFETY: no reserved pointer.
    let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    if !crate::com_init::com_init_usable(hr.0) {
        return Err(GpuError::new("COM", format!("{:#010x}", hr.0 as u32)));
    }
    static STARTED: OnceLock<Result<(), GpuError>> = OnceLock::new();
    STARTED
        .get_or_init(|| {
            // SAFETY: plain call; it is reference counted and never shut
            // down, so it lives as long as the process.
            unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE) }.at("Media Foundation startup")
        })
        .clone()
}

impl Gpu {
    fn new() -> Result<Self, GpuError> {
        let mut device = None;
        let mut context = None;
        // SAFETY: the out pointers are live locals; no adapter goes with
        // D3D_DRIVER_TYPE_HARDWARE (the default adapter).
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        }
        .at("no D3D11 device with video support")?;
        let device: ID3D11Device = device.ok_or_else(|| GpuError::new("D3D11", "no device"))?;
        let context: ID3D11DeviceContext =
            context.ok_or_else(|| GpuError::new("D3D11", "no context"))?;
        // Platform: the Media Foundation decoder uses the device from its own threads.
        let mt: ID3D11Multithread = device.cast().at("D3D11 multithread")?;
        // SAFETY: plain call on a live interface.
        let _ = unsafe { mt.SetMultithreadProtected(true) };
        let manager = make_dxgi_manager(&device)?;
        Ok(Self {
            adapter: adapter_name(&device),
            fence: Fence::new(&device, &context).ok(),
            zero_copy: None,
            device,
            context,
            manager,
        })
    }

    fn from_shared(shared: &SharedD3d11) -> Result<Self, GpuError> {
        let _probe = Nv12Texture::new(&shared.device, 64, 64)?;
        let manager = make_dxgi_manager(&shared.device)?;
        Ok(Self {
            device: shared.device.clone(),
            context: shared.context.clone(),
            manager,
            adapter: shared.adapter.clone(),
            fence: None,
            zero_copy: Some(ZeroCopy {
                generation: shared.generation,
                pool: Nv12Pool::new(NV12_POOL_KEEP),
            }),
        })
    }
}

fn make_dxgi_manager(device: &ID3D11Device) -> Result<IMFDXGIDeviceManager, GpuError> {
    let mut token = 0u32;
    let mut manager = None;
    // SAFETY: the out pointers are live locals.
    unsafe { MFCreateDXGIDeviceManager(&mut token, &mut manager) }.at("DXGI device manager")?;
    let manager: IMFDXGIDeviceManager =
        manager.ok_or_else(|| GpuError::new("DXGI device manager", "none"))?;
    // SAFETY: the device is live; the token is the manager's.
    unsafe { manager.ResetDevice(device, token) }.at("DXGI device manager reset")?;
    Ok(manager)
}

fn adapter_name(device: &ID3D11Device) -> String {
    let desc = device
        .cast::<IDXGIDevice>()
        // SAFETY: plain calls on live interfaces.
        .and_then(|d| unsafe { d.GetAdapter() })
        // SAFETY: as above.
        .and_then(|a| unsafe { a.GetDesc() });
    match desc {
        Ok(desc) => {
            let end = desc.Description.iter().position(|&c| c == 0).unwrap_or(128);
            String::from_utf16_lossy(&desc.Description[..end])
        }
        Err(_) => "unknown adapter".to_owned(),
    }
}

/// One Media Foundation H.264 decoder and its copy-back texture.
struct Stream {
    mft: IMFTransform,
    /// Set once the first SPS gave the input and output types.
    streaming: bool,
    /// The display size (after cropping) from the newest SPS.
    display: Option<(u32, u32)>,
    staging: Option<(ID3D11Texture2D, u32, u32)>,
    time: i64,
    /// Pictures the decoder handed out since the last `take_released`.
    released: u32,
}

impl Stream {
    fn new(gpu: &Gpu) -> Result<Self, GpuError> {
        // SAFETY: plain COM creation of an in-process class.
        let mft: IMFTransform =
            unsafe { CoCreateInstance(&CLSID_MSH264DecoderMFT, None, CLSCTX_INPROC_SERVER) }
                .at("the Windows H.264 decoder is not installed")?;
        // SAFETY: plain calls on a live interface.
        unsafe {
            let attrs = mft.GetAttributes().at("decoder attributes")?;
            if attrs.GetUINT32(&MF_SA_D3D11_AWARE).unwrap_or(0) == 0 {
                return Err(GpuError::new("decoder", "not D3D11 aware"));
            }
            attrs
                .SetUINT32(&CODECAPI_AVLowLatencyMode, 1)
                .at("low-latency mode")?;
            mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, gpu.manager.as_raw() as usize)
                .at("the decoder refused the D3D11 device (no hardware H.264 decoder)")?;
        }
        Ok(Self {
            mft,
            streaming: false,
            display: None,
            staging: None,
            time: 0,
            released: 0,
        })
    }

    /// Sets the input and output types from the first SPS.
    fn start(&mut self, width: u32, height: u32) -> Result<(), GpuError> {
        // SAFETY: plain calls on live interfaces.
        unsafe {
            let input = MFCreateMediaType().at("media type")?;
            input
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .at("input type")?;
            input
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)
                .at("input type")?;
            input
                .SetUINT64(
                    &MF_MT_FRAME_SIZE,
                    (u64::from(width) << 32) | u64::from(height),
                )
                .at("input type")?;
            self.mft.SetInputType(0, &input, 0).at("input type H.264")?;
            self.output_nv12()?;
            self.mft
                .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)
                .at("begin streaming")?;
            self.mft
                .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)
                .at("start of stream")?;
            let info = self.mft.GetOutputStreamInfo(0).at("output stream info")?;
            if info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 == 0 {
                return Err(GpuError::new("decoder", "decodes in software only"));
            }
        }
        self.streaming = true;
        Ok(())
    }

    fn output_nv12(&self) -> Result<(), GpuError> {
        for i in 0.. {
            // SAFETY: plain calls on live interfaces.
            let ty = unsafe { self.mft.GetOutputAvailableType(0, i) }.at("no NV12 output")?;
            // SAFETY: as above.
            if unsafe { ty.GetGUID(&MF_MT_SUBTYPE) }.ok() == Some(MFVideoFormat_NV12) {
                // SAFETY: as above; `ty` is one of the MFT's own types.
                return unsafe { self.mft.SetOutputType(0, &ty, 0) }.at("output type NV12");
            }
        }
        unreachable!("the loop returns")
    }

    /// Feeds one access unit into the MFT, draining only if the MFT reports
    /// `MF_E_NOTACCEPTING`.
    fn feed(&mut self, unit: &[u8]) -> Result<Option<IMFSample>, GpuError> {
        let has_sps = h264::has_sps(unit);
        if has_sps && let Some(Ok(sps)) = h264::find_sps(unit) {
            self.display = Some((sps.width, sps.height));
            if !self.streaming {
                self.start(sps.width, sps.height)?;
            }
        }
        if !self.streaming {
            return Err(GpuError::new("decode", "no SPS before the first picture"));
        }
        // Platform: the decoder holds every picture until its buffer is full unless the
        // SPS says there is no reorder delay.
        let restricted = if has_sps {
            h264::without_reorder_delay(unit)
        } else {
            None
        };
        let sample = self.sample(restricted.as_deref().unwrap_or(unit))?;
        let mut pre = None;
        // SAFETY: plain call on live interfaces.
        match unsafe { self.mft.ProcessInput(0, &sample, 0) } {
            Ok(()) => {}
            Err(e) if e.code() == MF_E_NOTACCEPTING => {
                pre = self.drain_sample()?;
                // SAFETY: as above.
                unsafe { self.mft.ProcessInput(0, &sample, 0) }.at("decoder input")?;
            }
            Err(e) => return Err(e).at("decoder input"),
        }
        Ok(pre)
    }

    fn take_released(&mut self) -> u32 {
        std::mem::take(&mut self.released)
    }

    fn sample(&mut self, unit: &[u8]) -> Result<IMFSample, GpuError> {
        let len = u32::try_from(unit.len()).map_err(|_| GpuError::new("decode", "unit too big"))?;
        // SAFETY: the buffer is locked for exactly `len` bytes while the
        // copy runs, then unlocked.
        unsafe {
            let buffer = MFCreateMemoryBuffer(len).at("input buffer")?;
            let mut ptr = std::ptr::null_mut();
            buffer.Lock(&mut ptr, None, None).at("input buffer lock")?;
            std::ptr::copy_nonoverlapping(unit.as_ptr(), ptr, unit.len());
            buffer.Unlock().at("input buffer unlock")?;
            buffer.SetCurrentLength(len).at("input buffer length")?;
            let sample = MFCreateSample().at("input sample")?;
            sample.AddBuffer(&buffer).at("input sample")?;
            sample.SetSampleTime(self.time).at("sample time")?;
            sample.SetSampleDuration(166_667).at("sample time")?;
            self.time += 166_667;
            Ok(sample)
        }
    }

    /// Drains every sample the decoder has ready and keeps the newest.
    fn drain_sample(&mut self) -> Result<Option<IMFSample>, GpuError> {
        let mut newest = None;
        loop {
            let mut out = [MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: ManuallyDrop::new(None),
                dwStatus: 0,
                pEvents: ManuallyDrop::new(None),
            }];
            let mut status = 0u32;
            // SAFETY: one output buffer; the decoder provides the sample.
            let result = unsafe { self.mft.ProcessOutput(0, &mut out, &mut status) };
            // SAFETY: each field is taken once, so the references the
            // decoder handed over are released exactly once.
            let (sample, _events) = unsafe {
                (
                    ManuallyDrop::take(&mut out[0].pSample),
                    ManuallyDrop::take(&mut out[0].pEvents),
                )
            };
            match result {
                Ok(()) => {
                    if let Some(sample) = sample {
                        newest = Some(sample);
                        self.released += 1;
                    }
                }
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(newest),
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => self.output_nv12()?,
                Err(e) => return Err(e).at("decoder output"),
            }
        }
    }

    fn staging(&mut self, gpu: &Gpu, width: u32, height: u32) -> Result<ID3D11Texture2D, GpuError> {
        if let Some((t, w, h)) = &self.staging
            && (*w, *h) == (width, height)
        {
            return Ok(t.clone());
        }
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut texture = None;
        // SAFETY: the descriptor and out pointer are live locals.
        unsafe { gpu.device.CreateTexture2D(&desc, None, Some(&mut texture)) }
            .at("copy-back texture")?;
        let texture = texture.ok_or_else(|| GpuError::new("copy-back texture", "none"))?;
        self.staging = Some((texture.clone(), width, height));
        Ok(texture)
    }
}

/// Tight I420 at `w` x `h` from an NV12 picture whose rows are `pitch`
/// bytes apart.
fn nv12_to_i420(
    pool: &YuvPool,
    luma: &[u8],
    chroma: &[u8],
    pitch: usize,
    w: usize,
    h: usize,
) -> Result<YuvFrame, GpuError> {
    let (cw, ch) = (w / 2, h / 2);
    let mut y = pool.get(w * h);
    let mut u = pool.get(cw * ch);
    let mut v = pool.get(cw * ch);
    for (row, out) in y
        .as_mut_slice()
        .chunks_exact_mut(w.max(1))
        .take(h)
        .enumerate()
    {
        out.copy_from_slice(&luma[row * pitch..row * pitch + w]);
    }
    let rows = u
        .as_mut_slice()
        .chunks_exact_mut(cw.max(1))
        .zip(v.as_mut_slice().chunks_exact_mut(cw.max(1)))
        .take(ch);
    for (row, (u_row, v_row)) in rows.enumerate() {
        let src = &chroma[row * pitch..row * pitch + 2 * cw];
        for ((pair, u), v) in src.as_chunks::<2>().0.iter().zip(u_row).zip(v_row) {
            *u = pair[0];
            *v = pair[1];
        }
    }
    let size = (w as u32, h as u32);
    YuvFrame::new(size, y, u, v, Instant::now()).map_err(|e| GpuError::new("decoded picture", e))
}

/// Fused Dual420 NV12 -> tight 4:4:4 conversion: skips both intermediate
/// `YuvFrame` allocations and avoids copying `main_y` twice.
#[allow(
    clippy::too_many_arguments,
    reason = "mapped main and aux NV12 luma/chroma slices and pitches"
)]
fn nv12_pair_to_yuv444(
    pool: &YuvPool,
    main_y: &[u8],
    main_uv: &[u8],
    main_pitch: usize,
    aux_y: &[u8],
    aux_uv: &[u8],
    aux_pitch: usize,
    w: usize,
    h: usize,
) -> Result<YuvFrame, GpuError> {
    let half = h / 2;
    let cw = w / 2;
    let mut y = pool.get(w * h);
    let mut u = pool.get(w * h);
    let mut v = pool.get(w * h);
    for (row, out) in y
        .as_mut_slice()
        .chunks_exact_mut(w.max(1))
        .take(h)
        .enumerate()
    {
        out.copy_from_slice(&main_y[row * main_pitch..row * main_pitch + w]);
    }
    let rows = u
        .as_mut_slice()
        .chunks_exact_mut(w.max(1))
        .zip(v.as_mut_slice().chunks_exact_mut(w.max(1)))
        .take(h);
    for (row, (u_row, v_row)) in rows.enumerate() {
        let by = row / 2;
        if row.is_multiple_of(2) {
            let m_src = &main_uv[by * main_pitch..by * main_pitch + 2 * cw];
            let a_src = &aux_uv[by * aux_pitch..by * aux_pitch + 2 * cw];
            for (((u_pair, v_pair), m_pair), a_pair) in u_row
                .as_chunks_mut::<2>()
                .0
                .iter_mut()
                .zip(v_row.as_chunks_mut::<2>().0.iter_mut())
                .zip(m_src.as_chunks::<2>().0.iter())
                .zip(a_src.as_chunks::<2>().0.iter())
            {
                u_pair[0] = m_pair[0];
                u_pair[1] = a_pair[0];
                v_pair[0] = m_pair[1];
                v_pair[1] = a_pair[1];
            }
        } else {
            u_row.copy_from_slice(&aux_y[by * aux_pitch..by * aux_pitch + w]);
            v_row.copy_from_slice(&aux_y[(half + by) * aux_pitch..(half + by) * aux_pitch + w]);
        }
    }
    YuvFrame::sampled(
        Sampling::Full,
        (w as u32, h as u32),
        y,
        u,
        v,
        Instant::now(),
    )
    .map_err(|e| GpuError::new("decoded picture", e))
}
