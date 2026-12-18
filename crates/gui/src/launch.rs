//! Windows start-up supervision.
//!
//! Some GPU drivers crash or hang inside window creation (Direct3D 12 on Haswell graphics is the
//! known case). That kills the process without a Rust error, so the user sees nothing at all. The
//! process the user starts therefore launches the real window as a child, waits until it has
//! painted, and tries the next renderer when the child dies or stays silent. The renderer that
//! worked is remembered.
//!
//! `RC_GUI_RENDERER=dx12|gl|any|gl-soft` forces one renderer.

#![cfg_attr(not(target_os = "windows"), allow(dead_code))]

/// `gl-soft` is OpenGL without asking for hardware acceleration: the last resort on machines
/// (VMs, broken drivers) where only an unaccelerated pixel format exists.
pub const RENDERERS: [&str; 4] = ["dx12", "gl", "any", "gl-soft"];
/// Frames that must have been produced before the window counts as working.
const READY_FRAMES: u32 = 3;

/// Renderers to try, the remembered or forced one first.
pub fn order(remembered: Option<&str>, forced: Option<&str>) -> Vec<&'static str> {
    let find = |name: Option<&str>| {
        let name = name?.trim();
        RENDERERS.into_iter().find(|r| *r == name)
    };
    if let Some(only) = find(forced) {
        return vec![only];
    }
    let first = find(remembered);
    first
        .into_iter()
        .chain(RENDERERS.into_iter().filter(|r| Some(*r) != first))
        .collect()
}

/// Whether a saved window position is still reachable. `monitors` are physical
/// `(left, top, right, bottom)` rectangles; the position is in logical points.
pub fn position_visible(pos: [i32; 2], scale: f64, monitors: &[(i32, i32, i32, i32)]) -> bool {
    // A point inside the title bar, where the user can grab the window.
    let x = (f64::from(pos[0]) * scale) as i32 + 80;
    let y = (f64::from(pos[1]) * scale) as i32 + 12;
    monitors.is_empty()
        || monitors.iter().any(|&(l, t, r, b)| (l..r).contains(&x) && (t..b).contains(&y))
}

/// Called once per GUI frame; tells the supervisor that the window works.
pub fn mark_frame(ctx: &egui::Context) {
    use std::sync::atomic::{AtomicU32, Ordering};
    static FRAMES: AtomicU32 = AtomicU32::new(0);
    let Some(path) = READY_FILE.get() else { return };
    let n = FRAMES.load(Ordering::Relaxed);
    if n > READY_FRAMES {
        return;
    }
    FRAMES.store(n + 1, Ordering::Relaxed);
    if n == READY_FRAMES {
        let _ = std::fs::write(path, b"ok");
    } else {
        ctx.request_repaint();
    }
}

static READY_FILE: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

#[cfg(target_os = "windows")]
pub mod windows {
    use super::{order, READY_FILE};
    use std::path::Path;
    use std::time::{Duration, Instant};

    const CHILD: &str = "RC_GUI_CHILD";
    const READY: &str = "RC_GUI_READY";
    /// Slow disks and first-run virus scans are included.
    const START_TIMEOUT: Duration = Duration::from_secs(25);

    /// In the child: the renderer to use. `None` in the process the user started.
    pub fn child_renderer() -> Option<String> {
        let renderer = std::env::var(CHILD).ok()?;
        if let Some(path) = std::env::var_os(READY) {
            let _ = READY_FILE.set(path.into());
        }
        // rc-viewer and rc-daemon must not inherit these. Still single-threaded here.
        std::env::remove_var(CHILD);
        std::env::remove_var(READY);
        Some(renderer)
    }

    /// Run the window in a child process. `Err` carries the reason for every attempt.
    pub fn supervise(state_dir: &Path) -> Result<(), String> {
        let _ = std::fs::create_dir_all(state_dir);
        let log = state_dir.join("gui-startup.log");
        let memory = state_dir.join("gui-renderer");
        let ready = state_dir.join(format!("gui-ready-{}", std::process::id()));
        let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
        let remembered = std::fs::read_to_string(&memory).ok();
        let forced = std::env::var("RC_GUI_RENDERER").ok();
        let mut report = format!("璇璇 {}\n", env!("CARGO_PKG_VERSION"));
        for renderer in order(remembered.as_deref(), forced.as_deref()) {
            let _ = std::fs::remove_file(&ready);
            // What the child writes when the renderer fails, added to the report below.
            let error_log = state_dir.join(format!("gui-error-{renderer}.log"));
            let _ = std::fs::remove_file(&error_log);
            let started = Instant::now();
            let outcome = match std::process::Command::new(&exe)
                .env(CHILD, renderer)
                .env(READY, &ready)
                .spawn()
            {
                Err(e) => format!("spawn: {e}"),
                Ok(mut child) => loop {
                    if ready.exists() {
                        let _ = std::fs::remove_file(&ready);
                        let _ = std::fs::write(&memory, renderer);
                        report += &format!("{renderer}: ok ({:?})\n", started.elapsed());
                        let _ = std::fs::write(&log, &report);
                        return Ok(());
                    }
                    match child.try_wait() {
                        // Closed by the user before it was counted as ready.
                        Ok(Some(status)) if status.success() => return Ok(()),
                        Ok(Some(status)) => break format!("exited with {status}"),
                        Err(e) => break format!("wait: {e}"),
                        Ok(None) if started.elapsed() > START_TIMEOUT => {
                            let _ = child.kill();
                            let _ = child.wait();
                            break "no window within 25 s".into();
                        }
                        Ok(None) => std::thread::sleep(Duration::from_millis(40)),
                    }
                },
            };
            report += &format!("{renderer}: {outcome}\n");
            if let Ok(detail) = std::fs::read_to_string(&error_log) {
                report += &format!("  {}\n", detail.trim().chars().take(600).collect::<String>());
            }
            let _ = std::fs::write(&log, &report);
        }
        let _ = std::fs::remove_file(&ready);
        // Do not start with a renderer that has just failed next time either.
        let _ = std::fs::remove_file(&memory);
        Err(report)
    }

    #[repr(C)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[link(name = "user32")]
    extern "system" {
        fn EnumDisplayMonitors(
            dc: isize,
            clip: *const Rect,
            callback: unsafe extern "system" fn(isize, isize, *mut Rect, isize) -> i32,
            data: isize,
        ) -> i32;
        fn GetDpiForSystem() -> u32;
    }

    unsafe extern "system" fn collect(_: isize, _: isize, rect: *mut Rect, data: isize) -> i32 {
        let list = &mut *(data as *mut Vec<(i32, i32, i32, i32)>);
        let r = &*rect;
        list.push((r.left, r.top, r.right, r.bottom));
        1
    }

    pub fn position_visible(pos: [i32; 2]) -> bool {
        let mut monitors = Vec::new();
        let scale = unsafe {
            EnumDisplayMonitors(0, std::ptr::null(), collect, &mut monitors as *mut _ as isize);
            f64::from(GetDpiForSystem().max(96)) / 96.0
        };
        super::position_visible(pos, scale, &monitors)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_remembered_renderer_goes_first_and_the_rest_stay_available() {
        assert_eq!(order(None, None), ["dx12", "gl", "any", "gl-soft"]);
        assert_eq!(order(Some("gl\n"), None), ["gl", "dx12", "any", "gl-soft"]);
        assert_eq!(order(Some("bogus"), None), ["dx12", "gl", "any", "gl-soft"]);
        assert_eq!(order(Some("gl"), Some("any")), ["any"]);
        assert_eq!(order(Some("gl"), Some("bogus")), ["gl", "dx12", "any", "gl-soft"]);
        assert_eq!(order(None, Some("gl-soft")), ["gl-soft"]);
    }

    #[test]
    fn a_window_saved_on_a_removed_monitor_is_not_restored_there() {
        let one = [(0, 0, 1920, 1080)];
        assert!(position_visible([100, 100], 1.0, &one));
        assert!(!position_visible([2500, 100], 1.0, &one));
        assert!(!position_visible([100, 1075], 1.0, &one));
        assert!(!position_visible([1400, 100], 1.5, &one));
        assert!(position_visible([2500, 100], 1.0, &[one[0], (1920, 0, 3840, 1080)]));
        assert!(position_visible([2500, 100], 1.0, &[]));
    }
}
