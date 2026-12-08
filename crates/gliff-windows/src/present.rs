//! `Presenter`: the D3D11 device, the flip-model swap chain and the two
//! passes of `present.hlsl` (4:2:0 or 4:4:4 planes on the GPU, BT.709 in the
//! shader).
//!
//! One picture: zero-copy GPU frames (`Nv12Picture`) bind their VRAM NV12
//! shader resource views directly (`ps_nv12` or `ps_dual_nv12`), while
//! CPU/readback frames upload three `R8_UNORM` planes (`ps_yuv`). Pass 1
//! converts into a stream-sized RGB texture, and `ps_blit` draws that into the
//! layout rect of the back buffer, which is cleared to black first.
//! `Present(1, 0)` shows it at the next vsync. A device
//! loss is reported, not handled here: the app drops the presenter and
//! builds a new one on the same window (a swap chain is bound to its
//! `HWND`, so the old one must go first).

use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;

use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Foundation::DXGI_STATUS_OCCLUDED;
use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
use windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCOMPILE_OPTIMIZATION_LEVEL3;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D11::D3D11_BIND_CONSTANT_BUFFER;
use windows::Win32::Graphics::Direct3D11::D3D11_BIND_RENDER_TARGET;
use windows::Win32::Graphics::Direct3D11::D3D11_BIND_SHADER_RESOURCE;
use windows::Win32::Graphics::Direct3D11::D3D11_BLEND_DESC;
use windows::Win32::Graphics::Direct3D11::D3D11_BLEND_INV_SRC_ALPHA;
use windows::Win32::Graphics::Direct3D11::D3D11_BLEND_ONE;
use windows::Win32::Graphics::Direct3D11::D3D11_BLEND_OP_ADD;
use windows::Win32::Graphics::Direct3D11::D3D11_BUFFER_DESC;
use windows::Win32::Graphics::Direct3D11::D3D11_COLOR_WRITE_ENABLE_ALL;
use windows::Win32::Graphics::Direct3D11::D3D11_COMPARISON_NEVER;
use windows::Win32::Graphics::Direct3D11::D3D11_CREATE_DEVICE_BGRA_SUPPORT;
use windows::Win32::Graphics::Direct3D11::D3D11_CREATE_DEVICE_FLAG;
use windows::Win32::Graphics::Direct3D11::D3D11_CREATE_DEVICE_VIDEO_SUPPORT;
use windows::Win32::Graphics::Direct3D11::D3D11_FILTER;
use windows::Win32::Graphics::Direct3D11::D3D11_FILTER_MIN_MAG_MIP_LINEAR;
use windows::Win32::Graphics::Direct3D11::D3D11_FILTER_MIN_MAG_MIP_POINT;
use windows::Win32::Graphics::Direct3D11::D3D11_RENDER_TARGET_BLEND_DESC;
use windows::Win32::Graphics::Direct3D11::D3D11_SAMPLER_DESC;
use windows::Win32::Graphics::Direct3D11::D3D11_SDK_VERSION;
use windows::Win32::Graphics::Direct3D11::D3D11_TEXTURE_ADDRESS_CLAMP;
use windows::Win32::Graphics::Direct3D11::D3D11_TEXTURE2D_DESC;
use windows::Win32::Graphics::Direct3D11::D3D11_USAGE_DEFAULT;
use windows::Win32::Graphics::Direct3D11::D3D11_VIEWPORT;
use windows::Win32::Graphics::Direct3D11::D3D11CreateDevice;
use windows::Win32::Graphics::Direct3D11::ID3D11BlendState;
use windows::Win32::Graphics::Direct3D11::ID3D11Buffer;
use windows::Win32::Graphics::Direct3D11::ID3D11Device;
use windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext;
use windows::Win32::Graphics::Direct3D11::ID3D11Multithread;
use windows::Win32::Graphics::Direct3D11::ID3D11PixelShader;
use windows::Win32::Graphics::Direct3D11::ID3D11RenderTargetView;
use windows::Win32::Graphics::Direct3D11::ID3D11SamplerState;
use windows::Win32::Graphics::Direct3D11::ID3D11ShaderResourceView;
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Graphics::Direct3D11::ID3D11VertexShader;
use windows::Win32::Graphics::Dxgi::Common::DXGI_ALPHA_MODE_IGNORE;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8_UNORM;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_UNKNOWN;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::Win32::Graphics::Dxgi::CreateDXGIFactory2;
use windows::Win32::Graphics::Dxgi::DXGI_CREATE_FACTORY_FLAGS;
use windows::Win32::Graphics::Dxgi::DXGI_ERROR_DEVICE_REMOVED;
use windows::Win32::Graphics::Dxgi::DXGI_ERROR_DEVICE_RESET;
use windows::Win32::Graphics::Dxgi::DXGI_ERROR_NOT_FOUND;
use windows::Win32::Graphics::Dxgi::DXGI_GPU_PREFERENCE;
use windows::Win32::Graphics::Dxgi::DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE;
use windows::Win32::Graphics::Dxgi::DXGI_GPU_PREFERENCE_MINIMUM_POWER;
use windows::Win32::Graphics::Dxgi::DXGI_MWA_NO_ALT_ENTER;
use windows::Win32::Graphics::Dxgi::DXGI_PRESENT;
use windows::Win32::Graphics::Dxgi::DXGI_SCALING_STRETCH;
use windows::Win32::Graphics::Dxgi::DXGI_SWAP_CHAIN_DESC1;
use windows::Win32::Graphics::Dxgi::DXGI_SWAP_CHAIN_FLAG;
use windows::Win32::Graphics::Dxgi::DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT;
use windows::Win32::Graphics::Dxgi::DXGI_SWAP_EFFECT_FLIP_DISCARD;
use windows::Win32::Graphics::Dxgi::DXGI_USAGE_RENDER_TARGET_OUTPUT;
use windows::Win32::Graphics::Dxgi::IDXGIAdapter;
use windows::Win32::Graphics::Dxgi::IDXGIAdapter1;
use windows::Win32::Graphics::Dxgi::IDXGIFactory6;
use windows::Win32::Graphics::Dxgi::IDXGISwapChain2;
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::Graphics::Gdi::MONITOR_DEFAULTTONEAREST;
use windows::Win32::Graphics::Gdi::MonitorFromWindow;
use windows::core::Interface;
use windows::core::PCSTR;
use windows::core::s;

use crate::cli::AdapterChoice;
use crate::gpu_decode::Nv12Picture;
use crate::gpu_decode::SharedD3d11;
use crate::layout::Filter;
use crate::layout::Viewport;
use crate::output_list::OutputList;
use crate::output_list::enum_outputs_ended;
use crate::output_list::output_list;
use crate::present_log::PresentOutcome;
use crate::present_math::PRESENT_HLSL;
use crate::stats_out::AdapterInfo;
use crate::stats_out::SwapChainInfo;
use crate::yuv::GpuDevice;
use crate::yuv::Sampling;
use crate::yuv::YuvFrame;

static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

/// Two buffers, flip-discard: the minimum for flip model, and with a
/// frame latency of 1 the waitable paces us to the display.
const BUFFERS: u32 = 2;
/// The `SyncInterval` of every `Present`.
const SYNC_INTERVAL: u32 = 1;
const MAX_FRAME_LATENCY: u32 = 1;
const BACK_FORMAT: DXGI_FORMAT = DXGI_FORMAT_B8G8R8A8_UNORM;
/// The swap chain's flags, kept on every `ResizeBuffers`. No
/// `ALLOW_TEARING`.
const SWAP_FLAGS: DXGI_SWAP_CHAIN_FLAG = DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT;

struct Planes {
    size: (u32, u32),
    cpu: Option<CpuPlanes>,
    rgb_rtv: ID3D11RenderTargetView,
    rgb_srv: Option<ID3D11ShaderResourceView>,
}

struct CpuPlanes {
    sampling: Sampling,
    y: ID3D11Texture2D,
    u: ID3D11Texture2D,
    v: ID3D11Texture2D,
    srvs: [Option<ID3D11ShaderResourceView>; 3],
}

struct StatsTexture {
    text: String,
    dpi: u32,
    top: u32,
    client: (u32, u32),
    srv: Option<ID3D11ShaderResourceView>,
    viewport: Viewport,
}

/// The device, swap chain and pipeline for one window.
pub struct Presenter {
    overlay: Option<StatsTexture>,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    video_capable: bool,
    generation: u64,
    swap_chain: IDXGISwapChain2,
    waitable: HANDLE,
    size: (u32, u32),
    back: Option<ID3D11RenderTargetView>,
    planes: Option<Planes>,
    /// Whether `planes.rgb` holds a converted picture.
    has_picture: bool,
    vs: ID3D11VertexShader,
    ps_yuv: ID3D11PixelShader,
    ps_nv12: ID3D11PixelShader,
    ps_dual_nv12: ID3D11PixelShader,
    ps_blit: ID3D11PixelShader,
    ps_stats: ID3D11PixelShader,
    frame_params: ID3D11Buffer,
    last_half_h: u32,
    stats_blend: ID3D11BlendState,
    point: Option<ID3D11SamplerState>,
    linear: Option<ID3D11SamplerState>,
    adapter: AdapterInfo,
}

impl Presenter {
    /// Device on the chosen adapter, FLIP_DISCARD, 2
    /// buffers, B8G8R8A8, the frame-latency waitable at latency 1,
    /// `DXGI_MWA_NO_ALT_ENTER`; HLSL compiled once with `D3DCompile`.
    pub fn new(hwnd: HWND, size: (u32, u32), choice: AdapterChoice) -> windows::core::Result<Self> {
        // SAFETY: plain factory creation; the flags are valid.
        let factory: IDXGIFactory6 = unsafe { CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))? };
        // SAFETY: `hwnd` is our live window.
        let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
        let adapter = pick_adapter(&factory, choice, monitor)?;

        let mut device = None;
        let mut context = None;
        let base: Option<IDXGIAdapter> = adapter.as_ref().map(Interface::cast).transpose()?;
        let driver = match adapter {
            Some(_) => D3D_DRIVER_TYPE_UNKNOWN,
            None => D3D_DRIVER_TYPE_HARDWARE,
        };
        // SAFETY: the out pointers are live locals; an explicit adapter
        // goes with D3D_DRIVER_TYPE_UNKNOWN, none with HARDWARE.
        let video_capable = unsafe {
            D3D11CreateDevice(
                base.as_ref(),
                driver,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .is_ok()
        };
        if !video_capable {
            // SAFETY: fallback without video support when the driver refuses it.
            unsafe {
                D3D11CreateDevice(
                    base.as_ref(),
                    driver,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_FLAG(0),
                    Some(&[D3D_FEATURE_LEVEL_11_0]),
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    Some(&mut context),
                )?;
            }
        }
        let device: ID3D11Device = device.expect("D3D11CreateDevice succeeded without a device");
        let context: ID3D11DeviceContext =
            context.expect("D3D11CreateDevice succeeded without a context");
        let video_capable = if video_capable {
            device
                .cast::<ID3D11Multithread>()
                // SAFETY: enables thread-safe immediate-context sharing with GPU decode.
                .map(|mt| unsafe {
                    let _ = mt.SetMultithreadProtected(true);
                })
                .is_ok()
        } else {
            false
        };
        let generation = NEXT_GENERATION.fetch_add(1, Ordering::Relaxed);
        let info = adapter_info(&device, choice, monitor)?;

        let size = (size.0.max(1), size.1.max(1));
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: size.0,
            Height: size.1,
            Format: BACK_FORMAT,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: BUFFERS,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
            AlphaMode: DXGI_ALPHA_MODE_IGNORE,
            Flags: SWAP_FLAGS.0 as u32,
            ..Default::default()
        };
        // SAFETY: `desc` is a live local; `hwnd` has no swap chain (the
        // app drops the previous presenter first).
        let swap_chain =
            unsafe { factory.CreateSwapChainForHwnd(&device, hwnd, &desc, None, None)? };
        let swap_chain: IDXGISwapChain2 = swap_chain.cast()?;
        // SAFETY: COM calls on the swap chain just created.
        let waitable = unsafe {
            swap_chain.SetMaximumFrameLatency(MAX_FRAME_LATENCY)?;
            factory.MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER)?;
            swap_chain.GetFrameLatencyWaitableObject()
        };

        let vs_code = compile(s!("vs_full"), s!("vs_5_0"))?;
        let yuv_code = compile(s!("ps_yuv"), s!("ps_5_0"))?;
        let nv12_code = compile(s!("ps_nv12"), s!("ps_5_0"))?;
        let dual_nv12_code = compile(s!("ps_dual_nv12"), s!("ps_5_0"))?;
        let blit_code = compile(s!("ps_blit"), s!("ps_5_0"))?;
        let stats_code = compile(s!("ps_stats"), s!("ps_5_0"))?;
        let mut ps_stats = None;
        let mut stats_blend = None;
        let mut blend = D3D11_BLEND_DESC::default();
        blend.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
            BlendEnable: true.into(),
            SrcBlend: D3D11_BLEND_ONE,
            DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
            BlendOp: D3D11_BLEND_OP_ADD,
            SrcBlendAlpha: D3D11_BLEND_ONE,
            DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
            BlendOpAlpha: D3D11_BLEND_OP_ADD,
            RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
        };
        let mut vs = None;
        let mut ps_yuv = None;
        let mut ps_nv12 = None;
        let mut ps_dual_nv12 = None;
        let mut ps_blit = None;
        let mut frame_params = None;
        let cb_desc = D3D11_BUFFER_DESC {
            ByteWidth: 16,
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
            StructureByteStride: 0,
        };
        // SAFETY: the byte code slices are live blobs from D3DCompile.
        unsafe {
            device.CreatePixelShader(blob_bytes(&stats_code), None, Some(&mut ps_stats))?;
            device.CreateBlendState(&blend, Some(&mut stats_blend))?;
            device.CreateVertexShader(blob_bytes(&vs_code), None, Some(&mut vs))?;
            device.CreatePixelShader(blob_bytes(&yuv_code), None, Some(&mut ps_yuv))?;
            device.CreatePixelShader(blob_bytes(&nv12_code), None, Some(&mut ps_nv12))?;
            device.CreatePixelShader(blob_bytes(&dual_nv12_code), None, Some(&mut ps_dual_nv12))?;
            device.CreatePixelShader(blob_bytes(&blit_code), None, Some(&mut ps_blit))?;
            device.CreateBuffer(&cb_desc, None, Some(&mut frame_params))?;
        }
        let point = sampler(&device, D3D11_FILTER_MIN_MAG_MIP_POINT)?;
        let linear = sampler(&device, D3D11_FILTER_MIN_MAG_MIP_LINEAR)?;

        let mut presenter = Self {
            overlay: None,
            device,
            context,
            video_capable,
            generation,
            swap_chain,
            waitable,
            size,
            back: None,
            planes: None,
            has_picture: false,
            vs: vs.expect("CreateVertexShader succeeded without a shader"),
            ps_yuv: ps_yuv.expect("CreatePixelShader succeeded without ps_yuv"),
            ps_nv12: ps_nv12.expect("CreatePixelShader succeeded without ps_nv12"),
            ps_dual_nv12: ps_dual_nv12.expect("CreatePixelShader succeeded without ps_dual_nv12"),
            ps_blit: ps_blit.expect("CreatePixelShader succeeded without ps_blit"),
            ps_stats: ps_stats.expect("CreatePixelShader succeeded without ps_stats"),
            frame_params: frame_params.expect("CreateBuffer succeeded without frame_params"),
            last_half_h: 0,
            stats_blend: stats_blend.expect("CreateBlendState succeeded without stats_blend"),
            point,
            linear,
            adapter: info,
        };
        presenter.back = Some(presenter.back_view()?);
        Ok(presenter)
    }

    /// The frame-latency waitable: signalled when a new frame may be
    /// presented without queueing behind the display.
    pub fn waitable(&self) -> HANDLE {
        self.waitable
    }

    /// The swap chain's size in pixels.
    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    pub fn adapter(&self) -> &AdapterInfo {
        &self.adapter
    }

    /// A shareable handle to this D3D11 video device for zero-copy GPU decode.
    pub fn gpu_device(&self) -> Option<Arc<dyn GpuDevice>> {
        if !self.video_capable {
            return None;
        }
        Some(Arc::new(SharedD3d11 {
            device: self.device.clone(),
            context: self.context.clone(),
            adapter: self.adapter.name.clone(),
            generation: self.generation,
        }))
    }

    /// The swap chain as created, for the stats file.
    pub fn swap_chain_info(&self) -> SwapChainInfo {
        SwapChainInfo {
            size: self.size,
            swap_effect: "flip_discard".to_string(),
            buffers: BUFFERS,
            allow_tearing: false,
            sync_interval: SYNC_INTERVAL,
            max_frame_latency: MAX_FRAME_LATENCY,
        }
    }

    /// `ResizeBuffers` to the client size, keeping the flags.
    pub fn resize(&mut self, size: (u32, u32)) -> windows::core::Result<()> {
        let size = (size.0.max(1), size.1.max(1));
        if size == self.size {
            return Ok(());
        }
        self.back = None;
        // SAFETY: the only reference to a back buffer (`back`) is dropped
        // and unbound before ResizeBuffers, as it requires.
        unsafe {
            self.context.OMSetRenderTargets(None, None);
            self.context.Flush();
            self.swap_chain
                .ResizeBuffers(0, size.0, size.1, DXGI_FORMAT_UNKNOWN, SWAP_FLAGS)?;
        }
        self.size = size;
        self.back = Some(self.back_view()?);
        Ok(())
    }

    /// Upload `frame` (or bind its zero-copy GPU NV12 views directly), convert
    /// it, draw it into `viewport` and present.
    pub fn present(
        &mut self,
        frame: &YuvFrame,
        viewport: Viewport,
        filter: Filter,
    ) -> windows::core::Result<PresentOutcome> {
        let size = frame.size();
        let (w, h) = size;
        if let Some(pic) = frame
            .gpu_surface()
            .and_then(|s| s.as_any().downcast_ref::<Nv12Picture>())
        {
            if pic.generation != self.generation {
                return self.redraw(viewport, filter);
            }
            if self.planes.as_ref().is_none_or(|p| p.size != size) {
                self.planes = None;
                self.has_picture = false;
                self.planes = Some(self.make_rgb_target(size)?);
            }
            let planes = self.planes.as_ref().expect("planes were just made");
            let half_h = h / 2;
            // SAFETY: all textures and SRVs belong to this shared device; SRVs
            // are unbound after Draw before the texture pool can reuse them.
            unsafe {
                let ctx = &self.context;
                if half_h != self.last_half_h {
                    let params: [u32; 4] = [half_h, 0, 0, 0];
                    ctx.UpdateSubresource(
                        &self.frame_params,
                        0,
                        None,
                        params.as_ptr().cast(),
                        0,
                        0,
                    );
                    self.last_half_h = half_h;
                }
                ctx.OMSetBlendState(None, None, u32::MAX);
                ctx.PSSetShaderResources(3, Some(&[None]));
                ctx.OMSetRenderTargets(Some(&[Some(planes.rgb_rtv.clone())]), None);
                ctx.RSSetViewports(Some(&[d3d_viewport(Viewport {
                    x: 0,
                    y: 0,
                    width: w,
                    height: h,
                })]));
                ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                ctx.VSSetShader(&self.vs, None);
                let main = pic.main.inner();
                match &pic.aux {
                    None => {
                        ctx.PSSetShader(&self.ps_nv12, None);
                        ctx.PSSetShaderResources(0, Some(&[Some(main.y_srv.clone())]));
                        ctx.PSSetShaderResources(4, Some(&[Some(main.uv_srv.clone())]));
                        ctx.Draw(3, 0);
                        ctx.PSSetShaderResources(0, Some(&[None]));
                        ctx.PSSetShaderResources(4, Some(&[None]));
                    }
                    Some(aux) => {
                        let aux = aux.inner();
                        ctx.PSSetShader(&self.ps_dual_nv12, None);
                        ctx.PSSetConstantBuffers(0, Some(&[Some(self.frame_params.clone())]));
                        ctx.PSSetShaderResources(0, Some(&[Some(main.y_srv.clone())]));
                        ctx.PSSetShaderResources(
                            4,
                            Some(&[
                                Some(main.uv_srv.clone()),
                                Some(aux.y_srv.clone()),
                                Some(aux.uv_srv.clone()),
                            ]),
                        );
                        ctx.Draw(3, 0);
                        ctx.PSSetShaderResources(0, Some(&[None]));
                        ctx.PSSetShaderResources(4, Some(&[None, None, None]));
                    }
                }
            }
            self.has_picture = true;
            return self.redraw(viewport, filter);
        }

        let sampling = frame.sampling();
        if self.planes.as_ref().is_none_or(|p| p.size != size) {
            self.planes = None;
            self.has_picture = false;
            self.planes = Some(self.make_rgb_target(size)?);
        }
        let need_cpu = self
            .planes
            .as_ref()
            .and_then(|p| p.cpu.as_ref())
            .is_none_or(|c| c.sampling != sampling);
        if need_cpu {
            let cpu = self.make_cpu_planes(size, sampling)?;
            self.planes.as_mut().expect("planes exist").cpu = Some(cpu);
        }
        let planes = self.planes.as_ref().expect("planes were just made");
        let cpu = planes.cpu.as_ref().expect("cpu planes were just made");
        let (cw, _) = sampling.chroma_size(size);
        // SAFETY: each source slice holds exactly one plane of `size` and
        // `sampling` (YuvFrame's invariant: tight strides w and the chroma
        // width, even sides), and the textures were made for both.
        unsafe {
            let ctx = &self.context;
            ctx.UpdateSubresource(&cpu.y, 0, None, frame.y().as_ptr().cast(), w, 0);
            ctx.UpdateSubresource(&cpu.u, 0, None, frame.u().as_ptr().cast(), cw, 0);
            ctx.UpdateSubresource(&cpu.v, 0, None, frame.v().as_ptr().cast(), cw, 0);
            ctx.OMSetBlendState(None, None, u32::MAX);
            ctx.PSSetShaderResources(3, Some(&[None]));
            ctx.OMSetRenderTargets(Some(&[Some(planes.rgb_rtv.clone())]), None);
            ctx.RSSetViewports(Some(&[d3d_viewport(Viewport {
                x: 0,
                y: 0,
                width: w,
                height: h,
            })]));
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.VSSetShader(&self.vs, None);
            ctx.PSSetShader(&self.ps_yuv, None);
            ctx.PSSetShaderResources(0, Some(&cpu.srvs));
            ctx.Draw(3, 0);
            ctx.PSSetShaderResources(0, Some(&[None, None, None]));
        }
        self.has_picture = true;
        self.redraw(viewport, filter)
    }

    /// Blit the last picture again (or just black before the first) and
    /// present: `WM_PAINT`, a resize, and the size-move timer.
    pub fn redraw(
        &mut self,
        viewport: Viewport,
        filter: Filter,
    ) -> windows::core::Result<PresentOutcome> {
        let back = self
            .back
            .clone()
            .expect("the presenter always has a back buffer view");
        let sampler = match filter {
            Filter::Point => self.point.clone(),
            Filter::Linear => self.linear.clone(),
        };
        // SAFETY: every bound object belongs to this device; the RGB
        // texture is unbound as a target (OMSetRenderTargets replaces it)
        // before it is bound as a resource.
        let hr = unsafe {
            let ctx = &self.context;
            ctx.OMSetRenderTargets(Some(&[Some(back.clone())]), None);
            ctx.OMSetBlendState(None, None, u32::MAX);
            ctx.ClearRenderTargetView(&back, &[0.0, 0.0, 0.0, 1.0]);
            if let (true, Some(planes)) = (self.has_picture, self.planes.as_ref())
                && viewport.width > 0
                && viewport.height > 0
            {
                ctx.RSSetViewports(Some(&[d3d_viewport(viewport)]));
                ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                ctx.VSSetShader(&self.vs, None);
                ctx.PSSetShader(&self.ps_blit, None);
                ctx.PSSetShaderResources(3, Some(std::slice::from_ref(&planes.rgb_srv)));
                ctx.PSSetSamplers(0, Some(&[sampler]));
                ctx.Draw(3, 0);
            }
            if let Some(overlay) = &self.overlay {
                ctx.RSSetViewports(Some(&[d3d_viewport(overlay.viewport)]));
                ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                ctx.VSSetShader(&self.vs, None);
                ctx.PSSetShader(&self.ps_stats, None);
                ctx.OMSetBlendState(&self.stats_blend, None, u32::MAX);
                ctx.PSSetShaderResources(3, Some(std::slice::from_ref(&overlay.srv)));
                ctx.PSSetSamplers(0, Some(std::slice::from_ref(&self.point)));
                ctx.Draw(3, 0);
                ctx.OMSetBlendState(None, None, u32::MAX);
            }
            self.swap_chain.Present(SYNC_INTERVAL, DXGI_PRESENT(0))
        };
        if hr == DXGI_STATUS_OCCLUDED {
            return Ok(PresentOutcome::Occluded);
        }
        if hr == DXGI_ERROR_DEVICE_REMOVED || hr == DXGI_ERROR_DEVICE_RESET {
            return Ok(PresentOutcome::DeviceLost);
        }
        hr.ok()?;
        Ok(PresentOutcome::Shown)
    }

    /// Rebuild the small text texture only when content or placement changes.
    pub fn set_overlay(
        &mut self,
        text: Option<&str>,
        dpi: u32,
        top: u32,
    ) -> windows::core::Result<bool> {
        let Some(text) = text else {
            return Ok(self.overlay.take().is_some());
        };
        if self.overlay.as_ref().is_some_and(|o| {
            o.text == text && o.dpi == dpi && o.top == top && o.client == self.size
        }) {
            return Ok(false);
        }
        self.overlay = None;
        let Some(bitmap) =
            crate::stats_overlay::raster(text, dpi, (self.size.0, self.size.1.saturating_sub(top)))
        else {
            return Ok(true);
        };
        let (width, height) = bitmap.size;
        let texture = self.texture((width, height), BACK_FORMAT, Bind::Read)?;
        // SAFETY: the bitmap contains width*height premultiplied BGRA pixels and is
        // alive until the immediate-context upload has copied them.
        unsafe {
            self.context.UpdateSubresource(
                &texture,
                0,
                None,
                bitmap.premultiplied_bgra.as_ptr().cast(),
                width * 4,
                0,
            );
        }
        self.overlay = Some(StatsTexture {
            text: text.to_owned(),
            dpi,
            top,
            client: self.size,
            srv: Some(self.srv(&texture)?),
            viewport: Viewport {
                x: 0,
                y: i32::try_from(top).unwrap_or(i32::MAX),
                width,
                height,
            },
        });
        Ok(true)
    }

    fn back_view(&self) -> windows::core::Result<ID3D11RenderTargetView> {
        // SAFETY: buffer 0 of a flip-model swap chain is the current back
        // buffer; the view is made on the device that owns it.
        unsafe {
            let buffer: ID3D11Texture2D = self.swap_chain.GetBuffer(0)?;
            let mut rtv = None;
            self.device
                .CreateRenderTargetView(&buffer, None, Some(&mut rtv))?;
            Ok(rtv.expect("CreateRenderTargetView succeeded without a view"))
        }
    }

    fn make_rgb_target(&self, (w, h): (u32, u32)) -> windows::core::Result<Planes> {
        let rgb = self.texture((w, h), BACK_FORMAT, Bind::ReadWrite)?;
        let mut rtv = None;
        // SAFETY: view on a texture of this device, default desc.
        unsafe {
            self.device
                .CreateRenderTargetView(&rgb, None, Some(&mut rtv))?;
        }
        Ok(Planes {
            size: (w, h),
            cpu: None,
            rgb_rtv: rtv.expect("CreateRenderTargetView succeeded without a view"),
            rgb_srv: Some(self.srv(&rgb)?),
        })
    }

    fn make_cpu_planes(
        &self,
        (w, h): (u32, u32),
        sampling: Sampling,
    ) -> windows::core::Result<CpuPlanes> {
        let chroma = sampling.chroma_size((w, h));
        let y = self.texture((w, h), DXGI_FORMAT_R8_UNORM, Bind::Read)?;
        let u = self.texture(chroma, DXGI_FORMAT_R8_UNORM, Bind::Read)?;
        let v = self.texture(chroma, DXGI_FORMAT_R8_UNORM, Bind::Read)?;
        let srvs = [self.srv(&y)?, self.srv(&u)?, self.srv(&v)?];
        Ok(CpuPlanes {
            sampling,
            srvs: [
                Some(srvs[0].clone()),
                Some(srvs[1].clone()),
                Some(srvs[2].clone()),
            ],
            y,
            u,
            v,
        })
    }

    fn srv(&self, texture: &ID3D11Texture2D) -> windows::core::Result<ID3D11ShaderResourceView> {
        let mut srv = None;
        // SAFETY: a default view of a texture of this device.
        unsafe {
            self.device
                .CreateShaderResourceView(texture, None, Some(&mut srv))?;
        }
        Ok(srv.expect("CreateShaderResourceView succeeded without a view"))
    }

    fn texture(
        &self,
        (w, h): (u32, u32),
        format: DXGI_FORMAT,
        bind: Bind,
    ) -> windows::core::Result<ID3D11Texture2D> {
        let flags = match bind {
            Bind::Read => D3D11_BIND_SHADER_RESOURCE.0,
            Bind::ReadWrite => D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0,
        };
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: flags as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut texture = None;
        // SAFETY: `desc` is a live local; no initial data.
        unsafe {
            self.device
                .CreateTexture2D(&desc, None, Some(&mut texture))?;
        }
        Ok(texture.expect("CreateTexture2D succeeded without a texture"))
    }
}

impl Drop for Presenter {
    fn drop(&mut self) {
        // SAFETY: the waitable is ours to close (GetFrameLatencyWaitableObject
        // hands over a handle the caller closes), once.
        let _ = unsafe { CloseHandle(self.waitable) };
    }
}

/// How a texture is bound.
#[derive(Clone, Copy)]
enum Bind {
    /// A shader reads it.
    Read,
    /// A target in one pass and read in the next.
    ReadWrite,
}

fn d3d_viewport(v: Viewport) -> D3D11_VIEWPORT {
    D3D11_VIEWPORT {
        TopLeftX: v.x as f32,
        TopLeftY: v.y as f32,
        Width: v.width as f32,
        Height: v.height as f32,
        MinDepth: 0.0,
        MaxDepth: 1.0,
    }
}

fn sampler(
    device: &ID3D11Device,
    filter: D3D11_FILTER,
) -> windows::core::Result<Option<ID3D11SamplerState>> {
    let desc = D3D11_SAMPLER_DESC {
        Filter: filter,
        AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
        AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
        AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
        MipLODBias: 0.0,
        MaxAnisotropy: 1,
        ComparisonFunc: D3D11_COMPARISON_NEVER,
        BorderColor: [0.0; 4],
        MinLOD: 0.0,
        MaxLOD: f32::MAX,
    };
    let mut state = None;
    // SAFETY: `desc` is a live local.
    unsafe { device.CreateSamplerState(&desc, Some(&mut state))? };
    Ok(state)
}

/// `D3DCompile` one entry point of `present.hlsl`.
fn compile(entry: PCSTR, target: PCSTR) -> windows::core::Result<ID3DBlob> {
    let mut code = None;
    let mut errors = None;
    // SAFETY: the source pointer and length describe PRESENT_HLSL, a
    // static str; the names are NUL-terminated literals.
    let result = unsafe {
        D3DCompile(
            PRESENT_HLSL.as_ptr().cast(),
            PRESENT_HLSL.len(),
            s!("present.hlsl"),
            None,
            None,
            entry,
            target,
            D3DCOMPILE_OPTIMIZATION_LEVEL3,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    if let Err(e) = result {
        let detail = errors
            .as_ref()
            .map(|b| String::from_utf8_lossy(blob_bytes(b)).into_owned())
            .unwrap_or_default();
        crate::logging::line(&format!("present.hlsl failed to compile: {e} {detail}"));
        return Err(e);
    }
    Ok(code.expect("D3DCompile succeeded without byte code"))
}

fn blob_bytes(blob: &ID3DBlob) -> &[u8] {
    // SAFETY: a blob's pointer and size describe its own buffer, which
    // lives as long as the blob borrowed here.
    unsafe {
        std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize())
    }
}

/// The adapter for `choice`: `None` means the system default (only when
/// no adapter has an output on `monitor`). An `EnumOutputs` error other
/// than the end of that adapter's list is returned, and the adapter is
/// not skipped.
fn pick_adapter(
    factory: &IDXGIFactory6,
    choice: AdapterChoice,
    monitor: HMONITOR,
) -> windows::core::Result<Option<IDXGIAdapter1>> {
    let preference: DXGI_GPU_PREFERENCE = match choice {
        AdapterChoice::Monitor => {
            for i in 0.. {
                // SAFETY: enumeration by index; NOT_FOUND ends it.
                let adapter = match unsafe { factory.EnumAdapters1(i) } {
                    Ok(adapter) => adapter,
                    Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
                    Err(e) => return Err(e),
                };
                if drives(&adapter, monitor)? {
                    return Ok(Some(adapter));
                }
            }
            return Ok(None);
        }
        AdapterChoice::HighPerformance => DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
        AdapterChoice::MinimumPower => DXGI_GPU_PREFERENCE_MINIMUM_POWER,
    };
    // SAFETY: index 0 of the preference order always exists when any
    // adapter does.
    let adapter: IDXGIAdapter1 = unsafe { factory.EnumAdapterByGpuPreference(0, preference)? };
    Ok(Some(adapter))
}

/// Whether one of `adapter`'s outputs is `monitor`.
///
/// `Ok(false)` means the list ended on `DXGI_ERROR_NOT_FOUND` with no
/// match. Any other `EnumOutputs` error is returned. A list that stops
/// without that code is `E_FAIL`, which is not the end of the list.
fn drives(adapter: &IDXGIAdapter1, monitor: HMONITOR) -> windows::core::Result<bool> {
    let mut index = 0u32;
    let listed = output_list(
        std::iter::from_fn(|| {
            if index == u32::MAX {
                return None;
            }
            let i = index;
            index += 1;
            Some(enum_output(adapter, i, monitor))
        }),
        |error| enum_outputs_ended(error.code().0),
    );
    match listed {
        OutputList::Drives => Ok(true),
        OutputList::Ended => Ok(false),
        OutputList::Failed(error) => Err(error),
        OutputList::Unended => Err(windows::core::Error::new(
            E_FAIL,
            "EnumOutputs stopped before the end of the list",
        )),
    }
}

/// One `EnumOutputs` step. `Ok(true)` is the window's monitor. `Ok(false)`
/// is any other output, including one whose description could not be read.
/// `Err` is the `EnumOutputs` failure.
fn enum_output(
    adapter: &IDXGIAdapter1,
    index: u32,
    monitor: HMONITOR,
) -> windows::core::Result<bool> {
    // SAFETY: enumeration by index. NOT_FOUND ends it.
    let output = unsafe { adapter.EnumOutputs(index) }?;
    // SAFETY: a COM call on a live output.
    Ok(match unsafe { output.GetDesc() } {
        Ok(desc) => desc.Monitor == monitor,
        Err(_) => false,
    })
}

/// `DXGI_ADAPTER_DESC1` of the adapter the device runs on.
fn adapter_info(
    device: &ID3D11Device,
    choice: AdapterChoice,
    monitor: HMONITOR,
) -> windows::core::Result<AdapterInfo> {
    let dxgi: windows::Win32::Graphics::Dxgi::IDXGIDevice = device.cast()?;
    // SAFETY: COM calls on live objects.
    let (adapter, desc) = unsafe {
        let adapter: IDXGIAdapter1 = dxgi.GetAdapter()?.cast()?;
        let desc = adapter.GetDesc1()?;
        (adapter, desc)
    };
    let len = desc
        .Description
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(desc.Description.len());
    Ok(AdapterInfo {
        name: String::from_utf16_lossy(&desc.Description[..len]),
        vendor_id: desc.VendorId,
        device_id: desc.DeviceId,
        choice: choice.name().to_string(),
        drives_monitor: drives(&adapter, monitor)?,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gliff_proto::msg::ChromaMode;
    use gliff_sw::Encoder;
    use gliff_sw::EncoderSettings;
    use windows::Win32::Graphics::Direct3D11::D3D11_CPU_ACCESS_READ;
    use windows::Win32::Graphics::Direct3D11::D3D11_MAP_READ;
    use windows::Win32::Graphics::Direct3D11::D3D11_MAPPED_SUBRESOURCE;
    use windows::Win32::Graphics::Direct3D11::D3D11_USAGE_STAGING;

    use super::*;
    use crate::decode::CpuDecoder;
    use crate::gpu_decode::GpuDecoder;

    fn test_pattern(width: u32, height: u32) -> Vec<u8> {
        let mut px = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            for x in 0..width {
                let edge = (x / 7 + y / 5).is_multiple_of(2);
                px.extend_from_slice(&[
                    (x * 255 / width) as u8,
                    if edge { 230 } else { 20 },
                    (y * 255 / height) as u8,
                    255,
                ]);
            }
        }
        px
    }

    #[test]
    fn zero_copy_nv12_and_dual_nv12_shaders_match_cpu_bgra() {
        let require_gpu = std::env::var_os("GLIFF_REQUIRE_GPU_TEST").is_some();
        let mut device = None;
        let mut context = None;
        // SAFETY: creating an offscreen hardware D3D11 video device; skips on GPU-less CI unless required.
        let created = unsafe {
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
        };
        if let Err(err) = created {
            assert!(
                !require_gpu,
                "GLIFF_REQUIRE_GPU_TEST is set, but D3D11 video device creation failed: {err}"
            );
            return;
        }
        let device = device.expect("device");
        let context = context.expect("context");
        let mt = match device.cast::<ID3D11Multithread>() {
            Ok(mt) => mt,
            Err(err) => {
                assert!(
                    !require_gpu,
                    "GLIFF_REQUIRE_GPU_TEST is set, but ID3D11Multithread is missing: {err}"
                );
                return;
            }
        };
        // SAFETY: enables thread-safe immediate-context sharing.
        unsafe {
            let _ = mt.SetMultithreadProtected(true);
        }
        let shared: Arc<dyn GpuDevice> = Arc::new(SharedD3d11 {
            device: device.clone(),
            context: context.clone(),
            adapter: "test".to_owned(),
            generation: 1,
        });
        let mut gpu = match GpuDecoder::with_device(shared) {
            Ok(gpu) => gpu,
            Err(err) => {
                assert!(
                    !require_gpu,
                    "GLIFF_REQUIRE_GPU_TEST is set, but zero-copy GpuDecoder failed to start: {err}"
                );
                return;
            }
        };
        assert!(
            gpu.is_zero_copy(),
            "GpuDecoder::with_device must run in zero-copy mode"
        );

        let vs_code = compile(s!("vs_full"), s!("vs_5_0")).expect("vs_full");
        let nv12_code = compile(s!("ps_nv12"), s!("ps_5_0")).expect("ps_nv12");
        let dual_code = compile(s!("ps_dual_nv12"), s!("ps_5_0")).expect("ps_dual_nv12");
        let (mut vs, mut ps_nv12, mut ps_dual, mut cb) = (None, None, None, None);
        let cb_desc = D3D11_BUFFER_DESC {
            ByteWidth: 16,
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
            StructureByteStride: 0,
        };
        // SAFETY: blobs and descriptor are valid locals on the live device.
        unsafe {
            device
                .CreateVertexShader(blob_bytes(&vs_code), None, Some(&mut vs))
                .expect("vs");
            device
                .CreatePixelShader(blob_bytes(&nv12_code), None, Some(&mut ps_nv12))
                .expect("ps_nv12");
            device
                .CreatePixelShader(blob_bytes(&dual_code), None, Some(&mut ps_dual))
                .expect("ps_dual_nv12");
            device
                .CreateBuffer(&cb_desc, None, Some(&mut cb))
                .expect("cbuffer");
        }
        let vs = vs.expect("vs");
        let ps_nv12 = ps_nv12.expect("ps_nv12");
        let ps_dual = ps_dual.expect("ps_dual_nv12");
        let cb = cb.expect("cbuffer");

        let cases = [
            (ChromaMode::Single420, 320u32, 180u32),
            (ChromaMode::Dual420, 320u32, 180u32),
            (ChromaMode::Dual420, 640u32, 360u32),
            (ChromaMode::Dual420, 320u32, 180u32),
        ];
        for (chroma, w, h) in cases {
            let rt_desc = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: BACK_FORMAT,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let stage_desc = D3D11_TEXTURE2D_DESC {
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                ..rt_desc
            };
            let (mut rt_tex, mut rtv, mut stage_tex) = (None, None, None);
            // SAFETY: descriptors are valid on this device.
            unsafe {
                device
                    .CreateTexture2D(&rt_desc, None, Some(&mut rt_tex))
                    .expect("rt tex");
                let rt_tex = rt_tex.expect("rt tex");
                device
                    .CreateRenderTargetView(&rt_tex, None, Some(&mut rtv))
                    .expect("rtv");
                device
                    .CreateTexture2D(&stage_desc, None, Some(&mut stage_tex))
                    .expect("stage tex");
                let rtv = rtv.expect("rtv");
                let stage_tex = stage_tex.expect("stage tex");
                let params: [u32; 4] = [h / 2, 0, 0, 0];
                context.UpdateSubresource(&cb, 0, None, params.as_ptr().cast(), 0, 0);

                let dual = chroma == ChromaMode::Dual420;
                let mut encoder = Encoder::new(
                    EncoderSettings {
                        width: w,
                        height: h,
                        bitrate: 4_000_000,
                        framerate: 30,
                    },
                    dual,
                )
                .expect("encoder");
                let encoded = encoder
                    .encode_bgra(&test_pattern(w, h), true)
                    .expect("encode");
                let aux = encoded.aux.as_deref().unwrap_or(&[]);

                let mut cpu = CpuDecoder::new().expect("cpu");
                cpu.reset(chroma).expect("cpu reset");
                let cpu_frame = cpu
                    .decode(&encoded.main, aux)
                    .expect("cpu decode")
                    .or_else(|| cpu.flush().expect("cpu flush"))
                    .expect("cpu picture");
                let cpu_bgra = cpu_frame.to_bgra();

                gpu.reset(chroma).expect("gpu reset");
                let gpu_frame = gpu
                    .decode(&encoded.main, aux)
                    .expect("gpu decode")
                    .expect("gpu picture");
                let pic = gpu_frame
                    .gpu_surface()
                    .and_then(|s| s.as_any().downcast_ref::<Nv12Picture>())
                    .expect("zero-copy Nv12Picture");

                context.OMSetBlendState(None, None, u32::MAX);
                context.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
                context.RSSetViewports(Some(&[d3d_viewport(Viewport {
                    x: 0,
                    y: 0,
                    width: w,
                    height: h,
                })]));
                context.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                context.VSSetShader(&vs, None);
                let main = pic.main.inner();
                match &pic.aux {
                    None => {
                        context.PSSetShader(&ps_nv12, None);
                        context.PSSetShaderResources(0, Some(&[Some(main.y_srv.clone())]));
                        context.PSSetShaderResources(4, Some(&[Some(main.uv_srv.clone())]));
                        context.Draw(3, 0);
                        context.PSSetShaderResources(0, Some(&[None]));
                        context.PSSetShaderResources(4, Some(&[None]));
                    }
                    Some(aux) => {
                        let aux = aux.inner();
                        context.PSSetShader(&ps_dual, None);
                        context.PSSetConstantBuffers(0, Some(&[Some(cb.clone())]));
                        context.PSSetShaderResources(0, Some(&[Some(main.y_srv.clone())]));
                        context.PSSetShaderResources(
                            4,
                            Some(&[
                                Some(main.uv_srv.clone()),
                                Some(aux.y_srv.clone()),
                                Some(aux.uv_srv.clone()),
                            ]),
                        );
                        context.Draw(3, 0);
                        context.PSSetShaderResources(0, Some(&[None]));
                        context.PSSetShaderResources(4, Some(&[None, None, None]));
                    }
                }
                context.CopyResource(&stage_tex, &rt_tex);
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                context
                    .Map(&stage_tex, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                    .expect("map");
                let pitch = mapped.RowPitch as usize;
                let base = mapped.pData as *const u8;
                let mut max_diff = 0u8;
                for y in 0..h as usize {
                    let gpu_row = std::slice::from_raw_parts(base.add(y * pitch), w as usize * 4);
                    let cpu_row = &cpu_bgra.pixels[y * w as usize * 4..(y + 1) * w as usize * 4];
                    for (g, c) in gpu_row.iter().zip(cpu_row) {
                        max_diff = max_diff.max(g.abs_diff(*c));
                    }
                }
                context.Unmap(&stage_tex, 0);
                assert!(
                    max_diff <= 1,
                    "{chroma:?} {w}x{h}: GPU zero-copy shader differed from CPU to_bgra by {max_diff} (expected <= 1)"
                );
            }
        }
    }
}
