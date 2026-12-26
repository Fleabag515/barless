//! Planning and carrying out the crop.
use crate::args;
use crate::detect::{self, Layout, Look, Rect, Run, Sample};
use crate::ff::{note, progress, Args, Packet, Probe, Res, Tools};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// What the video's own header allows. H.264 and HEVC carry a "show only this
/// window" setting, which is what makes a crop without re-encoding possible.
#[derive(Clone, Copy, Debug)]
pub struct Header {
    /// Left, right, top, bottom already hidden.
    hidden: [usize; 4],
    unit: (usize, usize),
}

pub fn header(t: &Tools, f: &Path, p: &Probe) -> Option<Header> {
    let s = t.sps(f).ok()?;
    let g = |k: &str, d: i64| s.get(k).copied().unwrap_or(d);
    let sub = match g("chroma_format_idc", 1) {
        1 => (2, 2),
        2 => (2, 1),
        _ => (1, 1),
    };
    let (coded, unit, off) = match p.codec.as_str() {
        "h264" => {
            let fields = 2 - g("frame_mbs_only_flag", 1);
            let coded = (
                (s.get("pic_width_in_mbs_minus1")? + 1) * 16,
                (s.get("pic_height_in_map_units_minus1")? + 1) * 16 * fields,
            );
            (coded, (sub.0, sub.1 * fields), "frame_crop_")
        }
        "hevc" => (
            (*s.get("pic_width_in_luma_samples")?, *s.get("pic_height_in_luma_samples")?),
            // Interlaced HEVC is rare; keep whole field pairs anyway.
            (sub.0, if p.interlaced { sub.1 * 2 } else { sub.1 }),
            "conf_win_",
        ),
        _ => return None,
    };
    let scale = if p.codec == "hevc" { sub } else { unit };
    let hid = |side: &str, u: i64| (g(&format!("{off}{side}_offset"), 0) * u) as usize;
    let hidden = [hid("left", scale.0), hid("right", scale.0), hid("top", scale.1), hid("bottom", scale.1)];
    let shown = (coded.0 as usize).checked_sub(hidden[0] + hidden[1])?;
    let tall = (coded.1 as usize).checked_sub(hidden[2] + hidden[3])?;
    ((shown, tall) == (p.w, p.h)).then_some(Header { hidden, unit: (unit.0 as usize, unit.1 as usize) })
}

impl Header {
    fn filter(&self, p: &Probe, a: Rect) -> String {
        let h = self.hidden;
        format!(
            "{}_metadata=crop_left={}:crop_right={}:crop_top={}:crop_bottom={}",
            p.codec,
            h[0] + a.l,
            h[1] + p.w - a.r,
            h[2] + a.t,
            h[3] + p.h - a.b
        )
    }
}

/// Snap inward to positions the format allows, optionally shaving a bit more.
pub fn snap(a: Rect, p: &Probe, hdr: Option<&Header>, trim: usize) -> Rect {
    let (ux, uy) = hdr.map_or((2, if p.interlaced { 4 } else { 2 }), |h| h.unit);
    let lo = |v: usize, u: usize| if v < 2 { 0 } else { (v + trim).div_ceil(u) * u };
    let hi = |v: usize, max: usize, u: usize| max.saturating_sub(lo(max - v, u));
    Rect { l: lo(a.l, ux), t: lo(a.t, uy), r: hi(a.r, p.w, ux), b: hi(a.b, p.h, uy) }
}

pub fn scan(t: &Tools, f: &Path, p: &Probe, packets: &[Packet], look: Look, thorough: bool) -> Res<Vec<Sample>> {
    // Decoding only the self-contained frames is far faster. Good enough when
    // they come often; otherwise look at the video twice a second.
    let keys: Vec<f64> = packets.iter().filter(|k| k.key).filter_map(|k| k.pts).map(|x| p.secs(x)).collect();
    let end = p.start + p.dur;
    let dense = !keys.is_empty() && keys.windows(2).all(|k| k[1] - k[0] <= 2.1) && end - keys[keys.len() - 1] <= 2.1;
    let run = |keys_only: bool| -> Res<Vec<Sample>> {
        let step = if thorough || p.dur < 60.0 { 0.1 } else { 0.5 };
        let (input, filter) = if keys_only {
            (args!["-skip_frame", "nokey"], String::new())
        } else {
            (args!["-skip_frame", "noref"], format!("select='isnan(prev_selected_t)+gte(t-prev_selected_t,{step})'"))
        };
        let mut out = Vec::new();
        t.gray_frames(f, p, input, &filter, |pts, px| {
            out.push(look.sample(pts, px, p.w, p.h));
            progress("Looking for bars", (p.secs(pts) - p.start) / p.dur);
        })?;
        Ok(out)
    };
    if dense && !thorough {
        let quick = run(true)?;
        // Short or mostly black videos leave too little to judge by.
        if quick.iter().filter(|s| s.area.is_some()).count() >= 30 {
            return Ok(quick);
        }
    }
    run(false)
}

/// A part of the video with one shape, exact to the frame.
#[derive(Clone, Copy, Debug)]
pub struct Span {
    pub start: i64,
    /// First frame of the next part.
    pub end: Option<i64>,
    pub area: Rect,
    odd: bool,
}

/// Something that reaches outside the main area, from its first to last frame.
#[derive(Clone, Copy, Debug)]
pub struct Change {
    pub first: i64,
    pub last: i64,
    pub area: Rect,
}

/// A stretch of output video: copied as it is, or encoded with this filter.
#[derive(Clone, Debug)]
pub struct Piece {
    pub start: i64,
    pub end: Option<i64>,
    pub encode: Option<Vec<Change>>,
}

/// Input options and filter for the frames from `from` up to, not including,
/// `to`. In the video's own ticks: seconds would get rounded.
fn window(p: &Probe, from: Option<i64>, to: Option<i64>) -> (Args, String) {
    let mut input = Args::new();
    let mut trim = vec![];
    if let Some(x) = from {
        let rel = p.secs(x) - p.start - 1.0;
        if rel > 0.0 && p.seekable {
            input = args!["-noaccurate_seek", "-ss", format!("{rel:.6}")];
        }
        trim.push(format!("start_pts={x}"));
    }
    trim.extend(to.map(|x| format!("end_pts={x}")));
    (input, if trim.is_empty() { "null".into() } else { format!("trim={}", trim.join(":")) })
}

/// Find the exact frame where each run of samples turns into the next.
pub fn spans(t: &Tools, f: &Path, p: &Probe, packets: &[Packet], lay: &Layout, look: Look) -> Res<Vec<Span>> {
    let first = packets.iter().filter_map(|x| x.pts).min().unwrap_or(0);
    let mut out = vec![Span { start: first, end: None, area: lay.runs[0].area, odd: lay.runs[0].odd }];
    for (n, pair) in lay.runs.windows(2).enumerate() {
        progress("Finding the exact frames", n as f64 / lay.runs.len() as f64);
        let (a, b) = (pair[0], pair[1]);
        let (input, filter) = window(p, Some(a.last), Some(b.first + 1));
        let mut seen = Vec::new();
        t.gray_frames(f, p, input, &filter, |pts, px| seen.push(look.sample(pts, px, p.w, p.h)))?;
        if seen.len() < 2 {
            return Err("found a change of shape but could not locate it exactly; try --thorough".into());
        }
        let cut = turn(&seen, &a, &b);
        out.last_mut().unwrap().end = Some(cut);
        out.push(Span { start: cut, end: None, area: b.area, odd: b.odd });
    }

    // Too short to be a part of its own, and nothing is lost by saying so.
    let brief = |s: &Span| s.end.map_or(p.start + p.dur, |e| p.secs(e)) - p.secs(s.start) < 1.0;
    let mut tidy: Vec<Span> = Vec::new();
    for s in out {
        match tidy.last_mut() {
            Some(l) if !l.odd && !s.odd && (l.area == s.area || (brief(&s) && (look.ignore || s.area.within(&l.area, detect::SLACK)))) => {
                l.end = s.end
            }
            _ => tidy.push(s),
        }
    }
    if tidy.len() > 1 && look.ignore && brief(&tidy[0]) {
        tidy[1].start = tidy[0].start;
        tidy.remove(0);
    }
    // For an unsteady part, look at every frame so nothing gets cut off.
    for s in tidy.iter_mut().filter(|s| s.odd) {
        let (input, filter) = window(p, Some(s.start), s.end);
        let mut area = s.area;
        t.gray_frames(f, p, input, &filter, |pts, px| {
            if let Some(a) = look.sample(pts, px, p.w, p.h).area {
                area = area.union(a);
            }
        })?;
        s.area = area;
    }
    Ok(tidy)
}

/// First frame that belongs to `b`. While the picture is still moving from one
/// shape to the other, those frames go to the smaller one, so that no bars show.
fn turn(seen: &[Sample], a: &Run, b: &Run) -> i64 {
    let after_last = |bad: &dyn Fn(&Sample) -> bool| {
        seen.iter().rposition(bad).map_or(1, |i| (i + 1).min(seen.len() - 1))
    };
    let first = |bad: &dyn Fn(&Sample) -> bool| seen.iter().position(bad).unwrap_or(seen.len() - 1).max(1);
    let size = |r: &Rect| r.w() * r.h();
    let i = if b.odd {
        first(&|s| s.area.map_or(false, |x| !x.within(&a.area, detect::SLACK)))
    } else if a.odd || size(&b.area) > size(&a.area) {
        after_last(&|s| !s.fits(&b.area))
    } else {
        first(&|s| !s.fits(&a.area))
    };
    seen[i].pts
}

/// Everything that reaches outside `main`.
pub fn changes(spans: &[Span], main: &Rect, packets: &[Packet]) -> Vec<Change> {
    let last = |end: Option<i64>| packets.iter().filter_map(|x| x.pts).filter(|x| end.map_or(true, |e| *x < e)).max().unwrap_or(0);
    spans
        .iter()
        .filter(|s| !s.area.within(main, detect::SLACK))
        .map(|s| Change { first: s.start, last: last(s.end), area: s.area })
        .collect()
}

/// Keyframes where nothing before is shown after, or the other way round.
fn clean_cuts(packets: &[Packet], pts: &[i64]) -> Vec<i64> {
    let mut later = vec![i64::MAX; pts.len() + 1];
    for i in (0..pts.len()).rev() {
        later[i] = later[i + 1].min(pts[i]);
    }
    let mut out = Vec::new();
    let mut before = i64::MIN;
    for (i, k) in packets.iter().enumerate() {
        if k.key && later[i] == pts[i] && before < pts[i] {
            out.push(pts[i]);
        }
        before = before.max(pts[i]);
    }
    out
}

/// Where the untouched video may be cut.
#[derive(Clone, Debug, Default)]
pub struct Cuts {
    /// A copied piece may end before these.
    ends: Vec<i64>,
    /// A copied piece may begin at these.
    starts: Vec<i64>,
}

pub fn cuts(t: &Tools, f: &Path, p: &Probe, packets: &[Packet]) -> Res<Cuts> {
    let pts: Vec<i64> =
        packets.iter().map(|x| x.pts).collect::<Option<_>>().ok_or("this file has frames without timestamps, so it can only be cropped as a whole")?;
    let ends = clean_cuts(packets, &pts);
    let hard = t.hard_starts(f, p)?;
    let eps = (p.secs(1) / 2.0).max(1e-4);
    let starts = ends.iter().copied().filter(|x| hard.iter().any(|h| (h - p.secs(*x)).abs() <= eps)).collect();
    Ok(Cuts { ends, starts })
}

pub struct Job<'a> {
    pub t: &'a Tools,
    /// The file to read, which may be a working copy of `original`.
    pub src: &'a Path,
    pub original: &'a Path,
    pub p: &'a Probe,
    pub packets: &'a [Packet],
    pub main: Rect,
    pub hdr: Option<Header>,
    pub trim: usize,
    pub lossless: bool,
    pub cuts: Cuts,
}

/// A name next to `out` that nobody uses yet.
fn temp_name(out: &Path) -> PathBuf {
    let name = out.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let id = std::process::id();
    (0..).map(|n| out.with_file_name(format!("unfinished.{id}-{n}.{name}"))).find(|p| !p.exists()).unwrap()
}

/// Move into place, but never over something that is already there.
fn place(tmp: &Path, out: &Path) -> Res<()> {
    if out.exists() {
        return Err(format!("{} appeared while working, not overwriting it", out.display()));
    }
    std::fs::rename(tmp, out).map_err(|e| format!("cannot write {}: {e}", out.display()))
}

/// Copy a stream-like file (TS, AVI, ...) into MKV, where seeking is exact.
pub fn working_copy(t: &Tools, src: &Path, out: &Path, dur: f64) -> Res<Temp> {
    let tmp = Temp(temp_name(&out.with_extension("mkv")));
    let go = |subs: bool| {
        let mut a = args!["-fflags", "+genpts", "-i", src, "-map", "0:V:0", "-map", "0:a?"];
        if subs {
            a.extend(args!["-map", "0:s?"]);
        }
        a.extend(args!["-c", "copy", &tmp.0]);
        t.run("Preparing", dur, a)
    };
    go(true).or_else(|_| {
        go(false)?;
        note("Its subtitles cannot be kept.");
        Ok::<_, String>(())
    })?;
    Ok(tmp)
}

/// Deletes half-written files if anything goes wrong.
pub struct Temp(pub PathBuf);
impl Drop for Temp {
    fn drop(&mut self) {
        // Virus scanners and a just-stopped ffmpeg can hold a file for a moment.
        for _ in 0..20 {
            let _ = if self.0.is_dir() { std::fs::remove_dir_all(&self.0) } else { std::fs::remove_file(&self.0) };
            if !self.0.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
}

/// Formats the encoders take as they are: 4:2:0, 4:2:2 or 4:4:4, no
/// transparency, 8 to 12 bits.
fn plain_yuv(f: &str) -> bool {
    let rest = f.strip_prefix("yuvj").or(f.strip_prefix("yuv")).unwrap_or("");
    ["420p", "422p", "444p"].iter().any(|c| matches!(rest.strip_prefix(c), Some("" | "10le" | "12le")))
}

fn is_mp4(f: &Path) -> bool {
    f.extension().map_or(false, |e| ["mp4", "mov", "m4v"].iter().any(|x| e.eq_ignore_ascii_case(x)))
}

impl Job<'_> {
    fn hdr(&self) -> Res<&Header> {
        self.hdr.as_ref().ok_or_else(|| format!("{} video cannot be cropped without re-encoding", self.p.codec))
    }

    /// Write to a temporary name next to the target, then move into place.
    fn finish(&self, out: &Path, write: impl FnOnce(&Path) -> Res<()>) -> Res<()> {
        let tmp = Temp(temp_name(out));
        write(&tmp.0)?;
        self.keep_date(&tmp.0);
        place(&tmp.0, out)
    }

    /// Sound, subtitles and fonts, from input number `i`.
    fn other_streams(&self, i: usize, out: &Path) -> Args {
        let mut a = args!["-map", format!("{i}:a?"), "-map", format!("{i}:s?")];
        if !is_mp4(out) {
            a.extend(args!["-map", format!("{i}:t?")]);
        }
        if out.extension().map_or(false, |e| e.eq_ignore_ascii_case("mov")) {
            a.extend(args!["-movflags", "use_metadata_tags"]);
        }
        a
    }

    /// Give the result the date of the original, so recordings stay in order.
    fn keep_date(&self, f: &Path) {
        if let Ok(time) = std::fs::metadata(self.original).and_then(|m| m.modified()) {
            let _ = std::fs::OpenOptions::new().write(true).open(f).and_then(|f| f.set_modified(time));
        }
    }

    fn check_size(&self, f: &Path, want: Rect) -> Res<()> {
        let o = self.t.probe(f)?;
        if (o.w, o.h, o.rotated) != (want.w(), want.h(), self.p.rotated) {
            return Err(format!("check failed: expected {}x{}, got {}x{}", want.w(), want.h(), o.w, o.h));
        }
        Ok(())
    }

    /// Decode a few frames from both files and insist they are bit-for-bit equal.
    fn check_frames(&self, f: &Path, src_at: f64, out_at: f64, area: Rect) -> Res<()> {
        let crop = format!("crop={}:{}:{}:{}:exact=1", area.w(), area.h(), area.l, area.t);
        // Windows wide enough for slow frame rates too.
        let gap = self.p.dur / self.packets.len().max(1) as f64;
        let a = self.t.frame_sums(self.src, src_at, &crop, args!["-frames:v", "4", "-t", format!("{:.3}", 0.5 + 2.0 * gap)])?;
        let lead = 0.3 + gap;
        let b = self.t.frame_sums(f, out_at - lead, "null", args!["-t", format!("{:.3}", 1.2 + lead + 6.0 * gap)])?;
        if a.is_empty() {
            // Only fine in a long pause between two frames, never at the start.
            return if src_at > 0.0 { Ok(()) } else { Err("check failed: nothing to compare".into()) };
        }
        let same = b.windows(a.len()).any(|w| w == a);
        if same { Ok(()) } else { Err(format!("check failed: picture differs at {}", crate::clock(src_at))) }
    }

    /// The simple case: one crop for the whole file, nothing re-encoded.
    pub fn crop(&self, out: &Path) -> Res<()> {
        let bsf = self.hdr()?.filter(self.p, self.main);
        self.finish(out, |tmp| {
            let mut a = args!["-i", self.src, "-map", "0:V:0"];
            a.extend(self.other_streams(0, out));
            a.extend(args!["-c", "copy", "-bsf:v", bsf, tmp]);
            self.t.run("Cropping", self.p.dur, a)?;
            crate::patch::set_size(tmp, (self.main.w(), self.main.h()))?;
            self.check_size(tmp, self.main)?;
            for at in [0.0, 0.5, 0.95] {
                self.check_frames(tmp, self.p.dur * at, self.p.dur * at, self.main)?;
            }
            Ok(())
        })
    }

    /// Halfway between the last frame before `cut` and `cut` itself, in seconds.
    fn edge(&self, cut: i64) -> f64 {
        let prev = self.packets.iter().filter_map(|x| x.pts).filter(|x| *x < cut).max();
        prev.map_or(self.p.secs(cut) - 1.0, |x| (self.p.secs(x) + self.p.secs(cut)) / 2.0)
    }

    /// Packet filter that keeps only what lies between two frames.
    fn keep(&self, start: i64, end: Option<i64>) -> String {
        let from = if self.first() >= start { "0".into() } else { format!("lt(pts*tb,{:.7})", self.edge(start)) };
        let to = end.map_or("0".into(), |e| format!("gte(pts*tb,{:.7})", self.edge(e)));
        format!("noise=drop='{from}+{to}'")
    }

    fn first(&self) -> i64 {
        self.packets.iter().filter_map(|x| x.pts).min().unwrap_or(0)
    }

    /// Pieces for `fit`: encode around each change, copy the rest.
    pub fn fit_pieces(&self, changes: &[Change]) -> Vec<Piece> {
        let mut out: Vec<Piece> = Vec::new();
        let mut at = Some(self.first());
        for c in changes {
            let Some(pos) = at else {
                out.last_mut().unwrap().encode.as_mut().unwrap().push(*c);
                continue;
            };
            let end = self.cuts.starts.iter().copied().find(|x| *x > c.last);
            if c.first < pos {
                unreachable!("changes are in order and pieces end after them");
            }
            let start = self.cuts.ends.iter().copied().filter(|x| *x <= c.first && *x >= pos).last().unwrap_or(pos);
            if start > pos {
                out.push(Piece { start: pos, end: Some(start), encode: None });
            } else if let Some(prev) = out.last_mut().filter(|x| x.encode.is_some()) {
                // Nothing to copy in between: one longer encoded piece.
                prev.end = end;
                prev.encode.as_mut().unwrap().push(*c);
                at = end;
                continue;
            }
            out.push(Piece { start, end, encode: Some(vec![*c]) });
            at = end;
        }
        if let Some(pos) = at {
            out.push(Piece { start: pos, end: None, encode: None });
        }
        out
    }

    /// Pieces for one part of a split: copy from the first to the last clean
    /// cut inside it and encode the few frames before and after.
    pub fn part_pieces(&self, s: &Span) -> Vec<Piece> {
        let inside = |x: &i64| *x >= s.start && s.end.map_or(true, |e| *x <= e);
        let from = if s.start == self.first() { Some(s.start) } else { self.cuts.starts.iter().copied().find(|x| inside(x)) };
        let to = match s.end {
            None => None,
            Some(e) => Some(self.cuts.ends.iter().copied().filter(|x| inside(x)).last().unwrap_or(e)),
        };
        let enc = |start, end| Piece { start, end, encode: Some(vec![]) };
        match from {
            Some(a) if to.map_or(true, |b| b > a) && !(s.end.is_some() && !self.cuts.ends.iter().any(|x| inside(x) && *x > a)) => {
                let mut v = Vec::new();
                if a > s.start {
                    v.push(enc(s.start, Some(a)));
                }
                v.push(Piece { start: a, end: to, encode: None });
                if to != s.end {
                    v.push(enc(to.unwrap(), s.end));
                }
                v
            }
            _ => vec![enc(s.start, s.end)],
        }
    }

    /// Seconds that get encoded again.
    pub fn redone(&self, pieces: &[Piece]) -> f64 {
        let end = |e: Option<i64>| e.map_or(self.p.start + self.p.dur, |e| self.p.secs(e));
        pieces.iter().filter(|x| x.encode.is_some()).map(|x| end(x.end) - self.p.secs(x.start)).sum()
    }

    /// Move part borders to where the video can be cut without encoding. What
    /// ends up on the wrong side stays fully visible, bars and all.
    pub fn loose(&self, spans: &[Span]) -> Vec<Span> {
        let mut out: Vec<Span> = vec![spans[0]];
        for s in &spans[1..] {
            let last = *out.last().unwrap();
            let near = self.cuts.starts.iter().copied().filter(|x| *x > last.start).min_by_key(|x| (x - s.start).abs());
            match near {
                Some(x) => {
                    out.last_mut().unwrap().end = Some(x);
                    out.push(Span { start: x, ..*s });
                }
                None => out.last_mut().unwrap().area = last.area.union(s.area),
            }
        }
        for o in &mut out {
            for s in spans {
                if o.end.map_or(true, |e| s.start < e) && s.end.map_or(true, |e| e > o.start) {
                    o.area = o.area.union(s.area);
                }
            }
        }
        out.last_mut().unwrap().end = None;
        out
    }

    /// One file per part, each with its own crop.
    pub fn split(&self, spans: &[Span], out: &Path) -> Res<Vec<PathBuf>> {
        self.hdr()?;
        let (stem, ext) = (out.file_stem().unwrap_or_default().to_string_lossy(), out.extension().unwrap_or_default().to_string_lossy());
        let mut files = Vec::new();
        for (i, s) in spans.iter().enumerate() {
            let area = snap(s.area, self.p, self.hdr.as_ref(), self.trim);
            if area.w() < 16 || area.h() < 16 {
                return Err("almost nothing would be left of the picture".into());
            }
            let to = out.with_file_name(format!("{stem}.part{}.{ext}", i + 1));
            let tmp = Temp(temp_name(&to));
            let label = format!("Part {} of {}", i + 1, spans.len());
            self.assemble(&label, &self.part_pieces(s), area, Some((s.start, s.end)), &tmp.0)?;
            files.push((tmp, to));
        }
        for (tmp, to) in &files {
            self.keep_date(&tmp.0);
            place(&tmp.0, to)?;
        }
        Ok(files.into_iter().map(|x| x.1).collect())
    }

    /// Filter that crops to the main area and shrinks each change to fit into it.
    fn fit_filter(&self, changes: &[Change], m: Rect) -> String {
        let crop = |a: Rect| format!("crop={}:{}:{}:{}", a.w(), a.h(), a.l, a.t);
        if changes.is_empty() {
            return crop(m);
        }
        let mut s = format!("split={}", changes.len() + 1);
        for i in 0..=changes.len() {
            s += &format!("[s{i}]");
        }
        s += &format!(";[s0]{}[m0]", crop(m));
        let eps = self.p.secs(1) / 2.0;
        for (i, c) in changes.iter().enumerate() {
            let a = snap(c.area, self.p, self.hdr.as_ref(), self.trim);
            let k = (m.w() as f64 / a.w() as f64).min(m.h() as f64 / a.h() as f64);
            let even = |v: f64, max: usize| ((v / 2.0).round() as usize * 2).clamp(2, max / 2 * 2);
            let (w, h) = (even(a.w() as f64 * k, m.w()), even(a.h() as f64 * k, m.h()));
            let (x, y) = ((m.w() - w) / 4 * 2, (m.h() - h) / 4 * 2);
            let n = i + 1;
            s += &format!(
                ";[s{n}]{},scale={w}:{h}:flags=lanczos:interl={},pad={}:{}:{x}:{y}[c{n}];[m{i}][c{n}]overlay=format=auto:enable='between(t,{:.7},{:.7})'[m{n}]",
                crop(a), self.p.interlaced as u8, m.w(), m.h(), self.p.secs(c.first) - eps, self.p.secs(c.last) + eps
            );
        }
        s + &format!(";[m{}]null", changes.len())
    }

    /// Encoder settings that match the source, at a quality where loss is not visible.
    fn encoder(&self, codec: &str, one_piece: bool) -> Args {
        let x265 = codec == "hevc";
        let mut a = args!["-fps_mode", "passthrough", "-enc_time_base", format!("{}:{}", self.p.tb.0, self.p.tb.1),
            "-c:v", if x265 { "libx265" } else { "libx264" }, "-preset", "medium"];
        let mut x = vec![if x265 { "log-level=error" } else { "log=0" }.to_string()];
        if one_piece {
            // No reordering, so timestamps slot in between the untouched parts.
            a.extend(args!["-bf", "0"]);
            x.push("open-gop=0".into());
        }
        match (self.lossless, x265) {
            (true, true) => x.push("lossless=1".into()),
            (true, false) => a.extend(args!["-qp", "0"]),
            _ => a.extend(args!["-crf", "13"]),
        }
        if self.p.interlaced && !x265 {
            a.extend(args!["-flags", "+ildct+ilme"]);
            x.push(if self.p.top_first { "tff=1" } else { "bff=1" }.into());
        }
        a.extend(args![if x265 { "-x265-params" } else { "-x264-params" }, x.join(":")]);
        if plain_yuv(&self.p.pix_fmt) {
            a.extend(args!["-pix_fmt", &self.p.pix_fmt]);
        }
        for (k, v) in &self.p.color {
            a.extend(args![k, v]);
        }
        a
    }

    pub fn fit(&self, changes: &[Change], out: &Path) -> Res<()> {
        self.finish(out, |tmp| self.assemble("Fitting", &self.fit_pieces(changes), self.main, None, tmp))
    }

    /// Build one file out of copied and encoded pieces, all showing `area`.
    /// `only` limits sound and subtitles to a part of the video.
    fn assemble(&self, label: &str, pieces: &[Piece], area: Rect, only: Option<(i64, Option<i64>)>, tmp: &Path) -> Res<()> {
        let hdr = self.hdr()?;
        let p = self.p;
        let bsf = hdr.filter(p, area);
        let dir = Temp(temp_name(tmp).with_extension("parts"));
        std::fs::create_dir(&dir.0).map_err(|e| format!("cannot write to {}: {e}", dir.0.display()))?;

        // MP4 parts keep both clocks (shown and decoded) of every frame exact.
        let mut part = args!["-map_metadata", "-1", "-write_tmcd", "0", "-video_track_timescale", format!("{}", p.tb.1)];
        if p.codec == "hevc" {
            // hvc1 forbids changing headers mid-file, hev1 allows it.
            part.extend(args!["-tag:v", "hev1"]);
        }
        // Encoded as a whole: a plain video with nothing special about it.
        let plain = pieces.len() == 1 && pieces[0].encode.is_some();
        let mut copy = args!["-copyts", "-i", self.src];
        let mut list = String::from("ffconcat version 1.0\n");
        for (i, x) in pieces.iter().enumerate() {
            let file = dir.0.join(format!("{i}.mp4"));
            // "file:" plus a full path, or a # in a folder name would cut it short.
            let full = std::env::current_dir().map_err(|e| e.to_string())?.join(&file);
            list += &format!("file 'file:{}'\n", full.to_string_lossy().replace('\'', "'\\''"));
            if let Some(e) = x.end {
                // Hidden frames before the start of a trimmed clip do not count.
                list += &format!("duration {:.6}\n", p.secs(e) - p.secs(x.start).max(p.start));
            }
            let Some(changes) = &x.encode else {
                copy.extend(args!["-map", "0:V:0", "-c", "copy", "-bsf:v",
                    format!("{},{}_mp4toannexb,dump_extra=freq=keyframe,{bsf}", self.keep(x.start, x.end), p.codec)]);
                copy.extend(part.iter().cloned());
                copy.push(file.into());
                continue;
            };
            let (mut a, mut filter) = window(p, Some(x.start), x.end);
            a.splice(0..0, args!["-copyts", "-noautorotate", "-flags:v", "unaligned"]);
            filter += &format!(",{}", self.fit_filter(changes, area));
            if !plain {
                filter += &format!(",pad={}:{}:{}:{}", p.w, p.h, area.l, area.t);
            }
            a.extend(args!["-i", self.src, "-map", "0:V:0", "-vf", filter]);
            a.extend(self.encoder(&p.codec, true));
            a.extend(args!["-bsf:v", "dump_extra=freq=keyframe"]);
            a.extend(part.iter().cloned());
            a.push(OsString::from(&file));
            self.t.run(label, f64::INFINITY, a)?;
            if plain {
                continue;
            }
            // The encoder may pad the frame differently from the source, so ask
            // for its own header rather than assuming.
            let q = self.t.probe(&file)?;
            let h = header(self.t, &file, &q).ok_or("cannot read the re-encoded part")?;
            let cropped = dir.0.join(format!("{i}c.mp4"));
            let mut a = args!["-copyts", "-i", &file, "-map", "0:v:0", "-c", "copy", "-bsf:v", h.filter(p, area)];
            a.extend(part.iter().cloned());
            a.push(OsString::from(&cropped));
            self.t.run(label, f64::INFINITY, a)?;
            std::fs::rename(&cropped, &file).map_err(|e| e.to_string())?;
        }
        if copy.len() > 3 {
            self.t.run(label, p.dur, copy)?;
        }
        let listing = dir.0.join("list.txt");
        std::fs::write(&listing, list).map_err(|e| e.to_string())?;

        let (from, to) = only.unwrap_or((self.first(), None));
        let whole = from == self.first();
        // When this part starts and ends, counted from the start of the file.
        let start = if whole { 0.0 } else { p.secs(from) - p.start };
        let mut a = Args::new();
        if whole {
            a.extend(args!["-itsoffset", format!("{:.6}", (p.secs(from) - p.start).max(0.0))]);
        }
        if p.rotation != 0.0 {
            a.extend(args!["-display_rotation:v:0", format!("{}", p.rotation)]);
        }
        a.extend(args!["-f", "concat", "-safe", "0", "-auto_convert", "0", "-i", &listing]);
        let near = (start - 2.0).max(0.0);
        if near > 0.0 {
            a.extend(args!["-ss", format!("{near:.6}"), "-noaccurate_seek", "-itsoffset", format!("{:.6}", near - start)]);
        } else if start > 0.0 {
            a.extend(args!["-itsoffset", format!("{:.6}", -start)]);
        }
        a.extend(args!["-i", self.src, "-map", "0:v:0"]);
        a.extend(self.other_streams(1, tmp));
        a.extend(args!["-map_metadata", "1", "-map_metadata:s:v:0", "1:s:v:0", "-map_chapters", if only.is_some() { "-1" } else { "1" }, "-c", "copy"]);
        if only.is_some() {
            let low = if whole { "0".into() } else { "lt(pts*tb,0)".to_string() };
            let high = to.map_or("0".into(), |e| format!("gte(pts*tb,{:.6})", p.secs(e) - p.start - start));
            let keep = format!("noise=drop='{low}+{high}'");
            a.extend(args!["-bsf:a", &keep, "-bsf:s", &keep]);
        }
        if p.codec == "hevc" && is_mp4(tmp) {
            a.extend(args!["-tag:v", if plain { "hvc1" } else { "hev1" }]);
        }
        if is_mp4(tmp) {
            // Trimmed clips start with hidden frames before zero; keep them there.
            a.extend(args!["-avoid_negative_ts", if whole { "disabled" } else { "auto" }]);
        }
        a.push(OsString::from(tmp));
        self.t.run(label, p.dur, a)?;
        crate::patch::set_size(tmp, (area.w(), area.h()))?;
        self.check_size(tmp, area)?;
        self.check_times(tmp, from, to)?;
        self.t.plays(tmp)?;
        for x in pieces.iter().filter(|x| x.encode.is_none()) {
            let a = p.secs(x.start) - p.start;
            let b = x.end.map_or(p.dur, |e| p.secs(e) - p.start);
            for at in [a, (a + b) / 2.0, (b - 0.5).max(a)] {
                self.check_frames(tmp, at, at - start, area)?;
            }
        }
        Ok(())
    }

    /// Every frame must still be there and be shown at the same moment.
    fn check_times(&self, f: &Path, from: i64, to: Option<i64>) -> Res<()> {
        let o = self.t.probe(f)?;
        let sorted = |mut v: Vec<f64>| {
            v.sort_by(f64::total_cmp);
            v
        };
        let base = if from == self.first() { self.p.start } else { self.p.secs(from) };
        let want = self.packets.iter().filter_map(|x| x.pts).filter(|x| *x >= from && to.map_or(true, |e| *x < e));
        let a = sorted(want.map(|x| self.p.secs(x) - base).collect());
        let b = sorted(self.t.packets(f)?.iter().filter_map(|x| x.pts).map(|x| o.secs(x) - o.start).collect());
        if a.len() != b.len() || a.is_empty() {
            return Err(format!("check failed: {} frames in, {} frames out", a.len(), b.len()));
        }
        // Compare the shape of the timeline; the file start may shift by an audio frame.
        let shift = b[0] - a[0];
        if shift.abs() > 0.05 {
            return Err(format!("check failed: the video starts {shift:.3} s off"));
        }
        if let Some(i) = (0..a.len()).find(|&i| (b[i] - a[i] - shift).abs() > 0.002) {
            return Err(format!("check failed: frame {i} moved from {:.4} s to {:.4} s", a[i], b[i] - shift));
        }
        Ok(())
    }

    /// Fallback for formats without a crop setting: encode the whole video again.
    pub fn reencode(&self, changes: &[Change], out: &Path) -> Res<()> {
        let ten = self.p.pix_fmt.contains("p10") || self.p.pix_fmt.contains("p12");
        let codec = if self.p.codec == "hevc" || ten { "hevc" } else { "h264" };
        if !plain_yuv(&self.p.pix_fmt) {
            if self.lossless {
                return Err(format!("cannot keep {} pixels exactly, so --lossless is not possible here", self.p.pix_fmt));
            }
            note(&format!("{} pixels are converted to a common format.", self.p.pix_fmt));
        }
        self.finish(out, |tmp| {
            let mut a = args!["-copyts", "-noautorotate", "-flags:v", "unaligned", "-i", self.src, "-map", "0:V:0"];
            a.extend(self.other_streams(0, out));
            a.extend(args!["-c", "copy", "-vf", self.fit_filter(changes, self.main)]);
            a.extend(self.encoder(codec, false));
            if codec == "hevc" && is_mp4(out) {
                a.extend(args!["-tag:v", "hvc1"]);
            }
            a.extend(args!["-avoid_negative_ts", "make_zero", tmp]);
            self.t.run("Re-encoding", self.p.dur, a)?;
            self.check_size(tmp, self.main)?;
            if self.lossless {
                if self.t.probe(tmp)?.pix_fmt != self.p.pix_fmt {
                    return Err("check failed: the pixel format changed".into());
                }
                let hit = |s: f64| changes.iter().any(|c| {
                    s + 2.0 > self.p.secs(c.first) - self.p.start && s < self.p.secs(c.last) - self.p.start + 1.0
                });
                for at in [0.0, self.p.dur * 0.5, self.p.dur * 0.95].into_iter().filter(|s| !hit(*s)) {
                    self.check_frames(tmp, at, at, self.main)?;
                }
            }
            Ok(())
        })
    }
}
