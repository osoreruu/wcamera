# wcamera

[![CI](https://github.com/osoreruu/wcamera/actions/workflows/ci.yml/badge.svg)](https://github.com/osoreruu/wcamera/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Rust 1.88+](https://img.shields.io/badge/rust-1.88%2B-orange.svg)](https://www.rust-lang.org)

**Your webcam on screen, instantly.** `wcamera` is a tiny, fast webcam viewer for the
terminal generation: one command, a native window, no browser, no Electron, no OpenCV.
It supports every resolution, frame rate and pixel format your camera reports, decodes
frames on a pool of worker threads and blits them straight into the window with
[`softbuffer`](https://github.com/rust-windowing/softbuffer).

```console
$ wcamera
wcamera: HD WebCam — 1280x720 MJPEG @ 30 fps
Keys:
  Tab / → / R      next camera mode
  ← / [            previous camera mode
  S                toggle aspect fit (contain / stretch)
  F / F11          toggle fullscreen
  H                show this help
  Q / Esc          quit
```

## Features

- **All camera modes** — every resolution, frame rate and pixel format the camera
  advertises is enumerated, selectable from the CLI and switchable live.
- **MJPEG, YUYV, NV12, GRAY, RGB24, BGR24** — MJPEG is decoded with the fast pure-Rust
  [`zune-jpeg`](https://github.com/etemesi254/zune-image); raw formats are converted to
  `0x00RRGGBB` in a single pass with no intermediate buffer.
- **Parallel decoding** — raw buffers are handed to a pool of decoder threads (one per
  core minus one, capped at 4, tunable with `--threads`). The camera never waits for
  the UI.
- **Low latency by design** — a single-slot "latest frame" mailbox. If the display is
  slow, old frames are overwritten, never queued.
- **Fast presentation** — `softbuffer` shares the pixel buffer with the compositor on
  Wayland, X11 (XShm) and Win32. A window matching the camera resolution is a single
  `memcpy`; other sizes use an integer nearest-neighbour blit that preserves the aspect
  ratio (or stretches with `--stretch`).
- **Fullscreen, live stats, tiny single binary** (~4 MB, stripped).
- **Cross-platform** — Linux (V4L2), Windows (Media Foundation), macOS (AVFoundation)
  through [`nokhwa`](https://github.com/l1npengtul/nokhwa).

## Installation

### Prebuilt binaries

Grab `wcamera-vX.Y.Z-<target>` from the
[Releases](https://github.com/osoreruu/wcamera/releases) page (Linux x86_64, Windows
x86_64, macOS arm64 and x86_64).

### With Cargo

```console
cargo install --git https://github.com/osoreruu/wcamera --locked
```

### From source

```console
git clone https://github.com/osoreruu/wcamera
cd wcamera
cargo build --release
./target/release/wcamera
```

Requires Rust 1.88 or newer. On Linux your user must be able to read `/dev/video*`
(usually membership in the `video` group).

## Usage

```text
wcamera [OPTIONS]

  -d, --device <DEVICE>       Camera index or device path [default: 0]
  -r, --resolution <WxH>      Capture resolution, e.g. 1280x720
      --fps <FPS>             Capture frame rate, e.g. 30 or 60
  -f, --format <FORMAT>       MJPEG, YUYV, NV12, GRAY, RAWRGB or RAWBGR
  -l, --list                  List available cameras and exit
      --list-modes            List every mode of the selected camera and exit
      --fullscreen            Start in fullscreen
      --stretch               Stretch the picture to the window instead of
                              preserving the aspect ratio
      --stats                 Print live capture/display statistics to stdout
  -t, --threads <THREADS>     Number of decoder threads [default: cores - 1, max 4]
  -h, --help                  Print help
  -V, --version               Print version
```

### Examples

```console
# Open camera 0 with the best mode and a window sized to the video
wcamera

# Use the second camera at 1080p60, MJPEG, fullscreen, with live stats
wcamera -d 1 -r 1920x1080 --fps 60 -f mjpeg --fullscreen --stats

# Linux: open a specific device node and stretch a 640x480 raw stream to the window
wcamera -d /dev/video2 -r 640x480 -f yuyv --stretch

# What can the camera do?
wcamera --list
wcamera --list-modes
```

### Keyboard shortcuts

| Key | Action |
| --- | --- |
| `Tab`, `→`, `R`, `]` | Next camera mode |
| `←`, `[` | Previous camera mode |
| `S` | Toggle aspect fit (contain ↔ stretch) |
| `F`, `F11` | Toggle fullscreen |
| `H` | Print the shortcut list to the terminal |
| `Q`, `Esc` | Quit |

Window close, `Q` and `Esc` exit cleanly.

## Selecting a mode

`--list-modes` shows everything the camera reports; the mode that would be picked with
the current filters is marked with `*`:

```text
$ wcamera --list-modes
Camera: HD WebCam (0)
Modes (16):
     0  320x180 MJPEG @ 30 fps
     1  320x240 MJPEG @ 30 fps
     ...
     7  1280x720 MJPEG @ 30 fps
     8  320x180 YUYV @ 30 fps
     ...
    14  960x540 YUYV @ 15 fps
    15  1280x720 YUYV @ 10 fps

  * = selected with the current filters
```

The selection rules are deliberately simple:

1. `--resolution`, `--fps` and `--format` are exact filters.
2. Among matching modes the largest resolution wins, then the highest frame rate.
3. On a tie, uncompressed formats are preferred over MJPEG, because they need no
   decoding.
4. If nothing matches, `wcamera` exits with a hint about which frame rates or
   resolutions the camera does offer.

At runtime, `Tab`/`←` cycle through the same normalized mode list; if the camera rejects
a switch, the previous mode is restored and the error is printed.

## Supported pixel formats

| Format | CLI names | Decoding |
| --- | --- | --- |
| MJPEG | `MJPEG`, `MJPG` | Decoded with `zune-jpeg`, packed to `0x00RRGGBB` |
| YUYV 4:2:2 | `YUYV`, `YUY2` | BT.601 limited-range YUV → RGB, two pixels per `Y0 U Y1 V` |
| NV12 | `NV12` | Y plane + interleaved UV plane → RGB |
| GRAY | `GRAY`, `GREY` | Luma replicated to R=G=B |
| RGB24 | `RAWRGB`, `RGB`, `RGB3` | Repacked to `0x00RRGGBB` |
| BGR24 | `RAWBGR`, `BGR`, `BGR3` | Repacked to `0x00RRGGBB` |

Odd widths and heights are handled for YUYV and NV12 (padding pixels are ignored).

## How it works

```text
 camera (V4L2 / MSMF / AVFoundation)
        │  blocking reads, mode switches
        ▼
 capture thread ── sync_channel(1) ──► decoder worker 0
        │                         ├──► decoder worker 1
        │                         └──► decoder worker N
        │                                   │  decode + pack to 0x00RRGGBB
        ▼                                   ▼
   mode cycling                     latest-frame slot  (mutex, one Arc<Frame>)
                                            │
                                            ▼
                              UI thread (winit + softbuffer) ──► window
```

- **The camera lives on the capture thread.** nokhwa's `Camera` is not `Send`, and all
  blocking camera calls stay off the UI thread. Mode changes are commands sent to this
  thread.
- **Frames are reference-counted, not copied.** nokhwa hands out `bytes::Bytes`; the
  buffer moves from capture to a decoder worker by refcount bump.
- **Decoding is parallel.** Each worker has its own one-slot queue. `sync_channel`
  back-pressure means that if every worker is busy, the capture thread waits instead of
  accumulating stale frames; the driver then drops the oldest frames for us.
- **Newest wins.** Workers may finish out of order; a frame older than the one already
  in the slot is discarded. The UI only ever sees `Arc<Frame>` clones.
- **The UI thread does almost nothing.** On a new frame event it blits the frame into the
  `softbuffer` surface and presents it. When the window matches the camera, that is one
  contiguous `memcpy`.

### Measured performance

On the old 4-core AMD A10-7300 laptop this was developed on, with a cheap 720p USB
webcam:

| Mode | Capture | Display | Decode/convert per frame |
| --- | --- | --- | --- |
| 1280x720 MJPEG @ 30 fps (`--threads 3`) | 30.2 fps | 30.2 fps | ~21 ms |
| 640x480 YUYV @ 30 fps | 30.2 fps | 30.2 fps | ~5.9 ms |

For reference, `zune-jpeg` decodes a 720p frame in about 15 ms on a single core of that
machine, so the worker pool is what keeps 720p30 (and higher on modern CPUs) smooth.
On current hardware expect several times more headroom. `--threads 1` is a good choice
for raw formats or very small frames; 2–4 threads help high-resolution MJPEG.

## Platform support

- **Linux (V4L2)** — primary target, tested with real hardware under both Wayland and
  X11. `--device` accepts an index (`0`) or a path (`/dev/video0`).
- **Windows (Media Foundation)** and **macOS (AVFoundation)** — same code paths via
  nokhwa's native backends; compiled in CI for `x86_64-pc-windows-msvc`,
  `aarch64-apple-darwin` and `x86_64-apple-darwin`. Real-hardware testing on these
  platforms is very welcome — please open an issue with your camera model and
  `--list-modes` output.

## Development

```console
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo run --release -- --list-modes
```

Unit tests cover the CLI parsers, mode sorting/selection and error hints, every pixel
converter (including odd sizes and too-small buffers) and the blitter (1:1, letterbox,
pillarbox, stretch and vertical scaling).

GitHub Actions runs formatting, clippy, tests and release builds on Linux, Windows and
macOS (`.github/workflows/ci.yml`). Pushing a tag `v*` builds binaries for all supported
targets and attaches them to a GitHub Release (`.github/workflows/release.yml`):

```console
git tag v0.1.0
git push origin v0.1.0
```

## License

[MIT](LICENSE) © 2026 osoreruu
