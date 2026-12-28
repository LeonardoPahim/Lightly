// Lightly - small DDC/CI brightness and input control with a tray icon and a time-of-day schedule.
// The window is destroyed when it goes to the tray, so the process idles at a few MB.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod autostart;
mod daemon;
#[cfg(windows)]
mod install;
mod ipc;
mod clock;
mod ddc;
mod quick;
mod schedule;
mod theme;
mod winhook;

// Per-OS backends. `sys` talks DDC/CI to the monitor; `hdr` is Windows-only (SDR white level).
#[cfg(windows)]
mod hdr;
#[cfg(windows)]
mod hdr_level;
#[cfg(windows)]
mod icc;
#[cfg(windows)]
mod store;
#[cfg(windows)]
mod sys_win;
#[cfg(windows)]
use sys_win as sys;

#[cfg(target_os = "linux")]
mod sys_linux;
#[cfg(target_os = "linux")]
use sys_linux as sys;

#[cfg(not(windows))]
mod hdr {
    //! No HDR/SDR-level control outside Windows: every display reports "not in HDR".
    pub struct Target;
    pub fn find(_: &str) -> Option<Target> {
        None
    }
    pub fn is_active(_: &Target) -> bool {
        false
    }
    pub fn get_percent(_: &Target) -> i32 {
        -1
    }
    pub fn set_percent(_: &Target, _: i32) -> bool {
        false
    }
}

#[cfg(not(windows))]
mod hdr_level {
    //! Uses Windows color profiles; nothing to offer elsewhere.
    pub const MIN: i32 = 10;
    pub fn read(_: &str, _: &str) -> Option<i32> {
        None
    }
    pub fn set(_: &str, _: &str, _: i32) -> bool {
        false
    }
    pub fn resume() {}
    pub fn suspend() {}
}

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

use async_channel::Sender;
use gpui::{
    AnyElement, App, AsyncApp, Bounds, Context, DispatchPhase, FocusHandle, FontWeight, IntoElement, KeyBinding, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Render, ScrollDelta, ScrollEvent, SharedString, Window,
    WindowBounds, WindowHandle, WindowOptions, actions, canvas, div, prelude::*, px, relative, rgb, size,
};
use gpui_platform::application;

use ddc::{Monitor, MonitorSet, vcp};
use schedule::Step;
use theme::{Theme, mix};

actions!(lightly, [Tab, TabPrev]);

/// Everything that reaches the UI from other threads (tray, window hooks, DDC workers, scheduler).
pub enum Msg {
    /// Minimize or Close was pressed: destroy the window, keep the tray icon.
    CloseWindow,
    Refresh,
    Quit,
    Status(String),
    ReloadPage(usize),
    /// Something else changed the brightness (schedule, hotkeys): re-read just that.
    ReloadBrightness,
    /// The monitor ignored a brightness change while HDR is on; it still reports `value`.
    BrightnessLocked { generation: u64, index: usize, value: u32 },
    Loaded { generation: u64, index: usize, first: bool, stage: Stage, caps: HashMap<u8, Vec<u32>>, vals: HashMap<u8, (u32, u32)>, sdr: Option<i32>, tech: Option<u32> },
}

/// Which part of a monitor's values a `Msg::Loaded` carries.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// Brightness and SDR level only, sent ahead so the page is usable at once.
    Quick,
    /// Everything except what a `Quick` before it already delivered.
    Rest,
    All,
}

enum PageState {
    Loading(String),
    Ready,
    NoResponse,
}

struct Page {
    monitor: Monitor,
    name: String,
    state: PageState,
    caps: HashMap<u8, Vec<u32>>,
    /// code -> (current, effective max)
    vals: HashMap<u8, (u32, u32)>,
    sdr: Option<i32>,
    /// Dimming of the whole HDR picture; None when HDR is off or there is no HDR profile to work from.
    hdr_level: Option<i32>,
    /// Brightness as the monitor last reported it (`vals` follows the slider).
    reported: Option<u32>,
    /// The monitor ignores brightness changes in HDR; matters only while `sdr` is known (HDR is on).
    hdr_lock: bool,
    /// MCCS display technology (VCP B6): 6 = OLED.
    tech: Option<u32>,
    /// False until everything was read once (brightness is shown before that).
    complete: bool,
}

type OnChange = Rc<dyn Fn(&mut Root, u32, &mut Context<Root>)>;

struct SliderSpec {
    id: String,
    label: AnyElement,
    label_w: f32,
    trailing: Option<AnyElement>,
    fill: u32,
    value: u32,
    max: u32,
    on_change: OnChange,
}

struct Root {
    tx: Sender<Msg>,
    set: Option<MonitorSet>,
    pages: Vec<Page>,
    selected: usize,
    status: String,
    theme: Theme,
    generation: u64,
    auto_retried: bool,
    /// Counts brightness changes, so only the last one of a drag is checked.
    brightness_edits: Arc<AtomicU64>,
    /// Id of the slider being dragged.
    drag: Option<String>,
    focus: HashMap<String, FocusHandle>,
    autostart: bool,
    /// Desktop appearance reported by the window; only used where the OS setting can't be read directly.
    dark_hint: bool,
    /// Ids of the collapsible cards that are expanded (Color and Schedule start collapsed).
    open: HashSet<String>,
}

// Windows: glyphs from the Segoe Fluent Icons font. Elsewhere: plain Unicode symbols that common fonts have.
#[cfg(windows)]
mod glyph {
    pub const BRIGHTNESS: &str = "\u{E706}";
    pub const INPUT: &str = "\u{E7F4}";
    pub const COLOR: &str = "\u{E790}";
    pub const INFO: &str = "\u{E946}";
    pub const REFRESH: &str = "\u{E72C}";
    pub const CLOCK: &str = "\u{E823}";
    pub const SETTINGS: &str = "\u{E713}";
    pub const LEFT: &str = "\u{E76B}";
    pub const RIGHT: &str = "\u{E76C}";
    pub const REMOVE: &str = "\u{E711}";
}
#[cfg(not(windows))]
mod glyph {
    pub const BRIGHTNESS: &str = "\u{2600}";
    pub const INPUT: &str = "\u{25A3}";
    pub const COLOR: &str = "\u{25D0}";
    pub const INFO: &str = "\u{2139}";
    pub const REFRESH: &str = "\u{27F3}";
    pub const CLOCK: &str = "\u{25F7}";
    pub const SETTINGS: &str = "\u{2699}";
    pub const LEFT: &str = "\u{2039}";
    pub const RIGHT: &str = "\u{203A}";
    pub const REMOVE: &str = "\u{2715}";
}
use glyph::{
    BRIGHTNESS as GLYPH_BRIGHTNESS, CLOCK as GLYPH_CLOCK, COLOR as GLYPH_COLOR, INFO as GLYPH_INFO, INPUT as GLYPH_INPUT, LEFT as GLYPH_LEFT,
    REFRESH as GLYPH_REFRESH, REMOVE as GLYPH_REMOVE, RIGHT as GLYPH_RIGHT, SETTINGS as GLYPH_SETTINGS,
};

/// Empty = the system default font.
#[cfg(windows)]
const FONT: &str = "Segoe UI";
#[cfg(not(windows))]
const FONT: &str = "";
#[cfg(windows)]
const ICON_FONT: &str = "Segoe Fluent Icons";
#[cfg(not(windows))]
const ICON_FONT: &str = "";

#[cfg(windows)]
const AUTOSTART_LABEL: &str = "Start with Windows (in the tray)";
#[cfg(not(windows))]
const AUTOSTART_LABEL: &str = "Start at login (in the tray)";

impl Root {
    /// The window's view. Dropping it (window closed) drops the MonitorSet, which releases the handles.
    fn new(tx: Sender<Msg>, dark_hint: bool, cx: &mut Context<Self>) -> Self {
        let mut root = Root {
            tx,
            set: None,
            pages: Vec::new(),
            selected: 0,
            status: String::new(),
            theme: Theme::load(dark_hint),
            dark_hint,
            generation: 0,
            auto_retried: false,
            brightness_edits: Arc::default(),
            drag: None,
            focus: HashMap::new(),
            autostart: autostart::is_enabled(),
            open: HashSet::new(),
        };
        root.reload_all(cx);
        root
    }

    /// Messages for a live window; Show / CloseWindow / Quit are handled by the app-level loop.
    fn handle(&mut self, msg: Msg, cx: &mut Context<Self>) {
        match msg {
            Msg::Refresh => {
                self.theme = Theme::load(self.dark_hint);
                self.reload_all(cx);
            }
            Msg::CloseWindow | Msg::Quit => {}
            Msg::Status(s) => {
                self.status = s;
                cx.notify();
            }
            Msg::ReloadPage(i) => self.load_pages(vec![i], false),
            Msg::ReloadBrightness => self.reload_brightness(),
            Msg::BrightnessLocked { generation, index, value } => {
                if generation != self.generation {
                    return;
                }
                let Some(p) = self.pages.get_mut(index) else { return };
                p.hdr_lock = true;
                if let Some(v) = p.vals.get_mut(&vcp::BRIGHTNESS) {
                    v.0 = value;
                }
                if self.drag.as_deref() == Some(format!("v{}", vcp::BRIGHTNESS).as_str()) {
                    self.drag = None;
                }
                cx.notify();
            }
            Msg::Loaded { generation, index, first, stage, caps, vals, sdr, tech } => {
                if generation != self.generation || index >= self.pages.len() {
                    return;
                }
                // A monitor that doesn't answer the first time usually does after reopening its handle.
                if first && stage == Stage::All && vals.is_empty() && !self.auto_retried {
                    self.auto_retried = true;
                    self.pages[index].state = PageState::Loading(format!("No answer yet from {}, retrying...", self.pages[index].name));
                    let tx = self.tx.clone();
                    thread::spawn(move || {
                        thread::sleep(Duration::from_secs(1));
                        let _ = tx.try_send(Msg::Refresh);
                    });
                    cx.notify();
                    return;
                }
                let dragging = self.drag.clone();
                let p = &mut self.pages[index];
                if first && stage != Stage::Quick {
                    p.caps = caps;
                    p.tech = tech;
                    p.complete = true;
                }
                if stage != Stage::Rest && dragging.as_deref() != Some(format!("v{}", vcp::SDR_WHITE).as_str()) {
                    p.sdr = sdr;
                }
                if dragging.as_deref() != Some(format!("v{}", vcp::HDR_LEVEL).as_str()) {
                    p.hdr_level = p.sdr.and_then(|_| hdr_level::read(p.monitor.id(), &p.name));
                }
                if stage == Stage::All && vals.is_empty() && sdr.is_none() {
                    p.state = PageState::NoResponse;
                } else {
                    if let Some(v) = vals.get(&vcp::BRIGHTNESS) {
                        p.reported = Some(v.0);
                    }
                    // Keep the value being dragged; everything else follows the monitor.
                    for (code, v) in vals {
                        if dragging.as_deref() != Some(format!("v{code}").as_str()) {
                            p.vals.insert(code, v);
                        }
                    }
                    p.state = PageState::Ready;
                }
                cx.notify();
            }
        }
    }

    fn reload_all(&mut self, cx: &mut Context<Self>) {
        let keep = self.selected;
        self.generation += 1;
        self.pages.clear();
        // Releasing the handles waits for the bus, which can be busy for seconds: never on the UI thread.
        if let Some(old) = self.set.take() {
            thread::spawn(move || drop(old));
        }
        self.status.clear();

        let set = ddc::enumerate();
        if set.0.is_empty() {
            self.status = ddc::hint().unwrap_or_else(|| "No monitors found.".into());
        }
        for m in &set.0 {
            let tx = self.tx.clone();
            let name = m.name.clone();
            m.on_set_failed(move |code| {
                let _ = tx.try_send(Msg::Status(format!("{} didn't accept the {} change.", name, vcp::label(code).to_lowercase())));
            });
            self.pages.push(Page {
                monitor: m.clone(),
                name: m.name.clone(),
                state: PageState::Loading(format!("Talking to {} over DDC/CI...", m.name)),
                caps: HashMap::new(),
                vals: HashMap::new(),
                sdr: None,
                hdr_level: None,
                reported: None,
                hdr_lock: m.hdr_locks_brightness(),
                tech: None,
                complete: false,
            });
        }
        self.set = Some(set);
        self.selected = keep.min(self.pages.len().saturating_sub(1));
        // The page on screen first.
        let mut order: Vec<usize> = (0..self.pages.len()).collect();
        order.sort_by_key(|&i| i != self.selected);
        self.load_pages(order, true);
        cx.notify();
    }

    /// Reads monitors on one worker thread, in the given order; the results come back as Msg::Loaded.
    /// On the first load every monitor's brightness is read before anything else.
    fn load_pages(&self, order: Vec<usize>, first: bool) {
        let (tx, generation) = (self.tx.clone(), self.generation);
        let jobs: Vec<_> = order.into_iter().filter_map(|i| self.pages.get(i).map(|p| (i, p.monitor.clone(), p.caps.clone()))).collect();
        thread::spawn(move || {
            let mut quick = HashSet::new();
            if first {
                for (index, m, _) in &jobs {
                    if let Some(v) = m.get(vcp::BRIGHTNESS) {
                        quick.insert(*index);
                        let _ = tx.try_send(quick_loaded(generation, *index, v, m.read_sdr()));
                    }
                }
            }
            for (index, m, known_caps) in jobs {
                let caps = if first { m.load_caps().map } else { known_caps };
                let sent = quick.contains(&index);
                let mut vals = HashMap::new();
                for code in vcp::ALL {
                    // Not again: the user may have moved the slider since.
                    if sent && code == vcp::BRIGHTNESS {
                        continue;
                    }
                    // Picture mode is vendor-specific; only query it when the monitor advertises it.
                    if code == vcp::PICTURE_MODE && !caps.contains_key(&code) {
                        continue;
                    }
                    let tries = if caps.is_empty() || caps.contains_key(&code) { 3 } else { 1 };
                    if let Some(v) = m.get_tries(code, tries) {
                        vals.insert(code, shown(v));
                    }
                }
                let sdr = m.read_sdr();
                let tech = if first { m.technology() } else { None };
                let stage = if sent { Stage::Rest } else { Stage::All };
                let _ = tx.try_send(Msg::Loaded { generation, index, first, stage, caps, vals, sdr, tech });
            }
        });
    }

    /// Re-reads only the brightness and SDR level, or everything when the connected monitors changed.
    fn reload_brightness(&self) {
        let (tx, generation) = (self.tx.clone(), self.generation);
        let known: Vec<(String, String)> = self.pages.iter().map(|p| (p.name.clone(), p.monitor.id().to_string())).collect();
        thread::spawn(move || {
            // Fresh handles: the ones the pages hold can be stale after sleep or a cable change.
            let set = ddc::enumerate();
            if !set.0.iter().map(|m| (m.name.as_str(), m.id())).eq(known.iter().map(|(n, i)| (n.as_str(), i.as_str()))) {
                let _ = tx.try_send(Msg::Refresh);
                return;
            }
            for (index, m) in set.0.iter().enumerate() {
                if let Some(v) = m.get(vcp::BRIGHTNESS) {
                    let _ = tx.try_send(quick_loaded(generation, index, v, m.read_sdr()));
                }
            }
        });
    }

    fn schedule_reload(&self, index: usize) {
        let tx = self.tx.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(800));
            let _ = tx.try_send(Msg::ReloadPage(index));
        });
    }

    fn set_value(&mut self, code: u8, value: u32, cx: &mut Context<Self>) {
        let Some(p) = self.pages.get_mut(self.selected) else { return };
        if code == vcp::SDR_WHITE {
            if p.sdr == Some(value as i32) {
                return;
            }
            p.sdr = Some(value as i32);
        } else if code == vcp::HDR_LEVEL {
            let value = (value as i32).max(hdr_level::MIN);
            if p.hdr_level == Some(value) {
                return;
            }
            p.hdr_level = Some(value);
        } else {
            let Some(v) = p.vals.get_mut(&code) else { return };
            if v.0 == value {
                return;
            }
            v.0 = value;
        }
        p.monitor.enqueue(code, value);
        if code == vcp::BRIGHTNESS && p.sdr.is_some() {
            if let Some(before) = p.reported {
                let (m, tx, generation, index) = (p.monitor.clone(), self.tx.clone(), self.generation, self.selected);
                let edits = self.brightness_edits.clone();
                let mine = edits.fetch_add(1, Ordering::AcqRel) + 1;
                thread::spawn(move || {
                    // Wait for the slider to rest, then see whether the monitor followed.
                    thread::sleep(Duration::from_millis(500));
                    if edits.load(Ordering::Acquire) == mine && m.detect_hdr_lock(before, value) && edits.load(Ordering::Acquire) == mine {
                        let _ = tx.try_send(Msg::BrightnessLocked { generation, index, value: before });
                    }
                });
            }
        }
        cx.notify();
    }

    fn focus_for(&mut self, id: &str, cx: &mut Context<Self>) -> FocusHandle {
        self.focus.entry(id.to_string()).or_insert_with(|| cx.focus_handle().tab_stop(true)).clone()
    }
}

/// (current, max) as the sliders use it: some monitors (e.g. Gigabyte gains) report a current value above their maximum.
fn shown((cur, max): (u32, u32)) -> (u32, u32) {
    (cur, cur.max(max).min(10000))
}

fn quick_loaded(generation: u64, index: usize, brightness: (u32, u32), sdr: Option<i32>) -> Msg {
    let vals = HashMap::from([(vcp::BRIGHTNESS, shown(brightness))]);
    Msg::Loaded { generation, index, first: false, stage: Stage::Quick, caps: HashMap::new(), vals, sdr, tech: None }
}

// ---------------------------------------------------------------- rendering helpers

fn color(c: u32) -> gpui::Rgba {
    rgb(c)
}

impl Root {
    fn icon(&self, glyph: &'static str, size_px: f32, c: u32) -> impl IntoElement {
        div().when(!ICON_FONT.is_empty(), |d| d.font_family(ICON_FONT)).text_size(px(size_px)).text_color(color(c)).child(glyph)
    }

    fn card(&self, title: &str, glyph: &'static str, rows: Vec<AnyElement>) -> AnyElement {
        let t = self.theme;
        div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .p(px(13.0))
            .rounded(px(10.0))
            .bg(color(t.card))
            .border_1()
            .border_color(color(t.border))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .h(px(26.0))
                    .child(
                        div()
                            .size(px(24.0))
                            .rounded(px(6.0))
                            .bg(color(t.accent_soft))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(self.icon(glyph, 13.0, t.accent)),
                    )
                    .child(div().font_weight(FontWeight::SEMIBOLD).text_size(px(15.0)).child(SharedString::from(title.to_string()))),
            )
            .children(rows)
            .into_any_element()
    }

    /// A card whose body is shown only while expanded; clicking the header toggles it.
    /// `rows` is only built when open, so collapsed cards cost nothing.
    fn dropdown(&self, id: &str, title: &str, glyph: &'static str, summary: Option<String>, rows: Option<Vec<AnyElement>>, cx: &mut Context<Self>) -> AnyElement {
        let t = self.theme;
        let open = rows.is_some();
        let (e, key) = (cx.entity(), id.to_string());
        let header = div()
            .id(SharedString::from(format!("dd-{id}")))
            .flex()
            .items_center()
            .gap(px(10.0))
            .h(px(26.0))
            .cursor_pointer()
            .on_click(move |_, _, cx| {
                e.update(cx, |r, cx| {
                    if !r.open.remove(&key) {
                        r.open.insert(key.clone());
                    }
                    cx.notify();
                })
            })
            .child(
                div()
                    .size(px(24.0))
                    .rounded(px(6.0))
                    .bg(color(t.accent_soft))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(self.icon(glyph, 13.0, t.accent)),
            )
            .child(div().font_weight(FontWeight::SEMIBOLD).text_size(px(15.0)).child(SharedString::from(title.to_string())))
            .child(div().flex_1().text_size(px(12.0)).text_color(color(t.sub_text)).child(summary.unwrap_or_default()))
            .child(div().text_size(px(12.0)).text_color(color(t.sub_text)).child(if open { "\u{25B4}" } else { "\u{25BE}" }));
        div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .p(px(13.0))
            .rounded(px(10.0))
            .bg(color(t.card))
            .border_1()
            .border_color(color(t.border))
            .child(header)
            .children(rows.unwrap_or_default())
            .into_any_element()
    }

    /// Right-hand panel: what is known about the selected monitor.
    fn info_panel(&self) -> AnyElement {
        let t = self.theme;
        let Some(p) = self.pages.get(self.selected) else { return div().into_any_element() };
        let panel = |tech: Option<u32>| match tech {
            Some(6) => "OLED",
            Some(3) => "TFT LCD",
            Some(4) => "LCD",
            Some(1) => "CRT (shadow mask)",
            Some(2) => "CRT (aperture grille)",
            Some(5) => "Plasma",
            Some(7) => "EL",
            Some(8) => "MEM",
            Some(_) => "Other",
            None => "Not reported",
        };
        let mut rows: Vec<(&str, String)> = vec![("Model", p.name.clone()), ("Panel", if p.complete { panel(p.tech) } else { "Reading..." }.into())];
        match p.sdr {
            Some(s) => rows.push(("HDR", format!("On \u{2013} SDR level {s}% ({} nits)", 80 + 4 * s))),
            None => rows.push(("HDR", "Off / not available".into())),
        }
        let name_of = |code: u8, f: fn(u32) -> Option<&'static str>| p.vals.get(&code).map(|v| v.0 & 0xFF).map(|v| f(v).map(str::to_string).unwrap_or(format!("{v:02X}")));
        if let Some(s) = name_of(vcp::INPUT, vcp::input_name) {
            rows.push(("Input", s));
        }
        if let Some(s) = name_of(vcp::COLOR_PRESET, vcp::preset_name) {
            rows.push(("Color preset", s));
        }
        if let Some(&(c, m)) = p.vals.get(&vcp::BRIGHTNESS) {
            let lock = if p.hdr_lock && p.sdr.is_some() { " (locked in HDR)" } else { "" };
            rows.push(("Brightness", format!("{c} / {m}{lock}")));
        }
        if let Some(&(c, m)) = p.vals.get(&vcp::CONTRAST) {
            rows.push(("Contrast", format!("{c} / {m}")));
        }
        let sch = schedule::get(&p.name);
        rows.push((
            "Schedule",
            if sch.enabled && !sch.steps.is_empty() { format!("On \u{2013} {} steps", sch.steps.len()) } else { "Off".into() },
        ));

        let mut col = div().flex().flex_col().gap(px(9.0));
        for (k, v) in rows {
            col = col.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(1.0))
                    .child(div().text_size(px(11.0)).text_color(color(t.sub_text)).child(k))
                    .child(div().text_size(px(13.0)).child(v)),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .p(px(14.0))
            .rounded(px(10.0))
            .bg(color(t.card))
            .border_1()
            .border_color(color(t.border))
            .child(div().font_weight(FontWeight::SEMIBOLD).text_size(px(15.0)).child("Monitor info"))
            .child(col)
            .into_any_element()
    }

    fn message(&self, text: String) -> AnyElement {
        div().text_size(px(13.0)).text_color(color(self.theme.sub_text)).child(text).into_any_element()
    }

    fn text_label(&self, text: String) -> AnyElement {
        div().text_size(px(13.0)).child(text).into_any_element()
    }

    /// label | track | value pill [| trailing]. Drag, click, mouse wheel and the keyboard all end in `on_change`.
    fn slider_row(&mut self, window: &Window, cx: &mut Context<Self>, spec: SliderSpec) -> AnyElement {
        let t = self.theme;
        let SliderSpec { id, label, label_w, trailing, fill, value, max, on_change } = spec;
        let max = max.max(1);
        let frac = (value.min(max) as f32 / max as f32).clamp(0.0, 1.0);
        let entity = cx.entity();
        let fh = self.focus_for(&id, cx);
        let focused = fh.is_focused(window);

        let track = canvas(
            |_, _, _| (),
            {
                let (entity, on_change, id, fh) = (entity.clone(), on_change.clone(), id.clone(), fh.clone());
                move |bounds: Bounds<Pixels>, _, window, _| {
                    // The visible part of the scrolling page: a slider scrolled out of it must not take clicks meant for the tabs.
                    let visible = window.content_mask().bounds;
                    let value_at = move |x: Pixels| -> u32 { ((((x - bounds.origin.x) / bounds.size.width).clamp(0.0, 1.0)) * max as f32).round() as u32 };
                    window.on_mouse_event({
                        let (entity, on_change, id, fh) = (entity.clone(), on_change.clone(), id.clone(), fh.clone());
                        move |ev: &MouseDownEvent, phase, window, cx| {
                            if phase != DispatchPhase::Bubble || ev.button != MouseButton::Left {
                                return;
                            }
                            // Grab area is a little taller than the track so the thumb is easy to hit.
                            let hit = Bounds { origin: bounds.origin - gpui::point(px(10.0), px(12.0)), size: bounds.size + gpui::size(px(20.0), px(24.0)) };
                            if hit.contains(&ev.position) && visible.contains(&ev.position) {
                                window.focus(&fh, cx);
                                let (id, on_change) = (id.clone(), on_change.clone());
                                entity.update(cx, |r, cx| {
                                    r.drag = Some(id);
                                    on_change(r, value_at(ev.position.x), cx);
                                });
                            }
                        }
                    });
                    window.on_mouse_event({
                        let (entity, on_change, id) = (entity.clone(), on_change.clone(), id.clone());
                        move |ev: &MouseMoveEvent, _, _, cx| {
                            if entity.read(cx).drag.as_deref() == Some(id.as_str()) {
                                entity.update(cx, |r, cx| on_change(r, value_at(ev.position.x), cx));
                            }
                        }
                    });
                    window.on_mouse_event({
                        let (entity, id) = (entity.clone(), id.clone());
                        move |_: &MouseUpEvent, _, _, cx| {
                            if entity.read(cx).drag.as_deref() == Some(id.as_str()) {
                                entity.update(cx, |r, cx| {
                                    r.drag = None;
                                    cx.notify();
                                });
                            }
                        }
                    });
                }
            },
        )
        .absolute()
        .size_full();

        let step = (max / 50).max(1);
        let big = (max / 10).max(1);
        let (wheel_entity, wheel_change) = (entity.clone(), on_change.clone());
        let (key_entity, key_change) = (entity.clone(), on_change.clone());

        let mut row = div()
            .id(SharedString::from(format!("slider-{id}")))
            .track_focus(&fh)
            .flex()
            .items_center()
            .h(px(30.0))
            .on_scroll(move |ev: &ScrollEvent, _, cx| {
                let dy = match ev.delta {
                    ScrollDelta::Pixels(p) => f32::from(p.y),
                    ScrollDelta::Lines(l) => l.y,
                };
                if dy == 0.0 {
                    return;
                }
                let next = if dy > 0.0 { value.saturating_add(step).min(max) } else { value.saturating_sub(step) };
                let change = wheel_change.clone();
                wheel_entity.update(cx, |r, cx| change(r, next, cx));
            })
            .on_key_down(move |ev: &KeyDownEvent, _, cx| {
                let next = match ev.keystroke.key.as_str() {
                    "left" | "down" => value.saturating_sub(1),
                    "right" | "up" => value.saturating_add(1).min(max),
                    "pagedown" => value.saturating_sub(big),
                    "pageup" => value.saturating_add(big).min(max),
                    "home" => 0,
                    "end" => max,
                    _ => return,
                };
                let change = key_change.clone();
                key_entity.update(cx, |r, cx| change(r, next, cx));
                cx.stop_propagation();
            })
            .child(div().w(px(label_w)).flex_none().child(label))
            .child(
                // The track keeps a thumb-radius margin on both ends so the thumb never leaves the row.
                div()
                    .relative()
                    .flex_1()
                    .h(px(30.0))
                    .mx(px(9.0))
                    .child(
                        div()
                            .absolute()
                            .top(px(12.5))
                            .w_full()
                            .h(px(5.0))
                            .rounded_full()
                            .bg(color(t.track))
                            .child(
                                div().relative().w(relative(frac)).h_full().rounded_full().bg(color(fill)).child(
                                    div()
                                        .absolute()
                                        .right(px(-9.0))
                                        .top(px(-6.5))
                                        .size(px(18.0))
                                        .rounded_full()
                                        .bg(color(if focused { t.accent } else { t.border }))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(
                                            div().size(px(16.0)).rounded_full().bg(color(t.thumb)).flex().items_center().justify_center().child(
                                                div().size(px(10.0)).rounded_full().bg(color(fill)),
                                            ),
                                        ),
                                ),
                            ),
                    )
                    .child(track),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(38.0))
                    .h(px(22.0))
                    .ml(px(10.0))
                    .rounded_full()
                    .bg(color(mix(t.card, fill, if t.dark { 0.22 } else { 0.12 })))
                    .flex()
                    .items_center()
                    .justify_center()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(13.0))
                    .child(value.to_string()),
            );
        if let Some(tr) = trailing {
            row = row.child(div().flex_none().ml(px(6.0)).child(tr));
        }
        row.into_any_element()
    }

    /// A slider that can't be used: same layout as `slider_row`, faded, without a thumb or any input handling.
    fn locked_slider(&self, label: String, value: u32, max: u32) -> AnyElement {
        let t = self.theme;
        let frac = (value as f32 / max.max(1) as f32).clamp(0.0, 1.0);
        div()
            .flex()
            .items_center()
            .h(px(30.0))
            .opacity(0.5)
            .child(div().w(px(78.0)).flex_none().child(self.text_label(label)))
            .child(
                div().flex_1().mx(px(9.0)).h(px(5.0)).rounded_full().bg(color(t.track)).child(div().w(relative(frac)).h_full().rounded_full().bg(color(t.sub_text))),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(38.0))
                    .h(px(22.0))
                    .ml(px(10.0))
                    .rounded_full()
                    .bg(color(t.track))
                    .flex()
                    .items_center()
                    .justify_center()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(value.to_string()),
            )
            .into_any_element()
    }

    fn vcp_slider(&mut self, window: &Window, cx: &mut Context<Self>, code: u8, fill: u32, value: u32, max: u32) -> AnyElement {
        let label = self.text_label(vcp::label(code));
        let on_change: OnChange = Rc::new(move |r, v, cx| r.set_value(code, v, cx));
        self.slider_row(window, cx, SliderSpec { id: format!("v{code}"), label, label_w: 78.0, trailing: None, fill, value, max, on_change })
    }

    fn chip(&self, id: String, text: String, selected: bool, swatch: Option<u32>, on_click: impl Fn(&mut Window, &mut App) + 'static) -> AnyElement {
        let t = self.theme;
        let (bg, hover_bg, fg) = if selected { (t.accent, mix(t.accent, t.card, 0.12), t.on_accent) } else { (t.chip, t.chip_hover, t.text) };
        let mut el = div()
            .id(SharedString::from(id))
            .flex()
            .items_center()
            .gap(px(6.0))
            .h(px(28.0))
            .px(px(11.0))
            .rounded_full()
            .bg(color(bg))
            .text_color(color(fg))
            .text_size(px(13.0))
            .cursor_pointer()
            .hover(move |s| s.bg(color(hover_bg)))
            .on_click(move |_, w, cx| on_click(w, cx));
        if !selected {
            el = el.border_1().border_color(color(t.border));
        }
        if let Some(sw) = swatch {
            el = el.child(div().size(px(10.0)).rounded_full().bg(color(sw)).border_1().border_color(color(if selected { t.on_accent } else { t.border })));
        }
        el.child(text).into_any_element()
    }

    /// Small round icon button (steppers, remove).
    fn icon_button(&self, id: String, glyph: &'static str, on_click: impl Fn(&mut Window, &mut App) + 'static) -> AnyElement {
        let t = self.theme;
        div()
            .id(SharedString::from(id))
            .flex_none()
            .size(px(22.0))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(move |s| s.bg(color(t.chip_hover)))
            .on_click(move |_, w, cx| on_click(w, cx))
            .child(self.icon(glyph, 11.0, t.text))
            .into_any_element()
    }

    /// A wrapping row of chips for a VCP code with a list of choices, or None when the monitor doesn't offer it.
    fn chips(&self, code: u8, label: Option<&str>, fallback: &[u32], reload_after: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.pages.get(self.selected)?;
        let readable = p.vals.get(&code).map(|v| v.0 & 0xFF);
        let listed = p.caps.get(&code).filter(|l| !l.is_empty());
        if readable.is_none() && listed.is_none() {
            return None;
        }
        let mut options: Vec<u32> = listed.cloned().unwrap_or_else(|| fallback.to_vec());
        if let Some(c) = readable {
            if !options.contains(&c) {
                options.insert(0, c);
            }
        }
        if options.is_empty() {
            return None;
        }
        // Vendor-specific picture modes get numbered (Mode 1, Mode 2...) rather than shown as hex codes.
        let standard_modes = options.iter().all(|&o| o <= 0x0A || o == 0xF0);
        let mut unknown = 0;
        let entity = cx.entity();
        let index = self.selected;
        let mut row = div().flex().flex_wrap().gap(px(5.0));
        for o in options {
            let known = match code {
                vcp::INPUT => vcp::input_name(o),
                vcp::COLOR_PRESET => vcp::preset_name(o),
                _ => vcp::mode_name(o),
            };
            let name = match known {
                Some(n) if !(code == vcp::PICTURE_MODE && !standard_modes) => n.to_string(),
                _ => {
                    let prefix = match code {
                        vcp::INPUT => "Input",
                        vcp::COLOR_PRESET => "Preset",
                        _ => "Mode",
                    };
                    if code == vcp::PICTURE_MODE {
                        unknown += 1;
                        format!("{prefix} {unknown}")
                    } else {
                        format!("{prefix} {o:02X}")
                    }
                }
            };
            let swatch = (code == vcp::COLOR_PRESET).then(|| vcp::preset_swatch(o)).flatten();
            let e = entity.clone();
            row = row.child(self.chip(format!("chip-{code}-{o}"), name, readable == Some(o), swatch, move |_, cx| {
                e.update(cx, |r, cx| {
                    if let Some(v) = r.pages.get_mut(index).and_then(|p| p.vals.get_mut(&code)) {
                        v.0 = o;
                    }
                    if let Some(p) = r.pages.get(index) {
                        p.monitor.enqueue(code, o);
                    }
                    // Presets/modes change the gains and brightness, so re-read them afterwards.
                    if reload_after {
                        r.schedule_reload(index);
                    }
                    cx.notify();
                });
            }));
        }
        Some(match label {
            Some(l) => div()
                .flex()
                .gap(px(0.0))
                .child(div().w(px(78.0)).flex_none().h(px(28.0)).flex().items_center().text_size(px(13.0)).child(l.to_string()))
                .child(row.flex_1())
                .into_any_element(),
            None => row.into_any_element(),
        })
    }

    /// The time-of-day brightness schedule of one monitor.
    fn schedule_rows(&mut self, window: &Window, cx: &mut Context<Self>, name: &str, hdr_on: bool, locked: bool) -> Vec<AnyElement> {
        let t = self.theme;
        let entity = cx.entity();
        let sch = schedule::get(name);
        let mut rows: Vec<AnyElement> = Vec::new();

        // On/off.
        {
            let (e, n) = (entity.clone(), name.to_string());
            rows.push(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(self.text_label("Change brightness by time of day".into()))
                    .child(self.chip(format!("sch-on-{name}"), if sch.enabled { "On".into() } else { "Off".into() }, sch.enabled, None, move |_, cx| {
                        schedule::edit(&n, |s| s.enabled = !s.enabled);
                        schedule::save_now();
                        e.update(cx, |_, cx| cx.notify());
                    }))
                    .into_any_element(),
            );
        }
        if !sch.enabled {
            if !sch.steps.is_empty() {
                rows.push(self.message("The schedule is off, so these steps won't run. Turn it on to use them.".into()));
            }
        } else if let Some(s) = schedule::last_status(name) {
            rows.push(self.message(s));
        }
        rows.push(self.message(if locked {
            "Each step sets the SDR level, because this monitor locks its brightness while HDR is on. The latest step before now stays in force until the next one."
        } else if hdr_on {
            "Each step sets Brightness and, because HDR is on, the SDR level too. The latest step before now stays in force until the next one."
        } else {
            "Each step sets Brightness. The latest step before now stays in force until the next one."
        }
        .into()));

        for (i, st) in sch.steps.iter().enumerate() {
            let (h, m) = (st.minutes / 60, st.minutes % 60);
            let time_btn = |this: &Self, key: &str, glyph: &'static str, delta_min: i32| -> AnyElement {
                let (e, n) = (entity.clone(), name.to_string());
                this.icon_button(format!("st-{name}-{i}-{key}"), glyph, move |_, cx| {
                    schedule::edit(&n, |s| {
                        if let Some(step) = s.steps.get_mut(i) {
                            let (hh, mm) = (step.minutes as i32 / 60, step.minutes as i32 % 60);
                            step.minutes = if delta_min.abs() >= 60 {
                                (((hh + delta_min / 60).rem_euclid(24)) * 60 + mm) as u16
                            } else {
                                (hh * 60 + (mm + delta_min).rem_euclid(60)) as u16
                            };
                        }
                    });
                    e.update(cx, |_, cx| cx.notify());
                })
            };
            let label = div()
                .flex()
                .items_center()
                .child(time_btn(self, "hm", GLYPH_LEFT, -60))
                .child(div().w(px(20.0)).flex().justify_center().text_size(px(13.0)).font_weight(FontWeight::SEMIBOLD).child(format!("{h:02}")))
                .child(time_btn(self, "hp", GLYPH_RIGHT, 60))
                .child(div().w(px(6.0)).flex().justify_center().text_size(px(13.0)).child(":"))
                .child(time_btn(self, "mm", GLYPH_LEFT, -5))
                .child(div().w(px(20.0)).flex().justify_center().text_size(px(13.0)).font_weight(FontWeight::SEMIBOLD).child(format!("{m:02}")))
                .child(time_btn(self, "mp", GLYPH_RIGHT, 5))
                .into_any_element();
            let remove = {
                let (e, n) = (entity.clone(), name.to_string());
                self.icon_button(format!("st-{name}-{i}-x"), GLYPH_REMOVE, move |_, cx| {
                    schedule::edit(&n, |s| {
                        if i < s.steps.len() {
                            s.steps.remove(i);
                        }
                    });
                    e.update(cx, |_, cx| cx.notify());
                })
            };
            let n = name.to_string();
            let on_change: OnChange = Rc::new(move |_, v, cx| {
                schedule::edit(&n, |s| {
                    if let Some(step) = s.steps.get_mut(i) {
                        step.pct = v.min(100) as u8;
                    }
                });
                cx.notify();
            });
            rows.push(self.slider_row(
                window,
                cx,
                SliderSpec { id: format!("sch-{name}-{i}"), label, label_w: 156.0, trailing: Some(remove), fill: t.accent, value: st.pct as u32, max: 100, on_change },
            ));
        }

        // Actions.
        let mut actions = div().flex().flex_wrap().gap(px(5.0));
        {
            let (e, n) = (entity.clone(), name.to_string());
            actions = actions.child(self.chip(format!("sch-add-{name}"), "Add step".into(), false, None, move |_, cx| {
                schedule::edit(&n, |s| {
                    if s.steps.len() >= schedule::MAX_STEPS {
                        return;
                    }
                    let next = match s.steps.last() {
                        Some(l) => Step { minutes: (l.minutes + 60) % 1440, pct: l.pct.saturating_sub(5) },
                        None => Step { minutes: 12 * 60, pct: 50 },
                    };
                    s.steps.push(next);
                });
                e.update(cx, |_, cx| cx.notify());
            }));
        }
        if sch.steps.is_empty() {
            let (e, n) = (entity.clone(), name.to_string());
            actions = actions.child(self.chip(format!("sch-tpl-{name}"), "Use 60 / 50 / 45 / 40 template".into(), false, None, move |_, cx| {
                schedule::edit(&n, |s| s.steps = Schedule_template());
                e.update(cx, |_, cx| cx.notify());
            }));
        }
        rows.push(actions.into_any_element());
        rows
    }

    fn app_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let entity = cx.entity();
        let on = self.autostart;
        let chip = self.chip("autostart".into(), if on { "On".into() } else { "Off".into() }, on, None, move |_, cx| {
            entity.update(cx, |r, cx| {
                let want = !r.autostart;
                if autostart::set_enabled(want) {
                    r.autostart = want;
                } else {
                    r.status = autostart::failure_hint().into();
                }
                cx.notify();
            });
        });
        let row = div().flex().items_center().justify_between().child(self.text_label(AUTOSTART_LABEL.into())).child(chip);
        self.card("App", GLYPH_SETTINGS, vec![row.into_any_element()])
    }

    fn page_cards(&mut self, window: &Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let t = self.theme;
        let Some(p) = self.pages.get(self.selected) else { return Vec::new() };
        let (name, vals, sdr, oled) = (p.name.clone(), p.vals.clone(), p.sdr, p.tech == Some(6));
        let mut cards = Vec::new();
        match &p.state {
            PageState::Loading(text) => {
                let text = text.clone();
                cards.push(self.card("Reading monitor", GLYPH_INFO, vec![self.message(text)]));
                cards.push(self.app_card(cx));
                return cards;
            }
            PageState::NoResponse => {
                cards.push(self.card(
                    "No response",
                    GLYPH_INFO,
                    vec![self.message("This monitor didn't answer over DDC/CI. Make sure DDC/CI is enabled in its on-screen menu, then press Refresh.".into())],
                ));
                cards.push(self.app_card(cx));
                return cards;
            }
            PageState::Ready => {}
        }

        let (level, locked) = (self.pages[self.selected].hdr_level, sdr.is_some() && self.pages[self.selected].hdr_lock);
        let mut display: Vec<AnyElement> = Vec::new();
        if let Some(l) = level {
            display.push(self.vcp_slider(window, cx, vcp::HDR_LEVEL, t.accent, l as u32, 100));
        }
        let _ = oled;
        if let Some(s) = sdr {
            display.push(self.vcp_slider(window, cx, vcp::SDR_WHITE, t.accent, s as u32, 100));
        }
        for code in [vcp::BRIGHTNESS, vcp::CONTRAST] {
            if let Some(&(cur, max)) = vals.get(&code) {
                if locked && code == vcp::BRIGHTNESS {
                    display.push(self.locked_slider(vcp::label(code), cur, max));
                    display.push(self.message(if level.is_some() {
                        "This monitor locks its brightness while HDR is on. HDR level dims everything, SDR level only the desktop and normal apps."
                    } else {
                        "This monitor locks its brightness while HDR is on. Use SDR level instead."
                    }
                    .into()));
                    continue;
                }
                display.push(self.vcp_slider(window, cx, code, t.accent, cur, max));
            }
        }

        let input: Vec<AnyElement> = self.chips(vcp::INPUT, None, &vcp::FALLBACK_INPUTS, false, cx).into_iter().collect();

        let mut color_rows: Vec<AnyElement> = Vec::new();
        color_rows.extend(self.chips(vcp::COLOR_PRESET, Some("Preset"), &[], true, cx));
        color_rows.extend(self.chips(vcp::PICTURE_MODE, Some("Mode"), &[], true, cx));
        for (code, fill) in [(vcp::RED, t.red), (vcp::GREEN, t.green), (vcp::BLUE, t.blue)] {
            if let Some(&(cur, max)) = vals.get(&code) {
                color_rows.push(self.vcp_slider(window, cx, code, fill, cur, max));
            }
        }

        if !display.is_empty() {
            cards.push(self.card("Display", GLYPH_BRIGHTNESS, display));
        }
        if !input.is_empty() {
            // Title on the left, the input buttons in the same row.
            cards.push(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .px(px(13.0))
                    .py(px(10.0))
                    .rounded(px(10.0))
                    .bg(color(t.card))
                    .border_1()
                    .border_color(color(t.border))
                    .child(
                        div()
                            .size(px(24.0))
                            .flex_none()
                            .rounded(px(6.0))
                            .bg(color(t.accent_soft))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(self.icon(GLYPH_INPUT, 13.0, t.accent)),
                    )
                    .child(div().flex_none().font_weight(FontWeight::SEMIBOLD).text_size(px(15.0)).child("Input"))
                    .child(div().flex_1().flex().justify_end().children(input))
                    .into_any_element(),
            );
        }
        if !color_rows.is_empty() {
            let open = self.open.contains("color");
            let rows = open.then_some(color_rows);
            cards.push(self.dropdown("color", "Color", GLYPH_COLOR, None, rows, cx));
        }
        if vals.contains_key(&vcp::BRIGHTNESS) || sdr.is_some() {
            let sch = schedule::get(&name);
            let summary = Some(if sch.enabled && !sch.steps.is_empty() { format!("On \u{2013} {} steps", sch.steps.len()) } else { "Off".into() });
            let rows = self.open.contains("schedule").then(|| self.schedule_rows(window, cx, &name, sdr.is_some(), locked));
            cards.push(self.dropdown("schedule", "Schedule", GLYPH_CLOCK, summary, rows, cx));
        }
        cards.push(self.app_card(cx));
        cards
    }
}

#[allow(non_snake_case)]
fn Schedule_template() -> Vec<Step> {
    schedule::Schedule::template()
}

impl Render for Root {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Follow the desktop's light/dark switch while the window is open (Windows reads its own setting on Refresh).
        let dark = matches!(window.appearance(), gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark);
        if dark != self.dark_hint {
            self.dark_hint = dark;
            self.theme = Theme::load(dark);
        }
        let t = self.theme;
        let entity = cx.entity();

        let mut tabs = div().flex().flex_wrap().gap(px(5.0)).flex_1();
        for (i, p) in self.pages.iter().enumerate() {
            let e = entity.clone();
            let selected = i == self.selected;
            let (bg, fg) = if selected { (t.accent, t.on_accent) } else { (t.chip, t.text) };
            let mut tab = div()
                .id(SharedString::from(format!("tab-{i}")))
                .flex()
                .items_center()
                .gap(px(7.0))
                .h(px(28.0))
                .px(px(11.0))
                .rounded_full()
                .bg(color(bg))
                .text_color(color(fg))
                .text_size(px(13.0))
                .cursor_pointer()
                .on_click(move |_, _, cx| {
                    e.update(cx, |r, cx| {
                        r.selected = i;
                        cx.notify();
                    })
                });
            if !selected {
                tab = tab.border_1().border_color(color(t.border));
            }
            let mut tab = tab.child(self.icon(GLYPH_INPUT, 12.0, fg)).child(p.name.clone());
            if p.tech == Some(6) {
                let (tag_bg, tag_fg) = if selected { (t.on_accent, t.accent) } else { (t.accent, t.on_accent) };
                tab = tab.child(
                    div().text_size(px(10.0)).font_weight(FontWeight::SEMIBOLD).px(px(5.0)).rounded_full().bg(color(tag_bg)).text_color(color(tag_fg)).child("OLED"),
                );
            }
            tabs = tabs.child(tab);
        }

        let refresh_tx = self.tx.clone();
        let refresh = div()
            .id("refresh")
            .flex_none()
            .size(px(28.0))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(move |s| s.bg(color(t.chip_hover)))
            .on_click(move |_, _, _| {
                ddc::forget_caps();
                let _ = refresh_tx.try_send(Msg::Refresh);
            })
            .child(self.icon(GLYPH_REFRESH, 13.0, t.text));

        let cards = self.page_cards(window, cx);

        let info = self.info_panel();

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(color(t.back))
            .text_color(color(t.text))
            .when(!FONT.is_empty(), |d| d.font_family(FONT))
            .text_size(px(13.0))
            .on_action(cx.listener(|_, _: &Tab, window, cx| window.focus_next(cx)))
            .on_action(cx.listener(|_, _: &TabPrev, window, cx| window.focus_prev(cx)))
            .child(div().flex().items_start().gap(px(6.0)).px(px(12.0)).pt(px(10.0)).pb(px(10.0)).child(tabs).child(refresh))
            .child(
                // Controls on the left (scrolls if needed), monitor info on the right.
                div()
                    .flex()
                    .flex_1()
                    .min_h(px(0.0))
                    .gap(px(8.0))
                    .px(px(12.0))
                    .pb(px(12.0))
                    .child(
                        div()
                            .id("pages")
                            .flex_1()
                            .min_w(px(0.0))
                            .h_full()
                            .overflow_y_scroll()
                            .child(div().flex().flex_col().gap(px(8.0)).children(cards)),
                    )
                    .child(div().id("info").w(px(250.0)).flex_none().h_full().overflow_y_scroll().child(info)),
            )
            .when(!self.status.is_empty(), |d| {
                d.child(div().px(px(14.0)).py(px(4.0)).text_size(px(12.0)).text_color(color(t.sub_text)).child(self.status.clone()))
            })
    }
}

// ---------------------------------------------------------------- entry point

fn dump() {
    let set = ddc::enumerate();
    for m in &set.0 {
        let caps = m.load_caps();
        println!("{}", m.name);
        println!("  id: {}", m.id());
        let mut c: Vec<_> = caps.map.keys().collect();
        c.sort();
        println!("  caps: {}", if c.is_empty() { "(none)".into() } else { c.iter().map(|k| format!("{k:02X}")).collect::<Vec<_>>().join(" ") });
        match m.read_sdr() {
            Some(s) => println!("  HDR: on, SDR level {s}, HDR level {:?}", hdr_level::read(m.id(), &m.name)),
            None => println!("  HDR: off / not available"),
        }
        println!("  technology (VCP B6): {:?}", m.technology());
        for code in vcp::ALL {
            match m.get(code) {
                Some((cur, max)) => println!("  {}: {cur} / {max}", vcp::label(code)),
                None => println!("  {}: n/a", vcp::label(code)),
            }
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--dump") {
        dump();
        return;
    }
    if args.get(1).map(String::as_str) == Some("--restore-hdr") {
        // For the uninstaller: the user's own HDR profiles again.
        hdr_level::suspend();
        return;
    }
    if args.iter().any(|a| a == "--window") {
        run_window();
    } else {
        // The default process is the small tray process (tray icon, hotkeys, schedule); it opens the window
        // process on demand. `--hidden` (autostart) starts it without opening the window.
        #[cfg(windows)]
        let at_sign_in = store::started_at_sign_in();
        #[cfg(not(windows))]
        let at_sign_in = false;
        daemon::run(!at_sign_in && !args.iter().any(|a| a == "--hidden"));
    }
}

/// The window process: runs only while the window is open and exits when it is closed.
fn run_window() {
    schedule::load();
    application().run(move |cx: &mut App| {
        let (tx, rx) = async_channel::unbounded::<Msg>();
        winhook::init(tx.clone());
        cx.bind_keys([KeyBinding::new("tab", Tab, None), KeyBinding::new("shift-tab", TabPrev, None)]);

        // The tray process changes brightness behind the window's back (schedule, hotkeys); it signals that
        // through a file stamp, which is polled here every two seconds while the window exists.
        {
            let tx = tx.clone();
            thread::spawn(move || {
                let mut seen = ipc::stamps();
                loop {
                    thread::sleep(Duration::from_secs(2));
                    let now = ipc::stamps();
                    if now.1 != seen.1 {
                        let _ = tx.try_send(Msg::Refresh);
                    } else if now.0 != seen.0 {
                        let _ = tx.try_send(Msg::ReloadBrightness);
                    }
                    seen = now;
                }
            });
        }

        cx.spawn(async move |cx| {
            let window = open_window(cx, &tx).await;
            if window.is_none() {
                cx.update(|cx| cx.quit());
                return;
            }
            while let Ok(msg) = rx.recv().await {
                match msg {
                    Msg::CloseWindow | Msg::Quit => {
                        schedule::save_now();
                        cx.update(|cx| cx.quit());
                        break;
                    }
                    other => {
                        if let Some(w) = window {
                            let _ = cx.update(|cx| w.update(cx, |root, _, cx| root.handle(other, cx)));
                        }
                    }
                }
            }
        })
        .detach();
        cx.activate(true);
    });
}
async fn open_window(cx: &mut AsyncApp, tx: &Sender<Msg>) -> Option<WindowHandle<Root>> {
    let tx = tx.clone();
    let task = cx.update(|cx| {
        let bounds = Bounds::centered(None, size(px(880.0), px(520.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(gpui::TitlebarOptions { title: Some("Lightly".into()), ..Default::default() }),
                ..Default::default()
            },
            move |window, cx| {
                let dark = matches!(window.appearance(), gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark);
                winhook::attach_window(window, cx, &Theme::load(dark));
                cx.new(|cx| Root::new(tx, dark, cx))
            },
        )
    });
    let handle = task.await.ok()?;
    cx.update(|cx| cx.activate(true));
    Some(handle)
}


