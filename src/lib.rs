//! Finds the bars around a video and crops them off without re-encoding.
pub mod crop;
pub mod detect;
pub mod engine;
pub mod ff;
mod patch;

/// Seconds as 1:02:05.5
pub fn clock(s: f64) -> String {
    let t = (s.max(0.0) * 10.0).round() as u64;
    let (h, m, s) = (t / 36000, t / 600 % 60, t % 600);
    let tail = format!("{m:02}:{:02}.{}", s / 10, s % 10);
    if h > 0 { format!("{h}:{tail}") } else { tail }
}
