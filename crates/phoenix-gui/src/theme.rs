//! Theme tokens for the native GUI (Tomorrow, Yotsuba B, and Yotsuba).
//!
//! Tomorrow is the default dark palette (`#1d1f21` page background, `#282a2e` reply surface);
//! Yotsuba B and Yotsuba match 4chan's classic light stylesheets.

/// Default font family. GPUI resolves the first installed family.
pub const PAGE_FONT_FAMILY: &str = "Arial";
/// 4chan's default body font size (`10pt` = `13.333px` at 96 dpi).
pub const PAGE_FONT_SIZE_PX: f32 = 10.0 * 96.0 / 72.0;
/// 4chan's `line-height: normal` for Arial (ascent + descent + gap = 2355/2048 em), about
/// 15.3 px at 13.33 px. GPUI's own default is 1.618, which spread posts out.
pub const PAGE_LINE_HEIGHT: f32 = 1.15;

/// Compact layout spacing constants.
pub mod layout {
    /// Vertical gap between replies.
    pub const REPLY_GAP_PX: f32 = 3.0;
    /// Comment padding: `8px 28px` (vertical, horizontal).
    pub const COMMENT_PADDING_Y_PX: f32 = 8.0;
    pub const COMMENT_PADDING_X_PX: f32 = 28.0;
    /// Gap after the post checkbox.
    pub const POST_CHECKBOX_GAP_PX: f32 = 7.0;
    /// `.app-content { padding: 4px 3px 40px }`.
    pub const APP_CONTENT_PADDING_TOP_PX: f32 = 4.0;
    pub const APP_CONTENT_PADDING_X_PX: f32 = 3.0;
    pub const APP_CONTENT_PADDING_BOTTOM_PX: f32 = 40.0;
}

/// A CSS color: 8-bit RGB plus the CSS alpha (0.0..=1.0) exactly as written.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CssColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: f32,
}

impl CssColor {
    /// `#rrggbb`.
    pub const fn hex(hex: u32) -> Self {
        Self {
            r: ((hex >> 16) & 0xff) as u8,
            g: ((hex >> 8) & 0xff) as u8,
            b: (hex & 0xff) as u8,
            a: 1.0,
        }
    }

    /// `rgb(r, g, b)`.
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 1.0 }
    }

    /// `rgba(r, g, b, a)`.
    pub const fn rgba(r: u8, g: u8, b: u8, a: f32) -> Self {
        Self { r, g, b, a }
    }

    /// The color as `0xrrggbb` (alpha dropped).
    pub const fn rgb_u32(self) -> u32 {
        ((self.r as u32) << 16) | ((self.g as u32) << 8) | self.b as u32
    }

    /// Converts to GPUI's linear-float RGBA color.
    pub fn to_gpui(self) -> gpui::Rgba {
        gpui::Rgba {
            r: f32::from(self.r) / 255.0,
            g: f32::from(self.g) / 255.0,
            b: f32::from(self.b) / 255.0,
            a: self.a,
        }
    }
}

impl From<CssColor> for gpui::Hsla {
    fn from(color: CssColor) -> Self {
        color.to_gpui().into()
    }
}

/// A single `box-shadow: <x> <y> <blur> <color>` value (`none` is `Option::None`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShadowToken {
    pub offset_x: f32,
    pub offset_y: f32,
    pub blur: f32,
    pub color: CssColor,
}

/// The three themes of the web app (`ThemeName` in `src/types.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeName {
    #[default]
    Tomorrow,
    YotsubaB,
    Yotsuba,
}

impl ThemeName {
    pub const ALL: [ThemeName; 3] = [ThemeName::Tomorrow, ThemeName::YotsubaB, ThemeName::Yotsuba];

    /// Maps `AppSettings::theme` to a theme; unknown values fall back to Tomorrow, like
    /// `applyTheme` in `src/main.ts`.
    pub fn from_setting(value: &str) -> Self {
        match value {
            "yotsuba-b" => Self::YotsubaB,
            "yotsuba" => Self::Yotsuba,
            _ => Self::Tomorrow,
        }
    }

    /// The `data-theme` / settings value.
    pub const fn setting_value(self) -> &'static str {
        match self {
            Self::Tomorrow => "tomorrow",
            Self::YotsubaB => "yotsuba-b",
            Self::Yotsuba => "yotsuba",
        }
    }

    /// Display label used by the settings modal.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Tomorrow => "Tomorrow",
            Self::YotsubaB => "Yotsuba B",
            Self::Yotsuba => "Yotsuba",
        }
    }

    pub const fn palette(self) -> &'static ThemePalette {
        match self {
            Self::Tomorrow => &TOMORROW,
            Self::YotsubaB => &YOTSUBA_B,
            Self::Yotsuba => &YOTSUBA,
        }
    }

    /// Whether the theme is dark (`color-scheme: dark`).
    pub const fn is_dark(self) -> bool {
        matches!(self, Self::Tomorrow)
    }
}

/// Every CSS custom property from `src/styles.css` + `src/xt_layout.css` (minus the font).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ThemePalette {
    /// `--bg-page`
    pub bg_page: CssColor,
    /// `--bg-surface`
    pub bg_surface: CssColor,
    /// `--bg-elevated`
    pub bg_elevated: CssColor,
    /// `--bg-header`
    pub bg_header: CssColor,
    /// `--bg-input`
    pub bg_input: CssColor,
    /// `--bg-input-focus`
    pub bg_input_focus: CssColor,
    /// `--bg-button`
    pub bg_button: CssColor,
    /// `--bg-hover`
    pub bg_hover: CssColor,
    /// `--bg-highlight`
    pub bg_highlight: CssColor,
    /// `--bg-quoted-highlight`
    pub bg_quoted_highlight: CssColor,
    /// `--bg-inline-quote`
    pub bg_inline_quote: CssColor,
    /// `--border-subtle`
    pub border_subtle: CssColor,
    /// `--border-strong`
    pub border_strong: CssColor,
    /// `--border-reply`
    pub border_reply: CssColor,
    /// `--border-post-highlight`
    pub border_post_highlight: CssColor,
    /// `--border-input`
    pub border_input: CssColor,
    /// `--border-select`
    pub border_select: CssColor,
    /// `--border-highlight`
    pub border_highlight: CssColor,
    /// `--hr-color`
    pub hr_color: CssColor,
    /// `--bg-code`
    pub bg_code: CssColor,
    /// `--border-code`
    pub border_code: CssColor,
    /// `--text-primary`
    pub text_primary: CssColor,
    /// `--text-muted`
    pub text_muted: CssColor,
    /// `--text-omitted`
    pub text_omitted: CssColor,
    /// `--text-placeholder`
    pub text_placeholder: CssColor,
    /// `--text-quote`
    pub text_quote: CssColor,
    /// `--text-link`
    pub text_link: CssColor,
    /// `--text-link-hover`
    pub text_link_hover: CssColor,
    /// `--text-quotelink`
    pub text_quotelink: CssColor,
    /// `--text-quotelink-hover`
    pub text_quotelink_hover: CssColor,
    /// `--text-deadlink`
    pub text_deadlink: CssColor,
    /// `--text-backlink-dead`
    pub text_backlink_dead: CssColor,
    /// `--text-error`
    pub text_error: CssColor,
    /// `--text-subject`
    pub text_subject: CssColor,
    /// `--text-name`
    pub text_name: CssColor,
    /// `--text-trip`
    pub text_trip: CssColor,
    /// `--text-postnum`
    pub text_postnum: CssColor,
    /// `--badge-op`
    pub badge_op: CssColor,
    /// `--badge-you`
    pub badge_you: CssColor,
    /// `--badge-capcode`
    pub badge_capcode: CssColor,
    /// `--badge-mod`
    pub badge_mod: CssColor,
    /// `--badge-admin`
    pub badge_admin: CssColor,
    /// `--badge-founder`
    pub badge_founder: CssColor,
    /// `--badge-developer`
    pub badge_developer: CssColor,
    /// `--badge-manager`
    pub badge_manager: CssColor,
    /// `--badge-verified`
    pub badge_verified: CssColor,
    /// `--accent-brand`
    pub accent_brand: CssColor,
    /// `--accent-brand-fg`
    pub accent_brand_fg: CssColor,
    /// `--accent-unread-bg`
    pub accent_unread_bg: CssColor,
    /// `--accent-unread-fg`
    pub accent_unread_fg: CssColor,
    /// `--accent-quoting-you`
    pub accent_quoting_you: CssColor,
    /// `--accent-watch-active`
    pub accent_watch_active: CssColor,
    /// `--you-highlight`
    pub you_highlight: CssColor,
    /// `--filter-highlight`
    pub filter_highlight: CssColor,
    /// `--spoiler-bg`
    pub spoiler_bg: CssColor,
    /// `--spoiler-fg`
    pub spoiler_fg: CssColor,
    /// `--spoiler-hover-bg`
    pub spoiler_hover_bg: CssColor,
    /// `--spoiler-hover-fg`
    pub spoiler_hover_fg: CssColor,
    /// `--selection-bg`
    pub selection_bg: CssColor,
    /// `--selection-fg`
    pub selection_fg: CssColor,
    /// `--scrollbar-track`
    pub scrollbar_track: CssColor,
    /// `--scrollbar-thumb`
    pub scrollbar_thumb: CssColor,
    /// `--scrollbar-thumb-hover`
    pub scrollbar_thumb_hover: CssColor,
    /// `--shadow-floating`
    pub shadow_floating: Option<ShadowToken>,
    /// `--shadow-card`
    pub shadow_card: Option<ShadowToken>,
    /// `--overlay-chip-bg`
    pub overlay_chip_bg: CssColor,
    /// `--divider-new`
    pub divider_new: CssColor,
    /// `--banner-dead-bg`
    pub banner_dead_bg: CssColor,
    /// `--banner-dead-border`
    pub banner_dead_border: CssColor,
    /// `--banner-dead-fg`
    pub banner_dead_fg: CssColor,
    /// `--banner-arch-bg`
    pub banner_arch_bg: CssColor,
    /// `--banner-arch-border`
    pub banner_arch_border: CssColor,
    /// `--banner-arch-fg`
    pub banner_arch_fg: CssColor,
    /// `--xt-header-bg`
    pub xt_header_bg: CssColor,
    /// `--xt-header-border`
    pub xt_header_border: CssColor,
    /// `--xt-reply-border`
    pub xt_reply_border: CssColor,
    /// `--xt-side-arrows`
    pub xt_side_arrows: CssColor,
    /// `--xt-postnum`
    pub xt_postnum: CssColor,
    /// `--xt-file-link`
    pub xt_file_link: CssColor,
    /// `--xt-icon`
    pub xt_icon: CssColor,
    /// `--xt-inline-border`
    pub xt_inline_border: CssColor,
    /// `--xt-catalog-shadow`
    pub xt_catalog_shadow: Option<ShadowToken>,
    /// `--xt-board-title`
    pub xt_board_title: CssColor,
}

/// CSS custom property name and value for each palette token, in stylesheet order.
pub const TOKEN_NAMES: &[&str] = &[
    "--bg-page",
    "--bg-surface",
    "--bg-elevated",
    "--bg-header",
    "--bg-input",
    "--bg-input-focus",
    "--bg-button",
    "--bg-hover",
    "--bg-highlight",
    "--bg-quoted-highlight",
    "--bg-inline-quote",
    "--border-subtle",
    "--border-strong",
    "--border-reply",
    "--border-post-highlight",
    "--border-input",
    "--border-select",
    "--border-highlight",
    "--hr-color",
    "--bg-code",
    "--border-code",
    "--text-primary",
    "--text-muted",
    "--text-omitted",
    "--text-placeholder",
    "--text-quote",
    "--text-link",
    "--text-link-hover",
    "--text-quotelink",
    "--text-quotelink-hover",
    "--text-deadlink",
    "--text-backlink-dead",
    "--text-error",
    "--text-subject",
    "--text-name",
    "--text-trip",
    "--text-postnum",
    "--badge-op",
    "--badge-you",
    "--badge-capcode",
    "--badge-mod",
    "--badge-admin",
    "--badge-founder",
    "--badge-developer",
    "--badge-manager",
    "--badge-verified",
    "--accent-brand",
    "--accent-brand-fg",
    "--accent-unread-bg",
    "--accent-unread-fg",
    "--accent-quoting-you",
    "--accent-watch-active",
    "--you-highlight",
    "--filter-highlight",
    "--spoiler-bg",
    "--spoiler-fg",
    "--spoiler-hover-bg",
    "--spoiler-hover-fg",
    "--selection-bg",
    "--selection-fg",
    "--scrollbar-track",
    "--scrollbar-thumb",
    "--scrollbar-thumb-hover",
    "--shadow-floating",
    "--shadow-card",
    "--overlay-chip-bg",
    "--divider-new",
    "--banner-dead-bg",
    "--banner-dead-border",
    "--banner-dead-fg",
    "--banner-arch-bg",
    "--banner-arch-border",
    "--banner-arch-fg",
    "--xt-header-bg",
    "--xt-header-border",
    "--xt-reply-border",
    "--xt-side-arrows",
    "--xt-postnum",
    "--xt-file-link",
    "--xt-icon",
    "--xt-inline-border",
    "--xt-catalog-shadow",
    "--xt-board-title",
];

/// `[data-theme="tomorrow"]` after the stylesheet cascade (`:root` fallbacks applied).
pub const TOMORROW: ThemePalette = ThemePalette {
    bg_page: CssColor::hex(0x1d1f21),
    bg_surface: CssColor::hex(0x282a2e),
    bg_elevated: CssColor::hex(0x282a2e),
    bg_header: CssColor::rgba(40, 42, 46, 0.95),
    bg_input: CssColor::hex(0x1a1b1d),
    bg_input_focus: CssColor::hex(0x1e2024),
    bg_button: CssColor::hex(0x282a2e),
    bg_hover: CssColor::hex(0x1d1f21),
    bg_highlight: CssColor::hex(0x1d1d21),
    bg_quoted_highlight: CssColor::hex(0x3a171c),
    bg_inline_quote: CssColor::rgba(0, 0, 0, 0.14),
    border_subtle: CssColor::hex(0x111111),
    border_strong: CssColor::hex(0x333333),
    border_reply: CssColor::hex(0x282a2e),
    border_post_highlight: CssColor::hex(0x111111),
    border_input: CssColor::hex(0x28292a),
    border_select: CssColor::hex(0x575a60),
    border_highlight: CssColor::hex(0x81a2be),
    hr_color: CssColor::hex(0x282a2e),
    bg_code: CssColor::rgba(255, 255, 255, 0.1),
    border_code: CssColor::rgba(0, 0, 0, 0.5),
    text_primary: CssColor::hex(0xc5c8c6),
    text_muted: CssColor::hex(0x969896),
    text_omitted: CssColor::hex(0x707070),
    text_placeholder: CssColor::hex(0x919191),
    text_quote: CssColor::hex(0xb5bd68),
    text_link: CssColor::hex(0x81a2be),
    text_link_hover: CssColor::hex(0x5f89ac),
    text_quotelink: CssColor::hex(0x5f89ac),
    text_quotelink_hover: CssColor::hex(0x81a2be),
    text_deadlink: CssColor::hex(0x5f89ac),
    text_backlink_dead: CssColor::hex(0x81a2be),
    text_error: CssColor::hex(0xcc6666),
    text_subject: CssColor::hex(0xb294bb),
    text_name: CssColor::hex(0xc5c8c6),
    text_trip: CssColor::hex(0xc5c8c6),
    text_postnum: CssColor::hex(0xc5c8c6),
    badge_op: CssColor::hex(0xde935f),
    badge_you: CssColor::hex(0x81a2be),
    badge_capcode: CssColor::hex(0xf0c674),
    badge_mod: CssColor::hex(0x81a2be),
    badge_admin: CssColor::hex(0xff0000),
    badge_founder: CssColor::hex(0x117743),
    badge_developer: CssColor::hex(0x0000f0),
    badge_manager: CssColor::hex(0xff0080),
    badge_verified: CssColor::hex(0x007fff),
    accent_brand: CssColor::hex(0x81a2be),
    accent_brand_fg: CssColor::hex(0x1d1f21),
    accent_unread_bg: CssColor::hex(0xde935f),
    accent_unread_fg: CssColor::hex(0x1d1f21),
    accent_quoting_you: CssColor::hex(0xff0000),
    accent_watch_active: CssColor::rgb(64, 192, 255),
    you_highlight: CssColor::rgba(145, 182, 214, 0.8),
    filter_highlight: CssColor::rgba(145, 182, 214, 0.5),
    spoiler_bg: CssColor::hex(0x000000),
    spoiler_fg: CssColor::hex(0x000000),
    spoiler_hover_bg: CssColor::hex(0x000000),
    spoiler_hover_fg: CssColor::hex(0xffffff),
    selection_bg: CssColor::hex(0x373b41),
    selection_fg: CssColor::hex(0xffffff),
    scrollbar_track: CssColor::hex(0x1d1f21),
    scrollbar_thumb: CssColor::hex(0x373b41),
    scrollbar_thumb_hover: CssColor::hex(0x4b4f56),
    shadow_floating: Some(ShadowToken {
        offset_x: 0.0,
        offset_y: 0.0,
        blur: 5.0,
        color: CssColor::rgba(0, 0, 0, 0.25),
    }),
    shadow_card: None,
    overlay_chip_bg: CssColor::rgba(29, 31, 33, 0.85),
    divider_new: CssColor::hex(0xc5c8c6),
    banner_dead_bg: CssColor::hex(0x3a171c),
    banner_dead_border: CssColor::hex(0x111111),
    banner_dead_fg: CssColor::hex(0xcc6666),
    banner_arch_bg: CssColor::hex(0x282a2e),
    banner_arch_border: CssColor::hex(0x111111),
    banner_arch_fg: CssColor::hex(0x81a2be),
    xt_header_bg: CssColor::rgba(40, 42, 46, 0.98),
    xt_header_border: CssColor::hex(0x111111),
    xt_reply_border: CssColor::hex(0x282a2e),
    xt_side_arrows: CssColor::hex(0xc5c8c6),
    xt_postnum: CssColor::hex(0xc5c8c6),
    xt_file_link: CssColor::hex(0x81a2be),
    xt_icon: CssColor::hex(0xc5c8c6),
    xt_inline_border: CssColor::rgba(128, 128, 128, 0.5),
    xt_catalog_shadow: Some(ShadowToken {
        offset_x: 0.0,
        offset_y: 0.0,
        blur: 5.0,
        color: CssColor::rgba(0, 0, 0, 0.25),
    }),
    xt_board_title: CssColor::hex(0xc5c8c6),
};

/// `[data-theme="yotsuba-b"]` after the stylesheet cascade (`:root` fallbacks applied).
pub const YOTSUBA_B: ThemePalette = ThemePalette {
    bg_page: CssColor::hex(0xeef2ff),
    bg_surface: CssColor::hex(0xd6daf0),
    bg_elevated: CssColor::hex(0xe3e7f7),
    bg_header: CssColor::hex(0xd6daf0),
    bg_input: CssColor::hex(0xffffff),
    bg_input_focus: CssColor::hex(0xffffff),
    bg_button: CssColor::hex(0xd6daf0),
    bg_hover: CssColor::hex(0xc8cee8),
    bg_highlight: CssColor::hex(0xd6bad0),
    bg_quoted_highlight: CssColor::hex(0xc1c6e2),
    bg_inline_quote: CssColor::hex(0xe0e4f6),
    border_subtle: CssColor::hex(0xb7c5d9),
    border_strong: CssColor::hex(0x98a8c0),
    border_reply: CssColor::hex(0xb7c5d9),
    border_post_highlight: CssColor::hex(0xba9dbf),
    border_input: CssColor::hex(0xaaaaaa),
    border_select: CssColor::hex(0xaaaaaa),
    border_highlight: CssColor::hex(0x34345c),
    hr_color: CssColor::hex(0xb7c5d9),
    bg_code: CssColor::rgba(255, 255, 255, 0.5),
    border_code: CssColor::hex(0xb7c5d9),
    text_primary: CssColor::hex(0x000000),
    text_muted: CssColor::hex(0x555b70),
    text_omitted: CssColor::hex(0x707070),
    text_placeholder: CssColor::hex(0x707070),
    text_quote: CssColor::hex(0x789922),
    text_link: CssColor::hex(0x34345c),
    text_link_hover: CssColor::hex(0xdd0000),
    text_quotelink: CssColor::hex(0xdd0000),
    text_quotelink_hover: CssColor::hex(0xdd0000),
    text_deadlink: CssColor::hex(0x800000),
    text_backlink_dead: CssColor::hex(0xdd0000),
    text_error: CssColor::hex(0xdd0000),
    text_subject: CssColor::hex(0x0f0c5d),
    text_name: CssColor::hex(0x117743),
    text_trip: CssColor::hex(0x228854),
    text_postnum: CssColor::hex(0x000000),
    badge_op: CssColor::hex(0xaf0a0f),
    badge_you: CssColor::hex(0xdd0000),
    badge_capcode: CssColor::hex(0x800080),
    badge_mod: CssColor::hex(0x800080),
    badge_admin: CssColor::hex(0xff0000),
    badge_founder: CssColor::hex(0x117743),
    badge_developer: CssColor::hex(0x0000f0),
    badge_manager: CssColor::hex(0xff0080),
    badge_verified: CssColor::hex(0x007fff),
    accent_brand: CssColor::hex(0xaf0a0f),
    accent_brand_fg: CssColor::hex(0xffffff),
    accent_unread_bg: CssColor::hex(0xaf0a0f),
    accent_unread_fg: CssColor::hex(0xffffff),
    accent_quoting_you: CssColor::hex(0xdd0000),
    accent_watch_active: CssColor::hex(0xc87f0a),
    you_highlight: CssColor::rgba(221, 0, 0, 0.6),
    filter_highlight: CssColor::rgba(221, 0, 0, 0.45),
    spoiler_bg: CssColor::hex(0x000000),
    spoiler_fg: CssColor::hex(0x000000),
    spoiler_hover_bg: CssColor::hex(0x000000),
    spoiler_hover_fg: CssColor::hex(0xffffff),
    selection_bg: CssColor::hex(0xb7c5d9),
    selection_fg: CssColor::hex(0x000000),
    scrollbar_track: CssColor::hex(0xeef2ff),
    scrollbar_thumb: CssColor::hex(0xb7c5d9),
    scrollbar_thumb_hover: CssColor::hex(0x8f9fb8),
    shadow_floating: Some(ShadowToken {
        offset_x: 0.0,
        offset_y: 8.0,
        blur: 24.0,
        color: CssColor::rgba(15, 12, 93, 0.2),
    }),
    shadow_card: Some(ShadowToken {
        offset_x: 0.0,
        offset_y: 1.0,
        blur: 4.0,
        color: CssColor::rgba(15, 12, 93, 0.12),
    }),
    overlay_chip_bg: CssColor::rgba(214, 218, 240, 0.9),
    divider_new: CssColor::hex(0xaf0a0f),
    banner_dead_bg: CssColor::hex(0xf9d8d8),
    banner_dead_border: CssColor::hex(0xc97a7a),
    banner_dead_fg: CssColor::hex(0x800000),
    banner_arch_bg: CssColor::hex(0xdce5f8),
    banner_arch_border: CssColor::hex(0x8fa6d1),
    banner_arch_fg: CssColor::hex(0x0f0c5d),
    xt_header_bg: CssColor::rgba(214, 218, 240, 0.98),
    xt_header_border: CssColor::hex(0xb7c5d9),
    xt_reply_border: CssColor::hex(0xb7c5d9),
    xt_side_arrows: CssColor::hex(0xb7c5d9),
    xt_postnum: CssColor::hex(0x000000),
    xt_file_link: CssColor::hex(0x34345c),
    xt_icon: CssColor::hex(0x34345c),
    xt_inline_border: CssColor::rgba(128, 128, 128, 0.5),
    xt_catalog_shadow: Some(ShadowToken {
        offset_x: 0.0,
        offset_y: 0.0,
        blur: 5.0,
        color: CssColor::rgba(0, 0, 0, 0.25),
    }),
    xt_board_title: CssColor::hex(0xaf0a0f),
};

/// `[data-theme="yotsuba"]` after the stylesheet cascade (`:root` fallbacks applied).
pub const YOTSUBA: ThemePalette = ThemePalette {
    bg_page: CssColor::hex(0xffffee),
    bg_surface: CssColor::hex(0xf0e0d6),
    bg_elevated: CssColor::hex(0xf7ece3),
    bg_header: CssColor::hex(0xf0e0d6),
    bg_input: CssColor::hex(0xffffff),
    bg_input_focus: CssColor::hex(0xffffff),
    bg_button: CssColor::hex(0xf0e0d6),
    bg_hover: CssColor::hex(0xe7d2c4),
    bg_highlight: CssColor::hex(0xf0c0b0),
    bg_quoted_highlight: CssColor::hex(0xf0d6d6),
    bg_inline_quote: CssColor::hex(0xf6ebe3),
    border_subtle: CssColor::hex(0xd9bfb7),
    border_strong: CssColor::hex(0xc09e94),
    border_reply: CssColor::hex(0xd9bfb7),
    border_post_highlight: CssColor::hex(0xd99f91),
    border_input: CssColor::hex(0xaaaaaa),
    border_select: CssColor::hex(0xaaaaaa),
    border_highlight: CssColor::hex(0x800000),
    hr_color: CssColor::hex(0xd9bfb7),
    bg_code: CssColor::rgba(255, 255, 255, 0.5),
    border_code: CssColor::hex(0xd9bfb7),
    text_primary: CssColor::hex(0x800000),
    text_muted: CssColor::hex(0x8a5e52),
    text_omitted: CssColor::hex(0x707070),
    text_placeholder: CssColor::hex(0x707070),
    text_quote: CssColor::hex(0x789922),
    text_link: CssColor::hex(0x0000ee),
    text_link_hover: CssColor::hex(0xdd0000),
    text_quotelink: CssColor::hex(0x000080),
    text_quotelink_hover: CssColor::hex(0xdd0000),
    text_deadlink: CssColor::hex(0xa04040),
    text_backlink_dead: CssColor::hex(0x000080),
    text_error: CssColor::hex(0xcc1105),
    text_subject: CssColor::hex(0xcc1105),
    text_name: CssColor::hex(0x117743),
    text_trip: CssColor::hex(0x228854),
    text_postnum: CssColor::hex(0x800000),
    badge_op: CssColor::hex(0xcc1105),
    badge_you: CssColor::hex(0xdd0000),
    badge_capcode: CssColor::hex(0x800080),
    badge_mod: CssColor::hex(0x800080),
    badge_admin: CssColor::hex(0xff0000),
    badge_founder: CssColor::hex(0x117743),
    badge_developer: CssColor::hex(0x0000f0),
    badge_manager: CssColor::hex(0xff0080),
    badge_verified: CssColor::hex(0x007fff),
    accent_brand: CssColor::hex(0x800000),
    accent_brand_fg: CssColor::hex(0xffffff),
    accent_unread_bg: CssColor::hex(0xcc1105),
    accent_unread_fg: CssColor::hex(0xffffff),
    accent_quoting_you: CssColor::hex(0xdd0000),
    accent_watch_active: CssColor::hex(0xc87f0a),
    you_highlight: CssColor::rgba(221, 0, 0, 0.6),
    filter_highlight: CssColor::rgba(221, 0, 0, 0.45),
    spoiler_bg: CssColor::hex(0x000000),
    spoiler_fg: CssColor::hex(0x000000),
    spoiler_hover_bg: CssColor::hex(0x000000),
    spoiler_hover_fg: CssColor::hex(0xffffff),
    selection_bg: CssColor::hex(0xd9bfb7),
    selection_fg: CssColor::hex(0x400000),
    scrollbar_track: CssColor::hex(0xffffee),
    scrollbar_thumb: CssColor::hex(0xd9bfb7),
    scrollbar_thumb_hover: CssColor::hex(0xb8988e),
    shadow_floating: Some(ShadowToken {
        offset_x: 0.0,
        offset_y: 8.0,
        blur: 24.0,
        color: CssColor::rgba(128, 0, 0, 0.18),
    }),
    shadow_card: Some(ShadowToken {
        offset_x: 0.0,
        offset_y: 1.0,
        blur: 4.0,
        color: CssColor::rgba(128, 0, 0, 0.1),
    }),
    overlay_chip_bg: CssColor::rgba(240, 224, 214, 0.9),
    divider_new: CssColor::hex(0xcc1105),
    banner_dead_bg: CssColor::hex(0xf8d4d4),
    banner_dead_border: CssColor::hex(0xcc6666),
    banner_dead_fg: CssColor::hex(0x800000),
    banner_arch_bg: CssColor::hex(0xf4e6d2),
    banner_arch_border: CssColor::hex(0xc4a482),
    banner_arch_fg: CssColor::hex(0x703800),
    xt_header_bg: CssColor::rgba(240, 224, 214, 0.98),
    xt_header_border: CssColor::hex(0xd9bfb7),
    xt_reply_border: CssColor::hex(0xd9bfb7),
    xt_side_arrows: CssColor::hex(0xe0bfb7),
    xt_postnum: CssColor::hex(0x800000),
    xt_file_link: CssColor::hex(0x0000ee),
    xt_icon: CssColor::hex(0x800000),
    xt_inline_border: CssColor::rgba(128, 128, 128, 0.5),
    xt_catalog_shadow: Some(ShadowToken {
        offset_x: 0.0,
        offset_y: 0.0,
        blur: 5.0,
        color: CssColor::rgba(0, 0, 0, 0.25),
    }),
    xt_board_title: CssColor::hex(0x800000),
};

impl ThemePalette {
    /// Looks up a color token by its CSS custom property name (e.g. `"--bg-page"`).
    pub fn color(&self, css_name: &str) -> Option<CssColor> {
        Some(match css_name {
            "--bg-page" => self.bg_page,
            "--bg-surface" => self.bg_surface,
            "--bg-elevated" => self.bg_elevated,
            "--bg-header" => self.bg_header,
            "--bg-input" => self.bg_input,
            "--bg-input-focus" => self.bg_input_focus,
            "--bg-button" => self.bg_button,
            "--bg-hover" => self.bg_hover,
            "--bg-highlight" => self.bg_highlight,
            "--bg-quoted-highlight" => self.bg_quoted_highlight,
            "--bg-inline-quote" => self.bg_inline_quote,
            "--border-subtle" => self.border_subtle,
            "--border-strong" => self.border_strong,
            "--border-reply" => self.border_reply,
            "--border-post-highlight" => self.border_post_highlight,
            "--border-input" => self.border_input,
            "--border-select" => self.border_select,
            "--border-highlight" => self.border_highlight,
            "--hr-color" => self.hr_color,
            "--bg-code" => self.bg_code,
            "--border-code" => self.border_code,
            "--text-primary" => self.text_primary,
            "--text-muted" => self.text_muted,
            "--text-omitted" => self.text_omitted,
            "--text-placeholder" => self.text_placeholder,
            "--text-quote" => self.text_quote,
            "--text-link" => self.text_link,
            "--text-link-hover" => self.text_link_hover,
            "--text-quotelink" => self.text_quotelink,
            "--text-quotelink-hover" => self.text_quotelink_hover,
            "--text-deadlink" => self.text_deadlink,
            "--text-backlink-dead" => self.text_backlink_dead,
            "--text-error" => self.text_error,
            "--text-subject" => self.text_subject,
            "--text-name" => self.text_name,
            "--text-trip" => self.text_trip,
            "--text-postnum" => self.text_postnum,
            "--badge-op" => self.badge_op,
            "--badge-you" => self.badge_you,
            "--badge-capcode" => self.badge_capcode,
            "--badge-mod" => self.badge_mod,
            "--badge-admin" => self.badge_admin,
            "--badge-founder" => self.badge_founder,
            "--badge-developer" => self.badge_developer,
            "--badge-manager" => self.badge_manager,
            "--badge-verified" => self.badge_verified,
            "--accent-brand" => self.accent_brand,
            "--accent-brand-fg" => self.accent_brand_fg,
            "--accent-unread-bg" => self.accent_unread_bg,
            "--accent-unread-fg" => self.accent_unread_fg,
            "--accent-quoting-you" => self.accent_quoting_you,
            "--accent-watch-active" => self.accent_watch_active,
            "--you-highlight" => self.you_highlight,
            "--filter-highlight" => self.filter_highlight,
            "--spoiler-bg" => self.spoiler_bg,
            "--spoiler-fg" => self.spoiler_fg,
            "--spoiler-hover-bg" => self.spoiler_hover_bg,
            "--spoiler-hover-fg" => self.spoiler_hover_fg,
            "--selection-bg" => self.selection_bg,
            "--selection-fg" => self.selection_fg,
            "--scrollbar-track" => self.scrollbar_track,
            "--scrollbar-thumb" => self.scrollbar_thumb,
            "--scrollbar-thumb-hover" => self.scrollbar_thumb_hover,
            "--overlay-chip-bg" => self.overlay_chip_bg,
            "--divider-new" => self.divider_new,
            "--banner-dead-bg" => self.banner_dead_bg,
            "--banner-dead-border" => self.banner_dead_border,
            "--banner-dead-fg" => self.banner_dead_fg,
            "--banner-arch-bg" => self.banner_arch_bg,
            "--banner-arch-border" => self.banner_arch_border,
            "--banner-arch-fg" => self.banner_arch_fg,
            "--xt-header-bg" => self.xt_header_bg,
            "--xt-header-border" => self.xt_header_border,
            "--xt-reply-border" => self.xt_reply_border,
            "--xt-side-arrows" => self.xt_side_arrows,
            "--xt-postnum" => self.xt_postnum,
            "--xt-file-link" => self.xt_file_link,
            "--xt-icon" => self.xt_icon,
            "--xt-inline-border" => self.xt_inline_border,
            "--xt-board-title" => self.xt_board_title,
            _ => return None,
        })
    }

    /// Looks up a box-shadow token by its CSS custom property name.
    pub fn shadow(&self, css_name: &str) -> Option<Option<ShadowToken>> {
        Some(match css_name {
            "--shadow-floating" => self.shadow_floating,
            "--shadow-card" => self.shadow_card,
            "--xt-catalog-shadow" => self.xt_catalog_shadow,
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tomorrow_is_the_default_with_the_no_flash_background() {
        assert_eq!(ThemeName::default(), ThemeName::Tomorrow);
        let p = ThemeName::default().palette();
        assert_eq!(p.bg_page, CssColor::hex(0x1d1f21));
        assert_eq!(p.bg_surface, CssColor::hex(0x282a2e));
        assert_eq!(p.text_primary, CssColor::hex(0xc5c8c6));
        assert_eq!(p.xt_header_bg, CssColor::rgba(40, 42, 46, 0.98));
        assert!(ThemeName::Tomorrow.is_dark());
        assert!(!ThemeName::Yotsuba.is_dark());
    }

    #[test]
    fn yotsuba_tokens() {
        assert_eq!(YOTSUBA_B.bg_page, CssColor::hex(0xeef2ff));
        assert_eq!(YOTSUBA_B.bg_surface, CssColor::hex(0xd6daf0));
        assert_eq!(YOTSUBA_B.text_quotelink, CssColor::hex(0xdd0000));
        assert_eq!(YOTSUBA_B.xt_board_title, CssColor::hex(0xaf0a0f));
        assert_eq!(YOTSUBA.bg_page, CssColor::hex(0xffffee));
        assert_eq!(YOTSUBA.bg_surface, CssColor::hex(0xf0e0d6));
        assert_eq!(YOTSUBA.text_primary, CssColor::hex(0x800000));
        assert_eq!(YOTSUBA.text_quotelink, CssColor::hex(0x000080));
        // Not overridden by the Yotsuba blocks: inherited from `:root` (Tomorrow).
        assert_eq!(YOTSUBA.xt_inline_border, TOMORROW.xt_inline_border);
        assert_eq!(YOTSUBA_B.xt_catalog_shadow, TOMORROW.xt_catalog_shadow);
        assert_eq!(TOMORROW.shadow_card, None);
    }

    #[test]
    fn settings_values_round_trip() {
        for theme in ThemeName::ALL {
            assert_eq!(ThemeName::from_setting(theme.setting_value()), theme);
        }
        assert_eq!(ThemeName::from_setting("dark"), ThemeName::Tomorrow);
        assert_eq!(ThemeName::from_setting(""), ThemeName::Tomorrow);
    }

    #[test]
    fn gpui_conversion_keeps_channels_and_alpha() {
        let c = CssColor::rgba(255, 0, 51, 0.5).to_gpui();
        assert_eq!((c.r, c.g, c.b, c.a), (1.0, 0.0, 0.2, 0.5));
        assert_eq!(CssColor::hex(0x1d1f21).rgb_u32(), 0x1d1f21);
    }

    #[test]
    fn every_token_name_resolves() {
        for theme in ThemeName::ALL {
            for name in TOKEN_NAMES {
                let p = theme.palette();
                assert!(
                    p.color(name).is_some() || p.shadow(name).is_some(),
                    "{name} has no accessor"
                );
            }
        }
    }
}
