<div align="center">

<img src="docs/icon.png" alt="Lightly icon" width="112">

# Lightly

**Monitor brightness, input and color from your system tray, with OLED care built in.**

[![Latest release](https://img.shields.io/github/v/release/LeonardoPahim/Lightly)](https://github.com/LeonardoPahim/Lightly/releases/latest)
[![Build](https://github.com/LeonardoPahim/Lightly/actions/workflows/lightly.yml/badge.svg?branch=main)](https://github.com/LeonardoPahim/Lightly/actions/workflows/lightly.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)

**[Download for Windows](https://github.com/LeonardoPahim/Lightly/releases/latest/download/lightly.exe)** · [All releases](https://github.com/LeonardoPahim/Lightly/releases) · [Technical details](rust/README.md)

<img src="docs/screenshot.png" alt="The Lightly window with brightness, contrast and input controls for an OLED monitor" width="800">

</div>

## Overview

Lightly adjusts your monitors directly over DDC/CI, so you don't need the buttons on the back of the screen. It detects OLED panels and can lower their brightness on a schedule through the day, which helps reduce wear.

## Features

- **Per-monitor controls:** brightness, contrast, input source, color preset, picture mode and RGB gains.
- **Brightness schedule:** set brightness levels by time of day for each monitor.
- **OLED detection:** OLED panels are identified and labeled automatically when the monitor reports its panel type.
- **HDR support:** adjust the brightness of SDR content while Windows HDR is on.
- **Lightweight tray app:** the window runs only while it is open.

| Shortcut | Action |
| --- | --- |
| `Ctrl+Alt+Up` | Raise brightness on every monitor by 5% |
| `Ctrl+Alt+Down` | Lower brightness on every monitor by 5% |

## Getting started

1. Download [`lightly.exe`](https://github.com/LeonardoPahim/Lightly/releases/latest/download/lightly.exe) and run it. No installation is needed.
2. If a monitor doesn't respond, turn on **DDC/CI** in its on-screen menu.
3. To launch Lightly when you sign in, turn on **Start with Windows** in the app. Lightly then copies itself to a permanent folder and adds a Start menu shortcut, so you can delete the download.

To update, quit Lightly from the tray and run the new version. If you use **Start with Windows**, turn it off and on again so the new version is the one that starts.

> [!NOTE]
> The download is not code-signed yet, so Windows SmartScreen may show a warning the first time you run it.

## Build from source

You need [Rust](https://rustup.rs) and, on Windows, the MSVC build tools with the Windows SDK.

```sh
git clone https://github.com/LeonardoPahim/Lightly.git
cd Lightly/rust
cargo build --release
```

The app is built at `rust/target/release/lightly.exe`.

Linux support is experimental: it builds, but hasn't been tested on real hardware. See the [technical details](rust/README.md#linux-experimental) for its dependencies.

## License

Lightly is available under the [MIT License](LICENSE).
