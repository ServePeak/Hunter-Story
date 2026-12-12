//! hs-app: single winit+wgpu shell for macOS/Windows/Linux/iOS/Android.
//!
//! All game logic lives in hs-core; all drawing in hs-render. This file only:
//! loads assets+save, maps input, fixed-steps Sim at 30 Hz, blits the framebuffer.
#![allow(clippy::neg_cmp_op_on_partial_ord)] // deliberate NaN guards (cont357 parity)
#![allow(clippy::collapsible_if)] // nested badge gates are not collapsible (cont913)

use hs_assets::AssetPack;
use hs_core::{Phase, Save, Sim};
use hs_render::{hit_test, Framebuffer, Panel, Renderer, UiAction, Zone, H, W};
use std::sync::Arc;
use std::time::Instant;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{Window, WindowId};

const STEP: f64 = 1.0 / 30.0;

fn save_path() -> std::path::PathBuf {
    // cont789 NEW-37a: resolve once (env read at first call - same semantics);
    // was create_dir_all + 2 exists() stats per edge-triggered save.
    static CACHED: std::sync::LazyLock<std::path::PathBuf> =
        std::sync::LazyLock::new(resolve_save_path);
    CACHED.clone()
}
fn resolve_save_path() -> std::path::PathBuf {
    // HS_SAVE_DIR override (tests/automation)
    if let Ok(d) = std::env::var("HS_SAVE_DIR") {
        return std::path::PathBuf::from(d).join("hunterstory_save.json");
    }
    // macOS .app: ~/Library/Application Support/HunterStory/hunterstory_save.json
    #[cfg(target_os = "macos")]
    {
        if let Ok(home) = std::env::var("HOME") {
            let dir =
                std::path::PathBuf::from(home).join("Library/Application Support/HunterStory");
            let _ = std::fs::create_dir_all(&dir);
            // App Support is canonical; fall back to a cwd-relative save only
            // when no App Support save exists yet (dev runs in the repo).
            let app_save = dir.join("hunterstory_save.json");
            if app_save.exists() {
                return app_save;
            }
            let local = std::path::PathBuf::from("hunterstory_save.json");
            if local.exists() {
                return local;
            }
            return app_save;
        }
    }
    std::path::PathBuf::from("hunterstory_save.json")
}

fn load_save() -> Save {
    match std::fs::read_to_string(save_path()) {
        Ok(s) => serde_json::from_str(&s).unwrap_or_default(),
        Err(_) => Save::default(),
    }
}
fn store_save(sim: &Sim) {
    if let Ok(s) = serde_json::to_string(&sim.save) {
        let path = save_path();
        // Atomic replace: a crash mid-write must not corrupt the previous save
        // (SWF Flush writes .sol atomically-ish; direct truncation could lose progress).
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, &s).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
}
/// HS_PROFILE=1 timing accumulators (cont686 H1 harness): rolling 1s log of
/// tick/render/upload/save ms + counts. Zero-cost when disabled (one branch).
#[derive(Default)]
struct Prof {
    on: bool,
    tick_ms: f64,
    render_ms: f64,
    upload_ms: f64,
    save_ms: f64,
    ticks: u64,
    renders: u64,
    uploads: u64,
    saves: u64,
    skipped: u64,
    window_start: Option<Instant>,
    // cont688: HS_PROFILE=<path> appends one JSON line/sec for tooling;
    // HS_PROFILE_OVERLAY=1 draws the last window as on-screen text.
    log_path: Option<String>,
    overlay: bool,
    last_line: String,
}
impl Prof {
    fn new() -> Self {
        let v = std::env::var("HS_PROFILE").ok();
        let on = v.is_some();
        // valueless/1/true -> stderr only; any other value is a file path
        let log_path = v.filter(|x| !x.is_empty() && x != "1" && x != "true");
        let overlay = std::env::var_os("HS_PROFILE_OVERLAY").is_some();
        Self {
            on,
            log_path,
            overlay,
            ..Default::default()
        }
    }
    fn maybe_log(&mut self) {
        if !self.on {
            return;
        }
        let now = Instant::now();
        let start = match self.window_start {
            Some(s) => s,
            None => {
                self.window_start = Some(now);
                return;
            }
        };
        if (now - start).as_secs_f64() < 1.0 {
            return;
        }
        let line = format!("[HS_PROFILE] tick {:.2}ms x{} | render {:.2}ms x{} | upload {:.2}ms x{} | save {:.2}ms x{} | skipped {}",
            self.tick_ms / (self.ticks.max(1) as f64), self.ticks,
            self.render_ms / (self.renders.max(1) as f64), self.renders,
            self.upload_ms / (self.uploads.max(1) as f64), self.uploads,
            self.save_ms / (self.saves.max(1) as f64), self.saves,
            self.skipped);
        eprintln!("{line}");
        self.last_line = line;
        if let Some(path) = self.log_path.clone() {
            let j = format!("{{\"tick_us\":{:.1},\"ticks\":{},\"render_us\":{:.1},\"renders\":{},\"upload_us\":{:.1},\"uploads\":{},\"save_us\":{:.1},\"saves\":{},\"skipped\":{}}}",
                self.tick_ms * 1000.0 / (self.ticks.max(1) as f64), self.ticks,
                self.render_ms * 1000.0 / (self.renders.max(1) as f64), self.renders,
                self.upload_ms * 1000.0 / (self.uploads.max(1) as f64), self.uploads,
                self.save_ms * 1000.0 / (self.saves.max(1) as f64), self.saves,
                self.skipped);
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
            {
                let _ = writeln!(f, "{j}");
            }
        }
        let keep = (self.log_path.clone(), self.overlay, self.last_line.clone());
        *self = Self {
            on: true,
            log_path: keep.0,
            overlay: keep.1,
            last_line: keep.2,
            window_start: Some(now),
            ..Default::default()
        };
    }
}

struct App {
    sim: Sim,
    renderer: Renderer,
    pack: AssetPack,
    fb: Framebuffer,
    panel: Panel,
    page: i32,
    zones: Vec<Zone>,
    mouse: (f64, f64),
    win_size: (f64, f64),
    // cont789 NEW-30a: cached letterbox (scale, ox, oy) - recomputed on resize only.
    lb_scale: f64,
    lb_ox: f64,
    lb_oy: f64,
    last: Instant,
    acc: f64,
    // cont686 H1: render only when the scene can have changed (tick in an
    // animated phase, input, panel/phase change); WaitUntil sleeps otherwise.
    scene_dirty: bool,
    prev_phase: Phase,
    rendered_panel: Panel,
    full_upload: bool,
    prof: Prof,
    window: Option<Arc<Window>>,
    surface: Option<wgpu::Surface<'static>>,
    device: Option<wgpu::Device>,
    queue: Option<wgpu::Queue>,
    config: Option<wgpu::SurfaceConfiguration>,
    tex: Option<wgpu::Texture>,
    tex_view: Option<wgpu::TextureView>,
    pipeline: Option<wgpu::RenderPipeline>,
    bind_group: Option<wgpu::BindGroup>,
    uni_buf: Option<wgpu::Buffer>,
    sampler: Option<wgpu::Sampler>,
    charging: bool,
    active_pointer: Option<u64>, // single-pointer like Flash (cont544); mouse = u64::MAX sentinel
    pending_action: Option<UiAction>,
    cursor_pointer: bool, // hover-cursor latch: only call set_cursor_icon on change (cont641 #9)
    // cont789 NEW-29a: last hover fingerprint; CursorMoved dirties only on change.
    hover_fp: Option<UiAction>,
    dirty_save: bool,
}

impl App {
    fn to_game(&self, px: f64, py: f64) -> (f64, f64) {
        // cont789 NEW-30a: cached letterbox from resize sites (same f64 ops).
        (
            (px - self.lb_ox) / self.lb_scale,
            (py - self.lb_oy) / self.lb_scale,
        )
    }
    fn set_win_size(&mut self, ww: f64, wh: f64) {
        self.win_size = (ww, wh);
        let scale = (ww / W as f64).min(wh / H as f64).max(0.01);
        self.lb_scale = scale;
        self.lb_ox = (ww - W as f64 * scale) / 2.0;
        self.lb_oy = (wh - H as f64 * scale) / 2.0;
    }

    fn apply(&mut self, a: UiAction) {
        self.scene_dirty = true; // cont686 H1
        hs_render::apply_action(
            &mut self.sim,
            &mut self.panel,
            &mut self.page,
            a,
            &mut self.dirty_save,
        );
    }

    fn press_at(&mut self, gx: f64, gy: f64) {
        self.press_at_id(gx, gy, u64::MAX);
    }
    fn press_at_id(&mut self, gx: f64, gy: f64, pid: u64) {
        if self.active_pointer.is_some() {
            return;
        } // second contact: Flash has no such event (cont544)
        self.active_pointer = Some(pid);
        self.renderer.mouse_down = true;
        self.mouse = (gx, gy);
        self.renderer.mouse = (gx as f32, gy as f32);
        self.sim.cursor_x = gx;
        self.sim.cursor_y = gy;
        if self.sim.phase == Phase::Combat {
            self.charging = true;
            self.sim.press_fire();
        } else {
            // Menu + Results buttons fire on release (SWF btn1453 on(release)); press only records.
            self.pending_action = None; // stale release (lost pointerup) must not linger
            if let Some(a) = hit_test(&self.zones, gx as f32, gy as f32) {
                self.pending_action = Some(a);
            }
        }
    }

    fn release_at(&mut self, gx: f64, gy: f64) {
        self.release_at_id(gx, gy, u64::MAX);
    }
    fn release_at_id(&mut self, gx: f64, gy: f64, pid: u64) {
        if self.active_pointer.map(|a| a != pid).unwrap_or(false) {
            return;
        } // non-active pointer release: ignore (cont544)
        self.active_pointer = None;
        self.renderer.mouse_down = false;
        self.mouse = (gx, gy);
        self.sim.cursor_x = gx;
        self.sim.cursor_y = gy;
        if self.charging && self.sim.phase == Phase::Combat {
            self.sim.release_fire(gx, gy);
        }
        self.charging = false;
        if self.sim.phase == Phase::Menu || self.sim.phase == Phase::Results {
            if let Some(pa) = self.pending_action.take() {
                match hit_test(&self.zones, gx as f32, gy as f32) {
                    Some(a) if a == pa => {
                        if self.sim.phase == Phase::Results {
                            self.sim.phase = Phase::Menu;
                        }
                        self.apply(a);
                    }
                    _ => {
                        hs_render::pending_cancel(&mut self.sim, &pa); // cont913 dedupe
                    }
                }
            }
        }
    }
    /// Focus loss: Flash delivers releaseOutside (NOT release) to the pressed button.
    /// Combat: charge cancels silently (1443 has no releaseOutside handler - shot never fires).
    /// Menu/Results: only releaseOutside badge setups (1194/1460) run; button action does not fire.
    fn blur_release(&mut self) {
        self.active_pointer = None;
        self.renderer.mouse_down = false;
        self.charging = false;
        if let Some(pa) = self.pending_action.take() {
            hs_render::pending_cancel(&mut self.sim, &pa); // cont913 dedupe
        }
        store_save(&self.sim);
        self.dirty_save = false;
    }

    fn ensure_surface(&mut self, window: Arc<Window>) {
        let size = window.inner_size();
        self.set_win_size(size.width as f64, size.height as f64);
        let instance = wgpu::Instance::default();
        let surface = match instance.create_surface(window.clone()) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("hs-app: surface creation failed ({e}); running headless (no drawing)");
                return;
            }
        };
        // Adapter-less environments (headless CI, VM, broken driver): fall back
        // to wgpu's software adapter instead of panicking (cont560).
        let adapter =
            match pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::default(),
                compatible_surface: Some(&surface),
                force_fallback_adapter: false,
            })) {
                Some(a) => a,
                None => match pollster::block_on(instance.request_adapter(
                    &wgpu::RequestAdapterOptions {
                        power_preference: wgpu::PowerPreference::default(),
                        compatible_surface: Some(&surface),
                        force_fallback_adapter: true,
                    },
                )) {
                    Some(a) => a,
                    None => {
                        eprintln!("hs-app: no GPU adapter; running headless (no drawing)");
                        return;
                    }
                },
            };
        let (device, queue) = match pollster::block_on(adapter.request_device(
            &wgpu::DeviceDescriptor {
                label: None,
                required_features: wgpu::Features::empty(),
                required_limits: wgpu::Limits::default(),
                memory_hints: wgpu::MemoryHints::default(),
            },
            None,
        )) {
            Ok(dq) => dq,
            Err(e) => {
                eprintln!("hs-app: device creation failed ({e}); running headless (no drawing)");
                return;
            }
        };
        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| f.is_srgb())
            .unwrap_or(caps.formats[0]);
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: caps
                .present_modes
                .first()
                .copied()
                .unwrap_or(wgpu::PresentMode::Fifo),
            alpha_mode: caps
                .alpha_modes
                .first()
                .copied()
                .unwrap_or(wgpu::CompositeAlphaMode::Auto),
            view_formats: vec![],
            desired_maximum_frame_latency: 1, // cont789 NEW-80a: 2->1 A/B on device only (pixels identical)
        };
        surface.configure(&device, &config);

        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("fb"),
            size: wgpu::Extent3d {
                width: W,
                height: H,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let tex_view = tex.create_view(&wgpu::TextureViewDescriptor::default());
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("blit"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let bind_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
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
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let uni_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("view"),
            size: 32,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &bind_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&tex_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: uni_buf.as_entire_binding(),
                },
            ],
        });
        let pipe_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[&bind_layout],
            push_constant_ranges: &[],
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("blit"),
            layout: Some(&pipe_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(format.into())],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: None,
        });

        self.surface = Some(surface);
        self.device = Some(device);
        self.queue = Some(queue);
        self.config = Some(config);
        self.tex = Some(tex);
        self.tex_view = Some(tex_view);
        self.pipeline = Some(pipeline);
        self.bind_group = Some(bind_group);
        self.uni_buf = Some(uni_buf);
        self.sampler = Some(sampler);
        self.window = Some(window);
    }

    fn draw(&mut self) {
        let Some(surface) = &self.surface else { return };
        let Some(queue) = &self.queue else { return };
        let Some(config) = &self.config else { return };
        let Some(pipeline) = &self.pipeline else {
            return;
        };
        let Some(bind_group) = &self.bind_group else {
            return;
        };
        let frame = match surface.get_current_texture() {
            Ok(f) => f,
            Err(_) => {
                // Surface lost/outdated (sleep, display reconfig): re-configure
                // or every later frame fails silently forever (cont559).
                if let (Some(cfg), Some(dev)) = (&self.config, &self.device) {
                    let mut cfg = cfg.clone();
                    cfg.width = cfg.width.max(1);
                    cfg.height = cfg.height.max(1);
                    surface.configure(dev, &cfg);
                }
                return;
            }
        };
        // cont789 NEW-47a: uniform values only change on resize; skip the
        // 32B write_buffer when (width,height) match the last upload.
        {
            static LAST_UNI: std::sync::Mutex<(u32, u32)> = std::sync::Mutex::new((0, 0));
            let mut last = LAST_UNI.lock().unwrap();
            if *last != (config.width, config.height) {
                if let Some(buf) = &self.uni_buf {
                    let data: [f32; 8] = [
                        config.width as f32,
                        config.height as f32,
                        W as f32,
                        H as f32,
                        0.0,
                        0.0,
                        0.0,
                        0.0,
                    ];
                    queue.write_buffer(buf, 0, bytemuck::cast_slice(&data));
                }
                *last = (config.width, config.height);
            }
        }
        // cont686 H1: upload only the dirty scanline band when possible.
        // Row stride 640*4=2560 is a multiple of the 256B alignment, so the
        // band keeps bytes_per_row aligned; full_upload on first/resize/panel
        // transitions (fb.reset_dirty happens after a successful band upload).
        let t0u = if self.prof.on {
            Some(Instant::now())
        } else {
            None
        };
        let band = if self.full_upload {
            None
        } else {
            self.fb.dirty_band()
        };
        match band {
            Some((y0, y1)) if y1 > y0 => {
                let row_bytes = (W * 4) as usize;
                let slice = &self.fb.pixels[(y0 as usize) * row_bytes..(y1 as usize) * row_bytes];
                queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: self.tex.as_ref().unwrap(),
                        mip_level: 0,
                        origin: wgpu::Origin3d { x: 0, y: y0, z: 0 },
                        aspect: wgpu::TextureAspect::All,
                    },
                    slice,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(W * 4),
                        rows_per_image: Some(y1 - y0),
                    },
                    wgpu::Extent3d {
                        width: W,
                        height: y1 - y0,
                        depth_or_array_layers: 1,
                    },
                );
            }
            _ => {
                queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: self.tex.as_ref().unwrap(),
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    &self.fb.pixels,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(W * 4),
                        rows_per_image: Some(H),
                    },
                    wgpu::Extent3d {
                        width: W,
                        height: H,
                        depth_or_array_layers: 1,
                    },
                );
            }
        }
        self.full_upload = false;
        self.fb.reset_dirty();
        if let Some(t) = t0u {
            self.prof.upload_ms += t.elapsed().as_secs_f64() * 1000.0;
            self.prof.uploads += 1;
        }
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut enc = self
            .device
            .as_ref()
            .unwrap()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: 0.0784,
                            g: 0.0863,
                            b: 0.1098,
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                occlusion_query_set: None,
                timestamp_writes: None,
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        queue.submit(std::iter::once(enc.finish()));
        frame.present();
        let _ = config;
    }
}

const SHADER: &str = r#"
@group(0) @binding(0) var t: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;
struct View { surface: vec2<f32>, game: vec2<f32>, pad: vec2<f32> }
@group(0) @binding(2) var<uniform> view: View;
@vertex fn vs_main(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    var p = array<vec2<f32>,3>(vec2<f32>(-1.0,-1.0), vec2<f32>(3.0,-1.0), vec2<f32>(-1.0,3.0));
    return vec4<f32>(p[i], 0.0, 1.0);
}
@fragment fn fs_main(@builtin(position) fc: vec4<f32>) -> @location(0) vec4<f32> {
    let scale = min(view.surface.x / view.game.x, view.surface.y / view.game.y);
    let disp = view.game * scale;
    let off = (view.surface - disp) * 0.5;
    let local = fc.xy - off;
    if (local.x < 0.0 || local.y < 0.0 || local.x >= disp.x || local.y >= disp.y) {
        return vec4<f32>(0.0784, 0.0863, 0.1098, 1.0);
    }
    return textureSample(t, samp, local / disp);
}
"#;

impl ApplicationHandler for App {
    fn suspended(&mut self, _event_loop: &ActiveEventLoop) {
        // Mobile lifecycle: flush save before possible process kill (SWF flush-on-unload analog).
        store_save(&self.sim);
        self.dirty_save = false;
    }

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let mut attrs = Window::default_attributes()
            .with_title("HunterStory")
            .with_inner_size(LogicalSize::new(960.0, 450.0));
        // cont790: assets/icon.png as window/taskbar icon (embedded bytes;
        // decoded with the same PNG path as the pack - no new deps).
        if let Some((px, w, h)) = hs_assets::decode_png(include_bytes!("../../../assets/icon.png"))
        {
            if let Ok(icon) = winit::window::Icon::from_rgba(px, w, h) {
                attrs = attrs.with_window_icon(Some(icon));
            }
        }
        let window = Arc::new(event_loop.create_window(attrs).expect("window"));
        self.ensure_surface(window);
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        // cont686 H1: wake immediately for input-dirty scenes; otherwise sleep
        // until the next 30 Hz tick deadline. acc only grows inside
        // RedrawRequested, so pending time is estimated from `last` here -
        // this also covers platforms that don't auto-redraw at WaitUntil expiry.
        let pending = self.acc + (Instant::now() - self.last).as_secs_f64().min(0.25);
        if self.scene_dirty || pending >= STEP {
            event_loop.set_control_flow(winit::event_loop::ControlFlow::Poll);
            if let Some(w) = &self.window {
                w.request_redraw();
            }
        } else {
            let remain = (STEP - pending).max(0.001);
            event_loop.set_control_flow(winit::event_loop::ControlFlow::WaitUntil(
                Instant::now() + std::time::Duration::from_secs_f64(remain),
            ));
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                self.scene_dirty = true;
                self.full_upload = true; // cont686: resize repaints (letterbox change)
                self.set_win_size(size.width as f64, size.height as f64);
                if let (Some(s), Some(cfg), Some(dev)) =
                    (&self.surface, &mut self.config, &self.device)
                {
                    cfg.width = size.width.max(1);
                    cfg.height = size.height.max(1);
                    s.configure(dev, cfg);
                }
            }
            WindowEvent::ScaleFactorChanged { .. } => {
                // DPI change (monitor move) without a Resized on some platforms:
                // adopt the window's new physical inner size (re-letterbox mapping).
                if let Some(w) = &self.window {
                    let sz = w.inner_size();
                    self.set_win_size(sz.width as f64, sz.height as f64);
                    if let (Some(s), Some(cfg), Some(dev)) =
                        (&self.surface, &mut self.config, &self.device)
                    {
                        cfg.width = sz.width.max(1);
                        cfg.height = sz.height.max(1);
                        s.configure(dev, cfg);
                    }
                }
            }
            WindowEvent::RedrawRequested => {
                let now = Instant::now();
                let dt = (now - self.last).as_secs_f64().min(0.25);
                self.last = now;
                self.acc += dt;
                let t0 = if self.prof.on {
                    Some(Instant::now())
                } else {
                    None
                };
                let mut steps = 0;
                while self.acc >= STEP && steps < 5 {
                    self.sim.tick();
                    self.acc -= STEP;
                    steps += 1;
                }
                if let Some(t) = t0 {
                    self.prof.tick_ms += t.elapsed().as_secs_f64() * 1000.0;
                    self.prof.ticks += steps as u64;
                }
                // Drop catch-up debt like SWF frame skipping (no fast-forward after stalls)
                if steps >= 5 && self.acc >= STEP {
                    self.acc = 0.0;
                }
                // cont686 H5: edge-triggered Results save (was: every presented frame
                // while resting on Results = 60-120 disk writes/s). The Combat->Results
                // transition inside tick() doesn't set dirty_save, so latch it here once.
                if self.sim.phase == Phase::Results && self.prev_phase != Phase::Results {
                    self.dirty_save = true;
                    self.scene_dirty = true;
                }
                self.prev_phase = self.sim.phase;
                if self.dirty_save {
                    let t0 = if self.prof.on {
                        Some(Instant::now())
                    } else {
                        None
                    };
                    store_save(&self.sim);
                    if let Some(t) = t0 {
                        self.prof.save_ms += t.elapsed().as_secs_f64() * 1000.0;
                        self.prof.saves += 1;
                    }
                    self.dirty_save = false;
                }
                // cont686 H1: render only when the scene can have changed. Menu/Results
                // ticks advance sim.frame only (pick icons excepted) - pixels are static.
                let animated =
                    steps > 0 && (self.sim.phase == Phase::Combat || self.sim.now_picking);
                if animated || self.scene_dirty {
                    self.scene_dirty = false;
                    if self.panel != self.rendered_panel {
                        self.full_upload = true;
                        self.rendered_panel = self.panel;
                    } // cont686: bg switch -> full upload
                    let t0 = if self.prof.on {
                        Some(Instant::now())
                    } else {
                        None
                    };
                    self.renderer.render_into(
                        &self.sim,
                        &self.pack,
                        self.panel,
                        self.page,
                        &mut self.fb,
                        &mut self.zones,
                    ); // cont686 H13: reuse zone buffer
                    let popup_flipped = self.sim.note_popup_hover(
                        match hs_render::hit_test(
                            &self.zones,
                            self.mouse.0 as f32,
                            self.mouse.1 as f32,
                        ) {
                            Some(UiAction::SpendSkill(n, _)) => Some(n),
                            _ => None,
                        },
                    );
                    if popup_flipped {
                        self.scene_dirty = true;
                    } // one settling render (latch flipped after render)
                    if let Some(t) = t0 {
                        self.prof.render_ms += t.elapsed().as_secs_f64() * 1000.0;
                        self.prof.renders += 1;
                    }
                    // cont688: optional on-screen profiler overlay (top-left, debug red).
                    // Drawn AFTER timing so overlay cost is not in render_ms; it only
                    // marks the fb (real upload below carries it). Off by default.
                    if self.prof.overlay && !self.prof.last_line.is_empty() {
                        let txt = self.prof.last_line.clone();
                        self.renderer
                            .draw_text(&mut self.fb, 4, 4, 10.0, [255, 80, 80], &txt);
                    }
                    // Hover cursor: pointer over any clickable zone (cont641 #9).
                    let hov =
                        hs_render::hit_test(&self.zones, self.mouse.0 as f32, self.mouse.1 as f32)
                            .is_some();
                    if hov != self.cursor_pointer {
                        self.cursor_pointer = hov;
                        if let Some(w) = &self.window {
                            w.set_cursor(if hov {
                                winit::window::CursorIcon::Pointer
                            } else {
                                winit::window::CursorIcon::Default
                            });
                        }
                    }
                    self.draw();
                } else if self.prof.on {
                    self.prof.skipped += 1;
                }
                self.prof.maybe_log();
                // cont686 H1: sleep until the next 30 Hz tick deadline instead of
                // chaining request_redraw at display rate (about_to_wait re-arms).
                event_loop.set_control_flow(if self.scene_dirty || self.acc >= STEP {
                    winit::event_loop::ControlFlow::Poll
                } else {
                    let remain = (STEP - self.acc).max(0.001);
                    winit::event_loop::ControlFlow::WaitUntil(
                        Instant::now() + std::time::Duration::from_secs_f64(remain),
                    )
                });
                if self.scene_dirty || self.acc >= STEP {
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                }
            }
            WindowEvent::Focused(false) => {
                // Focus loss mid-press: Flash sends releaseOutside (not release).
                self.blur_release();
            }
            WindowEvent::CursorMoved { position, .. } => {
                let (gx, gy) = self.to_game(position.x, position.y);
                self.mouse = (gx, gy);
                self.renderer.mouse = (gx as f32, gy as f32);
                self.sim.cursor_x = gx;
                self.sim.cursor_y = gy;
                // cont789 NEW-29a: hover-gated dirty. Pixels change only when
                // the hovered zone identity changes (zone-driven panels), so
                // move floods coalesce. Exempt: Combat (cursor sprite follows
                // mouse; also animated ticks), Options (curhotkey follow icon
                // + digit states poll mouse), Curiosity/AscendNag/Alloc
                // (rect-hover fills + latch polling), dynascoretype hub hover.
                let exempt = self.sim.phase == Phase::Combat
                    || matches!(
                        self.panel,
                        Panel::Options | Panel::Curiosity | Panel::AscendNag | Panel::AscendAlloc
                    )
                    || self.sim.save.dynascoretype;
                if exempt {
                    self.scene_dirty = true;
                } else {
                    let fp = hit_test(&self.zones, gx as f32, gy as f32);
                    if fp != self.hover_fp {
                        self.hover_fp = fp;
                        self.scene_dirty = true;
                    }
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => {
                self.scene_dirty = true; // cont686
                                         // CursorMoved may not have fired yet (click without prior move on macOS):
                                         // fall back to stored position only if it is non-origin; press_at updates mouse.
                self.press_at(self.mouse.0, self.mouse.1);
            }
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Left,
                ..
            } => {
                self.scene_dirty = true; // cont686
                self.release_at(self.mouse.0, self.mouse.1);
            }
            WindowEvent::Touch(winit::event::Touch {
                phase,
                location,
                id,
                ..
            }) => {
                self.scene_dirty = true; // cont686
                let (gx, gy) = self.to_game(location.x, location.y);
                let pid = id;
                match phase {
                    winit::event::TouchPhase::Started => self.press_at_id(gx, gy, pid),
                    winit::event::TouchPhase::Ended => self.release_at_id(gx, gy, pid),
                    winit::event::TouchPhase::Cancelled => {
                        if self.active_pointer == Some(pid) {
                            self.blur_release()
                        }
                    } // gesture taken over: releaseOutside, no fire
                    _ => {
                        if self.active_pointer.map(|a| a != pid).unwrap_or(false) { /* second contact move: cursor stays with active pointer (cont544) */
                        } else {
                            self.mouse = (gx, gy);
                            self.renderer.mouse = (gx as f32, gy as f32);
                            self.sim.cursor_x = gx;
                            self.sim.cursor_y = gy;
                        }
                    }
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if !event.state.is_pressed() {
                    return;
                }
                self.scene_dirty = true; // cont686: keys can change the scene (hotkeys, space toggle)
                match event.physical_key {
                    // AS2 keyPress "q"/"w"/... are character events: text must be the lowercase char (Shift+Q gives "Q", no fire)
                    PhysicalKey::Code(KeyCode::KeyQ) => {
                        if event
                            .text
                            .as_ref()
                            .map(|s| s.as_str().contains('q'))
                            .unwrap_or(false)
                        {
                            self.sim.select_hotkey(1)
                        }
                    }
                    PhysicalKey::Code(KeyCode::KeyW) => {
                        if event
                            .text
                            .as_ref()
                            .map(|s| s.as_str().contains('w'))
                            .unwrap_or(false)
                        {
                            self.sim.select_hotkey(2)
                        }
                    }
                    PhysicalKey::Code(KeyCode::KeyE) => {
                        if event
                            .text
                            .as_ref()
                            .map(|s| s.as_str().contains('e'))
                            .unwrap_or(false)
                        {
                            self.sim.select_hotkey(3)
                        }
                    }
                    PhysicalKey::Code(KeyCode::KeyA) => {
                        if event
                            .text
                            .as_ref()
                            .map(|s| s.as_str().contains('a'))
                            .unwrap_or(false)
                        {
                            self.sim.select_hotkey(4)
                        }
                    }
                    PhysicalKey::Code(KeyCode::KeyS) => {
                        if event
                            .text
                            .as_ref()
                            .map(|s| s.as_str().contains('s'))
                            .unwrap_or(false)
                        {
                            self.sim.select_hotkey(5)
                        }
                    }
                    PhysicalKey::Code(KeyCode::KeyD) => {
                        if event
                            .text
                            .as_ref()
                            .map(|s| s.as_str().contains('d'))
                            .unwrap_or(false)
                        {
                            self.sim.select_hotkey(6)
                        }
                    }
                    PhysicalKey::Code(KeyCode::Space) => {
                        // SWF Space handler lives on 1200_1 inside 1333: skills sub-view only (cont542)
                        if self.sim.phase == Phase::Menu && self.panel == Panel::Skills {
                            self.sim.toggle_shiftkeydown();
                        }
                    }
                    PhysicalKey::Code(KeyCode::Escape) => {
                        // SWF: no Escape handler anywhere (cont522; was menu->hub navigation)
                    }
                    PhysicalKey::Code(KeyCode::KeyP) => {
                        // AS2 keyPress "P" = Shift+P; text is "P" only when shifted
                        let shifted = event
                            .text
                            .as_ref()
                            .map(|s| s.as_str().contains('P'))
                            .unwrap_or(false);
                        if shifted && self.sim.phase == Phase::Combat {
                            self.sim.quit_to_results();
                            self.dirty_save = true;
                        }
                    }
                    PhysicalKey::Code(KeyCode::KeyJ) => {
                        let capj = event
                            .text
                            .as_ref()
                            .map(|s| s.as_str().contains('J'))
                            .unwrap_or(false);
                        if capj && self.sim.phase == Phase::Combat {
                            self.sim.press_j()
                        }
                    } // btn1443 keyPress "J" = Shift+J, combat-only (cont542)
                    PhysicalKey::Code(KeyCode::Digit1) => {
                        // btn 1210 keyPress "!": Shift+1 (text "!" when shifted) -> frame7 delete-confirm; only from hub/options
                        let bang = event
                            .text
                            .as_ref()
                            .map(|s| s.as_str().contains('!'))
                            .unwrap_or(false);
                        if bang
                            && self.sim.phase == Phase::Menu
                            && matches!(self.panel, Panel::Menu | Panel::Missions | Panel::Skills)
                        {
                            self.panel = Panel::DeleteConfirm;
                        } // btn1210 only in hub frame (cont523)
                    }
                    PhysicalKey::Code(KeyCode::Slash) => {
                        // event_mc 1200 keyPress "?": Shift+/ -> frame11 secret badges (+ badgex4/hasxbadge per SWF)
                        let ques = event
                            .text
                            .as_ref()
                            .map(|s| s.as_str().contains('?'))
                            .unwrap_or(false);
                        if ques && self.sim.phase == Phase::Menu && self.panel == Panel::Skills {
                            self.sim.save.badgx[3] = true;
                            self.sim.save.hasxbadge = true;
                            self.panel = Panel::SecretBadges;
                            self.sim.badge_seen_snap = self.sim.badge_seen_snapshot();
                            self.dirty_save = true;
                        }
                        // 1200_1 inside 1333 = skills sub-view only (cont542; cont420 widened wrongly)
                        else if ques && self.sim.phase == Phase::Combat {
                            self.sim.hit_testing = true;
                        } // btn1443 '?' sets textColor 0 one-way, never toggles back (cont542)
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

fn default_app() -> App {
    let pack = AssetPack::load();
    let renderer = Renderer::new(&pack);
    App {
        sim: Sim::new(load_save()),
        renderer,
        pack,
        fb: Framebuffer::new(),
        panel: Panel::Intro,
        page: 0,
        zones: Vec::new(),
        mouse: (320.0, 150.0),
        win_size: (960.0, 450.0),
        lb_scale: (960.0 / W as f64).min(450.0 / H as f64).max(0.01),
        lb_ox: 0.0,
        lb_oy: 0.0,
        last: Instant::now(),
        acc: 0.0,
        scene_dirty: true, // cont686: first frame always renders
        prev_phase: Phase::Menu,
        rendered_panel: Panel::Intro,
        full_upload: true,
        prof: Prof::new(),
        window: None,
        surface: None,
        device: None,
        queue: None,
        config: None,
        tex: None,
        tex_view: None,
        pipeline: None,
        bind_group: None,
        uni_buf: None,
        sampler: None,
        charging: false,
        active_pointer: None,
        pending_action: None,
        dirty_save: false,
        cursor_pointer: false,
        hover_fp: None,
    }
}

/// Desktop (macOS/Windows/Linux) entry point. Also the iOS entry point:
/// winit's iOS platform calls `main` via its UIApplicationMain bootstrap.
pub fn run() {
    let mut app = default_app();
    let event_loop = EventLoop::new().expect("event loop");
    let _ = event_loop.run_app(&mut app);
    store_save(&app.sim);
}

/// Android entry point (android-activity native-activity feature).
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn android_main(app: winit::platform::android::activity::AndroidApp) {
    use winit::platform::android::EventLoopBuilderExtAndroid;
    let mut hs = default_app();
    let mut builder = winit::event_loop::EventLoopBuilder::<()>::new();
    builder.with_android_app(app);
    let event_loop = builder.build().expect("event loop");
    let _ = event_loop.run_app(&mut hs);
    store_save(&hs.sim);
}

/// C/FFI entry for mobile shells (iOS bootstrap; Android uses
/// android_main in hs-mobile). Delegates to run().
pub fn main_entry() {
    run();
}
