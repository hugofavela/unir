use crate::engine::SharedEngineFlag;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT,
    POINT, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{AttachThreadInput, CreateMutexW, GetCurrentThreadId};
use windows::Win32::UI::Input::KeyboardAndMouse::{SetActiveWindow, SetFocus};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    ASFW_ANY, AllowSetForegroundWindow, AppendMenuW, BringWindowToTop, CreatePopupMenu,
    CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW,
    FindWindowW, GWL_EXSTYLE, GetCursorPos, GetForegroundWindow, GetMessageW, GetSystemMetrics,
    GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, HICON, HWND_TOPMOST, ICON_BIG,
    ICON_SMALL, IMAGE_ICON, IsWindowVisible, LR_DEFAULTCOLOR, LR_SHARED, LoadImageW, MF_SEPARATOR,
    MF_STRING, MSG, PostMessageW, PostQuitMessage, RegisterClassW, SM_CXICON, SM_CXSMICON,
    SM_CYICON, SM_CYSMICON, SW_HIDE, SW_RESTORE, SW_SHOW, SWP_FRAMECHANGED, SWP_NOMOVE, SWP_NOSIZE,
    SWP_NOZORDER, SWP_SHOWWINDOW, SendMessageW, SetForegroundWindow, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RIGHTBUTTON, TrackPopupMenu,
    TranslateMessage, WINDOW_EX_STYLE, WM_APP, WM_CLOSE, WM_COMMAND, WM_DESTROY,
    WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_RBUTTONUP, WM_SETICON, WNDCLASSW, WS_EX_APPWINDOW,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_OVERLAPPED,
};
use windows::core::PCWSTR;

const WM_TRAY_ICON: u32 = WM_APP + 1;
const WM_SHOW_EXISTING: u32 = WM_APP + 2;
const WM_TRAY_NOTIFY: u32 = WM_APP + 3;
const TRAY_WINDOW_CLASS: &str = "UnirTrayWindowClass";
const SINGLE_INSTANCE_MUTEX: &str = r"Local\Unir_SingleInstance_Mutex";
const TRAY_UID: u32 = 1001;
const CMD_OPEN: usize = 2001;
const CMD_TOGGLE: usize = 2002;
const CMD_QUIT: usize = 2003;
const APP_ICON_RES_ID: usize = 1;

pub struct SingleInstanceGuard(HANDLE);

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

/// Ensures only one Unir process runs per Windows user session.
/// If another instance is already running (even hidden in the System Tray), wakes and focuses it and returns `None`.
pub fn acquire_single_instance_or_wake() -> Option<SingleInstanceGuard> {
    let mutex_name = to_wide_null(SINGLE_INSTANCE_MUTEX);
    unsafe {
        let Ok(handle) = CreateMutexW(None, false, PCWSTR(mutex_name.as_ptr())) else {
            return Some(SingleInstanceGuard(HANDLE::default()));
        };

        if GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = CloseHandle(handle);
            wake_existing_instance();
            return None;
        }

        Some(SingleInstanceGuard(handle))
    }
}

fn wake_existing_instance() {
    let class_name = to_wide_null(TRAY_WINDOW_CLASS);
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        if let Ok(existing_hwnd) = FindWindowW(PCWSTR(class_name.as_ptr()), PCWSTR::null())
            && !existing_hwnd.0.is_null()
        {
            let _ = PostMessageW(
                Some(existing_hwnd),
                WM_SHOW_EXISTING,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum TrayCommand {
    ShowWindow,
    ToggleEnabled,
    Quit,
}

struct TrayShared {
    tx: flume::Sender<TrayCommand>,
    main_hwnd: AtomicIsize,
    tray_hwnd: AtomicIsize,
    engine_flag: Arc<SharedEngineFlag>,
    pending_notice: Mutex<(String, String)>,
}

static TRAY_SHARED: OnceLock<Arc<TrayShared>> = OnceLock::new();

pub struct TrayHandle {
    shared: Arc<TrayShared>,
    rx: flume::Receiver<TrayCommand>,
}

impl TrayHandle {
    pub fn start(engine_flag: Arc<SharedEngineFlag>) -> Self {
        let (tx, rx) = flume::unbounded::<TrayCommand>();
        let shared = Arc::new(TrayShared {
            tx,
            main_hwnd: AtomicIsize::new(0),
            tray_hwnd: AtomicIsize::new(0),
            engine_flag,
            pending_notice: Mutex::new((String::new(), String::new())),
        });

        let _ = TRAY_SHARED.set(shared.clone());

        let thread_shared = shared.clone();
        thread::Builder::new()
            .name("unir-tray".into())
            .spawn(move || unsafe {
                run_tray_loop(thread_shared);
            })
            .expect("No se pudo iniciar el hilo de la bandeja del sistema");

        Self { shared, rx }
    }

    pub fn set_main_hwnd(&self, hwnd: isize) {
        self.shared.main_hwnd.store(hwnd, Ordering::SeqCst);
    }

    pub fn receiver(&self) -> flume::Receiver<TrayCommand> {
        self.rx.clone()
    }

    pub fn show_minimized_notification(&self) {
        self.show_notification(
            "Unir minimizado",
            "La aplicación se minimizó y se encuentra en la bandeja del sistema.",
        );
    }

    pub fn show_notification(&self, title: &str, body: &str) {
        if let Ok(mut pending) = self.shared.pending_notice.lock() {
            *pending = (title.to_string(), body.to_string());
        }
        let hwnd = self.shared.tray_hwnd.load(Ordering::SeqCst);
        if hwnd != 0 {
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(hwnd as *mut _)),
                    WM_TRAY_NOTIFY,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    }

    pub fn shutdown(&self) {
        let hwnd = self.shared.tray_hwnd.load(Ordering::SeqCst);
        if hwnd != 0 {
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(hwnd as *mut _)),
                    WM_CLOSE,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    }
}

pub fn hide_window(hwnd: isize) {
    if hwnd != 0 {
        unsafe {
            let _ = ShowWindow(HWND(hwnd as *mut _), SW_HIDE);
        }
    }
}

unsafe fn force_focus_window(h: HWND) {
    unsafe {
        let fg = GetForegroundWindow();
        let current_tid = GetCurrentThreadId();
        let fg_tid = if !fg.0.is_null() {
            GetWindowThreadProcessId(fg, None)
        } else {
            0
        };
        let target_tid = GetWindowThreadProcessId(h, None);

        let attached_fg = fg_tid != 0
            && fg_tid != current_tid
            && AttachThreadInput(current_tid, fg_tid, true).as_bool();
        let attached_target = target_tid != 0
            && target_tid != current_tid
            && AttachThreadInput(current_tid, target_tid, true).as_bool();

        let _ = AllowSetForegroundWindow(ASFW_ANY);
        let _ = BringWindowToTop(h);
        let _ = SetForegroundWindow(h);
        let _ = SetActiveWindow(h);
        let _ = SetFocus(Some(h));

        if attached_target {
            let _ = AttachThreadInput(current_tid, target_tid, false);
        }
        if attached_fg {
            let _ = AttachThreadInput(current_tid, fg_tid, false);
        }
    }
}

pub fn focus_hwnd_only(hwnd: isize) {
    if hwnd != 0 {
        unsafe {
            force_focus_window(HWND(hwnd as *mut _));
        }
    }
}

pub fn show_and_focus_window(hwnd: isize) {
    if hwnd != 0 {
        unsafe {
            let h = HWND(hwnd as *mut _);
            let _ = ShowWindow(h, SW_SHOW);
            let _ = ShowWindow(h, SW_RESTORE);
            force_focus_window(h);
        }
    }
}

pub fn ensure_palette_focus(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    unsafe {
        let h = HWND(hwnd as *mut _);
        if GetForegroundWindow() != h {
            force_focus_window(h);
        } else {
            let _ = SetActiveWindow(h);
            let _ = SetFocus(Some(h));
        }
    }
}

pub fn is_window_visible(hwnd: isize) -> bool {
    if hwnd == 0 {
        return false;
    }
    unsafe { IsWindowVisible(HWND(hwnd as *mut _)).as_bool() }
}

/// Configures the Floating Quick Palette window as an always-on-top tool window (hidden from taskbar & Alt+Tab).
pub fn configure_palette_window(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    unsafe {
        let h = HWND(hwnd as *mut _);
        let ex_style = GetWindowLongPtrW(h, GWL_EXSTYLE);
        let new_style = (ex_style & !(WS_EX_APPWINDOW.0 as isize))
            | (WS_EX_TOOLWINDOW.0 as isize)
            | (WS_EX_TOPMOST.0 as isize);
        SetWindowLongPtrW(h, GWL_EXSTYLE, new_style);
        let _ = SetWindowPos(
            h,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED,
        );
    }
}

/// Centers the Floating Quick Palette near the upper-center of the active monitor (where the mouse cursor is) and focuses it.
pub fn show_palette_on_active_monitor(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    unsafe {
        let h = HWND(hwnd as *mut _);
        let mut cursor = POINT::default();
        let _ = GetCursorPos(&mut cursor);

        let monitor = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };

        let mut rect = windows::Win32::Foundation::RECT::default();
        let has_rect = GetWindowRect(h, &mut rect).is_ok();
        let win_w = if has_rect {
            (rect.right - rect.left).max(400)
        } else {
            580
        };
        let win_h = if has_rect {
            (rect.bottom - rect.top).max(300)
        } else {
            420
        };

        let _ = AllowSetForegroundWindow(ASFW_ANY);

        if GetMonitorInfoW(monitor, &mut mi).as_bool() {
            let work = mi.rcWork;
            let work_w = work.right - work.left;
            let work_h = work.bottom - work.top;
            let x = work.left + (work_w - win_w) / 2;
            let y = work.top + ((work_h - win_h) / 4).max(36);
            let _ = SetWindowPos(
                h,
                Some(HWND_TOPMOST),
                x,
                y,
                0,
                0,
                SWP_NOSIZE | SWP_SHOWWINDOW,
            );
        } else {
            let _ = SetWindowPos(
                h,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
            );
        }

        let _ = ShowWindow(h, SW_SHOW);
        force_focus_window(h);
    }
}

/// Applies the embedded multi-resolution Win32 icon resource (ID 1) to the window titlebar, taskbar, and Alt+Tab switcher.
pub fn apply_window_icon(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    unsafe {
        let h = HWND(hwnd as *mut _);
        let big_w = GetSystemMetrics(SM_CXICON);
        let big_h = GetSystemMetrics(SM_CYICON);
        let small_w = GetSystemMetrics(SM_CXSMICON);
        let small_h = GetSystemMetrics(SM_CYSMICON);

        let big_icon = load_embedded_icon(big_w, big_h, true);
        let small_icon = load_embedded_icon(small_w, small_h, true);

        if !big_icon.is_invalid() {
            let _ = SendMessageW(h, WM_SETICON, Some(WPARAM(ICON_BIG as usize)), Some(LPARAM(big_icon.0 as isize)));
        }
        if !small_icon.is_invalid() {
            let _ = SendMessageW(h, WM_SETICON, Some(WPARAM(ICON_SMALL as usize)), Some(LPARAM(small_icon.0 as isize)));
        }
    }
}

unsafe fn load_embedded_icon(width: i32, height: i32, shared: bool) -> HICON {
    let hmodule = unsafe { GetModuleHandleW(None).unwrap_or_default() };
    let hinstance = HINSTANCE(hmodule.0);
    let flags = if shared {
        LR_DEFAULTCOLOR | LR_SHARED
    } else {
        LR_DEFAULTCOLOR
    };

    unsafe {
        LoadImageW(
            Some(hinstance),
            PCWSTR(APP_ICON_RES_ID as *const u16),
            IMAGE_ICON,
            width,
            height,
            flags,
        )
        .map(|h| HICON(h.0))
        .unwrap_or_default()
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe fn run_tray_loop(shared: Arc<TrayShared>) {
    let class_name = to_wide_null(TRAY_WINDOW_CLASS);
    let hmodule = unsafe { GetModuleHandleW(None).unwrap_or_default() };
    let hinstance = HINSTANCE(hmodule.0);

    let wc = WNDCLASSW {
        lpfnWndProc: Some(tray_wnd_proc),
        hInstance: hinstance,
        lpszClassName: PCWSTR(class_name.as_ptr()),
        ..Default::default()
    };

    unsafe {
        RegisterClassW(&wc);
    }

    let Ok(hwnd) = (unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            PCWSTR(class_name.as_ptr()),
            PCWSTR(class_name.as_ptr()),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(hinstance),
            None,
        )
    }) else {
        return;
    };

    shared.tray_hwnd.store(hwnd.0 as isize, Ordering::SeqCst);

    let tray_w = unsafe { GetSystemMetrics(SM_CXSMICON) };
    let tray_h = unsafe { GetSystemMetrics(SM_CYSMICON) };
    let hicon = unsafe { load_embedded_icon(tray_w, tray_h, false) };

    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_UID,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: WM_TRAY_ICON,
        hIcon: hicon,
        ..Default::default()
    };

    let tip = "Unir";
    for (dst, src) in nid.szTip.iter_mut().zip(tip.encode_utf16()) {
        *dst = src;
    }

    unsafe {
        let _ = Shell_NotifyIconW(NIM_ADD, &nid);
    }

    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        if !hicon.is_invalid() {
            let _ = DestroyIcon(hicon);
        }
    }
}

unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_SHOW_EXISTING => {
            if let Some(shared) = TRAY_SHARED.get() {
                let main_hwnd = shared.main_hwnd.load(Ordering::SeqCst);
                show_and_focus_window(main_hwnd);
                let _ = shared.tx.send(TrayCommand::ShowWindow);
            }
            LRESULT(0)
        }
        WM_TRAY_NOTIFY => {
            if let Some(shared) = TRAY_SHARED.get()
                && let Ok(pending) = shared.pending_notice.lock()
            {
                let (title, body) = pending.clone();
                drop(pending);
                unsafe {
                    show_tray_balloon(hwnd, &title, &body);
                }
            }
            LRESULT(0)
        }
        WM_TRAY_ICON => {
            let event = (lparam.0 as u32) & 0xFFFF;
            if event == WM_LBUTTONUP || event == WM_LBUTTONDBLCLK {
                if let Some(shared) = TRAY_SHARED.get() {
                    let main_hwnd = shared.main_hwnd.load(Ordering::SeqCst);
                    show_and_focus_window(main_hwnd);
                    let _ = shared.tx.send(TrayCommand::ShowWindow);
                }
            } else if event == WM_RBUTTONUP {
                unsafe { show_context_menu(hwnd) };
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let cmd = wparam.0 & 0xFFFF;
            if let Some(shared) = TRAY_SHARED.get() {
                match cmd {
                    CMD_OPEN => {
                        let main_hwnd = shared.main_hwnd.load(Ordering::SeqCst);
                        show_and_focus_window(main_hwnd);
                        let _ = shared.tx.send(TrayCommand::ShowWindow);
                    }
                    CMD_TOGGLE => {
                        let _ = shared.tx.send(TrayCommand::ToggleEnabled);
                    }
                    CMD_QUIT => {
                        let _ = shared.tx.send(TrayCommand::Quit);
                        unsafe {
                            let _ = DestroyWindow(hwnd);
                        }
                    }
                    _ => {}
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            unsafe {
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

unsafe fn show_tray_balloon(hwnd: HWND, title: &str, body: &str) {
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_UID,
        uFlags: NIF_INFO,
        dwInfoFlags: NIIF_INFO,
        ..Default::default()
    };

    for (dst, src) in nid.szInfoTitle.iter_mut().take(63).zip(title.encode_utf16()) {
        *dst = src;
    }
    for (dst, src) in nid.szInfo.iter_mut().take(255).zip(body.encode_utf16()) {
        *dst = src;
    }

    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
    }
}

unsafe fn show_context_menu(hwnd: HWND) {
    let Ok(hmenu) = (unsafe { CreatePopupMenu() }) else {
        return;
    };

    let enabled = TRAY_SHARED
        .get()
        .map(|s| s.engine_flag.is_enabled())
        .unwrap_or(true);

    let open_label = to_wide_null("Abrir Unir");
    let toggle_label = to_wide_null(if enabled {
        "Pausar atajos"
    } else {
        "Reanudar atajos"
    });
    let quit_label = to_wide_null("Salir");

    unsafe {
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_OPEN, PCWSTR(open_label.as_ptr()));
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_TOGGLE, PCWSTR(toggle_label.as_ptr()));
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_QUIT, PCWSTR(quit_label.as_ptr()));

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let _ = TrackPopupMenu(
            hmenu,
            TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON,
            pt.x,
            pt.y,
            Some(0),
            hwnd,
            None,
        );
        let _ = DestroyMenu(hmenu);
    }
}
