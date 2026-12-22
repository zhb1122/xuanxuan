//! Input injection — macOS CGEvent FFI, Windows SendInput, and Linux uinput.
//!
//! Converts remote InputEvent messages into local OS input events so the
//! controlled machine reacts as if the mouse/keyboard were physically used.

#[path = "input_windows.rs"]
pub mod input_windows;
#[path = "input_linux.rs"]
pub mod input_linux;

use remotecraft_core::{InputEvent, InputKind};
pub use remotecraft_core::TouchpadGesture;
use std::collections::HashSet;
use std::sync::Arc;

pub const KCG_MOUSE_EVENT_CLICK_STATE: u32 = 1;
pub const KCG_SCROLL_EVENT_UNIT_PIXEL: u32 = 0;
pub const KCG_SCROLL_EVENT_UNIT_LINE: u32 = 1;
pub const KCG_SCROLL_WHEEL_EVENT_IS_CONTINUOUS: u32 = 88;
pub const KCG_SCROLL_WHEEL_EVENT_FIXED_PT_DELTA_AXIS1: u32 = 93;
pub const KCG_SCROLL_WHEEL_EVENT_FIXED_PT_DELTA_AXIS2: u32 = 94;
pub const KCG_SCROLL_WHEEL_EVENT_POINT_DELTA_AXIS1: u32 = 96;
pub const KCG_SCROLL_WHEEL_EVENT_POINT_DELTA_AXIS2: u32 = 97;
pub const KCG_SCROLL_WHEEL_EVENT_SCROLL_PHASE: u32 = 99;
pub const KCG_SCROLL_WHEEL_EVENT_MOMENTUM_PHASE: u32 = 123;

/// Drag hysteresis in logical points so slight trackpad finger jitter during a tap
/// does not turn a click on Dock tiles or small controls into a cancelled drag.
pub const CLICK_DRAG_HYSTERESIS_PT: f64 = 3.0;
/// Standard macOS multi-click time window and radius for double/triple clicks.
pub const MULTI_CLICK_WINDOW_MS: u64 = 480;
pub const MULTI_CLICK_RADIUS_PT: f64 = 5.0;

/// Standard macOS virtual keycodes (HIToolbox/Events.h) for explicit gesture shortcuts.
/// Note: SmartZoom intentionally maps to Cmd+'=' / Cmd+'0' (application zoom toggle)
/// and NEVER Cmd+Option+8 (system accessibility screen zoom).
pub const KEY_ANSI_R: u16 = 0x0F;
pub const KEY_ANSI_EQUAL: u16 = 0x18;
pub const KEY_ANSI_MINUS: u16 = 0x1B;
pub const KEY_ANSI_0: u16 = 0x1D;
pub const KEY_ANSI_L: u16 = 0x25;
pub const FLAG_COMMAND: u64 = 1 << 20;

const PINCH_STEP: f64 = 0.12;
const MAX_PINCH_STEPS: usize = 4;
const ROTATE_STEP_DEG: f64 = 35.0;
const MAX_ROTATE_STEPS: usize = 2;
const STEP_EPSILON: f64 = 1e-9;

#[derive(Debug, Clone, PartialEq)]
pub struct ContinuousScrollFields {
    pub unit: u32,
    pub wheel_count: u32,
    pub wheel1: i32,
    pub wheel2: i32,
    pub is_continuous: i64,
    pub scroll_phase: i64,
    pub momentum_phase: i64,
    pub point_delta_axis1: f64,
    pub point_delta_axis2: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum GestureAction {
    ContinuousScroll(ContinuousScrollFields),
    Shortcut { key_code: u16, extra_flags: u64 },
}

/// Per-session trackpad gesture translator and injector.
///
/// Separates pure gesture-to-action state accumulation (`translate`) from macOS
/// `CGEvent` posting (`inject`). Shortcut emission applies transient modifier
/// flags directly to the synthesized key-down/key-up pair without mutating the
/// tracked physical `keys()` set, guaranteeing Command can never stick on the
/// host OS if a gesture is cancelled or the session disconnects mid-gesture.
#[derive(Debug, Default, Clone)]
pub struct GestureInjector {
    pinch_accum: f64,
    rotate_accum: f64,
    smart_zoomed: bool,
}

impl GestureInjector {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        self.pinch_accum = 0.0;
        self.rotate_accum = 0.0;
        self.smart_zoomed = false;
    }

    pub fn translate(&mut self, gesture: &TouchpadGesture) -> Vec<GestureAction> {
        if gesture.validate().is_err() {
            return Vec::new();
        }
        match *gesture {
            TouchpadGesture::PreciseScroll { dx, dy, phase, momentum_phase } => {
                let Some(fields) = prepare_continuous_scroll(dx, dy, phase, momentum_phase) else {
                    return Vec::new();
                };
                vec![GestureAction::ContinuousScroll(fields)]
            }
            TouchpadGesture::Pinch { magnification, phase } => {
                match phase {
                    // Began starts a fresh pinch accumulation sequence.
                    1 => {
                        self.pinch_accum = magnification;
                        drain_steps(&mut self.pinch_accum, PINCH_STEP, MAX_PINCH_STEPS, KEY_ANSI_EQUAL, KEY_ANSI_MINUS)
                    }
                    // Active gesture updates accumulate across deltas.
                    2 | 16 => {
                        self.pinch_accum += magnification;
                        drain_steps(&mut self.pinch_accum, PINCH_STEP, MAX_PINCH_STEPS, KEY_ANSI_EQUAL, KEY_ANSI_MINUS)
                    }
                    // One-shot (unphased) gesture evaluates thresholds once then resets.
                    0 => {
                        self.pinch_accum = magnification;
                        let actions = drain_steps(&mut self.pinch_accum, PINCH_STEP, MAX_PINCH_STEPS, KEY_ANSI_EQUAL, KEY_ANSI_MINUS);
                        self.pinch_accum = 0.0;
                        actions
                    }
                    // Ended (4), Cancelled (8), MayBegin (32 | 128) reset residue cleanly.
                    _ => {
                        self.pinch_accum = 0.0;
                        Vec::new()
                    }
                }
            }
            TouchpadGesture::Rotate { rotation_deg, phase } => {
                match phase {
                    1 => {
                        self.rotate_accum = rotation_deg;
                        drain_steps(&mut self.rotate_accum, ROTATE_STEP_DEG, MAX_ROTATE_STEPS, KEY_ANSI_R, KEY_ANSI_L)
                    }
                    2 | 16 => {
                        self.rotate_accum += rotation_deg;
                        drain_steps(&mut self.rotate_accum, ROTATE_STEP_DEG, MAX_ROTATE_STEPS, KEY_ANSI_R, KEY_ANSI_L)
                    }
                    0 => {
                        self.rotate_accum = rotation_deg;
                        let actions = drain_steps(&mut self.rotate_accum, ROTATE_STEP_DEG, MAX_ROTATE_STEPS, KEY_ANSI_R, KEY_ANSI_L);
                        self.rotate_accum = 0.0;
                        actions
                    }
                    _ => {
                        self.rotate_accum = 0.0;
                        Vec::new()
                    }
                }
            }
            TouchpadGesture::SmartZoom => {
                let key_code = if !self.smart_zoomed {
                    self.smart_zoomed = true;
                    KEY_ANSI_EQUAL
                } else {
                    self.smart_zoomed = false;
                    KEY_ANSI_0
                };
                vec![GestureAction::Shortcut { key_code, extra_flags: FLAG_COMMAND }]
            }
        }
    }

    pub fn inject(&mut self, gesture: &TouchpadGesture) {
        let actions = self.translate(gesture);
        if actions.is_empty() {
            return;
        }
        #[cfg(target_os = "macos")]
        {
            if !check_accessibility_trusted() {
                return;
            }
            unsafe {
                for action in actions {
                    match action {
                        GestureAction::ContinuousScroll(fields) => {
                            let flags = modifier_flags(&keys().lock());
                            let event = build_continuous_scroll_event(&fields, flags);
                            if !event.is_null() {
                                ffi::CGEventPost(ffi::KCG_HID_EVENT_TAP, event);
                                ffi::CFRelease(event);
                            }
                        }
                        GestureAction::Shortcut { key_code, extra_flags } => {
                            post_shortcut(key_code, extra_flags);
                        }
                    }
                }
            }
        }
    }
}

pub fn prepare_continuous_scroll(
    dx: f64,
    dy: f64,
    phase: u16,
    momentum_phase: u16,
) -> Option<ContinuousScrollFields> {
    if !dx.is_finite()
        || !dy.is_finite()
        || dx.abs() > 10_000.0
        || dy.abs() > 10_000.0
        || !TouchpadGesture::is_valid_gesture_phase(phase)
        || !TouchpadGesture::is_valid_momentum_phase(momentum_phase)
    {
        return None;
    }
    Some(ContinuousScrollFields {
        unit: KCG_SCROLL_EVENT_UNIT_PIXEL,
        wheel_count: 2,
        wheel1: dy.round() as i32,
        wheel2: dx.round() as i32,
        is_continuous: 1,
        scroll_phase: i64::from(phase),
        momentum_phase: i64::from(momentum_phase),
        point_delta_axis1: dy,
        point_delta_axis2: dx,
    })
}

fn drain_steps(
    accum: &mut f64,
    threshold: f64,
    max_steps: usize,
    positive_key: u16,
    negative_key: u16,
) -> Vec<GestureAction> {
    let mut actions = Vec::new();
    while *accum >= threshold - STEP_EPSILON && actions.len() < max_steps {
        *accum -= threshold;
        if accum.abs() < STEP_EPSILON {
            *accum = 0.0;
        }
        actions.push(GestureAction::Shortcut {
            key_code: positive_key,
            extra_flags: FLAG_COMMAND,
        });
    }
    while *accum <= -(threshold - STEP_EPSILON) && actions.len() < max_steps {
        *accum += threshold;
        if accum.abs() < STEP_EPSILON {
            *accum = 0.0;
        }
        actions.push(GestureAction::Shortcut {
            key_code: negative_key,
            extra_flags: FLAG_COMMAND,
        });
    }
    if actions.len() == max_steps {
        let bound = threshold * 0.5;
        *accum = accum.clamp(-bound, bound);
    }
    actions
}

#[cfg(target_os = "macos")]
mod ffi {
    use std::os::raw::c_void;

    #[repr(C)]
    #[derive(Copy, Clone)]
    pub struct CGPoint { pub x: f64, pub y: f64 }

    #[repr(C)]
    #[derive(Copy, Clone)]
    pub struct CGSize { pub width: f64, pub height: f64 }
    #[repr(C)]
    #[derive(Copy, Clone)]
    pub struct CGRect { pub origin: CGPoint, pub size: CGSize }
    pub type CGEventSourceRef = *mut c_void;
    pub type CGEventRef = *mut c_void;
    pub type CGEventType = u32;
    pub type CGMouseButton = u32;


    #[allow(dead_code)]
    pub const KCG_EVENT_MOUSE_MOVED: CGEventType = 5;
    #[allow(dead_code)]
    pub const KCG_EVENT_LEFT_MOUSE_DRAGGED: CGEventType = 6;
    #[allow(dead_code)]
    pub const KCG_EVENT_RIGHT_MOUSE_DRAGGED: CGEventType = 7;
    #[allow(dead_code)]
    pub const KCG_EVENT_OTHER_MOUSE_DRAGGED: CGEventType = 27;
    #[allow(dead_code)]
    pub const KCG_EVENT_KEY_DOWN: CGEventType = 10;
    #[allow(dead_code)]
    pub const KCG_EVENT_KEY_UP: CGEventType = 11;

    pub const KCG_HID_EVENT_TAP: u32 = 0;

    extern "C" {
        pub fn CGMainDisplayID() -> u32;
        pub fn AXIsProcessTrusted() -> bool;
        pub fn CGDisplayBounds(display: u32) -> CGRect;
        pub fn CGEventSetFlags(event: CGEventRef, flags: u64);
        #[cfg(test)]
        pub fn CGEventGetFlags(event: CGEventRef) -> u64;
        pub fn CGEventSourceCreate(which: u32) -> CGEventSourceRef;
        pub fn CGEventCreateMouseEvent(
            source: CGEventSourceRef,
            etype: CGEventType,
            pos: CGPoint,
            button: CGMouseButton,
        ) -> CGEventRef;
        pub fn CGEventCreateKeyboardEvent(
            source: CGEventSourceRef,
            key_code: u16,
            key_down: bool,
        ) -> CGEventRef;
        #[allow(dead_code)]
        pub fn CGEventKeyboardSetUnicodeString(
            event: CGEventRef,
            string_length: usize,
            unicode_string: *const u16,
        );
        pub fn CGEventPost(tap: u32, event: CGEventRef);
        pub fn CFRelease(cf: *const c_void);
        // Get current cursor position for delta-based scroll
        pub fn CGEventCreate(source: CGEventSourceRef) -> CGEventRef;
        pub fn CGEventGetLocation(event: CGEventRef) -> CGPoint;
        pub fn CGEventCreateScrollWheelEvent2(
            source: CGEventSourceRef,
            units: u32,
            wheel_count: u32,
            delta_axis1: i32,
            delta_axis2: i32,
            delta_axis3: i32,
        ) -> CGEventRef;
        pub fn CGEventSetIntegerValueField(event: CGEventRef, field: u32, value: i64);
        pub fn CGEventSetDoubleValueField(event: CGEventRef, field: u32, value: f64);
        #[cfg(test)]
        pub fn CGEventGetIntegerValueField(event: CGEventRef, field: u32) -> i64;
        #[cfg(test)]
        pub fn CGEventGetDoubleValueField(event: CGEventRef, field: u32) -> f64;
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlannedMouseEvent {
    pub etype: u32,
    pub button: u32,
    pub x: f64,
    pub y: f64,
    pub click_state: i64,
}

#[derive(Debug, Clone, Copy)]
struct ActiveMousePress {
    button: u8,
    down_x: f64,
    down_y: f64,
    click_state: i64,
    dragging: bool,
}

#[derive(Debug, Clone, Copy)]
struct LastMouseClick {
    button: u8,
    x: f64,
    y: f64,
    ms: u64,
    count: i64,
}

/// Stateful mouse click/drag planner that:
/// 1. Posts a preparatory `kCGEventMouseMoved` before `MouseDown` when cursor jumped, so macOS
///    `Dock.app` and AppKit `NSTrackingArea` arm hover state on the target icon/button.
/// 2. Tracks `kCGMouseEventClickState` (`1..=3`) for reliable double/triple clicks across all viewers.
/// 3. Suppresses sub-`3.0pt` micro-jitter `MouseDragged` events during a click so taps never misfire
///    as cancelled Dock tile drags (`_emptyDeleteList()`).
#[derive(Debug, Clone)]
pub struct MouseClickTracker {
    pressed: [bool; 3],
    last_cursor: Option<(f64, f64)>,
    active_press: Option<ActiveMousePress>,
    last_click: Option<LastMouseClick>,
    epoch: std::time::Instant,
}

impl Default for MouseClickTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl MouseClickTracker {
    pub fn new() -> Self {
        Self {
            pressed: [false; 3],
            last_cursor: None,
            active_press: None,
            last_click: None,
            epoch: std::time::Instant::now(),
        }
    }

    pub fn elapsed_ms(&self) -> u64 {
        self.epoch.elapsed().as_millis() as u64
    }

    pub fn held_buttons(&self) -> [bool; 3] {
        self.pressed
    }

    pub fn plan(
        &mut self,
        kind: InputKind,
        button: u8,
        x: f64,
        y: f64,
        now_ms: u64,
    ) -> Vec<PlannedMouseEvent> {
        match kind {
            InputKind::MouseMove => {
                if let Some(ref mut press) = self.active_press {
                    if !press.dragging {
                        if (x - press.down_x).hypot(y - press.down_y) < CLICK_DRAG_HYSTERESIS_PT {
                            return Vec::new();
                        }
                        press.dragging = true;
                    }
                    let (etype, btn) = mouse_event(InputKind::MouseMove, press.button, self.pressed);
                    self.last_cursor = Some((x, y));
                    vec![PlannedMouseEvent {
                        etype,
                        button: btn,
                        x,
                        y,
                        click_state: press.click_state,
                    }]
                } else if self.pressed.iter().any(|&b| b) {
                    let (etype, btn) = mouse_event(InputKind::MouseMove, button, self.pressed);
                    self.last_cursor = Some((x, y));
                    vec![PlannedMouseEvent {
                        etype,
                        button: btn,
                        x,
                        y,
                        click_state: 1,
                    }]
                } else {
                    self.last_cursor = Some((x, y));
                    vec![PlannedMouseEvent {
                        etype: 5,
                        button: 0,
                        x,
                        y,
                        click_state: 0,
                    }]
                }
            }
            InputKind::MouseDown => {
                let mut out = Vec::with_capacity(2);
                if !self.pressed.iter().any(|&b| b)
                    && self
                        .last_cursor
                        .map_or(true, |(lx, ly)| (x - lx).hypot(y - ly) > 0.5)
                {
                    out.push(PlannedMouseEvent {
                        etype: 5,
                        button: 0,
                        x,
                        y,
                        click_state: 0,
                    });
                }
                if (button as usize) < 3 {
                    self.pressed[button as usize] = true;
                }
                let click_state = match self.last_click {
                    Some(prev)
                        if prev.button == button
                            && now_ms.saturating_sub(prev.ms) <= MULTI_CLICK_WINDOW_MS
                            && (x - prev.x).hypot(y - prev.y) <= MULTI_CLICK_RADIUS_PT =>
                    {
                        (prev.count % 3) + 1
                    }
                    _ => 1,
                };
                self.last_click = Some(LastMouseClick {
                    button,
                    x,
                    y,
                    ms: now_ms,
                    count: click_state,
                });
                self.active_press = Some(ActiveMousePress {
                    button,
                    down_x: x,
                    down_y: y,
                    click_state,
                    dragging: false,
                });
                self.last_cursor = Some((x, y));
                let (etype, btn) = mouse_event(InputKind::MouseDown, button, self.pressed);
                out.push(PlannedMouseEvent {
                    etype,
                    button: btn,
                    x,
                    y,
                    click_state,
                });
                out
            }
            InputKind::MouseUp => {
                if (button as usize) < 3 {
                    self.pressed[button as usize] = false;
                }
                let (etype, btn) = mouse_event(InputKind::MouseUp, button, self.pressed);
                if self.active_press.as_ref().is_some_and(|p| p.button == button) {
                    let press = self.active_press.take().unwrap();
                    if !press.dragging
                        && (x - press.down_x).hypot(y - press.down_y) < CLICK_DRAG_HYSTERESIS_PT
                    {
                        self.last_cursor = Some((press.down_x, press.down_y));
                        return vec![PlannedMouseEvent {
                            etype,
                            button: btn,
                            x: press.down_x,
                            y: press.down_y,
                            click_state: press.click_state,
                        }];
                    }
                    if press.dragging {
                        self.last_click = None;
                    }
                    self.last_cursor = Some((x, y));
                    return vec![PlannedMouseEvent {
                        etype,
                        button: btn,
                        x,
                        y,
                        click_state: press.click_state,
                    }];
                }
                self.last_cursor = Some((x, y));
                vec![PlannedMouseEvent {
                    etype,
                    button: btn,
                    x,
                    y,
                    click_state: 1,
                }]
            }
            _ => Vec::new(),
        }
    }
}

#[cfg(target_os = "macos")]
static SOURCE: std::sync::OnceLock<EventSourceHandle> = std::sync::OnceLock::new();

/// Track mouse button, multi-click count, and drag hysteresis state.
#[cfg(target_os = "macos")]
static MOUSE_TRACKER: std::sync::OnceLock<parking_lot::Mutex<MouseClickTracker>> =
    std::sync::OnceLock::new();

/// Wrapper around a raw CGEventSourceRef to make it usable from static storage.
/// The CGEventSource is process-wide and thread-safe per Apple's documentation.
#[cfg(target_os = "macos")]
struct EventSourceHandle(ffi::CGEventSourceRef);

#[cfg(target_os = "macos")]
unsafe impl Send for EventSourceHandle {}
#[cfg(target_os = "macos")]
unsafe impl Sync for EventSourceHandle {}

#[cfg(target_os = "macos")]
fn source() -> ffi::CGEventSourceRef {
    SOURCE.get_or_init(|| EventSourceHandle(unsafe {
        // kCGEventSourceStateHIDSystemState = 1
        ffi::CGEventSourceCreate(1)
    })).0
}

#[cfg(target_os = "macos")]
fn mouse_tracker() -> &'static parking_lot::Mutex<MouseClickTracker> {
    MOUSE_TRACKER.get_or_init(|| parking_lot::Mutex::new(MouseClickTracker::new()))
}

#[cfg(target_os = "macos")]
fn check_accessibility_trusted() -> bool {
    static LAST_WARN_SEC: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    if !unsafe { ffi::AXIsProcessTrusted() } {
        let now_sec = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let prev = LAST_WARN_SEC.load(std::sync::atomic::Ordering::Relaxed);
        if now_sec.saturating_sub(prev) >= 10 {
            LAST_WARN_SEC.store(now_sec, std::sync::atomic::Ordering::Relaxed);
            tracing::warn!("AXIsProcessTrusted() reported false in rc-host; attempting CGEventPost anyway (ensure 璇璇 is enabled in System Settings > Accessibility)");
        }
    }
    true
}

#[cfg(target_os = "macos")]
unsafe fn build_continuous_scroll_event(fields: &ContinuousScrollFields, flags: u64) -> ffi::CGEventRef {
    let event = ffi::CGEventCreateScrollWheelEvent2(
        source(),
        fields.unit,
        fields.wheel_count,
        fields.wheel1,
        fields.wheel2,
        0,
    );
    if !event.is_null() {
        ffi::CGEventSetIntegerValueField(event, KCG_SCROLL_WHEEL_EVENT_IS_CONTINUOUS, fields.is_continuous);
        ffi::CGEventSetIntegerValueField(event, KCG_SCROLL_WHEEL_EVENT_SCROLL_PHASE, fields.scroll_phase);
        ffi::CGEventSetIntegerValueField(event, KCG_SCROLL_WHEEL_EVENT_MOMENTUM_PHASE, fields.momentum_phase);
        ffi::CGEventSetDoubleValueField(event, KCG_SCROLL_WHEEL_EVENT_POINT_DELTA_AXIS1, fields.point_delta_axis1);
        ffi::CGEventSetDoubleValueField(event, KCG_SCROLL_WHEEL_EVENT_POINT_DELTA_AXIS2, fields.point_delta_axis2);
        ffi::CGEventSetDoubleValueField(event, KCG_SCROLL_WHEEL_EVENT_FIXED_PT_DELTA_AXIS1, fields.point_delta_axis1);
        ffi::CGEventSetDoubleValueField(event, KCG_SCROLL_WHEEL_EVENT_FIXED_PT_DELTA_AXIS2, fields.point_delta_axis2);
        ffi::CGEventSetIntegerValueField(event, 42, 0x4444_524D);
        ffi::CGEventSetFlags(event, flags);
    }
    event
}

/// Post a transient keyboard shortcut (key-down + key-up) with `extra_flags` ORed
/// onto active physical modifiers WITHOUT mutating `keys()`, so Command can never
/// remain stuck if a gesture cancels or a session drops.
#[cfg(target_os = "macos")]
unsafe fn post_shortcut(key_code: u16, extra_flags: u64) {
    let flags = modifier_flags(&keys().lock()) | extra_flags | hardware_key_flags(key_code);
    for key_down in [true, false] {
        let event = ffi::CGEventCreateKeyboardEvent(source(), key_code, key_down);
        if !event.is_null() {
            ffi::CGEventSetIntegerValueField(event, 42, 0x4444_524D);
            ffi::CGEventSetFlags(event, flags);
            ffi::CGEventPost(ffi::KCG_HID_EVENT_TAP, event);
            ffi::CFRelease(event);
        }
    }
}

pub fn inject(ev: &InputEvent) {
    #[cfg(target_os = "macos")]
    if !check_accessibility_trusted() {
        return;
    }
    #[cfg(target_os = "macos")]
    unsafe {
        match ev.kind {
            InputKind::MouseMove | InputKind::MouseDown | InputKind::MouseUp => {
                let planned = {
                    let mut tracker = mouse_tracker().lock();
                    let now_ms = tracker.elapsed_ms();
                    tracker.plan(ev.kind, ev.button, ev.x, ev.y, now_ms)
                };
                if planned.is_empty() {
                    return;
                }
                let flags = modifier_flags(&keys().lock());
                for step in planned {
                    let pos = ffi::CGPoint {
                        x: step.x,
                        y: step.y,
                    };
                    let event = ffi::CGEventCreateMouseEvent(source(), step.etype, pos, step.button);
                    if !event.is_null() {
                        if step.click_state > 0 {
                            ffi::CGEventSetIntegerValueField(
                                event,
                                KCG_MOUSE_EVENT_CLICK_STATE,
                                step.click_state,
                            );
                        }
                        ffi::CGEventSetIntegerValueField(event, 42, 0x4444_524D);
                        ffi::CGEventSetFlags(event, flags);
                        ffi::CGEventPost(ffi::KCG_HID_EVENT_TAP, event);
                        ffi::CFRelease(event);
                    }
                }
            }
            InputKind::Scroll => {
                // Use kCGScrollEventUnitLine (1) for discrete mouse-wheel scroll
                let delta = ev.scroll_delta_y as i32;
                let event = ffi::CGEventCreateScrollWheelEvent2(
                    source(),
                    KCG_SCROLL_EVENT_UNIT_LINE,
                    2, // wheel count (2 for horizontal+vertical)
                    delta,
                    ev.x as i32, // horizontal delta stored in ev.x by scroll()
                    0,
                );
                if !event.is_null() {
                    ffi::CGEventSetIntegerValueField(event, 42, 0x4444_524D);
                    ffi::CGEventSetFlags(event, modifier_flags(&keys().lock()));
                    ffi::CGEventPost(ffi::KCG_HID_EVENT_TAP, event);
                    ffi::CFRelease(event);
                }
            }
            InputKind::KeyDown | InputKind::KeyUp => {
                let key_down = ev.kind == InputKind::KeyDown;
                if key_down { keys().lock().insert(ev.key_code); } else { keys().lock().remove(&ev.key_code); }
                let event = ffi::CGEventCreateKeyboardEvent(source(), ev.key_code, key_down);
                if !event.is_null() {
                    let flags = modifier_flags(&keys().lock()) | hardware_key_flags(ev.key_code);
                    ffi::CGEventSetIntegerValueField(event, 42, 0x4444_524D);
                    ffi::CGEventSetFlags(event, flags);
                    ffi::CGEventPost(ffi::KCG_HID_EVENT_TAP, event);
                    ffi::CFRelease(event);
                }
            }
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = ev;
    }
}

#[cfg(target_os = "macos")]
fn keys() -> &'static parking_lot::Mutex<std::collections::HashSet<u16>> {
    static KEYS: std::sync::OnceLock<parking_lot::Mutex<std::collections::HashSet<u16>>> = std::sync::OnceLock::new();
    KEYS.get_or_init(Default::default)
}

/// Flags a real Mac keyboard puts on a key by itself: Fn on function and navigation keys,
/// and NumericPad on the arrows too. macOS matches its own shortcuts with them: Show
/// Desktop is Fn+F11 and Mission Control is Control+Fn+Up, so without them the
/// shortcuts do nothing.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn hardware_key_flags(key_code: u16) -> u64 {
    const FN: u64 = 1 << 23;
    const NUMERIC_PAD: u64 = 1 << 21;
    match key_code {
        // Left, right, down, up.
        0x7B..=0x7E => FN | NUMERIC_PAD,
        // Help, home, page up, forward delete, end, page down.
        0x72..=0x75 | 0x77 | 0x79 => FN,
        // F1-F20.
        0x7A | 0x78 | 0x63 | 0x76 | 0x60 | 0x61 | 0x62 | 0x64 | 0x65 | 0x6D | 0x67 | 0x6F
        | 0x69 | 0x6B | 0x71 | 0x6A | 0x40 | 0x4F | 0x50 | 0x5A => FN,
        _ => 0,
    }
}

fn modifier_flags(pressed: &std::collections::HashSet<u16>) -> u64 {
    [(0x38, 0x3c, 1u64 << 17), (0x3b, 0x3e, 1 << 18),
     (0x3a, 0x3d, 1 << 19), (0x37, 0x36, 1 << 20)].into_iter()
        .filter(|(left, right, _)| pressed.contains(left) || pressed.contains(right))
        .map(|(_, _, flag)| flag).fold(0, |a, b| a | b)
}

fn mouse_event(kind: InputKind, button: u8, pressed: [bool; 3]) -> (u32, u32) {
    match kind {
        InputKind::MouseDown => match button { 1 => (3, 1), 2 => (25, 2), _ => (1, 0) },
        InputKind::MouseUp => match button { 1 => (4, 1), 2 => (26, 2), _ => (2, 0) },
        _ if pressed[0] => (6, 0),
        _ if pressed[1] => (7, 1),
        _ if pressed[2] => (27, 2),
        _ => (5, 0),
    }
}

#[allow(dead_code)]
pub fn inject_scaled(ev: &InputEvent, width: u32, height: u32) {
    #[cfg(target_os="macos")]
    let display_id=unsafe {ffi::CGMainDisplayID()};
    #[cfg(not(target_os="macos"))]
    let display_id=0;
    inject_on_display(ev,width,height,display_id);
}

fn mapped_point(x:f64,y:f64,width:u32,height:u32,origin:(f64,f64),size:(f64,f64))->Option<(f64,f64)> {
    if !x.is_finite() || !y.is_finite() || width==0 || height==0 || size.0<=0.0 || size.1<=0.0 { return None; }
    Some((origin.0+(x/width as f64).clamp(0.0,1.0)*(size.0-1.0),
          origin.1+(y/height as f64).clamp(0.0,1.0)*(size.1-1.0)))
}

pub fn inject_on_display(ev:&InputEvent,width:u32,height:u32,display_id:u32) {
    if !ev.x.is_finite() || !ev.y.is_finite() || !ev.scroll_delta_y.is_finite() { return; }
    let mut ev=ev.clone();
    #[cfg(target_os="macos")]
    if matches!(ev.kind,InputKind::MouseMove|InputKind::MouseDown|InputKind::MouseUp) {
        let bounds=unsafe {ffi::CGDisplayBounds(display_id)};
        let Some((x,y))=mapped_point(ev.x,ev.y,width,height,(bounds.origin.x,bounds.origin.y),(bounds.size.width,bounds.size.height)) else { return; };
        ev.x=x;ev.y=y;
    }
    inject(&ev);
}

/// Per-participant tracked input state so losing control or disconnecting only
/// releases the keys and mouse buttons held by that specific participant.
#[derive(Debug, Default, Clone)]
pub struct ParticipantInputs {
    pub held_keys: HashSet<u16>,
    pub held_buttons: [bool; 3],
    pub closed: bool,
}

impl ParticipantInputs {
    pub fn record(&mut self, ev: &InputEvent) -> bool {
        if self.closed {
            return false;
        }
        match ev.kind {
            InputKind::KeyDown => {
                self.held_keys.insert(ev.key_code);
            }
            InputKind::KeyUp => {
                self.held_keys.remove(&ev.key_code);
            }
            InputKind::MouseDown => {
                if (ev.button as usize) < 3 {
                    self.held_buttons[ev.button as usize] = true;
                }
            }
            InputKind::MouseUp => {
                if (ev.button as usize) < 3 {
                    self.held_buttons[ev.button as usize] = false;
                }
            }
            InputKind::MouseMove | InputKind::Scroll | InputKind::Modifiers => {}
        }
        true
    }

    pub fn take_for_release(&mut self) -> (HashSet<u16>, [bool; 3]) {
        let keys = std::mem::take(&mut self.held_keys);
        let buttons = std::mem::replace(&mut self.held_buttons, [false; 3]);
        (keys, buttons)
    }

    pub fn close_and_take_for_release(&mut self) -> (HashSet<u16>, [bool; 3]) {
        self.closed = true;
        self.take_for_release()
    }
}

pub fn release_participant(held_keys: &HashSet<u16>, held_buttons: &[bool; 3]) {
    #[cfg(target_os = "macos")]
    {
        for &key in held_keys {
            inject(&InputEvent::key(key, false));
        }
        if held_buttons.iter().any(|&down| down) {
            let pos = unsafe {
                let event = ffi::CGEventCreate(source());
                if event.is_null() {
                    ffi::CGPoint { x: 0.0, y: 0.0 }
                } else {
                    let pos = ffi::CGEventGetLocation(event);
                    ffi::CFRelease(event);
                    pos
                }
            };
            for (button, &down) in held_buttons.iter().enumerate() {
                if down {
                    inject(&InputEvent::mouse(button as u8, false, pos.x, pos.y));
                }
            }
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (held_keys, held_buttons);
    }
}

pub trait InputBackend: Send + Sync {
    fn inject_on_display(&self, ev: &InputEvent, width: u32, height: u32, display_id: u32);
    fn inject_gesture(&self, injector: &mut GestureInjector, gesture: &TouchpadGesture);
    /// Inject committed unicode text (IME composition results, emoji, …).
    /// Platforms without unicode injection fall back to the no-op default.
    fn inject_text(&self, text: &str) {
        let _ = text;
    }
    fn release_participant(&self, held_keys: &HashSet<u16>, held_buttons: &[bool; 3]);
}

pub struct OsInputBackend;

impl InputBackend for OsInputBackend {
    fn inject_on_display(&self, ev: &InputEvent, width: u32, height: u32, display_id: u32) {
        inject_on_display(ev, width, height, display_id);
    }

    fn inject_gesture(&self, injector: &mut GestureInjector, gesture: &TouchpadGesture) {
        injector.inject(gesture);
    }

    #[cfg(target_os = "windows")]
    fn inject_text(&self, text: &str) {
        input_windows::inject_text_unicode(text);
    }

    fn release_participant(&self, held_keys: &HashSet<u16>, held_buttons: &[bool; 3]) {
        release_participant(held_keys, held_buttons);
    }
}

#[cfg(test)]
pub struct NoopInputBackend;

#[cfg(test)]
impl InputBackend for NoopInputBackend {
    fn inject_on_display(&self, _ev: &InputEvent, _width: u32, _height: u32, _display_id: u32) {}

    fn inject_gesture(&self, injector: &mut GestureInjector, gesture: &TouchpadGesture) {
        let _ = injector.translate(gesture);
    }

    fn release_participant(&self, _held_keys: &HashSet<u16>, _held_buttons: &[bool; 3]) {}
}

pub fn default_input_backend() -> Arc<dyn InputBackend> {
    #[cfg(not(test))]
    {
        #[cfg(target_os = "macos")]
        {
            return Arc::new(OsInputBackend);
        }
        #[cfg(target_os = "windows")]
        {
            let _ = OsInputBackend;
            return Arc::new(input_windows::WindowsInputBackend::new());
        }
        #[cfg(target_os = "linux")]
        {
            let _ = OsInputBackend;
            return Arc::new(input_linux::LinuxInputBackend::new());
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            return Arc::new(OsInputBackend);
        }
    }
    #[cfg(test)]
    {
        let _ = inject_scaled;
        let _ = release_all;
        let _ = OsInputBackend;
        Arc::new(NoopInputBackend)
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn current_global_cursor_location() -> Option<(f64, f64)> {
    unsafe {
        let ev = ffi::CGEventCreate(std::ptr::null_mut());
        if ev.is_null() {
            return None;
        }
        let loc = ffi::CGEventGetLocation(ev);
        ffi::CFRelease(ev.cast());
        if loc.x.is_finite() && loc.y.is_finite() {
            Some((loc.x, loc.y))
        } else {
            None
        }
    }
}

/// Map any printable US-ANSI ASCII character (`0x20..=0x7E`) to `(kVK_ANSI_*, needs_shift)`.
#[allow(dead_code)]
pub fn ascii_to_macos_ansi_key(ch: char) -> Option<(u16, bool)> {
    let shift = ch.is_ascii_uppercase();
    let lower = ch.to_ascii_lowercase();
    let code = match lower {
        'a' => 0x00,
        's' => 0x01,
        'd' => 0x02,
        'f' => 0x03,
        'h' => 0x04,
        'g' => 0x05,
        'z' => 0x06,
        'x' => 0x07,
        'c' => 0x08,
        'v' => 0x09,
        'b' => 0x0B,
        'q' => 0x0C,
        'w' => 0x0D,
        'e' => 0x0E,
        'r' => 0x0F,
        'y' => 0x10,
        't' => 0x11,
        'o' => 0x1F,
        'u' => 0x20,
        'i' => 0x22,
        'p' => 0x23,
        'l' => 0x25,
        'j' => 0x26,
        'k' => 0x28,
        'n' => 0x2D,
        'm' => 0x2E,
        _ => return match ch {
            '1' => Some((0x12, false)),
            '!' => Some((0x12, true)),
            '2' => Some((0x13, false)),
            '@' => Some((0x13, true)),
            '3' => Some((0x14, false)),
            '#' => Some((0x14, true)),
            '4' => Some((0x15, false)),
            '$' => Some((0x15, true)),
            '6' => Some((0x16, false)),
            '^' => Some((0x16, true)),
            '5' => Some((0x17, false)),
            '%' => Some((0x17, true)),
            '=' => Some((0x18, false)),
            '+' => Some((0x18, true)),
            '9' => Some((0x19, false)),
            '(' => Some((0x19, true)),
            '7' => Some((0x1A, false)),
            '&' => Some((0x1A, true)),
            '-' => Some((0x1B, false)),
            '_' => Some((0x1B, true)),
            '8' => Some((0x1C, false)),
            '*' => Some((0x1C, true)),
            '0' => Some((0x1D, false)),
            ')' => Some((0x1D, true)),
            ']' => Some((0x1E, false)),
            '}' => Some((0x1E, true)),
            '[' => Some((0x21, false)),
            '{' => Some((0x21, true)),
            '\'' => Some((0x27, false)),
            '"' => Some((0x27, true)),
            ';' => Some((0x29, false)),
            ':' => Some((0x29, true)),
            '\\' => Some((0x2A, false)),
            '|' => Some((0x2A, true)),
            ',' => Some((0x2B, false)),
            '<' => Some((0x2B, true)),
            '/' => Some((0x2C, false)),
            '?' => Some((0x2C, true)),
            '.' => Some((0x2F, false)),
            '>' => Some((0x2F, true)),
            '`' => Some((0x32, false)),
            '~' => Some((0x32, true)),
            ' ' => Some((0x31, false)),
            _ => None,
        },
    };
    Some((code, shift))
}

#[cfg(target_os = "macos")]
#[allow(dead_code)]
pub fn post_lock_screen_shortcut() -> bool {
    if !check_accessibility_trusted() {
        return false;
    }
    unsafe {
        let flags: u64 = (1u64 << 18) | (1u64 << 20); // Control + Command
        let down = ffi::CGEventCreateKeyboardEvent(source(), 0x0C, true);
        let up = ffi::CGEventCreateKeyboardEvent(source(), 0x0C, false);
        if !down.is_null() && !up.is_null() {
            ffi::CGEventSetIntegerValueField(down, 42, 0x4444_524D);
            ffi::CGEventSetIntegerValueField(up, 42, 0x4444_524D);
            ffi::CGEventSetFlags(down, flags);
            ffi::CGEventSetFlags(up, flags);
            ffi::CGEventPost(ffi::KCG_HID_EVENT_TAP, down);
            ffi::CGEventPost(ffi::KCG_HID_EVENT_TAP, up);
            ffi::CFRelease(down.cast());
            ffi::CFRelease(up.cast());
            return true;
        }
        if !down.is_null() {
            ffi::CFRelease(down.cast());
        }
        if !up.is_null() {
            ffi::CFRelease(up.cast());
        }
        false
    }
}

#[cfg(target_os = "macos")]
#[allow(dead_code)]
pub fn nudge_wake_hid() {
    if !unsafe { ffi::AXIsProcessTrusted() } {
        return;
    }
    unsafe {
        let ev_cur = ffi::CGEventCreate(source());
        if ev_cur.is_null() {
            return;
        }
        let cur = ffi::CGEventGetLocation(ev_cur);
        ffi::CFRelease(ev_cur);
        let p1 = ffi::CGPoint { x: cur.x + 1.0, y: cur.y };
        for pt in [p1, cur] {
            let ev = ffi::CGEventCreateMouseEvent(
                source(),
                ffi::KCG_EVENT_MOUSE_MOVED,
                pt,
                0,
            );
            if !ev.is_null() {
                ffi::CGEventSetIntegerValueField(ev, 42, 0x4444_524D);
                ffi::CGEventPost(ffi::KCG_HID_EVENT_TAP, ev);
                ffi::CFRelease(ev.cast());
            }
        }
    }
}

#[cfg(target_os = "macos")]
#[allow(dead_code)]
pub fn inject_lock_screen_password(password: &str, wake_prompt_first: bool) -> Result<(), String> {
    if !unsafe { ffi::AXIsProcessTrusted() } {
        return Err(
            "被控端尚未开启「辅助功能」权限，请在被控端「本机设备 → 系统权限」中完成授权".into(),
        );
    }
    const FLAG_SHIFT: u64 = 1 << 17;
    unsafe {
        let post_key = |vk: u16, down: bool, flags: u64| {
            let ev = ffi::CGEventCreateKeyboardEvent(source(), vk, down);
            if !ev.is_null() {
                ffi::CGEventSetIntegerValueField(ev, 42, 0x4444_524D);
                ffi::CGEventSetFlags(ev, flags);
                ffi::CGEventPost(ffi::KCG_HID_EVENT_TAP, ev);
                ffi::CFRelease(ev.cast());
            }
        };
        let tap_vk = |vk: u16, flags: u64, hold_ms: u64| {
            post_key(vk, true, flags);
            if hold_ms > 0 {
                std::thread::sleep(std::time::Duration::from_millis(hold_ms));
            }
            post_key(vk, false, flags);
        };

        if wake_prompt_first {
            // Wake lock-screen password prompt using mouse nudge + Shift modifier tap
            // (never Space, which inserts a literal space when the field is already focused).
            nudge_wake_hid();
            tap_vk(0x38, FLAG_SHIFT, 12);
            post_key(0x38, false, 0);
            std::thread::sleep(std::time::Duration::from_millis(320));
        }

        // Clear any stale characters in loginwindow's NSSecureTextField:
        // explicit Command down -> A -> Command up -> Delete, plus 16 Backspaces.
        post_key(0x37, true, FLAG_COMMAND);
        std::thread::sleep(std::time::Duration::from_millis(12));
        tap_vk(0x00, FLAG_COMMAND, 8);
        std::thread::sleep(std::time::Duration::from_millis(10));
        post_key(0x37, false, 0);
        std::thread::sleep(std::time::Duration::from_millis(15));
        for _ in 0..16 {
            tap_vk(0x33, 0, 2);
            std::thread::sleep(std::time::Duration::from_millis(3));
        }
        std::thread::sleep(std::time::Duration::from_millis(25));

        for ch in password.chars() {
            if let Some((vk, need_shift)) = ascii_to_macos_ansi_key(ch) {
                if need_shift {
                    post_key(0x38, true, FLAG_SHIFT);
                    std::thread::sleep(std::time::Duration::from_millis(4));
                    tap_vk(vk, FLAG_SHIFT, 6);
                    std::thread::sleep(std::time::Duration::from_millis(4));
                    post_key(0x38, false, 0);
                } else {
                    tap_vk(vk, 0, 6);
                }
            } else {
                let mut utf16 = [0u16; 2];
                let slice = ch.encode_utf16(&mut utf16);
                for down in [true, false] {
                    let ev = ffi::CGEventCreateKeyboardEvent(source(), 0, down);
                    if !ev.is_null() {
                        ffi::CGEventSetIntegerValueField(ev, 42, 0x4444_524D);
                        ffi::CGEventSetFlags(ev, 0);
                        ffi::CGEventKeyboardSetUnicodeString(ev, slice.len(), slice.as_ptr());
                        ffi::CGEventPost(ffi::KCG_HID_EVENT_TAP, ev);
                        ffi::CFRelease(ev.cast());
                    }
                    if down {
                        std::thread::sleep(std::time::Duration::from_millis(6));
                    }
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(14));
        }

        std::thread::sleep(std::time::Duration::from_millis(45));
        tap_vk(0x24, 0, 8); // Return
    }
    Ok(())
}

#[allow(dead_code)]
pub fn release_all() {
    #[cfg(target_os = "macos")]
    {
        let pressed: Vec<_> = keys().lock().iter().copied().collect();
        for key in pressed { inject(&InputEvent::key(key, false)); }
        let buttons = mouse_tracker().lock().held_buttons();
        let pos = unsafe {
            let event = ffi::CGEventCreate(source());
            if event.is_null() { ffi::CGPoint { x: 0.0, y: 0.0 } }
            else { let pos = ffi::CGEventGetLocation(event); ffi::CFRelease(event); pos }
        };
        for (button, down) in buttons.into_iter().enumerate() {
            if down { inject(&InputEvent::mouse(button as u8, false, pos.x, pos.y)); }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn participant_inputs_track_and_release_only_held_keys_and_buttons() {
        let mut p1 = ParticipantInputs::default();
        let mut p2 = ParticipantInputs::default();
        p1.record(&InputEvent::key(0x38, true));
        p1.record(&InputEvent::key(0x00, true));
        p1.record(&InputEvent::key(0x00, false));
        p1.record(&InputEvent::mouse(0, true, 10.0, 20.0));
        p2.record(&InputEvent::key(0x0B, true));

        let (keys1, buttons1) = p1.take_for_release();
        assert_eq!(keys1, [0x38].into_iter().collect());
        assert_eq!(buttons1, [true, false, false]);
        assert!(p1.held_keys.is_empty());
        assert_eq!(p1.held_buttons, [false; 3]);
        assert_eq!(p2.held_keys, [0x0B].into_iter().collect());
    }
    #[test]
    fn right_middle_click_and_drag_are_distinct() {
        assert_eq!(mouse_event(InputKind::MouseDown, 1, [false; 3]), (3, 1));
        assert_eq!(mouse_event(InputKind::MouseUp, 2, [false; 3]), (26, 2));
        assert_eq!(mouse_event(InputKind::MouseMove, 0, [false, true, false]), (7, 1));
    }
    #[test]
    fn mouse_click_tracker_arms_hover_suppresses_tap_jitter_and_counts_multi_clicks() {
        let mut tracker = MouseClickTracker::new();

        // 1. Jumping straight to a Dock icon (271, 809) emits preparatory MouseMoved + MouseDown(click_state=1)
        let down1 = tracker.plan(InputKind::MouseDown, 0, 271.0, 809.0, 100);
        assert_eq!(
            down1,
            vec![
                PlannedMouseEvent { etype: 5, button: 0, x: 271.0, y: 809.0, click_state: 0 },
                PlannedMouseEvent { etype: 1, button: 0, x: 271.0, y: 809.0, click_state: 1 },
            ]
        );

        // 2. Sub-3pt trackpad tap wobble does NOT emit kCGEventLeftMouseDragged (which aborts Dock clicks)
        assert!(tracker.plan(InputKind::MouseMove, 0, 272.4, 810.2, 240).is_empty());

        // 3. MouseUp snaps cleanly to original click coordinate even if delayed by network jitter
        let up1 = tracker.plan(InputKind::MouseUp, 0, 272.4, 810.2, 620);
        assert_eq!(
            up1,
            vec![PlannedMouseEvent { etype: 2, button: 0, x: 271.0, y: 809.0, click_state: 1 }]
        );

        // 4. Double-click within MULTI_CLICK_WINDOW_MS increments click_state to 2
        let down2 = tracker.plan(InputKind::MouseDown, 0, 271.5, 809.0, 350);
        assert_eq!(down2.last().unwrap().click_state, 2);
        let up2 = tracker.plan(InputKind::MouseUp, 0, 271.5, 809.0, 390);
        assert_eq!(up2[0].click_state, 2);

        // 5. Real drag (>= 3.0pt) immediately emits kCGEventLeftMouseDragged (etype=6) and clears multi-click
        let _ = tracker.plan(InputKind::MouseDown, 0, 400.0, 400.0, 1000);
        let drag = tracker.plan(InputKind::MouseMove, 0, 405.0, 400.0, 1015);
        assert_eq!(
            drag,
            vec![PlannedMouseEvent { etype: 6, button: 0, x: 405.0, y: 400.0, click_state: 1 }]
        );
        let _ = tracker.plan(InputKind::MouseUp, 0, 405.0, 400.0, 1050);
        let after_drag = tracker.plan(InputKind::MouseDown, 0, 405.0, 400.0, 1150);
        assert_eq!(after_drag.last().unwrap().click_state, 1);

        #[cfg(target_os = "macos")]
        unsafe {
            let ev = ffi::CGEventCreateMouseEvent(
                source(),
                1,
                ffi::CGPoint { x: 271.0, y: 809.0 },
                0,
            );
            assert!(!ev.is_null());
            ffi::CGEventSetIntegerValueField(ev, KCG_MOUSE_EVENT_CLICK_STATE, 2);
            assert_eq!(
                ffi::CGEventGetIntegerValueField(ev, KCG_MOUSE_EVENT_CLICK_STATE),
                2
            );
            ffi::CFRelease(ev);
        }
    }
    #[test]
    fn command_shift_flags_survive_ordinary_key_presses() {
        assert_eq!(modifier_flags(&[0x37,0x38,0x09].into_iter().collect()), (1<<20)|(1<<17));
    }

    #[test]
    fn system_shortcuts_carry_the_flags_a_mac_keyboard_adds() {
        const FN: u64 = 1 << 23;
        const NUMERIC_PAD: u64 = 1 << 21;
        // Show Desktop: F11 (0x67) with Fn. Mission Control: Control + Up (0x7E) with Fn.
        assert_eq!(hardware_key_flags(0x67), FN);
        assert_eq!(hardware_key_flags(0x7E), FN | NUMERIC_PAD);
        assert_eq!(
            modifier_flags(&[0x3B].into_iter().collect()) | hardware_key_flags(0x7E),
            (1 << 18) | FN | NUMERIC_PAD
        );
        // Letters, Return, Tab and the modifiers themselves stay plain.
        for key in [0x00, 0x09, 0x24, 0x30, 0x37, 0x3B] {
            assert_eq!(hardware_key_flags(key), 0, "{key:#x}");
        }
    }
    #[test]
    fn display_mapping_preserves_negative_origins_and_retina_logical_size() {
        assert_eq!(mapped_point(1920.0,1080.0,3840,2160,(-1920.0,200.0),(1920.0,1080.0)),Some((-960.5,739.5)));
        assert_eq!(mapped_point(0.0,0.0,1920,1080,(-1920.0,-1080.0),(1920.0,1080.0)),Some((-1920.0,-1080.0)));
        assert!(mapped_point(f64::NAN,0.0,1920,1080,(0.0,0.0),(1920.0,1080.0)).is_none());
    }

    #[test]
    fn continuous_scroll_prepares_coregraphics_pixel_fields_and_rejects_non_finite() {
        let mut injector = GestureInjector::new();
        let actions = injector.translate(&TouchpadGesture::PreciseScroll {
            dx: -14.4,
            dy: 27.6,
            phase: 2,
            momentum_phase: 1,
        });
        assert_eq!(
            actions,
            vec![GestureAction::ContinuousScroll(ContinuousScrollFields {
                unit: KCG_SCROLL_EVENT_UNIT_PIXEL,
                wheel_count: 2,
                wheel1: 28,
                wheel2: -14,
                is_continuous: 1,
                scroll_phase: 2,
                momentum_phase: 1,
                point_delta_axis1: 27.6,
                point_delta_axis2: -14.4,
            })]
        );
        assert!(injector.translate(&TouchpadGesture::PreciseScroll {
            dx: f64::NAN,
            dy: 5.0,
            phase: 2,
            momentum_phase: 0,
        }).is_empty());
        assert!(injector.translate(&TouchpadGesture::PreciseScroll {
            dx: 0.0,
            dy: 20_000.0,
            phase: 2,
            momentum_phase: 0,
        }).is_empty());

        #[cfg(target_os = "macos")]
        unsafe {
            let GestureAction::ContinuousScroll(ref fields) = actions[0] else { unreachable!() };
            let flags = (1u64 << 17) | FLAG_COMMAND;
            let event = build_continuous_scroll_event(fields, flags);
            assert!(!event.is_null());
            assert_eq!(ffi::CGEventGetIntegerValueField(event, KCG_SCROLL_WHEEL_EVENT_IS_CONTINUOUS), 1);
            assert_eq!(ffi::CGEventGetIntegerValueField(event, KCG_SCROLL_WHEEL_EVENT_SCROLL_PHASE), 2);
            assert_eq!(ffi::CGEventGetIntegerValueField(event, KCG_SCROLL_WHEEL_EVENT_MOMENTUM_PHASE), 1);
            // PointDeltaAxis (96/97) is an integer CGEvent field (truncates toward zero),
            // while FixedPtDeltaAxis (93/94) retains 16.16 sub-pixel precision.
            assert_eq!(ffi::CGEventGetIntegerValueField(event, KCG_SCROLL_WHEEL_EVENT_POINT_DELTA_AXIS1), 27);
            assert_eq!(ffi::CGEventGetIntegerValueField(event, KCG_SCROLL_WHEEL_EVENT_POINT_DELTA_AXIS2), -14);
            assert!((ffi::CGEventGetDoubleValueField(event, KCG_SCROLL_WHEEL_EVENT_FIXED_PT_DELTA_AXIS1) - 27.6).abs() < 0.01);
            assert!((ffi::CGEventGetDoubleValueField(event, KCG_SCROLL_WHEEL_EVENT_FIXED_PT_DELTA_AXIS2) - (-14.4)).abs() < 0.01);
            assert_eq!(ffi::CGEventGetFlags(event) & flags, flags);
            ffi::CFRelease(event);
        }
    }

    #[test]
    fn pinch_accumulates_zoom_steps_caps_burst_and_resets_on_end_or_cancel() {
        let mut injector = GestureInjector::new();
        assert!(injector.translate(&TouchpadGesture::Pinch { magnification: 0.07, phase: 1 }).is_empty());
        assert_eq!(
            injector.translate(&TouchpadGesture::Pinch { magnification: 0.06, phase: 2 }),
            vec![GestureAction::Shortcut { key_code: KEY_ANSI_EQUAL, extra_flags: FLAG_COMMAND }]
        );
        assert!(injector.translate(&TouchpadGesture::Pinch { magnification: -0.08, phase: 2 }).is_empty());
        assert_eq!(
            injector.translate(&TouchpadGesture::Pinch { magnification: -0.06, phase: 2 }),
            vec![GestureAction::Shortcut { key_code: KEY_ANSI_MINUS, extra_flags: FLAG_COMMAND }]
        );
        // Burst is capped at 4 steps per single event.
        let burst = injector.translate(&TouchpadGesture::Pinch { magnification: 1.5, phase: 2 });
        assert_eq!(burst.len(), 4);
        assert!(burst.iter().all(|a| *a == GestureAction::Shortcut { key_code: KEY_ANSI_EQUAL, extra_flags: FLAG_COMMAND }));

        // Cancelled (8) clears partial accumulation without emitting shortcuts.
        assert!(injector.translate(&TouchpadGesture::Pinch { magnification: 0.10, phase: 1 }).is_empty());
        assert!(injector.translate(&TouchpadGesture::Pinch { magnification: 0.10, phase: 8 }).is_empty());
        assert!(injector.translate(&TouchpadGesture::Pinch { magnification: 0.05, phase: 2 }).is_empty());

        // Ended (4) also resets accumulator cleanly.
        assert!(injector.translate(&TouchpadGesture::Pinch { magnification: 0.06, phase: 2 }).is_empty());
        assert!(injector.translate(&TouchpadGesture::Pinch { magnification: 0.0, phase: 4 }).is_empty());
        assert!(injector.translate(&TouchpadGesture::Pinch { magnification: 0.08, phase: 2 }).is_empty());

        // One-shot phase=0 applies threshold once and leaves zero residue.
        assert_eq!(
            injector.translate(&TouchpadGesture::Pinch { magnification: 0.15, phase: 0 }),
            vec![GestureAction::Shortcut { key_code: KEY_ANSI_EQUAL, extra_flags: FLAG_COMMAND }]
        );
        assert!(injector.translate(&TouchpadGesture::Pinch { magnification: 0.10, phase: 2 }).is_empty());
    }

    #[test]
    fn rotate_accumulates_ccw_and_cw_steps_and_resets_on_end_or_cancel() {
        let mut injector = GestureInjector::new();
        // Counter-clockwise (+35 deg) -> Cmd+R (Rotate Left).
        assert!(injector.translate(&TouchpadGesture::Rotate { rotation_deg: 20.0, phase: 1 }).is_empty());
        assert_eq!(
            injector.translate(&TouchpadGesture::Rotate { rotation_deg: 20.0, phase: 2 }),
            vec![GestureAction::Shortcut { key_code: KEY_ANSI_R, extra_flags: FLAG_COMMAND }]
        );
        // Clockwise (-35 deg) -> Cmd+L (Rotate Right).
        assert!(injector.translate(&TouchpadGesture::Rotate { rotation_deg: -25.0, phase: 2 }).is_empty());
        assert_eq!(
            injector.translate(&TouchpadGesture::Rotate { rotation_deg: -20.0, phase: 2 }),
            vec![GestureAction::Shortcut { key_code: KEY_ANSI_L, extra_flags: FLAG_COMMAND }]
        );
        // Burst capped at 2 steps per event.
        let burst = injector.translate(&TouchpadGesture::Rotate { rotation_deg: -180.0, phase: 2 });
        assert_eq!(burst.len(), 2);
        assert!(burst.iter().all(|a| *a == GestureAction::Shortcut { key_code: KEY_ANSI_L, extra_flags: FLAG_COMMAND }));

        // Cancelled (8) and Ended (4) reset accumulator without leaving state behind.
        assert!(injector.translate(&TouchpadGesture::Rotate { rotation_deg: 30.0, phase: 1 }).is_empty());
        assert!(injector.translate(&TouchpadGesture::Rotate { rotation_deg: 30.0, phase: 8 }).is_empty());
        assert!(injector.translate(&TouchpadGesture::Rotate { rotation_deg: 20.0, phase: 2 }).is_empty());
        assert!(injector.translate(&TouchpadGesture::Rotate { rotation_deg: 0.0, phase: 4 }).is_empty());
        assert!(injector.translate(&TouchpadGesture::Rotate { rotation_deg: 25.0, phase: 2 }).is_empty());
    }

    #[test]
    fn smart_zoom_toggles_zoom_in_and_actual_size_without_accessibility_zoom() {
        let mut injector = GestureInjector::new();
        let first = injector.translate(&TouchpadGesture::SmartZoom);
        assert_eq!(first, vec![GestureAction::Shortcut { key_code: KEY_ANSI_EQUAL, extra_flags: FLAG_COMMAND }]);
        let second = injector.translate(&TouchpadGesture::SmartZoom);
        assert_eq!(second, vec![GestureAction::Shortcut { key_code: KEY_ANSI_0, extra_flags: FLAG_COMMAND }]);
        let third = injector.translate(&TouchpadGesture::SmartZoom);
        assert_eq!(third, vec![GestureAction::Shortcut { key_code: KEY_ANSI_EQUAL, extra_flags: FLAG_COMMAND }]);

        for action in first.iter().chain(second.iter()).chain(third.iter()) {
            if let GestureAction::Shortcut { key_code, extra_flags } = *action {
                // Never Cmd+Option+8 (0x1C with Alternate 1<<19).
                assert_ne!(key_code, 0x1C);
                assert_eq!(extra_flags & (1 << 19), 0);
            }
        }

        injector.reset();
        assert_eq!(
            injector.translate(&TouchpadGesture::SmartZoom),
            vec![GestureAction::Shortcut { key_code: KEY_ANSI_EQUAL, extra_flags: FLAG_COMMAND }]
        );
        #[cfg(target_os = "macos")]
        {
            assert!(!keys().lock().contains(&0x37));
            assert!(!keys().lock().contains(&0x36));
        }
    }
}
