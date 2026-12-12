use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    App, Context, Entity, FocusHandle, Focusable, FontWeight, Image, InteractiveElement,
    IntoElement, KeyBinding, ParentElement, Render, Rgba, StatefulInteractiveElement, Styled,
    Window, actions, div, img, point, prelude::*, px,
};

use crate::engine::EngineHandle;
use crate::model::{Action, ExpandMode, Snippet};
use crate::scrollbar::{FluentScrollState, fluent_scrollbar_overlay};
use crate::text_input::{Down, Enter, TextInput, Up};
use crate::theme::FluentTheme;
use crate::tray::{
    ensure_palette_focus, focus_hwnd_only, hide_window, is_window_visible,
    show_palette_on_active_monitor,
};

actions!(unir_palette, [PaletteDismiss]);

#[derive(Debug, Clone)]
enum PaletteEntry {
    Snippet(Snippet),
    Action(Action),
}

pub fn bind_palette_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("escape", PaletteDismiss, Some("QuickPalette")),
        KeyBinding::new("up", Up, Some("QuickPalette")),
        KeyBinding::new("down", Down, Some("QuickPalette")),
        KeyBinding::new("enter", Enter, Some("QuickPalette")),
    ]);
}

pub struct PaletteView {
    engine: Arc<EngineHandle>,
    app_icon: Arc<Image>,
    palette_hwnd: isize,
    target_hwnd: isize,
    visible: bool,
    opened_at: Instant,
    focus_handle: FocusHandle,
    search_input: Entity<TextInput>,
    selected_index: usize,
    scroll_state: FluentScrollState,
}

impl PaletteView {
    pub fn new(
        engine: Arc<EngineHandle>,
        app_icon: Arc<Image>,
        palette_hwnd: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search_input = cx.new(|cx| {
            TextInput::new(
                "palette-search-input",
                "Buscar atajo o acción... (Enter para ejecutar)",
                cx,
            )
        });

        cx.observe(&search_input, |this, _, cx| {
            this.selected_index = 0;
            this.scroll_state.handle.set_offset(point(px(0.0), px(0.0)));
            cx.notify();
        })
        .detach();

        // Ensure search input always gets focus on activation, and auto-dismiss when clicking outside
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                if this.visible {
                    let input_focus = this.search_input.read(cx).focus_handle(cx);
                    window.focus(&input_focus);
                    cx.notify();
                }
            } else if this.visible && this.opened_at.elapsed() > Duration::from_millis(260) {
                this.visible = false;
                hide_window(this.palette_hwnd);
                cx.notify();
            }
        })
        .detach();

        Self {
            engine,
            app_icon,
            palette_hwnd,
            target_hwnd: 0,
            visible: false,
            opened_at: Instant::now(),
            focus_handle: cx.focus_handle(),
            search_input,
            selected_index: 0,
            scroll_state: FluentScrollState::new(),
        }
    }

    pub fn open_or_toggle(
        &mut self,
        prev_fg_hwnd: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.visible && is_window_visible(self.palette_hwnd) {
            if self.opened_at.elapsed() < Duration::from_millis(220) {
                return;
            }
            self.hide_and_restore(cx);
            return;
        }

        if prev_fg_hwnd != 0 && prev_fg_hwnd != self.palette_hwnd {
            self.target_hwnd = prev_fg_hwnd;
        }

        self.selected_index = 0;
        self.visible = true;
        self.opened_at = Instant::now();
        self.scroll_state.handle.set_offset(point(px(0.0), px(0.0)));
        self.search_input
            .update(cx, |input, cx| input.set_text("", cx));

        show_palette_on_active_monitor(self.palette_hwnd);
        window.activate_window();
        let input_focus = self.search_input.read(cx).focus_handle(cx);
        window.focus(&input_focus);
        cx.notify();

        // Reinforce OS + GPUI focus after Ctrl+Alt+Space key-up settles on Windows
        let opened_at = self.opened_at;
        let palette_hwnd = self.palette_hwnd;
        let entity = cx.entity().downgrade();
        window
            .spawn(cx, async move |cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(45))
                    .await;
                let _ = cx.update(|window, cx| {
                    if let Some(view) = entity.upgrade() {
                        view.update(cx, |this, cx| {
                            if this.visible
                                && this.opened_at == opened_at
                                && is_window_visible(palette_hwnd)
                            {
                                ensure_palette_focus(palette_hwnd);
                                window.activate_window();
                                let focus = this.search_input.read(cx).focus_handle(cx);
                                window.focus(&focus);
                                cx.notify();
                            }
                        });
                    }
                });
            })
            .detach();
    }

    pub fn hide_silently(&mut self, cx: &mut Context<Self>) {
        self.visible = false;
        hide_window(self.palette_hwnd);
        cx.notify();
    }

    pub fn refresh_theme(&mut self, cx: &mut Context<Self>) {
        self.search_input.update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    fn hide_and_restore(&mut self, cx: &mut Context<Self>) {
        self.visible = false;
        hide_window(self.palette_hwnd);
        if self.target_hwnd != 0 && self.target_hwnd != self.palette_hwnd {
            focus_hwnd_only(self.target_hwnd);
        }
        cx.notify();
    }

    fn filtered_entries(&self, cx: &App) -> Vec<PaletteEntry> {
        let query = self.search_input.read(cx).text().trim().to_lowercase();
        let mut results = Vec::new();

        for s in self.engine.snippets_snapshot().into_iter().filter(|s| s.enabled) {
            let matches = query.is_empty()
                || s.trigger.to_lowercase().contains(&query)
                || s.replacement.to_lowercase().contains(&query)
                || s.mode.code_name().to_lowercase().contains(&query);
            if matches {
                results.push(PaletteEntry::Snippet(s));
            }
        }

        for a in self
            .engine
            .actions_snapshot()
            .into_iter()
            .filter(|a| a.enabled && !a.steps.is_empty())
        {
            let summary = a.pipeline_summary().to_lowercase();
            let matches = query.is_empty()
                || a.trigger.to_lowercase().contains(&query)
                || summary.contains(&query)
                || "accion".contains(&query)
                || "acción".contains(&query);
            if matches {
                results.push(PaletteEntry::Action(a));
            }
        }

        results
    }

    fn confirm_entry(&mut self, entry: PaletteEntry, cx: &mut Context<Self>) {
        self.visible = false;
        hide_window(self.palette_hwnd);
        match entry {
            PaletteEntry::Snippet(snippet) => {
                self.engine
                    .execute_snippet_for_window(snippet, self.target_hwnd);
            }
            PaletteEntry::Action(action) => {
                self.engine
                    .execute_action_for_window(action, self.target_hwnd);
            }
        }
        cx.notify();
    }

    fn on_up(&mut self, _: &Up, _: &mut Window, cx: &mut Context<Self>) {
        let count = self.filtered_entries(cx).len();
        if count == 0 {
            return;
        }
        self.selected_index = if self.selected_index == 0 {
            count - 1
        } else {
            self.selected_index - 1
        };
        self.scroll_state.handle.scroll_to_item(self.selected_index);
        cx.notify();
    }

    fn on_down(&mut self, _: &Down, _: &mut Window, cx: &mut Context<Self>) {
        let count = self.filtered_entries(cx).len();
        if count == 0 {
            return;
        }
        self.selected_index = (self.selected_index + 1) % count;
        self.scroll_state.handle.scroll_to_item(self.selected_index);
        cx.notify();
    }

    fn on_enter(&mut self, _: &Enter, _: &mut Window, cx: &mut Context<Self>) {
        let items = self.filtered_entries(cx);
        if let Some(entry) = items.get(self.selected_index).cloned() {
            self.confirm_entry(entry, cx);
        }
    }

    fn on_dismiss(&mut self, _: &PaletteDismiss, _: &mut Window, cx: &mut Context<Self>) {
        self.hide_and_restore(cx);
    }
}

impl Focusable for PaletteView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for PaletteView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = FluentTheme::current(window.appearance());
        let items = self.filtered_entries(cx);
        let selected_idx = if items.is_empty() {
            0
        } else {
            self.selected_index.min(items.len() - 1)
        };
        self.selected_index = selected_idx;

        let selected_preview = items.get(selected_idx).map(|entry| match entry {
            PaletteEntry::Snippet(s) => {
                if s.mode == ExpandMode::JOIN_ROWS {
                    let sep = if s.replacement.is_empty() {
                        ","
                    } else {
                        &s.replacement
                    };
                    format!(
                        "Unirá las filas del portapapeles con separador '{}'",
                        sep.replace('\n', "\\n")
                    )
                } else {
                    let one_line = s.replacement.replace('\n', " ↵ ");
                    if one_line.chars().count() > 74 {
                        let cut: String = one_line.chars().take(74).collect();
                        format!("{cut}…")
                    } else {
                        one_line
                    }
                }
            }
            PaletteEntry::Action(a) => {
                format!("Pasos: {}", a.pipeline_summary())
            }
        });

        let rows: Vec<_> = items
            .iter()
            .enumerate()
            .map(|(idx, entry)| {
                let is_selected = idx == selected_idx;
                let entry_clone = entry.clone();

                let (trigger, preview, badge_label, badge_bg, badge_fg, uses_val, uses_cur) =
                    match entry {
                        PaletteEntry::Snippet(snippet) => {
                            let preview = if snippet.mode == ExpandMode::JOIN_ROWS {
                                let sep = if snippet.replacement.is_empty() {
                                    ","
                                } else {
                                    &snippet.replacement
                                };
                                format!("Separador: '{}'", sep.replace('\n', "\\n"))
                            } else {
                                let one_line = snippet.replacement.replace('\n', " ↵ ");
                                if one_line.chars().count() > 48 {
                                    let cut: String = one_line.chars().take(48).collect();
                                    format!("{cut}…")
                                } else {
                                    one_line
                                }
                            };
                            let (bg, fg) = match snippet.mode {
                                ExpandMode::PASTE => {
                                    (theme.accent_subtle_bg, theme.accent_subtle_text)
                                }
                                ExpandMode::WRITING => {
                                    (theme.badge_writing_bg, theme.badge_writing_fg)
                                }
                                ExpandMode::JOIN_ROWS => {
                                    (theme.badge_join_bg, theme.badge_join_fg)
                                }
                            };
                            (
                                snippet.trigger.clone(),
                                preview,
                                snippet.mode.short_label(),
                                bg,
                                fg,
                                snippet.uses_dynamic_value(),
                                snippet.uses_cursor(),
                            )
                        }
                        PaletteEntry::Action(action) => (
                            action.trigger.clone(),
                            action.pipeline_summary(),
                            "ACCIÓN",
                            theme.badge_join_bg,
                            theme.badge_join_fg,
                            false,
                            false,
                        ),
                    };

                div()
                    .id(("palette-row", idx))
                    .w_full()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .px(px(10.0))
                    .py(px(8.0))
                    .rounded(px(6.0))
                    .bg(if is_selected {
                        theme.nav_selected_bg
                    } else {
                        gpui::rgba(0x00000000)
                    })
                    .hover(move |s| s.bg(theme.nav_hover_bg))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.confirm_entry(entry_clone.clone(), cx);
                    }))
                    // Win11 3px accent bar on selected item
                    .child(
                        div()
                            .w(px(3.0))
                            .h(px(22.0))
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
                            .gap(px(2.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .font_family("Consolas")
                                            .text_size(px(13.5))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(theme.text_primary)
                                            .child(trigger),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(4.0))
                                            .when(uses_val, |el| {
                                                el.child(palette_badge(
                                                    "${value}",
                                                    theme.badge_neutral_bg,
                                                    theme.badge_neutral_fg,
                                                ))
                                            })
                                            .when(uses_cur, |el| {
                                                el.child(palette_badge(
                                                    "${cursor}",
                                                    theme.accent_subtle_bg,
                                                    theme.accent_subtle_text,
                                                ))
                                            })
                                            .child(palette_badge(badge_label, badge_bg, badge_fg)),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(theme.text_secondary)
                                    .overflow_hidden()
                                    .child(preview),
                            ),
                    )
            })
            .collect();

        let is_empty = rows.is_empty();

        div()
            .key_context("QuickPalette")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_up))
            .on_action(cx.listener(Self::on_down))
            .on_action(cx.listener(Self::on_enter))
            .on_action(cx.listener(Self::on_dismiss))
            .size_full()
            .flex()
            .flex_col()
            .font_family("Segoe UI")
            .bg(theme.mica_bg)
            .text_color(theme.text_primary)
            .border_1()
            .border_color(theme.flyout_border)
            // ── TOP SEARCH HEADER ─────────────────────────────────────────────
            .child(
                div()
                    .w_full()
                    .px(px(14.0))
                    .py(px(12.0))
                    .bg(theme.card_bg)
                    .border_b_1()
                    .border_color(theme.divider)
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(img(self.app_icon.clone()).size(px(24.0)))
                    .child(div().flex_1().min_w(px(0.0)).child(self.search_input.clone())),
            )
            // ── SCROLLABLE RESULTS LIST ───────────────────────────────────────
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(px(0.0))
                    .bg(theme.layer_bg)
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .id("palette-list-scroll")
                            .flex_1()
                            .min_h(px(0.0))
                            .p(px(10.0))
                            .pr(px(14.0))
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll_state.handle)
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .when(is_empty, |el| {
                                el.child(
                                    div()
                                        .w_full()
                                        .py(px(28.0))
                                        .flex()
                                        .justify_center()
                                        .text_size(px(13.0))
                                        .text_color(theme.text_tertiary)
                                        .child("No hay atajos ni acciones habilitadas que coincidan."),
                                )
                            })
                            .children(rows),
                    )
                    .child(fluent_scrollbar_overlay(self.scroll_state.clone())),
            )
            // ── FOOTER PREVIEW & KEYBOARD HINTS ───────────────────────────────
            .child(
                div()
                    .w_full()
                    .px(px(14.0))
                    .py(px(8.0))
                    .bg(theme.card_bg)
                    .border_t_1()
                    .border_color(theme.divider)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .text_size(px(11.5))
                            .text_color(theme.text_secondary)
                            .child(
                                selected_preview
                                    .unwrap_or_else(|| "Unir · Paleta rápida".into()),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(theme.text_tertiary)
                            .child("↑↓ Navegar · Enter Ejecutar · Esc Cerrar"),
                    ),
            )
    }
}

fn palette_badge(text: &'static str, bg: Rgba, fg: Rgba) -> impl IntoElement {
    div()
        .px(px(6.0))
        .py(px(2.0))
        .rounded(px(3.0))
        .bg(bg)
        .text_color(fg)
        .font_family("Consolas")
        .text_size(px(10.0))
        .font_weight(FontWeight::SEMIBOLD)
        .child(text)
}
