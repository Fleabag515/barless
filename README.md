# barless

Drop a video on it. It finds the bars and takes them off **without re-encoding**.

- Black, gray, white or any flat colour, on any side
- Borders around bars (gray frame outside, black bars inside)
- Videos that change shape partway, such as a phone rotating for 10 seconds
- One file of about 0.5 MB, no libraries. Windows, Linux, macOS

The original is never changed. You get `name.cropped.mp4` next to it.

## Install

1. Install ffmpeg:

   | System | Command |
   |---|---|
   | Windows | `winget install Gyan.FFmpeg` |
   | macOS | `brew install ffmpeg` |
   | Debian, Ubuntu, Mint | `sudo apt install ffmpeg` |

2. Get barless:

   **Windows:** download [barless-windows-x64.exe](https://github.com/Fleabag515/barless/releases/latest/download/barless-windows-x64.exe).

   **Mac or Linux:** paste the line for your computer into a terminal.

   Mac with Apple chip:

       curl -fL --create-dirs -o ~/.local/bin/barless https://github.com/Fleabag515/barless/releases/latest/download/barless-macos-arm64 && chmod +x ~/.local/bin/barless

   Mac with Intel chip:

       curl -fL --create-dirs -o ~/.local/bin/barless https://github.com/Fleabag515/barless/releases/latest/download/barless-macos-x64 && chmod +x ~/.local/bin/barless

   Linux:

       curl -fL --create-dirs -o ~/.local/bin/barless https://github.com/Fleabag515/barless/releases/latest/download/barless-linux-x64 && chmod +x ~/.local/bin/barless

   Linux on ARM, such as a Raspberry Pi with a 64-bit system:

       curl -fL --create-dirs -o ~/.local/bin/barless https://github.com/Fleabag515/barless/releases/latest/download/barless-linux-arm64 && chmod +x ~/.local/bin/barless

   Then run `~/.local/bin/barless`, or just `barless` if that folder is on your PATH.

The programs are not signed. Windows may warn about an unknown publisher; the
checksums are in `SHA256SUMS` on the release page, and you can build it yourself
with `cargo install --path .`.

## Use

- **Windows:** drag videos or folders onto the program.
- **Anywhere:** run `barless`, drop a file into the terminal, press Enter.
- **Scripts:** `barless --mode fit recordings/`

`barless --scan video.mp4` only reports what it finds.

## When the video changes shape partway

If a tall video goes wide for a moment, barless shows you when, and asks:

| Choice | Result | Quality |
|---|---|---|
| `fit` | One file. The wide moment is shrunk to fit inside | Only the seconds around it are re-encoded, all other frames are untouched |
| `split` | Several files, each cropped its own way | Fully lossless |
| `crop` | One file. The wide moment loses its sides | Fully lossless |
| `skip` | Nothing | |

Add `--mode fit` (or another) to stop it asking. A lossless cut is only possible at
certain frames (keyframes), so `fit` may re-encode a little more than the moment itself.
barless tells you how much. If a video has no usable cutting point at all, `split` is
not offered and `fit` re-encodes the whole video.

## How it is lossless

H.264 and HEVC files have a setting in the header that says which part of the
picture to show. barless changes that setting and copies the rest. It then
decodes frames from both files and compares them bit for bit before it saves.

Good to know:

- **The bars are hidden, not erased.** Someone with the right tool can bring the
  hidden area back. Do not use this to remove something private; use `--reencode`.
- The file size stays about the same.
- Crops land on even pixels, so a pixel or two per side can go with the bars.
  Nearly black picture edges next to a black bar count as bar.
- An existing file is never overwritten; the new one gets a number instead.
- Some older software players round the left edge and show a thin strip of bar.
  If yours does, use `--reencode`.
- `fit` with HEVC in MP4 writes the `hev1` type, which Apple players may refuse.
- VP9, AV1 and other formats have no such setting. barless offers to re-encode
  them at very high quality, or with `--reencode --lossless` at no loss at all.

## What it does not catch

- Blurred or moving bars, and bars with a logo or text in them. Use
  `--rect W:H:X:Y` for those.
- A shape change shorter than about 2 seconds can be missed. `--thorough` looks
  much closer and takes longer.
- TS, AVI and similar files are first copied into a temporary MKV, so leave room for that.
- A video that switches resolution partway is refused.
- `split` drops a subtitle from the later part when it is on screen during a cut.
- A flat margin that never changes counts as a bar, for example the white edge of
  a slideshow.

## Build and test

    cargo build --release
    cargo test --release      # needs ffmpeg

MIT license.
