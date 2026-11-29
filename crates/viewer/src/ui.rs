//! The editor around the views: dark flat panels, rounded controls, four
//! lettered views. Every control does something; none is for show.

use crate::camera::{Camera, Look};
use crate::gpu::Shade;
use crate::model::{grid_step, sub, Hit, Model};
use egui::{Align2, Color32, FontId, Pos2, Rect, Sense, Stroke, Ui, Vec2};

const fn grey(v: u8) -> Color32 {
    Color32::from_rgb(v, v, v)
}

/// Behind everything: the lines between views, and the bars along the top and bottom.
const WINDOW: Color32 = grey(24);
const PANEL: Color32 = grey(48);
/// The strip that heads a group of controls.
const SECTION: Color32 = grey(61);
const FACE: Color32 = grey(84);
const FACE_HOT: Color32 = grey(101);
/// A button that is on, and whatever else is chosen: the one colour in the panels.
const FACE_ON: Color32 = Color32::from_rgb(71, 114, 179);
const INK: Color32 = grey(230);
const FAINT: Color32 = grey(150);
const FIELD: Color32 = grey(31);
const BAR: Color32 = grey(40);
const BAR_ACTIVE: Color32 = grey(56);
const GAP: Color32 = WINDOW;
/// The mark beside the name, and nothing else: the colour of a picked face.
const MARK: Color32 = Color32::from_rgb(255, 122, 26);
/// How far every corner is rounded.
const ROUND: f32 = 4.0;

const LEFT_WIDTH: f32 = 132.0;
const RIGHT_WIDTH: f32 = 184.0;
const ROW: f32 = 20.0;
const BAR_HEIGHT: f32 = 22.0;
/// Width of the line between views.
const SPLIT: f32 = 2.0;
/// Points of scrolling that count as one notch of zoom.
const SCROLL_PER_NOTCH: f32 = 50.0;

/// The four views, in the order they are lettered: A and B on top, C and D
/// below.
const LETTERS: [&str; 4] = ["A", "B", "C", "D"];

fn text() -> FontId {
    FontId::proportional(12.0)
}
fn figures() -> FontId {
    FontId::monospace(11.5)
}

/// Whole pixels, for the graphics card.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn pixels(points: f32, per_point: f32) -> u32 {
    (points * per_point).round().clamp(0.0, 65_535.0) as u32
}

/// One view of the body and how it is drawn.
pub struct View {
    pub camera: Camera,
    pub look: Look,
    pub shade: Shade,
    pub edges: bool,
    pub grid: bool,
}

impl View {
    fn new(look: Look, edges: bool) -> View {
        let mut camera = Camera::new();
        camera.look(look);
        camera.parallel = look != Look::Iso;
        View { camera, look, shade: Shade::Shaded, edges, grid: true }
    }

    /// A view from straight on slides when dragged; turning it would make
    /// its name a lie.
    fn square_on(&self) -> bool {
        self.look != Look::Iso
    }
}

pub struct Editor {
    pub model: Model,
    pub edit: Option<crate::edit::Session>,
    pub views: [View; 4],
    /// The view the buttons and keys act on: the last one the pointer was in.
    pub active: usize,
    /// The one view shown, when the others are put away.
    pub single: Option<usize>,
    /// Fit every view the next time their sizes are known.
    pub fit_all: bool,
    pub status: String,
    pub file: String,
    pub reloads: u32,
    pub quit: bool,
    /// Where each view is drawn, in pixels; no width when it is put away.
    pub rects: [[u32; 4]; 4],
    aspects: [f32; 4],
    /// Where the last click met the body.
    pub picked: Option<Hit>,
    /// Set when `picked` changes, for whoever records it to clear.
    pub pick_changed: bool,
    /// The right panel's readouts: how tall they are together, how much of
    /// that the window shows, and how far down they are scrolled.
    right_reach: [f32; 3],
}

/// A flat rounded button `width` wide. `on` draws it in the chosen colour.
fn button(ui: &mut Ui, label: &str, on: bool, width: f32) -> bool {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, ROW), Sense::click());
    let face = match (on, response.hovered(), response.is_pointer_button_down_on()) {
        (true, _, _) | (_, _, true) => FACE_ON,
        (false, true, false) => FACE_HOT,
        (false, false, false) => FACE,
    };
    ui.painter().rect_filled(rect, ROUND, face);
    let ink = if face == FACE_ON { Color32::WHITE } else { INK };
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, label, text(), ink);
    response.clicked()
}

/// The strip that heads a group of controls: a small arrow and its name.
fn heading(ui: &mut Ui, label: &str) {
    ui.add_space(7.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW), Sense::hover());
    ui.painter().rect_filled(rect, ROUND, SECTION);
    let tip = rect.left_center() + Vec2::new(10.0, 2.0);
    let arrow = vec![tip + Vec2::new(-4.0, -4.0), tip + Vec2::new(4.0, -4.0), tip];
    ui.painter().add(egui::Shape::convex_polygon(arrow, FAINT, Stroke::NONE));
    let at = rect.left_center() + Vec2::new(20.0, 0.0);
    ui.painter().text(at, Align2::LEFT_CENTER, label, text(), INK);
    ui.add_space(3.0);
}

/// A name and its value in a dark field.
fn field(ui: &mut Ui, name: &str, value: &str) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW), Sense::hover());
    let at = rect.left_center() + Vec2::new(4.0, 0.0);
    ui.painter().text(at, Align2::LEFT_CENTER, name, text(), FAINT);
    let well = Rect::from_min_max(Pos2::new(rect.left() + 62.0, rect.top() + 1.0), rect.max);
    ui.painter().rect_filled(well, ROUND, FIELD);
    let at = well.right_center() - Vec2::new(6.0, 0.0);
    ui.painter().with_clip_rect(well).text(at, Align2::RIGHT_CENTER, value, figures(), INK);
}

/// The look of everything that is not drawn by hand here: the controls of
/// the dimension editor, which are egui's own.
pub fn style(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = PANEL;
    visuals.window_fill = PANEL;
    visuals.extreme_bg_color = FIELD;
    visuals.override_text_color = Some(INK);
    visuals.selection.bg_fill = FACE_ON;
    visuals.selection.stroke = Stroke::new(1.0_f32, Color32::WHITE);
    let round = egui::CornerRadius::same(4);
    for (state, face) in [
        (&mut visuals.widgets.noninteractive, PANEL),
        (&mut visuals.widgets.inactive, FACE),
        (&mut visuals.widgets.hovered, FACE_HOT),
        (&mut visuals.widgets.active, FACE_ON),
        (&mut visuals.widgets.open, FACE_HOT),
    ] {
        state.bg_fill = face;
        state.weak_bg_fill = face;
        state.corner_radius = round;
        state.bg_stroke = Stroke::NONE;
        state.fg_stroke = Stroke::new(1.0_f32, INK);
        state.expansion = 0.0;
    }
    ctx.set_visuals(visuals);
    ctx.style_mut(|style| {
        style.animation_time = 0.0;
        style.spacing.item_spacing = Vec2::new(2.0, 2.0);
        style.spacing.button_padding = Vec2::new(8.0, 3.0);
    });
}

fn panel() -> egui::Frame {
    egui::Frame::new().fill(PANEL).inner_margin(egui::Margin::same(6))
}

/// The bars along the top and the bottom of the window.
fn bar_frame() -> egui::Frame {
    egui::Frame::new().fill(WINDOW).inner_margin(egui::Margin::symmetric(8, 4))
}

impl Editor {
    pub fn new(model: Model, file: String, look: Look, edges: bool, parallel: bool) -> Editor {
        let mut views = [Look::Top, look, Look::Front, Look::Right].map(|l| View::new(l, edges));
        views[1].camera.parallel = parallel || look != Look::Iso;
        Editor {
            model,
            edit: None,
            views,
            active: 1,
            single: None,
            fit_all: true,
            status: "Ready".into(),
            file,
            reloads: 0,
            quit: false,
            rects: [[0; 4]; 4],
            aspects: [1.0; 4],
            picked: None,
            pick_changed: false,
            right_reach: [0.0; 3],
        }
    }

    /// The picked face's name, as the JSON a feature refers to it by.
    pub fn picked_name(&self) -> Option<&str> {
        let face = self.model.faces.get(self.picked?.face?)?;
        (!face.name.is_empty()).then_some(face.name.as_str())
    }

    /// Picks what is drawn at `at` in a view whose body fills `body`.
    fn pick(&mut self, view: usize, at: Pos2, body: Rect) {
        let x = (at.x - body.left()) / body.width() * 2.0 - 1.0;
        let y = 1.0 - (at.y - body.top()) / body.height() * 2.0;
        let (origin, along) = self.views[view].camera.ray(x, y, body.width() / body.height());
        self.picked = self.model.pick(origin, along);
        self.pick_changed = true;
        self.status = match (self.picked, self.picked_name()) {
            (None, _) => "Nothing picked".into(),
            (Some(_), Some(name)) => format!("Picked {name}"),
            (Some(hit), None) if hit.face.is_some() => {
                "Picked a face the document has no name for".into()
            }
            (Some(_), None) => "This file does not say which face is which".into(),
        };
    }

    fn copy_name(&mut self, ctx: &egui::Context) {
        match self.picked_name().map(str::to_string) {
            Some(name) => {
                self.status = format!("Copied {name}");
                ctx.copy_text(name);
            }
            None => self.status = "No face name to copy".into(),
        }
    }

    /// What is known of the picked face.
    fn face(&mut self, ui: &mut Ui) {
        heading(ui, "Face");
        let Some(hit) = self.picked else {
            let hint = if self.model.faces.is_empty() { "none in file" } else { "click one" };
            return field(ui, "Picked", hint);
        };
        let label = hit.face.and_then(|f| self.model.faces.get(f));
        let name: Option<serde_json::Value> =
            self.picked_name().and_then(|n| serde_json::from_str(n).ok());
        let part = |key: &str| match name.as_ref().map(|n| &n[key]) {
            Some(serde_json::Value::String(text)) => text.clone(),
            Some(serde_json::Value::Number(n)) => n.to_string(),
            Some(serde_json::Value::Array(_)) => "yes".into(),
            _ => "-".into(),
        };
        field(ui, "Feature", &part("feature"));
        field(ui, "Role", &part("role"));
        field(ui, "Index", &part("index"));
        field(ui, "By Point", &part("nearest"));
        // "plane, area 720.0000, radius 3.0000": the kind, then its measures.
        let about = label.map_or("", |l| l.about.split(';').next().unwrap_or(""));
        for (at, part) in about.split(", ").enumerate() {
            match part.split_once(' ') {
                Some(("area", value)) => field(ui, "Area", value),
                Some(("radius", value)) => field(ui, "Radius", value),
                _ if at == 0 => field(ui, "Surface", if part.is_empty() { "-" } else { part }),
                _ => {}
            }
        }
        let [x, y, z] = hit.point;
        field(ui, "At", &format!("{x:.2} {y:.2} {z:.2}"));
        if button(ui, "Copy Name", false, ui.available_width()) {
            self.copy_name(ui.ctx());
        }
    }

    fn fit(&mut self, view: usize) {
        let (center, radius) = (self.model.center, self.model.radius);
        self.views[view].camera.fit(center, radius, self.aspects[view]);
    }

    fn set_look(&mut self, look: Look) {
        let view = &mut self.views[self.active];
        view.look = look;
        view.camera.look(look);
        view.camera.parallel = look != Look::Iso;
        self.fit(self.active);
    }

    fn toggle_single(&mut self) {
        self.single = if self.single.is_some() { None } else { Some(self.active) };
    }

    fn keys(&mut self, ctx: &egui::Context) {
        use egui::Key;
        let pressed = |key| ctx.input(|i| i.key_pressed(key));
        let view = &mut self.views[self.active];
        if pressed(Key::Q) || pressed(Key::Escape) {
            self.quit = true;
        }
        if pressed(Key::E) {
            view.edges = !view.edges;
        }
        if pressed(Key::G) {
            view.grid = !view.grid;
        }
        if pressed(Key::P) {
            view.camera.parallel = !view.camera.parallel;
        }
        if pressed(Key::F) {
            self.fit(self.active);
        }
        if pressed(Key::A) {
            self.fit_all = true;
        }
        if pressed(Key::C) {
            self.copy_name(ctx);
        }
        if pressed(Key::Space) {
            self.toggle_single();
        }
        let looks = [(Key::Num0, Look::Iso), (Key::Num1, Look::Front)];
        let looks = looks.into_iter().chain([(Key::Num2, Look::Top), (Key::Num3, Look::Right)]);
        for (key, look) in looks {
            if pressed(key) {
                self.set_look(look);
            }
        }
    }

    fn top(&self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("top").exact_height(24.0).frame(bar_frame()).show(ctx, |ui| {
            let rect = ui.max_rect();
            let p = ui.painter();
            // A ring, for the name.
            let mark = Pos2::new(rect.left() + 7.0, rect.center().y);
            p.circle_stroke(mark, 5.0, Stroke::new(2.0_f32, MARK));
            let name = Pos2::new(mark.x + 13.0, rect.center().y);
            let named = p.text(name, Align2::LEFT_CENTER, "Ringwright", text(), INK);
            let title = if self.model.title.is_empty() { "untitled" } else { &self.model.title };
            let at = Pos2::new(named.right() + 14.0, rect.center().y);
            p.text(at, Align2::LEFT_CENTER, title, text(), FAINT);
            p.text(rect.right_center(), Align2::RIGHT_CENTER, &self.file, text(), FAINT);
        });
    }

    fn bottom(&self, ctx: &egui::Context) {
        let bar = egui::TopBottomPanel::bottom("status").exact_height(22.0).frame(bar_frame());
        bar.show(ctx, |ui| {
            let rect = ui.max_rect();
            let p = ui.painter();
            p.text(rect.left_center(), Align2::LEFT_CENTER, &self.status, text(), INK);
            let hint = "click pick    drag turn / slide    right-drag slide    scroll zoom    \
                        space one view    f frame    c copy name";
            p.text(rect.right_center(), Align2::RIGHT_CENTER, hint, text(), FAINT);
        });
    }

    fn left(&mut self, ctx: &egui::Context) {
        let side = egui::SidePanel::left("left").exact_width(LEFT_WIDTH).resizable(false);
        side.frame(panel()).show(ctx, |ui| {
            let full = ui.available_width();
            let half = (full - 2.0) / 2.0;
            heading(ui, "View");
            let now = self.views[self.active].look;
            for pair in [[Look::Top, Look::Front], [Look::Right, Look::Iso]] {
                ui.horizontal(|ui| {
                    for look in pair {
                        if button(ui, look.name(), now == look, half) {
                            self.set_look(look);
                        }
                    }
                });
            }
            ui.horizontal(|ui| {
                if button(ui, "Frame", false, half) {
                    self.fit(self.active);
                }
                if button(ui, "Frame All", false, half) {
                    self.fit_all = true;
                }
            });
            if button(ui, "One View", self.single.is_some(), full) {
                self.toggle_single();
            }
            self.display(ui, full, half);
        });
    }

    fn display(&mut self, ui: &mut Ui, full: f32, half: f32) {
        heading(ui, "Display");
        let view = &mut self.views[self.active];
        for shade in [Shade::Shaded, Shade::Hidden, Shade::Wire] {
            if button(ui, shade.name(), view.shade == shade, full) {
                view.shade = shade;
            }
        }
        ui.horizontal(|ui| {
            if button(ui, "Edges", view.edges, half) {
                view.edges = !view.edges;
            }
            if button(ui, "Grid", view.grid, half) {
                view.grid = !view.grid;
            }
        });
        if button(ui, "Parallel", view.camera.parallel, full) {
            view.camera.parallel = !view.camera.parallel;
        }
        heading(ui, "Acting On");
        let letter = LETTERS[self.active];
        field(ui, "View", &format!("{letter}  {}", self.views[self.active].look.name()));
    }

    fn right(&mut self, ctx: &egui::Context) {
        let side = egui::SidePanel::right("right").exact_width(RIGHT_WIDTH).resizable(false);
        side.frame(panel()).show(ctx, |ui| {
            // In a short window the readouts are taller than the panel: they scroll, so that
            // the last of them can always be reached.
            let all = egui::ScrollArea::vertical().auto_shrink([false, false]);
            let shown = all.show(ui, |ui| self.readouts(ui));
            self.right_reach =
                [shown.content_size.y, shown.inner_rect.height(), shown.state.offset.y];
        });
    }

    fn readouts(&mut self, ui: &mut Ui) {
        if let Some(edit) = &mut self.edit {
            heading(ui, "Edit Dimension");
            edit.panel(ui);
        }
        let m = &self.model;
        heading(ui, "Scene");
        field(ui, "Body", &m.title);
        field(ui, "Triangles", &m.triangles.to_string());
        field(ui, "Edges", &m.edges.to_string());
        self.face(ui);
        let m = &self.model;
        heading(ui, "Extent");
        let size = sub(m.high, m.low);
        for (axis, name) in ["X", "Y", "Z"].iter().enumerate() {
            field(ui, &format!("Size {name}"), &format!("{:.3}", size[axis]));
        }
        for (axis, name) in ["X", "Y", "Z"].iter().enumerate() {
            field(ui, name, &format!("{:.2} .. {:.2}", m.low[axis], m.high[axis]));
        }
        heading(ui, "Camera");
        let camera = &self.views[self.active].camera;
        field(ui, "Turn", &format!("{:.1}", camera.yaw.to_degrees()));
        field(ui, "Tilt", &format!("{:.1}", camera.pitch.to_degrees()));
        field(ui, "Distance", &format!("{:.2}", camera.distance));
        let kind = if camera.parallel { "parallel" } else { "perspective" };
        field(ui, "Lens", kind);
        heading(ui, "Grid");
        field(ui, "Spacing", &format!("{}", grid_step(m.radius)));
        heading(ui, "File");
        field(ui, "Follows", if self.edit.is_some() { "off" } else { "on" });
        field(ui, "Reloads", &self.reloads.to_string());
    }

    /// The strip over a view: its letter, its name, and how it is drawn.
    /// Clicking the letter shows that view alone; clicking the rest steps
    /// through the ways of drawing.
    fn bar(&mut self, ui: &mut Ui, at: usize, rect: Rect) {
        let active = at == self.active;
        ui.painter().rect_filled(rect, 0.0, if active { BAR_ACTIVE } else { BAR });
        let tab = Rect::from_min_size(rect.min, Vec2::new(26.0, rect.height()));
        let pill = tab.shrink2(Vec2::new(4.0, 3.0));
        ui.painter().rect_filled(pill, ROUND, if active { FACE_ON } else { FACE });
        let ink = if active { Color32::WHITE } else { INK };
        ui.painter().text(pill.center(), Align2::CENTER_CENTER, LETTERS[at], text(), ink);
        let view = &self.views[at];
        let name = Pos2::new(tab.right() + 4.0, rect.center().y);
        ui.painter().text(name, Align2::LEFT_CENTER, view.look.name(), text(), INK);
        let mode = rect.right_center() - Vec2::new(8.0, 0.0);
        ui.painter().text(mode, Align2::RIGHT_CENTER, view.shade.name(), text(), FAINT);
        if ui.interact(tab, ui.id().with(("tab", at)), Sense::click()).clicked() {
            self.active = at;
            self.toggle_single();
        }
        let rest = Rect::from_min_max(Pos2::new(tab.right(), rect.top()), rect.max);
        if ui.interact(rest, ui.id().with(("mode", at)), Sense::click()).clicked() {
            self.active = at;
            self.views[at].shade = match self.views[at].shade {
                Shade::Shaded => Shade::Hidden,
                Shade::Hidden => Shade::Wire,
                Shade::Wire => Shade::Shaded,
            };
        }
    }

    /// One view: its strip, and the part of the window the body is drawn in.
    fn pane(&mut self, ui: &mut Ui, at: usize, rect: Rect) {
        // The body is drawn under this layer, so only the frame is painted.
        let frame = Stroke::new(SPLIT / 2.0, GAP);
        ui.painter().rect_stroke(rect, 0.0, frame, egui::StrokeKind::Outside);
        let (bar, body) = rect.split_top_bottom_at_y(rect.top() + BAR_HEIGHT);
        self.bar(ui, at, bar);
        let response = ui.interact(body, ui.id().with(("view", at)), Sense::click_and_drag());
        if response.hovered() || response.dragged() {
            self.active = at;
        }
        let view = &mut self.views[at];
        let moved = response.drag_delta();
        let slide = response.dragged_by(egui::PointerButton::Secondary)
            || response.dragged_by(egui::PointerButton::Middle)
            || (response.dragged_by(egui::PointerButton::Primary) && view.square_on());
        if slide {
            view.camera.pan(moved.x, moved.y, body.height());
        } else if response.dragged_by(egui::PointerButton::Primary) {
            view.camera.orbit(moved.x, moved.y);
        }
        if response.hovered() {
            let scrolled = ui.input(|i| i.smooth_scroll_delta.y);
            if scrolled != 0.0 {
                view.camera.zoom(scrolled / SCROLL_PER_NOTCH, self.model.radius);
            }
        }
        if response.clicked() {
            if let Some(place) = response.interact_pointer_pos() {
                self.pick(at, place, body.shrink(1.0));
            }
        }
        let edge = if at == self.active { FACE_ON } else { GAP };
        ui.painter().rect_stroke(body, 0.0, Stroke::new(1.0_f32, edge), egui::StrokeKind::Inside);
        let per_point = ui.ctx().pixels_per_point();
        let inner = body.shrink(1.0);
        self.rects[at] = [inner.left(), inner.top(), inner.width(), inner.height()]
            .map(|points| pixels(points, per_point));
        self.aspects[at] = inner.width().max(1.0) / inner.height().max(1.0);
    }

    fn views(&mut self, ui: &mut Ui) {
        let area = ui.available_rect_before_wrap();
        match self.single {
            Some(at) => self.pane(ui, at, area),
            None => {
                let (top, bottom) = area.split_top_bottom_at_fraction(0.5);
                for (row, first) in [(top, 0), (bottom, 2)] {
                    let (left, right) = row.split_left_right_at_fraction(0.5);
                    self.pane(ui, first, left.shrink(SPLIT / 2.0));
                    self.pane(ui, first + 1, right.shrink(SPLIT / 2.0));
                }
            }
        }
        if self.fit_all {
            self.fit_all = false;
            for at in 0..self.views.len() {
                self.fit(at);
            }
        }
    }

    /// Lays out one frame of the editor and takes what the pointer and keys
    /// did since the last.
    pub fn ui(&mut self, ctx: &egui::Context) {
        self.rects = [[0; 4]; 4];
        if !ctx.wants_keyboard_input() {
            self.keys(ctx);
        }
        self.top(ctx);
        self.bottom(ctx);
        self.left(ctx);
        self.right(ctx);
        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| self.views(ui));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{build, tests::block};

    /// Lays out one frame in a window of 1320 by 860 points.
    fn frame(editor: &mut Editor, events: Vec<egui::Event>) {
        let ctx = egui::Context::default();
        style(&ctx);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1320.0, 860.0));
        for events in [Vec::new(), events] {
            let input = egui::RawInput { screen_rect: Some(screen), events, ..Default::default() };
            drop(ctx.run(input, |ctx| editor.ui(ctx)));
        }
    }

    fn editor() -> Editor {
        let model = build(&block([4.0, 2.0, 1.0], true));
        Editor::new(model, "block.rwv".into(), Look::Iso, true, false)
    }

    fn key(key: egui::Key) -> egui::Event {
        let modifiers = egui::Modifiers::NONE;
        egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }
    }

    #[test]
    fn four_views_share_the_space_between_the_panels_without_overlapping() {
        let mut e = editor();
        frame(&mut e, Vec::new());
        let names: Vec<&str> = e.views.iter().map(|v| v.look.name()).collect();
        assert_eq!(names, ["Top", "User", "Front", "Right"]);
        assert!(!e.fit_all, "the views were fitted once their sizes were known");
        for (i, a) in e.rects.iter().enumerate() {
            assert!(a[2] > 300 && a[3] > 300, "view {i} is {a:?}");
            assert!(a[0] >= 132 && a[0] + a[2] <= 1320 - 184 && a[1] >= 24 && a[1] + a[3] <= 838);
            for b in &e.rects[i + 1..] {
                let apart = a[0] + a[2] <= b[0] || b[0] + b[2] <= a[0];
                let stacked = a[1] + a[3] <= b[1] || b[1] + b[3] <= a[1];
                assert!(apart || stacked, "{a:?} overlaps {b:?}");
            }
        }
        // Only the user view is in perspective; the others are square on.
        let parallel: Vec<bool> = e.views.iter().map(|v| v.camera.parallel).collect();
        assert_eq!(parallel, [true, false, true, true]);
    }

    fn pointer(pressed: bool, pos: Pos2) -> egui::Event {
        let (button, modifiers) = (egui::PointerButton::Primary, egui::Modifiers::NONE);
        egui::Event::PointerButton { pos, button, pressed, modifiers }
    }

    #[test]
    fn a_click_in_a_view_picks_the_face_under_it() {
        let mut e = editor();
        frame(&mut e, Vec::new());
        // The middle of view A looks straight down on the top of the block,
        // which `block` makes its second face.
        let [x, y, w, h] = e.rects[0].map(|v| v as f32);
        let middle = Pos2::new(x + w / 2.0, y + h / 2.0);
        let click = |at| vec![egui::Event::PointerMoved(at), pointer(true, at), pointer(false, at)];
        frame(&mut e, click(middle));
        let hit = e.picked.expect("the click met the block");
        assert_eq!(hit.face, Some(1));
        assert!((hit.point[2] - 1.0).abs() < 1e-4, "on the top, at {:?}", hit.point);
        assert_eq!(e.picked_name(), Some(r#"{"feature":"block","role":"side","index":1}"#));
        assert!(e.pick_changed && e.status.starts_with("Picked {"));
        // A click on the ground beside it picks nothing.
        frame(&mut e, click(Pos2::new(x + 6.0, y + 6.0)));
        assert_eq!((e.picked, e.picked_name()), (None, None));
    }

    #[test]
    fn readouts_too_tall_for_a_short_window_can_be_scrolled_to() {
        let mut e = editor();
        let ctx = egui::Context::default();
        style(&ctx);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1320.0, 480.0));
        let mut run = |events: Vec<egui::Event>| {
            let input = egui::RawInput { screen_rect: Some(screen), events, ..Default::default() };
            drop(ctx.run(input, |ctx| e.ui(ctx)));
            e.right_reach
        };
        let [all, shown, down] = run(Vec::new());
        assert!(all > shown + 50.0 && down == 0.0, "{all} of readouts in {shown} of panel");
        // The wheel, over the right panel, brings the rest into view.
        let over = Pos2::new(1320.0 - RIGHT_WIDTH / 2.0, 240.0);
        let wheel = egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: Vec2::new(0.0, -4000.0),
            modifiers: egui::Modifiers::NONE,
        };
        run(vec![egui::Event::PointerMoved(over), wheel]);
        let [all, shown, down] = run(Vec::new());
        assert!((down - (all - shown)).abs() < 1.0, "scrolled {down} of {}", all - shown);
    }

    #[test]
    fn keys_act_on_the_active_view() {
        let mut e = editor();
        frame(&mut e, vec![key(egui::Key::Space)]);
        assert_eq!(e.single, Some(1));
        frame(&mut e, Vec::new());
        let shown: Vec<bool> = e.rects.iter().map(|r| r[2] > 0).collect();
        assert_eq!(shown, [false, true, false, false], "one view fills the space");
        assert!(e.rects[1][2] > 900);
        frame(&mut e, vec![key(egui::Key::Num2), key(egui::Key::G), key(egui::Key::E)]);
        let view = &e.views[1];
        assert_eq!((view.look, view.grid, view.edges), (Look::Top, false, false));
        assert!(view.camera.parallel && view.square_on());
        frame(&mut e, vec![key(egui::Key::Q)]);
        assert!(e.quit);
    }
}
