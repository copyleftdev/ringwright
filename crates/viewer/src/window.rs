//! The window: hands the mouse and keys to the editor, draws only when
//! something changed, and reloads the file when it does.

use crate::gpu::{self, Gpu, Pane, Renderer, Shot};
use crate::model;
use crate::ui::{self, Editor};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::{Window, WindowId};

/// How often the file is looked at for a change.
const WATCH_EVERY: Duration = Duration::from_millis(200);

/// Screen scale arrives in double precision; drawing is in single.
#[allow(clippy::cast_possible_truncation)]
fn narrow(x: f64) -> f32 {
    x as f32
}

/// When a file was last written and how long it is: enough to tell a change.
type Stamp = Option<(SystemTime, u64)>;

fn stamp(path: &std::path::Path) -> Stamp {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

/// What exists only while there is a window.
struct Live {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    gpu: Gpu,
    renderer: Renderer,
    panels: egui::Context,
    input: egui_winit::State,
    painter: egui_wgpu::Renderer,
}

impl Live {
    fn open(event_loop: &ActiveEventLoop, title: &str) -> Result<Live, String> {
        let attributes = Window::default_attributes()
            .with_title(title)
            .with_inner_size(LogicalSize::new(1320.0, 860.0));
        let window = Arc::new(event_loop.create_window(attributes).map_err(|e| e.to_string())?);
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor::default());
        let surface = instance.create_surface(window.clone()).map_err(|e| e.to_string())?;
        let (adapter, gpu) = pollster::block_on(gpu::open(&instance, Some(&surface)))?;
        let size = window.inner_size();
        let mut config = surface
            .get_default_config(&adapter, size.width.max(1), size.height.max(1))
            .ok_or_else(|| "the graphics adapter cannot draw to this window".to_string())?;
        let formats = surface.get_capabilities(&adapter).formats;
        config.format = formats.iter().copied().find(|f| f.is_srgb()).unwrap_or(config.format);
        config.present_mode = wgpu::PresentMode::AutoVsync;
        surface.configure(&gpu.device, &config);
        let renderer = Renderer::new(&gpu.device, config.format);
        let panels = egui::Context::default();
        ui::style(&panels);
        let scale = narrow(window.scale_factor());
        let root = egui::ViewportId::ROOT;
        let input = egui_winit::State::new(panels.clone(), root, &window, Some(scale), None, None);
        let painter = egui_wgpu::Renderer::new(&gpu.device, config.format, None, 1, false);
        Ok(Live { window, surface, config, gpu, renderer, panels, input, painter })
    }

    fn resize(&mut self, width: u32, height: u32) {
        (self.config.width, self.config.height) = (width.max(1), height.max(1));
        self.surface.configure(&self.gpu.device, &self.config);
        self.window.request_redraw();
    }

    /// Draws the panels over the views already in `target`.
    fn paint_panels(&mut self, target: &wgpu::TextureView, output: egui::FullOutput) {
        let shapes = self.panels.tessellate(output.shapes, output.pixels_per_point);
        let screen = egui_wgpu::ScreenDescriptor {
            size_in_pixels: [self.config.width, self.config.height],
            pixels_per_point: output.pixels_per_point,
        };
        let (device, queue) = (&self.gpu.device, &self.gpu.queue);
        for (id, delta) in &output.textures_delta.set {
            self.painter.update_texture(device, queue, *id, delta);
        }
        let mut encoder = device.create_command_encoder(&Default::default());
        let extra = self.painter.update_buffers(device, queue, &mut encoder, &shapes, &screen);
        {
            let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            self.painter.render(&mut pass.forget_lifetime(), &shapes, &screen);
        }
        queue.submit(extra.into_iter().chain([encoder.finish()]));
        for id in &output.textures_delta.free {
            self.painter.free_texture(id);
        }
    }
}

/// Where the picked face is recorded for `ringwright picked` to read: beside
/// a scene file, and nowhere for any other kind of file.
fn pick_file(scene: &std::path::Path) -> Option<PathBuf> {
    let is_scene = scene.extension().is_some_and(|e| e.eq_ignore_ascii_case("rwv"));
    is_scene.then(|| scene.with_extension("pick.json"))
}

/// Records what is picked, or that nothing is. The record is written whole
/// and then moved into place, so a reader never sees half of one.
fn record_pick(scene: &std::path::Path, editor: &Editor) {
    let Some(record) = pick_file(scene) else {
        return;
    };
    let Some(hit) = editor.picked else {
        // Nothing to remove is as good as removed.
        return drop(std::fs::remove_file(record));
    };
    let label = hit.face.and_then(|f| editor.model.faces.get(f));
    let name: Option<serde_json::Value> =
        editor.picked_name().and_then(|n| serde_json::from_str(n).ok());
    let text = serde_json::json!({
        "shown": editor.model.title,
        "face": name,
        "about": label.map(|l| l.about.as_str()),
        "point": hit.point,
    })
    .to_string();
    let partial = record.with_extension("tmp");
    let written = std::fs::write(&partial, text).and_then(|()| std::fs::rename(&partial, &record));
    if let Err(e) = written {
        eprintln!("ringwright-view: the pick was not recorded: {e}");
    }
}

pub struct App {
    path: PathBuf,
    editor: Editor,
    live: Option<Live>,
    seen: Stamp,
    looked: Instant,
    started: Instant,
    drawn: bool,
    /// Why the viewer stopped, when it stopped for a fault.
    pub failure: Option<String>,
}

impl App {
    pub fn new(path: PathBuf, editor: Editor) -> App {
        let seen = stamp(&path);
        let now = Instant::now();
        // Nothing is picked yet, whatever an earlier window left behind.
        if let Some(record) = pick_file(&path) {
            drop(std::fs::remove_file(record));
        }
        App {
            path,
            editor,
            live: None,
            seen,
            looked: now,
            started: now,
            drawn: false,
            failure: None,
        }
    }

    pub fn editing(mut editor: Editor, session: crate::edit::Session) -> App {
        editor.edit = Some(session);
        Self::new(PathBuf::new(), editor)
    }

    fn title(&self) -> String {
        if self.editor.model.title.is_empty() {
            "Ringwright".to_string()
        } else {
            format!("{} - Ringwright", self.editor.model.title)
        }
    }

    /// Reads the file again if it changed since it was last read.
    fn follow(&mut self) {
        if self.editor.edit.is_some() {
            return;
        }
        if self.looked.elapsed() < WATCH_EVERY {
            return;
        }
        self.looked = Instant::now();
        let now = stamp(&self.path);
        if now == self.seen || now.is_none() {
            return;
        }
        self.seen = now;
        match model::load(&self.path) {
            Ok(model) => {
                // The views stay where they were put, unless there was nothing to see.
                self.editor.fit_all |= self.editor.model.triangles == 0;
                self.editor.model = model;
                // Faces are numbered afresh in a new body: the pick is gone.
                self.editor.picked = None;
                record_pick(&self.path, &self.editor);
                self.editor.reloads += 1;
                let m = &self.editor.model;
                self.editor.status = format!("Reloaded {}: {} triangles", m.title, m.triangles);
                eprintln!("ringwright-view: now {} triangles", m.triangles);
                let title = self.title();
                if let Some(live) = &mut self.live {
                    live.renderer.set_model(&live.gpu.device, &self.editor.model);
                    live.window.set_title(&title);
                    live.window.request_redraw();
                }
            }
            Err(e) => {
                self.editor.status = format!("Kept the last body: {e}");
                eprintln!("ringwright-view: kept the last body: {e}");
            }
        }
    }

    fn draw(&mut self, event_loop: &ActiveEventLoop) {
        let Some(live) = &mut self.live else {
            return;
        };
        let frame = match live.surface.get_current_texture() {
            Ok(frame) => frame,
            Err(wgpu::SurfaceError::Lost | wgpu::SurfaceError::Outdated) => {
                live.resize(live.config.width, live.config.height);
                return;
            }
            Err(wgpu::SurfaceError::Timeout) => return,
            Err(e) => {
                self.failure = Some(format!("the window can no longer be drawn to: {e}"));
                event_loop.exit();
                return;
            }
        };
        let editor = &mut self.editor;
        refresh_edit(editor, live);
        let raw = live.input.take_egui_input(&live.window);
        let mut output = live.panels.run(raw, |ctx| editor.ui(ctx));
        live.input
            .handle_platform_output(&live.window, std::mem::take(&mut output.platform_output));
        if std::mem::take(&mut editor.pick_changed) {
            record_pick(&self.path, editor);
        }
        let again = output.viewport_output.values().any(|v| v.repaint_delay.is_zero());
        let panes: Vec<Pane> = editor
            .views
            .iter()
            .zip(editor.rects)
            .map(|(view, rect)| Pane {
                camera: &view.camera,
                rect,
                shade: view.shade,
                edges: view.edges,
                grid: view.grid.then(|| view.look.plane()),
                picked: editor.picked.and_then(|hit| hit.face),
            })
            .collect();
        let size = (live.config.width, live.config.height);
        let shot = Shot { size, scale: narrow(live.window.scale_factor()), panes: &panes };
        let target = frame.texture.create_view(&Default::default());
        live.renderer.draw(&live.gpu, &target, &shot);
        live.paint_panels(&target, output);
        frame.present();
        let visible = panes.iter().any(|pane| pane.rect[2] != 0 && pane.rect[3] != 0);
        let applied_frame = editor
            .edit
            .as_mut()
            .is_some_and(|edit| edit.observe_frame(visible) || edit.model_pending());
        if again || applied_frame {
            live.window.request_redraw();
        }
        if editor.quit {
            editor.quit = false;
            if !editor.edit.as_ref().is_some_and(crate::edit::Session::applying) {
                event_loop.exit();
            }
        }
        if !self.drawn {
            self.drawn = true;
            let ms = self.started.elapsed().as_secs_f64() * 1e3;
            eprintln!("ringwright-view: first frame {ms:.0} ms after start");
        }
    }
}

/// Upload the validated mesh before releasing the frame to egui.
fn refresh_edit(editor: &mut Editor, live: &mut Live) {
    if let Some(edit) = &mut editor.edit {
        edit.poll();
        if let Some(model) = edit.take_model() {
            editor.model = model;
            editor.picked = None;
            editor.fit_all = true;
            live.renderer.set_model(&live.gpu.device, &editor.model);
        }
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.live.is_some() {
            return;
        }
        match Live::open(event_loop, &self.title()) {
            Ok(mut live) => {
                live.renderer.set_model(&live.gpu.device, &self.editor.model);
                self.live = Some(live);
            }
            Err(e) => {
                self.failure = Some(e);
                event_loop.exit();
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match &event {
            WindowEvent::CloseRequested => {
                if !self.editor.edit.as_ref().is_some_and(crate::edit::Session::applying) {
                    event_loop.exit();
                }
                return;
            }
            WindowEvent::RedrawRequested => return self.draw(event_loop),
            WindowEvent::Resized(size) => {
                if let Some(edit) = &mut self.editor.edit {
                    edit.observe_frame(false);
                }
                if let Some(live) = &mut self.live {
                    live.resize(size.width, size.height);
                }
            }
            _ => {}
        }
        // Everything else is the editor's, and it draws again if it cares.
        if let Some(live) = &mut self.live {
            if live.input.on_window_event(&live.window, &event).repaint {
                live.window.request_redraw();
            }
        }
    }

    /// Nothing is drawn while nothing changes: the loop sleeps until the next
    /// event, or until it is time to look at the file again.
    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.follow();
        if let (Some(edit), Some(live)) = (&mut self.editor.edit, &self.live) {
            if edit.poll() {
                live.window.request_redraw();
            }
        }
        event_loop.set_control_flow(ControlFlow::WaitUntil(Instant::now() + WATCH_EVERY));
    }
}

/// Opens the window and stays until it is closed.
pub fn run(mut app: App) -> Result<(), String> {
    let event_loop = EventLoop::new().map_err(|e| format!("cannot open a display: {e}"))?;
    event_loop.run_app(&mut app).map_err(|e| e.to_string())?;
    app.failure.map_or(Ok(()), Err)
}
