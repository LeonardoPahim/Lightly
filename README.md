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
