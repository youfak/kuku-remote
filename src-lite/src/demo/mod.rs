//! Build-gated headless README screenshot & GIF renderer (`--features readme-demo`).
//!
//! Activated only when compiled with `--features readme-demo` AND `KUKU_LITE_DEMO_RENDER_DIR` is
//! set. Opens zero OS windows, skips normal single-instance/network side effects, populates
//! fictional fixtures, starts a loopback `KrpHostServer` serving a procedural Windows 11 desktop,
//! and writes binary PPM (`P6`) frames via `cpui::Offscreen`.

mod desktop;
mod fixtures;

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use cpui::accesskit::Role;
use cpui::{Appearance, Context, FontSet, Offscreen, Snapshot, TextAntialias};
use cpui_desktop::{Acquired, SingleInstance};
use kuku_remote::spawn_krp_host_server;
use kuku_remote_backend::RemoteAppState;
use tokio::runtime::Runtime;
use tokio::sync::{mpsc, watch};

use crate::state::{Lang, LiteAppState, LiteMsg, LiteUiPort, Tab};
use crate::{DEFAULT_HEIGHT, DEFAULT_WIDTH, KuKuLiteApp, build_kuku_theme};

const RENDER_SCALE: f32 = 2.0;

pub fn should_run_headless() -> bool {
    std::env::var_os("KUKU_LITE_DEMO_RENDER_DIR").is_some_and(|v| !v.is_empty())
}

fn demo_lang_from_env() -> Lang {
    let raw = std::env::var("KUKU_LITE_DEMO_LANG").ok();
    Lang::from_tag(raw.as_deref())
}

fn acquire_demo_single_instance() -> Result<SingleInstance, String> {
    let key = format!("com.kukuvm.remote.lite.demo.{}", std::process::id());
    match SingleInstance::acquire(&key) {
        Ok(Acquired::Held(inst)) => Ok(inst),
        Ok(Acquired::Forwarded) => {
            Err("unexpected SingleInstance forwarding for unique demo key".to_owned())
        }
        Err(err) => Err(format!("failed to acquire demo SingleInstance: {err}")),
    }
}

fn build_demo_context(lang: Lang, dark_mode: bool, motion: bool) -> Context {
    let mut light = build_kuku_theme(false);
    let mut dark = build_kuku_theme(true);
    if !motion {
        light.motion = 0.0;
        dark.motion = 0.0;
    }
    let mut ctx = Context::new(if dark_mode { dark } else { light });
    ctx.set_themes(light, dark);
    ctx.set_appearance(if dark_mode {
        Appearance::Dark
    } else {
        Appearance::Light
    });
    ctx.set_locale(lang.cpui_locale());
    ctx.set_text_antialias(TextAntialias::Grayscale);
    ctx
}

fn render_step(
    ctx: &mut Context,
    target: &mut Offscreen,
    app: &mut KuKuLiteApp,
    now: &mut Instant,
    dt: Duration,
) -> cpui::FrameOutput {
    *now += dt;
    app.drain_messages(None);
    ctx.input.time = Some(*now);
    let out = ctx.frame(target, app);
    app.drain_messages(None);
    out
}

fn settle_frames(
    ctx: &mut Context,
    target: &mut Offscreen,
    app: &mut KuKuLiteApp,
    now: &mut Instant,
    max_frames: usize,
) {
    for _ in 0..max_frames {
        let out = render_step(ctx, target, app, now, Duration::from_millis(16));
        if !out.repaint && app.state.pending_toasts.is_empty() {
            break;
        }
    }
}

fn write_snapshot_ppm(
    path: &Path,
    snap: &Snapshot,
    cursor: Option<(f32, f32)>,
    rgb_scratch: &mut Vec<u8>,
) -> Result<(), String> {
    if snap.width == 0 || snap.height == 0 {
        return Err(format!(
            "refusing to write empty snapshot to {}",
            path.display()
        ));
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("create dir {}: {e}", parent.display()))?;
    }

    let w = snap.width as usize;
    let h = snap.height as usize;

    if let Some((lx, ly)) = cursor {
        let mut rgba = Vec::with_capacity(w * h * 4);
        for &p in &snap.pixels {
            rgba.push(((p >> 16) & 0xff) as u8);
            rgba.push(((p >> 8) & 0xff) as u8);
            rgba.push((p & 0xff) as u8);
            rgba.push(0xff);
        }
        desktop::draw_arrow_cursor(
            &mut rgba,
            snap.width,
            snap.height,
            lx * RENDER_SCALE,
            ly * RENDER_SCALE,
            1.8,
            true,
        );
        rgb_scratch.clear();
        rgb_scratch.reserve(w * h * 3);
        for px in rgba.as_chunks::<4>().0 {
            rgb_scratch.extend_from_slice(&px[..3]);
        }
    } else {
        rgb_scratch.clear();
        rgb_scratch.reserve(w * h * 3);
        for &p in &snap.pixels {
            rgb_scratch.push(((p >> 16) & 0xff) as u8);
            rgb_scratch.push(((p >> 8) & 0xff) as u8);
            rgb_scratch.push((p & 0xff) as u8);
        }
    }

    let file =
        std::fs::File::create(path).map_err(|e| format!("create {}: {e}", path.display()))?;
    let mut writer = std::io::BufWriter::new(file);
    write!(writer, "P6\n{} {}\n255\n", snap.width, snap.height)
        .map_err(|e| format!("write ppm header {}: {e}", path.display()))?;
    writer
        .write_all(rgb_scratch)
        .map_err(|e| format!("write ppm data {}: {e}", path.display()))?;
    writer
        .flush()
        .map_err(|e| format!("flush ppm {}: {e}", path.display()))?;
    Ok(())
}

fn find_widget_center(ctx: &Context, role: Role, label_or_val: &str) -> Option<(f32, f32)> {
    let tree = ctx.accessibility();
    for (_, node) in &tree.nodes {
        if node.role() != role {
            continue;
        }
        let matched = node.label() == Some(label_or_val) || node.value() == Some(label_or_val);
        if matched && let Some(b) = node.bounds() {
            return Some(((b.x0 + b.x1) as f32 * 0.5, (b.y0 + b.y1) as f32 * 0.5));
        }
    }
    None
}

fn find_connect_button_near_device(
    ctx: &Context,
    device_name: &str,
    btn_label: &str,
) -> Option<(f32, f32)> {
    let tree = ctx.accessibility();
    let device_y = tree.nodes.iter().find_map(|(_, node)| {
        let matched = node.label() == Some(device_name) || node.value() == Some(device_name);
        matched
            .then(|| node.bounds())
            .flatten()
            .map(|b| (b.y0 + b.y1) as f32 * 0.5)
    })?;

    tree.nodes
        .iter()
        .filter(|(_, node)| node.role() == Role::Button && node.label() == Some(btn_label))
        .filter_map(|(_, node)| {
            let b = node.bounds()?;
            let cx = (b.x0 + b.x1) as f32 * 0.5;
            let cy = (b.y0 + b.y1) as f32 * 0.5;
            Some(((cy - device_y).abs(), (cx, cy)))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, pt)| pt)
}

fn click_at(
    ctx: &mut Context,
    target: &mut Offscreen,
    app: &mut KuKuLiteApp,
    now: &mut Instant,
    at: (f32, f32),
) {
    ctx.input.pointer = Some(at);
    ctx.input.pressed = true;
    ctx.input.down = true;
    render_step(ctx, target, app, now, Duration::from_millis(16));

    ctx.input.pointer = Some(at);
    ctx.input.released = true;
    ctx.input.down = false;
    render_step(ctx, target, app, now, Duration::from_millis(16));
}

fn wait_for_streaming_session(
    ctx: &mut Context,
    target: &mut Offscreen,
    app: &mut KuKuLiteApp,
    now: &mut Instant,
    min_elapsed: Duration,
    require_fps: bool,
) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(12);
    let started = Instant::now();
    loop {
        std::thread::sleep(Duration::from_millis(25));
        render_step(ctx, target, app, now, Duration::from_millis(25));
        let ready = app.state.active_remote().is_some_and(|s| {
            s.video_buf.latest().is_some() && (!require_fps || s.video_buf.fps() > 0)
        });
        if ready && started.elapsed() >= min_elapsed {
            return Ok(());
        }
        if Instant::now() > deadline {
            return Err("timed out waiting for demo loopback stream frames".to_owned());
        }
    }
}

fn reset_to_remote_hub(
    ctx: &mut Context,
    target: &mut Offscreen,
    app: &mut KuKuLiteApp,
    now: &mut Instant,
) {
    app.state.shutdown_all_remotes();
    app.state.pending_toasts.clear();
    app.state.busy_flags.insert("remote_connect", false);
    app.state.tab = Tab::Remote;
    app.state.dark_mode = false;
    ctx.input.pointer = None;
    *now += Duration::from_secs(6);
    settle_frames(ctx, target, app, now, 6);
}

struct GifRecorder {
    frames_dir: PathBuf,
    next_idx: usize,
    rgb_scratch: Vec<u8>,
}

impl GifRecorder {
    fn new(frames_dir: PathBuf) -> Result<Self, String> {
        if frames_dir.exists() {
            let _ = std::fs::remove_dir_all(&frames_dir);
        }
        std::fs::create_dir_all(&frames_dir)
            .map_err(|e| format!("create {}: {e}", frames_dir.display()))?;
        Ok(Self {
            frames_dir,
            next_idx: 0,
            rgb_scratch: Vec::new(),
        })
    }

    fn capture(&mut self, ctx: &Context, target: &Offscreen) -> Result<(), String> {
        let path = self
            .frames_dir
            .join(format!("frame_{:04}.ppm", self.next_idx));
        self.next_idx += 1;
        write_snapshot_ppm(&path, target.snapshot(), ctx.input.pointer, &mut self.rgb_scratch)
    }

    fn step_gif_frame(
        ctx: &mut Context,
        target: &mut Offscreen,
        app: &mut KuKuLiteApp,
        now: &mut Instant,
    ) {
        let out = render_step(ctx, target, app, now, Duration::from_millis(50));
        if out.repaint {
            render_step(ctx, target, app, now, Duration::from_millis(50));
        } else {
            *now += Duration::from_millis(50);
        }
    }

    fn hold(
        &mut self,
        ctx: &mut Context,
        target: &mut Offscreen,
        app: &mut KuKuLiteApp,
        now: &mut Instant,
        frames: usize,
    ) -> Result<(), String> {
        for _ in 0..frames {
            std::thread::sleep(Duration::from_millis(30));
            Self::step_gif_frame(ctx, target, app, now);
            self.capture(ctx, target)?;
        }
        Ok(())
    }

    fn glide_to(
        &mut self,
        ctx: &mut Context,
        target: &mut Offscreen,
        app: &mut KuKuLiteApp,
        now: &mut Instant,
        to: (f32, f32),
        steps: usize,
    ) -> Result<(), String> {
        let from = ctx.input.pointer.unwrap_or((540.0, 360.0));
        let steps = steps.max(1);
        for i in 1..=steps {
            let t = i as f32 / steps as f32;
            // Smoothstep easing
            let e = t * t * (3.0 - 2.0 * t);
            let pt = (from.0 + (to.0 - from.0) * e, from.1 + (to.1 - from.1) * e);
            ctx.input.pointer = Some(pt);
            std::thread::sleep(Duration::from_millis(30));
            Self::step_gif_frame(ctx, target, app, now);
            self.capture(ctx, target)?;
        }
        Ok(())
    }
}

pub fn run_headless_demo() -> Result<(), String> {
    kuku_remote_backend::ops::mark_lite_edition();
    let out_dir = PathBuf::from(
        std::env::var("KUKU_LITE_DEMO_RENDER_DIR")
            .map_err(|_| "KUKU_LITE_DEMO_RENDER_DIR not set".to_owned())?,
    );
    std::fs::create_dir_all(&out_dir)
        .map_err(|e| format!("create {}: {e}", out_dir.display()))?;

    let lang = demo_lang_from_env();
    let real_data_dir = kuku_remote_backend::resolve_remote_data_dir();
    let disp_ver = kuku_proto::app_display_version();
    kuku_proto::init_diagnostic_logger("kuku-remote-lite", &disp_ver, &real_data_dir);

    let rt = Arc::new(
        Runtime::new().map_err(|e| format!("failed to start Tokio runtime: {e}"))?,
    );
    kuku_remote_backend::register_runtime_handle(rt.handle().clone());
    let _rt_guard = rt.enter();

    let (tx, rx) = mpsc::unbounded_channel::<LiteMsg>();
    let ui_port = Arc::new(LiteUiPort::new(tx.clone(), true));

    let mut backend_raw = RemoteAppState::with_data_dir_headless_mcp(real_data_dir.clone());
    backend_raw.device_id = fixtures::DEMO_SELF_DEVICE_ID.to_owned();
    backend_raw.data_dir = PathBuf::from(fixtures::DEMO_DATA_DIR_DISPLAY);
    let backend = Arc::new(backend_raw);
    ui_port.bind_state(Arc::clone(&backend));
    let dyn_ui: Arc<dyn kuku_remote_backend::ui_port::UiPort> = ui_port.clone();
    backend.set_ui_port(Arc::clone(&dyn_ui));

    let staging_dir = real_data_dir.join("demo-staging");
    let _ = std::fs::create_dir_all(&staging_dir);
    let mock_host = desktop::DemoWin11Host::start(staging_dir)?;
    let (stop_tx, stop_rx) = watch::channel(false);
    let krp_port = rt
        .block_on(async {
            spawn_krp_host_server(
                "127.0.0.1:0",
                Arc::clone(&mock_host) as Arc<dyn kuku_remote::RemoteHostBackend>,
                stop_rx,
            )
        })
        .map_err(|e| format!("demo KRP server failed: {e}"))?;

    let instance = acquire_demo_single_instance()?;
    let mut lite_state = LiteAppState::new(Arc::clone(&rt), Arc::clone(&backend), ui_port, tx);
    fixtures::apply_demo_fixtures(&mut lite_state, lang, krp_port);

    let mut app = KuKuLiteApp::new(lite_state, rx, Some(instance), false);

    let mut fonts = FontSet::default();
    fonts.cjk_language = Some(lang.cjk_tag().to_owned());
    let mut target = Offscreen::with_fonts(
        DEFAULT_WIDTH as f32,
        DEFAULT_HEIGHT as f32,
        RENDER_SCALE,
        &fonts,
    )
    .map_err(|e| e.to_string())?;
    let mut ctx = build_demo_context(lang, false, false);
    let mut now = Instant::now();
    let mut rgb_scratch = Vec::new();

    // --- 1. Static PNG screenshots ---
    app.state.tab = Tab::Remote;
    app.state.dark_mode = false;
    settle_frames(&mut ctx, &mut target, &mut app, &mut now, 6);
    write_snapshot_ppm(
        &out_dir.join("lite-remote.ppm"),
        target.snapshot(),
        None,
        &mut rgb_scratch,
    )?;

    app.state.dark_mode = true;
    settle_frames(&mut ctx, &mut target, &mut app, &mut now, 6);
    write_snapshot_ppm(
        &out_dir.join("lite-remote-dark.ppm"),
        target.snapshot(),
        None,
        &mut rgb_scratch,
    )?;

    app.state.dark_mode = false;
    for (tab, file_name) in [
        (Tab::Host, "lite-host.ppm"),
        (Tab::Relay, "lite-relay.ppm"),
        (Tab::Service, "lite-service.ppm"),
    ] {
        app.state.tab = tab;
        settle_frames(&mut ctx, &mut target, &mut app, &mut now, 6);
        write_snapshot_ppm(
            &out_dir.join(file_name),
            target.snapshot(),
            None,
            &mut rgb_scratch,
        )?;
    }

    // Stage & Fullscreen static screenshots via live loopback KRP connection
    app.state.tab = Tab::Remote;
    settle_frames(&mut ctx, &mut target, &mut app, &mut now, 4);
    app.state.connect_direct_addr_with_key(
        format!("127.0.0.1:{krp_port}"),
        None,
        format!("demo:127.0.0.1:{krp_port}"),
    );
    wait_for_streaming_session(
        &mut ctx,
        &mut target,
        &mut app,
        &mut now,
        Duration::from_millis(1150),
        true,
    )?;
    // Expire initial "Remote session connected" toast before snapping clean stage PNG
    app.state.pending_toasts.clear();
    now += Duration::from_secs(6);
    settle_frames(&mut ctx, &mut target, &mut app, &mut now, 6);
    write_snapshot_ppm(
        &out_dir.join("lite-stage.ppm"),
        target.snapshot(),
        None,
        &mut rgb_scratch,
    )?;

    let full_btn = find_widget_center(&ctx, Role::Button, lang.pick("全屏", "Full"))
        .ok_or_else(|| "Full button not found in stage HUD".to_owned())?;
    click_at(&mut ctx, &mut target, &mut app, &mut now, full_btn);
    ctx.input.pointer = None;
    app.state.pending_toasts.clear();
    now += Duration::from_secs(6);
    settle_frames(&mut ctx, &mut target, &mut app, &mut now, 6);
    write_snapshot_ppm(
        &out_dir.join("lite-stage-fullscreen.ppm"),
        target.snapshot(),
        None,
        &mut rgb_scratch,
    )?;

    // --- 2. Animated GIF timeline (~7.2 s @ 10 fps) ---
    reset_to_remote_hub(&mut ctx, &mut target, &mut app, &mut now);
    ctx.set_themes(build_kuku_theme(false), build_kuku_theme(true));

    let mut gif = GifRecorder::new(out_dir.join("frames"))?;
    ctx.input.pointer = Some((520.0, 420.0));
    render_step(&mut ctx, &mut target, &mut app, &mut now, Duration::from_millis(16));
    gif.hold(&mut ctx, &mut target, &mut app, &mut now, 5)?;

    let connect_pt = find_connect_button_near_device(
        &ctx,
        "Alex-Workstation",
        lang.pick("连接控制", "Connect"),
    )
    .ok_or_else(|| "Alex-Workstation Connect button not found".to_owned())?;
    gif.glide_to(&mut ctx, &mut target, &mut app, &mut now, connect_pt, 5)?;
    gif.hold(&mut ctx, &mut target, &mut app, &mut now, 3)?;

    click_at(&mut ctx, &mut target, &mut app, &mut now, connect_pt);
    wait_for_streaming_session(
        &mut ctx,
        &mut target,
        &mut app,
        &mut now,
        Duration::from_millis(1150),
        true,
    )?;
    // Let initial connected toast expire so HUD interaction is crystal clear
    now += Duration::from_secs(5);
    render_step(&mut ctx, &mut target, &mut app, &mut now, Duration::from_millis(16));
    gif.hold(&mut ctx, &mut target, &mut app, &mut now, 10)?;

    // Switch stream quality preset in HUD (Original -> Ultra)
    let quality_btn = find_widget_center(&ctx, Role::ComboBox, lang.pick("原画", "Original"))
        .ok_or_else(|| "Quality select not found in HUD".to_owned())?;
    gif.glide_to(&mut ctx, &mut target, &mut app, &mut now, quality_btn, 5)?;
    click_at(&mut ctx, &mut target, &mut app, &mut now, quality_btn);
    gif.hold(&mut ctx, &mut target, &mut app, &mut now, 4)?;

    let ultra_opt = find_widget_center(&ctx, Role::ListBoxOption, lang.pick("超清", "Ultra"))
        .ok_or_else(|| "Ultra option not found in quality dropdown".to_owned())?;
    gif.glide_to(&mut ctx, &mut target, &mut app, &mut now, ultra_opt, 4)?;
    click_at(&mut ctx, &mut target, &mut app, &mut now, ultra_opt);
    gif.hold(&mut ctx, &mut target, &mut app, &mut now, 6)?;

    // Click Fullscreen -> edge-to-edge desktop with HUD hidden
    let full_btn = find_widget_center(&ctx, Role::Button, lang.pick("全屏", "Full"))
        .ok_or_else(|| "Full button not found in HUD".to_owned())?;
    gif.glide_to(&mut ctx, &mut target, &mut app, &mut now, full_btn, 5)?;
    click_at(&mut ctx, &mut target, &mut app, &mut now, full_btn);
    gif.glide_to(&mut ctx, &mut target, &mut app, &mut now, (260.0, 320.0), 4)?;
    gif.hold(&mut ctx, &mut target, &mut app, &mut now, 12)?;

    // Move pointer to top edge -> reveals floating HUD bar
    gif.glide_to(&mut ctx, &mut target, &mut app, &mut now, (540.0, 4.0), 5)?;
    gif.hold(&mut ctx, &mut target, &mut app, &mut now, 12)?;

    // Move pointer back away from top edge -> auto-hides floating HUD bar (toast fades out cleanly)
    gif.glide_to(&mut ctx, &mut target, &mut app, &mut now, (260.0, 320.0), 5)?;
    gif.hold(&mut ctx, &mut target, &mut app, &mut now, 12)?;

    // Clean shutdown
    app.state.shutdown_all_remotes();
    mock_host.stop();
    let _ = stop_tx.send(true);
    Ok(())
}
