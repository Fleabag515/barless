# barless

Drop your videos on it. It finds the bars and takes them off **without re-encoding**.

- Black, gray, white or any flat colour, on any side
- Borders around bars (gray frame outside, black bars inside)
- Videos that change shape partway, such as a phone rotating for 10 seconds
- Can ignore title bars, call buttons and the mouse on recorded video calls
- As many videos as you like in one go. Windows, macOS, Linux

The original is never changed. You get `name.cropped.mp4` next to it.

## Install

1. Install ffmpeg, version 6 or newer:

   | System | Command |
   |---|---|
   | Windows | `winget install Gyan.FFmpeg` |
   | macOS | `brew install ffmpeg` |
   | Debian, Ubuntu, Mint | `sudo apt install ffmpeg` |

   Ubuntu 22.04, Mint 21 and older ship a version that is too old. Put a newer
   `ffmpeg` and `ffprobe` next to barless, for example from
   [these builds](https://github.com/BtbN/FFmpeg-Builds/releases).

2. Get barless:

   | System | Download |
   |---|---|
   | Windows | [barless-windows-x64.exe](https://github.com/Fleabag515/barless/releases/latest/download/barless-windows-x64.exe) |
   | Mac, Apple chip | [barless-macos-arm64.zip](https://github.com/Fleabag515/barless/releases/latest/download/barless-macos-arm64.zip) |
   | Mac, Intel chip | [barless-macos-x64.zip](https://github.com/Fleabag515/barless/releases/latest/download/barless-macos-x64.zip) |
   | Linux | [barless-linux-x64](https://github.com/Fleabag515/barless/releases/latest/download/barless-linux-x64) |
   | Linux on ARM | [barless-linux-arm64](https://github.com/Fleabag515/barless/releases/latest/download/barless-linux-arm64) |

   **Mac:** unzip it and open it. The first time, macOS refuses because the app is
   not signed: go to System Settings, Privacy & Security, and choose Open Anyway.

   **Linux:** make it runnable first: `chmod +x barless-linux-x64`

The programs are not signed, so Windows may warn about an unknown publisher. The
checksums are in `SHA256SUMS` on the release page, and you can build it yourself.

## Use

1. Drop videos or folders into the window.
2. Pick your options.
3. Press Crop.

"Only look, save nothing" shows what would be cropped first, with a picture.

### When the picture changes shape partway

| Choice | Result | Quality |
|---|---|---|
| Fit | One file. Parts that stick out are shrunk to fit inside | Only the seconds around them are re-encoded |
| Split | One file per shape, each cropped to its own picture | Only the frames around each cut are re-encoded |
| Crop | One file. Parts that stick out lose their edges | Fully lossless |

A video can only be cut without encoding at certain frames (keyframes). Split encodes
the few frames between the exact cut and the next keyframe. Turn off "Cut on the exact
frame" for no encoding at all; cuts can then be seconds away from the change.

### Recorded calls

Turn on "Ignore things on the bars". barless then crops to the main picture and
pays no attention to title bars, buttons or the mouse. Whatever lies outside the
main picture is cut off, so leave it off if you need to keep that.

### Command line

`barless-cli` does the same in a terminal, needs no window and has no dependencies.
It is on the [releases page](https://github.com/Fleabag515/barless/releases).

    barless-cli --mode split --ignore-overlays recordings/
    barless-cli --scan video.mp4
    barless-cli --help

## How it is lossless

H.264 and HEVC files have a setting in the header that says which part of the
picture to show. barless changes that setting and copies the rest. It then
decodes frames from both files and compares them bit for bit before it saves.

Good to know:

- **The bars are hidden, not erased.** Someone with the right tool can bring the
  hidden area back. Do not use this to remove something private; use
  "Encode everything, mathematically lossless" or `--reencode`.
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
  `barless-cli --rect W:H:X:Y` for those.
- A shape change shorter than about 2 seconds can be missed. "Look extra closely"
  finds those and takes longer.
- TS, AVI and similar files are first copied into a temporary MKV, so leave room for that.
- A video that switches resolution partway is refused.
- `split` drops a subtitle from the later part when it is on screen during a cut.
- A flat margin that never changes counts as a bar, for example the white edge of
  a slideshow.

## Build and test

    cargo build --release                        # window and command line
    cargo test --profile quick --no-default-features   # needs ffmpeg

MIT license.
