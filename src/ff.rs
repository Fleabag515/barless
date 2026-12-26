//! Everything that talks to ffmpeg / ffprobe.
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;

pub type Res<T> = Result<T, String>;

pub struct Tools {
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
}

fn exe(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

/// Look next to the program, then on PATH.
pub fn find_tools() -> Option<Tools> {
    let mut dirs = Vec::new();
    if let Some(d) = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)) {
        dirs.push(d);
    }
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }
    dirs.into_iter()
        .map(|d| Tools { ffmpeg: d.join(exe("ffmpeg")), ffprobe: d.join(exe("ffprobe")) })
        .find(|t| t.ffmpeg.is_file() && t.ffprobe.is_file())
}

/// Build an argument list from a mix of string types.
#[macro_export]
macro_rules! args {
    ($($a:expr),* $(,)?) => {{
        #[allow(unused_mut)]
        let mut v: Vec<std::ffi::OsString> = Vec::new();
        $(v.push(std::ffi::OsString::from(&$a));)*
        v
    }};
}
pub type Args = Vec<std::ffi::OsString>;

#[derive(Clone, Debug)]
pub struct Probe {
    pub codec: String,
    pub w: usize,
    pub h: usize,
    pub pix_fmt: String,
    pub interlaced: bool,
    pub top_first: bool,
    /// Seeking lands exactly where asked (true for MP4/MOV and MKV/WebM).
    pub seekable: bool,
    /// Seconds per timestamp tick, as a fraction.
    pub tb: (i64, i64),
    pub rotation: f64,
    pub rotated: bool,
    pub color: Vec<(&'static str, String)>,
    /// Start of the whole file and its length, in seconds.
    pub start: f64,
    pub dur: f64,
}

impl Probe {
    pub fn secs(&self, pts: i64) -> f64 {
        pts as f64 * self.tb.0 as f64 / self.tb.1 as f64
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Packet {
    pub pts: Option<i64>,
    pub key: bool,
}

fn last_line(s: &str) -> String {
    s.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("unknown error").trim().to_string()
}

impl Tools {
    fn output(&self, bin: &Path, args: Args) -> Res<(String, String)> {
        let o = Command::new(bin)
            .args(args)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| format!("cannot run {}: {e}", bin.display()))?;
        let err = String::from_utf8_lossy(&o.stderr).into_owned();
        if !o.status.success() {
            return Err(last_line(&err));
        }
        Ok((String::from_utf8_lossy(&o.stdout).into_owned(), err))
    }

    pub fn probe(&self, f: &Path) -> Res<Probe> {
        let (out, _) = self.output(
            &self.ffprobe,
            args!["-v", "error", "-select_streams", "V:0", "-show_entries",
                "stream=codec_name,width,height,pix_fmt,field_order,time_base,color_range,color_space,color_transfer,color_primaries:stream_side_data=rotation:format=start_time,duration,format_name",
                "-of", "default=noprint_wrappers=1", f],
        )?;
        let m: HashMap<&str, &str> = out.lines().filter_map(|l| l.trim().split_once('=')).collect();
        let s = |k: &str| m.get(k).copied().unwrap_or("").to_string();
        let n = |k: &str| m.get(k).and_then(|v| v.parse::<f64>().ok());
        let (w, h) = (n("width").unwrap_or(0.0) as usize, n("height").unwrap_or(0.0) as usize);
        if w == 0 || h == 0 {
            return Err("no video found in this file".into());
        }
        let tb = s("time_base")
            .split_once('/')
            .and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?)))
            .ok_or("video has no time base")?;
        let color = [
            ("-color_range", "color_range"),
            ("-colorspace", "color_space"),
            ("-color_trc", "color_transfer"),
            ("-color_primaries", "color_primaries"),
        ]
        .into_iter()
        .map(|(flag, k)| (flag, s(k)))
        .filter(|(_, v)| !matches!(v.as_str(), "" | "unknown" | "reserved"))
        .collect();
        Ok(Probe {
            codec: s("codec_name"),
            w,
            h,
            pix_fmt: s("pix_fmt"),
            interlaced: !matches!(s("field_order").as_str(), "" | "progressive" | "unknown"),
            top_first: s("field_order").starts_with('t'),
            seekable: ["mov,", "matroska,"].iter().any(|k| s("format_name").starts_with(k)),
            tb,
            rotation: n("rotation").unwrap_or(0.0),
            rotated: n("rotation").map_or(false, |r| (r as i64).rem_euclid(180) == 90),
            color,
            start: n("start_time").unwrap_or(0.0),
            dur: n("duration").unwrap_or(0.0),
        })
    }

    /// Every video packet in file order.
    pub fn packets(&self, f: &Path) -> Res<Vec<Packet>> {
        let (out, _) = self.output(
            &self.ffprobe,
            args!["-v", "error", "-select_streams", "V:0", "-show_entries", "packet=pts,flags", "-of", "csv=p=0", f],
        )?;
        Ok(out
            .lines()
            .filter_map(|l| {
                let mut p = l.trim().split(',');
                let (pts, flags) = (p.next()?, p.next()?);
                Some(Packet { pts: pts.parse().ok(), key: flags.contains('K') })
            })
            .collect())
    }

    /// Header fields of the first H.264/HEVC sequence parameter set.
    pub fn sps(&self, f: &Path) -> Res<HashMap<String, i64>> {
        let (_, err) = self.output(
            &self.ffmpeg,
            args!["-hide_banner", "-v", "verbose", "-i", f, "-map", "0:V:0", "-c", "copy", "-bsf:v", "trace_headers",
                "-frames:v", "1", "-f", "null", "-"],
        )?;
        let (mut m, mut inside) = (HashMap::new(), false);
        for l in err.lines() {
            // "[trace_headers @ 0x..] 51   pic_width_in_mbs_minus1   0000 = 119"
            let l = l.rsplit_once("] ").map_or(l, |x| x.1).trim();
            if l == "Sequence Parameter Set" {
                if !m.is_empty() {
                    break;
                }
                inside = true;
            } else if inside {
                match l.rsplit_once(" = ") {
                    Some((left, v)) => {
                        if let (Some(k), Ok(v)) = (left.split_whitespace().nth(1), v.trim().parse()) {
                            m.entry(k.to_string()).or_insert(v);
                        }
                    }
                    None if !m.is_empty() => break,
                    None => {}
                }
            }
        }
        Ok(m)
    }

    /// Decode to 8-bit gray and hand each frame plus its timestamp to `cb`.
    pub fn gray_frames(
        &self,
        f: &Path,
        p: &Probe,
        input: Args,
        filter: &str,
        mut cb: impl FnMut(i64, &[u8]),
    ) -> Res<()> {
        let sep = if filter.is_empty() { "" } else { "," };
        let mut child = Command::new(&self.ffmpeg)
            .args(["-hide_banner", "-nostats", "-noautorotate", "-flags:v", "unaligned", "-copyts"])
            .args(input)
            .arg("-i")
            .arg(f)
            .args(["-map", "0:V:0", "-fps_mode", "passthrough", "-vf"])
            .arg(format!("{filter}{sep}showinfo=checksum=0,scale=in_range=full:out_range=full,format=gray"))
            .args(["-f", "rawvideo", "-"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("cannot run ffmpeg: {e}"))?;
        let err = BufReader::new(child.stderr.take().unwrap());
        let (tx, rx) = mpsc::channel();
        let size = format!("{}x{}", p.w, p.h);
        let log = std::thread::spawn(move || {
            let mut last = String::new();
            for l in err.split(b'\n').map_while(Result::ok) {
                let l = String::from_utf8_lossy(&l).trim().to_string();
                if l.contains("showinfo") {
                    if let Some(x) = l.split(" pts:").nth(1) {
                        let pts = x.split_whitespace().next().and_then(|v| v.parse::<i64>().ok());
                        let same = l.split(" s:").nth(1).and_then(|x| x.split_whitespace().next()) == Some(&size);
                        let _ = tx.send((pts, same));
                    }
                } else if !l.is_empty() {
                    last = l;
                }
            }
            last
        });
        let mut out = child.stdout.take().unwrap();
        let mut buf = vec![0u8; p.w * p.h];
        while out.read_exact(&mut buf).is_ok() {
            match rx.recv() {
                Ok((_, false)) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("the video switches to another resolution partway, which barless cannot handle".into());
                }
                Ok((Some(pts), _)) => cb(pts, &buf),
                Ok((None, _)) => {}
                Err(_) => break,
            }
        }
        drop(out);
        let ok = child.wait().map_err(|e| e.to_string())?.success();
        let last = log.join().unwrap_or_default();
        // A smaller size can end the stream with a short, unread frame.
        if rx.try_iter().any(|x| !x.1) {
            return Err("the video switches to another resolution partway, which barless cannot handle".into());
        }
        if ok { Ok(()) } else { Err(format!("ffmpeg could not decode the video: {last}")) }
    }

    /// Run ffmpeg to write files, showing a percentage.
    pub fn run(&self, label: &str, dur: f64, args: Args) -> Res<()> {
        let mut child = Command::new(&self.ffmpeg)
            .args(["-hide_banner", "-v", "error", "-nostats", "-progress", "pipe:1", "-y"])
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("cannot run ffmpeg: {e}"))?;
        let mut err = child.stderr.take().unwrap();
        let log = std::thread::spawn(move || {
            let mut b = Vec::new();
            let _ = err.read_to_end(&mut b);
            String::from_utf8_lossy(&b).into_owned()
        });
        for l in BufReader::new(child.stdout.take().unwrap()).lines().map_while(Result::ok) {
            if let Some(us) = l.strip_prefix("out_time_us=").and_then(|v| v.parse::<f64>().ok()) {
                progress(label, if dur.is_finite() { us / 1e6 / dur } else { f64::NAN });
            }
        }
        let ok = child.wait().map_err(|e| e.to_string())?.success();
        progress_done();
        let log = log.join().unwrap_or_default();
        if ok { Ok(()) } else { Err(last_line(&log)) }
    }

    /// Checksums of decoded frames; `at` is seconds from the start of the file.
    pub fn frame_sums(&self, f: &Path, at: f64, filter: &str, limit: Args) -> Res<Vec<String>> {
        // "unaligned": older ffmpeg versions otherwise round the left edge.
        let mut a = args!["-v", "error", "-noautorotate", "-flags:v", "unaligned", "-ss", format!("{:.6}", at.max(0.0)), "-i", f, "-map", "0:V:0"];
        a.extend(limit);
        a.extend(args!["-fps_mode", "passthrough", "-vf", filter, "-f", "framemd5", "-"]);
        let (out, _) = self.output(&self.ffmpeg, a)?;
        Ok(out
            .lines()
            .filter(|l| !l.starts_with('#'))
            .filter_map(|l| l.rsplit(',').next().map(|s| s.trim().to_string()))
            .collect())
    }
}

fn tty() -> bool {
    use std::io::IsTerminal;
    std::io::stderr().is_terminal()
}

pub fn progress(label: &str, frac: f64) {
    if tty() {
        // Not a number: length unknown, show the label alone.
        let pct = if frac.is_finite() { format!("{:3.0}%", frac.clamp(0.0, 1.0) * 100.0) } else { "...".into() };
        eprint!("\r  {label} {pct} ");
        let _ = std::io::stderr().flush();
    }
}

pub fn progress_done() {
    if tty() {
        eprint!("\r{:60}\r", "");
    }
}
