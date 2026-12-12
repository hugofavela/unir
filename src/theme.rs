use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use gpui::{Rgba, WindowAppearance, rgb, rgba};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemePreference {
    System = 0,
    Light = 1,
    Dark = 2,
}

impl ThemePreference {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => ThemePreference::Light,
            2 => ThemePreference::Dark,
            _ => ThemePreference::System,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ThemePreference::System => "Usar configuración de Windows",
            ThemePreference::Light => "Claro",
            ThemePreference::Dark => "Oscuro",
        }
    }
}

static THEME_PREF: AtomicU8 = AtomicU8::new(ThemePreference::System as u8);
static TRANSPARENCY_ENABLED: AtomicBool = AtomicBool::new(true);

pub fn get_theme_preference() -> ThemePreference {
    ThemePreference::from_u8(THEME_PREF.load(Ordering::Relaxed))
}

pub fn set_theme_preference(pref: ThemePreference) {
    THEME_PREF.store(pref as u8, Ordering::Relaxed);
}

pub fn is_transparency_enabled() -> bool {
    TRANSPARENCY_ENABLED.load(Ordering::Relaxed)
}

pub fn set_transparency_enabled(enabled: bool) {
    TRANSPARENCY_ENABLED.store(enabled, Ordering::Relaxed);
}

#[derive(Debug, Clone, Copy)]
pub struct FluentTheme {
    pub is_dark: bool,
    // Surfaces
    pub mica_bg: Rgba,
    pub layer_bg: Rgba,
    pub card_bg: Rgba,
    pub card_hover: Rgba,
    pub card_border: Rgba,
    pub flyout_bg: Rgba,
    pub flyout_border: Rgba,
    pub divider: Rgba,
    // Controls & Inputs
    pub control_bg: Rgba,
    pub control_hover: Rgba,
    pub control_border: Rgba,
    pub input_bg: Rgba,
    pub input_bottom_border: Rgba,
    pub nav_hover_bg: Rgba,
    pub nav_selected_bg: Rgba,
    // Typography
    pub text_primary: Rgba,
    pub text_secondary: Rgba,
    pub text_tertiary: Rgba,
    // Accent (Windows 11 Fluent Blue)
    pub accent: Rgba,
    pub accent_hover: Rgba,
    pub accent_text: Rgba,
    pub accent_subtle_bg: Rgba,
    pub accent_subtle_text: Rgba,
    pub selection_bg: Rgba,
    // Switcher
    pub switch_off_bg: Rgba,
    pub switch_off_border: Rgba,
    pub switch_off_knob: Rgba,
    // Semantic InfoBars / Badges
    pub success_bg: Rgba,
    pub success_fg: Rgba,
    pub caution_fg: Rgba,
    pub critical_bg: Rgba,
    pub critical_fg: Rgba,
    pub badge_neutral_bg: Rgba,
    pub badge_neutral_fg: Rgba,
    pub badge_writing_bg: Rgba,
    pub badge_writing_fg: Rgba,
    pub badge_join_bg: Rgba,
    pub badge_join_fg: Rgba,
}

impl FluentTheme {
    pub fn current(appearance: WindowAppearance) -> Self {
        let is_dark = match get_theme_preference() {
            ThemePreference::Light => false,
            ThemePreference::Dark => true,
            ThemePreference::System => matches!(
                appearance,
                WindowAppearance::Dark | WindowAppearance::VibrantDark
            ),
        };
        let translucent = is_transparency_enabled();
        match (is_dark, translucent) {
            (true, true) => Self::dark_translucent(),
            (true, false) => Self::dark_opaque(),
            (false, true) => Self::light_translucent(),
            (false, false) => Self::light_opaque(),
        }
    }

    pub fn dark_translucent() -> Self {
        Self {
            is_dark: true,
            // Translucent Windows 11 Acrylic layers so desktop wallpaper / windows blur through
            mica_bg: rgba(0x1a1a1ab8),
            layer_bg: rgba(0x242424a8),
            card_bg: rgba(0x3232328c),
            card_hover: rgba(0x404040a6),
            card_border: rgba(0xffffff16),
            flyout_bg: rgba(0x2b2b2bf2),
            flyout_border: rgba(0xffffff24),
            divider: rgba(0xffffff14),

            control_bg: rgba(0x3c3c3c96),
            control_hover: rgba(0x4a4a4ab5),
            control_border: rgba(0xffffff1e),
            input_bg: rgba(0x1818189e),
            input_bottom_border: rgba(0xffffff7a),
            nav_hover_bg: rgba(0xffffff10),
            nav_selected_bg: rgba(0xffffff18),

            text_primary: rgb(0xffffff),
            text_secondary: rgb(0xd0d0d0),
            text_tertiary: rgb(0x9a9a9a),

            accent: rgb(0x60cdff),
            accent_hover: rgb(0x55b9e8),
            accent_text: rgb(0x000000),
            accent_subtle_bg: rgba(0x60cdff26),
            accent_subtle_text: rgb(0x99ebff),
            selection_bg: rgba(0x60cdff44),

            switch_off_bg: rgba(0x1a1a1a78),
            switch_off_border: rgba(0xffffff80),
            switch_off_knob: rgb(0xd8d8d8),

            success_bg: rgba(0x253b22b8),
            success_fg: rgb(0x6ccb5f),
            caution_fg: rgb(0xfce100),
            critical_bg: rgba(0x4a2424c0),
            critical_fg: rgb(0xff99a4),

            badge_neutral_bg: rgba(0xffffff18),
            badge_neutral_fg: rgb(0xe0e0e0),
            badge_writing_bg: rgba(0x6ccb5f28),
            badge_writing_fg: rgb(0x8de097),
            badge_join_bg: rgba(0x38bdf828),
            badge_join_fg: rgb(0x7dd3fc),
        }
    }

    pub fn dark_opaque() -> Self {
        Self {
            is_dark: true,
            mica_bg: rgb(0x202020),
            layer_bg: rgb(0x272727),
            card_bg: rgb(0x2d2d2d),
            card_hover: rgb(0x343434),
            card_border: rgb(0x383838),
            flyout_bg: rgb(0x2c2c2c),
            flyout_border: rgb(0x454545),
            divider: rgb(0x353535),

            control_bg: rgb(0x363636),
            control_hover: rgb(0x3e3e3e),
            control_border: rgb(0x454545),
            input_bg: rgb(0x242424),
            input_bottom_border: rgb(0x9a9a9a),
            nav_hover_bg: rgb(0x2d2d2d),
            nav_selected_bg: rgb(0x2f2f2f),

            text_primary: rgb(0xffffff),
            text_secondary: rgb(0xc8c8c8),
            text_tertiary: rgb(0x8e8e8e),

            accent: rgb(0x60cdff),
            accent_hover: rgb(0x55b9e8),
            accent_text: rgb(0x000000),
            accent_subtle_bg: rgb(0x1e3340),
            accent_subtle_text: rgb(0x99ebff),
            selection_bg: rgba(0x60cdff44),

            switch_off_bg: rgb(0x272727),
            switch_off_border: rgb(0x9a9a9a),
            switch_off_knob: rgb(0xcfcfcf),

            success_bg: rgb(0x283823),
            success_fg: rgb(0x6ccb5f),
            caution_fg: rgb(0xfce100),
            critical_bg: rgb(0x442726),
            critical_fg: rgb(0xff99a4),

            badge_neutral_bg: rgb(0x3a3a3a),
            badge_neutral_fg: rgb(0xd8d8d8),
            badge_writing_bg: rgb(0x233b2c),
            badge_writing_fg: rgb(0x8de097),
            badge_join_bg: rgb(0x213942),
            badge_join_fg: rgb(0x7dd3fc),
        }
    }

    pub fn light_translucent() -> Self {
        Self {
            is_dark: false,
            // Frosted light Windows 11 Acrylic layers
            mica_bg: rgba(0xf3f3f3b8),
            layer_bg: rgba(0xfafafaa6),
            card_bg: rgba(0xffffffb8),
            card_hover: rgba(0xffffffdb),
            card_border: rgba(0x00000014),
            flyout_bg: rgba(0xfcfcfcf5),
            flyout_border: rgba(0x00000022),
            divider: rgba(0x00000014),

            control_bg: rgba(0xffffffc2),
            control_hover: rgba(0xf4f4f4de),
            control_border: rgba(0x0000001e),
            input_bg: rgba(0xffffffcc),
            input_bottom_border: rgba(0x00000073),
            nav_hover_bg: rgba(0x0000000a),
            nav_selected_bg: rgba(0x00000012),

            text_primary: rgb(0x1a1a1a),
            text_secondary: rgb(0x525252),
            text_tertiary: rgb(0x707070),

            accent: rgb(0x005fb8),
            accent_hover: rgb(0x186dc0),
            accent_text: rgb(0xffffff),
            accent_subtle_bg: rgba(0x005fb81a),
            accent_subtle_text: rgb(0x004e98),
            selection_bg: rgba(0x005fb835),

            switch_off_bg: rgba(0xffffff99),
            switch_off_border: rgba(0x00000075),
            switch_off_knob: rgb(0x5c5c5c),

            success_bg: rgba(0xdff6ddd9),
            success_fg: rgb(0x0f7b0f),
            caution_fg: rgb(0x9d5d00),
            critical_bg: rgba(0xfde7e9d9),
            critical_fg: rgb(0xc42b1c),

            badge_neutral_bg: rgba(0x00000010),
            badge_neutral_fg: rgb(0x3a3a3a),
            badge_writing_bg: rgba(0x1373331c),
            badge_writing_fg: rgb(0x137333),
            badge_join_bg: rgba(0x0369a11c),
            badge_join_fg: rgb(0x0369a1),
        }
    }

    pub fn light_opaque() -> Self {
        Self {
            is_dark: false,
            mica_bg: rgb(0xf3f3f3),
            layer_bg: rgb(0xf9f9f9),
            card_bg: rgb(0xffffff),
            card_hover: rgb(0xf6f6f6),
            card_border: rgb(0xe5e5e5),
            flyout_bg: rgb(0xfcfcfc),
            flyout_border: rgb(0xd6d6d6),
            divider: rgb(0xe5e5e5),

            control_bg: rgb(0xfbfbfb),
            control_hover: rgb(0xf2f2f2),
            control_border: rgb(0xd9d9d9),
            input_bg: rgb(0xffffff),
            input_bottom_border: rgb(0x868686),
            nav_hover_bg: rgb(0xeaeaea),
            nav_selected_bg: rgb(0xe6e6e6),

            text_primary: rgb(0x1a1a1a),
            text_secondary: rgb(0x5c5c5c),
            text_tertiary: rgb(0x767676),

            accent: rgb(0x005fb8),
            accent_hover: rgb(0x186dc0),
            accent_text: rgb(0xffffff),
            accent_subtle_bg: rgb(0xe9f3fc),
            accent_subtle_text: rgb(0x004e98),
            selection_bg: rgba(0x005fb835),

            switch_off_bg: rgb(0xf5f5f5),
            switch_off_border: rgb(0x868686),
            switch_off_knob: rgb(0x5c5c5c),

            success_bg: rgb(0xdff6dd),
            success_fg: rgb(0x0f7b0f),
            caution_fg: rgb(0x9d5d00),
            critical_bg: rgb(0xfde7e9),
            critical_fg: rgb(0xc42b1c),

            badge_neutral_bg: rgb(0xeeeeee),
            badge_neutral_fg: rgb(0x444444),
            badge_writing_bg: rgb(0xe6f4ea),
            badge_writing_fg: rgb(0x137333),
            badge_join_bg: rgb(0xe4f3fb),
            badge_join_fg: rgb(0x0369a1),
        }
    }
}
