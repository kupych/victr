#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

// Platform-agnostic CRT core re-exported at the desktop crate root so all
// desktop backends and UI modules can reference `crate::sim`, `crate::gpu`, etc.
pub use victr_core::{gpu, guide, osd, provider, settings, shaders, sim, splash, teletext};

mod about;
mod ambient_sensor;
mod app;
mod audio;
mod bleed;
mod capture;
mod channels_file;
mod custom_provider;
mod director;
mod folders;
mod hyprland;
mod idle;
mod jellyfin;
mod link;
mod m3u;
mod mpv;
mod mpv_bootstrap;
mod music_video;
mod nes;
mod offline_cache;
mod osc;
mod phone_remote;
mod plex;
mod recorder;
mod remote_ui;
mod retro;
mod smart_query;
mod sys_check;
mod terminal;
mod terminal_font;
mod updater;
mod web_channel;

use crate::app::CrtApp;
use crate::gpu::Gpu;
use std::path::PathBuf;
use std::sync::Arc;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::{Fullscreen, Icon, Window, WindowId};

struct CliArgs {
    profile: Option<String>,
    headless: bool,
    remote_port: Option<u16>,
    channel: Option<u16>,
    screenshot: Option<PathBuf>,
    render_script: Option<PathBuf>,
    render_output: Option<PathBuf>,
    live_script: Option<PathBuf>,
    osc_port: Option<u16>,
    terminal_cmd: Option<String>,
    vcam_dev: Option<String>,
    stream_url: Option<String>,
    stream_stage: victr_core::gpu::CaptureStage,
    stream_fps: Option<u32>,
    preset: Option<usize>,
    zoom: Option<f32>,
    pattern: Option<usize>,
    mpv_src: Option<(String, f64)>,
    fullscreen: bool,
    floating: bool,
    sidebar_open: bool,
    pixel_perfect: bool,
    open_guide: bool,
    degauss_at: Option<f32>,
}

fn parse_args() -> CliArgs {
    let args: Vec<String> = std::env::args().collect();
    let mut profile: Option<String> = None;
    let headless = args.iter().any(|a| a == "--headless");
    let mut remote_port: Option<u16> = None;
    let mut channel: Option<u16> = None;
    let mut screenshot: Option<PathBuf> = None;
    let mut render_script: Option<PathBuf> = None;
    let mut render_output: Option<PathBuf> = None;
    let mut live_script: Option<PathBuf> = None;
    let mut osc_port: Option<u16> = None;
    let mut terminal_cmd: Option<String> = None;
    let mut vcam_dev: Option<String> = None;
    let mut stream_url: Option<String> = None;
    let mut stream_stage = victr_core::gpu::CaptureStage::FullCrt;
    let mut stream_fps: Option<u32> = None;
    let mut preset: Option<usize> = None;
    let mut zoom: Option<f32> = None;
    let mut pattern: Option<usize> = None;
    let mut mpv_src: Option<String> = None;
    let mut start: f64 = 0.0;
    let fullscreen = args.iter().any(|a| a == "--fullscreen");
    let floating = args.iter().any(|a| a == "--floating");
    let sidebar_open = args.iter().any(|a| a == "--sidebar");
    let pixel_perfect = args.iter().any(|a| a == "--pixel-perfect");
    let open_guide = args.iter().any(|a| a == "--guide");
    let degauss_at: Option<f32> = args
        .windows(2)
        .find(|w| w[0] == "--degauss")
        .and_then(|w| w[1].parse().ok());
    let mut i = 1;
    while i < args.len() {
        if args[i] == "--profile" && i + 1 < args.len() {
            profile = Some(args[i + 1].clone());
            i += 1;
        } else if args[i] == "--remote-port" && i + 1 < args.len() {
            remote_port = args[i + 1].parse().ok();
            i += 1;
        } else if args[i] == "--channel" && i + 1 < args.len() {
            channel = args[i + 1].parse().ok();
            i += 1;
        } else if args[i] == "--stream-fps" && i + 1 < args.len() {
            stream_fps = args[i + 1].parse().ok();
            i += 1;
        } else if args[i] == "--headless" {
            // handled above
        } else if args[i] == "--screenshot" && i + 1 < args.len() {
            screenshot = Some(PathBuf::from(&args[i + 1]));
            i += 1;
        } else if args[i] == "--render" && i + 1 < args.len() {
            render_script = Some(PathBuf::from(&args[i + 1]));
            i += 1;
        } else if (args[i] == "-o" || args[i] == "--output") && i + 1 < args.len() {
            render_output = Some(PathBuf::from(&args[i + 1]));
            i += 1;
        } else if args[i] == "--script" && i + 1 < args.len() {
            live_script = Some(PathBuf::from(&args[i + 1]));
            i += 1;
        } else if args[i] == "--osc" {
            if i + 1 < args.len() {
                if let Ok(p) = args[i + 1].parse::<u16>() {
                    osc_port = Some(p);
                    i += 1;
                } else {
                    osc_port = Some(9000);
                }
            } else {
                osc_port = Some(9000);
            }
        } else if args[i] == "--terminal" || args[i] == "--term" {
            if i + 1 < args.len() && !args[i + 1].starts_with("--") {
                terminal_cmd = Some(args[i + 1].clone());
                i += 1;
            } else {
                terminal_cmd = Some(String::new());
            }
        } else if args[i] == "--vcam" && i + 1 < args.len() {
            vcam_dev = Some(args[i + 1].clone());
            i += 1;
        } else if args[i] == "--stream" && i + 1 < args.len() {
            stream_url = Some(args[i + 1].clone());
            i += 1;
        } else if args[i] == "--stream-signal" {
            stream_stage = victr_core::gpu::CaptureStage::AnalogSignal;
        } else if args[i] == "--stream-clean" {
            stream_stage = victr_core::gpu::CaptureStage::CleanBroadcast;
        } else if args[i] == "--preset" && i + 1 < args.len() {
            preset = args[i + 1].parse().ok();
            i += 1;
        } else if args[i] == "--fullscreen"
            || args[i] == "--floating"
            || args[i] == "--sidebar"
            || args[i] == "--pixel-perfect"
            || args[i] == "--guide"
        {
            // handled above
        } else if args[i] == "--degauss" && i + 1 < args.len() {
            i += 1;
        } else if args[i] == "--start" && i + 1 < args.len() {
            start = args[i + 1].parse().unwrap_or(0.0);
            i += 1;
        } else if args[i] == "--mpv" && i + 1 < args.len() {
            mpv_src = Some(args[i + 1].clone());
            i += 1;
        } else if args[i] == "--pattern" && i + 1 < args.len() {
            pattern = args[i + 1].parse().ok();
            i += 1;
        } else if args[i] == "--zoom" && i + 1 < args.len() {
            zoom = args[i + 1].parse().ok();
            i += 1;
        } else if !args[i].starts_with("--") && mpv_src.is_none() {
            // a file handed over by the apps menu or a file manager ("Open with")
            mpv_src = Some(args[i].clone());
        } else if let Some(p) = args[i].strip_prefix("--screenshot=") {
            screenshot = Some(PathBuf::from(p));
        }
        i += 1;
    }
    CliArgs {
        profile,
        headless,
        remote_port,
        channel,
        screenshot,
        render_script,
        render_output,
        live_script,
        osc_port,
        terminal_cmd,
        vcam_dev,
        stream_url,
        stream_stage,
        stream_fps,
        preset,
        zoom,
        pattern,
        mpv_src: mpv_src.map(|s| (s, start)),
        fullscreen,
        floating,
        sidebar_open,
        pixel_perfect,
        open_guide,
        degauss_at,
    }
}

struct Runtime {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
    gpu: Gpu,
    egui_ctx: egui::Context,
    egui_state: egui_winit::State,
    egui_renderer: egui_wgpu::Renderer,
    app: CrtApp,
    needs_reconfigure: bool,
    pre_float_size: Option<LogicalSize<f64>>,
    startup_floating_pending: bool,
    last_frame_at: std::time::Instant,
    streaming_active: bool,
}

struct Host {
    cli: Option<CliArgs>,
    rt: Option<Runtime>,
}

impl Runtime {
    fn init(event_loop: &ActiveEventLoop, cli: CliArgs) -> Result<Self, String> {
        let base_title = if cli.floating {
            "ViCTR — Floating TV"
        } else {
            "ViCTR — Virtual CRT Television Receiver"
        };
        let win_title = match settings::active_profile() {
            Some(p) => format!("{base_title} [{p}]"),
            None => base_title.to_string(),
        };
        let mut attrs = Window::default_attributes()
            .with_title(win_title)
            .with_transparent(true)
            .with_inner_size(if cli.floating {
                LogicalSize::new(623.0, 500.0)
            } else {
                LogicalSize::new(1440.0, 900.0)
            })
            .with_min_inner_size(if cli.floating {
                LogicalSize::new(320.0, 260.0)
            } else {
                LogicalSize::new(900.0, 600.0)
            });
        if cli.floating {
            attrs = attrs.with_decorations(false);
        }
        if let Ok(icon) = Icon::from_rgba(about::icon_rgba(64), 64, 64) {
            attrs = attrs.with_window_icon(Some(icon));
        }
        if cli.screenshot.is_some() {
            attrs = attrs.with_active(false);
            #[cfg(target_os = "windows")]
            {
                attrs = attrs.with_window_level(winit::window::WindowLevel::AlwaysOnBottom);
            }
        }
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        {
            use winit::platform::wayland::WindowAttributesExtWayland;
            use winit::platform::x11::WindowAttributesExtX11;
            attrs = WindowAttributesExtWayland::with_name(attrs, "victr", "victr");
            attrs = WindowAttributesExtX11::with_name(attrs, "victr", "victr");
        }

        let window = Arc::new(
            event_loop
                .create_window(attrs)
                .map_err(|e| format!("failed to create window: {e}"))?,
        );

        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_with_display_handle(
            Box::new(event_loop.owned_display_handle()),
        ));
        let surface = instance
            .create_surface(window.clone())
            .map_err(|e| format!("failed to create wgpu surface: {e}"))?;

        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: Some(&surface),
            force_fallback_adapter: false,
            ..Default::default()
        }))
        .or_else(|_| {
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                compatible_surface: Some(&surface),
                force_fallback_adapter: true,
                ..Default::default()
            }))
        })
        .map_err(|e| format!("no compatible GPU adapter found: {e}"))?;

        let limits = wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits());
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("victr_device"),
            required_features: wgpu::Features::empty(),
            required_limits: limits,
            memory_hints: wgpu::MemoryHints::Performance,
            trace: wgpu::Trace::Off,
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
        }))
        .map_err(|e| format!("failed to create GPU device: {e}"))?;

        let egui_ctx = egui::Context::default();
        let shot = cli.screenshot.is_some();
        let mut app = CrtApp::new(
            &egui_ctx,
            cli.screenshot,
            cli.preset,
            cli.zoom,
            cli.pattern,
            cli.mpv_src,
            false,
            cli.remote_port,
        );
        if let Some(ch) = cli.channel {
            app.set_startup_channel(ch);
        }
        if cli.sidebar_open {
            app.set_sidebar_locked(true);
        }
        if cli.pixel_perfect {
            app.request_pixel_perfect();
        }
        if cli.open_guide {
            app.request_open_guide();
        }
        if let Some(t) = cli.degauss_at {
            app.set_degauss_time(t);
        }
        if let Some(port) = cli.osc_port {
            app.start_osc_server(port);
        } else if cli.terminal_cmd.is_some() {
            // Auto-enable OSC on UDP :9000 so terminal programs can drive CRT effects live!
            app.start_osc_server(9000);
        }
        if let Some(ref term_cmd) = cli.terminal_cmd {
            let apply_vt_preset = cli.preset.is_none();
            app.start_terminal(
                if term_cmd.is_empty() { None } else { Some(term_cmd.as_str()) },
                apply_vt_preset,
            );
        }
        if let Some(ref script_p) = cli.live_script {
            app.load_director_script(script_p);
        }
        app.set_video_out_stage(cli.stream_stage);
        app.set_video_out_fps(cli.stream_fps);
        if let Some(ref dev) = cli.vcam_dev {
            app.start_video_out(crate::recorder::VideoOutKind::VirtualCam(dev.clone()));
        } else if let Some(ref url) = cli.stream_url {
            app.start_video_out(crate::recorder::VideoOutKind::NetworkStream(url.clone()));
        }
        if cli.floating && !shot {
            app.set_floating_tv(true);
        } else if cli.fullscreen || (!shot && app.wants_start_fullscreen()) {
            app.start_fullscreen(!shot);
        }

        let size = window.inner_size();
        let monitor_hz = window
            .current_monitor()
            .and_then(|m| m.refresh_rate_millihertz())
            .map(|mh| mh as f32 / 1000.0);
        app.set_monitor_hz(monitor_hz);
        let gpu = Gpu::new(
            &device,
            &queue,
            &adapter,
            &surface,
            size.width.max(1),
            size.height.max(1),
            app.want_hdr(),
            app.prefer_pq(),
        );
        app.set_hdr_status(gpu.hdr_status());

        let max_tex_side = device.limits().max_texture_dimension_2d as usize;
        let egui_state = egui_winit::State::new(
            egui_ctx.clone(),
            egui::ViewportId::ROOT,
            &window,
            Some(window.scale_factor() as f32),
            Some(winit::window::Theme::Dark),
            Some(max_tex_side),
        );
        let egui_renderer = egui_wgpu::Renderer::new(
            &device,
            wgpu::TextureFormat::Rgba8Unorm,
            egui_wgpu::RendererOptions::default(),
        );

        Ok(Runtime {
            window,
            surface,
            adapter,
            device,
            queue,
            gpu,
            egui_ctx,
            egui_state,
            egui_renderer,
            app,
            needs_reconfigure: false,
            pre_float_size: None,
            startup_floating_pending: cli.floating && !shot,
            last_frame_at: std::time::Instant::now(),
            streaming_active: cli.vcam_dev.is_some() || cli.stream_url.is_some(),
        })
    }

    fn reconfigure(&mut self, width: u32, height: u32, want_hdr: bool, prefer_pq: bool) {
        if width == 0 || height == 0 {
            return;
        }
        self.gpu.reconfigure(
            &self.device,
            &self.adapter,
            &self.surface,
            width,
            height,
            want_hdr,
            prefer_pq,
        );
        self.app.set_hdr_status(self.gpu.hdr_status());
        self.needs_reconfigure = false;
    }

    fn render(&mut self, event_loop: &ActiveEventLoop) {
        let size = self.window.inner_size();
        if size.width == 0 || size.height == 0 {
            return;
        }

        // Reconfigure swapchain before acquiring if size or HDR mode changed.
        let (cur_w, cur_h) = self.gpu.surface_size();
        let want_hdr = self.app.want_hdr();
        let prefer_pq = self.app.prefer_pq();
        if self.needs_reconfigure
            || cur_w != size.width
            || cur_h != size.height
            || want_hdr != self.gpu.want_hdr()
            || prefer_pq != self.gpu.prefer_pq()
        {
            self.reconfigure(size.width, size.height, want_hdr, prefer_pq);
        }

        // Acquire the swapchain image FIRST (paces strictly to VSync) before stepping
        // the CRT rolling-scan clock, so real_dt is exact VSync-to-VSync and no slice is ever dropped.
        let surface_tex = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(tex) => tex,
            wgpu::CurrentSurfaceTexture::Suboptimal(tex) => {
                self.needs_reconfigure = true;
                tex
            }
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.needs_reconfigure = true;
                self.window.request_redraw();
                return;
            }
            wgpu::CurrentSurfaceTexture::Timeout
            | wgpu::CurrentSurfaceTexture::Occluded
            | wgpu::CurrentSurfaceTexture::Validation => {
                if self.streaming_active {
                    self.render_offscreen_for_stream(event_loop);
                } else {
                    self.window.request_redraw();
                }
                return;
            }
        };

        self.app
            .sync_window_fullscreen(self.window.fullscreen().is_some());

        let raw_input = self.egui_state.take_egui_input(&self.window);
        let mut frame_out = None;
        let mut full_output = self.egui_ctx.run_ui(raw_input, |ui| {
            frame_out = Some(self.app.run_ui(ui));
        });
        let Some(out) = frame_out else {
            full_output.textures_delta.clear();
            drop(surface_tex);
            return;
        };

        self.egui_state
            .handle_platform_output(&self.window, full_output.platform_output);

        if let Some(fs) = out.fullscreen_cmd {
            self.window.set_fullscreen(if fs {
                Some(Fullscreen::Borderless(None))
            } else {
                None
            });
        }
        if let Some(fl) = out.floating_cmd {
            let wait_for_map = std::mem::take(&mut self.startup_floating_pending);
            self.window.set_title(if fl {
                "ViCTR — Floating TV"
            } else {
                "ViCTR — Virtual CRT Television Receiver"
            });
            self.window.set_decorations(!fl);
            self.window.set_min_inner_size(Some(if fl {
                LogicalSize::new(320.0, 260.0)
            } else {
                LogicalSize::new(900.0, 600.0)
            }));
            if fl {
                let cur_logical = self
                    .window
                    .inner_size()
                    .to_logical::<f64>(self.window.scale_factor());
                let target = if wait_for_map {
                    (623, 500)
                } else {
                    self.pre_float_size = Some(cur_logical);
                    hyprland::floating_size_for(cur_logical.height.round().max(1.0) as u32)
                };
                if !hyprland::is_hyprland() && !wait_for_map {
                    let _ = self
                        .window
                        .request_inner_size(LogicalSize::new(target.0 as f64, target.1 as f64));
                }
                hyprland::set_floating(
                    true,
                    out.always_on_top_cmd.unwrap_or(false),
                    target,
                    wait_for_map,
                );
            } else {
                hyprland::set_floating(false, false, (0, 0), false);
                if !hyprland::is_hyprland() {
                    if let Some(prev) = self.pre_float_size.take() {
                        let _ = self.window.request_inner_size(prev);
                    }
                } else {
                    self.pre_float_size = None;
                }
            }
            self.gpu.set_transparent(fl);
            self.needs_reconfigure = true;
        }
        if let Some(top) = out.always_on_top_cmd {
            self.window.set_window_level(if top {
                winit::window::WindowLevel::AlwaysOnTop
            } else {
                winit::window::WindowLevel::Normal
            });
            if out.floating_cmd.is_none() {
                hyprland::set_pinned(top);
            }
        }
        if out.drag_window_cmd {
            let _ = self.window.drag_window();
        }
        if out.focus_cmd {
            self.window.focus_window();
        }
        if out.close_cmd {
            full_output.textures_delta.clear();
            drop(surface_tex);
            event_loop.exit();
            return;
        }
        if out.want_hdr != self.gpu.want_hdr()
            || out.prefer_pq != self.gpu.prefer_pq()
            || out.want_transparent != self.gpu.want_transparent()
        {
            self.gpu.set_transparent(out.want_transparent);
            self.needs_reconfigure = true;
        }

        let ppp = full_output.pixels_per_point;
        let paint_jobs = self.egui_ctx.tessellate(full_output.shapes, ppp);
        for (id, deltas) in full_output.textures_delta.set.drain() {
            for delta in &deltas {
                self.egui_renderer
                    .update_texture(&self.device, &self.queue, id, delta);
            }
        }

        let screen_desc = egui_wgpu::ScreenDescriptor {
            size_in_pixels: [size.width, size.height],
            pixels_per_point: ppp,
        };

        // Compute CRT viewport rect in physical pixels (top-left origin).
        let crt_rect_px = [
            (out.crt_rect.left() * ppp).round().max(0.0),
            (out.crt_rect.top() * ppp).round().max(0.0),
            (out.crt_rect.width() * ppp).round().max(4.0),
            (out.crt_rect.height() * ppp).round().max(4.0),
        ];

        let surface_view = surface_tex
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("victr_frame_encoder"),
            });

        // 1. Run full linear HDR CRT physics pipeline
        self.gpu.render_crt(
            &self.device,
            &self.queue,
            &mut encoder,
            &out.fi,
            crt_rect_px,
        );
        let (aq, ipx, wpx) = self.gpu.telemetry();
        self.app.sync_gpu_telemetry(aq, ipx, wpx);

        // 2. Render egui UI overlay into offscreen transparent Rgba8Unorm texture
        let extra_cmds = self.egui_renderer.update_buffers(
            &self.device,
            &self.queue,
            &mut encoder,
            &paint_jobs,
            &screen_desc,
        );
        {
            let mut rp = encoder
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("egui_ui_pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: self.gpu.ui_view(),
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                })
                .forget_lifetime();
            self.egui_renderer
                .render(&mut rp, &paint_jobs, &screen_desc);
        }

        // 3. Present linear HDR CRT + UI overlay onto the native HDR/SDR swapchain
        self.gpu.present(&self.device, &mut encoder, &surface_view);

        self.queue.submit(
            extra_cmds
                .into_iter()
                .chain(std::iter::once(encoder.finish())),
        );
        // Notify winit right before present so Wayland attaches a vblank wl_surface::frame callback
        self.window.pre_present_notify();
        self.queue.present(surface_tex);

        for id in full_output.textures_delta.free.drain() {
            self.egui_renderer.free_texture(&id);
        }

        // 3b. Clean live video recording / Real CRT / OBS stream capture (UI-free, double-buffered non-blocking)
        self.last_frame_at = std::time::Instant::now();
        self.streaming_active = out.recording_active;
        if out.record_frame {
            if let Some((w, h, rgba)) = self.gpu.capture_crt_rgba8_async(
                &self.device,
                &self.queue,
                1080,
                out.capture_stage,
            ) {
                self.app.push_recorded_frame(w, h, rgba);
            }
        } else if !out.recording_active {
            self.gpu.reset_async_capture();
        }

        // 4. Headless / CLI screenshot capture (clean SDR PNG readback)
        if let Some(path) = out.take_screenshot {
            match self.gpu.capture_sdr_rgba8(&self.device, &self.queue) {
                Ok((w, h, rgba)) => {
                    if let Some(parent) = path.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    match image::save_buffer(&path, &rgba, w, h, image::ColorType::Rgba8) {
                        Ok(()) => eprintln!(
                            "saved screenshot to {} ({:.0} fps)",
                            path.display(),
                            self.app.fps()
                        ),
                        Err(e) => eprintln!("could not save screenshot: {e}"),
                    }
                }
                Err(e) => eprintln!("screenshot readback failed: {e}"),
            }
            event_loop.exit();
            return;
        }

        // Schedule exactly one next frame paced to the compositor's vblank
        self.window.request_redraw();
    }

    /// Keeps CRT simulation + live video/audio streaming running smoothly at ~60 Hz even when
    /// Wayland/Hyprland suspends `wl_surface::frame` callbacks (e.g. another app is fullscreen
    /// over ViCTR or ViCTR is parked on a background workspace streaming to a real CRT).
    fn render_offscreen_for_stream(&mut self, event_loop: &ActiveEventLoop) {
        self.last_frame_at = std::time::Instant::now();
        let raw_input = self.egui_state.take_egui_input(&self.window);
        let mut frame_out = None;
        let mut full_output = self.egui_ctx.run_ui(raw_input, |ui| {
            frame_out = Some(self.app.run_ui(ui));
        });
        for (id, deltas) in full_output.textures_delta.set.drain() {
            for delta in &deltas {
                self.egui_renderer
                    .update_texture(&self.device, &self.queue, id, delta);
            }
        }
        for id in full_output.textures_delta.free.drain() {
            self.egui_renderer.free_texture(&id);
        }
        let Some(out) = frame_out else { return };
        self.streaming_active = out.recording_active;
        if out.close_cmd {
            event_loop.exit();
            return;
        }
        let ppp = full_output.pixels_per_point;
        let crt_rect_px = [
            (out.crt_rect.left() * ppp).round().max(0.0),
            (out.crt_rect.top() * ppp).round().max(0.0),
            (out.crt_rect.width() * ppp).round().max(4.0),
            (out.crt_rect.height() * ppp).round().max(4.0),
        ];
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("victr_offscreen_stream_encoder"),
            });
        self.gpu.render_crt(
            &self.device,
            &self.queue,
            &mut encoder,
            &out.fi,
            crt_rect_px,
        );
        let (aq, ipx, wpx) = self.gpu.telemetry();
        self.app.sync_gpu_telemetry(aq, ipx, wpx);
        self.queue.submit(std::iter::once(encoder.finish()));

        if out.record_frame {
            if let Some((w, h, rgba)) = self.gpu.capture_crt_rgba8_async(
                &self.device,
                &self.queue,
                1080,
                out.capture_stage,
            ) {
                self.app.push_recorded_frame(w, h, rgba);
            }
        } else if !out.recording_active {
            self.gpu.reset_async_capture();
        }
    }
}

impl ApplicationHandler for Host {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.rt.is_some() {
            return;
        }
        let Some(cli) = self.cli.take() else { return };
        match Runtime::init(event_loop, cli) {
            Ok(rt) => {
                rt.window.request_redraw();
                self.rt = Some(rt);
            }
            Err(e) => {
                eprintln!("ViCTR failed to start: {e}");
                event_loop.exit();
            }
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        let Some(rt) = &mut self.rt else { return };
        if rt.window.id() != window_id {
            return;
        }
        let resp = rt.egui_state.on_window_event(&rt.window, &event);
        if resp.repaint {
            rt.window.request_redraw();
        }

        match event {
            WindowEvent::CloseRequested => {
                // Drop Runtime (and CrtApp) explicitly so Jellyfin watch progress flushes before exit.
                self.rt = None;
                event_loop.exit();
            }
            WindowEvent::Resized(new_size) => {
                if new_size.width > 0 && new_size.height > 0 {
                    rt.reconfigure(
                        new_size.width,
                        new_size.height,
                        rt.app.want_hdr(),
                        rt.app.prefer_pq(),
                    );
                    rt.window.request_redraw();
                }
            }
            WindowEvent::Moved(_) => {
                rt.gpu.refresh_hdr_info(&rt.surface, &rt.adapter);
                rt.app.set_hdr_status(rt.gpu.hdr_status());
                let hz = rt
                    .window
                    .current_monitor()
                    .and_then(|m| m.refresh_rate_millihertz())
                    .map(|mh| mh as f32 / 1000.0);
                rt.app.set_monitor_hz(hz);
            }
            WindowEvent::ScaleFactorChanged { .. } => {
                let sz = rt.window.inner_size();
                if sz.width > 0 && sz.height > 0 {
                    rt.reconfigure(sz.width, sz.height, rt.app.want_hdr(), rt.app.prefer_pq());
                }
                let hz = rt
                    .window
                    .current_monitor()
                    .and_then(|m| m.refresh_rate_millihertz())
                    .map(|mh| mh as f32 / 1000.0);
                rt.app.set_monitor_hz(hz);
            }
            WindowEvent::RedrawRequested => {
                rt.render(event_loop);
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let Some(rt) = &mut self.rt else { return };
        if rt.streaming_active {
            if rt.last_frame_at.elapsed() >= std::time::Duration::from_millis(20) {
                rt.render_offscreen_for_stream(event_loop);
            }
            event_loop.set_control_flow(ControlFlow::WaitUntil(
                rt.last_frame_at + std::time::Duration::from_millis(16),
            ));
        } else {
            event_loop.set_control_flow(ControlFlow::Wait);
        }
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        self.rt = None;
    }
}

fn main() {
    // Enrich PATH with standard user tool & version-manager dirs (mise, pyenv, asdf, bun, deno,
    // ~/.local/bin, Homebrew) before spawning any threads so GUI-launched ViCTR, libmpv's
    // ytdl_hook, and yt-dlp's JS runtimes all find user-installed tools cleanly.
    sys_check::ensure_user_tool_paths();

    if std::env::args().any(|a| a == "--install-desktop") {
        match about::install_menu_entry() {
            Ok(msg) => {
                println!("{msg}");
                return;
            }
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
    }

    let cli = parse_args();
    if let Some(ref prof) = cli.profile {
        // SAFETY: Called once at startup in `main()` before any threads are spawned.
        unsafe {
            std::env::set_var("VICTR_PROFILE", prof);
        }
    }

    // Headless deterministic offline video render (`victr --render show.json -o out.mp4`)
    if let Some(script_path) = &cli.render_script {
        let out_path = cli.render_output.clone().unwrap_or_else(|| {
            let stem = script_path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("victr_render");
            script_path
                .parent()
                .unwrap_or_else(|| std::path::Path::new("."))
                .join(format!("{stem}.mp4"))
        });
        match recorder::render_show_offline(script_path, &out_path) {
            Ok(()) => return,
            Err(e) => {
                eprintln!("[victr render] Error: {e}");
                std::process::exit(1);
            }
        }
    }

    // Headless live TV broadcaster (`victr --profile kids --headless --stream udp://<pi>:1234?pkt_size=1316 --stream-signal`)
    if cli.headless {
        if let Err(e) = run_headless(cli) {
            eprintln!("[victr headless] Error: {e}");
            std::process::exit(1);
        }
        return;
    }

    // Launched from the mpv shortcut while the TV is already open: hand it over.
    if cli.screenshot.is_none() && cli.terminal_cmd.is_none() && settings::active_profile().is_none() {
        if let Some((src, start)) = &cli.mpv_src {
            if link::forward_to_running(src, *start) {
                return;
            }
        }
    }

    let event_loop = EventLoop::new().expect("failed to create event loop");
    event_loop.set_control_flow(ControlFlow::Wait);
    let mut host = Host {
        cli: Some(cli),
        rt: None,
    };
    if let Err(e) = event_loop.run_app(&mut host) {
        eprintln!("event loop error: {e}");
    }
}

static HEADLESS_STOP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(unix)]
fn install_headless_signal_handlers() {
    use std::ffi::c_int;
    const SIGINT: c_int = 2;
    const SIGTERM: c_int = 15;
    extern "C" fn on_sig(_sig: c_int) {
        HEADLESS_STOP.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    unsafe extern "C" {
        fn signal(sig: c_int, handler: extern "C" fn(c_int)) -> usize;
    }
    unsafe {
        signal(SIGINT, on_sig);
        signal(SIGTERM, on_sig);
    }
}

#[cfg(not(unix))]
fn install_headless_signal_handlers() {}

/// Runs ViCTR completely headless (no X11/Wayland window, silent on host speakers) to broadcast
/// a profile's TV channels, Guide, and live audio over UDP/RTMP/V4L2 with Phone Remote control.
fn run_headless(cli: CliArgs) -> Result<(), String> {
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    HEADLESS_STOP.store(false, Ordering::SeqCst);
    install_headless_signal_handlers();

    let (cap_w, cap_h) = cli.stream_stage.capture_dims(640, 480, 1080);
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
        apply_limit_buckets: false,
    }))
    .or_else(|_| {
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: None,
            force_fallback_adapter: true,
            apply_limit_buckets: false,
        }))
    })
    .map_err(|e| format!("no headless GPU adapter available: {e}"))?;

    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("victr_headless_device"),
        required_features: wgpu::Features::empty(),
        required_limits: wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits()),
        memory_hints: wgpu::MemoryHints::Performance,
        trace: wgpu::Trace::Off,
        experimental_features: wgpu::ExperimentalFeatures::disabled(),
    }))
    .map_err(|e| format!("failed to create headless GPU device: {e}"))?;

    let mut gpu = Gpu::new_headless(&device, &queue, &adapter, cap_w, cap_h);
    let egui_ctx = egui::Context::default();
    let mut app = CrtApp::new(
        &egui_ctx,
        None,
        cli.preset,
        cli.zoom,
        cli.pattern,
        cli.mpv_src,
        true,
        cli.remote_port,
    );
    app.set_hdr_status(gpu.hdr_status());
    let target_fps = cli.stream_fps.unwrap_or(60).clamp(15, 60);
    app.set_monitor_hz(Some(target_fps as f32));
    if let Some(ch) = cli.channel {
        app.set_startup_channel(ch);
    }
    if cli.open_guide {
        app.request_open_guide();
    }
    if let Some(port) = cli.osc_port {
        app.start_osc_server(port);
    }
    if let Some(ref script_p) = cli.live_script {
        app.load_director_script(script_p);
    }
    app.set_video_out_stage(cli.stream_stage);
    app.set_video_out_fps(Some(target_fps));
    if let Some(ref dev) = cli.vcam_dev {
        app.start_video_out(crate::recorder::VideoOutKind::VirtualCam(dev.clone()));
    } else if let Some(ref url) = cli.stream_url {
        app.start_video_out(crate::recorder::VideoOutKind::NetworkStream(url.clone()));
    }

    let prof_lbl = settings::active_profile().unwrap_or_else(|| "default".into());
    let cfg_dir = settings::config_dir()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "(unknown)".into());
    eprintln!("[victr headless] Profile: {prof_lbl} ({cfg_dir})");
    if !app.video_out_status_text().is_empty() {
        eprintln!("[victr headless] {}", app.video_out_status_text());
    }
    if let Some(url) = app.phone_remote_url() {
        eprintln!("[victr headless] Phone Remote -> {url}");
    }
    eprintln!("[victr headless] Running at {target_fps} fps (Ctrl+C to stop)...");

    let frame_dur = Duration::from_secs_f64(1.0 / target_fps as f64);
    let mut next_tick = Instant::now();
    let crt_rect_px = [0.0, 0.0, cap_w as f32, cap_h as f32];
    let screen_rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::new(cap_w as f32, cap_h as f32));

    while !HEADLESS_STOP.load(Ordering::Relaxed) {
        let now = Instant::now();
        if next_tick > now {
            std::thread::sleep(next_tick - now);
        } else if now.duration_since(next_tick) > Duration::from_millis(120) {
            next_tick = now;
        }
        next_tick += frame_dur;

        let raw_input = egui::RawInput {
            screen_rect: Some(screen_rect),
            ..Default::default()
        };
        let mut frame_out = None;
        let _ = egui_ctx.run_ui(raw_input, |ui| {
            frame_out = Some(app.run_ui(ui));
        });
        let Some(out) = frame_out else { continue };
        if out.close_cmd {
            break;
        }

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("victr_headless_encoder"),
        });
        gpu.render_crt_for_stage(
            &device,
            &queue,
            &mut encoder,
            &out.fi,
            crt_rect_px,
            out.capture_stage,
        );
        let (aq, ipx, wpx) = gpu.telemetry();
        app.sync_gpu_telemetry(aq, ipx, wpx);
        queue.submit(std::iter::once(encoder.finish()));

        if out.record_frame {
            if let Ok((w, h, rgba)) = gpu.capture_crt_rgba8_for_stage(
                &device,
                &queue,
                1080,
                out.capture_stage,
            ) {
                app.push_recorded_frame(w, h, rgba);
            }
        } else if !out.recording_active {
            gpu.reset_async_capture();
        }
    }

    eprintln!("[victr headless] Shutting down cleanly...");
    drop(app);
    Ok(())
}
