# Lightly

Monitor brightness, input and color over DDC/CI, from the system tray. Lightly detects OLED panels and can lower brightness on a schedule through the day, which helps reduce OLED wear.

- Brightness, contrast, input source, color preset, picture mode and RGB gains, per monitor
- Brightness schedule by time of day, per monitor
- `Ctrl+Alt+Up` / `Ctrl+Alt+Down` change every monitor at once
- SDR brightness slider while Windows HDR is on
- Written in Rust; Windows, with experimental Linux support

## Build

```
cd rust
cargo build --release
```

The app is then at `rust/target/release/lightly.exe`. More details in [rust/README.md](rust/README.md).

---

# Monitor Control (the older C# version)

Lightweight Windows utility to control monitor brightness, contrast, input source, and color settings directly over DDC/CI—no external hardware or on-screen menus required.

<p align="center">
  <img src="docs/how-it-works.gif" alt="How Monitor Control works: WinForms sliders send DDC/CI VCP commands via dxva2.dll over HDMI or DisplayPort directly to the monitor" width="860" />
</p>

### App Screenshot

<img src="docs/screenshot.png" alt="Monitor Control screenshot" width="400">

## Features

- Adjust brightness and contrast
- Switch input source (HDMI, DisplayPort, USB-C, etc.)
- Change color presets, picture modes, and RGB gain levels
- Multi-monitor support

## Tech Stack

- **C# / Windows Forms** (.NET Framework 4)
- **DDC/CI** via the native Windows Monitor Configuration API (`dxva2.dll`)
- Zero external IDE dependencies—builds with the built-in Windows C# compiler

## Build & Run

Run `build.bat` from the repository root to compile the executable using the C# compiler bundled with Windows, then launch the generated `.exe`.
