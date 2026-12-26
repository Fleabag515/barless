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
    /// Shared area as a part of the combined area, 0 to 1.
    fn overlap(&self, o: &Rect) -> f64 {
        let both = Rect { l: self.l.max(o.l), t: self.t.max(o.t), r: self.r.min(o.r), b: self.b.min(o.b) };
        let size = |r: &Rect| (r.w() * r.h()) as f64;
        size(&both) / (size(self) + size(o) - size(&both)).max(1.0)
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

/// Like `picture_area`, but looks past thin or small things lying in the bars:
/// a title bar, call buttons, a mouse pointer. Finds the one big block.
pub fn main_block(px: &[u8], w: usize, h: usize, tol: u8) -> Option<Rect> {
    let a = picture_area(px, w, h, tol)?;
    // Shades that count as bar: those found on at least two of the frame's
    // sides or right outside the area. A title bar is on one side only.
    let mut votes: Vec<(u8, [bool; 4])> = Vec::new();
    let full = Rect::full(w, h);
    let lines = [
        Some(Rect { b: 1, ..full }),
        Some(Rect { t: h - 1, ..full }),
        Some(Rect { r: 1, ..full }),
        Some(Rect { l: w - 1, ..full }),
        (a.t > 0).then(|| Rect { t: a.t - 1, b: a.t, ..a }),
        (a.b < h).then(|| Rect { t: a.b, b: a.b + 1, ..a }),
        (a.l > 0).then(|| Rect { l: a.l - 1, r: a.l, ..a }),
        (a.r < w).then(|| Rect { l: a.r, r: a.r + 1, ..a }),
    ];
    for (i, line) in lines.into_iter().enumerate().filter_map(|(i, l)| Some((i, l?))) {
        let all = || (line.t..line.b).flat_map(|y| px[y * w + line.l..y * w + line.r].iter().copied());
        let c = median(all());
        if all().filter(|p| p.abs_diff(c) <= tol).count() * 10 >= line.w() * line.h() * 6 {
            match votes.iter_mut().find(|v| v.0.abs_diff(c) <= tol / 2) {
                Some(v) => v.1[i % 4] = true,
                None => {
                    let mut on = [false; 4];
                    on[i % 4] = true;
                    votes.push((c, on));
                }
            }
        }
    }
    let shades: Vec<u8> = votes.into_iter().filter(|v| v.1.iter().filter(|x| **x).count() >= 2).map(|v| v.0).collect();
    if shades.is_empty() {
        return Some(a);
    }
    let mut is_bar = [false; 256];
    for (v, b) in is_bar.iter_mut().enumerate() {
        *b = shades.iter().any(|c| c.abs_diff(v as u8) <= tol);
    }
    let mut area = a;
    for _ in 0..2 {
        let rows: Vec<u32> = (area.t..area.b)
            .map(|y| px[y * w + area.l..y * w + area.r].iter().filter(|p| !is_bar[**p as usize]).count() as u32)
            .collect();
        let (t, b) = biggest_band(&rows)?;
        let (t, b) = (area.t + t, area.t + b);
        let mut cols = vec![0u32; area.w()];
        for y in t..b {
            for (n, p) in cols.iter_mut().zip(&px[y * w + area.l..y * w + area.r]) {
                *n += !is_bar[*p as usize] as u32;
            }
        }
        let (l, r) = biggest_band(&cols)?;
        area = Rect { l: area.l + l, r: area.l + r, t, b };
    }
    if area.w() < 16 || area.h() < 16 {
        return None;
    }
    // What gets left out must be mostly bar, or it was picture after all.
    let (mut bar, mut total) = (0usize, 0usize);
    for y in a.t..a.b {
        for x in a.l..a.r {
            if y < area.t || y >= area.b || x < area.l || x >= area.r {
                total += 1;
                bar += is_bar[px[y * w + x] as usize] as usize;
            }
        }
    }
    Some(if bar * 10 >= total * 6 { area } else { a })
}

/// Longest stretch of lines that are well filled, bridging small dark gaps.
fn biggest_band(n: &[u32]) -> Option<(usize, usize)> {
    let mut sorted = n.to_vec();
    sorted.sort_unstable();
    let high = sorted[sorted.len() * 9 / 10];
    let need = (high / 4).max(1);
    let gap = (n.len() / 100).max(2);
    let (mut best, mut cur): (Option<(usize, usize)>, Option<(usize, usize)>) = (None, None);
    for (i, v) in n.iter().enumerate() {
        if *v < need {
            continue;
        }
        cur = match cur {
            Some((s, e)) if i - e <= gap => Some((s, i + 1)),
            _ => Some((i, i + 1)),
        };
        let (s, e) = cur.unwrap();
        if best.map_or(true, |(a, b)| e - s > b - a) {
            best = cur;
        }
    }
    best
}

/// Does the picture start abruptly at every bar, along most of each side? True
/// for a real frame edge, false for a bright spot in a dark scene.
pub fn sharp_edges(px: &[u8], w: usize, h: usize, a: Rect, tol: u8) -> bool {
    if a.w() < 16 || a.h() < 16 {
        return false;
    }
    let side = |out: Rect, inn: Rect| {
        let c = median((out.t..out.b).flat_map(|y| px[y * w + out.l..y * w + out.r].iter().copied()));
        let n = (inn.t..inn.b).flat_map(|y| &px[y * w + inn.l..y * w + inn.r]).filter(|p| p.abs_diff(c) > tol).count();
        n * 2 >= inn.w() * inn.h()
    };
    (a.l < 3 || side(Rect { l: a.l - 3, r: a.l - 2, ..a }, Rect { l: a.l + 2, r: a.l + 3, ..a }))
        && (a.r + 3 > w || side(Rect { l: a.r + 2, r: a.r + 3, ..a }, Rect { l: a.r - 3, r: a.r - 2, ..a }))
        && (a.t < 3 || side(Rect { t: a.t - 3, b: a.t - 2, ..a }, Rect { t: a.t + 2, b: a.t + 3, ..a }))
        && (a.b + 3 > h || side(Rect { t: a.b + 2, b: a.b + 3, ..a }, Rect { t: a.b - 3, b: a.b - 2, ..a }))
}

/// How frames are looked at.
#[derive(Clone, Copy, Debug)]
pub struct Look {
    pub tol: u8,
    /// Ignore brief or small things in the bars.
    pub ignore: bool,
}

impl Look {
    pub fn sample(&self, pts: i64, px: &[u8], w: usize, h: usize) -> Sample {
        let all = picture_area(px, w, h, self.tol);
        let area = if self.ignore { all.and_then(|_| main_block(px, w, h, self.tol)) } else { all };
        Sample { pts, area, all, sharp: area.map_or(false, |a| sharp_edges(px, w, h, a, self.tol)) }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Sample {
    pub pts: i64,
    pub area: Option<Rect>,
    /// Everything that is not bar, overlays included.
    pub all: Option<Rect>,
    pub sharp: bool,
}

impl Sample {
    /// Could this frame belong to a part with this shape? Dark frames look
    /// smaller than they are, so smaller is fine unless its edges are sharp.
    pub fn fits(&self, shape: &Rect) -> bool {
        self.all.map_or(false, |a| a.near(shape, SLACK + 1) || a.overlap(shape) > 0.95)
            || self.area.map_or(true, |a| a.near(shape, SLACK + 1) || (!self.sharp && a.within(shape, SLACK)))
    }
}

/// Consecutive samples of one shape.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Run {
    pub area: Rect,
    /// Not a steady shape, just something that reaches outside.
    pub odd: bool,
    pub first: i64,
    pub last: i64,
}

#[derive(Debug)]
pub struct Layout {
    pub main: Rect,
    pub runs: Vec<Run>,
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

/// The typical edges of samples near `best`.
fn settle(areas: &[Rect], best: Rect) -> Rect {
    let group: Vec<Rect> = areas.iter().copied().filter(|a| a.near(&best, SLACK)).collect();
    // Edges wobble by a pixel; take an outer value, but not a one-off.
    let pick = |mut v: Vec<usize>, outer_low: bool| {
        v.sort_unstable();
        let i = v.len() / 10;
        if outer_low { v[i] } else { v[v.len() - 1 - i] }
    };
    Rect {
        l: pick(group.iter().map(|a| a.l).collect(), true),
        t: pick(group.iter().map(|a| a.t).collect(), true),
        r: pick(group.iter().map(|a| a.r).collect(), false),
        b: pick(group.iter().map(|a| a.b).collect(), false),
    }
}

/// Work out the main picture area and where the video changes shape. `min` is
/// how many ticks a shape has to last to count as one.
pub fn layout(samples: &[Sample], w: usize, h: usize, ignore: bool, min: i64) -> Option<Layout> {
    let all: Vec<Rect> = samples.iter().filter_map(|s| s.area).collect();
    if all.is_empty() {
        return None;
    }
    let sharp: Vec<Rect> = samples.iter().filter(|s| s.sharp).filter_map(|s| s.area).collect();
    let base = if ignore && !sharp.is_empty() { &sharp } else { &all };
    let mut main = settle(base, most_common(base, SLACK).0);
    let small = (w.max(h) / 50).max(SLACK + 1);

    if !ignore {
        // Taller and wider at once is no rotation. When the main area has no
        // clear edge it is a bright spot in the dark: use the real edges.
        let clear = sharp.iter().filter(|a| a.near(&main, SLACK)).count() * 2 > all.iter().filter(|a| a.near(&main, SLACK)).count();
        while let Some(a) = all.iter().find(|a| !clear && a.w() > main.w() + SLACK && a.h() > main.h() + SLACK) {
            main = main.union(*a);
        }
        // Reaching out a little is a dim edge we missed, not a change of shape.
        loop {
            let grown = all.iter().filter(|a| a.within(&main, small)).fold(main, |m, a| {
                if a.within(&m, SLACK) { m } else { m.union(*a) }
            });
            if grown == main {
                break;
            }
            main = grown;
        }
    }

    // Other shapes that hold for a while.
    let mut shapes = vec![main];
    let mut rest: Vec<Rect> = sharp.iter().copied().filter(|a| !a.near(&main, small)).collect();
    while !rest.is_empty() && shapes.len() < 12 {
        let shape = settle(&rest, most_common(&rest, SLACK).0);
        let (mut long, mut start): (i64, Option<i64>) = (0, None);
        for s in samples {
            if s.area.map_or(true, |a| a.near(&shape, SLACK + 1)) {
                let from = *start.get_or_insert(s.pts);
                long = long.max(s.pts - from);
            } else {
                start = None;
            }
        }
        if long >= min && shape.w() * shape.h() * 20 >= w * h {
            shapes.push(shape);
        }
        let before = rest.len();
        rest.retain(|a| !a.near(&shape, small));
        if rest.len() == before {
            break;
        }
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Label {
        Shape(usize),
        Odd,
    }
    let near = |a: &Rect| (0..shapes.len()).find(|&i| a.near(&shapes[i], SLACK + 1));
    let best = |a: &Rect| {
        (0..shapes.len()).map(|i| (i, a.overlap(&shapes[i]))).fold((0, 0.0), |m, x| if x.1 > m.1 { x } else { m })
    };
    let mut now = samples.iter().filter_map(|s| s.area).find_map(|a| near(&a)).map_or(Label::Shape(0), Label::Shape);
    let mut runs: Vec<(Label, Run)> = Vec::new();
    for s in samples {
        let label = match s.area {
            None => now,
            Some(a) => match (near(&a), now) {
                (Some(i), _) => Label::Shape(i),
                // A flat strip at the edge of a picture can look like bar.
                (None, _) if best(&a).1 > 0.95 && a.within(&shapes[best(&a).0], SLACK) => Label::Shape(best(&a).0),
                (None, Label::Shape(i)) if ignore || a.within(&shapes[i], SLACK) => Label::Shape(i),
                _ if ignore => now,
                _ => (0..shapes.len())
                    .filter(|&i| a.within(&shapes[i], SLACK))
                    .min_by_key(|&i| shapes[i].w() * shapes[i].h())
                    .map_or(Label::Odd, Label::Shape),
            },
        };
        now = label;
        let area = match label {
            Label::Shape(i) => shapes[i],
            Label::Odd => s.area.unwrap_or(main),
        };
        match runs.last_mut() {
            Some((l, r)) if *l == label => {
                r.last = s.pts;
                r.area = r.area.union(area);
            }
            _ => runs.push((label, Run { area, odd: label == Label::Odd, first: s.pts, last: s.pts })),
        }
    }
    let mut runs: Vec<Run> = runs.into_iter().map(|r| r.1).collect();

    // Many short bursts with no common shape: a dark video whose true edge we
    // only see now and then. Keep everything that was ever visible.
    let odd: Vec<Rect> = runs.iter().filter(|r| r.odd).map(|r| r.area).collect();
    if odd.len() > 6 && most_common(&odd, 8).1 * 2 < odd.len() {
        main = all.iter().fold(main, |m, a| m.union(*a));
        runs = vec![Run { area: main, odd: false, first: samples[0].pts, last: samples[samples.len() - 1].pts }];
    }
    Some(Layout { main, runs })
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

    fn samples(list: &[(usize, Option<Rect>)], sharp: &[Rect]) -> Vec<Sample> {
        list.iter()
            .flat_map(|(n, a)| std::iter::repeat(*a).take(*n))
            .enumerate()
            .map(|(i, area)| Sample { pts: i as i64, area, all: area, sharp: area.map_or(false, |a| sharp.contains(&a)) })
            .collect()
    }
    fn shapes(l: &Layout) -> Vec<(Rect, i64, i64)> {
        l.runs.iter().map(|r| (r.area, r.first, r.last)).collect()
    }

    #[test]
    fn rotation_in_the_middle_is_a_run() {
        let (tall, wide) = (rect(656, 0, 1264, 1080), Rect::full(1920, 1080));
        let s = samples(&[(100, Some(tall)), (2, None), (10, Some(wide)), (1, None), (90, Some(tall))], &[tall, wide]);
        for ignore in [false, true] {
            let l = layout(&s, 1920, 1080, ignore, 2).unwrap();
            assert_eq!(l.main, tall);
            assert_eq!(shapes(&l), [(tall, 0, 101), (wide, 102, 112), (tall, 113, 202)]);
        }
    }

    #[test]
    fn smaller_shape_inside_the_main_one_is_a_run_too() {
        let (tall, wide) = (rect(656, 0, 1264, 1080), Rect::full(1920, 1080));
        let s = samples(&[(40, Some(tall)), (90, Some(wide)), (30, Some(tall))], &[tall, wide]);
        let l = layout(&s, 1920, 1080, false, 2).unwrap();
        assert_eq!(l.main, wide);
        assert_eq!(shapes(&l), [(tall, 0, 39), (wide, 40, 129), (tall, 130, 159)]);
    }

    #[test]
    fn dark_scenes_do_not_shrink_the_picture() {
        let real = rect(0, 140, 1920, 940);
        let s = samples(&[(40, Some(rect(500, 300, 900, 700))), (60, Some(real)), (30, Some(rect(0, 200, 1920, 800)))], &[real]);
        let l = layout(&s, 1920, 1080, false, 2).unwrap();
        assert_eq!((l.main, l.runs.len()), (real, 1));
    }

    #[test]
    fn bright_spot_in_the_dark_is_not_the_picture() {
        let real = rect(0, 92, 1280, 628);
        let s = samples(&[(5, Some(real)), (60, Some(rect(500, 292, 700, 392))), (5, Some(real))], &[real]);
        let l = layout(&s, 1280, 720, false, 2).unwrap();
        assert_eq!((l.main, l.runs.len()), (real, 1));
    }

    #[test]
    fn mostly_dark_video_keeps_everything_seen() {
        let dark = rect(600, 400, 1300, 700);
        let mut list = vec![];
        for i in 0..12 {
            list.push((10, Some(dark)));
            list.push((1, Some(rect(500 - i * 40, 300 - i * 12, 1400 + i * 40, 800 + i * 10))));
        }
        let l = layout(&samples(&list, &[]), 1920, 1080, false, 2).unwrap();
        assert_eq!(l.runs.len(), 1);
        assert_eq!(l.main, rect(60, 168, 1840, 910));
    }

    #[test]
    fn block_ignores_title_bar_and_buttons() {
        let cam = rect(120, 40, 280, 160);
        let mut px = frame(400, 200, 16, cam);
        for y in 0..12 {
            for x in 0..400 {
                // Flat bar with some text on it.
                px[y * 400 + x] = if y > 3 && y < 9 && x > 5 && x < 60 && x % 3 == 0 { 220 } else { 50 };
            }
        }
        for y in 170..186 {
            for x in 190..210 {
                px[y * 400 + x] = 120 + (x % 7) as u8 * 10;
            }
        }
        assert_eq!(main_block(&px, 400, 200, 10), Some(cam));
        assert!(sharp_edges(&px, 400, 200, cam, 10));
        assert_ne!(picture_area(&px, 400, 200, 10), Some(cam));
    }

    #[test]
    fn overlays_are_ignored_only_on_request() {
        let (cam, ui) = (rect(480, 180, 1440, 900), rect(0, 0, 1920, 900));
        let s = samples(&[(50, Some(cam)), (1, Some(ui)), (50, Some(cam))], &[cam]);
        assert_eq!(layout(&s, 1920, 1080, true, 2).unwrap().runs.len(), 1);
        assert_eq!(layout(&s, 1920, 1080, false, 2).unwrap().runs.len(), 3);
    }
}
