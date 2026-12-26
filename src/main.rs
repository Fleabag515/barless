mod crop;
mod detect;
mod ff;
mod patch;

use detect::Rect;
use ff::{Res, Tools};
use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};

const HELP: &str = "\
barless - takes the bars off a video without re-encoding it

  Drop videos or folders onto the program, or run:
    barless [options] <video or folder>...

  The original is never changed. The result is saved next to it as
  name.cropped.mp4.

When part of the video fills the frame (for example it rotates for 10 seconds):
  --mode ask     ask what to do (default)
  --mode fit     one file; that part is shrunk to fit, only it is re-encoded
  --mode split   several files, each cropped its own way, fully lossless
  --mode crop    one file, fully lossless, but that part loses its edges
  --mode skip    leave such videos alone

Options:
  -n, --scan           only report what was found, write nothing
  -o, --out DIR        save results in DIR
      --reencode       encode again (needed for VP9, AV1 and others)
      --lossless       with --reencode: mathematically lossless, huge files
      --trim N         shave N more pixels off each side that has a bar
      --tolerance N    how uneven a bar may be, 0-100 (default 10)
      --thorough       look at 10 frames per second; slow, catches short changes
      --rect W:H:X:Y   skip detection and crop to this area
  -h, --help   -V, --version
";

#[derive(Clone, Copy, PartialEq, Debug)]
enum Mode {
    Ask,
    Fit,
    Split,
    Crop,
    Skip,
}

struct Opts {
    mode: Mode,
    scan: bool,
    out: Option<PathBuf>,
    reencode: bool,
    lossless: bool,
    trim: usize,
    tol: u8,
    thorough: bool,
    rect: Option<Rect>,
    files: Vec<PathBuf>,
}

fn parse(args: impl Iterator<Item = std::ffi::OsString>) -> Res<Opts> {
    let mut o = Opts {
        mode: Mode::Ask,
        scan: false,
        out: None,
        reencode: false,
        lossless: false,
        trim: 0,
        tol: 10,
        thorough: false,
        rect: None,
        files: vec![],
    };
    let mut args = args;
    let mut only_files = false;
    while let Some(a) = args.next() {
        let text = a.to_string_lossy().into_owned();
        if only_files || !text.starts_with('-') || text == "-" {
            o.files.push(a.into());
            continue;
        }
        let (flag, mut inline) = match text.split_once('=') {
            Some((f, v)) => (f.to_string(), Some(std::ffi::OsString::from(v))),
            None => (text, None),
        };
        let mut value = || inline.take().or_else(|| args.next()).ok_or(format!("{flag} needs a value"));
        let number = |v: std::ffi::OsString, max: usize| {
            v.to_str().and_then(|s| s.parse::<usize>().ok()).filter(|n| *n <= max).ok_or(format!("{flag}: expected a number from 0 to {max}"))
        };
        match flag.as_str() {
            "--" => only_files = true,
            "-h" | "--help" => {
                print!("{HELP}");
                std::process::exit(0)
            }
            "-V" | "--version" => {
                println!("barless {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0)
            }
            "-m" | "--mode" => {
                o.mode = match value()?.to_string_lossy().as_ref() {
                    "ask" => Mode::Ask,
                    "fit" => Mode::Fit,
                    "split" => Mode::Split,
                    "crop" => Mode::Crop,
                    "skip" => Mode::Skip,
                    x => return Err(format!("unknown mode '{x}': use ask, fit, split, crop or skip")),
                }
            }
            "-n" | "--scan" => o.scan = true,
            "-o" | "--out" => o.out = Some(value()?.into()),
            "--reencode" => o.reencode = true,
            "--lossless" => o.lossless = true,
            "--thorough" => o.thorough = true,
            "--trim" => o.trim = number(value()?, 1000)?,
            "--tolerance" => o.tol = number(value()?, 100)? as u8,
            "--rect" => {
                let v = value()?.to_string_lossy().into_owned();
                let n: Vec<usize> = v.split(':').filter_map(|x| x.parse().ok()).collect();
                match n[..] {
                    [w, h, x, y] if w > 0 && h > 0 && v.split(':').count() == 4 => o.rect = Some(Rect { l: x, t: y, r: x.saturating_add(w), b: y.saturating_add(h) }),
                    _ => return Err("--rect needs W:H:X:Y, for example 608:1080:656:0".into()),
                }
            }
            _ => return Err(format!("unknown option {flag} (see --help)")),
        }
    }
    if o.lossless && !o.reencode {
        return Err("--lossless only goes with --reencode; the normal crop is already lossless".into());
    }
    Ok(o)
}

pub fn clock(s: f64) -> String {
    let t = (s.max(0.0) * 10.0).round() as u64;
    let (h, m, s) = (t / 36000, t / 600 % 60, t % 600);
    let tail = format!("{m:02}:{:02}.{}", s / 10, s % 10);
    if h > 0 { format!("{h}:{tail}") } else { tail }
}

fn interactive() -> bool {
    std::io::stdin().is_terminal() && std::io::stderr().is_terminal()
}

fn ask(q: &str) -> String {
    eprint!("{q}");
    let _ = std::io::stderr().flush();
    let mut s = String::new();
    let _ = std::io::stdin().lock().read_line(&mut s);
    s.trim().to_string()
}

const VIDEO: &[&str] = &[
    "mp4", "mov", "m4v", "mkv", "webm", "avi", "ts", "m2ts", "mts", "flv", "wmv", "mpg", "mpeg", "3gp", "ogv",
];

fn is_ours(f: &Path) -> bool {
    let n = f.file_stem().unwrap_or_default().to_string_lossy();
    f.file_name().unwrap_or_default().to_string_lossy().starts_with("unfinished.")
        || n.ends_with(".cropped")
        || n.contains(".cropped.part")
        || n.contains(".cropped-")
}

fn expand(files: Vec<PathBuf>) -> Vec<PathBuf> {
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
    let keep: &[&str] = &["mp4", "mov", "m4v", "mkv"];
    let ext = if keep.iter().any(|k| ext.eq_ignore_ascii_case(k)) && !(reencode && ext.eq_ignore_ascii_case("mov")) {
        ext
    } else if ext.eq_ignore_ascii_case("mov") || ext.eq_ignore_ascii_case("3gp") {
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

enum Outcome {
    Done,
    Nothing,
    /// A choice is needed and there is nobody to ask.
    Undecided,
}

fn process(t: &Tools, f: &Path, o: &Opts) -> Res<Outcome> {
    println!("{}", f.file_name().unwrap_or(f.as_os_str()).to_string_lossy());
    if !f.is_file() {
        return Err("no such file".into());
    }
    if let Some(d) = o.out.as_ref().filter(|_| !o.scan) {
        std::fs::create_dir_all(d).map_err(|e| format!("cannot create {}: {e}", d.display()))?;
    }
    let original = f;
    let mut p = t.probe(f)?;
    let copy;
    let f = if p.seekable {
        f
    } else {
        let out = target(f, o.out.as_deref().filter(|_| !o.scan), false);
        copy = crop::working_copy(t, f, &out, p.dur)?;
        p = t.probe(&copy.0)?;
        copy.0.as_path()
    };
    let packets = t.packets(f)?;
    let hdr = crop::header(t, f, &p);
    let dims = |w: usize, h: usize| if p.rotated { format!("{h}x{w}") } else { format!("{w}x{h}") };

    let lay = match o.rect {
        Some(r) if r.r <= p.w && r.b <= p.h => {
            // Still look through it once: a change of resolution must not slip by.
            crop::scan(t, f, &p, &packets, o.tol, false)?;
            detect::Layout { main: r, stretches: vec![] }
        }
        Some(_) => return Err(format!("--rect does not fit inside {}x{}", p.w, p.h)),
        None => {
            let samples = crop::scan(t, f, &p, &packets, o.tol, o.thorough)?;
            detect::layout(&samples, p.w, p.h).ok_or("the video is blank from start to end")?
        }
    };
    let main = crop::snap(lay.main, &p, hdr.as_ref(), if o.rect.is_some() { 0 } else { o.trim });
    if main.w() == p.w && main.h() == p.h {
        println!("  No bars found.");
        return Ok(Outcome::Nothing);
    }
    if main.w() < 16 || main.h() < 16 {
        return Err("almost nothing would be left of the picture".into());
    }
    let sides = [("left", main.l), ("right", p.w - main.r), ("top", main.t), ("bottom", p.h - main.b)];
    let sides: Vec<String> = sides.iter().filter(|s| s.1 > 0).map(|s| format!("{} {}", s.0, s.1)).collect();
    let note = if p.rotated { ", before rotation" } else { "" };
    println!("  Bars: {} px{note}", sides.join(", "));
    println!("  {} -> {}", dims(p.w, p.h), dims(main.w(), main.h()));

    let pieces = if lay.stretches.is_empty() { vec![] } else { crop::pieces(t, f, &p, &packets, &lay, o.tol)? };
    let changes: Vec<crop::Change> = pieces.iter().flat_map(|x| x.changes.iter().copied()).collect();
    let span = |a: f64, b: f64| format!("{} to {} ({:.1} s)", clock(a), clock(b), b - a);
    if !changes.is_empty() {
        println!("  The picture goes outside that area here:");
        for c in changes.iter().take(5) {
            println!(
                "    {}  {}",
                span(p.secs(c.first) - p.start, p.secs(c.last) - p.start),
                dims(c.area.w(), c.area.h())
            );
        }
        if changes.len() > 5 {
            println!("    and {} more", changes.len() - 5);
        }
    }

    let mut reencode = o.reencode;
    if hdr.is_none() && !reencode {
        println!("  {} video has no lossless crop. It has to be encoded again.", p.codec.to_uppercase());
        if o.scan {
            return Ok(Outcome::Done);
        }
        if !interactive() {
            println!("  Add --reencode to do that.");
            return Ok(Outcome::Undecided);
        }
        reencode = matches!(ask("  Encode again at very high quality? [Y/n] ").to_lowercase().as_str(), "" | "y" | "yes");
        if !reencode {
            return Ok(Outcome::Nothing);
        }
    }
    if o.scan {
        return Ok(Outcome::Done);
    }

    let redo: f64 = pieces
        .iter()
        .filter(|x| !x.changes.is_empty())
        .map(|x| x.end.map_or(p.start + p.dur, |e| p.secs(e)) - p.secs(x.start))
        .sum();
    let untouched = pieces.iter().any(|x| x.changes.is_empty());
    let cost = if untouched {
        format!("{redo:.0} s re-encoded, the rest untouched")
    } else {
        "all of it re-encoded, it has no clean place to cut".to_string()
    };
    let mut mode = if changes.is_empty() { Mode::Crop } else { o.mode };
    if mode == Mode::Ask {
        if !interactive() {
            println!("  Choose with --mode fit, split or crop.");
            return Ok(Outcome::Undecided);
        }
        println!();
        if reencode {
            println!("  1  fit    one file, those parts shrunk to fit inside");
        } else {
            println!("  1  fit    one file, those parts shrunk to fit ({cost})");
            if pieces.len() > 1 {
                println!("  2  split  {} files, each cropped its own way (fully lossless)", pieces.len());
            }
        }
        println!("  3  crop   one file, those parts lose their edges{}", if reencode { "" } else { " (fully lossless)" });
        println!("  4  skip   do nothing");
        while mode == Mode::Ask {
            mode = match ask("  Which one? [1] ").as_str() {
                "" | "1" | "fit" => Mode::Fit,
                "2" | "split" if !reencode && pieces.len() > 1 => Mode::Split,
                "3" | "crop" => Mode::Crop,
                "4" | "skip" => Mode::Skip,
                _ => Mode::Ask,
            }
        }
    }
    if mode == Mode::Skip {
        println!("  Skipped.");
        return Ok(Outcome::Nothing);
    }
    if mode == Mode::Split && reencode {
        return Err("--mode split works without re-encoding only; use fit or crop".into());
    }

    let out = target(original, o.out.as_deref(), reencode);
    let job = crop::Job { t, src: f, original, p: &p, packets: &packets, main, hdr, trim: o.trim, lossless: o.lossless };
    let mut files = vec![out.clone()];
    let how_fit;
    let how = match (reencode, mode) {
        (true, m) => {
            job.reencode(if m == Mode::Fit { &changes } else { &[] }, &out)?;
            if o.lossless && m == Mode::Fit && !changes.is_empty() {
                "re-encoded, lossless except the shrunk parts"
            } else if o.lossless { "re-encoded, mathematically lossless" } else { "re-encoded at very high quality" }
        }
        (_, Mode::Split) => {
            files = job.split(&pieces, &out)?;
            "lossless, checked"
        }
        (_, Mode::Fit) => {
            job.fit(&pieces, &out)?;
            how_fit = format!("{cost}, checked");
            &how_fit
        }
        _ => {
            job.crop(&out)?;
            "lossless, checked"
        }
    };
    for x in files {
        println!("  Saved {} ({how})", x.display());
    }
    Ok(Outcome::Done)
}

/// Double-clicked or dropped onto in Explorer: we own the console window, and
/// it would vanish before anyone could read it.
#[cfg(windows)]
fn own_window() -> bool {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetConsoleProcessList(list: *mut u32, len: u32) -> u32;
    }
    let mut ids = [0u32; 2];
    unsafe { GetConsoleProcessList(ids.as_mut_ptr(), 2) == 1 }
}
#[cfg(not(windows))]
fn own_window() -> bool {
    false
}

/// Terminals paste a dropped file as quoted or backslash-escaped text.
fn dropped(line: &str) -> Vec<PathBuf> {
    if Path::new(line).exists() {
        return vec![line.into()];
    }
    let (mut out, mut cur, mut quote) = (Vec::new(), String::new(), None);
    let mut it = line.chars().peekable();
    while let Some(c) = it.next() {
        match (c, quote) {
            (c, Some(q)) if c == q => quote = None,
            (c, Some(_)) => cur.push(c),
            ('"', None) => quote = Some('"'),
            ('\'', None) => quote = Some('\''),
            ('\\', None) if cfg!(unix) => cur.extend(it.next()),
            (' ', None) => out.extend((!cur.is_empty()).then(|| std::mem::take(&mut cur).into())),
            (c, None) => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur.into());
    }
    out
}

const NO_FFMPEG: &str = if cfg!(windows) {
    "barless needs ffmpeg. Install it with:  winget install Gyan.FFmpeg\nThen open barless again."
} else if cfg!(target_os = "macos") {
    "barless needs ffmpeg. Install it with:  brew install ffmpeg"
} else {
    "barless needs ffmpeg. Install it with your package manager, e.g.:  sudo apt install ffmpeg"
};

fn main() {
    let code = run();
    if own_window() {
        ask("\nPress Enter to close.");
    }
    std::process::exit(code);
}

fn run() -> i32 {
    let mut o = match parse(std::env::args_os().skip(1)) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    let Some(t) = ff::find_tools() else {
        eprintln!("{NO_FFMPEG}");
        return 1;
    };
    if o.files.is_empty() {
        if !interactive() {
            print!("{HELP}");
            return 2;
        }
        o.files = dropped(&ask("Drop a video or folder here and press Enter: "));
    }
    let files = expand(std::mem::take(&mut o.files));
    if files.is_empty() {
        eprintln!("No videos found.");
        return 1;
    }
    let mut code = 0;
    for f in &files {
        match process(&t, f, &o) {
            Ok(Outcome::Undecided) => code = code.max(3),
            Ok(_) => {}
            Err(e) => {
                println!("  Failed: {e}");
                code = 1;
            }
        }
    }
    code
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropped_paths() {
        assert_eq!(dropped(r#""a b.mp4" c.mp4"#), [PathBuf::from("a b.mp4"), "c.mp4".into()]);
        assert_eq!(dropped("'a b.mp4'"), [PathBuf::from("a b.mp4")]);
        #[cfg(unix)]
        assert_eq!(dropped(r"a\ b.mp4 "), [PathBuf::from("a b.mp4")]);
    }

    #[test]
    fn clock_format() {
        assert_eq!(clock(0.04), "00:00.0");
        assert_eq!(clock(59.96), "01:00.0");
        assert_eq!(clock(3725.5), "1:02:05.5");
    }
}
