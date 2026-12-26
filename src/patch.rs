//! ffmpeg copies the old picture size into the file header when it does not
//! re-encode, and some players trust the header and stretch the picture. These
//! functions correct the size in place without moving a single byte.
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

type Size = (usize, usize);

pub fn set_size(f: &Path, new: Size) -> Result<(), String> {
    let mut file = OpenOptions::new().read(true).write(true).open(f).map_err(|e| e.to_string())?;
    let mut magic = [0u8; 4];
    file.read_exact(&mut magic).map_err(|e| e.to_string())?;
    let done = if magic == [0x1a, 0x45, 0xdf, 0xa3] { mkv(&mut file, new) } else { mp4(&mut file, new) };
    match done {
        Ok(true) => Ok(()),
        Ok(false) => Err("could not find the video track in the new file's header".into()),
        Err(e) => Err(e.to_string()),
    }
}

/// Display sizes can differ from pixel sizes, so scale them by the same ratio.
fn scale(v: u64, old: u64, new: usize) -> u64 {
    if old == 0 { v } else { (v * new as u64 + old / 2) / old }
}

fn be(b: &[u8]) -> u64 {
    b.iter().fold(0, |n, x| n << 8 | *x as u64)
}

// ---- MP4 / MOV ----

/// (name, start of contents, end) of each box in `d[from..to]`.
fn boxes(d: &[u8], from: usize, to: usize) -> Vec<([u8; 4], usize, usize)> {
    let (mut v, mut p) = (Vec::new(), from);
    while p + 8 <= to {
        let (mut len, mut head) = (be(&d[p..p + 4]) as usize, 8);
        if len == 1 && p + 16 <= to {
            len = be(&d[p + 8..p + 16]) as usize;
            head = 16;
        } else if len == 0 {
            len = to - p;
        }
        if len < head || len > to - p {
            break;
        }
        v.push((d[p + 4..p + 8].try_into().unwrap(), p + head, p + len));
        p += len;
    }
    v
}

fn child(d: &[u8], parent: (usize, usize), name: &[u8; 4]) -> Option<(usize, usize)> {
    boxes(d, parent.0, parent.1).into_iter().find(|b| &b.0 == name).map(|b| (b.1, b.2))
}

fn mp4(f: &mut File, new: Size) -> std::io::Result<bool> {
    let end = f.seek(SeekFrom::End(0))?;
    let mut p = 0u64;
    while p + 8 <= end {
        let mut h = [0u8; 16];
        f.seek(SeekFrom::Start(p))?;
        let n = f.read(&mut h)?;
        let (mut len, mut head) = (be(&h[..4]), 8);
        if len == 1 && n == 16 {
            len = be(&h[8..]);
            head = 16;
        } else if len == 0 {
            len = end - p;
        }
        if len < head || len > end - p {
            return Ok(false);
        }
        if &h[4..8] == b"moov" {
            let mut d = vec![0; (len - head) as usize];
            f.seek(SeekFrom::Start(p + head))?;
            f.read_exact(&mut d)?;
            let ok = moov(&mut d, new);
            f.seek(SeekFrom::Start(p + head))?;
            f.write_all(&d)?;
            return Ok(ok);
        }
        p += len;
    }
    Ok(false)
}

fn moov(d: &mut [u8], new: Size) -> bool {
    for (_, a, b) in boxes(d, 0, d.len()).into_iter().filter(|x| &x.0 == b"trak") {
        let Some(mdia) = child(d, (a, b), b"mdia") else { continue };
        let video = child(d, mdia, b"hdlr").map_or(false, |h| d.get(h.0 + 8..h.0 + 12) == Some(b"vide"));
        let stsd = child(d, mdia, b"minf").and_then(|m| child(d, m, b"stbl")).and_then(|s| child(d, s, b"stsd"));
        let (true, Some(tkhd), Some(stsd)) = (video, child(d, (a, b), b"tkhd"), stsd) else { continue };
        let entries = boxes(d, stsd.0 + 8, stsd.1);
        let Some(&(_, s, e)) = entries.first() else { return false };
        if e < s + 78 {
            return false;
        }
        let old = (be(&d[s + 24..s + 26]), be(&d[s + 26..s + 28]));
        // Width and height are the last 8 bytes, 16.16 fixed point, in display pixels.
        for (at, o, n) in [(tkhd.1 - 8, old.0, new.0), (tkhd.1 - 4, old.1, new.1)] {
            let v = scale(be(&d[at..at + 4]), o, n) as u32;
            d[at..at + 4].copy_from_slice(&v.to_be_bytes());
        }
        for (_, s, e) in entries {
            if e < s + 78 {
                continue;
            }
            d[s + 24..s + 26].copy_from_slice(&(new.0 as u16).to_be_bytes());
            d[s + 26..s + 28].copy_from_slice(&(new.1 as u16).to_be_bytes());
            // An old "clean aperture" would describe a picture that is gone.
            for (name, cs, _) in boxes(d, s + 78, e) {
                if &name == b"clap" {
                    d[cs - 4..cs].copy_from_slice(b"free");
                }
            }
        }
        return true;
    }
    false
}

// ---- Matroska / WebM ----

fn ebml_head(d: &[u8]) -> Option<(u32, Option<u64>, usize)> {
    let n = d.first()?.leading_zeros() as usize + 1;
    if n > 4 {
        return None;
    }
    let id = be(d.get(..n)?) as u32;
    let m = d.get(n)?.leading_zeros() as usize + 1;
    if m > 8 {
        return None;
    }
    let raw = be(d.get(n..n + m)?);
    let max = (1u64 << (7 * m)) - 1;
    let len = raw & max;
    Some((id, (len != max).then_some(len), n + m))
}

fn elements(d: &[u8], from: usize, to: usize) -> Vec<(u32, usize, usize)> {
    let (mut v, mut p) = (Vec::new(), from);
    while p < to {
        let Some((id, Some(len), head)) = ebml_head(&d[p..to]) else { break };
        if len > (to - p - head) as u64 {
            break;
        }
        v.push((id, p + head, p + head + len as usize));
        p += head + len as usize;
    }
    v
}

fn mkv(f: &mut File, new: Size) -> std::io::Result<bool> {
    const SEGMENT: u32 = 0x18538067;
    const TRACKS: u32 = 0x1654AE6B;
    const CLUSTER: u32 = 0x1F43B675;
    let mut p = 0u64;
    loop {
        let mut h = Vec::new();
        f.seek(SeekFrom::Start(p))?;
        Read::by_ref(f).take(16).read_to_end(&mut h)?;
        let Some((id, len, head)) = ebml_head(&h) else { return Ok(false) };
        p += head as u64;
        match (id, len) {
            (SEGMENT, _) => {}
            (CLUSTER, _) | (_, None) => return Ok(false),
            (TRACKS, Some(len)) => {
                let mut d = vec![0; len as usize];
                f.seek(SeekFrom::Start(p))?;
                f.read_exact(&mut d)?;
                let ok = tracks(&mut d, new);
                f.seek(SeekFrom::Start(p))?;
                f.write_all(&d)?;
                return Ok(ok);
            }
            (_, Some(len)) => p += len,
        }
    }
}

fn tracks(d: &mut [u8], new: Size) -> bool {
    let all = elements(d, 0, d.len());
    // A checksum over this block would now be wrong: turn it into padding.
    if let Some(&(0xBF, s, _)) = all.first() {
        d[s - 2] = 0xEC;
    }
    for (_, s, e) in all.into_iter().filter(|x| x.0 == 0xAE) {
        let kids = elements(d, s, e);
        if !kids.iter().any(|&(id, s, e)| id == 0x83 && be(&d[s..e]) == 1) {
            continue;
        }
        let Some(&(_, s, e)) = kids.iter().find(|x| x.0 == 0xE0) else { continue };
        let kids = elements(d, s, e);
        let get = |id: u32| kids.iter().find(|x| x.0 == id).map_or(0, |x| be(&d[x.1..x.2]));
        let old = (get(0xB0), get(0xBA));
        for (id, s, e) in kids {
            let v = match id {
                0xB0 => new.0 as u64,
                0xBA => new.1 as u64,
                0x54B0 => scale(be(&d[s..e]), old.0, new.0),
                0x54BA => scale(be(&d[s..e]), old.1, new.1),
                0x54AA | 0x54BB | 0x54CC | 0x54DD => 0,
                _ => continue,
            };
            // New sizes are never larger, so they always fit in the old bytes.
            for (i, b) in d[s..e].iter_mut().rev().enumerate() {
                *b = if i < 8 { (v >> (8 * i)) as u8 } else { 0 };
            }
        }
        return true;
    }
    false
}
