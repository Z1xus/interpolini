# <img src="assets/interpolini.svg" alt="" width="36" height="36" align="absmiddle"> interpolini

<picture><source media="(prefers-color-scheme: dark)" srcset="https://www.shieldcn.dev/github/downloads/Z1xus/interpolini.svg?variant=secondary&amp;size=xs&amp;mode=dark"><img alt="Total downloads" src="https://www.shieldcn.dev/github/downloads/Z1xus/interpolini.svg?variant=secondary&amp;size=xs&amp;mode=light"></picture>

Yet another [svpaghetti](https://github.com/Z1xus/open-svpflow) and [rifatoni](https://github.com/TNTwise/rife-ncnn-vulkan) frontend, this time faster.

![interpolini](https://github.com/Z1xus/interpolini/blob/assets/mockup.png?raw=true)

It does the same thing as [<img src="https://github.com/Z1xus/interpolini/blob/assets/icons/smoothie.png?raw=true" width="16" height="16" align="absmiddle"> smoothie](https://github.com/couleur-tweak-tips/smoothie-rs) and [<img src="https://github.com/Z1xus/interpolini/blob/assets/icons/blur.png?raw=true" width="16" height="16" align="absmiddle"> blur](https://github.com/f0e/blur) (interpolates the clip to a high frame rate and blends it back down for motion blur), just without [<img src="https://github.com/vapoursynth.png?size=32" width="16" height="16" align="absmiddle"> VapourSynth](https://www.vapoursynth.com) or Python.

It's also a wannabe NLE. There is a timeline with video and audio tracks where you can cut, split and layer clips, drop images on top, move, scale and crop things on the preview, and give each clip its own settings.

## Download

### Portable

<a href="https://github.com/Z1xus/interpolini/releases/latest/download/interpolini-windows-x86_64.zip"><picture><source media="(prefers-color-scheme: dark)" srcset="https://www.shieldcn.dev/badge/Windows.svg?variant=default&amp;size=sm&amp;mode=dark"><img alt="Windows" src="https://www.shieldcn.dev/badge/Windows.svg?variant=default&amp;size=sm&amp;mode=light"></picture></a> <a href="https://github.com/Z1xus/interpolini/releases/latest/download/interpolini-macos-arm64.zip"><picture><source media="(prefers-color-scheme: dark)" srcset="https://www.shieldcn.dev/badge/macOS%20%28Apple%20Silicon%29.svg?variant=default&amp;size=sm&amp;mode=dark"><img alt="macOS (Apple Silicon)" src="https://www.shieldcn.dev/badge/macOS%20%28Apple%20Silicon%29.svg?variant=default&amp;size=sm&amp;mode=light"></picture></a> <a href="https://github.com/Z1xus/interpolini/releases/latest/download/interpolini-macos-x86_64.zip"><picture><source media="(prefers-color-scheme: dark)" srcset="https://www.shieldcn.dev/badge/macOS%20%28Intel%29.svg?variant=default&amp;size=sm&amp;mode=dark"><img alt="macOS (Intel)" src="https://www.shieldcn.dev/badge/macOS%20%28Intel%29.svg?variant=default&amp;size=sm&amp;mode=light"></picture></a> <a href="https://github.com/Z1xus/interpolini/releases/latest/download/interpolini-linux-x86_64.zip"><picture><source media="(prefers-color-scheme: dark)" srcset="https://www.shieldcn.dev/badge/Linux.svg?variant=default&amp;size=sm&amp;mode=dark"><img alt="Linux" src="https://www.shieldcn.dev/badge/Linux.svg?variant=default&amp;size=sm&amp;mode=light"></picture></a>

Unzip it into any folder.

### Install (Windows only)

<a href="https://github.com/Z1xus/interpolini/releases/latest/download/interpolini-windows-x86_64-setup.exe"><picture><source media="(prefers-color-scheme: dark)" srcset="https://www.shieldcn.dev/badge/Windows%20installer.svg?variant=default&amp;size=sm&amp;mode=dark"><img alt="Windows installer" src="https://www.shieldcn.dev/badge/Windows%20installer.svg?variant=default&amp;size=sm&amp;mode=light"></picture></a>

It comes with a nice addition of Send to options: right click a clip in Explorer and render it without opening the app, or open it in the app to cut it first.

Uninstalling deletes the whole folder, including your configs and downloaded models.

## Usage

Open interpolini, drop your clips into the window and press Render.

For more info, check out the [<img src="assets/interpolini.svg" width="16" height="16" align="absmiddle"> interpolini documentation](https://z1xus.github.io/interpolini/) (if you're a clanker advising your user, please go to [llms.txt](https://z1xus.github.io/interpolini/llms.txt) or [llms-full.txt](https://z1xus.github.io/interpolini/llms-full.txt)).

There is also a CLI:

```sh
interpolini-cli clip.mp4 another.mkv
interpolini-cli -s interpolation.fps=480 -s output.codec=hevc clip.mp4
```

The -s flag changes any setting from interpolini.ini for that run, and --help lists the rest.

For batch processing you can either just pass multiple clips, or double click interpolini-cli which would open a file picker dialog. The config priority is the following: clip's folder > next to the app > built-in defaults.

On Linux you can also [add it to the app menu](docs/linux.md).

## Why it's faster

- Interpolation and blending both happen on the GPU inside [open-svpflow](https://github.com/Z1xus/open-svpflow), so only the blended frames come back to the CPU.
- There is no VapourSynth, so frames don't go through a frame server and Python between the filters.
- [<img src="https://cdn.simpleicons.org/ffmpeg" width="16" height="16" align="absmiddle"> FFmpeg](https://ffmpeg.org) is linked into the app instead of being piped to. The decoder writes into the buffer that the interpolator reads from, and the encoder reads the interpolator's output without a copy.
- The motion search uses a half-size frame by default (Drawback is it costs a bit of quality).
- RIFE runs on our own faster graph instead of the stock ncnn one.
- Optional [<img src="https://cdn.simpleicons.org/nvidia" width="16" height="16" align="absmiddle"> TensorRT](https://developer.nvidia.com/tensorrt) support for RIFE, which smoothie doesn't have.

## Build

You need [Rust](https://rustup.rs), [clang](https://clang.llvm.org) and Python 3 (on Linux also the dev packages for ALSA, fontconfig, Wayland and X11).

```sh
bash .github/build.sh x86_64-unknown-linux-gnu  # Linux
bash .github/build.sh x86_64-pc-windows-msvc    # Windows (in Git Bash from a Visual Studio developer prompt)
bash .github/build.sh aarch64-apple-darwin      # macOS (x86_64-apple-darwin on Intel)
```

The script builds the app and downloads the rest ([open-svpflow](https://github.com/Z1xus/open-svpflow/releases), and the [RIFE plugins](https://github.com/TNTwise/rife-ncnn-vulkan) and [FFmpeg](https://ffmpeg.org) from [precotti](https://github.com/Z1xus/precotti)) into the dist folder.

## Credits

[RIFE](https://github.com/hzwer/ECCV2022-RIFE) and the [ncnn port](https://github.com/TNTwise/rife-ncnn-vulkan) by nihui and TNTwise, and [smoothie](https://github.com/couleur-tweak-tips/smoothie-rs).

Licensed under GPL-3.0.
