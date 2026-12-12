#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod autostart;
mod clipboard;
mod engine;
mod model;
mod palette;
mod scrollbar;
mod text_input;
mod theme;
mod tray;

use std::fs;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gpui::{
    App, Application, Bounds, ClipboardItem, Context, Entity, Focusable, FontWeight, Image,
    ImageFormat, InteractiveElement, IntoElement, ParentElement, Render, Rgba, SharedString,
    StatefulInteractiveElement, Styled, TitlebarOptions, UniformListScrollHandle, Window,
    WindowBackgroundAppearance, WindowBounds, WindowControlArea, WindowHandle, WindowOptions,
    deferred, div, img, point, prelude::*, px, rgb, size, uniform_list,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::engine::EngineHandle;
use crate::model::{
    Action, ActionStep, AppConfig, ExpandMode, Snippet, TriggerMode, parse_ohana_settings_json,
    run_action_pipeline,
};
use crate::palette::{PaletteView, bind_palette_keys};
use crate::scrollbar::{FluentScrollState, fluent_scrollbar_overlay};
use crate::text_input::{TextInput, bind_text_input_keys};
use crate::theme::{
    FluentTheme, ThemePreference, get_theme_preference, is_transparency_enabled,
    set_theme_preference, set_transparency_enabled,
};
use crate::tray::{
    TrayCommand, TrayHandle, acquire_single_instance_or_wake, apply_window_icon,
    configure_palette_window, hide_window, show_and_focus_window,
};

const APP_ICON_48_PNG: &[u8] = include_bytes!("../assets/app_icon_48.png");
const APP_ICON_64_PNG: &[u8] = include_bytes!("../assets/app_icon_64.png");
const APP_ICON_128_PNG: &[u8] = include_bytes!("../assets/app_icon_128.png");
const APP_VERSION: &str = "2026.12.08.2";

#[derive(Clone)]
struct AppIcons {
    /// 48x48 (2x HiDPI for 22-24px Top Nav Bar & Floating Quick Palette)
    sm: Arc<Image>,
    /// 64x64 (2x HiDPI for 28px Left Navigation Rail)
    md: Arc<Image>,
    /// 128x128 (2x HiDPI for 56px Acerca Hero Identity Card)
    lg: Arc<Image>,
}

impl AppIcons {
    fn load() -> Self {
        Self {
            sm: Arc::new(Image::from_bytes(ImageFormat::Png, APP_ICON_48_PNG.to_vec())),
            md: Arc::new(Image::from_bytes(ImageFormat::Png, APP_ICON_64_PNG.to_vec())),
            lg: Arc::new(Image::from_bytes(
                ImageFormat::Png,
                APP_ICON_128_PNG.to_vec(),
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActivePage {
    Snippets,
    Actions,
    Settings,
    About,
}

#[derive(Debug, Clone, Copy)]
enum PageTransition {
    Idle,
    /// First frame after tab switch: mounts and shapes the new page before starting the clock
    Pending,
    /// Smoothly animating upward into place
    Running(Instant),
}

#[derive(Debug, Clone, Copy)]
struct ResponsiveLayout {
    /// Window width < 840px: NavigationView moves from Left Rail to Top Bar
    top_nav: bool,
    /// Window width < 700px: Snippets list stacks vertically above the editor
    stack_snippets: bool,
    /// Window width < 580px: Controls, radios, and SettingsCard actions stack vertically
    narrow_controls: bool,
    /// Adaptive page padding
    page_pad: f32,
    /// Adaptive sidebar snippet list width in 2-column mode
    list_width: f32,
    /// Adaptive stacked snippet list height when stacked vertically
    stacked_list_height: f32,
}

impl ResponsiveLayout {
    fn from_window(window: &Window) -> Self {
        let vp = window.viewport_size();
        let w = f32::from(vp.width);
        let h = f32::from(vp.height);

        let top_nav = w < 840.0;
        let stack_snippets = w < 700.0;
        let narrow_controls = w < 580.0;

        let page_pad = if w < 580.0 {
            12.0
        } else if w < 840.0 {
            16.0
        } else {
            22.0
        };

        let list_width = if w >= 1120.0 {
            290.0
        } else if w >= 940.0 {
            260.0
        } else {
            225.0
        };

        let stacked_list_height = if h < 560.0 { 125.0 } else { 155.0 };

        Self {
            top_nav,
            stack_snippets,
            narrow_controls,
            page_pad,
            list_width,
            stacked_list_height,
        }
    }
}

struct UnirApp {
    config: AppConfig,
    engine: Arc<EngineHandle>,
    tray: Arc<TrayHandle>,
    allow_quit: Arc<AtomicBool>,
    own_hwnd: isize,
    autostart_enabled: bool,
    app_icons: AppIcons,
    palette_window: WindowHandle<PaletteView>,

    active_page: ActivePage,
    page_transition: PageTransition,

    selected_id: Option<String>,
    search_input: Entity<TextInput>,
    trigger_input: Entity<TextInput>,
    replacement_input: Entity<TextInput>,

    selected_action_id: Option<String>,
    action_search_input: Entity<TextInput>,
    action_trigger_input: Entity<TextInput>,
    draft_action_steps: Vec<ActionStep>,
    draft_action_trigger_mode: TriggerMode,
    draft_action_enabled: bool,
    step_dropdown_open: bool,

    sql_in_list_max_input: Entity<TextInput>,
    to_line_max_input: Entity<TextInput>,

    draft_mode: ExpandMode,
    draft_trigger_mode: TriggerMode,
    draft_enabled: bool,
    mode_dropdown_open: bool,
    confirm_quit_open: bool,

    feedback: Option<(String, bool)>,
    action_feedback: Option<(String, bool)>,
    settings_feedback: Option<(String, bool)>,

    list_scroll_handle: UniformListScrollHandle,
    list_scroll: FluentScrollState,
    editor_scroll: FluentScrollState,
    action_list_scroll: FluentScrollState,
    action_editor_scroll: FluentScrollState,
    settings_page_scroll: FluentScrollState,
}

impl UnirApp {
    fn new(
        config: AppConfig,
        engine: Arc<EngineHandle>,
        tray: Arc<TrayHandle>,
        allow_quit: Arc<AtomicBool>,
        own_hwnd: isize,
        app_icons: AppIcons,
        palette_window: WindowHandle<PaletteView>,
        cx: &mut Context<Self>,
    ) -> Self {
        let search_input =
            cx.new(|cx| TextInput::new("input-search-snippets", "Buscar atajo o texto...", cx));
        cx.observe(&search_input, |this, _, cx| {
            this.list_scroll.handle.set_offset(point(px(0.0), px(0.0)));
            cx.notify();
        })
        .detach();

        let trigger_input = cx.new(|cx| {
            TextInput::new("input-trigger", "Ej: ;firma", cx).with_monospace()
        });
        let replacement_input = cx.new(|cx| {
            TextInput::new_multiline(
                "input-replacement",
                "Escribe el texto a insertar...",
                124.0,
                cx,
            )
        });
        let action_search_input =
            cx.new(|cx| TextInput::new("input-search-actions", "Buscar acción o paso...", cx));
        cx.observe(&action_search_input, |_, _, cx| cx.notify())
            .detach();

        let action_trigger_input = cx.new(|cx| {
            TextInput::new("input-action-trigger", "Ej: jeson", cx).with_monospace()
        });

        let initial_sql_max = if config.action_format.sql_in_list_max_chars == 0 {
            String::new()
        } else {
            config.action_format.sql_in_list_max_chars.to_string()
        };
        let sql_in_list_max_input = cx.new(|cx| {
            let mut input =
                TextInput::new("input-sql-max-chars", "0 (sin límite)", cx).with_monospace();
            input.set_text(initial_sql_max, cx);
            input
        });
        cx.observe(&sql_in_list_max_input, |this, input, cx| {
            let raw = input.read(cx).text();
            let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).take(6).collect();
            if digits != raw {
                let clean = digits.clone();
                input.update(cx, |inp, cx| inp.set_text(clean, cx));
            }
            let val = digits.parse::<usize>().unwrap_or(0);
            if this.config.action_format.sql_in_list_max_chars != val {
                this.config.action_format.sql_in_list_max_chars = val;
                this.engine.update_action_format(this.config.action_format);
                let _ = this.config.save();
            }
            cx.notify();
        })
        .detach();

        let initial_to_line_max = if config.action_format.to_line_max_chars == 0 {
            String::new()
        } else {
            config.action_format.to_line_max_chars.to_string()
        };
        let to_line_max_input = cx.new(|cx| {
            let mut input =
                TextInput::new("input-toline-max-chars", "0 (sin límite)", cx).with_monospace();
            input.set_text(initial_to_line_max, cx);
            input
        });
        cx.observe(&to_line_max_input, |this, input, cx| {
            let raw = input.read(cx).text();
            let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).take(6).collect();
            if digits != raw {
                let clean = digits.clone();
                input.update(cx, |inp, cx| inp.set_text(clean, cx));
            }
            let val = digits.parse::<usize>().unwrap_or(0);
            if this.config.action_format.to_line_max_chars != val {
                this.config.action_format.to_line_max_chars = val;
                this.engine.update_action_format(this.config.action_format);
                let _ = this.config.save();
            }
            cx.notify();
        })
        .detach();

        let autostart_enabled = autostart::is_autostart_enabled();
        let list_scroll_handle = UniformListScrollHandle::new();
        let list_scroll =
            FluentScrollState::from_handle(list_scroll_handle.0.borrow().base_handle.clone());

        let mut app = Self {
            config,
            engine,
            tray,
            allow_quit,
            own_hwnd,
            autostart_enabled,
            app_icons,
            palette_window,
            active_page: ActivePage::Snippets,
            page_transition: PageTransition::Idle,
            selected_id: None,
            search_input,
            trigger_input,
            replacement_input,
            selected_action_id: None,
            action_search_input,
            action_trigger_input,
            draft_action_steps: Vec::new(),
            draft_action_trigger_mode: TriggerMode::Immediate,
            draft_action_enabled: true,
            step_dropdown_open: false,
            sql_in_list_max_input,
            to_line_max_input,
            draft_mode: ExpandMode::PASTE,
            draft_trigger_mode: TriggerMode::Immediate,
            draft_enabled: true,
            mode_dropdown_open: false,
            confirm_quit_open: false,
            feedback: None,
            action_feedback: None,
            settings_feedback: None,
            list_scroll_handle,
            list_scroll,
            editor_scroll: FluentScrollState::new(),
            action_list_scroll: FluentScrollState::new(),
            action_editor_scroll: FluentScrollState::new(),
            settings_page_scroll: FluentScrollState::new(),
        };

        if let Some(first_id) = app.config.snippets.first().map(|s| s.id.clone()) {
            app.select_snippet(&first_id, cx);
        }
        if let Some(first_action_id) = app.config.actions.first().map(|a| a.id.clone()) {
            app.select_action(&first_action_id, cx);
        }

        let tray_rx = app.tray.receiver();
        cx.spawn(async move |this, cx| {
            while let Ok(cmd) = tray_rx.recv_async().await {
                let _ = this.update(cx, |app, cx| match cmd {
                    TrayCommand::ShowWindow => {
                        show_and_focus_window(app.own_hwnd);
                        cx.activate(true);
                        cx.notify();
                    }
                    TrayCommand::ToggleEnabled => {
                        app.toggle_global_enabled(cx);
                    }
                    TrayCommand::Quit => {
                        app.quit_completely(cx);
                    }
                });
            }
        })
        .detach();

        // Listen to global Ctrl + Alt + Space triggers for the Floating Quick Palette
        let palette_rx = app.engine.palette_receiver();
        let palette_handle = app.palette_window;
        cx.spawn(async move |_this, cx| {
            while let Ok(prev_fg_hwnd) = palette_rx.recv_async().await {
                let _ = palette_handle.update(cx, |view, window, cx| {
                    view.open_or_toggle(prev_fg_hwnd, window, cx);
                });
            }
        })
        .detach();

        app
    }

    fn select_snippet(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(snippet) = self.config.snippets.iter().find(|s| s.id == id).cloned() {
            self.selected_id = Some(snippet.id);
            self.draft_mode = snippet.mode;
            self.draft_trigger_mode = snippet.trigger_mode;
            self.draft_enabled = snippet.enabled;
            self.mode_dropdown_open = false;
            self.trigger_input
                .update(cx, |input, cx| input.set_text(snippet.trigger, cx));
            self.replacement_input
                .update(cx, |input, cx| input.set_text(snippet.replacement, cx));
            self.feedback = None;
            cx.notify();
        }
    }

    fn start_new_snippet(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.selected_id = None;
        self.draft_mode = ExpandMode::PASTE;
        self.draft_trigger_mode = TriggerMode::Immediate;
        self.draft_enabled = true;
        self.mode_dropdown_open = false;
        self.trigger_input
            .update(cx, |input, cx| input.set_text("", cx));
        self.replacement_input
            .update(cx, |input, cx| input.set_text("", cx));
        self.feedback = None;
        let handle = self.trigger_input.read(cx).focus_handle(cx);
        window.focus(&handle);
        cx.notify();
    }

    fn save_current_snippet(&mut self, cx: &mut Context<Self>) {
        let trigger = self.trigger_input.read(cx).text().trim().to_string();
        let replacement = self.replacement_input.read(cx).text();

        if trigger.is_empty() {
            self.feedback = Some(("Escribe un atajo antes de guardar.".into(), true));
            cx.notify();
            return;
        }
        if trigger.chars().any(|c| c.is_whitespace()) {
            self.feedback = Some((
                "El atajo no puede contener espacios. Usa activación por delimitador si deseas dispararlo con Espacio.".into(),
                true,
            ));
            cx.notify();
            return;
        }
        if self.draft_mode.requires_value() && replacement.is_empty() {
            self.feedback = Some((
                format!(
                    "El modo {} requiere un texto a insertar.",
                    self.draft_mode.code_name()
                ),
                true,
            ));
            cx.notify();
            return;
        }

        let duplicate = self.config.snippets.iter().any(|s| {
            s.trigger == trigger && self.selected_id.as_deref() != Some(s.id.as_str())
        });
        if duplicate {
            self.feedback = Some((format!("Ya existe otro atajo con '{trigger}'."), true));
            cx.notify();
            return;
        }
        if self.config.actions.iter().any(|a| a.trigger == trigger) {
            self.feedback = Some((
                format!("Ya existe una acción con el atajo '{trigger}'."),
                true,
            ));
            cx.notify();
            return;
        }

        if let Some(selected_id) = self.selected_id.clone() {
            if let Some(existing) = self
                .config
                .snippets
                .iter_mut()
                .find(|s| s.id == selected_id)
            {
                existing.trigger = trigger.clone();
                existing.replacement = replacement;
                existing.mode = self.draft_mode;
                existing.trigger_mode = self.draft_trigger_mode;
                existing.enabled = self.draft_enabled;
            }
            self.feedback = Some((format!("Atajo '{trigger}' guardado."), false));
        } else {
            let mut new_snippet = Snippet::new(
                trigger.clone(),
                replacement,
                self.draft_mode,
                self.draft_trigger_mode,
            );
            new_snippet.enabled = self.draft_enabled;
            let new_id = new_snippet.id.clone();
            self.config.snippets.push(new_snippet);
            self.selected_id = Some(new_id);
            self.feedback = Some((format!("Atajo '{trigger}' creado y activo."), false));
        }

        self.mode_dropdown_open = false;
        self.sync_and_persist(cx);
        cx.notify();
    }

    fn delete_selected_snippet(&mut self, cx: &mut Context<Self>) {
        let Some(selected_id) = self.selected_id.take() else {
            return;
        };

        self.config.snippets.retain(|s| s.id != selected_id);
        self.sync_and_persist(cx);

        if let Some(first_id) = self.config.snippets.first().map(|s| s.id.clone()) {
            self.select_snippet(&first_id, cx);
        } else {
            self.trigger_input
                .update(cx, |input, cx| input.set_text("", cx));
            self.replacement_input
                .update(cx, |input, cx| input.set_text("", cx));
        }

        self.feedback = Some(("Atajo eliminado correctamente.".into(), false));
        cx.notify();
    }

    fn insert_token_into_replacement(
        &mut self,
        token: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.replacement_input
            .update(cx, |input, cx| input.insert_text(token, cx));
        let handle = self.replacement_input.read(cx).focus_handle(cx);
        window.focus(&handle);
        cx.notify();
    }

    fn select_action(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(action) = self.config.actions.iter().find(|a| a.id == id).cloned() {
            self.selected_action_id = Some(action.id);
            self.draft_action_steps = action.steps;
            self.draft_action_trigger_mode = action.trigger_mode;
            self.draft_action_enabled = action.enabled;
            self.step_dropdown_open = false;
            self.action_trigger_input
                .update(cx, |input, cx| input.set_text(action.trigger, cx));
            self.action_feedback = None;
            cx.notify();
        }
    }

    fn start_new_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.selected_action_id = None;
        self.draft_action_steps = Vec::new();
        self.draft_action_trigger_mode = TriggerMode::Immediate;
        self.draft_action_enabled = true;
        self.step_dropdown_open = false;
        self.action_trigger_input
            .update(cx, |input, cx| input.set_text("", cx));
        self.action_feedback = None;
        let handle = self.action_trigger_input.read(cx).focus_handle(cx);
        window.focus(&handle);
        cx.notify();
    }

    fn add_draft_step(&mut self, step: ActionStep, cx: &mut Context<Self>) {
        self.draft_action_steps.push(step);
        self.step_dropdown_open = false;
        self.action_feedback = None;
        cx.notify();
    }

    fn remove_draft_step(&mut self, idx: usize, cx: &mut Context<Self>) {
        if idx < self.draft_action_steps.len() {
            self.draft_action_steps.remove(idx);
            self.action_feedback = None;
            cx.notify();
        }
    }

    fn move_draft_step_up(&mut self, idx: usize, cx: &mut Context<Self>) {
        if idx > 0 && idx < self.draft_action_steps.len() {
            self.draft_action_steps.swap(idx - 1, idx);
            cx.notify();
        }
    }

    fn move_draft_step_down(&mut self, idx: usize, cx: &mut Context<Self>) {
        if idx + 1 < self.draft_action_steps.len() {
            self.draft_action_steps.swap(idx, idx + 1);
            cx.notify();
        }
    }

    fn save_current_action(&mut self, cx: &mut Context<Self>) {
        let trigger = self.action_trigger_input.read(cx).text().trim().to_string();

        if trigger.is_empty() {
            self.action_feedback = Some(("Escribe un atajo antes de guardar.".into(), true));
            cx.notify();
            return;
        }
        if trigger.chars().any(|c| c.is_whitespace()) {
            self.action_feedback = Some((
                "El atajo no puede contener espacios. Usa activación por delimitador si deseas dispararlo con Espacio.".into(),
                true,
            ));
            cx.notify();
            return;
        }
        if self.draft_action_steps.is_empty() {
            self.action_feedback = Some((
                "Agrega al menos un paso antes de guardar.".into(),
                true,
            ));
            cx.notify();
            return;
        }

        let duplicate_action = self.config.actions.iter().any(|a| {
            a.trigger == trigger && self.selected_action_id.as_deref() != Some(a.id.as_str())
        });
        if duplicate_action {
            self.action_feedback = Some((format!("Ya existe otra acción con '{trigger}'."), true));
            cx.notify();
            return;
        }
        if self.config.snippets.iter().any(|s| s.trigger == trigger) {
            self.action_feedback = Some((
                format!("Ya existe un atajo de texto con '{trigger}'."),
                true,
            ));
            cx.notify();
            return;
        }

        if let Some(selected_id) = self.selected_action_id.clone() {
            if let Some(existing) = self
                .config
                .actions
                .iter_mut()
                .find(|a| a.id == selected_id)
            {
                existing.trigger = trigger.clone();
                existing.steps = self.draft_action_steps.clone();
                existing.trigger_mode = self.draft_action_trigger_mode;
                existing.enabled = self.draft_action_enabled;
            }
            self.action_feedback = Some((format!("Acción '{trigger}' guardada."), false));
        } else {
            let mut new_action = Action::new(
                trigger.clone(),
                self.draft_action_steps.clone(),
                self.draft_action_trigger_mode,
            );
            new_action.enabled = self.draft_action_enabled;
            let new_id = new_action.id.clone();
            self.config.actions.push(new_action);
            self.selected_action_id = Some(new_id);
            self.action_feedback = Some((format!("Acción '{trigger}' creada y activa."), false));
        }

        self.step_dropdown_open = false;
        self.sync_and_persist(cx);
        cx.notify();
    }

    fn delete_selected_action(&mut self, cx: &mut Context<Self>) {
        let Some(selected_id) = self.selected_action_id.take() else {
            return;
        };

        self.config.actions.retain(|a| a.id != selected_id);
        self.sync_and_persist(cx);

        if let Some(first_id) = self.config.actions.first().map(|a| a.id.clone()) {
            self.select_action(&first_id, cx);
        } else {
            self.draft_action_steps.clear();
            self.action_trigger_input
                .update(cx, |input, cx| input.set_text("", cx));
        }

        self.action_feedback = Some(("Acción eliminada correctamente.".into(), false));
        cx.notify();
    }

    fn open_settings_folder(&mut self, cx: &mut Context<Self>) {
        let dir = AppConfig::settings_dir();
        if fs::create_dir_all(&dir).is_err() {
            self.settings_feedback =
                Some(("No se pudo preparar la carpeta de configuración.".into(), true));
            cx.notify();
            return;
        }
        if !AppConfig::settings_path().exists() {
            let _ = self.config.save();
        }
        match Command::new("explorer").arg(&dir).spawn() {
            Ok(_) => {
                self.settings_feedback = Some(("Carpeta de configuración abierta.".into(), false));
            }
            Err(_) => {
                self.settings_feedback =
                    Some(("No se pudo abrir la carpeta de configuración.".into(), true));
            }
        }
        cx.notify();
    }

    fn load_ohana_config(&mut self, cx: &mut Context<Self>) {
        let ohana_path = AppConfig::ohana_settings_path();
        let Ok(raw) = fs::read_to_string(&ohana_path) else {
            self.settings_feedback =
                Some(("No se encontró la configuración de Ohana.".into(), true));
            cx.notify();
            return;
        };

        match parse_ohana_settings_json(&raw) {
            Ok(imported) => {
                let count = imported.snippets.len();

                for item in imported.snippets {
                    if let Some(existing) = self
                        .config
                        .snippets
                        .iter_mut()
                        .find(|s| s.trigger == item.trigger)
                    {
                        existing.replacement = item.replacement;
                        existing.mode = item.mode;
                        existing.trigger_mode = item.trigger_mode;
                        existing.enabled = item.enabled;
                    } else {
                        self.config.snippets.push(item);
                    }
                }

                self.sync_and_persist(cx);

                if let Some(first_id) = self.config.snippets.first().map(|s| s.id.clone()) {
                    self.select_snippet(&first_id, cx);
                }

                self.settings_feedback = Some((
                    format!("Se importaron {count} atajo(s) desde Ohana."),
                    false,
                ));
                cx.notify();
            }
            Err(err) => {
                self.settings_feedback = Some((err, true));
                cx.notify();
            }
        }
    }

    fn copy_current_json(&mut self, cx: &mut Context<Self>) {
        match self.config.to_pretty_json() {
            Ok(json) => {
                cx.write_to_clipboard(ClipboardItem::new_string(json));
                self.settings_feedback =
                    Some(("Configuración copiada al portapapeles.".into(), false));
            }
            Err(err) => {
                self.settings_feedback = Some((err, true));
            }
        }
        cx.notify();
    }

    fn navigate_to(&mut self, page: ActivePage, cx: &mut Context<Self>) {
        if self.active_page != page {
            self.active_page = page;
            self.page_transition = PageTransition::Pending;
        }
        self.mode_dropdown_open = false;
        self.step_dropdown_open = false;
        cx.notify();
    }

    fn toggle_global_enabled(&mut self, cx: &mut Context<Self>) {
        let next = !self.engine.is_global_enabled();
        self.config.global_enabled = next;
        self.engine.set_global_enabled(next);
        let _ = self.config.save();
        self.settings_feedback = Some((
            if next {
                "Atajos activados.".into()
            } else {
                "Atajos pausados.".into()
            },
            false,
        ));
        cx.notify();
    }

    fn toggle_autostart(&mut self, cx: &mut Context<Self>) {
        let target = !self.autostart_enabled;
        match autostart::set_autostart(target) {
            Ok(()) => {
                self.autostart_enabled = target;
                self.settings_feedback = Some((
                    if target {
                        "Unir iniciará automáticamente en la bandeja al encender Windows."
                            .into()
                    } else {
                        "Inicio automático con Windows desactivado.".into()
                    },
                    false,
                ));
            }
            Err(err) => {
                self.settings_feedback = Some((err, true));
            }
        }
        cx.notify();
    }

    fn toggle_palette_enabled(&mut self, cx: &mut Context<Self>) {
        let next = !self.engine.is_palette_enabled();
        self.config.palette_enabled = next;
        self.engine.set_palette_enabled(next);
        let _ = self.config.save();

        if !next {
            let _ = self
                .palette_window
                .update(cx, |view, _, cx| view.hide_silently(cx));
        }

        self.settings_feedback = Some((
            if next {
                "Paleta rápida activada.".into()
            } else {
                "Paleta rápida desactivada.".into()
            },
            false,
        ));
        cx.notify();
    }

    fn toggle_to_line_trailing_comma(&mut self, cx: &mut Context<Self>) {
        self.config.action_format.to_line_trailing_comma =
            !self.config.action_format.to_line_trailing_comma;
        self.engine.update_action_format(self.config.action_format);
        let _ = self.config.save();
        cx.notify();
    }

    fn set_appearance_pref(&mut self, pref: ThemePreference, cx: &mut Context<Self>) {
        set_theme_preference(pref);
        self.search_input.update(cx, |_, cx| cx.notify());
        self.trigger_input.update(cx, |_, cx| cx.notify());
        self.replacement_input.update(cx, |_, cx| cx.notify());
        self.action_search_input.update(cx, |_, cx| cx.notify());
        self.action_trigger_input.update(cx, |_, cx| cx.notify());
        self.sql_in_list_max_input.update(cx, |_, cx| cx.notify());
        self.to_line_max_input.update(cx, |_, cx| cx.notify());
        let _ = self
            .palette_window
            .update(cx, |view, _, cx| view.refresh_theme(cx));
        cx.notify();
    }

    fn toggle_transparency(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = !is_transparency_enabled();
        set_transparency_enabled(next);
        self.config.transparency = next;
        let _ = self.config.save();

        let bg_mode = if next {
            WindowBackgroundAppearance::Blurred
        } else {
            WindowBackgroundAppearance::Opaque
        };
        window.set_background_appearance(bg_mode);
        let _ = self.palette_window.update(cx, |view, pwin, cx| {
            pwin.set_background_appearance(bg_mode);
            view.refresh_theme(cx);
        });

        self.search_input.update(cx, |_, cx| cx.notify());
        self.trigger_input.update(cx, |_, cx| cx.notify());
        self.replacement_input.update(cx, |_, cx| cx.notify());
        self.action_search_input.update(cx, |_, cx| cx.notify());
        self.action_trigger_input.update(cx, |_, cx| cx.notify());
        self.sql_in_list_max_input.update(cx, |_, cx| cx.notify());
        self.to_line_max_input.update(cx, |_, cx| cx.notify());
        self.settings_feedback = Some((
            if next {
                "Transparencia activada.".into()
            } else {
                "Transparencia desactivada.".into()
            },
            false,
        ));
        cx.notify();
    }

    fn sync_and_persist(&mut self, _cx: &mut Context<Self>) {
        self.engine.update_snippets(self.config.snippets.clone());
        self.engine.update_actions(self.config.actions.clone());
        let _ = self.config.save();
    }

    fn minimize_to_tray(&self) {
        hide_window(self.own_hwnd);
        self.tray.show_minimized_notification();
    }

    fn quit_completely(&mut self, cx: &mut Context<Self>) {
        self.allow_quit.store(true, Ordering::SeqCst);
        self.engine.stop();
        self.tray.shutdown();
        cx.quit();
    }

    fn render_snippets_page(
        &mut self,
        theme: FluentTheme,
        layout: ResponsiveLayout,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let is_editing_existing = self.selected_id.is_some();
        let search_raw = self.search_input.read(cx).text();
        let search_query = search_raw.trim().to_lowercase();
        let total_snippets = self.config.snippets.len();

        let filtered_indices: Vec<usize> = self
            .config
            .snippets
            .iter()
            .enumerate()
            .filter(|(_, s)| {
                if search_query.is_empty() {
                    return true;
                }
                s.trigger.to_lowercase().contains(&search_query)
                    || s.replacement.to_lowercase().contains(&search_query)
                    || s.mode.code_name().to_lowercase().contains(&search_query)
            })
            .map(|(i, _)| i)
            .collect();
        let filtered_count = filtered_indices.len();

        let dropdown_items: Vec<_> = ExpandMode::all()
            .into_iter()
            .enumerate()
            .map(|(i, mode)| {
                let selected = self.draft_mode == mode;
                div()
                    .id(("mode-opt", i))
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .px(px(10.0))
                    .py(px(8.0))
                    .rounded(px(4.0))
                    .bg(if selected {
                        theme.nav_selected_bg
                    } else {
                        theme.flyout_bg
                    })
                    .hover(move |s| s.bg(theme.nav_hover_bg))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.draft_mode = mode;
                        this.mode_dropdown_open = false;
                        cx.notify();
                    }))
                    .child(
                        div()
                            .w(px(3.0))
                            .h(px(20.0))
                            .rounded_full()
                            .bg(if selected {
                                theme.accent
                            } else {
                                gpui::rgba(0x00000000)
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .gap(px(1.0))
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(if selected {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(theme.text_primary)
                                    .child(mode.label()),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme.text_secondary)
                                    .child(mode.description()),
                            ),
                    )
            })
            .collect();

        let mut list_card = div()
            .flex()
            .flex_col()
            .rounded(px(8.0))
            .bg(theme.card_bg)
            .border_1()
            .border_color(theme.card_border)
            .p(px(10.0))
            .gap(px(6.0));

        if layout.stack_snippets {
            list_card = list_card.w_full().h(px(layout.stacked_list_height));
        } else {
            list_card = list_card.w(px(layout.list_width)).h_full();
        }

        let list_title = if search_query.is_empty() {
            format!("Guardados ({total_snippets})")
        } else {
            format!("Guardados ({filtered_count}/{total_snippets})")
        };

        let has_search_text = !search_raw.is_empty();
        let no_matches = filtered_count == 0 && !search_query.is_empty();

        let list_card = list_card
            .child(
                div()
                    .px(px(6.0))
                    .py(px(1.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text_secondary)
                            .child(list_title),
                    ),
            )
            // Live search input for saved shortcuts
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(div().flex_1().min_w(px(0.0)).child(self.search_input.clone()))
                    .when(has_search_text, |el| {
                        el.child(
                            div()
                                .id("btn-clear-search")
                                .size(px(30.0))
                                .rounded(px(4.0))
                                .bg(theme.control_bg)
                                .hover(move |s| s.bg(theme.control_hover))
                                .border_1()
                                .border_color(theme.control_border)
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .text_size(px(11.0))
                                .text_color(theme.text_secondary)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.search_input
                                        .update(cx, |input, cx| input.set_text("", cx));
                                    cx.notify();
                                }))
                                .child("✕"),
                        )
                    }),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(px(0.0))
                    .flex()
                    .flex_col()
                    .when(total_snippets == 0, |el| {
                        el.child(
                            div()
                                .px(px(8.0))
                                .py(px(14.0))
                                .text_size(px(12.0))
                                .text_color(theme.text_tertiary)
                                .child("Aún no tienes atajos guardados. Crea el primero en el editor."),
                        )
                    })
                    .when(no_matches, |el| {
                        el.child(
                            div()
                                .px(px(8.0))
                                .py(px(14.0))
                                .text_size(px(12.0))
                                .text_color(theme.text_tertiary)
                                .child(format!("Sin resultados para \"{}\"", search_raw.trim())),
                        )
                    })
                    .when(filtered_count > 0, |el| {
                        let indices = filtered_indices.clone();
                        el.child(
                            uniform_list(
                                "snippet-list-scroll",
                                filtered_count,
                                cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                                    range
                                        .filter_map(|ix| {
                                            let snippet_idx = *indices.get(ix)?;
                                            let snippet = this.config.snippets.get(snippet_idx)?;
                                            let id = snippet.id.clone();
                                            let is_selected =
                                                this.selected_id.as_deref() == Some(id.as_str());
                                            let uses_val = snippet.uses_dynamic_value();
                                            let uses_cur = snippet.uses_cursor();

                                            let single_line = snippet.replacement.replace('\n', " ↵ ");
                                            let preview = if snippet.mode == ExpandMode::JOIN_ROWS {
                                                let sep = if snippet.replacement.is_empty() {
                                                    ","
                                                } else {
                                                    &snippet.replacement
                                                };
                                                format!("Separador: '{}'", sep.replace('\n', "\\n"))
                                            } else if single_line.chars().count() > 36 {
                                                let cut: String =
                                                    single_line.chars().take(36).collect();
                                                format!("{cut}…")
                                            } else {
                                                single_line
                                            };

                                            let (mode_bg, mode_fg) = match snippet.mode {
                                                ExpandMode::PASTE => (
                                                    theme.accent_subtle_bg,
                                                    theme.accent_subtle_text,
                                                ),
                                                ExpandMode::WRITING => {
                                                    (theme.badge_writing_bg, theme.badge_writing_fg)
                                                }
                                                ExpandMode::JOIN_ROWS => {
                                                    (theme.badge_join_bg, theme.badge_join_fg)
                                                }
                                            };

                                            Some(
                                                div()
                                                    .w_full()
                                                    .h(px(56.0))
                                                    .pb(px(4.0))
                                                    .child(
                                                        div()
                                                            .id(("snippet-row", ix))
                                                            .relative()
                                                            .w_full()
                                                            .h_full()
                                                            .flex()
                                                            .items_center()
                                                            .gap(px(8.0))
                                                            .px(px(10.0))
                                                            .py(px(6.0))
                                                            .rounded(px(5.0))
                                                            .bg(if is_selected {
                                                                theme.nav_selected_bg
                                                            } else {
                                                                theme.card_bg
                                                            })
                                                            .hover(move |s| s.bg(theme.card_hover))
                                                            .cursor_pointer()
                                                            .on_click(cx.listener(
                                                                move |this, _, _, cx| {
                                                                    this.select_snippet(&id, cx);
                                                                },
                                                            ))
                                                            .child(
                                                                div()
                                                                    .w(px(3.0))
                                                                    .h(px(24.0))
                                                                    .rounded_full()
                                                                    .bg(if is_selected {
                                                                        theme.accent
                                                                    } else {
                                                                        gpui::rgba(0x00000000)
                                                                    }),
                                                            )
                                                            .child(
                                                                div()
                                                                    .flex_1()
                                                                    .min_w(px(0.0))
                                                                    .flex()
                                                                    .flex_col()
                                                                    .gap(px(3.0))
                                                                    .child(
                                                                        div()
                                                                            .flex()
                                                                            .items_center()
                                                                            .justify_between()
                                                                            .gap(px(6.0))
                                                                            .child(
                                                                                div()
                                                                                    .flex()
                                                                                    .items_center()
                                                                                    .gap(px(6.0))
                                                                                    .min_w(px(0.0))
                                                                                    .child(
                                                                                        div()
                                                                                            .size(px(7.0))
                                                                                            .rounded_full()
                                                                                            .bg(if snippet.enabled {
                                                                                                theme.success_fg
                                                                                            } else {
                                                                                                theme.text_tertiary
                                                                                            }),
                                                                                    )
                                                                                    .child(
                                                                                        div()
                                                                                            .font_family("Consolas")
                                                                                            .text_size(px(13.0))
                                                                                            .font_weight(FontWeight::BOLD)
                                                                                            .text_color(theme.text_primary)
                                                                                            .overflow_hidden()
                                                                                            .child(snippet.trigger.clone()),
                                                                                    ),
                                                                            )
                                                                            .child(fluent_badge(
                                                                                snippet.mode.short_label(),
                                                                                mode_bg,
                                                                                mode_fg,
                                                                            )),
                                                                    )
                                                                    .child(
                                                                        div()
                                                                            .flex()
                                                                            .items_center()
                                                                            .justify_between()
                                                                            .gap(px(4.0))
                                                                            .child(
                                                                                div()
                                                                                    .flex_1()
                                                                                    .min_w(px(0.0))
                                                                                    .text_size(px(11.5))
                                                                                    .text_color(theme.text_secondary)
                                                                                    .overflow_hidden()
                                                                                    .whitespace_nowrap()
                                                                                    .child(preview),
                                                                            )
                                                                            .child(
                                                                                div()
                                                                                    .flex()
                                                                                    .items_center()
                                                                                    .gap(px(4.0))
                                                                                    .when(uses_val, |el| {
                                                                                        el.child(fluent_badge(
                                                                                            "${value}",
                                                                                            theme.badge_neutral_bg,
                                                                                            theme.badge_neutral_fg,
                                                                                        ))
                                                                                    })
                                                                                    .when(uses_cur, |el| {
                                                                                        el.child(fluent_badge(
                                                                                            "${cursor}",
                                                                                            theme.accent_subtle_bg,
                                                                                            theme.accent_subtle_text,
                                                                                        ))
                                                                                    }),
                                                                            ),
                                                                    ),
                                                            ),
                                                    ),
                                            )
                                        })
                                        .collect::<Vec<_>>()
                                }),
                            )
                            .flex_1()
                            .size_full()
                            .pr(px(10.0))
                            .track_scroll(self.list_scroll_handle.clone()),
                        )
                        .child(fluent_scrollbar_overlay(self.list_scroll.clone()))
                    }),
            );

        let trigger_field = {
            let mut f = div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(fluent_field_label("Atajo", theme))
                .child(self.trigger_input.clone());
            if layout.narrow_controls {
                f = f.w_full();
            } else {
                f = f.w(px(170.0));
            }
            f
        };

        let mode_select_field = {
            let mut f = div()
                .relative()
                .flex()
                .flex_col()
                .gap(px(6.0));
            if layout.narrow_controls {
                f = f.w_full();
            } else {
                f = f.flex_1().min_w(px(0.0));
            }
            f.child(fluent_field_label("Modo de inserción", theme))
                .child(
                    div()
                        .id("select-mode-trigger")
                        .w_full()
                        .h(px(34.0))
                        .px(px(11.0))
                        .rounded(px(4.0))
                        .bg(theme.control_bg)
                        .hover(move |s| s.bg(theme.control_hover))
                        .border_1()
                        .border_color(if self.mode_dropdown_open {
                            theme.accent
                        } else {
                            theme.control_border
                        })
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.mode_dropdown_open = !this.mode_dropdown_open;
                            cx.notify();
                        }))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .overflow_hidden()
                                .text_size(px(13.0))
                                .text_color(theme.text_primary)
                                .child(self.draft_mode.label()),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(theme.text_secondary)
                                .child(if self.mode_dropdown_open {
                                    "▴"
                                } else {
                                    "▾"
                                }),
                        ),
                )
                .when(self.mode_dropdown_open, |el| {
                    el.child(
                        deferred(
                            div()
                                .absolute()
                                .top(px(62.0))
                                .left_0()
                                .right_0()
                                .p(px(5.0))
                                .rounded(px(6.0))
                                .bg(theme.flyout_bg)
                                .border_1()
                                .border_color(theme.flyout_border)
                                .shadow_lg()
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .children(dropdown_items),
                        )
                        .with_priority(20),
                    )
                })
        };

        let trigger_mode_card = {
            let mut card = fluent_card(theme).flex().gap(px(12.0));
            if layout.narrow_controls {
                card = card.flex_col();
            } else {
                card = card.items_start();
            }
            card.child(trigger_field).child(mode_select_field)
        };

        let activation_radios = {
            let mut group = div().flex().gap(px(12.0));
            if layout.narrow_controls {
                group = group.flex_col();
            }
            group
                .child(fluent_radio_option(
                    "trig-immediate",
                    "Inmediato",
                    "Apenas terminas de escribir el atajo.",
                    self.draft_trigger_mode == TriggerMode::Immediate,
                    theme,
                    cx.listener(|this, _, _, cx| {
                        this.draft_trigger_mode = TriggerMode::Immediate;
                        cx.notify();
                    }),
                ))
                .child(fluent_radio_option(
                    "trig-delim",
                    "Tras delimitador",
                    "Al pulsar Espacio, Tab o Enter.",
                    self.draft_trigger_mode == TriggerMode::OnDelimiter,
                    theme,
                    cx.listener(|this, _, _, cx| {
                        this.draft_trigger_mode = TriggerMode::OnDelimiter;
                        cx.notify();
                    }),
                ))
        };

        let editor_pane = div()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .justify_between()
            .gap(px(10.0))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(px(0.0))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .id("editor-scroll")
                            .flex_1()
                            .min_h(px(0.0))
                            .pr(px(12.0))
                            .overflow_y_scroll()
                            .track_scroll(&self.editor_scroll.handle)
                            .flex()
                            .flex_col()
                            .gap(px(10.0))
                    // Card 1: Header + Switcher
                    .child(
                        fluent_card(theme)
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .text_size(px(14.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.text_primary)
                                            .child(if is_editing_existing {
                                                "Editar atajo"
                                            } else {
                                                "Nuevo atajo"
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .text_color(theme.text_secondary)
                                            .child("Activa o desactiva este comando sin eliminarlo."),
                                    ),
                            )
                            .child(fluent_toggle_switch(
                                "switch-draft-enabled",
                                self.draft_enabled,
                                if self.draft_enabled {
                                    "Activado"
                                } else {
                                    "Desactivado"
                                },
                                theme,
                                cx.listener(|this, _, _, cx| {
                                    this.draft_enabled = !this.draft_enabled;
                                    cx.notify();
                                }),
                            )),
                    )
                    // Card 2: Trigger + Mode Select
                    .child(trigger_mode_card)
                    // Card 3: Textarea (enabled for PASTE, WRITING, and JOIN_ROWS separator)
                    .child(
                        fluent_card(theme)
                            .flex()
                            .flex_col()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.0))
                                    .child(fluent_field_label(
                                        if self.draft_mode == ExpandMode::JOIN_ROWS {
                                            "Separador de filas"
                                        } else {
                                            "Texto a insertar"
                                        },
                                        theme,
                                    ))
                                    .when(self.draft_mode != ExpandMode::JOIN_ROWS, |el| {
                                        el.child(
                                            div()
                                                .flex()
                                                .flex_wrap()
                                                .items_center()
                                                .gap(px(6.0))
                                                .child(fluent_subtle_chip(
                                                    "btn-insert-value",
                                                    "+ ${value}",
                                                    theme,
                                                    cx.listener(|this, _, window, cx| {
                                                        this.insert_token_into_replacement(
                                                            "${value}", window, cx,
                                                        );
                                                    }),
                                                ))
                                                .when(self.draft_mode == ExpandMode::PASTE, |el| {
                                                    el.child(fluent_subtle_chip(
                                                        "btn-insert-cursor",
                                                        "+ ${cursor}",
                                                        theme,
                                                        cx.listener(|this, _, window, cx| {
                                                            this.insert_token_into_replacement(
                                                                "${cursor}", window, cx,
                                                            );
                                                        }),
                                                    ))
                                                }),
                                        )
                                    }),
                            )
                            .child(self.replacement_input.clone())
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(theme.text_secondary)
                                    .child(match self.draft_mode {
                                        ExpandMode::PASTE => "Usa ${value} para el portapapeles y ${cursor} para ubicar el cursor.",
                                        ExpandMode::WRITING => "Usa ${value} para escribir el contenido del portapapeles.",
                                        ExpandMode::JOIN_ROWS => "Texto para separar cada fila (si queda vacío usa ',').",
                                    }),
                            ),
                    )
                    // Card 4: Activation RadioButtons
                    .child(
                        fluent_card(theme)
                            .flex()
                            .flex_col()
                            .gap(px(8.0))
                            .child(fluent_field_label("Cuándo activar", theme))
                            .child(activation_radios),
                    )
                    // InfoBar feedback
                    .when_some(self.feedback.clone(), |el, (msg, is_err)| {
                        el.child(fluent_status_infobar(msg, is_err, theme))
                    }),
                    )
                    .child(fluent_scrollbar_overlay(self.editor_scroll.clone())),
            )
            // Bottom Action Bar
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .pt(px(8.0))
                    .border_t_1()
                    .border_color(theme.divider)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(fluent_accent_button(
                                "btn-save",
                                if is_editing_existing {
                                    "Guardar cambios"
                                } else {
                                    "Crear atajo"
                                },
                                theme,
                                cx.listener(|this, _, _, cx| {
                                    this.save_current_snippet(cx);
                                }),
                            ))
                            .when(is_editing_existing, |el| {
                                el.child(fluent_danger_button(
                                    "btn-delete",
                                    "Eliminar",
                                    theme,
                                    cx.listener(|this, _, _, cx| {
                                        this.delete_selected_snippet(cx);
                                    }),
                                ))
                            }),
                    )
                    .when(!layout.narrow_controls, |el| {
                        el.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(theme.text_tertiary)
                                .child("Los atajos se pausan automáticamente al escribir aquí."),
                        )
                    }),
            );

        let mut split_body = div().flex_1().min_h(px(0.0)).flex().gap(px(12.0));
        if layout.stack_snippets {
            split_body = split_body.flex_col();
        }

        div()
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .px(px(layout.page_pad))
            .pb(px(layout.page_pad))
            .pt(px(if layout.top_nav { layout.page_pad } else { 4.0 }))
            .gap(px(12.0))
            // Page Header
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(if layout.narrow_controls {
                                        px(18.0)
                                    } else {
                                        px(22.0)
                                    })
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text_primary)
                                    .child("Atajos de texto"),
                            )
                            .when(!layout.narrow_controls, |el| {
                                el.child(
                                    div()
                                        .text_size(px(12.5))
                                        .text_color(theme.text_secondary)
                                        .child("Crea atajos para insertar texto o unir filas."),
                                )
                            }),
                    )
                    .child(fluent_accent_button(
                        "btn-new-snippet",
                        "+ Nuevo atajo",
                        theme,
                        cx.listener(|this, _, window, cx| {
                            this.start_new_snippet(window, cx);
                        }),
                    )),
            )
            // Responsive Split / Stack Body
            .child(split_body.child(list_card).child(editor_pane))
    }

    fn render_actions_page(
        &mut self,
        theme: FluentTheme,
        layout: ResponsiveLayout,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let is_editing_existing = self.selected_action_id.is_some();
        let search_raw = self.action_search_input.read(cx).text();
        let search_query = search_raw.trim().to_lowercase();
        let total_actions = self.config.actions.len();

        let filtered_actions: Vec<&Action> = self
            .config
            .actions
            .iter()
            .filter(|a| {
                if search_query.is_empty() {
                    return true;
                }
                a.trigger.to_lowercase().contains(&search_query)
                    || a.pipeline_summary().to_lowercase().contains(&search_query)
            })
            .collect();
        let filtered_count = filtered_actions.len();

        let action_rows: Vec<_> = filtered_actions
            .into_iter()
            .enumerate()
            .map(|(idx, action)| {
                let id = action.id.clone();
                let is_selected = self.selected_action_id.as_deref() == Some(id.as_str());
                let summary = action.pipeline_summary();
                let step_count = action.steps.len();
                let step_badge = if step_count == 1 {
                    "1 PASO".to_string()
                } else {
                    format!("{step_count} PASOS")
                };

                div()
                    .id(("action-row", idx))
                    .relative()
                    .w_full()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .px(px(10.0))
                    .py(px(8.0))
                    .rounded(px(5.0))
                    .bg(if is_selected {
                        theme.nav_selected_bg
                    } else {
                        theme.card_bg
                    })
                    .hover(move |s| s.bg(theme.card_hover))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.select_action(&id, cx);
                    }))
                    .child(
                        div()
                            .w(px(3.0))
                            .h(px(24.0))
                            .rounded_full()
                            .bg(if is_selected {
                                theme.accent
                            } else {
                                gpui::rgba(0x00000000)
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .gap(px(3.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .min_w(px(0.0))
                                            .child(
                                                div()
                                                    .size(px(7.0))
                                                    .rounded_full()
                                                    .bg(if action.enabled {
                                                        theme.success_fg
                                                    } else {
                                                        theme.text_tertiary
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .font_family("Consolas")
                                                    .text_size(px(13.0))
                                                    .font_weight(FontWeight::BOLD)
                                                    .text_color(theme.text_primary)
                                                    .overflow_hidden()
                                                    .child(action.trigger.clone()),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .px(px(6.0))
                                            .py(px(1.5))
                                            .rounded(px(3.0))
                                            .bg(theme.badge_join_bg)
                                            .text_color(theme.badge_join_fg)
                                            .font_family("Consolas")
                                            .text_size(px(10.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(step_badge),
                                    ),
                            )
                            .child(
                                div()
                                    .font_family("Consolas")
                                    .text_size(px(11.0))
                                    .text_color(theme.text_secondary)
                                    .overflow_hidden()
                                    .child(summary),
                            ),
                    )
            })
            .collect();

        let step_dropdown_items: Vec<_> = ActionStep::all()
            .into_iter()
            .enumerate()
            .map(|(i, step)| {
                div()
                    .id(("action-step-opt", i))
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .px(px(10.0))
                    .py(px(8.0))
                    .rounded(px(4.0))
                    .bg(theme.flyout_bg)
                    .hover(move |s| s.bg(theme.nav_hover_bg))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.add_draft_step(step, cx);
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .gap(px(1.0))
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text_primary)
                                    .child(step.label()),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme.text_secondary)
                                    .child(step.description()),
                            ),
                    )
            })
            .collect();

        let total_steps = self.draft_action_steps.len();
        let pipeline_rows: Vec<_> = self
            .draft_action_steps
            .iter()
            .enumerate()
            .map(|(idx, step)| {
                let can_up = idx > 0;
                let can_down = idx + 1 < total_steps;

                div()
                    .id(("pipeline-step-row", idx))
                    .w_full()
                    .flex_shrink_0()
                    .px(px(10.0))
                    .py(px(8.0))
                    .rounded(px(5.0))
                    .bg(theme.input_bg)
                    .border_1()
                    .border_color(theme.card_border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .size(px(22.0))
                                    .rounded_full()
                                    .bg(theme.accent_subtle_bg)
                                    .text_color(theme.accent_subtle_text)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .font_family("Consolas")
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::BOLD)
                                    .child(format!("{}", idx + 1)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .flex()
                                    .flex_col()
                                    .gap(px(1.0))
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.text_primary)
                                            .child(step.label()),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(theme.text_secondary)
                                            .child(step.description()),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .id(("step-up", idx))
                                    .size(px(26.0))
                                    .rounded(px(4.0))
                                    .bg(theme.control_bg)
                                    .border_1()
                                    .border_color(theme.control_border)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(11.0))
                                    .text_color(if can_up {
                                        theme.text_primary
                                    } else {
                                        theme.text_tertiary
                                    })
                                    .when(can_up, |el| {
                                        el.hover(move |s| s.bg(theme.control_hover))
                                            .cursor_pointer()
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.move_draft_step_up(idx, cx);
                                            }))
                                    })
                                    .child("↑"),
                            )
                            .child(
                                div()
                                    .id(("step-down", idx))
                                    .size(px(26.0))
                                    .rounded(px(4.0))
                                    .bg(theme.control_bg)
                                    .border_1()
                                    .border_color(theme.control_border)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(11.0))
                                    .text_color(if can_down {
                                        theme.text_primary
                                    } else {
                                        theme.text_tertiary
                                    })
                                    .when(can_down, |el| {
                                        el.hover(move |s| s.bg(theme.control_hover))
                                            .cursor_pointer()
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.move_draft_step_down(idx, cx);
                                            }))
                                    })
                                    .child("↓"),
                            )
                            .child(
                                div()
                                    .id(("step-del", idx))
                                    .size(px(26.0))
                                    .rounded(px(4.0))
                                    .bg(theme.control_bg)
                                    .hover(move |s| s.bg(theme.critical_bg))
                                    .border_1()
                                    .border_color(theme.control_border)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .text_size(px(11.0))
                                    .text_color(theme.critical_fg)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.remove_draft_step(idx, cx);
                                    }))
                                    .child("✕"),
                            ),
                    )
            })
            .collect();

        // Live preview sample depending on first step
        let sample_input = if self.draft_action_steps.first() == Some(&ActionStep::FORMAT_JSON) {
            "{\"app\":\"Unir\",\"ok\":true,\"items\":[1,2]}"
        } else {
            "pera\nmanzana\npera\nbanana"
        };
        let preview_result = if self.draft_action_steps.is_empty() {
            Err("Agrega uno o más pasos para ver la vista previa en vivo.".to_string())
        } else {
            run_action_pipeline(
                &self.draft_action_steps,
                sample_input,
                self.config.action_format,
            )
        };

        let mut list_card = div()
            .flex()
            .flex_col()
            .rounded(px(8.0))
            .bg(theme.card_bg)
            .border_1()
            .border_color(theme.card_border)
            .p(px(10.0))
            .gap(px(6.0));

        if layout.stack_snippets {
            list_card = list_card.w_full().h(px(layout.stacked_list_height));
        } else {
            list_card = list_card.w(px(layout.list_width)).h_full();
        }

        let list_title = if search_query.is_empty() {
            format!("Guardadas ({total_actions})")
        } else {
            format!("Guardadas ({filtered_count}/{total_actions})")
        };

        let has_search_text = !search_raw.is_empty();
        let no_matches = filtered_count == 0 && !search_query.is_empty();

        let list_card = list_card
            .child(
                div()
                    .px(px(6.0))
                    .py(px(1.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text_secondary)
                            .child(list_title),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .child(self.action_search_input.clone()),
                    )
                    .when(has_search_text, |el| {
                        el.child(
                            div()
                                .id("btn-clear-action-search")
                                .size(px(30.0))
                                .rounded(px(4.0))
                                .bg(theme.control_bg)
                                .hover(move |s| s.bg(theme.control_hover))
                                .border_1()
                                .border_color(theme.control_border)
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .text_size(px(11.0))
                                .text_color(theme.text_secondary)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.action_search_input
                                        .update(cx, |input, cx| input.set_text("", cx));
                                    cx.notify();
                                }))
                                .child("✕"),
                        )
                    }),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(px(0.0))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .id("action-list-scroll")
                            .flex_1()
                            .min_h(px(0.0))
                            .pr(px(10.0))
                            .overflow_y_scroll()
                            .track_scroll(&self.action_list_scroll.handle)
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .when(total_actions == 0, |el| {
                                el.child(
                                    div()
                                        .px(px(8.0))
                                        .py(px(14.0))
                                        .text_size(px(12.0))
                                        .text_color(theme.text_tertiary)
                                        .child("Aún no tienes acciones guardadas."),
                                )
                            })
                            .when(no_matches, |el| {
                                el.child(
                                    div()
                                        .px(px(8.0))
                                        .py(px(14.0))
                                        .text_size(px(12.0))
                                        .text_color(theme.text_tertiary)
                                        .child(format!("Sin resultados para \"{}\"", search_raw.trim())),
                                )
                            })
                            .children(action_rows),
                    )
                    .child(fluent_scrollbar_overlay(self.action_list_scroll.clone())),
            );

        let activation_radios = {
            let mut group = div().flex().gap(px(12.0));
            if layout.narrow_controls {
                group = group.flex_col();
            }
            group
                .child(fluent_radio_option(
                    "act-trig-immediate",
                    "Inmediato",
                    "Apenas terminas de escribir el atajo.",
                    self.draft_action_trigger_mode == TriggerMode::Immediate,
                    theme,
                    cx.listener(|this, _, _, cx| {
                        this.draft_action_trigger_mode = TriggerMode::Immediate;
                        cx.notify();
                    }),
                ))
                .child(fluent_radio_option(
                    "act-trig-delim",
                    "Tras delimitador",
                    "Al pulsar Espacio, Tab o Enter.",
                    self.draft_action_trigger_mode == TriggerMode::OnDelimiter,
                    theme,
                    cx.listener(|this, _, _, cx| {
                        this.draft_action_trigger_mode = TriggerMode::OnDelimiter;
                        cx.notify();
                    }),
                ))
        };

        let editor_pane = div()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .justify_between()
            .gap(px(10.0))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(px(0.0))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .id("action-editor-scroll")
                            .flex_1()
                            .min_h(px(0.0))
                            .pr(px(12.0))
                            .overflow_y_scroll()
                            .track_scroll(&self.action_editor_scroll.handle)
                            .flex()
                            .flex_col()
                            .gap(px(10.0))
                            // Card 1: Header + Enabled Toggle
                            .child(
                                fluent_card(theme)
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(10.0))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap(px(2.0))
                                            .child(
                                                div()
                                                    .text_size(px(14.0))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(theme.text_primary)
                                                    .child(if is_editing_existing {
                                                        "Editar acción"
                                                    } else {
                                                        "Nueva acción"
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(12.0))
                                                    .text_color(theme.text_secondary)
                                                    .child("Lee el portapapeles, aplica los pasos en orden y pega el resultado."),
                                            ),
                                    )
                                    .child(fluent_toggle_switch(
                                        "switch-action-enabled",
                                        self.draft_action_enabled,
                                        if self.draft_action_enabled {
                                            "Activada"
                                        } else {
                                            "Desactivada"
                                        },
                                        theme,
                                        cx.listener(|this, _, _, cx| {
                                            this.draft_action_enabled = !this.draft_action_enabled;
                                            cx.notify();
                                        }),
                                    )),
                            )
                            // Card 2: Trigger + Activation
                            .child(
                                fluent_card(theme)
                                    .flex()
                                    .flex_col()
                                    .gap(px(10.0))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap(px(6.0))
                                            .child(fluent_field_label("Atajo", theme))
                                            .child(self.action_trigger_input.clone()),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap(px(6.0))
                                            .child(fluent_field_label("Cuándo activar", theme))
                                            .child(activation_radios),
                                    ),
                            )
                            // Card 3: Pipeline Steps Builder
                            .child(
                                fluent_card(theme)
                                    .relative()
                                    .flex()
                                    .flex_col()
                                    .gap(px(10.0))
                                    .child(
                                        div()
                                            .relative()
                                            .flex()
                                            .flex_wrap()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(8.0))
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_col()
                                                    .gap(px(2.0))
                                                    .child(
                                                        div()
                                                            .text_size(px(13.0))
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(theme.text_primary)
                                                            .child(format!(
                                                                "Pasos ({total_steps})"
                                                            )),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(px(11.5))
                                                            .text_color(theme.text_secondary)
                                                            .child("Los pasos se ejecutan en orden, uno tras otro."),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .relative()
                                                    .child(
                                                        div()
                                                            .id("btn-add-step-dropdown")
                                                            .px(px(12.0))
                                                            .py(px(6.0))
                                                            .rounded(px(4.0))
                                                            .bg(theme.control_bg)
                                                            .hover(move |s| s.bg(theme.control_hover))
                                                            .border_1()
                                                            .border_color(if self.step_dropdown_open {
                                                                theme.accent
                                                            } else {
                                                                theme.control_border
                                                            })
                                                            .cursor_pointer()
                                                            .flex()
                                                            .items_center()
                                                            .gap(px(6.0))
                                                            .text_size(px(12.5))
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(theme.text_primary)
                                                            .on_click(cx.listener(|this, _, _, cx| {
                                                                this.step_dropdown_open =
                                                                    !this.step_dropdown_open;
                                                                cx.notify();
                                                            }))
                                                            .child("+ Agregar paso")
                                                            .child(if self.step_dropdown_open {
                                                                "▴"
                                                            } else {
                                                                "▾"
                                                            }),
                                                    )
                                                    .when(self.step_dropdown_open, |el| {
                                                        el.child(
                                                            deferred(
                                                                div()
                                                                    .absolute()
                                                                    .top(px(36.0))
                                                                    .right_0()
                                                                    .w(px(340.0))
                                                                    .p(px(5.0))
                                                                    .rounded(px(6.0))
                                                                    .bg(theme.flyout_bg)
                                                                    .border_1()
                                                                    .border_color(
                                                                        theme.flyout_border,
                                                                    )
                                                                    .shadow_lg()
                                                                    .flex()
                                                                    .flex_col()
                                                                    .gap(px(2.0))
                                                                    .children(step_dropdown_items),
                                                            )
                                                            .with_priority(20),
                                                        )
                                                    }),
                                            ),
                                    )
                                    .when(pipeline_rows.is_empty(), |el| {
                                        el.child(
                                            div()
                                                .w_full()
                                                .px(px(12.0))
                                                .py(px(14.0))
                                                .rounded(px(5.0))
                                                .bg(theme.input_bg)
                                                .border_1()
                                                .border_color(theme.card_border)
                                                .text_size(px(12.0))
                                                .text_color(theme.text_tertiary)
                                                .child("Aún no hay pasos. Haz clic en \"+ Agregar paso\" para empezar."),
                                        )
                                    })
                                    .children(pipeline_rows),
                            )
                            // Card 4: Live Preview
                            .child(
                                fluent_card(theme)
                                    .flex()
                                    .flex_col()
                                    .gap(px(8.0))
                                    .child(fluent_field_label("Vista previa en vivo", theme))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap(px(4.0))
                                            .child(
                                                div()
                                                    .text_size(px(11.0))
                                                    .text_color(theme.text_tertiary)
                                                    .child("Ejemplo:"),
                                            )
                                            .child(
                                                div()
                                                    .w_full()
                                                    .px(px(10.0))
                                                    .py(px(7.0))
                                                    .rounded(px(4.0))
                                                    .bg(theme.input_bg)
                                                    .border_1()
                                                    .border_color(theme.card_border)
                                                    .font_family("Consolas")
                                                    .text_size(px(11.5))
                                                    .text_color(theme.text_secondary)
                                                    .child(sample_input),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap(px(4.0))
                                            .child(
                                                div()
                                                    .text_size(px(11.0))
                                                    .text_color(theme.text_tertiary)
                                                    .child("Resultado:"),
                                            )
                                            .child(match preview_result {
                                                Ok(output) => div()
                                                    .w_full()
                                                    .px(px(10.0))
                                                    .py(px(7.0))
                                                    .rounded(px(4.0))
                                                    .bg(theme.input_bg)
                                                    .border_1()
                                                    .border_color(theme.card_border)
                                                    .font_family("Consolas")
                                                    .text_size(px(11.5))
                                                    .text_color(theme.text_primary)
                                                    .child(output),
                                                Err(err) => div()
                                                    .w_full()
                                                    .px(px(10.0))
                                                    .py(px(7.0))
                                                    .rounded(px(4.0))
                                                    .bg(theme.input_bg)
                                                    .border_1()
                                                    .border_color(theme.card_border)
                                                    .text_size(px(11.5))
                                                    .text_color(theme.text_tertiary)
                                                    .child(err),
                                            }),
                                    ),
                            )
                            // InfoBar feedback
                            .when_some(self.action_feedback.clone(), |el, (msg, is_err)| {
                                el.child(fluent_status_infobar(msg, is_err, theme))
                            }),
                    )
                    .child(fluent_scrollbar_overlay(self.action_editor_scroll.clone())),
            )
            // Bottom Action Bar
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .pt(px(8.0))
                    .border_t_1()
                    .border_color(theme.divider)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(fluent_accent_button(
                                "btn-save-action",
                                if is_editing_existing {
                                    "Guardar cambios"
                                } else {
                                    "Crear acción"
                                },
                                theme,
                                cx.listener(|this, _, _, cx| {
                                    this.save_current_action(cx);
                                }),
                            ))
                            .when(is_editing_existing, |el| {
                                el.child(fluent_danger_button(
                                    "btn-delete-action",
                                    "Eliminar",
                                    theme,
                                    cx.listener(|this, _, _, cx| {
                                        this.delete_selected_action(cx);
                                    }),
                                ))
                            }),
                    ),
            );

        let mut split_body = div().flex_1().min_h(px(0.0)).flex().gap(px(12.0));
        if layout.stack_snippets {
            split_body = split_body.flex_col();
        }

        div()
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .px(px(layout.page_pad))
            .pb(px(layout.page_pad))
            .pt(px(if layout.top_nav { layout.page_pad } else { 4.0 }))
            .gap(px(12.0))
            // Page Header
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(if layout.narrow_controls {
                                        px(18.0)
                                    } else {
                                        px(22.0)
                                    })
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text_primary)
                                    .child("Acciones"),
                            )
                            .when(!layout.narrow_controls, |el| {
                                el.child(
                                    div()
                                        .text_size(px(12.5))
                                        .text_color(theme.text_secondary)
                                        .child("Transforma el contenido del portapapeles paso a paso."),
                                )
                            }),
                    )
                    .child(fluent_accent_button(
                        "btn-new-action",
                        "+ Nueva acción",
                        theme,
                        cx.listener(|this, _, window, cx| {
                            this.start_new_action(window, cx);
                        }),
                    )),
            )
            // Responsive Split / Stack Body
            .child(split_body.child(list_card).child(editor_pane))
    }

    fn render_settings_page(
        &mut self,
        theme: FluentTheme,
        layout: ResponsiveLayout,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let global_on = self.engine.is_global_enabled();
        let current_pref = get_theme_preference();

        let mut theme_radios = div().flex().gap(px(12.0));
        if layout.narrow_controls {
            theme_radios = theme_radios.flex_col();
        }
        let theme_radios = theme_radios
            .child(fluent_radio_option(
                "theme-system",
                ThemePreference::System.label(),
                "Automático según tu sistema.",
                current_pref == ThemePreference::System,
                theme,
                cx.listener(|this, _, _, cx| {
                    this.set_appearance_pref(ThemePreference::System, cx);
                }),
            ))
            .child(fluent_radio_option(
                "theme-light",
                ThemePreference::Light.label(),
                "Estilo claro de Windows 11.",
                current_pref == ThemePreference::Light,
                theme,
                cx.listener(|this, _, _, cx| {
                    this.set_appearance_pref(ThemePreference::Light, cx);
                }),
            ))
            .child(fluent_radio_option(
                "theme-dark",
                ThemePreference::Dark.label(),
                "Estilo oscuro de Windows 11.",
                current_pref == ThemePreference::Dark,
                theme,
                cx.listener(|this, _, _, cx| {
                    this.set_appearance_pref(ThemePreference::Dark, cx);
                }),
            ));

        div()
            .relative()
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .child(
                div()
                    .id("settings-page-scroll")
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_y_scroll()
                    .track_scroll(&self.settings_page_scroll.handle)
                    .flex()
                    .flex_col()
                    .px(px(layout.page_pad))
                    .pb(px(layout.page_pad))
                    .pt(px(if layout.top_nav { layout.page_pad } else { 4.0 }))
                    .gap(px(12.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .pb(px(2.0))
                    .child(
                        div()
                            .text_size(if layout.narrow_controls {
                                px(18.0)
                            } else {
                                px(22.0)
                            })
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text_primary)
                            .child("Ajustes"),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(theme.text_secondary)
                            .child("Preferencias generales y apariencia."),
                    ),
            )
            // Card 1: Global Engine Toggle
            .child(
                fluent_card(theme)
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(200.0))
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text_primary)
                                    .child("Atajos activos"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(theme.text_secondary)
                                    .child("Activa o pausa los atajos en todo Windows."),
                            ),
                    )
                    .child(fluent_toggle_switch(
                        "settings-switch-global",
                        global_on,
                        if global_on { "Activado" } else { "Pausado" },
                        theme,
                        cx.listener(|this, _, _, cx| {
                            this.toggle_global_enabled(cx);
                        }),
                    )),
            )
            // Card 2: Floating Quick Palette Toggle
            .child({
                let palette_on = self.engine.is_palette_enabled();
                fluent_card(theme)
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(200.0))
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text_primary)
                                    .child("Paleta rápida (Ctrl + Alt + Espacio)"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(theme.text_secondary)
                                    .child("Abre el buscador flotante desde cualquier aplicación."),
                            ),
                    )
                    .child(fluent_toggle_switch(
                        "settings-switch-palette",
                        palette_on,
                        if palette_on { "Activado" } else { "Desactivado" },
                        theme,
                        cx.listener(|this, _, _, cx| {
                            this.toggle_palette_enabled(cx);
                        }),
                    ))
            })
            // Card 3: Autostart Toggle
            .child(
                fluent_card(theme)
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(200.0))
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text_primary)
                                    .child("Inicio automático con Windows"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(theme.text_secondary)
                                    .child("Inicia Unir minimizado en la bandeja del sistema al encender tu PC."),
                            ),
                    )
                    .child(fluent_toggle_switch(
                        "settings-switch-autostart",
                        self.autostart_enabled,
                        if self.autostart_enabled {
                            "Activado"
                        } else {
                            "Desactivado"
                        },
                        theme,
                        cx.listener(|this, _, _, cx| {
                            this.toggle_autostart(cx);
                        }),
                    )),
            )
            // Card 3: Transparency Effects Toggle (Windows 11 style)
            .child({
                let trans_on = is_transparency_enabled();
                fluent_card(theme)
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(200.0))
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text_primary)
                                    .child("Efectos de transparencia"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(theme.text_secondary)
                                    .child("Muestra las ventanas con fondo translúcido."),
                            ),
                    )
                    .child(fluent_toggle_switch(
                        "settings-switch-transparency",
                        trans_on,
                        if trans_on { "Activado" } else { "Desactivado" },
                        theme,
                        cx.listener(|this, _, window, cx| {
                            this.toggle_transparency(window, cx);
                        }),
                    ))
            })
            // Card 4: Appearance selector
            .child(
                fluent_card(theme)
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text_primary)
                                    .child("Tema"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(theme.text_secondary)
                                    .child("Usa el tema de Windows o elige Claro u Oscuro."),
                            ),
                    )
                    .child(theme_radios),
            )
            // Card 5: SQL_IN_LIST line wrap limit
            .child(
                fluent_card(theme)
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(200.0))
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text_primary)
                                    .child("SQL_IN_LIST"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(theme.text_secondary)
                                    .child("Caracteres máximos por línea (0 = sin límite)."),
                            ),
                    )
                    .child(div().w(px(130.0)).child(self.sql_in_list_max_input.clone())),
            )
            // Card 6: TO_LINE line wrap limit & trailing comma option
            .child(
                fluent_card(theme)
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(200.0))
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .text_size(px(14.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.text_primary)
                                            .child("TO_LINE"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .text_color(theme.text_secondary)
                                            .child("Caracteres máximos por línea (0 = sin límite)."),
                                    ),
                            )
                            .child(div().w(px(130.0)).child(self.to_line_max_input.clone())),
                    )
                    .child(fluent_checkbox(
                        "settings-checkbox-toline-comma",
                        self.config.action_format.to_line_trailing_comma,
                        "Terminar cada salto de línea con coma",
                        theme,
                        cx.listener(|this, _, _, cx| {
                            this.toggle_to_line_trailing_comma(cx);
                        }),
                    )),
            )
            // Card 7: Current configuration folder & copy
            .child(
                fluent_card(theme)
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(200.0))
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text_primary)
                                    .child("Configuración actual"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(theme.text_secondary)
                                    .child("Abre la carpeta o copia tu configuración."),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(8.0))
                            .child(fluent_standard_button(
                                "btn-open-settings-folder",
                                "Ver actual",
                                theme,
                                cx.listener(|this, _, _, cx| {
                                    this.open_settings_folder(cx);
                                }),
                            ))
                            .child(fluent_standard_button(
                                "btn-copy-current-json",
                                "Copiar JSON",
                                theme,
                                cx.listener(|this, _, _, cx| {
                                    this.copy_current_json(cx);
                                }),
                            )),
                    ),
            )
            // Card 6: Load Ohana configuration
            .child(
                fluent_card(theme)
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(200.0))
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text_primary)
                                    .child("Importar"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(theme.text_secondary)
                                    .child("Importar tus ajustes guardados en otras aplicaciones"),
                            ),
                    )
                    .child(fluent_accent_button(
                        "btn-load-ohana-config",
                        "Ohana",
                        theme,
                        cx.listener(|this, _, _, cx| {
                            this.load_ohana_config(cx);
                        }),
                    )),
            )
            .when_some(self.settings_feedback.clone(), |el, (msg, is_err)| {
                el.child(fluent_status_infobar(msg, is_err, theme))
            }),
            )
            .child(fluent_scrollbar_overlay(self.settings_page_scroll.clone()))
    }

    fn render_about_page(
        &mut self,
        theme: FluentTheme,
        layout: ResponsiveLayout,
    ) -> impl IntoElement {
        div()
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .px(px(layout.page_pad))
            .pb(px(layout.page_pad))
            .pt(px(if layout.top_nav { layout.page_pad } else { 4.0 }))
            .gap(px(12.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .pb(px(2.0))
                    .child(
                        div()
                            .text_size(if layout.narrow_controls {
                                px(18.0)
                            } else {
                                px(22.0)
                            })
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text_primary)
                            .child("Acerca"),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(theme.text_secondary)
                            .child("Información de la aplicación y créditos."),
                    ),
            )
            // Hero App Identity Card
            .child(
                fluent_card(theme)
                    .flex()
                    .items_center()
                    .gap(px(16.0))
                    .p(px(18.0))
                    .child(
                        img(self.app_icons.lg.clone())
                            .size(px(56.0)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(3.0))
                            .child(
                                div()
                                    .text_size(px(18.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text_primary)
                                    .child("Unir"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(theme.text_secondary)
                                    .child("Atajos de texto y acciones rápidas para Windows."),
                            ),
                    ),
            )
            // Author & Version Details Card
            .child(
                fluent_card(theme)
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .child(about_detail_row("Hecho por", "Hugo Favela", theme, false))
                    .child(div().w_full().h(px(1.0)).bg(theme.divider))
                    .child(about_detail_row("Versión", APP_VERSION, theme, true)),
            )
    }

    fn render_confirm_quit_modal(
        &mut self,
        theme: FluentTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .id("quit-modal-backdrop")
            .absolute()
            .inset_0()
            .bg(gpui::rgba(0x00000078))
            .flex()
            .items_center()
            .justify_center()
            .p(px(16.0))
            .on_click(cx.listener(|this, _, _, cx| {
                this.confirm_quit_open = false;
                cx.notify();
            }))
            .child(
                div()
                    .id("quit-modal-dialog")
                    .w(px(380.0))
                    .max_w_full()
                    .rounded(px(8.0))
                    .bg(theme.flyout_bg)
                    .border_1()
                    .border_color(theme.flyout_border)
                    .shadow_lg()
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .on_click(|_, _, cx| {
                        cx.stop_propagation();
                    })
                    .child(
                        div()
                            .p(px(20.0))
                            .flex()
                            .flex_col()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_size(px(16.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text_primary)
                                    .child("¿Cerrar Unir?"),
                            )
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .text_color(theme.text_secondary)
                                    .child("¿En verdad quieres cerrar la aplicación completamente? Tus atajos globales dejarán de funcionar hasta que la vuelvas a abrir."),
                            ),
                    )
                    .child(
                        div()
                            .px(px(20.0))
                            .py(px(14.0))
                            .bg(theme.card_bg)
                            .border_t_1()
                            .border_color(theme.divider)
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(px(8.0))
                            .child(fluent_standard_button(
                                "modal-quit-cancel",
                                "Cancelar",
                                theme,
                                cx.listener(|this, _, _, cx| {
                                    this.confirm_quit_open = false;
                                    cx.notify();
                                }),
                            ))
                            .child(
                                div()
                                    .id("modal-quit-confirm")
                                    .px(px(14.0))
                                    .py(px(6.0))
                                    .rounded(px(4.0))
                                    .bg(rgb(0xc42b1c))
                                    .hover(|s| s.bg(rgb(0xa82215)))
                                    .cursor_pointer()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(0xffffff))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.quit_completely(cx);
                                    }))
                                    .child("Sí, cerrar"),
                            ),
                    ),
            )
    }

    fn render_left_nav_rail(
        &mut self,
        theme: FluentTheme,
        global_on: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .w(px(205.0))
            .h_full()
            .flex()
            .flex_col()
            .justify_between()
            .p(px(12.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(14.0))
                    .child(
                        div()
                            .window_control_area(WindowControlArea::Drag)
                            .px(px(8.0))
                            .py(px(6.0))
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(
                                img(self.app_icons.md.clone())
                                    .size(px(28.0)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .text_size(px(14.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.text_primary)
                                            .child("Unir"),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(5.0))
                                            .child(
                                                div()
                                                    .size(px(6.0))
                                                    .rounded_full()
                                                    .bg(if global_on {
                                                        theme.success_fg
                                                    } else {
                                                        theme.caution_fg
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(11.0))
                                                    .text_color(theme.text_secondary)
                                                    .child(if global_on {
                                                        "Activo"
                                                    } else {
                                                        "Pausado"
                                                    }),
                                            ),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(3.0))
                            .child(fluent_nav_item(
                                "nav-snippets",
                                "Atajos",
                                self.active_page == ActivePage::Snippets,
                                theme,
                                cx.listener(|this, _, _, cx| {
                                    this.navigate_to(ActivePage::Snippets, cx);
                                }),
                            ))
                            .child(fluent_nav_item(
                                "nav-actions",
                                "Acciones",
                                self.active_page == ActivePage::Actions,
                                theme,
                                cx.listener(|this, _, _, cx| {
                                    this.navigate_to(ActivePage::Actions, cx);
                                }),
                            ))
                            .child(fluent_nav_item(
                                "nav-settings",
                                "Ajustes",
                                self.active_page == ActivePage::Settings,
                                theme,
                                cx.listener(|this, _, _, cx| {
                                    this.navigate_to(ActivePage::Settings, cx);
                                }),
                            ))
                            .child(fluent_nav_item(
                                "nav-about",
                                "Acerca",
                                self.active_page == ActivePage::About,
                                theme,
                                cx.listener(|this, _, _, cx| {
                                    this.navigate_to(ActivePage::About, cx);
                                }),
                            )),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .pt(px(10.0))
                    .border_t_1()
                    .border_color(theme.divider)
                    .child(
                        div()
                            .px(px(8.0))
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(theme.text_secondary)
                                    .child("Servicio"),
                            )
                            .child(fluent_toggle_switch(
                                "nav-switch-global",
                                global_on,
                                "",
                                theme,
                                cx.listener(|this, _, _, cx| {
                                    this.toggle_global_enabled(cx);
                                }),
                            )),
                    )
                    .child(
                        div()
                            .px(px(8.0))
                            .font_family("Consolas")
                            .text_size(px(11.0))
                            .text_color(theme.text_tertiary)
                            .child(format!("v{APP_VERSION}")),
                    )
                    .child(
                        div()
                            .id("nav-quit")
                            .w_full()
                            .py(px(7.0))
                            .rounded(px(4.0))
                            .bg(theme.control_bg)
                            .hover(move |s| s.bg(theme.critical_bg))
                            .border_1()
                            .border_color(theme.control_border)
                            .flex()
                            .justify_center()
                            .cursor_pointer()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.critical_fg)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.confirm_quit_open = true;
                                cx.notify();
                            }))
                            .child("Cerrar"),
                    ),
            )
    }

    fn render_top_nav_bar(
        &mut self,
        theme: FluentTheme,
        layout: ResponsiveLayout,
        global_on: bool,
        is_maximized: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .w_full()
            .min_h(px(36.0))
            .flex()
            .items_center()
            .justify_between()
            .bg(theme.mica_bg)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .pl(px(10.0))
                    .py(px(4.0))
                    .child(
                        div()
                            .window_control_area(WindowControlArea::Drag)
                            .flex()
                            .items_center()
                            .pr(px(4.0))
                            .child(
                                img(self.app_icons.sm.clone())
                                    .size(px(22.0)),
                            ),
                    )
                    .child(fluent_top_nav_item(
                        "top-nav-snippets",
                        "Atajos",
                        self.active_page == ActivePage::Snippets,
                        theme,
                        cx.listener(|this, _, _, cx| {
                            this.navigate_to(ActivePage::Snippets, cx);
                        }),
                    ))
                    .child(fluent_top_nav_item(
                        "top-nav-actions",
                        "Acciones",
                        self.active_page == ActivePage::Actions,
                        theme,
                        cx.listener(|this, _, _, cx| {
                            this.navigate_to(ActivePage::Actions, cx);
                        }),
                    ))
                    .child(fluent_top_nav_item(
                        "top-nav-settings",
                        "Ajustes",
                        self.active_page == ActivePage::Settings,
                        theme,
                        cx.listener(|this, _, _, cx| {
                            this.navigate_to(ActivePage::Settings, cx);
                        }),
                    ))
                    .child(fluent_top_nav_item(
                        "top-nav-about",
                        "Acerca",
                        self.active_page == ActivePage::About,
                        theme,
                        cx.listener(|this, _, _, cx| {
                            this.navigate_to(ActivePage::About, cx);
                        }),
                    )),
            )
            // Seamless draggable titlebar spacer
            .child(
                div()
                    .window_control_area(WindowControlArea::Drag)
                    .flex_1()
                    .min_w(px(16.0))
                    .h(px(36.0)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .pr(px(4.0))
                            .child(fluent_toggle_switch(
                                "top-switch-global",
                                global_on,
                                if layout.narrow_controls {
                                    ""
                                } else if global_on {
                                    "Activo"
                                } else {
                                    "Pausado"
                                },
                                theme,
                                cx.listener(|this, _, _, cx| {
                                    this.toggle_global_enabled(cx);
                                }),
                            )),
                    )
                    .child(fluent_window_controls(
                        is_maximized,
                        theme,
                        cx.listener(|this, _, _, _| {
                            this.minimize_to_tray();
                        }),
                    )),
            )
    }
}

impl Render for UnirApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = FluentTheme::current(window.appearance());
        let layout = ResponsiveLayout::from_window(window);
        let global_on = self.engine.is_global_enabled();
        let is_maximized = window.is_maximized();

        let page_content = match self.active_page {
            ActivePage::Snippets => self
                .render_snippets_page(theme, layout, cx)
                .into_any_element(),
            ActivePage::Actions => self
                .render_actions_page(theme, layout, cx)
                .into_any_element(),
            ActivePage::Settings => self
                .render_settings_page(theme, layout, cx)
                .into_any_element(),
            ActivePage::About => self.render_about_page(theme, layout).into_any_element(),
        };

        // Windows 11 Settings style smooth slide-up + fade-in transition.
        // Starting the clock on Frame 1 (after Frame 0 shapes text/lists) prevents any jump on heavy views like Atajos.
        const TRANSITION_DURATION: Duration = Duration::from_millis(240);
        const TRANSITION_TRAVEL_PX: f32 = 22.0;

        let (offset_y, alpha) = match self.page_transition {
            PageTransition::Idle => (0.0, 1.0),
            PageTransition::Pending => {
                // Start the animation timer on the next frame, once initial layout/text shaping finishes
                let entity = cx.entity().downgrade();
                window.on_next_frame(move |_window, cx| {
                    if let Some(view) = entity.upgrade() {
                        view.update(cx, |this, cx| {
                            if matches!(this.page_transition, PageTransition::Pending) {
                                this.page_transition = PageTransition::Running(Instant::now());
                                cx.notify();
                            }
                        });
                    }
                });
                (TRANSITION_TRAVEL_PX, 0.0)
            }
            PageTransition::Running(started_at) => {
                let t = (started_at.elapsed().as_secs_f32()
                    / TRANSITION_DURATION.as_secs_f32())
                    .clamp(0.0, 1.0);
                if t >= 1.0 {
                    self.page_transition = PageTransition::Idle;
                    (0.0, 1.0)
                } else {
                    let eased = 1.0 - (1.0 - t).powi(3);
                    let y = (1.0 - eased) * TRANSITION_TRAVEL_PX;
                    let opacity = (0.08 + eased * 1.25).min(1.0);
                    let entity = cx.entity().downgrade();
                    window.on_next_frame(move |_window, cx| {
                        if let Some(view) = entity.upgrade() {
                            view.update(cx, |this, cx| {
                                if matches!(this.page_transition, PageTransition::Running(_)) {
                                    cx.notify();
                                }
                            });
                        }
                    });
                    (y, opacity)
                }
            }
        };

        let animated_page = div()
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(px(0.0))
                    .w_full()
                    .flex()
                    .flex_col()
                    .top(px(offset_y))
                    .opacity(alpha)
                    .child(page_content),
            );

        let main_shell = if layout.top_nav {
            // Compact / Medium Windows 11 NavigationView (Top Mode with docked window controls)
            div()
                .size_full()
                .flex()
                .flex_col()
                .font_family("Segoe UI")
                .bg(theme.mica_bg)
                .text_color(theme.text_primary)
                .child(self.render_top_nav_bar(theme, layout, global_on, is_maximized, cx))
                .child(
                    div()
                        .flex_1()
                        .min_h(px(0.0))
                        .w_full()
                        .flex()
                        .flex_col()
                        .bg(theme.layer_bg)
                        .border_t_1()
                        .border_color(theme.card_border)
                        .child(animated_page),
                )
        } else {
            // Wide Windows 11 NavigationView (Full-bleed Left Rail + integrated top-right caption controls)
            div()
                .size_full()
                .flex()
                .font_family("Segoe UI")
                .bg(theme.mica_bg)
                .text_color(theme.text_primary)
                .child(self.render_left_nav_rail(theme, global_on, cx))
                .child(
                    div()
                        .flex_1()
                        .h_full()
                        .min_w(px(0.0))
                        .flex()
                        .flex_col()
                        .bg(theme.layer_bg)
                        .border_l_1()
                        .border_color(theme.card_border)
                        // Integrated seamless drag strip + docked Win11 Min/Max/Close buttons
                        .child(
                            div()
                                .w_full()
                                .h(px(32.0))
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .window_control_area(WindowControlArea::Drag)
                                        .flex_1()
                                        .h_full(),
                                )
                                .child(fluent_window_controls(
                                    is_maximized,
                                    theme,
                                    cx.listener(|this, _, _, _| {
                                        this.minimize_to_tray();
                                    }),
                                )),
                        )
                        .child(animated_page),
                )
        };

        div()
            .relative()
            .size_full()
            .child(main_shell)
            .when(self.confirm_quit_open, |el| {
                el.child(self.render_confirm_quit_modal(theme, cx))
            })
    }
}

fn about_detail_row(
    label: &'static str,
    value: &'static str,
    theme: FluentTheme,
    monospace: bool,
) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .child(
            div()
                .text_size(px(13.0))
                .text_color(theme.text_secondary)
                .child(label),
        )
        .child(
            div()
                .font_family(if monospace { "Consolas" } else { "Segoe UI" })
                .text_size(px(13.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.text_primary)
                .child(value),
        )
}

fn caption_icon_font() -> &'static str {
    static FONT: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
    FONT.get_or_init(|| {
        if std::path::Path::new(r"C:\Windows\Fonts\SegoeIcons.ttf").exists() {
            "Segoe Fluent Icons"
        } else {
            "Segoe MDL2 Assets"
        }
    })
}

fn fluent_window_controls(
    is_maximized: bool,
    theme: FluentTheme,
    on_minimize: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let max_glyph = if is_maximized { "\u{E923}" } else { "\u{E922}" };
    let icon_font = caption_icon_font();

    div()
        .flex()
        .items_center()
        .h(px(32.0))
        .child(
            div()
                .id("win-ctrl-min")
                .w(px(46.0))
                .h(px(32.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(move |s| s.bg(theme.nav_hover_bg))
                .font_family(icon_font)
                .text_size(px(10.0))
                .text_color(theme.text_primary)
                .on_click(on_minimize)
                .child("\u{E921}"),
        )
        .child(
            div()
                .id("win-ctrl-max")
                .window_control_area(WindowControlArea::Max)
                .w(px(46.0))
                .h(px(32.0))
                .flex()
                .items_center()
                .justify_center()
                .hover(move |s| s.bg(theme.nav_hover_bg))
                .font_family(icon_font)
                .text_size(px(10.0))
                .text_color(theme.text_primary)
                .child(max_glyph),
        )
        .child(
            div()
                .id("win-ctrl-close")
                .window_control_area(WindowControlArea::Close)
                .w(px(46.0))
                .h(px(32.0))
                .flex()
                .items_center()
                .justify_center()
                .hover(|s| s.bg(rgb(0xc42b1c)).text_color(rgb(0xffffff)))
                .font_family(icon_font)
                .text_size(px(10.0))
                .text_color(theme.text_primary)
                .child("\u{E8BB}"),
        )
}

// ── FLUENT UI BUILDING BLOCKS ─────────────────────────────────────────────────

fn fluent_card(theme: FluentTheme) -> gpui::Div {
    div()
        .w_full()
        .flex_shrink_0()
        .rounded(px(6.0))
        .bg(theme.card_bg)
        .border_1()
        .border_color(theme.card_border)
        .px(px(14.0))
        .py(px(12.0))
}

fn fluent_nav_item(
    id: &'static str,
    label: &'static str,
    selected: bool,
    theme: FluentTheme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .w_full()
        .flex()
        .items_center()
        .gap(px(10.0))
        .px(px(8.0))
        .py(px(8.0))
        .rounded(px(4.0))
        .bg(if selected {
            theme.nav_selected_bg
        } else {
            gpui::rgba(0x00000000)
        })
        .hover(move |s| s.bg(theme.nav_hover_bg))
        .cursor_pointer()
        .on_click(on_click)
        .child(
            div()
                .w(px(3.0))
                .h(px(16.0))
                .rounded_full()
                .bg(if selected {
                    theme.accent
                } else {
                    gpui::rgba(0x00000000)
                }),
        )
        .child(
            div()
                .text_size(px(13.5))
                .font_weight(if selected {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                })
                .text_color(theme.text_primary)
                .child(label),
        )
}

fn fluent_top_nav_item(
    id: &'static str,
    label: &'static str,
    selected: bool,
    theme: FluentTheme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .flex()
        .flex_col()
        .items_center()
        .gap(px(3.0))
        .px(px(10.0))
        .py(px(5.0))
        .rounded(px(4.0))
        .bg(if selected {
            theme.nav_selected_bg
        } else {
            gpui::rgba(0x00000000)
        })
        .hover(move |s| s.bg(theme.nav_hover_bg))
        .cursor_pointer()
        .on_click(on_click)
        .child(
            div()
                .text_size(px(12.5))
                .font_weight(if selected {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                })
                .text_color(theme.text_primary)
                .child(label),
        )
        .child(
            div()
                .w(px(18.0))
                .h(px(2.5))
                .rounded_full()
                .bg(if selected {
                    theme.accent
                } else {
                    gpui::rgba(0x00000000)
                }),
        )
}

fn fluent_checkbox(
    id: &'static str,
    checked: bool,
    label: &'static str,
    theme: FluentTheme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(8.0))
        .py(px(2.0))
        .cursor_pointer()
        .on_click(on_click)
        .child(
            div()
                .size(px(18.0))
                .rounded(px(4.0))
                .bg(if checked {
                    theme.accent
                } else {
                    theme.switch_off_bg
                })
                .border_1()
                .border_color(if checked {
                    theme.accent
                } else {
                    theme.switch_off_border
                })
                .flex()
                .items_center()
                .justify_center()
                .when(checked, |el| {
                    el.text_size(px(11.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme.accent_text)
                        .child("✓")
                }),
        )
        .child(
            div()
                .text_size(px(12.5))
                .text_color(theme.text_primary)
                .child(label),
        )
}

fn fluent_toggle_switch(
    id: &'static str,
    checked: bool,
    label: &'static str,
    theme: FluentTheme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(8.0))
        .cursor_pointer()
        .on_click(on_click)
        .when(!label.is_empty(), |el| {
            el.child(
                div()
                    .text_size(px(12.5))
                    .text_color(theme.text_primary)
                    .child(label),
            )
        })
        .child(
            div()
                .w(px(40.0))
                .h(px(20.0))
                .px(px(3.0))
                .rounded_full()
                .bg(if checked {
                    theme.accent
                } else {
                    theme.switch_off_bg
                })
                .border_1()
                .border_color(if checked {
                    theme.accent
                } else {
                    theme.switch_off_border
                })
                .flex()
                .items_center()
                .when(checked, |el| el.justify_end())
                .when(!checked, |el| el.justify_start())
                .child(
                    div()
                        .size(px(12.0))
                        .rounded_full()
                        .bg(if checked {
                            theme.accent_text
                        } else {
                            theme.switch_off_knob
                        }),
                ),
        )
}

fn fluent_radio_option(
    id: &'static str,
    title: &'static str,
    desc: &'static str,
    selected: bool,
    theme: FluentTheme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .flex_1()
        .min_w(px(0.0))
        .flex()
        .items_start()
        .gap(px(10.0))
        .p(px(6.0))
        .rounded(px(4.0))
        .hover(move |s| s.bg(theme.card_hover))
        .cursor_pointer()
        .on_click(on_click)
        .child(
            div()
                .mt(px(1.0))
                .size(px(18.0))
                .rounded_full()
                .bg(if selected {
                    theme.accent
                } else {
                    theme.switch_off_bg
                })
                .border_1()
                .border_color(if selected {
                    theme.accent
                } else {
                    theme.switch_off_border
                })
                .flex()
                .items_center()
                .justify_center()
                .when(selected, |el| {
                    el.child(div().size(px(8.0)).rounded_full().bg(theme.accent_text))
                }),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .gap(px(1.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.text_primary)
                        .child(title),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(theme.text_secondary)
                        .child(desc),
                ),
        )
}

fn fluent_accent_button(
    id: &'static str,
    label: &'static str,
    theme: FluentTheme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .px(px(14.0))
        .py(px(6.0))
        .rounded(px(4.0))
        .bg(theme.accent)
        .hover(move |s| s.bg(theme.accent_hover))
        .cursor_pointer()
        .text_size(px(13.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.accent_text)
        .on_click(on_click)
        .child(label)
}

fn fluent_standard_button(
    id: &'static str,
    label: &'static str,
    theme: FluentTheme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .px(px(12.0))
        .py(px(6.0))
        .rounded(px(4.0))
        .bg(theme.control_bg)
        .hover(move |s| s.bg(theme.control_hover))
        .border_1()
        .border_color(theme.control_border)
        .cursor_pointer()
        .text_size(px(13.0))
        .text_color(theme.text_primary)
        .on_click(on_click)
        .child(label)
}

fn fluent_danger_button(
    id: &'static str,
    label: &'static str,
    theme: FluentTheme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .px(px(12.0))
        .py(px(6.0))
        .rounded(px(4.0))
        .bg(theme.control_bg)
        .hover(move |s| s.bg(theme.critical_bg))
        .border_1()
        .border_color(theme.control_border)
        .cursor_pointer()
        .text_size(px(13.0))
        .text_color(theme.critical_fg)
        .on_click(on_click)
        .child(label)
}

fn fluent_subtle_chip(
    id: &'static str,
    label: &'static str,
    theme: FluentTheme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .px(px(8.0))
        .py(px(3.0))
        .rounded(px(4.0))
        .bg(theme.accent_subtle_bg)
        .hover(move |s| s.bg(theme.control_hover))
        .border_1()
        .border_color(theme.card_border)
        .cursor_pointer()
        .font_family("Consolas")
        .text_size(px(11.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.accent_subtle_text)
        .on_click(on_click)
        .child(label)
}

fn fluent_field_label(text: &'static str, theme: FluentTheme) -> impl IntoElement {
    div()
        .text_size(px(12.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.text_primary)
        .child(text)
}

fn fluent_badge(text: &'static str, bg: Rgba, fg: Rgba) -> impl IntoElement {
    div()
        .px(px(6.0))
        .py(px(1.5))
        .rounded(px(3.0))
        .bg(bg)
        .text_color(fg)
        .font_family("Consolas")
        .text_size(px(10.0))
        .font_weight(FontWeight::SEMIBOLD)
        .child(text)
}

fn fluent_status_infobar(msg: String, is_err: bool, theme: FluentTheme) -> impl IntoElement {
    let (bg, fg, icon) = if is_err {
        (theme.critical_bg, theme.critical_fg, "!")
    } else {
        (theme.success_bg, theme.success_fg, "✓")
    };

    div()
        .w_full()
        .flex()
        .items_center()
        .gap(px(10.0))
        .px(px(12.0))
        .py(px(9.0))
        .rounded(px(5.0))
        .bg(bg)
        .border_1()
        .border_color(theme.card_border)
        .child(
            div()
                .size(px(16.0))
                .rounded_full()
                .bg(fg)
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(10.0))
                .font_weight(FontWeight::BOLD)
                .text_color(if theme.is_dark {
                    gpui::rgb(0x141414)
                } else {
                    gpui::rgb(0xffffff)
                })
                .child(icon),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .text_size(px(12.5))
                .text_color(theme.text_primary)
                .child(msg),
        )
}

fn extract_hwnd(window: &Window) -> isize {
    if let Ok(handle) = HasWindowHandle::window_handle(window)
        && let RawWindowHandle::Win32(win32) = handle.as_raw()
    {
        return win32.hwnd.get();
    }
    0
}

fn main() {
    // Keep only one active Unir instance; if one is already running (even in tray), restore it and exit
    let Some(_single_instance) = acquire_single_instance_or_wake() else {
        return;
    };

    let start_minimized = std::env::args().any(|arg| arg == "--minimized");
    let config = AppConfig::load();
    set_transparency_enabled(config.transparency);
    let initial_bg = if config.transparency {
        WindowBackgroundAppearance::Blurred
    } else {
        WindowBackgroundAppearance::Opaque
    };

    let engine = Arc::new(EngineHandle::start(
        config.snippets.clone(),
        config.actions.clone(),
        config.action_format,
        config.global_enabled,
        config.palette_enabled,
    ));
    let tray = Arc::new(TrayHandle::start(engine.global_enabled_flag()));
    let allow_quit = Arc::new(AtomicBool::new(false));
    let app_icons = AppIcons::load();

    let engine_cleanup = engine.clone();
    let tray_cleanup = tray.clone();

    Application::new().run(move |cx: &mut App| {
        bind_text_input_keys(cx);
        bind_palette_keys(cx);

        // Pre-create the Floating Quick Palette window hidden so Ctrl + Alt + Space opens it instantly (<10ms)
        let palette_bounds = Bounds::centered(None, size(px(580.0), px(420.0)), cx);
        let engine_for_palette = engine.clone();
        let icon_for_palette = app_icons.sm.clone();
        let allow_quit_palette = allow_quit.clone();

        let palette_window = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(palette_bounds)),
                    window_background: initial_bg,
                    titlebar: Some(TitlebarOptions {
                        title: Some(SharedString::from("Unir Palette")),
                        appears_transparent: true,
                        ..Default::default()
                    }),
                    show: false,
                    focus: false,
                    ..Default::default()
                },
                move |window, cx| {
                    let palette_hwnd = extract_hwnd(window);
                    configure_palette_window(palette_hwnd);
                    hide_window(palette_hwnd);
                    engine_for_palette.set_palette_hwnd(palette_hwnd);

                    let allow_quit_close = allow_quit_palette.clone();
                    window.on_window_should_close(cx, move |_window, _cx| {
                        if allow_quit_close.load(Ordering::SeqCst) {
                            true
                        } else {
                            hide_window(palette_hwnd);
                            false
                        }
                    });

                    cx.new(|cx| {
                        PaletteView::new(
                            engine_for_palette.clone(),
                            icon_for_palette.clone(),
                            palette_hwnd,
                            window,
                            cx,
                        )
                    })
                },
            )
            .expect("No se pudo crear la ventana de la paleta rápida");

        let bounds = Bounds::centered(None, size(px(980.0), px(660.0)), cx);

        let engine_for_window = engine.clone();
        let tray_for_window = tray.clone();
        let allow_quit_for_window = allow_quit.clone();
        let icons_for_window = app_icons.clone();

        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(460.0), px(460.0))),
                window_background: initial_bg,
                titlebar: Some(TitlebarOptions {
                    title: Some(SharedString::from("Unir")),
                    appears_transparent: true,
                    ..Default::default()
                }),
                show: !start_minimized,
                ..Default::default()
            },
            move |window, cx| {
                let own_hwnd = extract_hwnd(window);
                apply_window_icon(own_hwnd);
                engine_for_window.set_own_hwnd(own_hwnd);
                tray_for_window.set_main_hwnd(own_hwnd);

                if start_minimized {
                    hide_window(own_hwnd);
                } else {
                    show_and_focus_window(own_hwnd);
                }

                let allow_quit_close = allow_quit_for_window.clone();
                let tray_for_close = tray_for_window.clone();
                window.on_window_should_close(cx, move |_window, _cx| {
                    if allow_quit_close.load(Ordering::SeqCst) {
                        true
                    } else {
                        hide_window(own_hwnd);
                        tray_for_close.show_minimized_notification();
                        false
                    }
                });

                cx.new(|cx| {
                    UnirApp::new(
                        config.clone(),
                        engine_for_window.clone(),
                        tray_for_window.clone(),
                        allow_quit_for_window.clone(),
                        own_hwnd,
                        icons_for_window.clone(),
                        palette_window,
                        cx,
                    )
                })
            },
        )
        .expect("No se pudo abrir la ventana principal de Unir");

        if !start_minimized {
            cx.activate(true);
        }
    });

    engine_cleanup.stop();
    tray_cleanup.shutdown();
}
