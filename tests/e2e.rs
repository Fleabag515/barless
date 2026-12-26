//! Makes real videos with bars, runs the program on them and compares every
//! decoded frame with the original. Needs ffmpeg on PATH.
use std::path::{Path, PathBuf};
use std::process::Command;

const X264: &[&str] = &["-c:v", "libx264", "-preset", "veryfast", "-pix_fmt", "yuv420p"];
const X265: &[&str] = &["-c:v", "libx265", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-x265-params", "log-level=error:open-gop=0:keyint=60"];

struct Dir(PathBuf);
impl Dir {
    fn new(name: &str) -> Dir {
        let d = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
    fn files(&self) -> Vec<PathBuf> {
        let mut v: Vec<_> = std::fs::read_dir(&self.0).unwrap().map(|e| e.unwrap().path()).collect();
        v.sort();
        v
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

fn sh(bin: &str, args: &[&str]) -> String {
    let o = Command::new(bin).args(args).output().unwrap();
    assert!(o.status.success(), "{bin} {args:?}\n{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).into_owned()
}

/// `graph` must end in [v]; a tone of the same length is added.
fn make(f: &Path, graph: &str, secs: f64, enc: &[&str]) {
    let tone = format!("sine=d={secs}");
    let mut a = vec!["-v", "error", "-y", "-f", "lavfi", "-i", &tone, "-filter_complex", graph, "-map", "[v]", "-map", "0:a"];
    a.extend(enc);
    a.push(f.to_str().unwrap());
    sh("ffmpeg", &a);
}

fn barless(args: &[&str], f: &Path) -> (i32, String) {
    let o = Command::new(env!("CARGO_BIN_EXE_barless-cli")).args(args).arg(f).output().unwrap();
    let text = String::from_utf8_lossy(&o.stdout).into_owned() + &String::from_utf8_lossy(&o.stderr);
    println!("{text}");
    (o.status.code().unwrap(), text)
}

/// Checksum of every decoded frame.
fn sums(f: &Path, filter: &str) -> Vec<String> {
    sh("ffmpeg", &["-v", "error", "-noautorotate", "-flags:v", "unaligned", "-i", f.to_str().unwrap(), "-map", "0:v:0", "-fps_mode", "passthrough", "-vf", filter, "-f", "framemd5", "-"])
        .lines()
        .filter(|l| !l.starts_with('#'))
        .map(|l| l.rsplit(',').next().unwrap().trim().to_string())
        .collect()
}
fn sound(f: &Path) -> String {
    sh("ffmpeg", &["-v", "error", "-i", f.to_str().unwrap(), "-map", "0:a", "-c", "copy", "-f", "md5", "-"])
}
fn show(f: &Path, what: &str) -> String {
    sh("ffprobe", &["-v", "error", "-select_streams", "v:0", "-show_entries", what, "-of", "default=nk=1:nw=1", f.to_str().unwrap()]).trim().replace("\r", "")
}
fn times(f: &Path, stream: &str) -> Vec<f64> {
    let mut v: Vec<f64> = sh("ffprobe", &["-v", "error", "-select_streams", stream, "-show_entries", "packet=pts_time", "-of", "csv=p=0", f.to_str().unwrap()])
        .lines()
        .filter_map(|l| l.trim().trim_end_matches(',').parse().ok())
        .collect();
    v.sort_by(f64::total_cmp);
    v
}

/// Size stored in the container, which must agree with the video itself.
fn container_size(f: &Path) -> (usize, usize) {
    let d = std::fs::read(f).unwrap();
    let find = |pat: &[u8]| d.windows(pat.len()).position(|w| w == pat).unwrap();
    let be = |i: usize| (d[i] as usize) << 8 | d[i + 1] as usize;
    if d[..4] == [0x1a, 0x45, 0xdf, 0xa3] {
        let i = find(&[0xb0, 0x82]);
        let j = i + d[i..].windows(2).position(|w| w == [0xba, 0x82]).unwrap();
        (be(i + 2), be(j + 2))
    } else {
        let i = find(b"tkhd");
        assert_eq!(&d[i - 4..i], &[0, 0, 0, 92]);
        (be(i + 80), be(i + 84))
    }
}

/// Crop without re-encoding and compare the lot.
fn lossless(name: &str, file: &str, graph: &str, enc: &[&str], crop: (usize, usize, usize, usize)) {
    let d = Dir::new(name);
    let src = d.0.join(file);
    make(&src, graph, 4.0, enc);
    let before = std::fs::read(&src).unwrap();
    let (code, text) = barless(&[], &src);
    assert_eq!(code, 0, "{text}");
    assert_eq!(d.files().len(), 2, "{:?}", d.files());
    let out = d.0.join(file.replace('.', ".cropped."));
    let (w, h, x, y) = crop;
    assert_eq!(show(&out, "stream=width,height"), format!("{w}\n{h}"));
    assert_eq!(container_size(&out), (w, h));
    assert!(sums(&out, "null") == sums(&src, &format!("crop={w}:{h}:{x}:{y}:exact=1")), "frames differ");
    assert_eq!(sound(&out), sound(&src));
    assert_eq!(std::fs::read(&src).unwrap(), before, "original was touched");
}

#[test]
fn black_side_bars_h264() {
    lossless("sides", "a.mp4", "testsrc2=s=404x720:r=30:d=4,pad=1280:720:438:0[v]", X264, (404, 720, 438, 0));
}

#[test]
fn gray_top_and_bottom_hevc_mkv() {
    lossless("gray", "a.mkv", "testsrc2=s=1280x536:r=30:d=4,pad=1280:720:0:92:gray[v]", X265, (1280, 536, 0, 92));
}

#[test]
fn border_around_bars_mov() {
    let g = "testsrc2=s=300x640:r=30:d=4,pad=1200:640:450:0:black,pad=1280:720:40:40:0x777777[v]";
    lossless("border", "a.mov", g, X264, (300, 640, 490, 40));
}

#[test]
fn ten_bit_hevc() {
    let mut e = X265.to_vec();
    e[5] = "yuv420p10le";
    e.extend(["-tag:v", "hvc1"]);
    lossless("tenbit", "a.mp4", "testsrc2=s=404x720:r=30:d=4,pad=1280:720:438:0[v]", &e, (404, 720, 438, 0));
}

#[test]
fn odd_edges_leave_no_bar() {
    // Picture from 437 to 844: the nearest allowed crop inside is 438 to 844.
    let g = "testsrc2=s=408x720:r=30:d=4,format=yuv444p,crop=407:720:0:0:exact=1,pad=1280:720:437:0[v]";
    lossless("odd", "a.mp4", g, X264, (406, 720, 438, 0));
}

#[test]
fn full_frame_is_left_alone() {
    let d = Dir::new("full");
    let src = d.0.join("a.mp4");
    make(&src, "testsrc2=s=640x360:r=30:d=3[v]", 3.0, X264);
    let (code, text) = barless(&[], &src);
    assert!(code == 0 && text.contains("No bars"), "{text}");
    assert_eq!(d.files().len(), 1);
}

#[test]
fn phone_rotation_flag_is_kept() {
    let d = Dir::new("flag");
    let (a, src) = (d.0.join("raw.mp4"), d.0.join("a.mp4"));
    make(&a, "testsrc2=s=1280x536:r=30:d=4,pad=1280:720:0:92[v]", 4.0, X264);
    sh("ffmpeg", &["-v", "error", "-display_rotation", "90", "-i", a.to_str().unwrap(), "-c", "copy", src.to_str().unwrap()]);
    assert_eq!(barless(&[], &src).0, 0);
    let out = d.0.join("a.cropped.mp4");
    assert_eq!(show(&out, "stream_side_data=rotation"), show(&src, "stream_side_data=rotation"));
    assert!(sums(&out, "null") == sums(&src, "crop=1280:536:0:92:exact=1"));
}

/// Tall picture, wide between `a` and `b` seconds, tall again.
fn rotating(f: &Path, a: f64, b: f64, end: f64, enc: &[&str]) {
    let tall = |d: f64| format!("testsrc2=s=404x720:r=30:d={d},pad=1280:720:438:0,setsar=1");
    let g = format!(
        "{}[a];testsrc2=s=1280x720:r=30:d={},setsar=1[b];{}[c];[a][b][c]concat=n=3[v]",
        tall(a), b - a, tall(end - b)
    );
    make(f, &g, end, enc);
}

fn fit(name: &str, file: &str, enc: &[&str], max_redone: usize) {
    let d = Dir::new(name);
    let src = d.0.join(file);
    rotating(&src, 5.0, 7.0, 13.0, enc);
    let (code, text) = barless(&["--mode", "fit"], &src);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("00:05.0 to 00:07.0"), "{text}");
    let out = d.0.join(file.replace('.', ".cropped."));
    assert_eq!(d.files().len(), 2, "{:?}", d.files());
    assert_eq!(container_size(&out), (404, 720));
    let (o, s) = (sums(&out, "null"), sums(&src, "crop=404:720:438:0:exact=1"));
    assert_eq!(o.len(), s.len());
    let changed: Vec<usize> = (0..o.len()).filter(|&i| o[i] != s[i]).collect();
    println!("re-encoded {}..={}", changed[0], changed[changed.len() - 1]);
    assert!(changed.len() <= max_redone && changed[0] <= 150 && changed[changed.len() - 1] >= 209, "{}", changed.len());
    assert_eq!(sound(&out), sound(&src));
    // Same frame times relative to the sound.
    let rel = |f: &Path| -> Vec<f64> { let a = times(f, "a:0")[0]; times(f, "v:0").iter().map(|t| t - a).collect() };
    for (x, y) in rel(&out).iter().zip(rel(&src)) {
        assert!((x - y).abs() < 0.003, "{x} {y}");
    }
    // The wide picture is really in there, shrunk to 404 wide and 228 tall.
    let g = sh("ffmpeg", &["-v", "error", "-ss", "6", "-i", out.to_str().unwrap(), "-frames:v", "1", "-vf",
        "crop=404:200:0:20,signalstats,metadata=print:key=lavfi.signalstats.YMAX:file=-", "-f", "null", "-"]);
    let top: f64 = g.trim().rsplit('=').next().unwrap().parse().unwrap();
    assert!(top < 25.0, "expected a black strip above the shrunk part, got {top}");
}

#[test]
fn fit_h264_mp4() {
    fit("fit264", "a.mp4", X264, 60);
}

#[test]
fn fit_h264_change_between_keyframes() {
    // No keyframe at the rotation, so its surroundings are re-encoded too.
    let mut e = X264.to_vec();
    e.extend(["-g", "50", "-sc_threshold", "0", "-bf", "3"]);
    fit("fitgop", "a.mkv", &e, 100);
}

#[test]
fn fit_hevc_mp4() {
    let mut e = X265.to_vec();
    e.extend(["-tag:v", "hvc1"]);
    fit("fit265", "a.mp4", &e, 130);
}

#[test]
fn fit_hevc_mkv() {
    fit("fit265mkv", "a.mkv", X265, 130);
}

#[test]
fn fit_rare_keyframes() {
    let mut e = X264.to_vec();
    e.extend(["-g", "120", "-sc_threshold", "0"]);
    fit("fitrare", "a.mp4", &e, 120);
}

#[test]
fn split_and_crop_keep_every_pixel() {
    let d = Dir::new("split");
    let src = d.0.join("a.mp4");
    let mut e = X264.to_vec();
    // Few threads: then the frames looked at first end right on the change.
    e.extend(["-force_key_frames", "5,7", "-threads", "4"]);
    rotating(&src, 5.0, 7.0, 10.0, &e);
    assert_eq!(barless(&[], &src).0, 3, "must not guess when nobody can answer");
    assert_eq!(d.files().len(), 1);

    assert_eq!(barless(&["--mode", "split"], &src).0, 0);
    assert_eq!(d.files().len(), 4, "{:?}", d.files());
    let part = |n: usize| d.0.join(format!("a.cropped.part{n}.mp4"));
    let tall = sums(&src, "crop=404:720:438:0:exact=1");
    let wide = sums(&src, "null");
    assert!(sums(&part(1), "null") == tall[..150]);
    assert!(sums(&part(2), "null") == wide[150..210]);
    assert!(sums(&part(3), "null") == tall[210..]);
    for n in 1..=3 {
        let (v, a) = (times(&part(n), "v:0"), times(&part(n), "a:0"));
        assert!((v[0] - a[0]).abs() < 0.05, "part {n}: {} {}", v[0], a[0]);
        assert!((v[v.len() - 1] - a[a.len() - 1]).abs() < 0.08, "part {n}");
    }

    assert_eq!(barless(&["--mode", "crop"], &src).0, 0);
    // The plain name is taken by the parts, so this one gets a number.
    assert!(sums(&d.0.join("a.cropped-2.mp4"), "null") == tall);
}

#[test]
fn vp9_needs_reencode_and_can_be_lossless() {
    let d = Dir::new("vp9");
    let src = d.0.join("a.webm");
    make(&src, "testsrc2=s=404x720:r=30:d=2,pad=1280:720:438:0[v]", 2.0, &["-c:v", "libvpx-vp9", "-deadline", "realtime", "-cpu-used", "8", "-pix_fmt", "yuv420p"]);
    assert_eq!(barless(&[], &src).0, 3);
    assert_eq!(barless(&["--reencode", "--lossless"], &src).0, 0);
    assert!(sums(&d.0.join("a.cropped.mkv"), "null") == sums(&src, "crop=404:720:438:0:exact=1"));
}

#[test]
fn ts_with_rare_keyframes_keeps_the_wide_part() {
    let d = Dir::new("ts");
    let src = d.0.join("a.ts");
    let mut e = X264.to_vec();
    e.extend(["-g", "600", "-sc_threshold", "0"]);
    rotating(&src, 5.0, 7.0, 10.0, &e);
    let (code, text) = barless(&["--scan"], &src);
    assert!(code == 0 && text.contains("00:05.0 to 00:07.0"), "{text}");
    let (code, text) = barless(&["--mode", "split", "--keyframe-cuts"], &src);
    assert!(code == 1 && text.contains("no place to cut"), "{text}");
    let (code, text) = barless(&["--mode", "fit"], &src);
    assert!(code == 0 && text.contains("all of it re-encoded"), "{text}");
    assert_eq!(d.files().len(), 2, "{:?}", d.files());
    assert_eq!(sums(&d.0.join("a.cropped.mkv"), "null").len(), 300);
}

#[test]
fn never_overwrites_anything() {
    let d = Dir::new("keep");
    let src = d.0.join("a.mp4");
    rotating(&src, 3.0, 4.0, 7.0, X264);
    std::fs::write(d.0.join("a.cropped.part2.mp4"), "mine").unwrap();
    std::fs::write(d.0.join("unfinished.a.cropped.mp4"), "mine").unwrap();
    assert_eq!(barless(&["--mode", "split"], &src).0, 0);
    assert_eq!(barless(&["--mode", "fit"], &src).0, 0);
    for f in ["a.cropped.part2.mp4", "unfinished.a.cropped.mp4"] {
        assert_eq!(std::fs::read(d.0.join(f)).unwrap(), b"mine");
    }
    assert_eq!(d.files().len(), 7, "{:?}", d.files());
}

#[test]
fn resolution_change_is_refused() {
    let d = Dir::new("res");
    let (a, b, src) = (d.0.join("1.ts"), d.0.join("2.ts"), d.0.join("a.ts"));
    make(&a, "testsrc2=s=404x720:r=30:d=3,pad=1280:720:438:0[v]", 3.0, X264);
    make(&b, "testsrc2=s=300x480:r=30:d=3,pad=640:480:170:0[v]", 3.0, X264);
    std::fs::write(&src, [std::fs::read(&a).unwrap(), std::fs::read(&b).unwrap()].concat()).unwrap();
    let (code, text) = barless(&["--mode", "crop"], &src);
    assert!(code == 1 && text.contains("resolution"), "{text}");
    assert_eq!(d.files().len(), 3);
}

#[test]
fn fit_open_gop_h264_in_a_folder_with_a_hash() {
    let mut e = X264.to_vec();
    e.extend(["-g", "30", "-sc_threshold", "0", "-bf", "0", "-x264-params", "open-gop=1"]);
    fit("open #1 it's", "a.mp4", &e, 100);
}

#[test]
fn slow_frame_rate_and_wide_pixels() {
    let d = Dir::new("slow");
    let src = d.0.join("a.mp4");
    make(&src, "testsrc2=s=404x720:r=1:d=12,pad=1280:720:438:0,setsar=4/3[v]", 12.0, X264);
    assert_eq!(barless(&[], &src).0, 0);
    let out = d.0.join("a.cropped.mp4");
    assert_eq!(show(&out, "stream=sample_aspect_ratio"), "4:3");
    assert!(sums(&out, "null") == sums(&src, "crop=404:720:438:0:exact=1"));
}

#[test]
fn trim_applies_to_split_and_lossless_refuses_odd_pixels() {
    let d = Dir::new("trim");
    let src = d.0.join("a.mp4");
    rotating(&src, 3.0, 4.0, 7.0, X264);
    assert_eq!(barless(&["--mode", "split", "--trim", "10"], &src).0, 0);
    assert_eq!(show(&d.0.join("a.cropped.part1.mp4"), "stream=width"), "384");
    assert_eq!(barless(&["--mode", "crop", "--trim", "900"], &src).0, 1);
    let deep = d.0.join("b.mkv");
    make(&deep, "testsrc2=s=404x720:r=30:d=1,pad=1280:720:438:0[v]", 1.0, &["-c:v", "ffv1", "-pix_fmt", "yuv420p16le"]);
    assert_eq!(barless(&["--reencode", "--lossless"], &deep).0, 1);
}

#[test]
fn fit_clip_trimmed_without_reencoding() {
    // Such clips begin with hidden frames that players skip.
    let d = Dir::new("elst");
    let (a, src) = (d.0.join("raw.mp4"), d.0.join("a.mp4"));
    let mut e = X264.to_vec();
    e.extend(["-g", "30"]);
    rotating(&a, 4.0, 5.0, 9.0, &e);
    sh("ffmpeg", &["-v", "error", "-ss", "1.4", "-i", a.to_str().unwrap(), "-c", "copy", src.to_str().unwrap()]);
    let (code, text) = barless(&["--mode", "fit"], &src);
    assert_eq!(code, 0, "{text}");
    let out = d.0.join("a.cropped.mp4");
    let (v, w) = (times(&src, "v:0"), times(&out, "v:0"));
    assert_eq!(v.len(), w.len());
    assert!(v[0] < -0.1 && v.iter().zip(&w).all(|(x, y)| (x - y).abs() < 0.003), "{} {}", v[0], w[0]);
    let (o, s) = (sums(&out, "null"), sums(&src, "crop=404:720:438:0:exact=1"));
    assert!(o.len() == s.len() && o[..30] == s[..30] && o[140..] == s[140..]);
}

/// Tall and wide in turns, with the shape changing far from any keyframe.
#[test]
fn split_cuts_on_the_exact_frame() {
    for (name, enc) in [("exact264", X264), ("exact265", X265)] {
        let d = Dir::new(name);
        let src = d.0.join("a.mkv");
        let tall = |s: f64| format!("testsrc2=s=404x720:r=30:d={s},pad=1280:720:438:0,setsar=1");
        let wide = |s: f64| format!("testsrc2=s=1280x720:r=30:d={s},setsar=1");
        let g = format!("{}[a];{}[b];{}[c];{}[d];[a][b][c][d]concat=n=4[v]", tall(4.5), wide(4.0), tall(1.2), wide(3.3));
        let mut e = enc.to_vec();
        if enc == X264 {
            e.extend(["-g", "50", "-sc_threshold", "0", "-bf", "3"]);
        }
        make(&src, &g, 13.0, &e);
        let (code, text) = barless(&["--mode", "split"], &src);
        assert_eq!(code, 0, "{text}");
        assert_eq!(d.files().len(), 5, "{:?}", d.files());
        let part = |n: usize| d.0.join(format!("a.cropped.part{n}.mkv"));
        let (t, w) = (sums(&src, "crop=404:720:438:0:exact=1"), sums(&src, "null"));
        let mut at = 0;
        for (n, len) in [(1, 135), (2, 120), (3, 36), (4, 99)] {
            let got = sums(&part(n), "null");
            assert_eq!(got.len(), len, "part {n}");
            let want = if n % 2 == 1 { &t[at..at + len] } else { &w[at..at + len] };
            let same = got.iter().zip(want).filter(|(a, b)| a == b).count();
            println!("part {n}: {same} of {len} untouched");
            assert_eq!(show(&part(n), "stream=width"), if n % 2 == 1 { "404" } else { "1280" });
            if n < 3 {
                assert!(same >= 30, "part {n}: only {same} of {len} untouched");
            }
            let (v, a) = (times(&part(n), "v:0"), times(&part(n), "a:0"));
            assert!((v[0] - a[0]).abs() < 0.05, "part {n}: {} {}", v[0], a[0]);
            assert!((v[len - 1] - a[a.len() - 1]).abs() < 0.08, "part {n}");
            at += len;
        }
    }
}

/// A call window: camera in the middle, sometimes a title bar or a button.
#[test]
fn overlays_can_be_ignored() {
    let d = Dir::new("call");
    let src = d.0.join("a.mkv");
    let g = "testsrc2=s=640x480:r=30:d=14[c];color=black:s=1280x720:r=30:d=14[k];[k][c]overlay=320:120,\
        drawbox=0:0:1280:24:0x303338:t=fill:enable='between(t,3,5.2)',drawbox=12:8:90:8:white:t=fill:enable='between(t,3,5.2)',\
        drawbox=620:640:44:44:red:t=fill:enable='between(t,8,9)',drawbox=632:656:20:8:white:t=fill:enable='between(t,8,9)'[v]";
    make(&src, g, 14.0, X264);
    let (_, text) = barless(&["--scan"], &src);
    assert!(text.contains("changes shape"), "{text}");
    let (code, text) = barless(&["--ignore-overlays"], &src);
    assert_eq!(code, 0, "{text}");
    assert_eq!(d.files().len(), 2, "{:?}", d.files());
    assert!(sums(&d.0.join("a.cropped.mkv"), "null") == sums(&src, "crop=640:480:320:120:exact=1"));
}

/// Every possible cut position, so no rounding can hide.
#[test]
fn cut_is_exact_wherever_it_falls() {
    let d = Dir::new("rounding");
    for (i, frames) in [61, 62, 63, 64, 65, 66].into_iter().enumerate() {
        let src = d.0.join(format!("{i}.mkv"));
        let g = format!(
            "testsrc2=s=202x360:r=30000/1001:d=9,trim=end_frame={frames},pad=640:360:218:0,setsar=1[a];testsrc2=s=640x360:r=30000/1001:d=9,trim=end_frame=90,setsar=1[b];[a][b]concat[v]"
        );
        make(&src, &g, 5.0, &[X264, &["-g", "30", "-sc_threshold", "0", "-threads", "4"]].concat());
        assert_eq!(barless(&["--mode", "split"], &src).0, 0);
        for (n, len) in [(1, frames), (2, 90)] {
            assert_eq!(sums(&d.0.join(format!("{i}.cropped.part{n}.mkv")), "null").len(), len, "file {i} part {n}");
        }
    }
}
