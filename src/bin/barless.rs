//! The window: a list of videos, the options, one button.
#![cfg_attr(windows, windows_subsystem = "windows")]

use barless::clock;
use barless::engine::{self, Mode, Plan, Settings};
use barless::ff::{self, Tools};
use eframe::egui::{self, Color32, CornerRadius, Frame, Margin, RichText, Stroke, Vec2};
use std::path::{Path, PathBuf};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};

const BG: Color32 = Color32::from_rgb(20, 21, 24);
const PANEL: Color32 = Color32::from_rgb(27, 28, 32);
const ROW: Color32 = Color32::from_rgb(34, 36, 41);
const ROW_ON: Color32 = Color32::from_rgb(43, 47, 56);
const LINE: Color32 = Color32::from_rgb(50, 53, 60);
const TEXT: Color32 = Color32::from_rgb(228, 230, 235);
const DIM: Color32 = Color32::from_rgb(150, 155, 166);
const ACCENT: Color32 = Color32::from_rgb(92, 142, 240);
const GOOD: Color32 = Color32::from_rgb(110, 190, 140);
const BAD: Color32 = Color32::from_rgb(232, 122, 112);

/// What to do when the picture changes shape.
#[derive(Clone, Copy, PartialEq)]
enum OnChange {
    Fit,
    Split,
    Crop,
}

impl OnChange {
    const ALL: [(OnChange, &'static str, &'static str); 3] = [
        (OnChange::Fit, "Fit", "One file. Parts that stick out are shrunk to fit inside."),
        (OnChange::Split, "Split", "One file per shape, each cropped to its own picture."),
        (OnChange::Crop, "Crop", "One file. Parts that stick out lose their edges."),
    ];
    fn mode(self) -> Mode {
        match self {
            OnChange::Fit => Mode::Fit,
            OnChange::Split => Mode::Split,
            OnChange::Crop => Mode::Crop,
        }
    }
}

#[derive(Clone)]
enum State {
    Waiting,
    Working(String, Option<f32>),
    /// Looked at, nothing written.
    Looked,
    Saved(Vec<PathBuf>, String),
    Nothing(String),
    Failed(String),
}

type Skips = Arc<Mutex<HashSet<u64>>>;

struct Preview {
    size: [usize; 2],
    rgb: Vec<u8>,
    /// Crop as parts of the picture: left, top, right, bottom.
    crop: [f32; 4],
}

struct Item {
    id: u64,
    path: PathBuf,
    state: State,
    /// "1920x1080 to 608x1080" and one line per shape.
    summary: String,
    shapes: Vec<String>,
    notes: Vec<String>,
    preview: Option<(egui::TextureHandle, [f32; 4])>,
}

enum Msg {
    State(u64, State),
    Plan(u64, String, Vec<String>, Option<Preview>),
    Note(u64, String),
    Done,
}

struct App {
    tools: Option<Arc<Tools>>,
    items: Vec<Item>,
    selected: Option<u64>,
    next: u64,
    set: Settings,
    on_change: OnChange,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    stop: Arc<AtomicBool>,
    /// Videos the worker should not start on, or stop working on.
    skip: Skips,
    busy: bool,
}

struct Report {
    id: u64,
    tx: Sender<Msg>,
    ctx: egui::Context,
    stop: Arc<AtomicBool>,
    skip: Skips,
}

impl ff::Watch for Report {
    fn progress(&self, step: &str, part: Option<f64>) {
        let _ = self.tx.send(Msg::State(self.id, State::Working(step.into(), part.map(|p| p as f32))));
        self.ctx.request_repaint();
    }
    fn note(&self, text: &str) {
        let _ = self.tx.send(Msg::Note(self.id, text.into()));
        self.ctx.request_repaint();
    }
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed) || self.skip.lock().unwrap().contains(&self.id)
    }
}

fn describe(plan: &Plan) -> (String, Vec<String>) {
    let size = plan.dims(plan.p.w, plan.p.h);
    let summary = if plan.nothing_to_do() {
        format!("{size}, no bars")
    } else if plan.full() {
        format!("{size}, bars in some parts only")
    } else {
        format!("{size} to {}", plan.dims(plan.main.w(), plan.main.h()))
    };
    let shapes = if plan.spans.len() < 2 {
        vec![]
    } else {
        plan.spans
            .iter()
            .map(|s| {
                let (a, b) = plan.times(s);
                format!("{} to {}    {}", clock(a), clock(b), plan.dims(s.area.w(), s.area.h()))
            })
            .collect()
    };
    (summary, shapes)
}

fn preview(t: &Tools, path: &Path, plan: &Plan) -> Option<Preview> {
    let (w, h) = (plan.p.w as f32, plan.p.h as f32);
    let k = (640.0 / w).min(360.0 / h).min(1.0);
    let size = [((w * k) as usize).max(2), ((h * k) as usize).max(2)];
    // A moment that shows the main shape, away from its edges.
    let at = plan
        .spans
        .iter()
        .filter(|s| s.area.w().abs_diff(plan.main.w()) < 32 && s.area.h().abs_diff(plan.main.h()) < 32)
        .map(|s| plan.times(s))
        .max_by(|a, b| (a.1 - a.0).total_cmp(&(b.1 - b.0)))
        .map_or(plan.p.dur / 2.0, |(a, b)| (a + b) / 2.0);
    let rgb = t.picture(path, at, size[0], size[1]).ok()?;
    let m = plan.main;
    Some(Preview { size, rgb, crop: [m.l as f32 / w, m.t as f32 / h, m.r as f32 / w, m.b as f32 / h] })
}

/// Go through the list on a thread of its own, one video at a time.
fn work(jobs: Vec<(u64, PathBuf)>, t: Arc<Tools>, set: Settings, mode: Option<Mode>, tx: Sender<Msg>, ctx: egui::Context, stop: Arc<AtomicBool>, skip: Skips) {
    std::thread::spawn(move || {
        for (id, path) in jobs {
            let report = Report { id, tx: tx.clone(), ctx: ctx.clone(), stop: stop.clone(), skip: skip.clone() };
            if ff::Watch::stopped(&report) {
                let _ = tx.send(Msg::State(id, State::Waiting));
                continue;
            }
            ff::watch(Box::new(report));
            let _ = tx.send(Msg::State(id, State::Working("Opening".into(), None)));
            let one = || -> ff::Res<State> {
                let near = set.out.clone().filter(|d| mode.is_some() && std::fs::create_dir_all(d).is_ok());
                let plan = engine::analyze(&t, &path, &set, near.as_deref())?;
                let (summary, shapes) = describe(&plan);
                let _ = tx.send(Msg::Plan(id, summary, shapes, preview(&t, &path, &plan)));
                if plan.nothing_to_do() {
                    return Ok(State::Nothing("No bars found".into()));
                }
                let Some(mode) = mode else { return Ok(State::Looked) };
                if plan.full() && mode != Mode::Split {
                    return Ok(State::Nothing("Only parts of it have bars. Choose Split to crop those".into()));
                }
                let mut set = set.clone();
                if plan.lossless_possible() && !set.lossless {
                    // "Encode again" is for formats that need it, not for all.
                    set.reencode = false;
                }
                if !plan.lossless_possible() && !set.reencode {
                    return Err(format!("{} can only be cropped by encoding it again. Allow that under Quality", plan.p.codec.to_uppercase()));
                }
                let mode = if set.reencode && mode == Mode::Split && plan.spans.len() > 1 {
                    let _ = tx.send(Msg::Note(id, "Split only works without encoding again, so this one was made with Fit.".into()));
                    Mode::Fit
                } else {
                    mode
                };
                if plan.full() && mode != Mode::Split {
                    return Ok(State::Nothing("Only parts of it have bars, and this format cannot be split".into()));
                }
                let (files, how) = engine::run(&t, &plan, &set, mode)?;
                Ok(State::Saved(files, how))
            };
            let end = std::panic::catch_unwind(std::panic::AssertUnwindSafe(one)).unwrap_or_else(|_| Err("something went wrong inside barless".into()));
            let end = end.unwrap_or_else(|e| if e == ff::STOPPED { State::Waiting } else { State::Failed(e) });
            let _ = tx.send(Msg::State(id, end));
            ctx.request_repaint();
        }
        let _ = tx.send(Msg::Done);
        ctx.request_repaint();
    });
}

impl App {
    fn new(cc: &eframe::CreationContext, files: Vec<PathBuf>) -> App {
        style(&cc.egui_ctx);
        let (tx, rx) = channel();
        let mut app = App {
            tools: ff::find_tools().map(Arc::new),
            items: vec![],
            selected: None,
            next: 1,
            set: Settings { reencode: true, ..Default::default() },
            on_change: OnChange::Split,
            tx,
            rx,
            stop: Default::default(),
            skip: Default::default(),
            busy: false,
        };
        app.add(files);
        app
    }

    fn add(&mut self, files: Vec<PathBuf>) {
        for path in engine::expand(files) {
            if self.items.iter().any(|i| i.path == path) {
                continue;
            }
            let id = self.next;
            self.next += 1;
            self.items.push(Item { id, path, state: State::Waiting, summary: String::new(), shapes: vec![], notes: vec![], preview: None });
            self.selected.get_or_insert(id);
        }
    }

    fn start(&mut self, ctx: &egui::Context, write: bool, only: Option<u64>) {
        let Some(t) = self.tools.clone() else { return };
        let jobs: Vec<(u64, PathBuf)> = self
            .items
            .iter()
            .filter(|i| match only {
                Some(id) => i.id == id,
                None => matches!(i.state, State::Waiting | State::Looked) || (write && matches!(i.state, State::Failed(_))),
            })
            .map(|i| (i.id, i.path.clone()))
            .collect();
        if jobs.is_empty() || self.busy {
            return;
        }
        for i in self.items.iter_mut().filter(|i| jobs.iter().any(|j| j.0 == i.id)) {
            i.notes.clear();
            i.state = State::Waiting;
        }
        self.stop.store(false, Ordering::Relaxed);
        self.skip.lock().unwrap().clear();
        self.busy = true;
        let mode = write.then(|| self.on_change.mode());
        work(jobs, t, self.set.clone(), mode, self.tx.clone(), ctx.clone(), self.stop.clone(), self.skip.clone());
    }

    fn receive(&mut self, ctx: &egui::Context) {
        while let Ok(m) = self.rx.try_recv() {
            let item = |items: &mut Vec<Item>, id: u64| items.iter().position(|i| i.id == id);
            match m {
                Msg::Done => self.busy = false,
                Msg::State(id, s) => {
                    if let Some(i) = item(&mut self.items, id) {
                        self.items[i].state = s;
                    }
                }
                Msg::Note(id, s) => {
                    if let Some(i) = item(&mut self.items, id) {
                        self.items[i].notes.push(s);
                    }
                }
                Msg::Plan(id, summary, shapes, pre) => {
                    if let Some(i) = item(&mut self.items, id) {
                        self.items[i].summary = summary;
                        self.items[i].shapes = shapes;
                        self.items[i].preview = pre.map(|p| {
                            let img = egui::ColorImage::from_rgb(p.size, &p.rgb);
                            (ctx.load_texture(format!("p{id}"), img, Default::default()), p.crop)
                        });
                    }
                }
            }
        }
    }

    fn options(&mut self, ui: &mut egui::Ui) {
        heading(ui, "When the picture changes shape");
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let w = (ui.available_width() - 12.0) / 3.0;
            for (v, name, _) in OnChange::ALL {
                let on = self.on_change == v;
                let b = egui::Button::new(RichText::new(name).color(if on { Color32::WHITE } else { TEXT }))
                    .fill(if on { ACCENT } else { ROW })
                    .min_size(Vec2::new(w, 30.0));
                if ui.add(b).clicked() {
                    self.on_change = v;
                }
            }
        });
        let about = OnChange::ALL.iter().find(|x| x.0 == self.on_change).unwrap().2;
        hint(ui, about);
        if self.on_change == OnChange::Split {
            check(ui, &mut self.set.exact, "Cut on the exact frame", "Encodes a few seconds around each cut. Off: nothing is encoded, but cuts can be seconds away.");
        }

        heading(ui, "Finding the picture");
        check(ui, &mut self.set.ignore, "Ignore things on the bars", "Crops to the main picture even when a title bar, call buttons or the mouse show up on the bars.");
        check(ui, &mut self.set.thorough, "Look extra closely", "Slower. Finds changes shorter than two seconds.");
        slider(ui, "Uneven bars", &mut self.set.tol, 0..=60, "Raise it if noisy or slightly shaded bars are left over.");
        slider(ui, "Shave off more", &mut self.set.trim, 0..=100, "Extra pixels to remove on every side that has a bar.");

        heading(ui, "Quality");
        check(ui, &mut self.set.reencode, "Encode again if the format needs it", "H.264 and HEVC never need it. VP9, AV1 and others do.");
        if !self.set.reencode {
            self.set.lossless = false;
        }
        ui.add_enabled_ui(self.set.reencode, |ui| {
            check(ui, &mut self.set.lossless, "Encode everything, mathematically lossless", "Really removes the bars instead of hiding them. Very large files.");
        });

        heading(ui, "Save to");
        ui.horizontal(|ui| {
            let name = match &self.set.out {
                None => "Next to each video".to_string(),
                Some(d) => d.display().to_string(),
            };
            if ui.button("Choose folder").clicked() {
                if let Some(d) = rfd::FileDialog::new().pick_folder() {
                    self.set.out = Some(d);
                }
            }
            if self.set.out.is_some() && ui.button("Reset").clicked() {
                self.set.out = None;
            }
            ui.add(egui::Label::new(RichText::new(name).color(DIM)).truncate());
        });
        hint(ui, "Originals are never changed or overwritten.");
    }

    fn list(&mut self, ui: &mut egui::Ui) {
        let mut remove = None;
        for n in 0..self.items.len() {
            let i = &self.items[n];
            let on = self.selected == Some(i.id);
            let r = Frame::new().fill(if on { ROW_ON } else { ROW }).corner_radius(8).inner_margin(Margin::symmetric(12, 9)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(ui.available_width() - 74.0);
                        ui.spacing_mut().item_spacing.y = 3.0;
                        let name = i.path.file_name().unwrap_or_default().to_string_lossy();
                        ui.add(egui::Label::new(RichText::new(name).color(TEXT)).truncate().selectable(false));
                        let (text, color) = status(i);
                        ui.add(egui::Label::new(RichText::new(text).color(color).size(12.5)).truncate().selectable(false));
                        if let State::Working(_, part) = &i.state {
                            bar(ui, *part);
                        }
                    });
                    let working = matches!(i.state, State::Working(..));
                    if ui.add(egui::Button::new(RichText::new(if working { "Skip" } else { "Remove" }).color(DIM).size(12.5)).frame(false)).clicked() {
                        if working {
                            self.skip.lock().unwrap().insert(i.id);
                        } else {
                            remove = Some(i.id);
                        }
                    }
                });
            });
            // Behind the button, so that keeps its own clicks.
            if ui.interact(r.response.rect, ui.scope_id().with(i.id), egui::Sense::hover()).hovered() && ui.input(|x| x.pointer.primary_clicked()) {
                self.selected = Some(i.id);
            }
            ui.add_space(6.0);
        }
        if let Some(id) = remove {
            // Already handed to the worker? Then it must not start on it.
            self.skip.lock().unwrap().insert(id);
            self.items.retain(|i| i.id != id);
            if self.selected == Some(id) {
                self.selected = self.items.first().map(|i| i.id);
            }
        }
    }

    fn details(&mut self, ui: &mut egui::Ui) {
        let Some(i) = self.items.iter().find(|i| Some(i.id) == self.selected) else { return };
        if let Some((tex, c)) = &i.preview {
            let size = tex.resolution_vec2();
            let k = (ui.available_width() / size.x).min(220.0 / size.y);
            let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), size.y * k), egui::Sense::hover());
            let img = egui::Rect::from_center_size(rect.center(), size * k);
            let p = ui.painter();
            p.image(tex.id(), img, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
            let at = |x: f32, y: f32| img.min + Vec2::new(img.width() * x, img.height() * y);
            let keep = egui::Rect::from_min_max(at(c[0], c[1]), at(c[2], c[3]));
            for cut in [
                egui::Rect::from_min_max(img.min, egui::pos2(img.max.x, keep.min.y)),
                egui::Rect::from_min_max(egui::pos2(img.min.x, keep.max.y), img.max),
                egui::Rect::from_min_max(egui::pos2(img.min.x, keep.min.y), egui::pos2(keep.min.x, keep.max.y)),
                egui::Rect::from_min_max(egui::pos2(keep.max.x, keep.min.y), egui::pos2(img.max.x, keep.max.y)),
            ] {
                p.rect_filled(cut, CornerRadius::ZERO, Color32::from_rgba_unmultiplied(92, 142, 240, 45));
            }
            p.rect_stroke(keep, CornerRadius::ZERO, Stroke::new(2.0, ACCENT), egui::StrokeKind::Inside);
            ui.add_space(6.0);
        }
        if !i.summary.is_empty() {
            ui.label(RichText::new(&i.summary).color(TEXT));
        }
        if !i.shapes.is_empty() {
            ui.label(RichText::new(format!("{} parts with their own shape", i.shapes.len())).color(DIM));
            egui::ScrollArea::vertical().id_salt("shapes").max_height(90.0).show(ui, |ui| {
                for s in &i.shapes {
                    ui.label(RichText::new(s).color(DIM).size(12.5));
                }
            });
        }
        for n in &i.notes {
            ui.label(RichText::new(n).color(DIM).size(12.5));
        }
        let again = match &i.state {
            State::Failed(e) => {
                ui.label(RichText::new(e).color(BAD));
                true
            }
            State::Saved(files, how) => {
                ui.label(RichText::new(how).color(GOOD));
                if ui.button("Show in folder").clicked() {
                    show_in_folder(&files[0]);
                }
                true
            }
            State::Nothing(_) => true,
            _ => false,
        };
        let id = i.id;
        if again && !self.busy && ui.button("Do again with these options").clicked() {
            let ctx = ui.ctx().clone();
            self.start(&ctx, true, Some(id));
        }
    }
}

fn status(i: &Item) -> (String, Color32) {
    match &i.state {
        State::Waiting => ("Waiting".into(), DIM),
        State::Working(s, Some(p)) => (format!("{s}  {:.0}%", p * 100.0), ACCENT),
        State::Working(s, None) => (s.clone(), ACCENT),
        State::Looked => (i.summary.clone(), TEXT),
        State::Saved(f, _) if f.len() > 1 => (format!("Saved {} files", f.len()), GOOD),
        State::Saved(f, _) => (format!("Saved {}", f[0].file_name().unwrap_or_default().to_string_lossy()), GOOD),
        State::Nothing(s) => (s.clone(), DIM),
        State::Failed(e) => (e.clone(), BAD),
    }
}

fn show_in_folder(f: &Path) {
    let dir = f.parent().unwrap_or(Path::new("."));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = dir;
        let _ = std::process::Command::new("explorer").raw_arg(format!("/select,\"{}\"", f.display().to_string().replace('/', "\\"))).spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = dir;
        let _ = std::process::Command::new("open").arg("-R").arg(f).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    let _ = std::process::Command::new("xdg-open").arg(dir).spawn();
}

fn heading(ui: &mut egui::Ui, text: &str) {
    ui.add_space(12.0);
    ui.label(RichText::new(text).color(TEXT).strong().size(14.0));
    ui.add_space(3.0);
}

fn hint(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).color(DIM).size(12.0));
}

fn check(ui: &mut egui::Ui, on: &mut bool, label: &str, about: &str) {
    ui.checkbox(on, label);
    ui.indent(label, |ui| hint(ui, about));
}

fn slider<N: egui::emath::Numeric>(ui: &mut egui::Ui, label: &str, v: &mut N, range: std::ops::RangeInclusive<N>, about: &str) {
    ui.horizontal(|ui| {
        ui.label(label);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.add(egui::Slider::new(v, range)));
    });
    hint(ui, about);
}

fn bar(ui: &mut egui::Ui, part: Option<f32>) {
    let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 4.0), egui::Sense::hover());
    ui.painter().rect_filled(r, 2, LINE);
    if let Some(p) = part {
        ui.painter().rect_filled(egui::Rect::from_min_size(r.min, Vec2::new(r.width() * p, 4.0)), 2, ACCENT);
    }
}

fn style(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|s| {
        s.spacing.item_spacing = Vec2::new(8.0, 6.0);
        s.spacing.button_padding = Vec2::new(12.0, 6.0);
        s.spacing.slider_width = 120.0;
        s.interaction.selectable_labels = false;
        let v = &mut s.visuals;
        v.panel_fill = BG;
        v.window_fill = PANEL;
        v.extreme_bg_color = LINE;
        v.override_text_color = Some(TEXT);
        v.selection.bg_fill = ACCENT;
        v.slider_trailing_fill = true;
        for (w, fill) in [
            (&mut v.widgets.inactive, ROW),
            (&mut v.widgets.hovered, ROW_ON),
            (&mut v.widgets.active, ROW_ON),
        ] {
            w.weak_bg_fill = fill;
            w.bg_fill = LINE;
            w.bg_stroke = Stroke::NONE;
            w.corner_radius = CornerRadius::same(6);
            w.expansion = 0.0;
        }
    });
    // The system's own font looks at home on Windows and macOS.
    let paths = ["C:\\Windows\\Fonts\\segoeui.ttf", "/System/Library/Fonts/SFNS.ttf", "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf"];
    if let Some(data) = paths.iter().find_map(|p| std::fs::read(p).ok()) {
        let mut f = egui::FontDefinitions::default();
        f.font_data.insert("system".into(), Arc::new(egui::FontData::from_owned(data)));
        f.families.get_mut(&egui::FontFamily::Proportional).unwrap().insert(0, "system".into());
        ctx.set_fonts(f);
    }
}

const NO_FFMPEG: &str = if cfg!(windows) {
    "winget install Gyan.FFmpeg"
} else if cfg!(target_os = "macos") {
    "brew install ffmpeg"
} else {
    "sudo apt install ffmpeg"
};

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.receive(&ctx);
        #[cfg(feature = "selftest")]
        ctx.request_repaint_after(std::time::Duration::from_millis(50));
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        self.add(dropped);
        let hover = ctx.input(|i| !i.raw.hovered_files.is_empty());

        egui::Panel::right("options").exact_size(330.0).resizable(false).frame(Frame::new().fill(PANEL).inner_margin(Margin::symmetric(18, 10))).show(ui, |ui| {
            egui::Panel::bottom("go").frame(Frame::new().inner_margin(Margin { top: 10, bottom: 6, ..Margin::ZERO })).show_separator_line(false).show(ui, |ui| {
                let ready = self.items.iter().filter(|i| matches!(i.state, State::Waiting | State::Looked | State::Failed(_))).count();
                if self.busy {
                    if ui.add_sized([ui.available_width(), 38.0], egui::Button::new("Stop")).clicked() {
                        self.stop.store(true, Ordering::Relaxed);
                    }
                    return;
                }
                ui.add_enabled_ui(ready > 0 && self.tools.is_some(), |ui| {
                    let text = match ready {
                        0 => "Crop".to_string(),
                        1 => "Crop 1 video".into(),
                        n => format!("Crop {n} videos"),
                    };
                    let b = egui::Button::new(RichText::new(text).color(Color32::WHITE).size(15.0)).fill(ACCENT);
                    if ui.add_sized([ui.available_width(), 38.0], b).clicked() {
                        self.start(&ctx, true, None);
                    }
                    if ui.add_sized([ui.available_width(), 30.0], egui::Button::new("Only look, save nothing")).clicked() {
                        self.start(&ctx, false, None);
                    }
                });
            });
            egui::ScrollArea::vertical().id_salt("options").auto_shrink(false).show(ui, |ui| {
                ui.add_enabled_ui(!self.busy, |ui| self.options(ui));
            });
        });

        egui::CentralPanel::default().frame(Frame::new().fill(BG).inner_margin(16)).show(ui, |ui| {
            if self.tools.is_none() {
                Frame::new().fill(ROW).corner_radius(8).inner_margin(12).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new("barless needs ffmpeg 6 or newer, which was not found.").color(BAD));
                    ui.label("Run this in a terminal, then press Check again. A newer ffmpeg and ffprobe placed next to barless also work.");
                    ui.horizontal(|ui| {
                        ui.monospace(NO_FFMPEG);
                        if ui.button("Copy").clicked() {
                            ctx.copy_text(NO_FFMPEG.into());
                        }
                        if ui.button("Check again").clicked() {
                            self.tools = ff::find_tools().map(Arc::new);
                        }
                    });
                });
                ui.add_space(8.0);
            }
            ui.horizontal(|ui| {
                if ui.button("Add videos").clicked() {
                    if let Some(f) = rfd::FileDialog::new().add_filter("Videos", engine::video_extensions()).pick_files() {
                        self.add(f);
                    }
                }
                if ui.button("Add folder").clicked() {
                    if let Some(d) = rfd::FileDialog::new().pick_folder() {
                        self.add(vec![d]);
                    }
                }
                let done = |i: &Item| matches!(i.state, State::Saved(..) | State::Nothing(_));
                if self.items.iter().any(done) && ui.button("Clear finished").clicked() {
                    self.items.retain(|i| !done(i));
                    self.selected = self.items.first().map(|i| i.id);
                }
            });
            ui.add_space(8.0);
            if self.items.is_empty() {
                let r = ui.available_rect_before_wrap();
                ui.painter().rect_stroke(r, 10, Stroke::new(1.5, if hover { ACCENT } else { LINE }), egui::StrokeKind::Inside);
                ui.painter().text(r.center() - Vec2::new(0.0, 12.0), egui::Align2::CENTER_CENTER, "Drop videos or folders here", egui::FontId::proportional(20.0), TEXT);
                ui.painter().text(r.center() + Vec2::new(0.0, 16.0), egui::Align2::CENTER_CENTER, "As many as you like", egui::FontId::proportional(13.5), DIM);
                return;
            }
            egui::Panel::bottom("details").frame(Frame::new().inner_margin(Margin { top: 10, ..Margin::ZERO })).resizable(false).show(ui, |ui| self.details(ui));
            egui::ScrollArea::vertical().id_salt("list").auto_shrink(false).show(ui, |ui| self.list(ui));
        });
        if hover && !self.items.is_empty() {
            let r = ctx.content_rect().shrink(4.0);
            ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("drop"))).rect_stroke(r, 8, Stroke::new(2.0, ACCENT), egui::StrokeKind::Inside);
        }
    }

    #[cfg(feature = "selftest")]
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        selftest::drive(ctx, raw, self.busy);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // Let the worker stop ffmpeg and tidy up its unfinished files.
        self.stop.store(true, Ordering::Relaxed);
        let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while self.busy && std::time::Instant::now() < end {
            if let Ok(Msg::Done) = self.rx.recv_timeout(std::time::Duration::from_millis(200)) {
                self.busy = false;
            }
        }
    }
}

/// Runs the window off-screen, clicks at given points and saves pictures of it.
/// BARLESS_CLICKS is "x,y x,y wait shot ...". Never part of a release.
#[cfg(feature = "selftest")]
mod selftest {
    use eframe::egui::{self, Event, PointerButton, ViewportCommand};
    use std::cell::RefCell;
    use std::time::{Duration, Instant};

    thread_local!(static STEPS: RefCell<(Vec<String>, Instant, usize)> = RefCell::new((
        std::env::var("BARLESS_CLICKS").unwrap_or_default().split_whitespace().map(String::from).collect(),
        Instant::now() + Duration::from_millis(800), 0)));

    pub fn drive(ctx: &egui::Context, raw: &mut egui::RawInput, busy: bool) {
        STEPS.with(|s| {
            let mut s = s.borrow_mut();
            if Instant::now() < s.1 {
                return;
            }
            s.1 = Instant::now() + Duration::from_millis(350);
            let Some(step) = s.0.first().cloned() else { return ctx.send_viewport_cmd(ViewportCommand::Close) };
            if step == "wait" && busy {
                return;
            }
            s.0.remove(0);
            if step == "shot" {
                s.2 += 1;
                let name = format!("{}{}.ppm", std::env::var("BARLESS_SHOTS").unwrap(), s.2);
                ctx.request_screenshot(move |image| {
                    let mut out = format!("P6 {} {} 255\n", image.resolution()[0], image.resolution()[1]).into_bytes();
                    out.extend(image.pixels().iter().flat_map(|p| [p.r(), p.g(), p.b()]));
                    std::fs::write(name, out).unwrap();
                });
            } else if let Some((x, y)) = step.split_once(',') {
                let y: f32 = y.parse().unwrap();
                // Below zero counts from the bottom, as screens differ in size.
                let pos = egui::pos2(x.parse().unwrap(), if y < 0.0 { ctx.content_rect().height() + y } else { y });
                raw.events.push(Event::PointerMoved(pos));
                for pressed in [true, false] {
                    raw.events.push(Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Default::default() });
                }
            }
        });
    }
}

fn main() -> eframe::Result {
    let files = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let view = egui::ViewportBuilder::default();
    #[cfg(feature = "selftest")]
    let view = view.with_position([std::env::var("BARLESS_X").map_or(-4000.0, |x| x.parse().unwrap()), 100.0]).with_active(false).with_taskbar(false).with_window_level(egui::WindowLevel::AlwaysOnBottom);
    let options = eframe::NativeOptions {
        viewport: view.with_inner_size([1000.0, 800.0]).with_min_inner_size([760.0, 520.0]).with_title("barless"),
        ..Default::default()
    };
    eframe::run_native("barless", options, Box::new(|cc| Ok(Box::new(App::new(cc, files)))))
}
