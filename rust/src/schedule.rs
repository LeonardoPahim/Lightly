//! Time-of-day brightness schedule, per monitor (meant for OLED care: e.g. 60 / 50 / 45 / 40 through the day).
//!
//! A background thread sleeps until the next step is due (a condvar wait, capped at 5 minutes so clock
//! changes and resume-from-sleep are noticed), applies the step that is current, and goes back to sleep.
//! A step is applied when it becomes current, when it is edited, or on "Apply now" - never continuously,
//! so manual changes stick until the next step.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Condvar, Mutex};
use std::thread;
use std::time::Duration;

use crate::ddc::{self, vcp};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Step {
    /// Minutes after midnight, 0..1440.
    pub minutes: u16,
    /// 0..=100
    pub pct: u8,
}

#[derive(Clone, Default)]
pub struct Schedule {
    pub enabled: bool,
    pub steps: Vec<Step>,
}

impl Schedule {
    fn sort(&mut self) {
        self.steps.sort_by_key(|s| s.minutes);
    }

    pub fn template() -> Vec<Step> {
        [(8, 60), (13, 50), (18, 45), (22, 40)].iter().map(|&(h, p)| Step { minutes: h * 60, pct: p }).collect()
    }
}

#[derive(Default)]
struct State {
    schedules: BTreeMap<String, Schedule>,
    rev: u64,
}

static STATE: Mutex<State> = Mutex::new(State { schedules: BTreeMap::new(), rev: 0 });
static WAKE: Condvar = Condvar::new();

pub fn get(name: &str) -> Schedule {
    STATE.lock().unwrap().schedules.get(name).cloned().unwrap_or_default()
}

/// Edits one monitor's schedule, keeps steps sorted, wakes the scheduler and saves shortly after.
pub fn edit(name: &str, f: impl FnOnce(&mut Schedule)) {
    let rev = {
        let mut s = STATE.lock().unwrap();
        let sch = s.schedules.entry(name.to_string()).or_default();
        f(sch);
        sch.sort();
        s.rev += 1;
        s.rev
    };
    WAKE.notify_all();
    // Debounced save: a slider drag produces many edits, only the last one is written.
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(500));
        if STATE.lock().unwrap().rev == rev {
            save();
        }
    });
}

/// What the scheduler last did for this monitor, if anything. Kept in a file because the scheduler
/// (tray process) and the window are different processes.
pub fn last_status(name: &str) -> Option<String> {
    let text = std::fs::read_to_string(config_dir().join("status.txt")).ok()?;
    text.lines().filter_map(|l| l.split_once('\t')).find(|(k, _)| *k == name).map(|(_, v)| v.to_string())
}

fn set_status(name: &str, text: String) {
    let file = config_dir().join("status.txt");
    let old = std::fs::read_to_string(&file).unwrap_or_default();
    let mut all: BTreeMap<String, String> = old.lines().filter_map(|l| l.split_once('\t')).map(|(k, v)| (k.to_string(), v.to_string())).collect();
    all.insert(name.to_string(), text);
    let out: String = all.iter().map(|(k, v)| format!("{k}\t{v}\n")).collect();
    let _ = std::fs::create_dir_all(config_dir());
    let _ = std::fs::write(file, out);
}

/// Applies the step that is current right now, on a worker thread; `done` runs afterwards.
/// Used by the window's "Apply now" (the tray process does the timed applying).
pub fn apply_now(name: &str, done: impl FnOnce() + Send + 'static) {
    let name = name.to_string();
    thread::spawn(move || {
        let (day, now_secs) = crate::clock::local_now();
        let pct = {
            let s = STATE.lock().unwrap();
            s.schedules.get(&name).filter(|x| !x.steps.is_empty()).map(|x| x.steps[current_slot(&x.steps, day, now_secs / 60).0].pct)
        };
        if let Some(pct) = pct {
            let text = if apply(&name, pct) { format!("Applied {pct}% at {:02}:{:02}", now_secs / 3600, now_secs / 60 % 60) } else { "Couldn't reach the monitor".into() };
            set_status(&name, text);
        }
        done();
    });
}

/// Writes pending edits immediately (the window calls this before it exits).
pub fn save_now() {
    // Nothing was edited in this process: don't overwrite the file (it may hold a newer or older schedule).
    if STATE.lock().unwrap().rev == 0 {
        return;
    }
    save();
}

/// Modification time of the schedule file; the tray process polls it while a window is open.
pub fn file_stamp() -> Option<std::time::SystemTime> {
    std::fs::metadata(path()).ok()?.modified().ok()
}

/// Re-reads the file (the window process saved an edit) and wakes the scheduler so it can act on it.
pub fn reload() {
    STATE.lock().unwrap().schedules.clear();
    load();
    WAKE.notify_all();
}

// ---------------------------------------------------------------- persistence

pub fn config_dir() -> std::path::PathBuf {
    let base = std::env::var_os("APPDATA")
        .or_else(|| std::env::var_os("XDG_CONFIG_HOME"))
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".config")))
        .unwrap_or_default();
    base.join("Lumo")
}

fn path() -> std::path::PathBuf {
    config_dir().join("schedule.txt")
}

/// One monitor per line: `name<TAB>1|0<TAB>HHMM=pct,HHMM=pct`.
pub fn load() {
    // The app was called Nitwise and then Brightwise before Lumo: read a schedule saved in those folders until a new one exists.
    let nonempty = |t: &String| !t.trim().is_empty();
    let read = |p: std::path::PathBuf| std::fs::read_to_string(p).ok().filter(nonempty);
    let Some(text) = read(path())
        .or_else(|| read(config_dir().with_file_name("Brightwise").join("schedule.txt")))
        .or_else(|| read(config_dir().with_file_name("Nitwise").join("schedule.txt")))
    else {
        return;
    };
    let mut s = STATE.lock().unwrap();
    for line in text.lines() {
        let mut parts = line.split('\t');
        let (Some(name), Some(en), Some(steps)) = (parts.next(), parts.next(), parts.next()) else { continue };
        let mut sch = Schedule { enabled: en == "1", steps: Vec::new() };
        for item in steps.split(',').filter(|i| !i.is_empty()) {
            if let Some((t, p)) = item.split_once('=') {
                if let (Ok(t), Ok(p)) = (t.parse::<u16>(), p.parse::<u8>()) {
                    sch.steps.push(Step { minutes: (t / 100 * 60 + t % 100).min(1439), pct: p.min(100) });
                }
            }
        }
        sch.sort();
        s.schedules.insert(name.to_string(), sch);
    }
}

fn save() {
    let text: String = {
        let s = STATE.lock().unwrap();
        s.schedules
            .iter()
            .filter(|(_, sch)| sch.enabled || !sch.steps.is_empty())
            .map(|(name, sch)| {
                let steps: Vec<String> = sch.steps.iter().map(|st| format!("{:02}{:02}={}", st.minutes / 60, st.minutes % 60, st.pct)).collect();
                format!("{}\t{}\t{}\n", name, if sch.enabled { 1 } else { 0 }, steps.join(","))
            })
            .collect()
    };
    let _ = std::fs::create_dir_all(config_dir());
    let _ = std::fs::write(path(), text);
}

// ---------------------------------------------------------------- the scheduler thread

/// Current slot of a schedule: (index of the step in force, ordinal of the day that step started on).
fn current_slot(steps: &[Step], day: i64, now_min: u32) -> (usize, i64) {
    match steps.iter().rposition(|s| s.minutes as u32 <= now_min) {
        Some(i) => (i, day),
        None => (steps.len() - 1, day - 1), // before today's first step: yesterday's last step is still in force
    }
}

fn secs_until_next(steps: &[Step], now_secs: u32) -> u32 {
    steps
        .iter()
        .map(|s| {
            let t = s.minutes as i64 * 60;
            let d = t - now_secs as i64;
            (if d <= 0 { d + 86400 } else { d }) as u32
        })
        .min()
        .unwrap_or(300)
}

/// Sets brightness (and SDR level while HDR is on) on the named monitor. Opens its own handles.
fn apply(name: &str, pct: u8) -> bool {
    let set = ddc::enumerate();
    let Some(m) = set.0.iter().find(|m| m.name == name) else { return false };
    let mut ok = false;
    if let Some((_, max)) = m.get(vcp::BRIGHTNESS) {
        ok |= m.set(vcp::BRIGHTNESS, (pct as u32 * max.max(1) + 50) / 100);
    }
    if m.read_sdr().is_some() {
        ok |= m.set(vcp::SDR_WHITE, pct as u32);
    }
    ok
}

/// Starts the scheduler. `on_applied` runs after a step was applied (used to refresh an open window).
pub fn start(on_applied: impl Fn() + Send + 'static) {
    load();
    thread::spawn(move || {
        let mut applied: HashMap<String, (i64, usize, u8)> = HashMap::new();
        let mut failures: HashMap<String, u32> = HashMap::new();
        // When the previous wait should have ended; waking far later than that means the PC slept.
        // Wall-clock time, because a monotonic clock may not advance while the PC sleeps.
        let mut expected: Option<std::time::SystemTime> = None;
        loop {
            if expected.is_some_and(|e| std::time::SystemTime::now().duration_since(e).is_ok_and(|d| d > Duration::from_secs(90))) {
                // Monitors often come back from sleep with their own brightness: give them a moment, then re-apply.
                thread::sleep(Duration::from_secs(5));
                applied.clear();
            }
            let (day, now_secs) = crate::clock::local_now();
            let now_min = now_secs / 60;
            let mut wait = 300u32;
            let mut work: Vec<(String, u8, (i64, usize, u8))> = Vec::new();
            {
                let s = STATE.lock().unwrap();
                applied.retain(|k, _| s.schedules.get(k).is_some_and(|x| x.enabled && !x.steps.is_empty()));
                for (name, sch) in &s.schedules {
                    if !sch.enabled || sch.steps.is_empty() {
                        continue;
                    }
                    let (idx, slot_day) = current_slot(&sch.steps, day, now_min);
                    let pct = sch.steps[idx].pct;
                    let key = (slot_day, idx, pct);
                    if applied.get(name) != Some(&key) {
                        work.push((name.clone(), pct, key));
                    }
                    wait = wait.min(secs_until_next(&sch.steps, now_secs));
                }
            }
            let mut any = false;
            for (name, pct, key) in work {
                if apply(&name, pct) {
                    applied.insert(name.clone(), key);
                    failures.remove(&name);
                    set_status(&name, format!("Applied {pct}% at {:02}:{:02}", now_secs / 3600, now_secs / 60 % 60));
                    any = true;
                } else {
                    // Monitor not ready (asleep, unplugged, DDC busy): try again soon, then back off.
                    set_status(&name, "Couldn't reach the monitor - will retry".into());
                    let n = failures.entry(name).or_default();
                    *n += 1;
                    wait = wait.min(if *n < 5 { 30 } else { 300 });
                }
            }
            if any {
                on_applied();
            }
            let guard = STATE.lock().unwrap();
            let secs = wait.max(1) as u64 + 1;
            expected = Some(std::time::SystemTime::now() + Duration::from_secs(secs));
            let _ = WAKE.wait_timeout(guard, Duration::from_secs(secs)).unwrap();
        }
    });
}


#[cfg(test)]
mod tests {
    use super::*;

    fn steps() -> Vec<Step> {
        Schedule::template() // 08:00 60, 13:00 50, 18:00 45, 22:00 40
    }

    #[test]
    fn before_the_first_step_yesterdays_last_step_is_in_force() {
        assert_eq!(current_slot(&steps(), 100, 7 * 60), (3, 99));
    }

    #[test]
    fn midday_uses_the_latest_step_already_started() {
        assert_eq!(current_slot(&steps(), 100, 14 * 60), (1, 100));
        assert_eq!(current_slot(&steps(), 100, 23 * 60), (3, 100));
    }

    #[test]
    fn a_step_is_in_force_from_its_exact_minute() {
        assert_eq!(current_slot(&steps(), 100, 8 * 60), (0, 100));
        assert_eq!(current_slot(&steps(), 100, 8 * 60 - 1), (3, 99));
    }

    #[test]
    fn next_boundary_counts_seconds_and_wraps_past_midnight() {
        assert_eq!(secs_until_next(&steps(), 14 * 3600), 4 * 3600); // 18:00
        assert_eq!(secs_until_next(&steps(), 23 * 3600), 9 * 3600); // 08:00 next day
        assert_eq!(secs_until_next(&steps(), 8 * 3600), 5 * 3600); // exactly on a step: the next one
    }

    #[test]
    fn edits_keep_steps_sorted() {
        let mut s = Schedule { enabled: true, steps: vec![Step { minutes: 600, pct: 1 }, Step { minutes: 60, pct: 2 }] };
        s.sort();
        assert_eq!(s.steps[0].minutes, 60);
    }
}
