//! Native wgpu CRT physics pipeline & HDR swapchain presenter:
//! source -> baseband -> channel -> decode -> apl -> burn-in -> beam/mask ->
//! phosphor persistence / rolling scan -> eye integration -> glass blur ->
//! linear HDR CRT composite -> native HDR/SDR + egui UI presentation.

use crate::shaders;
use bytemuck::{Pod, Zeroable};

pub const SW: i32 = 910;
pub const NL: i32 = 263;
const BURN_W: u32 = 512;
const BURN_H: u32 = 384;

/// Direct hardware-level NTSC composite voltage field (`SW × NL = 910 × 263` samples at
/// `4× f_sc = 14.31818 MHz`), bypassing `fs_source` and `fs_baseband` so bare-metal console
/// chips (e.g., Ricoh RP2C02 NES PPU) can plug straight into ViCTR's RF/composite channel
/// and CRT decoder physics.
#[derive(Clone, Debug)]
pub struct RawCompositeField {
    /// `910 × 263` composite voltage samples normalized to ViCTR's IRE scale
    /// (sync `-0.4`, blank `0.0`, black `0.075`, white `1.0`, burst `±0.2`).
    pub samples: Vec<f32>,
    /// Per-scanline colorburst PLL demodulation phase (radians, `ph_ref = TAU * n * 0.25 + line_phase_rad[l]`)
    /// so ViCTR's receiver locks onto non-broadcast console scanline cadences (e.g. NES 227.333 cycles/line).
    pub line_phase_rad: [f32; NL as usize],
}

/// Everything one frame of rendering needs, computed on the CPU.
#[derive(Clone, Default)]
pub struct FrameInput {
    pub new_field: bool,
    pub lines: Vec<f32>, // NL * 2 * 4
    pub u: Uniforms,
    pub image: Option<(u64, std::sync::Arc<(usize, usize, Vec<u8>)>)>,
    /// Optional direct `910×263` raw NTSC composite voltage waveform (skips `fs_source` & `fs_baseband`).
    pub raw_composite: Option<(u64, std::sync::Arc<RawCompositeField>)>,
    /// Optional 640x480 RGBA8 post-decoder CRT TV OSD (green/white channel & volume overlay).
    pub osd: Option<(u64, std::sync::Arc<Vec<u8>>)>,
    /// Optional 640x480 premultiplied RGBA8 pre-broadcast TV network bug ("DOG"), composited before NTSC/RF encoding.
    pub badge: Option<(u64, std::sync::Arc<Vec<u8>>)>,
    /// GPU Quality / Performance tuner (`Auto`, `Low`, `Balanced`, `High`, `Ultra`).
    pub quality: crate::settings::QualityMode,
    /// When true, center-crops widescreen input images/videos to fill the 4:3 CRT raster.
    pub crop_43: bool,
    /// When true, maps anamorphic CRT sources (e.g. 753x480 pixel-locked VT terminal) full-frame 4:3.
    pub force_43_fill: bool,
    pub clear_burn: bool,
    pub burn_now: bool,
    pub reset_trails: bool,
}

#[derive(Clone, Default)]
pub struct Uniforms {
    pub time: f32,
    pub frame: u32,
    pub pattern: i32,
    pub flat: [f32; 3],
    pub src_w: i32,
    pub src_h: i32,
    pub field: i32,
    pub interlaced: i32,
    pub field_phase: f32,
    // baseband
    pub vcr: i32,
    pub luma_sigma: f32,
    pub i_sigma: f32,
    pub q_sigma: f32,
    pub chroma_delay: f32,
    pub vcr_sharp: f32,
    pub tape_noise: f32,
    pub chroma_noise: f32,
    pub dropout: f32,
    // channel
    pub input: i32,
    pub snow: f32,
    pub noise: f32,
    pub ghost_amp: f32,
    pub ghost_delay: f32,
    pub interf_amp: f32,
    pub interf_freq: f32,
    pub hum: f32,
    pub impulse: f32,
    pub fine_tune: f32,
    // decode
    pub comb: i32,
    pub contrast: f32,
    pub brightness: f32,
    pub color: f32,
    pub tint: f32,
    pub sharp: f32,
    pub killer: f32,
    pub rx_chroma_sigma: f32,
    // view
    pub view: [f32; 3],
    pub curv: f32,
    pub corner: f32,
    // beam
    pub hsize: f32,
    pub vsize: f32,
    pub hpos: f32,
    pub vpos: f32,
    pub pin: f32,
    pub breath: f32,
    pub vphase: f32,
    pub field_shift: f32,
    pub overscan: f32,
    pub ripple: f32,
    pub conv_r: [f32; 2],
    pub conv_b: [f32; 2],
    pub conv_dyn: f32,
    pub spot: f32,
    pub spot_h: f32,
    pub bloom: f32,
    pub gamma: f32,
    pub focus: [f32; 3],
    pub emission: [f32; 3],
    pub cutoff: [f32; 3],
    pub imax: [f32; 3],
    pub anomaly_glow: f32,
    pub mask: i32,
    pub pitch: f32,
    pub bm: f32,
    pub mask_strength: f32,
    pub anti_moire: f32,
    pub wire: f32,
    pub purity: f32,
    pub purity_seed: [f32; 2],
    pub degauss: [f32; 3],
    pub burn_amt: f32,
    pub burn_rate: f32,
    pub sat: f32,
    pub collapse: [f32; 4],
    pub abl: f32,
    // persistence
    pub decay: [f32; 3],
    pub frac: [f32; 3],
    pub eye_k: f32,
    // rolling scan
    pub scan: i32,
    pub scan_phase: f32,
    pub scan_w: f32,
    pub tau_fast: [f32; 3],
    pub tau_slow: [f32; 3],
    pub scan_a: f32,
    pub eye_k_frame: f32,
    // glass
    pub phos: [f32; 9],
    pub diffuse: f32,
    pub halation: f32,
    pub diffuse_sigma_px: f32,
    pub halation_sigma_px: f32,
    pub ambient: f32,
    pub reflect: f32,
    pub vignette: f32,
    pub exposure: f32,
    pub glass: [f32; 3],
    pub bezel: i32,
    pub hdr_paper_white: f32,
    pub hdr_peak_nits: f32,
    pub hdr_ui_nits: f32,
}

/// Active output swapchain encoding mode.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SurfaceMode {
    /// 8-bit SDR unorm swapchain (gamma-encoded).
    SdrUnorm,
    /// 8-bit SDR sRGB swapchain (linear-encoded, hardware OETF).
    SdrSrgb,
    /// Native HDR scRGB (Rgba16Float, ExtendedSrgbLinear, 1.0 = 80 nits) on DX12 / Vulkan.
    ScRgb,
    /// Native HDR Metal EDR (Rgba16Float, ExtendedSrgbLinear, 1.0 = SDR white) on macOS.
    MetalEdr,
    /// Native HDR10 PQ (Rgb10a2Unorm, Bt2100Pq, 10-bit ST.2084 PQ) on Vulkan / DX12.
    Hdr10Pq,
}

impl SurfaceMode {
    pub fn is_hdr(self) -> bool {
        matches!(self, SurfaceMode::ScRgb | SurfaceMode::MetalEdr | SurfaceMode::Hdr10Pq)
    }

    pub fn shader_mode(self) -> f32 {
        match self {
            SurfaceMode::SdrUnorm => 0.0,
            SurfaceMode::SdrSrgb => 1.0,
            SurfaceMode::ScRgb => 2.0,
            SurfaceMode::MetalEdr => 3.0,
            SurfaceMode::Hdr10Pq => 4.0,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            SurfaceMode::SdrUnorm => "SDR (8-bit)",
            SurfaceMode::SdrSrgb => "SDR (8-bit sRGB)",
            SurfaceMode::ScRgb => "HDR scRGB (16-bit float)",
            SurfaceMode::MetalEdr => "HDR Metal EDR (16-bit float)",
            SurfaceMode::Hdr10Pq => "HDR10 PQ (10-bit BT.2020)",
        }
    }
}

/// Live swapchain, adapter & display HDR/performance telemetry shown in the UI.
#[derive(Clone, Debug)]
pub struct HdrStatus {
    pub backend: String,
    pub adapter_name: String,
    pub device_type: String,
    pub is_software: bool,
    pub active_quality: crate::settings::QualityMode,
    pub crt_internal_px: [u32; 2],
    pub crt_window_px: [u32; 2],
    pub supported: bool,
    pub has_scrgb: bool,
    pub has_pq: bool,
    pub active_mode: SurfaceMode,
    pub reported_peak_nits: Option<f32>,
    pub reported_sdr_nits: Option<f32>,
    pub reported_edr_headroom: Option<f32>,
}

impl Default for HdrStatus {
    fn default() -> Self {
        Self {
            backend: "wgpu".into(),
            adapter_name: String::new(),
            device_type: String::new(),
            is_software: false,
            active_quality: crate::settings::QualityMode::Ultra,
            crt_internal_px: [0, 0],
            crt_window_px: [0, 0],
            supported: false,
            has_scrgb: false,
            has_pq: false,
            active_mode: SurfaceMode::SdrUnorm,
            reported_peak_nits: None,
            reported_sdr_nits: None,
            reported_edr_headroom: None,
        }
    }
}

impl HdrStatus {
    pub fn summary(&self) -> String {
        let mut s = format!("{} · {}", self.active_mode.label(), self.backend);
        if let Some(peak) = self.reported_peak_nits {
            s.push_str(&format!(" · display peak ~{peak:.0} nits"));
        } else if let Some(hr) = self.reported_edr_headroom {
            s.push_str(&format!(" · EDR headroom {hr:.1}×"));
        }
        s
    }
}

/// Packed 16-byte-aligned uniform block matching `struct Uniforms` in `shaders.wgsl`.
#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
struct GpuUniforms {
    p0: [f32; 4],
    u0: [u32; 4],
    i0: [i32; 4],
    i1: [i32; 4],
    flat_reset: [f32; 4],
    bb0: [f32; 4],
    bb1: [f32; 4],
    ch0: [f32; 4],
    ch1: [f32; 4],
    dec0: [f32; 4],
    dec1: [f32; 4],
    view_curv: [f32; 4],
    vp0: [f32; 4],
    geom0: [f32; 4],
    geom1: [f32; 4],
    geom2: [f32; 4],
    conv: [f32; 4],
    tube0: [f32; 4],
    tube1: [f32; 4],
    tube2: [f32; 4],
    degauss_abl: [f32; 4],
    focus: [f32; 4],
    emission: [f32; 4],
    cutoff: [f32; 4],
    imax: [f32; 4],
    collapse: [f32; 4],
    pers0: [f32; 4],
    pers1: [f32; 4],
    scan0: [f32; 4],
    scan1: [f32; 4],
    scan2: [f32; 4],
    phos0: [f32; 4],
    phos1: [f32; 4],
    phos2: [f32; 4],
    glass0: [f32; 4],
    glass1: [f32; 4],
    glass2: [f32; 4],
    hdr0: [f32; 4],
    crt_rect: [f32; 4],
    blur_p: [f32; 4],
}

const _: () = assert!(std::mem::size_of::<GpuUniforms>() == 40 * 16);

const UNIFORM_SLOTS: usize = 7; // 0: main, 1..=4: 4 glass blur passes, 5: SDR screenshot, 6: clean CRT-only video capture

fn align_up(val: usize, align: usize) -> usize {
    let a = align.max(1);
    (val + a - 1) & !(a - 1)
}

struct Target {
    _tex: wgpu::Texture,
    view: wgpu::TextureView,
    w: u32,
    h: u32,
}

impl Drop for Target {
    fn drop(&mut self) {
        self._tex.destroy();
    }
}

struct ViewTargets {
    w: u32,
    h: u32,
    e: [Target; 2],
    e_cur: usize,
    sc: Target,
    tail: [Target; 2],
    tail_cur: usize,
    eye: [Target; 2],
    q: [Target; 3],
    crt_out: Target,
    cur: usize,
}

#[cfg(not(target_arch = "wasm32"))]
struct AsyncReadbackSlot {
    w: u32,
    h: u32,
    bpr: u32,
    buf: wgpu::Buffer,
    in_flight: bool,
    ready: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ok: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

/// Computes even-aligned live capture dimensions preserving aspect ratio, capped at `max_h`
/// (e.g. `1080` so 4K/1440p monitors capture at crisp 1080p without PCIe/CPU bottlenecks).
pub fn compute_live_capture_dims(raw_w: u32, raw_h: u32, max_h: u32) -> (u32, u32) {
    let rw = raw_w.max(4);
    let rh = raw_h.max(4);
    if max_h > 0 && rh > max_h {
        let scale = max_h as f64 / rh as f64;
        let w = (((rw as f64 * scale).round() as u32) & !1).max(4);
        let h = (max_h & !1).max(4);
        (w, h)
    } else {
        ((rw & !1).max(4), (rh & !1).max(4))
    }
}

/// Which pipeline stage live capture / streaming taps:
/// - `FullCrt`: full CRT tube + scanlines + shadow mask + bezel (for OBS / recording / flatscreens).
/// - `AnalogSignal`: post-tuner/demodulator `640×480` 4:3 signal — keeps RF snow, VHS tracking,
///   interference, ghosting, sync jitter, vertical roll, and TV OSD, while bypassing the CRT tube
///   shader so a real CRT provides real scanlines, curvature, and glass.
/// - `CleanBroadcast`: pre-RF `640×480` 4:3 broadcast source + station bug + TV OSD (bypasses both
///   RF noise and CRT tube shader).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum CaptureStage {
    #[default]
    FullCrt,
    AnalogSignal,
    CleanBroadcast,
}

impl CaptureStage {
    pub const ALL: [CaptureStage; 3] = [
        CaptureStage::FullCrt,
        CaptureStage::AnalogSignal,
        CaptureStage::CleanBroadcast,
    ];

    pub fn label(self) -> &'static str {
        match self {
            CaptureStage::FullCrt => "Full CRT (shader + bezel)",
            CaptureStage::AnalogSignal => "Real CRT: RF/VHS Signal (no tube)",
            CaptureStage::CleanBroadcast => "Real CRT: Clean 4:3 (bypass all)",
        }
    }

    pub fn is_real_crt(self) -> bool {
        !matches!(self, CaptureStage::FullCrt)
    }

    pub fn capture_dims(self, crt_w: u32, crt_h: u32, max_h: u32) -> (u32, u32) {
        if self.is_real_crt() {
            (640, 480)
        } else {
            compute_live_capture_dims(crt_w, crt_h, max_h)
        }
    }
}

pub struct Gpu {
    shader: wgpu::ShaderModule,
    pipeline_layout: wgpu::PipelineLayout,
    tex_bgl: wgpu::BindGroupLayout,
    global_bg: wgpu::BindGroup,
    uniform_buf: wgpu::Buffer,
    uniform_stride: usize,
    uniform_staging: Vec<u8>,

    p_source: wgpu::RenderPipeline,
    p_base: wgpu::RenderPipeline,
    p_chan: wgpu::RenderPipeline,
    p_decode: wgpu::RenderPipeline,
    p_apl: wgpu::RenderPipeline,
    p_burn: wgpu::RenderPipeline,
    p_beam: wgpu::RenderPipeline,
    p_tail: wgpu::RenderPipeline,
    p_scan: wgpu::RenderPipeline,
    p_eye: wgpu::RenderPipeline,
    p_down: wgpu::RenderPipeline,
    p_blur: wgpu::RenderPipeline,
    p_comp: wgpu::RenderPipeline,
    p_present: wgpu::RenderPipeline,
    p_present_format: wgpu::TextureFormat,
    #[allow(dead_code)]
    p_present_sdr_rgba8: wgpu::RenderPipeline,
    #[allow(dead_code)]
    p_clean_tv_out: wgpu::RenderPipeline,
    #[allow(dead_code)]
    p_real_crt_signal: wgpu::RenderPipeline,

    dummy_view: wgpu::TextureView,
    lines_tex: wgpu::Texture,
    osd_tex: wgpu::Texture,
    osd_id: u64,
    badge_tex: wgpu::Texture,
    badge_view: wgpu::TextureView,
    badge_id: u64,
    img_tex: wgpu::Texture,
    img_view: wgpu::TextureView,
    img_id: u64,
    img_aspect: f32,
    has_img: bool,
    raw_comp_tex: wgpu::Texture,
    raw_comp_view: wgpu::TextureView,
    raw_comp_id: u64,
    raw_comp_f16: Vec<u16>,

    src: Option<Target>,
    base: Target,
    chan: Target,
    drive: Target,
    apl: Target,
    burn: [Target; 2],
    burn_cur: usize,
    view: Option<ViewTargets>,

    ui_tex: Target,
    rec_target: Option<Target>,
    rec_readback: Option<(u32, u32, u32, wgpu::Buffer)>,
    #[cfg(not(target_arch = "wasm32"))]
    rec_async_slots: [Option<AsyncReadbackSlot>; 2],
    #[cfg(not(target_arch = "wasm32"))]
    rec_async_next: usize,
    #[cfg(not(target_arch = "wasm32"))]
    last_rec_u: GpuUniforms,
    surface_config: wgpu::SurfaceConfiguration,
    surface_mode: SurfaceMode,
    hdr_supported: bool,
    has_scrgb: bool,
    has_pq: bool,
    want_hdr: bool,
    prefer_pq: bool,
    want_transparent: bool,
    backend_name: String,
    adapter_name: String,
    device_type_kind: wgpu::DeviceType,
    device_type_label: String,
    active_quality: crate::settings::QualityMode,
    crt_internal_px: [u32; 2],
    crt_window_px: [u32; 2],
    reported_peak_nits: Option<f32>,
    reported_sdr_nits: Option<f32>,
    reported_edr_headroom: Option<f32>,
}

fn make_target(device: &wgpu::Device, label: &str, w: u32, h: u32, format: wgpu::TextureFormat) -> Target {
    let w = w.max(1);
    let h = h.max(1);
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
    Target { _tex: tex, view, w, h }
}

fn make_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    entry: &str,
    format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(entry),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some(entry),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            ..Default::default()
        },
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

fn choose_surface_config(
    surface: &wgpu::Surface<'_>,
    adapter: &wgpu::Adapter,
    width: u32,
    height: u32,
    want_hdr: bool,
    prefer_pq: bool,
    want_transparent: bool,
) -> (wgpu::SurfaceConfiguration, SurfaceMode, bool, bool) {
    let caps = surface.get_capabilities(adapter);
    let backend = adapter.get_info().backend;
    let is_metal = backend == wgpu::Backend::Metal;

    let has_scrgb = caps
        .color_spaces(wgpu::TextureFormat::Rgba16Float)
        .contains(wgpu::SurfaceColorSpaces::EXTENDED_SRGB_LINEAR);
    let has_pq = caps
        .color_spaces(wgpu::TextureFormat::Rgb10a2Unorm)
        .contains(wgpu::SurfaceColorSpaces::BT2100_PQ);

    let (format, color_space, mode) = if want_hdr && prefer_pq && has_pq {
        (wgpu::TextureFormat::Rgb10a2Unorm, wgpu::SurfaceColorSpace::Bt2100Pq, SurfaceMode::Hdr10Pq)
    } else if want_hdr && has_scrgb {
        let mode = if is_metal { SurfaceMode::MetalEdr } else { SurfaceMode::ScRgb };
        (wgpu::TextureFormat::Rgba16Float, wgpu::SurfaceColorSpace::ExtendedSrgbLinear, mode)
    } else if want_hdr && has_pq {
        (wgpu::TextureFormat::Rgb10a2Unorm, wgpu::SurfaceColorSpace::Bt2100Pq, SurfaceMode::Hdr10Pq)
    } else {
        // Prefer non-sRGB unorm so our own 2.2 gamma + dither + egui compositing is direct,
        // falling back cleanly to whatever SDR format the surface offers.
        let sdr_fmt = caps
            .formats
            .iter()
            .copied()
            .find(|f| matches!(f, wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Rgba8Unorm))
            .or_else(|| caps.formats.first().copied())
            .unwrap_or(wgpu::TextureFormat::Bgra8Unorm);
        let mode = if sdr_fmt.is_srgb() { SurfaceMode::SdrSrgb } else { SurfaceMode::SdrUnorm };
        (sdr_fmt, wgpu::SurfaceColorSpace::Auto, mode)
    };

    let present_mode = if caps.present_modes.contains(&wgpu::PresentMode::Fifo) {
        wgpu::PresentMode::Fifo
    } else {
        caps.present_modes.first().copied().unwrap_or(wgpu::PresentMode::Fifo)
    };
    let alpha_mode = if want_transparent {
        if caps.alpha_modes.contains(&wgpu::CompositeAlphaMode::PreMultiplied) {
            wgpu::CompositeAlphaMode::PreMultiplied
        } else if caps.alpha_modes.contains(&wgpu::CompositeAlphaMode::PostMultiplied) {
            wgpu::CompositeAlphaMode::PostMultiplied
        } else if caps.alpha_modes.contains(&wgpu::CompositeAlphaMode::Inherit) {
            wgpu::CompositeAlphaMode::Inherit
        } else {
            caps.alpha_modes.first().copied().unwrap_or(wgpu::CompositeAlphaMode::Auto)
        }
    } else if caps.alpha_modes.contains(&wgpu::CompositeAlphaMode::Opaque) {
        wgpu::CompositeAlphaMode::Opaque
    } else {
        caps.alpha_modes.first().copied().unwrap_or(wgpu::CompositeAlphaMode::Auto)
    };

    let cfg = wgpu::SurfaceConfiguration {
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        format,
        color_space,
        width: width.max(1),
        height: height.max(1),
        present_mode,
        desired_maximum_frame_latency: 1,
        alpha_mode,
        view_formats: vec![],
    };
    (cfg, mode, has_scrgb, has_pq)
}

impl Gpu {
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        adapter: &wgpu::Adapter,
        surface: &wgpu::Surface<'_>,
        width: u32,
        height: u32,
        want_hdr: bool,
        prefer_pq: bool,
    ) -> Self {
        let (surface_config, surface_mode, has_scrgb, has_pq) =
            choose_surface_config(surface, adapter, width, height, want_hdr, prefer_pq, false);
        surface.configure(device, &surface_config);
        Self::new_inner(
            device,
            queue,
            adapter,
            Some(surface),
            surface_config,
            surface_mode,
            has_scrgb,
            has_pq,
            want_hdr,
            prefer_pq,
            width,
            height,
        )
    }

    /// Creates a headless GPU renderer (no window/surface required) for deterministic offline
    /// video rendering (`victr --render show.json -o out.mp4`).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn new_headless(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        adapter: &wgpu::Adapter,
        width: u32,
        height: u32,
    ) -> Self {
        let surface_config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format: wgpu::TextureFormat::Rgba8Unorm,
            color_space: wgpu::SurfaceColorSpace::Auto,
            width: width.max(4),
            height: height.max(4),
            present_mode: wgpu::PresentMode::Fifo,
            desired_maximum_frame_latency: 1,
            alpha_mode: wgpu::CompositeAlphaMode::Opaque,
            view_formats: vec![],
        };
        Self::new_inner(
            device,
            queue,
            adapter,
            None,
            surface_config,
            SurfaceMode::SdrUnorm,
            false,
            false,
            false,
            false,
            width.max(4),
            height.max(4),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn new_inner(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        adapter: &wgpu::Adapter,
        surface: Option<&wgpu::Surface<'_>>,
        surface_config: wgpu::SurfaceConfiguration,
        surface_mode: SurfaceMode,
        has_scrgb: bool,
        has_pq: bool,
        want_hdr: bool,
        prefer_pq: bool,
        width: u32,
        height: u32,
    ) -> Self {
        let info = adapter.get_info();
        let device_type_kind = info.device_type;
        let device_type_label = match device_type_kind {
            wgpu::DeviceType::DiscreteGpu => "Discrete GPU",
            wgpu::DeviceType::IntegratedGpu => "Integrated GPU",
            wgpu::DeviceType::VirtualGpu => "Virtual GPU",
            wgpu::DeviceType::Cpu => "CPU (Software)",
            wgpu::DeviceType::Other => "GPU",
        }
        .to_string();
        let backend_name = match info.backend {
            wgpu::Backend::Vulkan => "Vulkan",
            wgpu::Backend::Dx12 => "DirectX 12",
            wgpu::Backend::Metal => "Metal",
            wgpu::Backend::Gl => {
                if cfg!(target_arch = "wasm32") {
                    "WebGL 2"
                } else {
                    "OpenGL ES"
                }
            }
            wgpu::Backend::BrowserWebGpu => "WebGPU",
            wgpu::Backend::Noop => "Noop",
        }
        .to_string();

        let hdr_supported = has_scrgb || has_pq;

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("victr_crt_shaders"),
            source: wgpu::ShaderSource::Wgsl(shaders::WGSL.into()),
        });

        let align = device.limits().min_uniform_buffer_offset_alignment as usize;
        let uniform_stride = align_up(std::mem::size_of::<GpuUniforms>(), align);
        let uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("crt_uniforms"),
            size: (uniform_stride * UNIFORM_SLOTS) as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let s_linear = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("s_linear"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });
        let s_nearest = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("s_nearest"),
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });
        let s_repeat_x = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("s_repeat_x"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });

        let lines_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("lines_tex"),
            size: wgpu::Extent3d { width: NL as u32, height: 2, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba32Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let lines_view = lines_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let osd_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("osd_tex"),
            size: wgpu::Extent3d {
                width: crate::osd::OSD_W as u32,
                height: crate::osd::OSD_H as u32,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let osd_view = osd_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let badge_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("badge_tex"),
            size: wgpu::Extent3d {
                width: crate::badge::BADGE_W as u32,
                height: crate::badge::BADGE_H as u32,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let badge_view = badge_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let global_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("crt_global_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: wgpu::BufferSize::new(std::mem::size_of::<GpuUniforms>() as u64),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });

        let tex_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("crt_tex_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });

        let global_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("crt_global_bg"),
            layout: &global_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &uniform_buf,
                        offset: 0,
                        size: wgpu::BufferSize::new(std::mem::size_of::<GpuUniforms>() as u64),
                    }),
                },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&s_linear) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&s_nearest) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(&s_repeat_x) },
                wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(&lines_view) },
                wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::TextureView(&osd_view) },
            ],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("crt_pipeline_layout"),
            bind_group_layouts: &[Some(&global_bgl), Some(&tex_bgl)],
            immediate_size: 0,
        });

        let hdr_fmt = wgpu::TextureFormat::Rgba16Float;
        let p_source = make_pipeline(device, &pipeline_layout, &shader, "fs_source", hdr_fmt);
        let p_base = make_pipeline(device, &pipeline_layout, &shader, "fs_baseband", hdr_fmt);
        let p_chan = make_pipeline(device, &pipeline_layout, &shader, "fs_channel", hdr_fmt);
        let p_decode = make_pipeline(device, &pipeline_layout, &shader, "fs_decode", hdr_fmt);
        let p_apl = make_pipeline(device, &pipeline_layout, &shader, "fs_apl", hdr_fmt);
        let p_burn = make_pipeline(device, &pipeline_layout, &shader, "fs_burn", hdr_fmt);
        let p_beam = make_pipeline(device, &pipeline_layout, &shader, "fs_beam", hdr_fmt);
        let p_tail = make_pipeline(device, &pipeline_layout, &shader, "fs_tail", hdr_fmt);
        let p_scan = make_pipeline(device, &pipeline_layout, &shader, "fs_scan", hdr_fmt);
        let p_eye = make_pipeline(device, &pipeline_layout, &shader, "fs_eye", hdr_fmt);
        let p_down = make_pipeline(device, &pipeline_layout, &shader, "fs_down", hdr_fmt);
        let p_blur = make_pipeline(device, &pipeline_layout, &shader, "fs_blur", hdr_fmt);
        let p_comp = make_pipeline(device, &pipeline_layout, &shader, "fs_composite", hdr_fmt);
        let p_present_format = surface_config.format;
        let p_present = make_pipeline(device, &pipeline_layout, &shader, "fs_present", p_present_format);
        let p_present_sdr_rgba8 = make_pipeline(
            device,
            &pipeline_layout,
            &shader,
            "fs_present",
            wgpu::TextureFormat::Rgba8Unorm,
        );
        let p_clean_tv_out = make_pipeline(
            device,
            &pipeline_layout,
            &shader,
            "fs_clean_tv_out",
            wgpu::TextureFormat::Rgba8Unorm,
        );
        let p_real_crt_signal = make_pipeline(
            device,
            &pipeline_layout,
            &shader,
            "fs_real_crt_signal",
            wgpu::TextureFormat::Rgba8Unorm,
        );

        let dummy_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("dummy_1x1"),
            size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            dummy_tex.as_image_copy(),
            &[0, 0, 0, 255],
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(4), rows_per_image: Some(1) },
            wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
        );
        let dummy_view = dummy_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let img_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("img_tex"),
            size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            img_tex.as_image_copy(),
            &[20, 20, 20, 255],
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(4), rows_per_image: Some(1) },
            wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
        );
        let img_view = img_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let raw_comp_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("raw_comp_tex"),
            size: wgpu::Extent3d { width: SW as u32, height: NL as u32, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R16Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let raw_comp_view = raw_comp_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let base = make_target(device, "base", SW as u32, NL as u32, hdr_fmt);
        let chan = make_target(device, "chan", SW as u32, NL as u32, hdr_fmt);
        let drive = make_target(device, "drive", SW as u32, NL as u32, hdr_fmt);
        let apl = make_target(device, "apl", 1, 1, hdr_fmt);
        let burn = [
            make_target(device, "burn0", BURN_W, BURN_H, hdr_fmt),
            make_target(device, "burn1", BURN_W, BURN_H, hdr_fmt),
        ];
        let ui_tex = make_target(device, "egui_ui_tex", width.max(1), height.max(1), wgpu::TextureFormat::Rgba8Unorm);

        let mut gpu = Gpu {
            shader,
            pipeline_layout,
            tex_bgl,
            global_bg,
            uniform_buf,
            uniform_stride,
            uniform_staging: vec![0u8; uniform_stride * UNIFORM_SLOTS],
            p_source,
            p_base,
            p_chan,
            p_decode,
            p_apl,
            p_burn,
            p_beam,
            p_tail,
            p_scan,
            p_eye,
            p_down,
            p_blur,
            p_comp,
            p_present,
            p_present_format,
            p_present_sdr_rgba8,
            p_clean_tv_out,
            p_real_crt_signal,
            dummy_view,
            lines_tex,
            osd_tex,
            osd_id: 0,
            badge_tex,
            badge_view,
            badge_id: 0,
            img_tex,
            img_view,
            img_id: 0,
            img_aspect: 4.0 / 3.0,
            has_img: false,
            raw_comp_tex,
            raw_comp_view,
            raw_comp_id: 0,
            raw_comp_f16: vec![0u16; (SW * NL) as usize],
            src: None,
            base,
            chan,
            drive,
            apl,
            burn,
            burn_cur: 0,
            view: None,
            ui_tex,
            rec_target: None,
            rec_readback: None,
            #[cfg(not(target_arch = "wasm32"))]
            rec_async_slots: [None, None],
            #[cfg(not(target_arch = "wasm32"))]
            rec_async_next: 0,
            #[cfg(not(target_arch = "wasm32"))]
            last_rec_u: bytemuck::Zeroable::zeroed(),
            surface_config,
            surface_mode,
            hdr_supported,
            has_scrgb,
            has_pq,
            want_hdr,
            prefer_pq,
            want_transparent: false,
            backend_name,
            adapter_name: info.name,
            device_type_kind,
            device_type_label,
            active_quality: crate::settings::QualityMode::Ultra,
            crt_internal_px: [width, height],
            crt_window_px: [width, height],
            reported_peak_nits: None,
            reported_sdr_nits: None,
            reported_edr_headroom: None,
        };
        if let Some(surf) = surface {
            gpu.refresh_hdr_info(surf, adapter);
        }
        gpu
    }

    pub fn refresh_hdr_info(&mut self, surface: &wgpu::Surface<'_>, adapter: &wgpu::Adapter) {
        let info = surface.display_hdr_info(adapter);
        self.reported_peak_nits = info.luminance.and_then(|l| l.max_nits).filter(|v| *v > 50.0);
        self.reported_sdr_nits = info.luminance.and_then(|l| l.sdr_white_nits).filter(|v| *v > 40.0);
        self.reported_edr_headroom = info.headroom.and_then(|h| h.current).filter(|v| *v > 1.01);
    }

    pub fn hdr_status(&self) -> HdrStatus {
        HdrStatus {
            backend: self.backend_name.clone(),
            adapter_name: self.adapter_name.clone(),
            device_type: self.device_type_label.clone(),
            is_software: self.device_type_kind == wgpu::DeviceType::Cpu,
            active_quality: self.active_quality,
            crt_internal_px: self.crt_internal_px,
            crt_window_px: self.crt_window_px,
            supported: self.hdr_supported,
            has_scrgb: self.has_scrgb,
            has_pq: self.has_pq,
            active_mode: self.surface_mode,
            reported_peak_nits: self.reported_peak_nits,
            reported_sdr_nits: self.reported_sdr_nits,
            reported_edr_headroom: self.reported_edr_headroom,
        }
    }

    fn resolve_quality(&self, req: crate::settings::QualityMode, full_h: u32) -> crate::settings::QualityMode {
        use crate::settings::QualityMode;
        match req {
            QualityMode::Auto => match self.device_type_kind {
                wgpu::DeviceType::Cpu => QualityMode::Low,
                wgpu::DeviceType::VirtualGpu => QualityMode::Balanced,
                wgpu::DeviceType::IntegratedGpu => {
                    if full_h > 1200 {
                        QualityMode::High
                    } else {
                        QualityMode::Ultra
                    }
                }
                wgpu::DeviceType::DiscreteGpu | wgpu::DeviceType::Other => QualityMode::Ultra,
            },
            other => other,
        }
    }

    pub fn want_hdr(&self) -> bool {
        self.want_hdr
    }

    pub fn prefer_pq(&self) -> bool {
        self.prefer_pq
    }

    pub fn want_transparent(&self) -> bool {
        self.want_transparent
    }

    pub fn set_transparent(&mut self, transparent: bool) {
        self.want_transparent = transparent;
    }

    pub fn telemetry(&self) -> (crate::settings::QualityMode, [u32; 2], [u32; 2]) {
        (self.active_quality, self.crt_internal_px, self.crt_window_px)
    }

    pub fn surface_size(&self) -> (u32, u32) {
        (self.surface_config.width, self.surface_config.height)
    }

    pub fn ui_view(&self) -> &wgpu::TextureView {
        &self.ui_tex.view
    }

    pub fn reconfigure(
        &mut self,
        device: &wgpu::Device,
        adapter: &wgpu::Adapter,
        surface: &wgpu::Surface<'_>,
        width: u32,
        height: u32,
        want_hdr: bool,
        prefer_pq: bool,
    ) {
        let w = width.max(1);
        let h = height.max(1);
        let (cfg, mode, has_scrgb, has_pq) = choose_surface_config(
            surface,
            adapter,
            w,
            h,
            want_hdr,
            prefer_pq,
            self.want_transparent,
        );
        self.surface_config = cfg;
        self.surface_mode = mode;
        self.has_scrgb = has_scrgb;
        self.has_pq = has_pq;
        self.hdr_supported = has_scrgb || has_pq;
        self.want_hdr = want_hdr;
        self.prefer_pq = prefer_pq;
        surface.configure(device, &self.surface_config);

        if self.surface_config.format != self.p_present_format {
            self.p_present_format = self.surface_config.format;
            self.p_present = make_pipeline(
                device,
                &self.pipeline_layout,
                &self.shader,
                "fs_present",
                self.p_present_format,
            );
        }
        if self.ui_tex.w != w || self.ui_tex.h != h {
            self.ui_tex = make_target(device, "egui_ui_tex", w, h, wgpu::TextureFormat::Rgba8Unorm);
        }
        self.refresh_hdr_info(surface, adapter);
    }

    fn ensure_src(&mut self, device: &wgpu::Device, w: u32, h: u32) {
        if let Some(s) = &self.src {
            if s.w == w && s.h == h {
                return;
            }
        }
        self.src = Some(make_target(device, "src", w, h, wgpu::TextureFormat::Rgba16Float));
    }

    fn ensure_view(&mut self, device: &wgpu::Device, w: u32, h: u32) {
        let w = w.max(4);
        let h = h.max(4);
        if let Some(v) = &self.view {
            if v.w == w && v.h == h {
                return;
            }
        }
        let qw = (w / 4).max(1);
        let qh = (h / 4).max(1);
        let fmt = wgpu::TextureFormat::Rgba16Float;
        self.view = Some(ViewTargets {
            w,
            h,
            e: [make_target(device, "e0", w, h, fmt), make_target(device, "e1", w, h, fmt)],
            e_cur: 0,
            sc: make_target(device, "sc", w, h, fmt),
            tail: [make_target(device, "tail0", w, h, fmt), make_target(device, "tail1", w, h, fmt)],
            tail_cur: 0,
            eye: [make_target(device, "eye0", w, h, fmt), make_target(device, "eye1", w, h, fmt)],
            q: [
                make_target(device, "q0", qw, qh, fmt),
                make_target(device, "q1", qw, qh, fmt),
                make_target(device, "q2", qw, qh, fmt),
            ],
            crt_out: make_target(device, "crt_out", w, h, fmt),
            cur: 0,
        });
    }

    fn make_tex_bg(
        &self,
        device: &wgpu::Device,
        t0: &wgpu::TextureView,
        t1: &wgpu::TextureView,
        t2: &wgpu::TextureView,
        t3: &wgpu::TextureView,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.tex_bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(t0) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(t1) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(t2) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(t3) },
            ],
        })
    }

    fn run_pass(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        pipeline: &wgpu::RenderPipeline,
        tex_bg: &wgpu::BindGroup,
        slot: usize,
    ) {
        let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::DontCare(unsafe { wgpu::LoadOpDontCare::enabled() }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        rp.set_pipeline(pipeline);
        rp.set_bind_group(0, &self.global_bg, &[(slot * self.uniform_stride) as u32]);
        rp.set_bind_group(1, tex_bg, &[]);
        rp.draw(0..3, 0..1);
    }

    fn clear_target(encoder: &mut wgpu::CommandEncoder, target: &wgpu::TextureView) {
        let _rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("clear_target"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
    }

    fn write_slot(&mut self, slot: usize, u: &GpuUniforms) {
        let off = slot * self.uniform_stride;
        let bytes = bytemuck::bytes_of(u);
        self.uniform_staging[off..off + bytes.len()].copy_from_slice(bytes);
    }

    fn build_uniforms(
        &self,
        fi: &FrameInput,
        crt_rect_px: [f32; 4],
        internal_px: [f32; 2],
        q_px: [f32; 2],
        fast_beam: bool,
    ) -> GpuUniforms {
        let u = &fi.u;
        let vw = internal_px[0].max(4.0);
        let vh = internal_px[1].max(4.0);
        let tail_gain = if u.scan == 0 { 1.0 } else { 0.0 };
        let eye_k_eff = if fi.reset_trails {
            1.0
        } else if u.scan == 0 {
            u.eye_k
        } else {
            u.eye_k_frame
        };
        let burn_rate_eff = if fi.burn_now { 0.35 } else { u.burn_rate };
        let p = &u.phos;

        let eff_aspect = if fi.force_43_fill {
            4.0 / 3.0
        } else if fi.crop_43 {
            -self.img_aspect.abs()
        } else {
            self.img_aspect.abs()
        };
        let transparent_shader_mode = if !self.want_transparent {
            0.0
        } else {
            match self.surface_config.alpha_mode {
                wgpu::CompositeAlphaMode::Opaque => 0.0,
                wgpu::CompositeAlphaMode::PostMultiplied => 2.0,
                _ => 1.0, // PreMultiplied / Inherit / Auto
            }
        };
        GpuUniforms {
            p0: [u.time, u.field_phase, eff_aspect, burn_rate_eff],
            u0: [u.frame, u.pattern.max(0) as u32, u.src_w.max(1) as u32, u.src_h.max(1) as u32],
            i0: [u.field, u.interlaced, u.vcr, self.has_img as i32],
            i1: [u.input, u.comb, u.mask, u.bezel],
            flat_reset: [u.flat[0], u.flat[1], u.flat[2], if fi.reset_trails { 1.0 } else { 0.0 }],
            bb0: [u.luma_sigma, u.i_sigma, u.q_sigma, u.chroma_delay],
            bb1: [u.vcr_sharp, u.tape_noise, u.chroma_noise, u.dropout],
            ch0: [u.snow, u.noise, u.ghost_amp, u.ghost_delay],
            ch1: [u.interf_amp, u.interf_freq, u.hum, u.impulse],
            dec0: [u.fine_tune, u.contrast, u.brightness, u.color],
            dec1: [u.tint, u.sharp, u.killer, u.rx_chroma_sigma],
            view_curv: [u.view[0], u.view[1], u.view[2], u.curv],
            vp0: [vw, vh, u.corner, u.hsize],
            geom0: [u.vsize, u.hpos, u.vpos, u.pin],
            geom1: [u.breath, u.vphase, u.field_shift, u.overscan],
            geom2: [u.ripple, u.conv_dyn, u.spot, u.spot_h],
            conv: [u.conv_r[0], u.conv_r[1], u.conv_b[0], u.conv_b[1]],
            tube0: [u.bloom, u.gamma, u.pitch, u.bm],
            tube1: [u.mask_strength, u.anti_moire, u.wire, u.purity],
            tube2: [u.purity_seed[0], u.purity_seed[1], u.burn_amt, u.sat],
            degauss_abl: [u.degauss[0], u.degauss[1], u.degauss[2], u.abl],
            focus: [u.focus[0], u.focus[1], u.focus[2], if fast_beam { 1.0 } else { 0.0 }],
            emission: [
                u.emission[0],
                u.emission[1],
                u.emission[2],
                if fi.raw_composite.is_some() { 1.0 } else { 0.0 },
            ],
            cutoff: [u.cutoff[0], u.cutoff[1], u.cutoff[2], transparent_shader_mode],
            imax: [u.imax[0], u.imax[1], u.imax[2], u.anomaly_glow],
            collapse: u.collapse,
            pers0: [u.decay[0], u.decay[1], u.decay[2], u.eye_k],
            pers1: [u.frac[0], u.frac[1], u.frac[2], tail_gain],
            scan0: [u.tau_fast[0], u.tau_fast[1], u.tau_fast[2], u.scan_phase],
            scan1: [u.tau_slow[0], u.tau_slow[1], u.tau_slow[2], u.scan_w],
            scan2: [u.scan_a, eye_k_eff, u.scan as f32, if fi.osd.is_some() { 1.0 } else { 0.0 }],
            phos0: [p[0], p[1], p[2], 0.0],
            phos1: [p[3], p[4], p[5], 0.0],
            phos2: [p[6], p[7], p[8], 0.0],
            glass0: [u.diffuse, u.halation, u.ambient, u.reflect],
            glass1: [u.vignette, u.exposure, u.diffuse_sigma_px, u.halation_sigma_px],
            glass2: [u.glass[0], u.glass[1], u.glass[2], if fi.badge.is_some() { 1.0 } else { 0.0 }],
            hdr0: [self.surface_mode.shader_mode(), u.hdr_paper_white, u.hdr_peak_nits, u.hdr_ui_nits],
            crt_rect: crt_rect_px,
            blur_p: [1.0, 0.0, q_px[0], q_px[1]],
        }
    }

    /// Runs the full CRT physics simulation pipeline into `view.crt_out` (`Rgba16Float` linear HDR).
    pub fn render_crt(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        fi: &FrameInput,
        crt_rect_px: [f32; 4],
    ) {
        self.render_crt_for_stage(device, queue, encoder, fi, crt_rect_px, CaptureStage::FullCrt);
    }

    /// Runs only the GPU pipeline stages required by `stage`:
    /// - `FullCrt`: full 10-stage CRT physics pipeline.
    /// - `AnalogSignal`: uploads inputs + runs passes 1–4 (`source → baseband → channel → decode`)
    ///   skipping tube/beam/blur/composite (ideal for ultra-lightweight headless Real CRT streaming).
    /// - `CleanBroadcast`: uploads inputs + uniforms only, skipping all RF/CRT passes.
    pub fn render_crt_for_stage(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        fi: &FrameInput,
        crt_rect_px: [f32; 4],
        stage: CaptureStage,
    ) {
        let full_w = (crt_rect_px[2].round() as u32).max(4);
        let full_h = (crt_rect_px[3].round() as u32).max(4);
        let eff_quality = self.resolve_quality(fi.quality, full_h);
        let (vw, vh, render_scale) = eff_quality.scale_dims(full_w, full_h);
        let fast_beam = eff_quality.fast_beam();
        let skip_blur = eff_quality.skip_blur() || (fi.u.diffuse <= 0.001 && fi.u.halation <= 0.001);
        self.active_quality = eff_quality;
        self.crt_internal_px = [vw, vh];
        self.crt_window_px = [full_w, full_h];

        // Upload updated post-decoder TV OSD if active & changed.
        if let Some((id, rgba)) = &fi.osd {
            if *id != self.osd_id && rgba.len() == crate::osd::OSD_W * crate::osd::OSD_H * 4 {
                self.osd_id = *id;
                queue.write_texture(
                    self.osd_tex.as_image_copy(),
                    rgba,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some((crate::osd::OSD_W * 4) as u32),
                        rows_per_image: Some(crate::osd::OSD_H as u32),
                    },
                    wgpu::Extent3d {
                        width: crate::osd::OSD_W as u32,
                        height: crate::osd::OSD_H as u32,
                        depth_or_array_layers: 1,
                    },
                );
            }
        }

        // Upload updated pre-broadcast network badge if active & changed.
        if let Some((id, rgba)) = &fi.badge {
            if *id != self.badge_id && rgba.len() == crate::badge::BADGE_W * crate::badge::BADGE_H * 4 {
                self.badge_id = *id;
                queue.write_texture(
                    self.badge_tex.as_image_copy(),
                    rgba,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some((crate::badge::BADGE_W * 4) as u32),
                        rows_per_image: Some(crate::badge::BADGE_H as u32),
                    },
                    wgpu::Extent3d {
                        width: crate::badge::BADGE_W as u32,
                        height: crate::badge::BADGE_H as u32,
                        depth_or_array_layers: 1,
                    },
                );
            }
        }

        // Upload direct hardware raw NTSC composite waveform if active & changed.
        if let Some((id, raw)) = &fi.raw_composite {
            if *id != self.raw_comp_id && raw.samples.len() == (SW * NL) as usize {
                self.raw_comp_id = *id;
                for (dst, &v) in self.raw_comp_f16.iter_mut().zip(raw.samples.iter()) {
                    *dst = f32_to_f16(v);
                }
                queue.write_texture(
                    self.raw_comp_tex.as_image_copy(),
                    bytemuck::cast_slice(&self.raw_comp_f16),
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some((SW * 2) as u32),
                        rows_per_image: Some(NL as u32),
                    },
                    wgpu::Extent3d { width: SW as u32, height: NL as u32, depth_or_array_layers: 1 },
                );
            }
        }

        // Upload new user image or video frame if changed.
        // Reuse `self.img_tex` in-place whenever dimensions match (avoids 60 texture allocations/sec
        // and prevents WebGPU VK_ERROR_OUT_OF_DEVICE_MEMORY when GC lags behind frame uploads).
        if let Some((id, img)) = &fi.image {
            if *id != self.img_id {
                self.img_id = *id;
                let (w, h, data) = &**img;
                let w = (*w as u32).max(1);
                let h = (*h as u32).max(1);
                let cur = self.img_tex.size();
                if cur.width != w || cur.height != h {
                    let usage = if cfg!(target_arch = "wasm32") {
                        wgpu::TextureUsages::TEXTURE_BINDING
                            | wgpu::TextureUsages::COPY_DST
                            | wgpu::TextureUsages::RENDER_ATTACHMENT
                    } else {
                        wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST
                    };
                    let tex = device.create_texture(&wgpu::TextureDescriptor {
                        label: Some("img_tex"),
                        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: wgpu::TextureFormat::Rgba8Unorm,
                        usage,
                        view_formats: &[],
                    });
                    self.img_tex.destroy();
                    self.img_view = tex.create_view(&wgpu::TextureViewDescriptor::default());
                    self.img_tex = tex;
                }
                queue.write_texture(
                    self.img_tex.as_image_copy(),
                    data,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(w * 4),
                        rows_per_image: Some(h),
                    },
                    wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                );
                self.img_aspect = w as f32 / h as f32;
                self.has_img = true;
            }
        }

        self.ensure_view(device, vw, vh);
        self.ensure_src(device, fi.u.src_w.max(1) as u32, fi.u.src_h.max(1) as u32);

        let q_px = {
            let v = self.view.as_ref().unwrap();
            [v.q[0].w as f32, v.q[0].h as f32]
        };

        // Populate all 6 dynamic uniform slots in one upload.
        let base_u = self.build_uniforms(fi, crt_rect_px, [vw as f32, vh as f32], q_px, fast_beam);
        self.write_slot(0, &base_u);

        let diff_sigma = (fi.u.diffuse_sigma_px * render_scale).max(0.3);
        let hala_sigma = (fi.u.halation_sigma_px * render_scale).max(0.6);
        let blur_specs = [
            ([1.0f32, 0.0f32], diff_sigma),
            ([0.0, 1.0], diff_sigma),
            ([1.0, 0.0], hala_sigma),
            ([0.0, 1.0], hala_sigma),
        ];
        for (idx, (dir, sigma)) in blur_specs.into_iter().enumerate() {
            let mut bu = base_u;
            bu.blur_p = [dir[0], dir[1], q_px[0], q_px[1]];
            bu.glass1[2] = sigma;
            self.write_slot(idx + 1, &bu);
        }

        // Slot 5: SDR unorm mode for PNG screenshot readback
        let mut shot_u = base_u;
        shot_u.hdr0[0] = SurfaceMode::SdrUnorm.shader_mode();
        self.write_slot(5, &shot_u);

        // Slot 6: Clean CRT-only SDR unorm mode for live video recording & offline render
        // (fills 0..rec_w x 0..rec_h with opaque alpha and zero egui UI overlay).
        let rec_w = (full_w & !1).max(4);
        let rec_h = (full_h & !1).max(4);
        let mut rec_u = base_u;
        rec_u.hdr0[0] = SurfaceMode::SdrUnorm.shader_mode();
        rec_u.cutoff[3] = 0.0;
        rec_u.crt_rect = [0.0, 0.0, rec_w as f32, rec_h as f32];
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.last_rec_u = rec_u;
        }
        self.write_slot(6, &rec_u);

        queue.write_buffer(&self.uniform_buf, 0, &self.uniform_staging);

        if fi.clear_burn {
            for t in &self.burn {
                Self::clear_target(encoder, &t.view);
            }
        }

        let u = &fi.u;
        if stage == CaptureStage::CleanBroadcast {
            // Headless Clean 4:3 bypass only needs img/badge/osd textures & uniforms.
            return;
        }
        if fi.new_field {
            // Upload CPU line-timing / sync table (NL x 2 Rgba32Float).
            // When direct raw composite is active, inject each scanline's exact colorburst PLL
            // phase delta into `L1.x` so ViCTR's TV demodulator tracks real console timing
            // (e.g., NES 2C02's 227.333 color cycles/line).
            if fi.lines.len() == (NL * 2 * 4) as usize {
                let lines_upload: std::borrow::Cow<'_, [f32]> = if let Some((_, raw)) = &fi.raw_composite {
                    let mut patched = fi.lines.clone();
                    let tau = std::f32::consts::TAU;
                    for l in 0..(NL as usize) {
                        let std_lp = (0.5 * (l as f32) + fi.u.field_phase).fract();
                        let delta = raw.line_phase_rad[l] - tau * std_lp;
                        patched[(NL as usize + l) * 4] += delta;
                    }
                    std::borrow::Cow::Owned(patched)
                } else {
                    std::borrow::Cow::Borrowed(&fi.lines)
                };
                queue.write_texture(
                    self.lines_tex.as_image_copy(),
                    bytemuck::cast_slice(&lines_upload),
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some((NL * 4 * 4) as u32),
                        rows_per_image: Some(2),
                    },
                    wgpu::Extent3d { width: NL as u32, height: 2, depth_or_array_layers: 1 },
                );
            }

            if fi.raw_composite.is_some() {
                // Direct hardware composite wire: skip `fs_source` & `fs_baseband` and plug straight into `fs_channel`.
                let bg = self.make_tex_bg(device, &self.raw_comp_view, &self.dummy_view, &self.dummy_view, &self.dummy_view);
                self.run_pass(encoder, &self.chan.view, &self.p_chan, &bg, 0);
            } else {
                // 1. source
                let src_view = &self.src.as_ref().unwrap().view;
                let badge_v = if fi.badge.is_some() { &self.badge_view } else { &self.dummy_view };
                let bg = self.make_tex_bg(device, &self.img_view, badge_v, &self.dummy_view, &self.dummy_view);
                self.run_pass(encoder, src_view, &self.p_source, &bg, 0);

                // 2. baseband
                let bg = self.make_tex_bg(device, src_view, &self.dummy_view, &self.dummy_view, &self.dummy_view);
                self.run_pass(encoder, &self.base.view, &self.p_base, &bg, 0);

                // 3. channel
                let bg = self.make_tex_bg(device, &self.base.view, &self.dummy_view, &self.dummy_view, &self.dummy_view);
                self.run_pass(encoder, &self.chan.view, &self.p_chan, &bg, 0);
            }

            // 4. decode
            let bg = self.make_tex_bg(device, &self.chan.view, &self.dummy_view, &self.dummy_view, &self.dummy_view);
            self.run_pass(encoder, &self.drive.view, &self.p_decode, &bg, 0);

            if stage == CaptureStage::AnalogSignal {
                // Headless Real CRT RF/VHS Signal stops right after demodulation into `self.drive`.
                return;
            }

            // 4b. APL (1x1 average picture level)
            let bg = self.make_tex_bg(device, &self.drive.view, &self.dummy_view, &self.dummy_view, &self.dummy_view);
            self.run_pass(encoder, &self.apl.view, &self.p_apl, &bg, 0);

            // 5. burn-in
            if u.burn_rate > 0.0 || fi.burn_now {
                let (prev, next) = (self.burn_cur, 1 - self.burn_cur);
                let bg = self.make_tex_bg(
                    device,
                    &self.burn[prev].view,
                    &self.drive.view,
                    &self.dummy_view,
                    &self.dummy_view,
                );
                self.run_pass(encoder, &self.burn[next].view, &self.p_burn, &bg, 0);
                self.burn_cur = next;
            }

            // 6. beam + mask
            let e_next = 1 - self.view.as_ref().unwrap().e_cur;
            {
                let bg = self.make_tex_bg(
                    device,
                    &self.drive.view,
                    &self.dummy_view,
                    &self.burn[self.burn_cur].view,
                    &self.apl.view,
                );
                let dst = &self.view.as_ref().unwrap().e[e_next].view;
                self.run_pass(encoder, dst, &self.p_beam, &bg, 0);
            }
            self.view.as_mut().unwrap().e_cur = e_next;

            // 7. multi-frame phosphor afterglow accumulator (runs on every 60 Hz CRT field
            //    for BOTH per-field mode AND rolling-beam mode so long-persistence VT/P39 tails
            //    decay smoothly across arbitrary frames!)
            let (e_cur, t_old, t_nxt) = {
                let v = self.view.as_ref().unwrap();
                (v.e_cur, v.tail_cur, 1 - v.tail_cur)
            };
            {
                let v = self.view.as_ref().unwrap();
                let bg = self.make_tex_bg(device, &v.e[e_cur].view, &v.tail[t_old].view, &self.dummy_view, &self.dummy_view);
                self.run_pass(encoder, &v.tail[t_nxt].view, &self.p_tail, &bg, 0);
            }
            self.view.as_mut().unwrap().tail_cur = t_nxt;

            if u.scan == 0 {
                self.eye_and_glass(device, encoder, false, skip_blur);
            }
        }

        if stage == CaptureStage::AnalogSignal {
            return;
        }

        if u.scan != 0 {
            // 7b. rolling scan (combines fast rolling beam strike with multi-frame slow phosphor tail `t2`)
            {
                let v = self.view.as_ref().unwrap();
                let bg = self.make_tex_bg(
                    device,
                    &v.e[v.e_cur].view,
                    &v.e[1 - v.e_cur].view,
                    &v.tail[1 - v.tail_cur].view,
                    &self.dummy_view,
                );
                self.run_pass(encoder, &v.sc.view, &self.p_scan, &bg, 0);
            }
            self.eye_and_glass(device, encoder, true, skip_blur);
        }

        // 9. composite into linear HDR CRT target
        {
            let v = self.view.as_ref().unwrap();
            let t1_v = if skip_blur { &self.dummy_view } else { &v.q[0].view };
            let t2_v = if skip_blur { &self.dummy_view } else { &v.q[2].view };
            let bg = self.make_tex_bg(
                device,
                &v.eye[v.cur].view,
                t1_v,
                t2_v,
                &self.dummy_view,
            );
            self.run_pass(encoder, &v.crt_out.view, &self.p_comp, &bg, 0);
        }
    }

    fn eye_and_glass(&mut self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, use_scan: bool, skip_blur: bool) {
        let nxt = {
            let v = self.view.as_ref().unwrap();
            let cur = v.cur;
            let nxt = 1 - cur;
            let e_view = if use_scan { &v.sc.view } else { &v.e[v.e_cur].view };
            let t_view = if use_scan { &v.sc.view } else { &v.tail[v.tail_cur].view };

            // eye integration
            let bg = self.make_tex_bg(device, e_view, t_view, &v.eye[cur].view, &self.dummy_view);
            self.run_pass(encoder, &v.eye[nxt].view, &self.p_eye, &bg, 0);

            if !skip_blur {
                // quarter-res downsample
                let bg = self.make_tex_bg(device, &v.eye[nxt].view, &self.dummy_view, &self.dummy_view, &self.dummy_view);
                self.run_pass(encoder, &v.q[0].view, &self.p_down, &bg, 0);

                // 4-pass separable diffusion + halation blur (uniform slots 1..=4)
                let blur_io = [(0usize, 1usize, 1usize), (1, 0, 2), (0, 1, 3), (1, 2, 4)];
                for (from, to, slot) in blur_io {
                    let bg = self.make_tex_bg(device, &v.q[from].view, &self.dummy_view, &self.dummy_view, &self.dummy_view);
                    self.run_pass(encoder, &v.q[to].view, &self.p_blur, &bg, slot);
                }
            }
            nxt
        };
        self.view.as_mut().unwrap().cur = nxt;
    }

    /// Presents linear HDR CRT + premultiplied sRGB egui UI overlay to the native swapchain.
    pub fn present(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        surface_view: &wgpu::TextureView,
    ) {
        let crt_view = self.view.as_ref().map(|v| &v.crt_out.view).unwrap_or(&self.dummy_view);
        let bg = self.make_tex_bg(device, crt_view, &self.ui_tex.view, &self.dummy_view, &self.dummy_view);
        self.run_pass(encoder, surface_view, &self.p_present, &bg, 0);
    }

    /// Zero-copy WebGPU upload from an HTML `<video>`, `<canvas>`, or `ImageBitmap`.
    #[cfg(target_arch = "wasm32")]
    pub fn upload_external_image(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        source: wgpu::ExternalImageSource,
        width: u32,
        height: u32,
    ) {
        let w = width.max(1);
        let h = height.max(1);
        let cur = self.img_tex.size();
        let need_new = !self.has_img || cur.width != w || cur.height != h;
        if need_new {
            let tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("img_ext_tex"),
                size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_DST
                    | wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            });
            self.img_tex.destroy();
            self.img_view = tex.create_view(&wgpu::TextureViewDescriptor::default());
            self.img_tex = tex;
        }
        queue.copy_external_image_to_texture(
            &wgpu::CopyExternalImageSourceInfo {
                source,
                origin: wgpu::Origin2d::ZERO,
                flip_y: false,
            },
            wgpu::CopyExternalImageDestInfo {
                texture: &self.img_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
                color_space: wgpu::PredefinedColorSpace::Srgb,
                premultiplied_alpha: false,
            },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        self.img_aspect = w as f32 / h as f32;
        self.has_img = true;
        // Bump img_id so any subsequent CPU image upload (e.g. Teletext) won't collide.
        self.img_id = self.img_id.wrapping_add(1).max(1);
    }

    pub fn clear_image(&mut self) {
        self.has_img = false;
    }

    /// Renders an SDR sRGB `Rgba8Unorm` copy of the full window (CRT + UI) and reads it back for PNG export.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn capture_sdr_rgba8(&self, device: &wgpu::Device, queue: &wgpu::Queue) -> Result<(u32, u32, Vec<u8>), String> {
        let w = self.surface_config.width.max(1);
        let h = self.surface_config.height.max(1);
        let target = make_target(device, "screenshot_rgba8", w, h, wgpu::TextureFormat::Rgba8Unorm);

        let bytes_per_row = align_up((w * 4) as usize, wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize) as u32;
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("screenshot_readback"),
            size: (bytes_per_row * h) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("screenshot_encoder"),
        });
        let crt_view = self.view.as_ref().map(|v| &v.crt_out.view).unwrap_or(&self.dummy_view);
        let bg = self.make_tex_bg(device, crt_view, &self.ui_tex.view, &self.dummy_view, &self.dummy_view);
        self.run_pass(&mut encoder, &target.view, &self.p_present_sdr_rgba8, &bg, 5);
        encoder.copy_texture_to_buffer(
            target._tex.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(bytes_per_row),
                    rows_per_image: Some(h),
                },
            },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        queue.submit(std::iter::once(encoder.finish()));

        let slice = readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv()
            .map_err(|e| format!("screenshot channel error: {e}"))?
            .map_err(|e| format!("screenshot map error: {e}"))?;

        let mapped = slice
            .get_mapped_range()
            .map_err(|e| format!("screenshot map range error: {e}"))?;
        let mut out = Vec::with_capacity((w * h * 4) as usize);
        for row in 0..h as usize {
            let start = row * bytes_per_row as usize;
            let row_slice = &mapped[start..start + (w * 4) as usize];
            out.extend_from_slice(row_slice);
        }
        drop(mapped);
        readback.unmap();
        Ok((w, h, out))
    }

    /// Keeps uniform slot 6's `crt_rect` matched to the actual capture render-target
    /// dimensions `(w, h)` so `fs_present` maps the full `crt_out` texture 0..1 across
    /// downscaled (e.g. 1080p-capped) recording targets instead of cropping the top-left.
    #[cfg(not(target_arch = "wasm32"))]
    fn sync_rec_slot_rect(&mut self, queue: &wgpu::Queue, w: u32, h: u32) {
        let target_rect = [0.0, 0.0, w as f32, h as f32];
        if self.last_rec_u.crt_rect != target_rect {
            self.last_rec_u.crt_rect = target_rect;
            let rec_u = self.last_rec_u;
            self.write_slot(6, &rec_u);
            let off = (6 * self.uniform_stride) as u64;
            queue.write_buffer(&self.uniform_buf, off, bytemuck::bytes_of(&rec_u));
        }
    }

    /// Captures a clean, UI-free SDR `Rgba8Unorm` frame of ONLY the CRT television output
    /// (at `crt_internal_px`, even dimensions for H.264 `yuv420p` compatibility) using cached
    /// GPU readback buffers for smooth 60 fps recording and headless offline rendering.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn capture_crt_rgba8(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) -> Result<(u32, u32, Vec<u8>), String> {
        let raw_h = self.crt_window_px[1].max(4);
        self.capture_crt_rgba8_for_stage(device, queue, raw_h, CaptureStage::FullCrt)
    }

    /// Immediate synchronous GPU readback for a specific `CaptureStage` (used by `--headless`
    /// broadcasting so there is zero 1-frame async readback delay when no display swapchain exists).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn capture_crt_rgba8_for_stage(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        max_h: u32,
        stage: CaptureStage,
    ) -> Result<(u32, u32, Vec<u8>), String> {
        let (w, h) = stage.capture_dims(self.crt_window_px[0].max(4), self.crt_window_px[1].max(4), max_h);
        self.sync_rec_slot_rect(queue, w, h);

        let need_alloc = self
            .rec_readback
            .as_ref()
            .map(|(rw, rh, _, _)| *rw != w || *rh != h)
            .unwrap_or(true);
        if need_alloc {
            let target = make_target(device, "crt_rec_rgba8", w, h, wgpu::TextureFormat::Rgba8Unorm);
            let bpr = align_up((w * 4) as usize, wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize) as u32;
            let buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("crt_rec_readback"),
                size: (bpr * h) as u64,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            self.rec_target = Some(target);
            self.rec_readback = Some((w, h, bpr, buf));
        }

        let target = self.rec_target.as_ref().unwrap();
        let (_, _, bytes_per_row, readback) = self.rec_readback.as_ref().unwrap();
        let bpr = *bytes_per_row;

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("crt_rec_encoder"),
        });
        match stage {
            CaptureStage::FullCrt => {
                let crt_view = self.view.as_ref().map(|v| &v.crt_out.view).unwrap_or(&self.dummy_view);
                let bg = self.make_tex_bg(device, crt_view, &self.dummy_view, &self.dummy_view, &self.dummy_view);
                self.run_pass(&mut encoder, &target.view, &self.p_present_sdr_rgba8, &bg, 6);
            }
            CaptureStage::AnalogSignal => {
                let bg = self.make_tex_bg(device, &self.drive.view, &self.dummy_view, &self.dummy_view, &self.dummy_view);
                self.run_pass(&mut encoder, &target.view, &self.p_real_crt_signal, &bg, 6);
            }
            CaptureStage::CleanBroadcast => {
                let bg = self.make_tex_bg(device, &self.img_view, &self.badge_view, &self.dummy_view, &self.dummy_view);
                self.run_pass(&mut encoder, &target.view, &self.p_clean_tv_out, &bg, 6);
            }
        }
        encoder.copy_texture_to_buffer(
            target._tex.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(bpr),
                    rows_per_image: Some(h),
                },
            },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        queue.submit(std::iter::once(encoder.finish()));

        let slice = readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv()
            .map_err(|e| format!("capture channel error: {e}"))?
            .map_err(|e| format!("capture map error: {e}"))?;

        let mapped = slice
            .get_mapped_range()
            .map_err(|e| format!("capture map range error: {e}"))?;
        let mut out = Vec::with_capacity((w * h * 4) as usize);
        let row_bytes = (w * 4) as usize;
        if bpr as usize == row_bytes {
            out.extend_from_slice(&mapped[..row_bytes * h as usize]);
        } else {
            for row in 0..h as usize {
                let start = row * bpr as usize;
                out.extend_from_slice(&mapped[start..start + row_bytes]);
            }
        }
        drop(mapped);
        readback.unmap();
        Ok((w, h, out))
    }

    /// Double-buffered, **non-blocking** GPU readback of the clean UI-free CRT frame (downscaled on
    /// the GPU to at most `max_h` pixels tall, e.g. `1080`, preserving aspect ratio).
    /// Returns the *previously* submitted frame once ready without ever calling `wait_indefinitely()`,
    /// eliminating frame drops and GPU pipeline stalls during live `Ctrl+R` recording & OBS streaming!
    #[cfg(not(target_arch = "wasm32"))]
    pub fn capture_crt_rgba8_async(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        max_h: u32,
        stage: CaptureStage,
    ) -> Option<(u32, u32, Vec<u8>)> {
        use std::sync::atomic::Ordering;

        let (w, h) = stage.capture_dims(self.crt_window_px[0], self.crt_window_px[1], max_h);

        // 1. Non-blocking poll to harvest any completed slot from the previous frame.
        let _ = device.poll(wgpu::PollType::Poll);
        let mut completed: Option<(u32, u32, Vec<u8>)> = None;
        for step in 0..2 {
            let idx = (self.rec_async_next + step) % 2;
            if let Some(slot) = self.rec_async_slots[idx].as_mut() {
                if slot.in_flight && slot.ready.load(Ordering::Acquire) {
                    slot.in_flight = false;
                    if slot.ok.load(Ordering::Acquire) {
                        let slice = slot.buf.slice(..);
                        if let Ok(mapped) = slice.get_mapped_range() {
                            let row_bytes = (slot.w * 4) as usize;
                            let mut out = Vec::with_capacity(row_bytes * slot.h as usize);
                            if slot.bpr as usize == row_bytes {
                                out.extend_from_slice(&mapped[..row_bytes * slot.h as usize]);
                            } else {
                                for row in 0..slot.h as usize {
                                    let start = row * slot.bpr as usize;
                                    out.extend_from_slice(&mapped[start..start + row_bytes]);
                                }
                            }
                            drop(mapped);
                            slot.buf.unmap();
                            completed = Some((slot.w, slot.h, out));
                            break;
                        }
                        slot.buf.unmap();
                    }
                }
            }
        }

        // 2. Kick off the next async copy into whichever slot is currently free.
        let free_idx = (0..2)
            .map(|s| (self.rec_async_next + s) % 2)
            .find(|&idx| self.rec_async_slots[idx].as_ref().map_or(true, |s| !s.in_flight));
        if let Some(idx) = free_idx {
            let need_target = self
                .rec_target
                .as_ref()
                .map_or(true, |t| t.w != w || t.h != h);
            if need_target {
                self.rec_target = Some(make_target(device, "crt_rec_rgba8", w, h, wgpu::TextureFormat::Rgba8Unorm));
            }
            let need_slot = self.rec_async_slots[idx]
                .as_ref()
                .map_or(true, |s| s.w != w || s.h != h);
            if need_slot {
                let bpr = align_up((w * 4) as usize, wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize) as u32;
                let buf = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("crt_rec_async_readback"),
                    size: (bpr * h) as u64,
                    usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                    mapped_at_creation: false,
                });
                self.rec_async_slots[idx] = Some(AsyncReadbackSlot {
                    w,
                    h,
                    bpr,
                    buf,
                    in_flight: false,
                    ready: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
                    ok: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
                });
            }
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("crt_rec_async_encoder"),
            });
            self.sync_rec_slot_rect(queue, w, h);
            let target = self.rec_target.as_ref().unwrap();
            match stage {
                CaptureStage::FullCrt => {
                    let crt_view = self.view.as_ref().map(|v| &v.crt_out.view).unwrap_or(&self.dummy_view);
                    let bg = self.make_tex_bg(device, crt_view, &self.dummy_view, &self.dummy_view, &self.dummy_view);
                    self.run_pass(&mut encoder, &target.view, &self.p_present_sdr_rgba8, &bg, 6);
                }
                CaptureStage::AnalogSignal => {
                    let bg = self.make_tex_bg(device, &self.drive.view, &self.dummy_view, &self.dummy_view, &self.dummy_view);
                    self.run_pass(&mut encoder, &target.view, &self.p_real_crt_signal, &bg, 6);
                }
                CaptureStage::CleanBroadcast => {
                    let bg = self.make_tex_bg(device, &self.img_view, &self.badge_view, &self.dummy_view, &self.dummy_view);
                    self.run_pass(&mut encoder, &target.view, &self.p_clean_tv_out, &bg, 6);
                }
            }
            let slot = self.rec_async_slots[idx].as_mut().unwrap();
            encoder.copy_texture_to_buffer(
                target._tex.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &slot.buf,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(slot.bpr),
                        rows_per_image: Some(slot.h),
                    },
                },
                wgpu::Extent3d { width: slot.w, height: slot.h, depth_or_array_layers: 1 },
            );
            queue.submit(std::iter::once(encoder.finish()));

            slot.ready.store(false, Ordering::Release);
            slot.ok.store(false, Ordering::Release);
            slot.in_flight = true;
            let ready_flag = slot.ready.clone();
            let ok_flag = slot.ok.clone();
            slot.buf.slice(..).map_async(wgpu::MapMode::Read, move |res| {
                ok_flag.store(res.is_ok(), Ordering::Release);
                ready_flag.store(true, Ordering::Release);
            });
            self.rec_async_next = (idx + 1) % 2;
        }

        completed
    }

    /// Drops async readback slots when live recording / video output stops.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn reset_async_capture(&mut self) {
        self.rec_async_slots = [None, None];
        self.rec_async_next = 0;
    }
}

/// Fast IEEE-754 binary32 -> binary16 conversion for uploading raw composite `R16Float` textures.
fn f32_to_f16(v: f32) -> u16 {
    let bits = v.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xFF) as i32;
    let mant = bits & 0x007F_FFFF;
    if exp == 255 {
        return sign | 0x7C00 | if mant != 0 { 0x0200 } else { 0 };
    }
    let exp16 = exp - 127 + 15;
    if exp16 >= 31 {
        return sign | 0x7C00;
    }
    if exp16 <= 0 {
        if exp16 < -10 {
            return sign;
        }
        let m = (mant | 0x0080_0000) >> (14 - exp16);
        return sign | ((m + 1) >> 1) as u16;
    }
    sign | ((exp16 as u16) << 10) | ((mant + 0x1000) >> 13) as u16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f32_to_f16_encodes_ntsc_voltage_levels_accurately() {
        assert_eq!(f32_to_f16(0.0), 0x0000);
        assert_eq!(f32_to_f16(1.0), 0x3C00);
        assert_eq!(f32_to_f16(-0.5), 0xB800);
        assert_eq!(f32_to_f16(-0.4), 0xB666);
    }

    #[test]
    fn live_capture_dims_preserve_aspect_cap_1080p_and_stay_even() {
        assert_eq!(compute_live_capture_dims(3840, 2160, 1080), (1920, 1080));
        assert_eq!(compute_live_capture_dims(2560, 1440, 1080), (1920, 1080));
        assert_eq!(compute_live_capture_dims(1920, 1440, 1080), (1440, 1080));
        assert_eq!(compute_live_capture_dims(1281, 961, 1080), (1280, 960));
    }
}
