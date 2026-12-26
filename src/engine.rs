//! The whole job for one video: look at it, then crop it. Shared by the window
//! and the command line.
use crate::crop::{self, Change, Header, Job, Span};
use crate::detect::{Look, Rect};
use crate::ff::{Packet, Probe, Res, Tools};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Fit,
    Split,
    Crop,
}

#[derive(Clone, Debug)]
pub struct Settings {
    pub ignore: bool,
    /// Cut parts exactly where the shape changes, encoding a few seconds there.
    pub exact: bool,
    pub out: Option<PathBuf>,
    pub reencode: bool,
    pub lossless: bool,
    pub trim: usize,
    pub tol: u8,
    pub thorough: bool,
    pub rect: Option<Rect>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { ignore: false, exact: true, out: None, reencode: false, lossless: false, trim: 0, tol: 10, thorough: false, rect: None }
    }
}

pub struct Plan {
    original: PathBuf,
    /// Set for files that had to be copied into MKV first.
    copy: Option<crop::Temp>,
    pub p: Probe,
    packets: Vec<Packet>,
    hdr: Option<Header>,
    pub main: Rect,
    pub spans: Vec<Span>,
    pub changes: Vec<Change>,
}

impl Plan {
    /// Size as shown on screen.
    pub fn dims(&self, w: usize, h: usize) -> String {
        if self.p.rotated { format!("{h}x{w}") } else { format!("{w}x{h}") }
    }
    /// The main picture already fills the frame.
    pub fn full(&self) -> bool {
        (self.main.w(), self.main.h()) == (self.p.w, self.p.h)
    }
    pub fn lossless_possible(&self) -> bool {
        self.hdr.is_some()
    }
    pub fn nothing_to_do(&self) -> bool {
        self.full() && self.spans.len() < 2
    }
    /// Start and end of a part in seconds.
    pub fn times(&self, s: &Span) -> (f64, f64) {
        (self.p.secs(s.start) - self.p.start, s.end.map_or(self.p.dur, |e| self.p.secs(e) - self.p.start))
    }
}

pub fn analyze(t: &Tools, original: &Path, o: &Settings, keep_near: Option<&Path>) -> Res<Plan> {
    if !original.is_file() {
        return Err("no such file".into());
    }
    let mut p = t.probe(original)?;
    let mut copy = None;
    if !p.seekable {
        let c = crop::working_copy(t, original, &target(original, keep_near, false), p.dur)?;
        p = t.probe(&c.0)?;
        copy = Some(c);
    }
    let f = copy.as_ref().map_or(original, |c| c.0.as_path());
    let packets = t.packets(f)?;
    let hdr = crop::header(t, f, &p);
    let look = Look { tol: o.tol, ignore: o.ignore };
    let samples = crop::scan(t, f, &p, &packets, look, o.thorough)?;
    let (main, spans) = match o.rect {
        // Still looked through above: a change of resolution must not slip by.
        Some(r) if r.r <= p.w && r.b <= p.h => (r, vec![]),
        Some(_) => return Err(format!("--rect does not fit inside {}x{}", p.w, p.h)),
        None => {
            let second = p.tb.1 / p.tb.0.max(1);
            let lay = crate::detect::layout(&samples, p.w, p.h, o.ignore, second).ok_or("the video is blank from start to end")?;
            let spans = crop::spans(t, f, &p, &packets, &lay, look)?;
            (lay.main, spans)
        }
    };
    let changes = crop::changes(&spans, &main, &packets);
    let main = crop::snap(main, &p, hdr.as_ref(), if o.rect.is_some() { 0 } else { o.trim });
    if main.w() < 16 || main.h() < 16 {
        return Err("almost nothing would be left of the picture".into());
    }
    Ok(Plan { original: original.to_path_buf(), copy, p, packets, hdr, main, spans, changes })
}

/// The job for this plan, with cut points worked out when they are needed.
fn job<'a>(t: &'a Tools, plan: &'a Plan, o: &Settings, need_cuts: bool) -> Res<Job<'a>> {
    let src = plan.copy.as_ref().map_or(plan.original.as_path(), |c| c.0.as_path());
    let cuts = if need_cuts && plan.hdr.is_some() { crop::cuts(t, src, &plan.p, &plan.packets)? } else { Default::default() };
    Ok(Job { t, src, original: &plan.original, p: &plan.p, packets: &plan.packets, main: plan.main, hdr: plan.hdr, trim: o.trim, lossless: o.lossless, cuts })
}

/// Seconds that `fit` and `split` would encode again.
pub fn cost(t: &Tools, plan: &Plan, o: &Settings) -> Res<(f64, f64)> {
    let j = job(t, plan, o, true)?;
    let split = if o.exact { plan.spans.iter().map(|s| j.redone(&j.part_pieces(s))).sum() } else { 0.0 };
    Ok((j.redone(&j.fit_pieces(&plan.changes)), split))
}

/// Do it. Returns the files written and how they were made.
pub fn run(t: &Tools, plan: &Plan, o: &Settings, mode: Mode) -> Res<(Vec<PathBuf>, String)> {
    let reencode = o.reencode || plan.hdr.is_none();
    if plan.hdr.is_none() && !o.reencode {
        return Err(format!("{} video can only be cropped by encoding it again", plan.p.codec.to_uppercase()));
    }
    let mode = match mode {
        Mode::Fit if plan.changes.is_empty() => Mode::Crop,
        Mode::Split if plan.spans.len() < 2 => Mode::Crop,
        m => m,
    };
    if mode == Mode::Split && reencode {
        return Err("splitting only works without re-encoding; use fit or crop".into());
    }
    if mode != Mode::Split && plan.full() {
        return Err("nothing to crop: the main picture fills the frame".into());
    }
    if let Some(d) = &o.out {
        std::fs::create_dir_all(d).map_err(|e| format!("cannot create {}: {e}", d.display()))?;
    }
    let out = target(&plan.original, o.out.as_deref(), reencode);
    let j = job(t, plan, o, mode != Mode::Crop)?;
    let share = |secs: f64| {
        if secs < 0.05 { "lossless, checked".to_string() } else { format!("{secs:.1} s re-encoded, the rest untouched, checked") }
    };
    Ok(match (reencode, mode) {
        (true, m) => {
            let changes: &[Change] = if m == Mode::Fit { &plan.changes } else { &[] };
            j.reencode(changes, &out)?;
            let how = match (o.lossless, changes.is_empty()) {
                (true, true) => "re-encoded, mathematically lossless",
                (true, false) => "re-encoded, lossless except the shrunk parts",
                _ => "re-encoded at very high quality",
            };
            (vec![out], how.into())
        }
        (_, Mode::Split) => {
            let spans = if o.exact { plan.spans.clone() } else { j.loose(&plan.spans) };
            if spans.len() < 2 {
                return Err("this video has no place to cut without encoding; turn on exact cuts, or use fit or crop".into());
            }
            let secs = if o.exact { spans.iter().map(|s| j.redone(&j.part_pieces(s))).sum() } else { 0.0 };
            (j.split(&spans, &out)?, share(secs))
        }
        (_, Mode::Fit) => {
            j.fit(&plan.changes, &out)?;
            let secs = j.redone(&j.fit_pieces(&plan.changes));
            let how = if secs + 0.5 > plan.p.dur { "all of it re-encoded, it has no clean place to cut".into() } else { share(secs) };
            (vec![out], how)
        }
        _ => {
            j.crop(&out)?;
            (vec![out], share(0.0))
        }
    })
}

const VIDEO: &[&str] = &["mp4", "mov", "m4v", "mkv", "webm", "avi", "ts", "m2ts", "mts", "flv", "wmv", "mpg", "mpeg", "3gp", "ogv"];

pub fn video_extensions() -> &'static [&'static str] {
    VIDEO
}

fn is_ours(f: &Path) -> bool {
    let n = f.file_stem().unwrap_or_default().to_string_lossy();
    f.file_name().unwrap_or_default().to_string_lossy().starts_with("unfinished.")
        || n.ends_with(".cropped")
        || n.contains(".cropped.part")
        || n.contains(".cropped-")
}

/// Turn folders into the videos inside them, leaving out our own results.
pub fn expand(files: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for f in files {
        if !f.is_dir() {
            // A name like "-x.mp4" would look like an option to ffmpeg.
            out.push(if f.to_string_lossy().starts_with('-') { Path::new(".").join(f) } else { f });
            continue;
        }
        let mut v: Vec<PathBuf> = std::fs::read_dir(&f)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_file() && !is_ours(p))
            .filter(|p| p.extension().map_or(false, |e| VIDEO.iter().any(|x| e.eq_ignore_ascii_case(x))))
            .collect();
        v.sort();
        out.extend(v);
    }
    out
}

/// name.cropped.ext, or name.cropped-2.ext if that is taken.
fn target(src: &Path, dir: Option<&Path>, reencode: bool) -> PathBuf {
    let ext = src.extension().unwrap_or_default().to_string_lossy().into_owned();
    let is = |k: &str| ext.eq_ignore_ascii_case(k);
    let ext = if ["mp4", "mov", "m4v", "mkv"].iter().any(|k| is(k)) && !(reencode && is("mov")) {
        ext.clone()
    } else if is("mov") || is("3gp") {
        "mp4".into()
    } else {
        "mkv".into()
    };
    let stem = src.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let dir = dir.map(Path::to_path_buf).unwrap_or_else(|| src.parent().unwrap_or(Path::new("")).to_path_buf());
    let names: Vec<String> = std::fs::read_dir(if dir.as_os_str().is_empty() { Path::new(".") } else { &dir })
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_lowercase())
        .collect();
    let taken = |start: &str| names.iter().any(|n| n.starts_with(&start.to_lowercase()));
    (1..)
        .map(|n| dir.join(if n == 1 { format!("{stem}.cropped.{ext}") } else { format!("{stem}.cropped-{n}.{ext}") }))
        .find(|p| !p.exists() && !taken(&format!("{}.part", p.file_stem().unwrap().to_string_lossy())))
        .unwrap()
}
