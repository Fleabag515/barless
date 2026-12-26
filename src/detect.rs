//! Finding the bars. Works on plain 8-bit gray frames, knows nothing about ffmpeg.

/// Picture area in pixels; `r` and `b` are one past the last column / row.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rect {
    pub l: usize,
    pub t: usize,
    pub r: usize,
    pub b: usize,
}

impl Rect {
    pub fn full(w: usize, h: usize) -> Rect {
        Rect { l: 0, t: 0, r: w, b: h }
    }
    pub fn w(&self) -> usize {
        self.r.saturating_sub(self.l)
    }
    pub fn h(&self) -> usize {
        self.b.saturating_sub(self.t)
    }
    pub fn union(self, o: Rect) -> Rect {
        Rect { l: self.l.min(o.l), t: self.t.min(o.t), r: self.r.max(o.r), b: self.b.max(o.b) }
    }
    /// Is `self` inside `o`, give or take `tol` pixels?
    pub fn within(&self, o: &Rect, tol: usize) -> bool {
        self.l + tol >= o.l && self.t + tol >= o.t && self.r <= o.r + tol && self.b <= o.b + tol
    }
    fn near(&self, o: &Rect, tol: usize) -> bool {
        self.within(o, tol) && o.within(self, tol)
    }
}

fn median(px: impl Iterator<Item = u8>) -> u8 {
    let mut hist = [0usize; 256];
    let mut n = 0;
    for p in px {
        hist[p as usize] += 1;
        n += 1;
    }
    let mut seen = 0;
    for (v, c) in hist.iter().enumerate() {
        seen += c;
        if seen * 2 > n {
            return v as u8;
        }
    }
    0
}

/// How many pixels of a line may differ and still count as bar (compression specks).
fn allowed(len: usize) -> usize {
    len / 400
}

/// Bar rows from the top (or bottom) of `a`: every row is one flat shade, the
/// same shade as the outermost row.
fn flat_rows(px: &[u8], w: usize, a: Rect, tol: u8, from_bottom: bool) -> usize {
    let row = |y: usize| &px[y * w + a.l..y * w + a.r];
    let at = |i: usize| if from_bottom { a.b - 1 - i } else { a.t + i };
    let c = median(row(at(0)).iter().copied());
    (0..a.h())
        .take_while(|&i| row(at(i)).iter().filter(|p| p.abs_diff(c) > tol).count() <= allowed(a.w()))
        .count()
}

/// Same for columns. Counts row by row, because walking down columns is slow.
fn flat_cols(px: &[u8], w: usize, a: Rect, tol: u8, from_right: bool) -> usize {
    let first = if from_right { a.r - 1 } else { a.l };
    let col = || (a.t..a.b).map(|y| px[y * w + first]);
    let c = median(col());
    if col().filter(|p| p.abs_diff(c) > tol).count() > allowed(a.h()) {
        return 0;
    }
    let mut bad = vec![0u32; a.w()];
    for y in a.t..a.b {
        for (n, p) in bad.iter_mut().zip(&px[y * w + a.l..y * w + a.r]) {
            *n += (p.abs_diff(c) > tol) as u32;
        }
    }
    let ok = |n: &&u32| **n as usize <= allowed(a.h());
    if from_right { bad.iter().rev().take_while(ok).count() } else { bad.iter().take_while(ok).count() }
}

/// Peel flat bars off all four sides, again and again, so a gray border around
/// black bars comes off too. `None` means the whole frame is flat.
pub fn picture_area(px: &[u8], w: usize, h: usize, tol: u8) -> Option<Rect> {
    let mut a = Rect::full(w, h);
    // Where each side stood after its last real bar. A thin flat layer further
    // in only counts if a thick one follows; otherwise it is the soft edge of
    // the picture, peeled a few shades at a time.
    let mut solid = a;
    for _ in 0..8 {
        let before = a;
        a.t += flat_rows(px, w, a, tol, false);
        if a.t >= a.b {
            return None;
        }
        a.b -= flat_rows(px, w, a, tol, true);
        a.l += flat_cols(px, w, a, tol, false);
        if a.l >= a.r {
            return None;
        }
        a.r -= flat_cols(px, w, a, tol, true);
        if a == before {
            break;
        }
        const THICK: usize = 8;
        let real = |at_edge: bool, n: usize| at_edge || n >= THICK;
        if real(before.t == 0, a.t - before.t) {
            solid.t = a.t;
        }
        if real(before.b == h, before.b - a.b) {
            solid.b = a.b;
        }
        if real(before.l == 0, a.l - before.l) {
            solid.l = a.l;
        }
        if real(before.r == w, before.r - a.r) {
            solid.r = a.r;
        }
    }
    let a = solid;
    if a.w() < 32 || a.h() < 32 {
        return (a.w() >= 8 && a.h() >= 8).then_some(a);
    }
    let (sw, sh) = (a.w().min(24), a.h().min(24));
    Some(Rect {
        l: a.l + smear(px, w, a.l > 0, |i| Rect { r: a.l + i + 1, l: a.l + i, ..a }, |r| Rect { l: r.l - 1, r: r.l, ..r }, sw),
        r: a.r - smear(px, w, a.r < w, |i| Rect { l: a.r - i - 1, r: a.r - i, ..a }, |r| Rect { l: r.r, r: r.r + 1, ..r }, sw),
        t: a.t + smear(px, w, a.t > 0, |i| Rect { b: a.t + i + 1, t: a.t + i, ..a }, |r| Rect { t: r.t - 1, b: r.t, ..r }, sh),
        b: a.b - smear(px, w, a.b < h, |i| Rect { t: a.b - i - 1, b: a.b - i, ..a }, |r| Rect { t: r.b, b: r.b + 1, ..r }, sh),
    })
}

/// Heavy compression smears a faint ghost of the picture a few pixels into the
/// bar. Count the lines at an edge that are ghost: nearly bar-coloured, right
/// next to lines that clearly are not. `line(i)` is the i-th line inward and
/// `outside` the line just beyond one.
fn smear(
    px: &[u8],
    w: usize,
    has_bar: bool,
    line: impl Fn(usize) -> Rect,
    outside: impl Fn(Rect) -> Rect,
    depth: usize,
) -> usize {
    if !has_bar {
        return 0;
    }
    let all = |r: Rect| (r.t..r.b).flat_map(move |y| px[y * w + r.l..y * w + r.r].iter().copied());
    let c = median(all(outside(line(0))));
    let dev: Vec<usize> = (0..depth).map(|i| all(line(i)).map(|p| p.abs_diff(c) as usize).sum()).collect();
    let peak = dev.iter().max().copied().unwrap_or(0);
    let n = dev.iter().take(8).take_while(|d| **d * 5 < peak).count();
    // A ghost ends in a jump. A slow rise is a picture with a soft, dark edge.
    if n > 0 && dev[n] >= dev[n - 1] * 2 { n } else { 0 }
}

#[derive(Clone, Copy, Debug)]
pub struct Sample {
    pub pts: i64,
    pub area: Option<Rect>,
}

/// A stretch where the picture reaches outside the main area.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stretch {
    /// Last sample that still fits before it, first one that fits after it.
    pub before: Option<i64>,
    pub after: Option<i64>,
}

#[derive(Debug)]
pub struct Layout {
    pub main: Rect,
    pub stretches: Vec<Stretch>,
}

pub const SLACK: usize = 3;

/// The area most samples agree on, and how many agree.
fn most_common(areas: &[Rect], tol: usize) -> (Rect, usize) {
    let mut counts: std::collections::HashMap<Rect, usize> = Default::default();
    for a in areas {
        *counts.entry(*a).or_default() += 1;
    }
    let mut list: Vec<_> = counts.into_iter().collect();
    list.sort_by_key(|(a, n)| (std::cmp::Reverse(*n), a.l, a.t, a.r, a.b));
    let score = |a: &Rect| list.iter().filter(|(o, _)| o.near(a, tol)).map(|x| x.1).sum::<usize>();
    // The winner is nearly always among the most frequent exact values.
    let (best, n) = list.iter().take(500).map(|(a, _)| (*a, score(a))).fold(
        (list[0].0, 0),
        |m, x| if x.1 > m.1 { x } else { m },
    );
    (best, n)
}

/// Work out the main picture area over the whole video and where it changes shape.
/// Dark scenes make the area look too small, never too big, so a sample inside
/// the main area is normal and only one reaching outside it means something.
pub fn layout(samples: &[Sample], w: usize, h: usize) -> Option<Layout> {
    let areas: Vec<Rect> = samples.iter().filter_map(|s| s.area).collect();
    if areas.is_empty() {
        return None;
    }
    let (best, _) = most_common(&areas, SLACK);
    let group: Vec<Rect> = areas.iter().copied().filter(|a| a.near(&best, SLACK)).collect();
    // Edges wobble by a pixel; take an outer value, but not a one-off.
    let pick = |mut v: Vec<usize>, outer_low: bool| {
        v.sort_unstable();
        let i = v.len() / 10;
        if outer_low { v[i] } else { v[v.len() - 1 - i] }
    };
    let mut main = Rect {
        l: pick(group.iter().map(|a| a.l).collect(), true),
        t: pick(group.iter().map(|a| a.t).collect(), true),
        r: pick(group.iter().map(|a| a.r).collect(), false),
        b: pick(group.iter().map(|a| a.b).collect(), false),
    };

    let small = (w.max(h) / 50).max(SLACK + 1);
    // Taller and wider at once: not a rotation. The usual cause is a dark video
    // with one bright spot, where the few bright frames show the real edges.
    while let Some(a) = areas.iter().find(|a| a.w() > main.w() + SLACK && a.h() > main.h() + SLACK) {
        main = main.union(*a);
    }

    // Reaching out a little is a dim edge we missed, not a change of shape.
    loop {
        let grown = areas.iter().filter(|a| a.within(&main, small)).fold(main, |m, a| {
            if a.within(&m, SLACK) { m } else { m.union(*a) }
        });
        if grown == main {
            break;
        }
        main = grown;
    }

    let outside: Vec<Rect> = areas.iter().copied().filter(|a| !a.within(&main, SLACK)).collect();
    let mut stretches = find_stretches(samples, &main);
    // Many short bursts with no common shape: a dark video whose true edge we
    // only see now and then. Keep everything that was ever visible.
    if stretches.len() > 6 && most_common(&outside, 8).1 * 2 < outside.len() {
        main = outside.iter().fold(main, |m, a| m.union(*a));
        stretches.clear();
    }
    Some(Layout { main, stretches })
}

fn find_stretches(samples: &[Sample], main: &Rect) -> Vec<Stretch> {
    let mut out = Vec::new();
    let (mut before, mut open) = (None, None);
    for s in samples {
        let Some(a) = s.area else { continue };
        if a.within(main, SLACK) {
            if let Some(b) = open.take() {
                out.push(Stretch { before: b, after: Some(s.pts) });
            }
            before = Some(s.pts);
        } else if open.is_none() {
            open = Some(before);
        }
    }
    if let Some(b) = open {
        out.push(Stretch { before: b, after: None });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Frame with `bg` everywhere and a busy picture inside `a`.
    fn frame(w: usize, h: usize, bg: u8, a: Rect) -> Vec<u8> {
        let mut px = vec![bg; w * h];
        for y in a.t..a.b {
            for x in a.l..a.r {
                px[y * w + x] = 60 + ((x * 37 + y * 91) % 190) as u8;
            }
        }
        px
    }
    fn rect(l: usize, t: usize, r: usize, b: usize) -> Rect {
        Rect { l, t, r, b }
    }

    #[test]
    fn finds_bars_of_any_shade() {
        for bg in [0, 16, 40, 128, 255] {
            for a in [rect(60, 0, 140, 100), rect(0, 20, 200, 80), rect(30, 10, 150, 90), rect(0, 0, 200, 97)] {
                assert_eq!(picture_area(&frame(200, 100, bg, a), 200, 100, 10), Some(a), "{bg} {a:?}");
            }
        }
    }

    #[test]
    fn peels_a_border_around_bars() {
        let a = rect(80, 10, 120, 90);
        let mut px = frame(200, 100, 16, a);
        for y in 0..100 {
            for x in 0..200 {
                if x < 10 || x >= 190 || y < 10 || y >= 90 {
                    px[y * 200 + x] = 128;
                }
            }
        }
        assert_eq!(picture_area(&px, 200, 100, 10), Some(a));
    }

    #[test]
    fn different_shade_per_side_and_noise() {
        let a = rect(50, 0, 150, 100);
        let mut px = frame(200, 100, 16, a);
        for y in 0..100 {
            for x in 0..200 {
                if x >= 150 {
                    px[y * 200 + x] = 90;
                }
                if !(50..150).contains(&x) {
                    px[y * 200 + x] += ((x * 7 + y * 13) % 5) as u8;
                }
            }
        }
        assert_eq!(picture_area(&px, 200, 100, 10), Some(a));
    }

    #[test]
    fn compression_ghost_is_not_picture() {
        let a = rect(50, 0, 150, 100);
        let mut px = frame(200, 100, 16, a);
        for y in 0..100 {
            for x in [45, 46, 47, 48, 49, 150, 151] {
                px[y * 200 + x] = 16 + ((x + y) % 3 * 9) as u8;
            }
        }
        assert_eq!(picture_area(&px, 200, 100, 10), Some(a));
    }

    #[test]
    fn soft_dark_edge_is_picture() {
        let mut px = vec![16u8; 200 * 100];
        for y in 0..100 {
            for x in 60..200 {
                px[y * 200 + x] = (16 + (x - 59) * (2 + y % 5)).min(230) as u8;
            }
        }
        let a = picture_area(&px, 200, 100, 10).unwrap();
        assert!(a.l <= 64, "{a:?}");
    }

    #[test]
    fn blank_frame_is_none() {
        assert_eq!(picture_area(&vec![16; 200 * 100], 200, 100, 10), None);
    }

    fn samples(list: &[(usize, Option<Rect>)]) -> Vec<Sample> {
        list.iter()
            .flat_map(|(n, a)| std::iter::repeat(*a).take(*n))
            .enumerate()
            .map(|(i, area)| Sample { pts: i as i64, area })
            .collect()
    }

    #[test]
    fn rotation_in_the_middle_is_a_stretch() {
        let (tall, wide) = (rect(656, 0, 1264, 1080), Rect::full(1920, 1080));
        let s = samples(&[(100, Some(tall)), (2, None), (10, Some(wide)), (1, None), (90, Some(tall))]);
        let l = layout(&s, 1920, 1080).unwrap();
        assert_eq!(l.main, tall);
        assert_eq!(l.stretches, [Stretch { before: Some(99), after: Some(113) }]);
    }

    #[test]
    fn dark_scenes_do_not_shrink_the_picture() {
        let real = rect(0, 140, 1920, 940);
        let s = samples(&[(40, Some(rect(500, 300, 900, 700))), (60, Some(real)), (30, Some(rect(0, 200, 1920, 800)))]);
        let l = layout(&s, 1920, 1080).unwrap();
        assert_eq!((l.main, l.stretches.len()), (real, 0));
    }

    #[test]
    fn bright_spot_in_the_dark_is_not_the_picture() {
        let real = rect(0, 92, 1280, 628);
        let s = samples(&[(5, Some(real)), (60, Some(rect(500, 292, 700, 392))), (5, Some(real))]);
        let l = layout(&s, 1280, 720).unwrap();
        assert_eq!((l.main, l.stretches.len()), (real, 0));
    }

    #[test]
    fn mostly_dark_video_keeps_everything_seen() {
        let dark = rect(600, 400, 1300, 700);
        let mut list = vec![];
        for i in 0..12 {
            list.push((10, Some(dark)));
            list.push((1, Some(rect(500 - i * 40, 300 - i * 12, 1400 + i * 40, 800 + i * 10))));
        }
        let l = layout(&samples(&list), 1920, 1080).unwrap();
        assert_eq!(l.stretches.len(), 0);
        assert_eq!(l.main, rect(60, 168, 1840, 910));
    }
}
