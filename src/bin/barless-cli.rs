//! barless on the command line.
use barless::detect::Rect;
use barless::engine::{self, Mode, Settings};
use barless::ff::{self, Res, Tools};
use barless::clock;
use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};

const HELP: &str = "\
barless-cli - takes the bars off a video without re-encoding it

    barless-cli [options] <video or folder>...

  The original is never changed. The result is saved next to it as
  name.cropped.mp4.

When the picture changes shape partway (for example it rotates for 10 seconds):
  --mode ask     ask what to do (default)
  --mode fit     one file; parts that stick out are shrunk to fit
  --mode split   one file per shape, each cropped its own way
  --mode crop    one file, fully lossless; parts that stick out lose their edges
  --mode skip    leave such videos alone

Options:
  -n, --scan           only report what was found, write nothing
  -i, --ignore-overlays  crop to the main picture even when title bars, call
                       buttons or the mouse show up on the bars
      --keyframe-cuts  split without any encoding; cuts may be seconds off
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
enum Choice {
    Ask,
    Skip,
    Do(Mode),
}

struct Opts {
    mode: Choice,
    scan: bool,
    set: Settings,
    files: Vec<PathBuf>,
}

fn parse(args: impl Iterator<Item = std::ffi::OsString>) -> Res<Opts> {
    let mut o = Opts { mode: Choice::Ask, scan: false, set: Settings::default(), files: vec![] };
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
                    "ask" => Choice::Ask,
                    "fit" => Choice::Do(Mode::Fit),
                    "split" => Choice::Do(Mode::Split),
                    "crop" => Choice::Do(Mode::Crop),
                    "skip" => Choice::Skip,
                    x => return Err(format!("unknown mode '{x}': use ask, fit, split, crop or skip")),
                }
            }
            "-n" | "--scan" => o.scan = true,
            "-o" | "--out" => o.set.out = Some(value()?.into()),
            "-i" | "--ignore-overlays" => o.set.ignore = true,
            "--keyframe-cuts" => o.set.exact = false,
            "--reencode" => o.set.reencode = true,
            "--lossless" => o.set.lossless = true,
            "--thorough" => o.set.thorough = true,
            "--trim" => o.set.trim = number(value()?, 1000)?,
            "--tolerance" => o.set.tol = number(value()?, 100)? as u8,
            "--rect" => {
                let v = value()?.to_string_lossy().into_owned();
                let n: Vec<usize> = v.split(':').filter_map(|x| x.parse().ok()).collect();
                match n[..] {
                    [w, h, x, y] if w > 0 && h > 0 && v.split(':').count() == 4 => o.set.rect = Some(Rect { l: x, t: y, r: x.saturating_add(w), b: y.saturating_add(h) }),
                    _ => return Err("--rect needs W:H:X:Y, for example 608:1080:656:0".into()),
                }
            }
            _ => return Err(format!("unknown option {flag} (see --help)")),
        }
    }
    if o.set.lossless && !o.set.reencode {
        return Err("--lossless only goes with --reencode; the normal crop is already lossless".into());
    }
    Ok(o)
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

enum Outcome {
    Done,
    Nothing,
    /// A choice is needed and there is nobody to ask.
    Undecided,
}

/// Progress on one line of the terminal.
struct Line;
impl ff::Watch for Line {
    fn progress(&self, step: &str, part: Option<f64>) {
        if std::io::stderr().is_terminal() {
            let part = part.map_or("...".into(), |p| format!("{:3.0}%", p * 100.0));
            eprint!("\r  {step} {part}   ");
            let _ = std::io::stderr().flush();
        }
    }
    fn note(&self, text: &str) {
        clear();
        println!("  Note: {text}");
    }
}
fn clear() {
    if std::io::stderr().is_terminal() {
        eprint!("\r{:60}\r", "");
    }
}

fn process(t: &Tools, f: &Path, o: &Opts) -> Res<Outcome> {
    println!("{}", f.file_name().unwrap_or(f.as_os_str()).to_string_lossy());
    let mut set = o.set.clone();
    let near = set.out.clone().filter(|d| !o.scan && std::fs::create_dir_all(d).is_ok());
    let plan = engine::analyze(t, f, &set, near.as_deref());
    clear();
    let plan = plan?;
    let p = &plan.p;
    if plan.nothing_to_do() {
        println!("  No bars found.");
        return Ok(Outcome::Nothing);
    }
    if plan.full() {
        println!("  The picture fills the frame, except in some parts.");
    } else {
        let m = plan.main;
        let sides = [("left", m.l), ("right", p.w - m.r), ("top", m.t), ("bottom", p.h - m.b)];
        let sides: Vec<String> = sides.iter().filter(|s| s.1 > 0).map(|s| format!("{} {}", s.0, s.1)).collect();
        println!("  Bars: {} px{}", sides.join(", "), if p.rotated { ", before rotation" } else { "" });
        println!("  {} -> {}", plan.dims(p.w, p.h), plan.dims(m.w(), m.h()));
    }
    if plan.spans.len() > 1 {
        println!("  The picture changes shape:");
        for s in plan.spans.iter().take(8) {
            let (a, b) = plan.times(s);
            println!("    {} to {} ({:.1} s)  {}", clock(a), clock(b), b - a, plan.dims(s.area.w(), s.area.h()));
        }
        if plan.spans.len() > 8 {
            println!("    and {} more", plan.spans.len() - 8);
        }
    }

    if !plan.lossless_possible() && !set.reencode {
        println!("  {} video has no lossless crop. It has to be encoded again.", p.codec.to_uppercase());
        if o.scan {
            return Ok(Outcome::Done);
        }
        if !interactive() {
            println!("  Add --reencode to do that.");
            return Ok(Outcome::Undecided);
        }
        set.reencode = matches!(ask("  Encode again at very high quality? [Y/n] ").to_lowercase().as_str(), "" | "y" | "yes");
        if !set.reencode {
            return Ok(Outcome::Nothing);
        }
    }
    if o.scan {
        return Ok(Outcome::Done);
    }

    let mut mode = if plan.spans.len() < 2 { Choice::Do(Mode::Crop) } else { o.mode };
    if mode == Choice::Ask {
        if !interactive() {
            println!("  Choose with --mode fit, split or crop.");
            return Ok(Outcome::Undecided);
        }
        let (fit, split) = if set.reencode { (0.0, 0.0) } else { engine::cost(t, &plan, &set)? };
        clear();
        let secs = |s: f64| if s < 0.05 { "fully lossless".to_string() } else { format!("{s:.1} s re-encoded, the rest untouched") };
        println!();
        let can_fit = !plan.full() && !plan.changes.is_empty();
        if can_fit {
            println!("  1  fit    one file, parts that stick out are shrunk to fit ({})", if set.reencode { "re-encoded".into() } else { secs(fit) });
        }
        if !set.reencode {
            println!("  2  split  {} files, each cropped its own way ({})", plan.spans.len(), secs(split));
        }
        if !plan.full() {
            let edge = if can_fit { ", parts that stick out lose their edges" } else { "" };
            println!("  3  crop   one file{edge}{}", if set.reencode { "" } else { " (fully lossless)" });
        }
        println!("  4  skip   do nothing");
        while mode == Choice::Ask {
            mode = match ask("  Which one? ").as_str() {
                "1" | "fit" if can_fit => Choice::Do(Mode::Fit),
                "2" | "split" if !set.reencode => Choice::Do(Mode::Split),
                "3" | "crop" if !plan.full() => Choice::Do(Mode::Crop),
                "4" | "skip" | "" => Choice::Skip,
                _ => Choice::Ask,
            }
        }
    }
    let Choice::Do(mode) = mode else {
        println!("  Skipped.");
        return Ok(Outcome::Nothing);
    };
    if plan.full() && mode != Mode::Split {
        println!("  Nothing to crop in one piece. Use split to crop those parts.");
        return Ok(Outcome::Nothing);
    }
    let done = engine::run(t, &plan, &set, mode);
    clear();
    let (files, how) = done?;
    println!("  {}{how}", how_prefix(files.len()));
    for x in files {
        println!("  Saved {}", x.display());
    }
    Ok(Outcome::Done)
}

fn how_prefix(n: usize) -> String {
    if n > 1 { format!("{n} files: ") } else { String::new() }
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
    "barless needs ffmpeg 6 or newer. Install it with:  winget install Gyan.FFmpeg\nThen open barless again."
} else if cfg!(target_os = "macos") {
    "barless needs ffmpeg 6 or newer. Install it with:  brew install ffmpeg"
} else {
    "barless needs ffmpeg 6 or newer. Install it with your package manager, e.g.:  sudo apt install ffmpeg\nIf that one is too old, put a newer ffmpeg and ffprobe next to barless."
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
    let files = engine::expand(std::mem::take(&mut o.files));
    if files.is_empty() {
        eprintln!("No videos found.");
        return 1;
    }
    ff::watch(Box::new(Line));
    let mut code = 0;
    for f in &files {
        match process(&t, f, &o) {
            Ok(Outcome::Undecided) => code = code.max(3),
            Ok(_) => {}
            Err(e) => {
                clear();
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
