use crate::clipboard::{
    ClipboardSnapshot, clipboard_revision, read_clipboard, replace_clipboard_text,
};
use crate::model::{
    Action, ActionFormatOptions, ActionStep, AfterPasteKey, AppConfig, DelimiterKey, ExpandMode,
    MatchMode, Snippet, TriggerMode, resolve_paste_template, resolve_writing_template,
    run_action_pipeline,
};
use crate::sequence::PasteSequences;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU16, AtomicU32, Ordering};
use std::sync::{Arc, OnceLock, RwLock};
use std::thread;
use std::time::{Duration, Instant};
use unicode_properties::{GeneralCategoryGroup, UnicodeGeneralCategory};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyState, GetKeyboardLayout, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, SendInput, ToUnicodeEx, VIRTUAL_KEY,
    VK_BACK, VK_CAPITAL, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_LEFT,
    VK_LSHIFT, VK_LWIN, VK_MENU, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_RMENU, VK_RSHIFT,
    VK_RWIN, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP, VK_V,
};
use windows::Win32::UI::WindowsAndMessaging::{
    ASFW_ANY, AllowSetForegroundWindow, CallNextHookEx, DispatchMessageW, GetForegroundWindow,
    GetMessageW, GetWindowThreadProcessId, HHOOK, KBDLLHOOKSTRUCT, MSG, PostThreadMessageW,
    SetForegroundWindow, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, WH_KEYBOARD_LL,
    WM_KEYDOWN, WM_QUIT, WM_SYSKEYDOWN,
};

const MAGIC_EXTRA_INFO: usize = 0x514B_4559; // "QKEY"
const MAX_TRIGGER_CHARS: usize = 64;

#[derive(Debug)]
enum JobKind {
    Snippet {
        replacement: String,
        mode: ExpandMode,
    },
    Action(Action),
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
    delimiter_vk: AtomicU16,
    word_start_only: AtomicBool,
    global_enabled: AtomicBool,
    palette_enabled: AtomicBool,
    own_hwnd: AtomicIsize,
    palette_hwnd: AtomicIsize,
    buffer: RwLock<String>,
    last_fg_hwnd: AtomicIsize,
    job_tx: flume::Sender<ExpansionJob>,
    palette_tx: flume::Sender<(isize, Instant)>,
}

static ENGINE: OnceLock<Arc<SharedEngine>> = OnceLock::new();

pub struct EngineHandle {
    shared: Arc<SharedEngine>,
    hook_thread_id: Arc<AtomicU32>,
    palette_rx: flume::Receiver<(isize, Instant)>,
}

fn delimiter_vk(key: DelimiterKey) -> VIRTUAL_KEY {
    match key {
        DelimiterKey::Space => VK_SPACE,
        DelimiterKey::Tab => VK_TAB,
        DelimiterKey::Enter => VK_RETURN,
    }
}

impl SharedEngine {
    fn new(
        config: &AppConfig,
        job_tx: flume::Sender<ExpansionJob>,
        palette_tx: flume::Sender<(isize, Instant)>,
    ) -> Self {
        Self {
            snippets: RwLock::new(config.snippets.clone()),
            actions: RwLock::new(config.actions.clone()),
            action_format: RwLock::new(config.action_format),
            delimiter_vk: AtomicU16::new(delimiter_vk(config.delimiter_key).0),
            word_start_only: AtomicBool::new(config.match_mode == MatchMode::WordStart),
            global_enabled: AtomicBool::new(config.global_enabled),
            palette_enabled: AtomicBool::new(config.palette_enabled),
            own_hwnd: AtomicIsize::new(0),
            palette_hwnd: AtomicIsize::new(0),
            buffer: RwLock::new(String::new()),
            last_fg_hwnd: AtomicIsize::new(0),
            job_tx,
            palette_tx,
        }
    }
}

impl EngineHandle {
    pub fn start(config: &AppConfig) -> Self {
        let (job_tx, job_rx) = flume::unbounded::<ExpansionJob>();
        let (palette_tx, palette_rx) = flume::unbounded();
        let shared = Arc::new(SharedEngine::new(config, job_tx, palette_tx));
        let _ = ENGINE.set(shared.clone());

        let worker_shared = shared.clone();
        thread::Builder::new()
            .name("unir-worker".into())
            .spawn(move || {
                let mut sequences = PasteSequences::default();
                while let Ok(job) = job_rx.recv() {
                    let opts = worker_shared
                        .action_format
                        .read()
                        .map(|g| *g)
                        .unwrap_or_default();
                    execute_expansion(&job, opts, &mut sequences);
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

    pub fn palette_receiver(&self) -> flume::Receiver<(isize, Instant)> {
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

    pub fn set_match_mode(&self, mode: MatchMode) {
        self.shared
            .word_start_only
            .store(mode == MatchMode::WordStart, Ordering::SeqCst);
        self.clear_buffer();
    }

    pub fn set_delimiter_key(&self, key: DelimiterKey) {
        self.shared
            .delimiter_vk
            .store(delimiter_vk(key).0, Ordering::SeqCst);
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
            kind: JobKind::Action(action),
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
                kind: JobKind::Action(a),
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
        let _ = engine.palette_tx.send((fg_raw, Instant::now()));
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
        return handle_delimiter(
            engine,
            vk_key,
            shift_down || ctrl_down || alt_down || win_down,
        );
    }

    let Some(typed) = vk_to_unicode(vk, scan, fg, ctrl_down, alt_down, ralt_down) else {
        return false;
    };

    handle_typed_text(engine, &typed)
}

fn handle_typed_text(engine: &SharedEngine, typed: &str) -> bool {
    if typed.is_empty() || typed.chars().all(|c| c.is_control()) {
        return false;
    }

    let matched = {
        let Ok(mut buf) = engine.buffer.write() else {
            return false;
        };
        buf.push_str(typed);
        // Keep the character before even the longest supported trigger.
        trim_buffer(&mut buf, MAX_TRIGGER_CHARS + 1);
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

fn handle_delimiter(engine: &SharedEngine, key: VIRTUAL_KEY, modified: bool) -> bool {
    // All three keys end the typed token. Only the configured plain key can consume it.
    let Ok(mut buffer) = engine.buffer.write() else {
        return false;
    };
    let matched = if !modified && key.0 == engine.delimiter_vk.load(Ordering::SeqCst) {
        find_matching_trigger(engine, &buffer, TriggerMode::OnDelimiter)
    } else {
        None
    };
    buffer.clear();
    drop(buffer);

    let Some(matched) = matched else {
        return false;
    };
    let backspaces = matched.trigger().chars().count();
    engine.job_tx.send(matched.into_job(backspaces)).is_ok()
}

fn is_word_char(ch: char) -> bool {
    // Include combining marks so a decomposed accent does not create a boundary.
    ch == '_'
        || matches!(
            ch.general_category_group(),
            GeneralCategoryGroup::Letter
                | GeneralCategoryGroup::Number
                | GeneralCategoryGroup::Mark
        )
}

fn matches_trigger(buffer: &str, trigger: &str, word_start_only: bool) -> bool {
    let Some(prefix) = buffer.strip_suffix(trigger) else {
        return false;
    };
    if prefix.is_empty() {
        return buffer.chars().count() <= MAX_TRIGGER_CHARS;
    }
    // A leading symbol such as ';' is already an explicit activation marker.
    !word_start_only || !trigger.starts_with(is_word_char) || !prefix.ends_with(is_word_char)
}

fn find_matching_trigger(
    engine: &SharedEngine,
    buffer: &str,
    trigger_mode: TriggerMode,
) -> Option<MatchedTrigger> {
    let mut best: Option<MatchedTrigger> = None;
    let word_start_only = engine.word_start_only.load(Ordering::SeqCst);

    if let Ok(snippets) = engine.snippets.read() {
        for snippet in snippets.iter() {
            if !snippet.enabled
                || snippet.trigger.is_empty()
                || snippet.trigger_mode != trigger_mode
            {
                continue;
            }
            if matches_trigger(buffer, &snippet.trigger, word_start_only) {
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
            if matches_trigger(buffer, &action.trigger, word_start_only) {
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

type Sequences = PasteSequences<(Vec<ActionStep>, ActionFormatOptions)>;

fn execute_expansion(
    job: &ExpansionJob,
    action_format: ActionFormatOptions,
    sequences: &mut Sequences,
) {
    if let Some(target_hwnd) = job.restore_hwnd {
        unsafe {
            let _ = AllowSetForegroundWindow(ASFW_ANY);
            let _ = SetForegroundWindow(HWND(target_hwnd as *mut _));
        }
        thread::sleep(Duration::from_millis(65));
    }

    let Some(clipboard) = read_clipboard() else {
        return;
    };
    sequences.observe(clipboard.revision);
    let clip_str = clipboard.text.as_deref().unwrap_or("");

    thread::sleep(Duration::from_millis(12));
    if job.backspaces > 0 {
        send_backspaces(job.backspaces);
        thread::sleep(Duration::from_millis(12));
    }

    let mut restored = None;
    let mut paste = |text: &str, cursor_moves, key| {
        let (sent, revision) = paste_text(&clipboard, text, cursor_moves, key);
        restored = revision;
        sent
    };
    match &job.kind {
        JobKind::Action(action) if action.steps.last() == Some(&ActionStep::PASTE_ONE_BY_ONE) => {
            let options = action_format.paste_one_by_one;
            // Only transforms affect cached rows. Changing the key must not reset progress.
            let transforms = ActionFormatOptions {
                paste_one_by_one: Default::default(),
                ..action_format
            };
            let pipeline = (action.steps.clone(), transforms);
            if let Ok(sequence) = sequences.prepare(&action.id, pipeline, || {
                run_action_pipeline(&action.steps, clip_str, transforms)
            }) {
                sequence.paste(options.cycle, |row| paste(row, 0, options.after_paste));
            }
        }
        JobKind::Action(action) => {
            let output = run_action_pipeline(&action.steps, clip_str, action_format)
                .unwrap_or_else(|err| err);
            paste(&output, 0, AfterPasteKey::None);
        }
        JobKind::Snippet { replacement, mode } => match mode {
            ExpandMode::PASTE => {
                let (text, moves) = resolve_paste_template(replacement, clip_str);
                paste(&text, moves, AfterPasteKey::None);
            }
            ExpandMode::WRITING => {
                send_unicode_text(&resolve_writing_template(replacement, clip_str));
            }
        },
    }
    if let Some(revision) = restored {
        sequences.restored(revision);
    }
}

fn paste_text(
    clipboard: &ClipboardSnapshot,
    text: &str,
    cursor_moves: usize,
    key: AfterPasteKey,
) -> (bool, Option<u32>) {
    let Some(temporary) = replace_clipboard_text(clipboard.revision, text) else {
        return (false, None);
    };
    thread::sleep(Duration::from_millis(20));
    if clipboard_revision() != temporary {
        return (false, None);
    }
    let sent = send_ctrl_v(key);
    if sent && cursor_moves > 0 {
        thread::sleep(Duration::from_millis(45));
        send_left_arrows(cursor_moves);
        thread::sleep(Duration::from_millis(85));
    } else {
        thread::sleep(Duration::from_millis(130));
    }
    let restored = clipboard
        .text
        .as_deref()
        .and_then(|old| replace_clipboard_text(temporary, old));
    (sent, restored)
}

fn make_vk_input(vk: VIRTUAL_KEY, key_up: bool) -> INPUT {
    let mut flags = if key_up {
        KEYEVENTF_KEYUP
    } else {
        Default::default()
    };
    if vk == VK_DOWN {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: flags,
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

fn send_inputs(inputs: &[INPUT]) -> bool {
    if inputs.is_empty() {
        return false;
    }
    unsafe { SendInput(inputs, std::mem::size_of::<INPUT>() as i32) as usize == inputs.len() }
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

fn send_ctrl_v(key: AfterPasteKey) -> bool {
    let mut inputs = Vec::with_capacity(9);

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

    // Keep the optional key in the same input batch, after Ctrl has been released.
    let vk = match key {
        AfterPasteKey::None => return send_inputs(&inputs),
        AfterPasteKey::Enter => VK_RETURN,
        AfterPasteKey::Tab => VK_TAB,
        AfterPasteKey::Down => VK_DOWN,
    };
    inputs.push(make_vk_input(vk, false));
    inputs.push(make_vk_input(vk, true));
    send_inputs(&inputs)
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

#[cfg(test)]
mod trigger_tests {
    use super::*;

    // Exercise the same matching and dispatch path without installing a keyboard hook.
    fn fixture() -> (EngineHandle, flume::Receiver<ExpansionJob>) {
        let mut config = AppConfig::default();
        config.snippets.push(Snippet::new(
            ";sn",
            "texto",
            ExpandMode::PASTE,
            TriggerMode::OnDelimiter,
        ));
        config.snippets.push(Snippet::new(
            ";now",
            "texto",
            ExpandMode::PASTE,
            TriggerMode::Immediate,
        ));
        config.actions.push(Action::new(
            ";do",
            vec![ActionStep::SORT_LINES],
            TriggerMode::OnDelimiter,
        ));
        let (job_tx, job_rx) = flume::unbounded();
        let (palette_tx, palette_rx) = flume::unbounded();
        let engine = EngineHandle {
            shared: Arc::new(SharedEngine::new(&config, job_tx, palette_tx)),
            hook_thread_id: Arc::new(AtomicU32::new(0)),
            palette_rx,
        };
        (engine, job_rx)
    }

    #[test]
    fn word_boundaries_cover_unicode_digits_and_underscores() {
        for (text, trigger) in [
            ("Enl", "nl"),
            ("onl", "nl"),
            ("123nl", "nl"),
            ("usuario_nl", "nl"),
            ("mañana", "ana"),
            ("man\u{303}ana", "ana"),
            ("árb", "rb"),
            ("avión", "n"),
            ("漢nl", "nl"),
            ("x_abc", "_abc"),
            ("x123", "123"),
        ] {
            assert!(!matches_trigger(text, trigger, true), "{text} / {trigger}");
            assert!(matches_trigger(text, trigger, false), "{text} / {trigger}");
        }
        for (text, trigger) in [
            ("nl", "nl"),
            ("Hola nl", "nl"),
            ("(nl", "nl"),
            (";nl", "nl"),
            ("Hola;nl", ";nl"),
            ("abc#json", "#json"),
            ("Usuario:fecha", ":fecha"),
            ("x/firma", "/firma"),
            ("x!correo", "!correo"),
        ] {
            assert!(matches_trigger(text, trigger, true), "{text} / {trigger}");
        }
    }

    #[test]
    fn immediate_snippets_respect_word_start_and_live_mode_changes() {
        let (engine, jobs) = fixture();
        engine.update_snippets(vec![Snippet::new(
            "nl",
            "texto",
            ExpandMode::PASTE,
            TriggerMode::Immediate,
        )]);
        for ch in "Enlistar".chars() {
            assert!(!handle_typed_text(&engine.shared, &ch.to_string()));
        }
        assert!(jobs.is_empty());
        assert!(!handle_delimiter(&engine.shared, VK_SPACE, false));
        assert!(!handle_typed_text(&engine.shared, "n"));
        assert!(handle_typed_text(&engine.shared, "l"));
        let job = jobs.try_recv().unwrap();
        assert_eq!(job.backspaces, 1);
        assert!(matches!(job.kind, JobKind::Snippet { .. }));

        assert!(!handle_typed_text(&engine.shared, "En"));
        engine.set_match_mode(MatchMode::Anywhere);
        assert!(engine.shared.buffer.read().unwrap().is_empty());
        assert!(!handle_typed_text(&engine.shared, "En"));
        assert!(handle_typed_text(&engine.shared, "l"));
        assert!(jobs.try_recv().is_ok());
    }

    #[test]
    fn both_trigger_types_share_the_rule_and_longest_valid_match_wins() {
        let (engine, jobs) = fixture();
        for mode in [TriggerMode::Immediate, TriggerMode::OnDelimiter] {
            engine.update_snippets(vec![Snippet::new("nl", "texto", ExpandMode::PASTE, mode)]);
            engine.update_actions(vec![
                Action::new("ana", vec![ActionStep::SORT_LINES], mode),
                Action::new(";nl", vec![ActionStep::SORT_LINES], mode),
            ]);
            for (text, should_match) in [
                ("Enl", false),
                ("mañana", false),
                ("Hola;nl", true),
                ("ana", true),
            ] {
                let immediate = handle_typed_text(&engine.shared, text);
                let delimited = handle_delimiter(&engine.shared, VK_TAB, false);
                assert_eq!(immediate, should_match && mode == TriggerMode::Immediate);
                assert_eq!(delimited, should_match && mode == TriggerMode::OnDelimiter);
                if should_match {
                    let JobKind::Action(action) = jobs.try_recv().unwrap().kind else {
                        panic!("expected the full action trigger for {text}");
                    };
                    assert_eq!(
                        action.trigger,
                        if text == "Hola;nl" { ";nl" } else { "ana" }
                    );
                }
                assert!(jobs.is_empty());
            }
        }
    }

    #[test]
    fn long_words_retain_context_for_max_length_triggers() {
        let (engine, jobs) = fixture();
        let trigger = "ñ".repeat(MAX_TRIGGER_CHARS);
        engine.update_snippets(vec![Snippet::new(
            &trigger,
            "texto",
            ExpandMode::PASTE,
            TriggerMode::Immediate,
        )]);
        assert!(!handle_typed_text(
            &engine.shared,
            &format!("prefijo{trigger}")
        ));
        assert!(jobs.is_empty());
        assert!(handle_typed_text(&engine.shared, &format!(";{trigger}")));
    }

    #[test]
    fn only_the_selected_key_dispatches_snippets_and_actions() {
        let (engine, jobs) = fixture();
        let shared = &engine.shared;
        assert_eq!(shared.delimiter_vk.load(Ordering::SeqCst), VK_TAB.0);
        for (choice, expected) in [
            (DelimiterKey::Space, VK_SPACE),
            (DelimiterKey::Tab, VK_TAB),
            (DelimiterKey::Enter, VK_RETURN),
        ] {
            engine.set_delimiter_key(choice);
            for trigger in [";sn", ";do"] {
                for vk in [VK_SPACE, VK_TAB, VK_RETURN] {
                    *shared.buffer.write().unwrap() = trigger.into();
                    assert_eq!(handle_delimiter(shared, vk, false), vk == expected);
                    assert!(shared.buffer.read().unwrap().is_empty());
                    if vk == expected {
                        let job = jobs.try_recv().unwrap();
                        assert_eq!(job.backspaces, trigger.len());
                        assert!(matches!(
                            (trigger, job.kind),
                            (";sn", JobKind::Snippet { .. }) | (";do", JobKind::Action(_))
                        ));
                    }
                    assert!(jobs.is_empty());
                }
            }
        }
    }

    #[test]
    fn unrelated_keys_and_stale_triggers_pass_through() {
        let (engine, jobs) = fixture();
        let shared = &engine.shared;
        for (token, key, modified) in [
            (";sn", VK_SPACE, false),
            (";do", VK_TAB, true),
            ("other", VK_TAB, false),
            (";now", VK_TAB, false),
        ] {
            *shared.buffer.write().unwrap() = token.into();
            assert!(!handle_delimiter(shared, key, modified));
            assert!(!handle_delimiter(shared, VK_TAB, false));
        }
        *shared.buffer.write().unwrap() = ";sn".into();
        engine.set_delimiter_key(DelimiterKey::Enter);
        assert!(!handle_delimiter(shared, VK_RETURN, false));
        assert!(find_matching_trigger(shared, ";now", TriggerMode::Immediate).is_some());
        assert!(jobs.is_empty());
    }
}
