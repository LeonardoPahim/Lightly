# Lightly

Microsoft Store name: **Lightly - Protect your OLED**

Monitor brightness, input and color over DDC/CI, from the tray. Built with Rust and [GPUI](https://crates.io/crates/gpui).

## What it does

- Brightness, contrast, input source, color preset, picture mode and RGB gains, per monitor.
- **HDR (Windows):** when HDR is on, a separate *SDR level* slider controls Windows' SDR content brightness.
  Many monitors ignore brightness commands in HDR: when Lightly sees that happen, it grays out *Brightness* and remembers it
  for that monitor (`hdrlock.txt`). *Refresh* forgets it and lets you try again.
- **HDR level (Windows, not in the Microsoft Store version):** dims everything on the monitor in HDR, games and videos included, down to 10%. It switches to a
  dimmed copy of your own HDR color profile, so it needs one (the *Windows HDR Calibration* app makes it). Your profile is
  never changed; it is active again at 100% and after *Quit*. If Lightly was removed without *Quit*, choose your profile in
  Windows' color profile settings, or run `lightly --restore-hdr` first.
- **OLED detection:** reads the monitor's display technology (MCCS VCP `0xB6`) and tags OLED panels.
- **Schedule:** per-monitor steps by time of day (e.g. 08:00 60, 13:00 50, 18:00 45, 22:00 40). A step is applied when it
  becomes current, when edited, and when the schedule is turned on; manual changes stick until the next step.
  Stored in `%APPDATA%\Lightly\schedule.txt` (`~/.config/Lightly/schedule.txt` on Linux).
- **Tray:** Close and Minimize close the window and leave the tray icon. Left-click the icon to reopen.
  `--hidden` starts in the tray only; *Start with Windows* uses it.
- **Permanent copy (Windows):** turning on *Start with Windows* copies the app to `%LOCALAPPDATA%\Programs\Lightly`, adds a
  Start menu shortcut and starts that copy at sign-in, so the download can be deleted. Copies made by the installer stay
  where they are. To update, run the new download and turn the switch off and on. Turning it off keeps the copy.
- **Two processes:** `lightly` is a small tray process (tray icon, hotkeys, schedule; no window toolkit, measured at
  about 15 MB working set / 4 MB private on Windows). The window is a second process, `lightly --window`, started on
  click and gone when closed. The two talk through files in `%APPDATA%\Lightly` (`schedule.txt`, `status.txt`,
  `events.txt`, `refresh.txt`, `caps.txt`, `tech.txt`).
- **After sleep:** when the PC wakes, the current schedule step is applied again (monitors often wake with their own
  brightness). The Schedule card shows what was last applied, or that the monitor couldn't be reached and will be retried.
- **Quick brightness:** `Ctrl+Alt+Up` / `Ctrl+Alt+Down` change every monitor by 5% (and the SDR level while HDR is on),
  window open or not. The tray menu has the same two items. (Linux/Wayland has no global hotkeys; the tray items still work.)
- Keyboard: Tab between sliders, arrows / PageUp / PageDown / Home / End change the value; the mouse wheel works too.

## Not done yet

Linking monitors to one slider, named profiles (Work / Movie / Night), sunrise/sunset schedule steps, an update check and
translations. A signed installer needs a code-signing certificate; `installer/lightly.iss` builds an unsigned per-user one
with [Inno Setup](https://jrsoftware.org/isinfo.php).

## Build

```
cargo build --release          # target/release/lightly(.exe)
cargo test                     # schedule, clock and parser tests
lightly --dump                 # print what each monitor reports (no window)
```

Windows needs the MSVC build tools (and the Windows SDK's `rc.exe` to embed the icon).

### Microsoft Store package

`store\build.ps1` builds `store\Output\Lightly.msix`. Put the values from Partner Center > *Product identity* in
`store\identity.json` first. It is the same exe, which behaves differently inside the package (`src/store.rs`):

- *Start with Windows* uses the package's startup task (also listed in Settings > Apps > Startup) and makes no copy.
- *HDR level* is not offered: a package can't undo the dimming when it is uninstalled.
- It needs Windows 11, and the package version is the app version with 1 added to the first number (0.4.0 -> 1.4.0.0),
  because the Store doesn't accept a leading 0.

### Linux (experimental)

The Linux backend talks DDC/CI over `/dev/i2c-N` and finds displays via `/sys/class/drm`; the tray uses
StatusNotifierItem over D-Bus (it needs a desktop with a tray host, e.g. KDE, or GNOME with an AppIndicator extension).
**It type-checks (`cargo check --target x86_64-unknown-linux-gnu`) but has not been run on real hardware.**

- Build dependencies are GPUI's: a C toolchain, `pkg-config`, and the X11/Wayland, xkbcommon, fontconfig and Vulkan
  development packages (on Debian/Ubuntu: `libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libxcb1-dev
  libfontconfig-dev libvulkan-dev libx11-xcb-dev`).
- Runtime: `sudo modprobe i2c-dev` and access to `/dev/i2c-*` (add yourself to the `i2c` group, or use a udev rule).
  Lightly shows this hint when no monitor can be opened.
- Not available on Linux: the HDR SDR level slider.
