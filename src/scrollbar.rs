use std::cell::RefCell;
use std::rc::Rc;

use gpui::{
    App, BorderStyle, Bounds, Corners, DispatchPhase, Edges, Element, ElementId, GlobalElementId,
    IntoElement, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    ScrollHandle, Style, Window, div, point, prelude::*, px, quad, relative, rgba, size,
    transparent_black,
};

use crate::theme::FluentTheme;

#[derive(Default)]
struct DragState {
    dragging: bool,
    hovered: bool,
    drag_start_y: f32,
    drag_start_scroll: f32,
}

#[derive(Clone, Default)]
pub struct FluentScrollState {
    pub handle: ScrollHandle,
    drag: Rc<RefCell<DragState>>,
}

impl FluentScrollState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_handle(handle: ScrollHandle) -> Self {
        Self {
            handle,
            drag: Rc::new(RefCell::new(DragState::default())),
        }
    }
}

/// Renders a Windows 11 Fluent overlay vertical scrollbar on the right edge of its `relative()` parent.
/// Automatically hides itself completely (no paint, no mouse interception) whenever content fits without scrolling.
pub fn fluent_scrollbar_overlay(state: FluentScrollState) -> impl IntoElement {
    div()
        .absolute()
        .top_0()
        .bottom_0()
        .right_0()
        .w(px(12.0))
        .child(FluentScrollbarElement { state })
}

struct FluentScrollbarElement {
    state: FluentScrollState,
}

impl IntoElement for FluentScrollbarElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for FluentScrollbarElement {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.0).into();
        style.size.height = relative(1.0).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Self::PrepaintState {
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        _cx: &mut App,
    ) {
        let max_offset_y = f32::from(self.state.handle.max_offset().height);
        let viewport_h = f32::from(bounds.size.height);

        // Only render and intercept input when content genuinely overflows
        if max_offset_y <= 1.0 || viewport_h <= 16.0 {
            let mut drag = self.state.drag.borrow_mut();
            drag.dragging = false;
            drag.hovered = false;
            return;
        }

        let theme = FluentTheme::current(window.appearance());
        let content_h = viewport_h + max_offset_y;
        let track_pad = 4.0f32;
        let track_h = (viewport_h - track_pad * 2.0).max(16.0);
        let thumb_h = ((viewport_h / content_h) * track_h).clamp(24.0, track_h);
        let travel = (track_h - thumb_h).max(0.0);

        let current_scroll = (-f32::from(self.state.handle.offset().y)).clamp(0.0, max_offset_y);
        let ratio = if max_offset_y > 0.0 {
            current_scroll / max_offset_y
        } else {
            0.0
        };
        let thumb_top = f32::from(bounds.top()) + track_pad + ratio * travel;

        let (hovered, dragging) = {
            let d = self.state.drag.borrow();
            (d.hovered, d.dragging)
        };
        let active = hovered || dragging;

        // Subtle track background only while hovered or dragging (Fluent 2 behavior)
        if active {
            let track_w = 10.0f32;
            let track_bounds = Bounds::new(
                point(
                    bounds.right() - px(track_w + 1.0),
                    bounds.top() + px(2.0),
                ),
                size(px(track_w), (bounds.size.height - px(4.0)).max(px(8.0))),
            );
            let track_color = if theme.is_dark {
                rgba(0xffffff0f)
            } else {
                rgba(0x0000000d)
            };
            window.paint_quad(quad(
                track_bounds,
                Corners::all(px(5.0)),
                track_color,
                Edges::default(),
                transparent_black(),
                BorderStyle::default(),
            ));
        }

        // Thumb pill (4px idle -> 6px hovered/dragging, native Win11 Fluent style)
        let thumb_w = if active { 6.0f32 } else { 4.0f32 };
        let right_margin = if active { 3.0f32 } else { 3.0f32 };
        let thumb_bounds = Bounds::new(
            point(bounds.right() - px(thumb_w + right_margin), px(thumb_top)),
            size(px(thumb_w), px(thumb_h)),
        );

        let thumb_color = match (theme.is_dark, dragging, hovered) {
            (true, true, _) => rgba(0xffffffb8),
            (true, false, true) => rgba(0xffffff8a),
            (true, false, false) => rgba(0xffffff4d),
            (false, true, _) => rgba(0x00000099),
            (false, false, true) => rgba(0x00000073),
            (false, false, false) => rgba(0x00000040),
        };

        window.paint_quad(quad(
            thumb_bounds,
            Corners::all(px(thumb_w / 2.0)),
            thumb_color,
            Edges::default(),
            transparent_black(),
            BorderStyle::default(),
        ));

        // Mouse Down: drag thumb or jump to clicked position on track
        {
            let handle = self.state.handle.clone();
            let drag_rc = self.state.drag.clone();
            window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble || event.button != MouseButton::Left {
                    return;
                }
                if !bounds.contains(&event.position) {
                    return;
                }

                let mut drag = drag_rc.borrow_mut();
                drag.dragging = true;
                let mouse_y = f32::from(event.position.y);

                if thumb_bounds.contains(&event.position) {
                    drag.drag_start_y = mouse_y;
                    drag.drag_start_scroll = current_scroll;
                } else if travel > 0.0 {
                    let target_top = mouse_y - (f32::from(bounds.top()) + track_pad) - thumb_h * 0.5;
                    let new_ratio = (target_top / travel).clamp(0.0, 1.0);
                    let new_scroll = new_ratio * max_offset_y;
                    let cur_x = handle.offset().x;
                    handle.set_offset(point(cur_x, px(-new_scroll)));
                    drag.drag_start_y = mouse_y;
                    drag.drag_start_scroll = new_scroll;
                }

                cx.stop_propagation();
                window.refresh();
            });
        }

        // Mouse Move: update hover state and smooth thumb dragging
        {
            let handle = self.state.handle.clone();
            let drag_rc = self.state.drag.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, _cx| {
                if phase != DispatchPhase::Bubble {
                    return;
                }

                let mut drag = drag_rc.borrow_mut();
                let now_hovered = bounds.contains(&event.position);
                let mut needs_refresh = false;

                if drag.hovered != now_hovered {
                    drag.hovered = now_hovered;
                    needs_refresh = true;
                }

                if drag.dragging && travel > 0.0 {
                    let delta_y = f32::from(event.position.y) - drag.drag_start_y;
                    let delta_scroll = (delta_y / travel) * max_offset_y;
                    let new_scroll = (drag.drag_start_scroll + delta_scroll).clamp(0.0, max_offset_y);
                    let cur_x = handle.offset().x;
                    handle.set_offset(point(cur_x, px(-new_scroll)));
                    needs_refresh = true;
                }

                if needs_refresh {
                    window.refresh();
                }
            });
        }

        // Mouse Up: end drag
        {
            let drag_rc = self.state.drag.clone();
            window.on_mouse_event(move |event: &MouseUpEvent, phase, window, _cx| {
                if phase != DispatchPhase::Bubble || event.button != MouseButton::Left {
                    return;
                }
                let mut drag = drag_rc.borrow_mut();
                if drag.dragging {
                    drag.dragging = false;
                    window.refresh();
                }
            });
        }
    }
}
