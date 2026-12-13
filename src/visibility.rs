//! Keep GPUI's monitor recovery from implicitly opening either Unir window.
use std::cell::Cell;
use std::time::Instant;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Diagnostics::Debug::OutputDebugStringW;
use windows::Win32::System::RemoteDesktop::{
    NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification, WTSUnRegisterSessionNotification,
};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    IsIconic, IsWindowVisible, IsZoomed, PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMECRITICAL,
    PBT_APMRESUMESUSPEND, PBT_APMSUSPEND, SW_HIDE, ShowWindow, WM_DISPLAYCHANGE, WM_NCDESTROY,
    WM_POWERBROADCAST, WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK, WTS_SESSION_UNLOCK,
};
use windows::core::PCWSTR;

#[derive(Clone, Copy, Default)]
struct Visibility {
    main: isize,
    palette: isize,
    main_open: bool,
    palette_open: bool,
    locked: bool,
    suspended: bool,
    active_since: Option<Instant>,
    session_registered: bool,
}

#[derive(Debug, Clone, Copy)]
enum SessionEvent {
    Lock,
    Unlock,
    Suspend,
    Resume,
}

impl Visibility {
    fn active(self) -> bool {
        !self.locked && !self.suspended
    }

    fn accepts_request(self, requested_at: Instant) -> bool {
        self.active() && self.active_since.is_none_or(|since| requested_at >= since)
    }

    fn session_changed(&mut self, event: SessionEvent, now: Instant) {
        let was_active = self.active();
        match event {
            SessionEvent::Lock => self.locked = true,
            SessionEvent::Unlock => self.locked = false,
            SessionEvent::Suspend => self.suspended = true,
            SessionEvent::Resume => self.suspended = false,
        }
        if !self.active() {
            self.palette_open = false;
        } else if !was_active {
            // Discard queued UI requests from before or during the interruption.
            self.active_since = Some(now);
        }
    }

    fn allow_display_recovery(self, hwnd: isize) -> bool {
        self.active()
            && ((hwnd == self.main && self.main_open)
                || (hwnd == self.palette && self.palette_open))
    }
}

// GPUI owns both HWNDs on its UI thread. Copy state before calling Win32, since
// ShowWindow and DefSubclassProc can synchronously dispatch more messages.
thread_local! {
    static WINDOWS: Cell<Visibility> = Cell::default();
}

pub fn accepts_request(requested_at: Instant) -> bool {
    WINDOWS.get().accepts_request(requested_at)
}

pub fn palette_requested() -> bool {
    WINDOWS.get().palette_open
}

pub fn set_requested(hwnd: isize, open: bool) {
    let mut state = WINDOWS.get();
    if hwnd == state.main {
        state.main_open = open;
    } else if hwnd == state.palette {
        state.palette_open = open;
    }
    WINDOWS.set(state);
}

pub fn install_palette(hwnd: isize) {
    WINDOWS.set(Visibility {
        palette: hwnd,
        ..WINDOWS.get()
    });
    install(hwnd, "palette");
}

pub fn install_main(hwnd: isize, main_open: bool) {
    WINDOWS.set(Visibility {
        main: hwnd,
        main_open,
        ..WINDOWS.get()
    });
    if !install(hwnd, "main") {
        return;
    }
    match unsafe { WTSRegisterSessionNotification(HWND(hwnd as *mut _), NOTIFY_FOR_THIS_SESSION) } {
        Ok(()) => WINDOWS.set(Visibility {
            session_registered: true,
            ..WINDOWS.get()
        }),
        Err(error) => trace(&format!("WTSRegisterSessionNotification failed: {error}")),
    }
}

fn install(hwnd: isize, name: &str) -> bool {
    let installed = hwnd != 0
        && unsafe { SetWindowSubclass(HWND(hwnd as *mut _), Some(window_proc), 1, 0).as_bool() };
    if !installed {
        trace(&format!("SetWindowSubclass failed for {name}"));
    }
    installed
}

fn trace(message: &str) {
    let line: Vec<u16> = format!("[Unir] {message}\n\0").encode_utf16().collect();
    unsafe { OutputDebugStringW(PCWSTR(line.as_ptr())) };
}

fn session_event(msg: u32, code: u32) -> Option<SessionEvent> {
    match (msg, code) {
        (WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK) => Some(SessionEvent::Lock),
        (WM_WTSSESSION_CHANGE, WTS_SESSION_UNLOCK) => Some(SessionEvent::Unlock),
        (WM_POWERBROADCAST, PBT_APMSUSPEND) => Some(SessionEvent::Suspend),
        (
            WM_POWERBROADCAST,
            PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND | PBT_APMRESUMECRITICAL,
        ) => Some(SessionEvent::Resume),
        _ => None,
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    let mut state = WINDOWS.get();
    let raw = hwnd.0 as isize;
    let main = raw == state.main;
    match msg {
        WM_DISPLAYCHANGE => {
            // GPUI 0.2.2 calls SW_SHOWNORMAL if the previous monitor disappeared.
            // Keep native minimized/maximized placement. WM_MOVE, WM_SIZE and
            // WM_DPICHANGED still reach GPUI independently.
            let recover = state.allow_display_recovery(raw)
                && unsafe {
                    IsWindowVisible(hwnd).as_bool()
                        && !IsIconic(hwnd).as_bool()
                        && !IsZoomed(hwnd).as_bool()
                };
            let name = if main { "main" } else { "palette" };
            trace(&format!("WM_DISPLAYCHANGE {name} recover={recover}"));
            if !recover {
                return LRESULT(0);
            }
        }
        WM_WTSSESSION_CHANGE | WM_POWERBROADCAST if main => {
            if let Some(event) = session_event(msg, wparam.0 as u32) {
                let was_open = state.palette_open;
                state.session_changed(event, Instant::now());
                WINDOWS.set(state);
                if was_open && !state.palette_open && state.palette != 0 {
                    unsafe {
                        let _ = ShowWindow(HWND(state.palette as *mut _), SW_HIDE);
                    }
                }
                trace(&format!(
                    "{event:?} main_open={} palette_open={}",
                    state.main_open, state.palette_open
                ));
            }
        }
        WM_NCDESTROY => {
            unsafe {
                if main && state.session_registered {
                    let _ = WTSUnRegisterSessionNotification(hwnd);
                }
                let _ = RemoveWindowSubclass(hwnd, Some(window_proc), id);
            }
            if main {
                state.main = 0;
                state.session_registered = false;
            } else {
                state.palette = 0;
                state.palette_open = false;
            }
            WINDOWS.set(state);
        }
        _ => {}
    }
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, SW_SHOWMINNOACTIVE, SW_SHOWNOACTIVATE, SendMessageW,
        WM_APP, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
    };
    use windows::core::w;

    #[test]
    fn lock_preserves_main_intent_and_invalidates_queued_opens() {
        let before = Instant::now();
        let after = before + Duration::from_secs(1);
        for main_open in [true, false] {
            let mut state = Visibility {
                main: 1,
                palette: 2,
                main_open,
                palette_open: true,
                ..Default::default()
            };
            state.session_changed(SessionEvent::Lock, before);
            assert!(!state.accepts_request(before));
            assert!(!state.allow_display_recovery(1));
            assert!(!state.palette_open);
            state.session_changed(SessionEvent::Unlock, after);
            assert_eq!(state.allow_display_recovery(1), main_open);
            assert!(!state.allow_display_recovery(2));
            assert!(!state.accepts_request(before));
            assert!(state.accepts_request(after));
        }
    }

    #[test]
    fn overlapping_lock_and_sleep_require_both_to_end_in_either_order() {
        use SessionEvent::*;
        let now = Instant::now();
        for (first, last) in [(Resume, Unlock), (Unlock, Resume)] {
            let mut state = Visibility::default();
            state.session_changed(Lock, now);
            state.session_changed(Suspend, now);
            state.session_changed(first, now);
            assert!(!state.accepts_request(now));
            state.session_changed(last, now);
            state.session_changed(Resume, now + Duration::from_secs(1));
            assert!(state.accepts_request(now));
        }
    }

    // Simulate the underlying GPUI window procedure. A sentinel result lets
    // the test verify which messages actually reached it, without a GPU.
    unsafe extern "system" fn probe(
        hwnd: HWND,
        msg: u32,
        wp: WPARAM,
        lp: LPARAM,
        _: usize,
        _: usize,
    ) -> LRESULT {
        if matches!(msg, WM_DISPLAYCHANGE | WM_APP) {
            return LRESULT(42);
        }
        unsafe { DefSubclassProc(hwnd, msg, wp, lp) }
    }

    fn test_window() -> HWND {
        unsafe {
            let hwnd = CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                w!("STATIC"),
                None,
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            assert!(SetWindowSubclass(hwnd, Some(probe), 1, 0).as_bool());
            hwnd
        }
    }

    #[test]
    fn native_message_filter_keeps_hidden_windows_closed_and_forwards_other_messages() {
        let palette = test_window();
        let main = test_window();
        install_palette(palette.0 as isize);
        install_main(main.0 as isize, false);
        let send = |hwnd, msg, code: u32| unsafe {
            SendMessageW(hwnd, msg, Some(WPARAM(code as usize)), None).0
        };
        for hwnd in [main, palette] {
            assert_eq!(send(hwnd, WM_DISPLAYCHANGE, 0), 0);
            assert_eq!(send(hwnd, WM_APP, 0), 42);
        }
        // Zero-size tool windows never take focus or occupy screen space.
        for hwnd in [main, palette] {
            set_requested(hwnd.0 as isize, true);
            unsafe {
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }
            assert_eq!(send(hwnd, WM_DISPLAYCHANGE, 0), 42);
        }
        send(main, WM_POWERBROADCAST, PBT_APMSUSPEND);
        assert!(!palette_requested());
        assert!(!unsafe { IsWindowVisible(palette) }.as_bool());
        assert_eq!(send(main, WM_DISPLAYCHANGE, 0), 0);
        send(main, WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK);
        send(main, WM_POWERBROADCAST, PBT_APMRESUMEAUTOMATIC);
        assert_eq!(send(main, WM_DISPLAYCHANGE, 0), 0);
        send(main, WM_WTSSESSION_CHANGE, WTS_SESSION_UNLOCK);
        assert_eq!(send(main, WM_DISPLAYCHANGE, 0), 42);
        assert_eq!(send(palette, WM_DISPLAYCHANGE, 0), 0);
        assert!(!unsafe { IsWindowVisible(palette) }.as_bool());

        assert!(accepts_request(Instant::now()));
        set_requested(palette.0 as isize, true);
        unsafe {
            let _ = ShowWindow(palette, SW_SHOWNOACTIVATE);
            let _ = ShowWindow(main, SW_SHOWMINNOACTIVE);
        }
        assert_eq!(send(palette, WM_DISPLAYCHANGE, 0), 42);
        assert!(unsafe { IsIconic(main) }.as_bool());
        assert_eq!(send(main, WM_DISPLAYCHANGE, 0), 0);
        send(main, WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK);
        send(main, WM_WTSSESSION_CHANGE, WTS_SESSION_UNLOCK);
        assert!(!unsafe { IsWindowVisible(palette) }.as_bool());
        assert_eq!(send(main, WM_DISPLAYCHANGE, 0), 0);
        assert!(unsafe { IsIconic(main) }.as_bool());
        unsafe {
            DestroyWindow(palette).unwrap();
            DestroyWindow(main).unwrap();
        }
        assert_eq!(WINDOWS.get().palette, 0);
        assert_eq!(WINDOWS.get().main, 0);
    }
}
