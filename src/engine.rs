use crate::clipboard::{get_clipboard_text, set_clipboard_text};
use crate::model::{
    Action, ActionFormatOptions, ActionStep, ExpandMode, Snippet, TriggerMode,
    join_clipboard_rows, resolve_paste_template, resolve_writing_template, run_action_pipeline,
};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::{Arc, OnceLock, RwLock};
use std::thread;
use std::time::Duration;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyState, GetKeyboardLayout, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT,
    KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, SendInput, ToUnicodeEx, VIRTUAL_KEY, VK_BACK, VK_CAPITAL,
    VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_LEFT, VK_LSHIFT, VK_LWIN,
    VK_MENU, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SHIFT,
    VK_SPACE, VK_TAB, VK_UP, VK_V,
};
use windows::Win32::UI::WindowsAndMessaging::{
    ASFW_ANY, AllowSetForegroundWindow, CallNextHookEx, DispatchMessageW, GetForegroundWindow,
    GetMessageW, GetWindowThreadProcessId, HHOOK, KBDLLHOOKSTRUCT, MSG, PostThreadMessageW,
    SetForegroundWindow, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, WH_KEYBOARD_LL,
    WM_KEYDOWN, WM_QUIT, WM_SYSKEYDOWN,
};

const MAGIC_EXTRA_INFO: usize = 0x514B_4559; // "QKEY"
const MAX_BUFFER_CHARS: usize = 64;

#[derive(Debug)]
enum JobKind {
    Snippet {
        replacement: String,
        mode: ExpandMode,
    },
    Action {
        steps: Vec<ActionStep>,
    },
}

#[derive(Debug)]
struct ExpansionJob {
    backspaces: usize,
    kind: JobKind,
    restore_hwnd: Option<isize>,
}

struct SharedEngine {
    snippets: RwLock<Vec<Snippet>>,
    actions: RwLock<Vec<Action>>,
    action_format: RwLock<ActionFormatOptions>,
    global_enabled: AtomicBool,
    palette_enabled: AtomicBool,
    own_hwnd: AtomicIsize,
    palette_hwnd: AtomicIsize,
    buffer: RwLock<String>,
    last_fg_hwnd: AtomicIsize,
    job_tx: flume::Sender<ExpansionJob>,
    palette_tx: flume::Sender<isize>,
}

static ENGINE: OnceLock<Arc<SharedEngine>> = OnceLock::new();

pub struct EngineHandle {
    shared: Arc<SharedEngine>,
    hook_thread_id: Arc<AtomicU32>,
    palette_rx: flume::Receiver<isize>,
}

impl EngineHandle {
    pub fn start(
        snippets: Vec<Snippet>,
        actions: Vec<Action>,
        action_format: ActionFormatOptions,
        global_enabled: bool,
        palette_enabled: bool,
    ) -> Self {
        let (job_tx, job_rx) = flume::unbounded::<ExpansionJob>();
        let (palette_tx, palette_rx) = flume::unbounded::<isize>();

        let shared = Arc::new(SharedEngine {
            snippets: RwLock::new(snippets),
            actions: RwLock::new(actions),
            action_format: RwLock::new(action_format),
            global_enabled: AtomicBool::new(global_enabled),
            palette_enabled: AtomicBool::new(palette_enabled),
            own_hwnd: AtomicIsize::new(0),
            palette_hwnd: AtomicIsize::new(0),
            buffer: RwLock::new(String::new()),
            last_fg_hwnd: AtomicIsize::new(0),
            job_tx,
            palette_tx,
        });

        let _ = ENGINE.set(shared.clone());

        let worker_shared = shared.clone();
        thread::Builder::new()
            .name("unir-worker".into())
            .spawn(move || {
                while let Ok(job) = job_rx.recv() {
                    let opts = worker_shared
                        .action_format
                        .read()
                        .map(|g| *g)
                        .unwrap_or_default();
                    execute_expansion(&job, opts);
                }
            })
            .expect("No se pudo iniciar el hilo trabajador de expansiones");

        let hook_thread_id = Arc::new(AtomicU32::new(0));
        let hook_tid_clone = hook_thread_id.clone();

        thread::Builder::new()
            .name("unir-hook".into())
            .spawn(move || unsafe {
                let tid = GetCurrentThreadId();
                hook_tid_clone.store(tid, Ordering::SeqCst);

                let Ok(hook) = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook_proc), None, 0)
                else {
                    return;
                };

                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }

                let _ = UnhookWindowsHookEx(hook);
            })
            .expect("No se pudo iniciar el hilo del hook de teclado");

        Self {
            shared,
            hook_thread_id,
            palette_rx,
        }
    }

    pub fn set_own_hwnd(&self, hwnd: isize) {
        self.shared.own_hwnd.store(hwnd, Ordering::SeqCst);
    }

    pub fn set_palette_hwnd(&self, hwnd: isize) {
        self.shared.palette_hwnd.store(hwnd, Ordering::SeqCst);
    }

    pub fn set_palette_enabled(&self, enabled: bool) {
        self.shared.palette_enabled.store(enabled, Ordering::SeqCst);
    }

    pub fn is_palette_enabled(&self) -> bool {
        self.shared.palette_enabled.load(Ordering::SeqCst)
    }

    pub fn palette_receiver(&self) -> flume::Receiver<isize> {
        self.palette_rx.clone()
    }

    pub fn snippets_snapshot(&self) -> Vec<Snippet> {
        self.shared
            .snippets
            .read()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn actions_snapshot(&self) -> Vec<Action> {
        self.shared
            .actions
            .read()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn update_snippets(&self, snippets: Vec<Snippet>) {
        if let Ok(mut guard) = self.shared.snippets.write() {
            *guard = snippets;
        }
        self.clear_buffer();
    }

    pub fn update_actions(&self, actions: Vec<Action>) {
        if let Ok(mut guard) = self.shared.actions.write() {
            *guard = actions;
        }
        self.clear_buffer();
    }

    pub fn update_action_format(&self, opts: ActionFormatOptions) {
        if let Ok(mut guard) = self.shared.action_format.write() {
            *guard = opts;
        }
    }

    pub fn execute_snippet_for_window(&self, snippet: Snippet, target_hwnd: isize) {
        let _ = self.shared.job_tx.send(ExpansionJob {
            backspaces: 0,
            kind: JobKind::Snippet {
                replacement: snippet.replacement,
                mode: snippet.mode,
            },
            restore_hwnd: (target_hwnd != 0).then_some(target_hwnd),
        });
    }

    pub fn execute_action_for_window(&self, action: Action, target_hwnd: isize) {
        let _ = self.shared.job_tx.send(ExpansionJob {
            backspaces: 0,
            kind: JobKind::Action {
                steps: action.steps,
            },
            restore_hwnd: (target_hwnd != 0).then_some(target_hwnd),
        });
    }

    pub fn set_global_enabled(&self, enabled: bool) {
        self.shared.global_enabled.store(enabled, Ordering::SeqCst);
        self.clear_buffer();
    }

    pub fn is_global_enabled(&self) -> bool {
        self.shared.global_enabled.load(Ordering::SeqCst)
    }

    pub fn global_enabled_flag(&self) -> Arc<SharedEngineFlag> {
        Arc::new(SharedEngineFlag(self.shared.clone()))
    }

    fn clear_buffer(&self) {
        if let Ok(mut buf) = self.shared.buffer.write() {
            buf.clear();
        }
    }

    pub fn stop(&self) {
        let tid = self.hook_thread_id.load(Ordering::SeqCst);
        if tid != 0 {
            unsafe {
                let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
    }
}

pub struct SharedEngineFlag(Arc<SharedEngine>);

impl SharedEngineFlag {
    pub fn is_enabled(&self) -> bool {
        self.0.global_enabled.load(Ordering::SeqCst)
    }
}

unsafe extern "system" fn keyboard_hook_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if code >= 0 {
        let msg = wparam.0 as u32;
        if msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN {
            let kb = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
            let is_injected = (kb.flags.0 & 0x10) != 0 || kb.dwExtraInfo == MAGIC_EXTRA_INFO;

            if !is_injected
                && let Some(engine) = ENGINE.get()
                && handle_keydown(engine, kb.vkCode, kb.scanCode)
            {
                return LRESULT(1);
            }
        }
    }

    unsafe { CallNextHookEx(Some(HHOOK::default()), code, wparam, lparam) }
}

enum MatchedTrigger {
    Snippet(Snippet),
    Action(Action),
}

impl MatchedTrigger {
    fn trigger(&self) -> &str {
        match self {
            MatchedTrigger::Snippet(s) => &s.trigger,
            MatchedTrigger::Action(a) => &a.trigger,
        }
    }

    fn into_job(self, backspaces: usize) -> ExpansionJob {
        match self {
            MatchedTrigger::Snippet(s) => ExpansionJob {
                backspaces,
                kind: JobKind::Snippet {
                    replacement: s.replacement,
                    mode: s.mode,
                },
                restore_hwnd: None,
            },
            MatchedTrigger::Action(a) => ExpansionJob {
                backspaces,
                kind: JobKind::Action { steps: a.steps },
                restore_hwnd: None,
            },
        }
    }
}

fn handle_keydown(engine: &SharedEngine, vk: u32, scan: u32) -> bool {
    let fg = unsafe { GetForegroundWindow() };
    let fg_raw = fg.0 as isize;
    let vk_key = VIRTUAL_KEY(vk as u16);

    let ctrl_down = is_key_down(VK_CONTROL);
    let alt_down = is_key_down(VK_MENU);
    let ralt_down = is_key_down(VK_RMENU);
    let win_down = is_key_down(VK_LWIN) || is_key_down(VK_RWIN);
    let shift_down = is_key_down(VK_SHIFT);

    // Global shortcut: Ctrl + Alt + Space opens / toggles the Floating Quick Palette
    if vk_key == VK_SPACE
        && ctrl_down
        && alt_down
        && !win_down
        && !shift_down
        && engine.palette_enabled.load(Ordering::Relaxed)
    {
        if let Ok(mut buf) = engine.buffer.write() {
            buf.clear();
        }
        let _ = engine.palette_tx.send(fg_raw);
        return true;
    }

    if !engine.global_enabled.load(Ordering::Relaxed) {
        return false;
    }

    let own_hwnd = engine.own_hwnd.load(Ordering::Relaxed);
    let palette_hwnd = engine.palette_hwnd.load(Ordering::Relaxed);
    if (own_hwnd != 0 && fg_raw == own_hwnd) || (palette_hwnd != 0 && fg_raw == palette_hwnd) {
        if let Ok(mut buf) = engine.buffer.write() {
            buf.clear();
        }
        return false;
    }

    let prev_fg = engine.last_fg_hwnd.swap(fg_raw, Ordering::Relaxed);
    if prev_fg != fg_raw
        && let Ok(mut buf) = engine.buffer.write()
    {
        buf.clear();
    }

    if matches!(
        vk_key,
        VK_SHIFT | VK_LSHIFT | VK_RSHIFT | VK_CONTROL | VK_MENU | VK_RMENU | VK_CAPITAL
    ) {
        return false;
    }

    if win_down || (ctrl_down && !alt_down) || (alt_down && !ctrl_down && !ralt_down) {
        if let Ok(mut buf) = engine.buffer.write() {
            buf.clear();
        }
        return false;
    }

    if vk_key == VK_BACK {
        if let Ok(mut buf) = engine.buffer.write() {
            buf.pop();
        }
        return false;
    }

    if matches!(
        vk_key,
        VK_LEFT
            | VK_RIGHT
            | VK_UP
            | VK_DOWN
            | VK_HOME
            | VK_END
            | VK_PRIOR
            | VK_NEXT
            | VK_ESCAPE
            | VK_DELETE
    ) {
        if let Ok(mut buf) = engine.buffer.write() {
            buf.clear();
        }
        return false;
    }

    if matches!(vk_key, VK_SPACE | VK_TAB | VK_RETURN) {
        let matched = {
            let Ok(buf) = engine.buffer.read() else {
                return false;
            };
            find_matching_trigger(engine, &buf, TriggerMode::OnDelimiter)
        };

        if let Ok(mut buf) = engine.buffer.write() {
            buf.clear();
        }

        if let Some(m) = matched {
            let trigger_len = m.trigger().chars().count();
            let _ = engine.job_tx.send(m.into_job(trigger_len));
            return true;
        }
        return false;
    }

    let Some(typed) = vk_to_unicode(vk, scan, fg, ctrl_down, alt_down, ralt_down) else {
        return false;
    };

    if typed.is_empty() || typed.chars().all(|c| c.is_control()) {
        return false;
    }

    let matched = {
        let Ok(mut buf) = engine.buffer.write() else {
            return false;
        };
        buf.push_str(&typed);
        trim_buffer(&mut buf, MAX_BUFFER_CHARS);
        find_matching_trigger(engine, &buf, TriggerMode::Immediate)
    };

    if let Some(m) = matched {
        if let Ok(mut buf) = engine.buffer.write() {
            buf.clear();
        }
        let trigger_chars = m.trigger().chars().count();
        let suppressed_chars = typed.chars().count();
        let backspaces = trigger_chars.saturating_sub(suppressed_chars);

        let _ = engine.job_tx.send(m.into_job(backspaces));
        return true;
    }

    false
}

fn find_matching_trigger(
    engine: &SharedEngine,
    buffer: &str,
    trigger_mode: TriggerMode,
) -> Option<MatchedTrigger> {
    let mut best: Option<MatchedTrigger> = None;

    if let Ok(snippets) = engine.snippets.read() {
        for snippet in snippets.iter() {
            if !snippet.enabled
                || snippet.trigger.is_empty()
                || snippet.trigger_mode != trigger_mode
            {
                continue;
            }
            if buffer.ends_with(&snippet.trigger) {
                let is_longer = best
                    .as_ref()
                    .map(|b| snippet.trigger.len() > b.trigger().len())
                    .unwrap_or(true);
                if is_longer {
                    best = Some(MatchedTrigger::Snippet(snippet.clone()));
                }
            }
        }
    }

    if let Ok(actions) = engine.actions.read() {
        for action in actions.iter() {
            if !action.enabled
                || action.trigger.is_empty()
                || action.steps.is_empty()
                || action.trigger_mode != trigger_mode
            {
                continue;
            }
            if buffer.ends_with(&action.trigger) {
                let is_longer = best
                    .as_ref()
                    .map(|b| action.trigger.len() > b.trigger().len())
                    .unwrap_or(true);
                if is_longer {
                    best = Some(MatchedTrigger::Action(action.clone()));
                }
            }
        }
    }

    best
}

fn trim_buffer(buf: &mut String, max_chars: usize) {
    let count = buf.chars().count();
    if count > max_chars {
        let drop_n = count - max_chars;
        if let Some((byte_idx, _)) = buf.char_indices().nth(drop_n) {
            buf.drain(..byte_idx);
        }
    }
}

fn is_key_down(vk: VIRTUAL_KEY) -> bool {
    unsafe { (GetAsyncKeyState(vk.0 as i32) as u16 & 0x8000) != 0 }
}

fn vk_to_unicode(
    vk: u32,
    scan: u32,
    fg_hwnd: HWND,
    ctrl_down: bool,
    alt_down: bool,
    ralt_down: bool,
) -> Option<String> {
    unsafe {
        let mut key_state = [0u8; 256];

        if is_key_down(VK_SHIFT) {
            key_state[VK_SHIFT.0 as usize] = 0x80;
        }
        if (GetKeyState(VK_CAPITAL.0 as i32) & 1) != 0 {
            key_state[VK_CAPITAL.0 as usize] = 0x01;
        }
        if (ctrl_down && alt_down) || ralt_down {
            key_state[VK_CONTROL.0 as usize] = 0x80;
            key_state[VK_MENU.0 as usize] = 0x80;
        }

        let thread_id = GetWindowThreadProcessId(fg_hwnd, None);
        let hkl = GetKeyboardLayout(thread_id);

        let mut utf16 = [0u16; 8];
        let res = ToUnicodeEx(vk, scan, &key_state, &mut utf16, 0x04, Some(hkl));
        if res > 0 {
            let slice = &utf16[..(res as usize).min(utf16.len())];
            Some(String::from_utf16_lossy(slice))
        } else {
            None
        }
    }
}

fn execute_expansion(job: &ExpansionJob, action_format: ActionFormatOptions) {
    if let Some(target_hwnd) = job.restore_hwnd {
        unsafe {
            let _ = AllowSetForegroundWindow(ASFW_ANY);
            let _ = SetForegroundWindow(HWND(target_hwnd as *mut _));
        }
        thread::sleep(Duration::from_millis(65));
    }

    let previous_clipboard = get_clipboard_text();
    let clip_str = previous_clipboard.as_deref().unwrap_or("");

    match &job.kind {
        JobKind::Action { steps } => {
            let output = match run_action_pipeline(steps, clip_str, action_format) {
                Ok(out) => out,
                Err(err) => err,
            };

            thread::sleep(Duration::from_millis(12));
            if job.backspaces > 0 {
                send_backspaces(job.backspaces);
                thread::sleep(Duration::from_millis(12));
            }
            if set_clipboard_text(&output) {
                thread::sleep(Duration::from_millis(20));
                send_ctrl_v();
                thread::sleep(Duration::from_millis(130));
                if let Some(old) = previous_clipboard {
                    set_clipboard_text(&old);
                }
            }
        }
        JobKind::Snippet { replacement, mode } => {
            thread::sleep(Duration::from_millis(12));
            if job.backspaces > 0 {
                send_backspaces(job.backspaces);
                thread::sleep(Duration::from_millis(12));
            }

            match mode {
                ExpandMode::PASTE => {
                    let (resolved_text, cursor_left_moves) =
                        resolve_paste_template(replacement, clip_str);
                    if set_clipboard_text(&resolved_text) {
                        thread::sleep(Duration::from_millis(20));
                        send_ctrl_v();
                        if cursor_left_moves > 0 {
                            thread::sleep(Duration::from_millis(45));
                            send_left_arrows(cursor_left_moves);
                            thread::sleep(Duration::from_millis(85));
                        } else {
                            thread::sleep(Duration::from_millis(130));
                        }
                        if let Some(old) = previous_clipboard {
                            set_clipboard_text(&old);
                        }
                    }
                }
                ExpandMode::WRITING => {
                    let resolved_text = resolve_writing_template(replacement, clip_str);
                    send_unicode_text(&resolved_text);
                }
                ExpandMode::JOIN_ROWS => {
                    let joined = join_clipboard_rows(clip_str, replacement);
                    if !joined.is_empty() && set_clipboard_text(&joined) {
                        thread::sleep(Duration::from_millis(20));
                        send_ctrl_v();
                        thread::sleep(Duration::from_millis(130));
                        if let Some(old) = previous_clipboard {
                            set_clipboard_text(&old);
                        }
                    }
                }
            }
        }
    }
}

fn make_vk_input(vk: VIRTUAL_KEY, key_up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if key_up {
                    KEYEVENTF_KEYUP
                } else {
                    Default::default()
                },
                time: 0,
                dwExtraInfo: MAGIC_EXTRA_INFO,
            },
        },
    }
}

fn make_unicode_input(code_unit: u16, key_up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(0),
                wScan: code_unit,
                dwFlags: if key_up {
                    KEYEVENTF_UNICODE | KEYEVENTF_KEYUP
                } else {
                    KEYEVENTF_UNICODE
                },
                time: 0,
                dwExtraInfo: MAGIC_EXTRA_INFO,
            },
        },
    }
}

fn send_inputs(inputs: &[INPUT]) {
    if inputs.is_empty() {
        return;
    }
    unsafe {
        SendInput(inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

fn send_backspaces(count: usize) {
    let mut inputs = Vec::with_capacity(count * 2);
    for _ in 0..count {
        inputs.push(make_vk_input(VK_BACK, false));
        inputs.push(make_vk_input(VK_BACK, true));
    }
    send_inputs(&inputs);
}

fn send_left_arrows(count: usize) {
    for _ in 0..count {
        send_inputs(&[make_vk_input(VK_LEFT, false), make_vk_input(VK_LEFT, true)]);
        thread::sleep(Duration::from_millis(1));
    }
}

fn send_ctrl_v() {
    let mut inputs = Vec::with_capacity(8);

    if is_key_down(VK_LSHIFT) {
        inputs.push(make_vk_input(VK_LSHIFT, true));
    }
    if is_key_down(VK_RSHIFT) {
        inputs.push(make_vk_input(VK_RSHIFT, true));
    }
    if is_key_down(VK_MENU) {
        inputs.push(make_vk_input(VK_MENU, true));
    }

    inputs.push(make_vk_input(VK_CONTROL, false));
    inputs.push(make_vk_input(VK_V, false));
    inputs.push(make_vk_input(VK_V, true));
    inputs.push(make_vk_input(VK_CONTROL, true));

    send_inputs(&inputs);
}

fn send_unicode_text(text: &str) {
    let mut release = Vec::new();
    if is_key_down(VK_LSHIFT) {
        release.push(make_vk_input(VK_LSHIFT, true));
    }
    if is_key_down(VK_RSHIFT) {
        release.push(make_vk_input(VK_RSHIFT, true));
    }
    if !release.is_empty() {
        send_inputs(&release);
    }

    let mut utf16_buf = [0u16; 2];
    for ch in text.chars() {
        if ch == '\r' {
            continue;
        }
        if ch == '\n' {
            send_inputs(&[
                make_vk_input(VK_RETURN, false),
                make_vk_input(VK_RETURN, true),
            ]);
        } else {
            let units = ch.encode_utf16(&mut utf16_buf);
            let mut pair = Vec::with_capacity(units.len() * 2);
            for &unit in units.iter() {
                pair.push(make_unicode_input(unit, false));
                pair.push(make_unicode_input(unit, true));
            }
            send_inputs(&pair);
        }
        thread::sleep(Duration::from_millis(2));
    }
}
