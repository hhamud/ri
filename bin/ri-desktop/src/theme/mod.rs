//! Visual tokens for the native GPUI theme.
//!
//! `ThemeId::Nord` is still the default variant name. Its colours are the
//! dark palette in `design/chat-panel-proposal.html`, not Polar Night.
//! `ThemeId::Light` is that file's light palette. `accent` stays a hover wash.
//! The teal brand is `brand`. Font rasterization differences versus Electron
//! are tracked in PARITY_LEDGER.md.

use gpui::{Hsla, Rgba};

mod frost;

pub use frost::{Alphas, Frost};

const fn hex_rgb(hex: u32) -> Rgba {
    Rgba {
        r: ((hex >> 16) & 0xff) as f32 / 255.0,
        g: ((hex >> 8) & 0xff) as f32 / 255.0,
        b: (hex & 0xff) as f32 / 255.0,
        a: 1.0,
    }
}

const fn hex_rgba(hex: u32) -> Rgba {
    Rgba {
        r: ((hex >> 24) & 0xff) as f32 / 255.0,
        g: ((hex >> 16) & 0xff) as f32 / 255.0,
        b: ((hex >> 8) & 0xff) as f32 / 255.0,
        a: (hex & 0xff) as f32 / 255.0,
    }
}

const fn rgba(r: u8, g: u8, b: u8, a: f32) -> Rgba {
    Rgba {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeId {
    Light,
    /// The default. The variant name stays `Nord`; the palette is the mock's dark gray.
    #[default]
    Nord,
}

impl ThemeId {
    pub fn toggle(self) -> Self {
        match self {
            ThemeId::Light => ThemeId::Nord,
            ThemeId::Nord => ThemeId::Light,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            ThemeId::Light => "light",
            ThemeId::Nord => "nord",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub id: ThemeId,
    pub background: Rgba,
    pub foreground: Rgba,
    pub card: Rgba,
    pub card_foreground: Rgba,
    pub popover: Rgba,
    pub popover_foreground: Rgba,
    pub primary: Rgba,
    pub primary_foreground: Rgba,
    pub secondary: Rgba,
    pub secondary_foreground: Rgba,
    pub muted: Rgba,
    pub muted_foreground: Rgba,
    /// Mock `--faint`. Day headings and session times. Quieter than `muted_foreground`.
    pub faint: Rgba,
    pub accent: Rgba,
    pub accent_foreground: Rgba,
    pub destructive: Rgba,
    pub destructive_foreground: Rgba,
    pub border: Rgba,
    pub input: Rgba,
    pub ring: Rgba,
    pub sidebar: Rgba,
    pub sidebar_foreground: Rgba,
    pub sidebar_border: Rgba,
    pub success: Rgba,
    pub warning: Rgba,
    pub info: Rgba,
    pub critical: Rgba,
    pub code: Rgba,
    pub code_wash: Rgba,
    pub busy: Rgba,
    /// Assistant message bubble. The proposal's prompt band is `prompt`.
    pub bubble: Rgba,
    /// `--accent` in the chat-panel proposal. Action fill and the turn rail.
    pub brand: Rgba,
    /// `--prompt`. User prompt band.
    pub prompt: Rgba,
    /// `--subtle`. Result lines and quiet fills.
    pub subtle: Rgba,
    /// `--added`. Diff addition wash.
    pub added: Rgba,
    /// `--removed`. Diff removal wash.
    pub removed: Rgba,
    /// `--danger-bg`. Failed tool well.
    pub danger_bg: Rgba,
    /// `--code`. Code and tool-output well.
    pub code_bg: Rgba,
    pub radius_px: f32,
}

impl Theme {
    pub fn get(id: ThemeId) -> Self {
        match id {
            ThemeId::Light => LIGHT,
            ThemeId::Nord => NORD,
        }
    }

    pub fn hsla(color: Rgba) -> Hsla {
        color.into()
    }

    /// The 1px inner top highlight that reads as light catching a glass bevel.
    /// Together with [`Theme::sheen`] this does more for the frosted look than
    /// the surface alphas do.
    pub fn edge(&self) -> Rgba {
        match self.id {
            ThemeId::Light => hex_rgba(0xffffffbf),
            ThemeId::Nord => hex_rgba(0xffffff17),
        }
    }

    pub fn sheen(&self) -> Rgba {
        match self.id {
            ThemeId::Light => hex_rgba(0xffffff80),
            ThemeId::Nord => hex_rgba(0xffffff0d),
        }
    }
}

/// Light palette from `design/chat-panel-proposal.html` `:root`.
pub const LIGHT: Theme = Theme {
    id: ThemeId::Light,
    background: hex_rgb(0xf3f5f5),
    foreground: hex_rgb(0x172329),
    card: hex_rgb(0xffffff),
    card_foreground: hex_rgb(0x172329),
    popover: hex_rgb(0xffffff),
    popover_foreground: hex_rgb(0x172329),
    primary: hex_rgb(0x176b86),
    primary_foreground: hex_rgb(0xffffff),
    secondary: hex_rgb(0xe7eff1),
    secondary_foreground: hex_rgb(0x172329),
    muted: hex_rgb(0xf5f7f7),
    muted_foreground: hex_rgb(0x5b6b72),
    faint: hex_rgb(0x7a8b92),
    // Hover only. Stays translucent; never a solid fill.
    accent: rgba(23, 35, 41, 0.05),
    accent_foreground: hex_rgb(0x172329),
    destructive: hex_rgb(0xa44440),
    destructive_foreground: hex_rgb(0xffffff),
    border: hex_rgb(0xd8e0e2),
    input: hex_rgb(0xd8e0e2),
    ring: hex_rgb(0x176b86),
    sidebar: hex_rgb(0xedf1f2),
    sidebar_foreground: hex_rgb(0x172329),
    sidebar_border: hex_rgb(0xd8e0e2),
    success: hex_rgb(0x287553),
    warning: hex_rgb(0xb4832e),
    info: hex_rgb(0x176b86),
    critical: hex_rgb(0xa44440),
    code: hex_rgb(0x0f4c61),
    code_wash: rgba(23, 107, 134, 0.08),
    busy: hex_rgb(0x176b86),
    bubble: hex_rgb(0xedf4f6),
    brand: hex_rgb(0x176b86),
    prompt: hex_rgb(0xedf4f6),
    subtle: hex_rgb(0xf6f8f8),
    added: hex_rgb(0xe5f2eb),
    removed: hex_rgb(0xf7e9e7),
    danger_bg: hex_rgb(0xfbefed),
    code_bg: hex_rgb(0xf5f7f7),
    radius_px: 4.0,
};

/// Default theme. The enum variant is still `ThemeId::Nord`. The colours are
/// `html[data-theme="dark"]` in `design/chat-panel-proposal.html`.
pub const NORD: Theme = Theme {
    id: ThemeId::Nord,
    background: hex_rgb(0x0e151a),
    foreground: hex_rgb(0xe6eef1),
    card: hex_rgb(0x152027),
    card_foreground: hex_rgb(0xe6eef1),
    popover: hex_rgb(0x152027),
    popover_foreground: hex_rgb(0xe6eef1),
    primary: hex_rgb(0x77b9cf),
    primary_foreground: hex_rgb(0x0e151a),
    secondary: hex_rgb(0x233741),
    secondary_foreground: hex_rgb(0xe6eef1),
    muted: hex_rgb(0x101b20),
    muted_foreground: hex_rgb(0x97a8b0),
    faint: hex_rgb(0x7d919a),
    accent: rgba(230, 238, 241, 0.06),
    accent_foreground: hex_rgb(0xe6eef1),
    destructive: hex_rgb(0xf0a09b),
    destructive_foreground: hex_rgb(0x0e151a),
    border: hex_rgb(0x2c3b43),
    input: hex_rgb(0x2c3b43),
    ring: hex_rgb(0x77b9cf),
    sidebar: hex_rgb(0x101a20),
    sidebar_foreground: hex_rgb(0xe6eef1),
    sidebar_border: hex_rgb(0x2c3b43),
    success: hex_rgb(0x8ed9b4),
    warning: hex_rgb(0xc4a15a),
    info: hex_rgb(0x77b9cf),
    critical: hex_rgb(0xf0a09b),
    code: hex_rgb(0x9fd0e0),
    code_wash: rgba(119, 185, 207, 0.12),
    busy: hex_rgb(0x77b9cf),
    bubble: hex_rgb(0x1c3039),
    brand: hex_rgb(0x77b9cf),
    prompt: hex_rgb(0x1c3039),
    subtle: hex_rgb(0x19262d),
    added: hex_rgb(0x19392e),
    removed: hex_rgb(0x402b2b),
    danger_bg: hex_rgb(0x3b2729),
    code_bg: hex_rgb(0x101b20),
    radius_px: 4.0,
};

/// IDE-grade syntax palette derived per theme so keywords, functions, types,
/// strings, numbers, attributes/macros, properties, and comments each remain
/// visually distinct on the app's slate/teal surfaces.
#[derive(Debug, Clone, Copy)]
pub struct SyntaxPalette {
    pub comment: Rgba,
    pub punctuation: Rgba,
    pub keyword: Rgba,
    pub function: Rgba,
    pub ty: Rgba,
    pub string: Rgba,
    pub number: Rgba,
    pub property: Rgba,
    pub attribute: Rgba,
    pub tag: Rgba,
    pub deleted: Rgba,
}

impl SyntaxPalette {
    pub fn for_theme(theme: &Theme) -> Self {
        match theme.id {
            ThemeId::Nord => Self {
                comment: hex_rgb(0x7d919a),
                punctuation: theme.foreground,
                keyword: hex_rgb(0xc59cf0),
                function: hex_rgb(0x77b9cf),
                ty: hex_rgb(0xe5c784),
                string: hex_rgb(0x8ed9b4),
                number: hex_rgb(0xe8a87c),
                property: hex_rgb(0x9fd0e0),
                attribute: hex_rgb(0xd49a6a),
                tag: hex_rgb(0xe68e98),
                deleted: theme.destructive,
            },
            ThemeId::Light => Self {
                comment: hex_rgb(0x6d7f87),
                punctuation: theme.foreground,
                keyword: hex_rgb(0x7c3aed),
                function: hex_rgb(0x176b86),
                ty: hex_rgb(0x9a6700),
                string: hex_rgb(0x226e4b),
                number: hex_rgb(0xb85d19),
                property: hex_rgb(0x0f4c61),
                attribute: hex_rgb(0x8a4b08),
                tag: hex_rgb(0xb5384b),
                deleted: theme.destructive,
            },
        }
    }
}

pub const FONT_SANS: &str = "Geist";
pub const FONT_MONO: &str = "Geist Mono";

/// Root font size matching `clamp(14px, 1vw + 11px, 18px)` at 1440px width.
pub fn root_font_px(window_width: f32) -> f32 {
    let fluid = window_width * 0.01 + 11.0;
    fluid.clamp(14.0, 18.0)
}

/// Artifact evidence stacking breakpoint from `index.css` (760px).
pub const ARTIFACT_EVIDENCE_BREAKPOINT: f32 = 760.0;

pub const DEFAULT_WINDOW_WIDTH: f32 = 1440.0;
pub const DEFAULT_WINDOW_HEIGHT: f32 = 900.0;
/// Low enough that the `max-width: 800px` narrow shell layout is reachable.
pub const MIN_WINDOW_WIDTH: f32 = 480.0;
pub const MIN_WINDOW_HEIGHT: f32 = 480.0;
/// `max-width: 800px`: session drawer and files overlay instead of docking.
pub const NARROW_SHELL: f32 = 800.0;
/// Docked session column. Matches `DRAWER_WIDTH` in `views/sessions`.
pub const SESSION_DRAWER_WIDTH: f32 = 242.0;
/// Files column beside the thread. The proposal's changes pane is 280px.
/// Overlays when the content width is at or below [`NARROW_SHELL`].
pub const FILES_COLUMN_WIDTH: f32 = 280.0;

/// Execution-checklist panel beside the thread. It opens at the width the
/// plan mock's aside suggests, and its left edge drags between the bounds
/// below: narrower truncates every step title, wider leaves too little
/// transcript beside it to read.
pub const EXECUTION_PANEL_WIDTH: f32 = 330.0;
pub const EXECUTION_PANEL_MIN: f32 = 260.0;
pub const EXECUTION_PANEL_MAX: f32 = 640.0;
/// Transcript the checklist must leave beside itself, so widening the panel
/// never makes the thread unreadable.
pub const EXECUTION_PANEL_MIN_CHAT: f32 = 420.0;
/// Hit area of the checklist's left edge, wider than the seam it draws.
pub const EXECUTION_PANEL_RESIZE_HANDLE: f32 = 6.0;

/// Embedded browser pane. It opens at this width and its left edge drags
/// between the bounds below: narrower cannot show a page, wider leaves too
/// little transcript beside it to read.
pub const BROWSER_PANE_WIDTH: f32 = 520.0;
pub const BROWSER_PANE_MIN: f32 = 360.0;
pub const BROWSER_PANE_MAX: f32 = 960.0;
/// Transcript the pane must leave beside itself, so widening the browser never
/// makes the thread unreadable.
pub const BROWSER_PANE_MIN_CHAT: f32 = 360.0;
/// Hit area of the pane's left edge, wider than the seam it draws.
pub const BROWSER_RESIZE_HANDLE: f32 = 6.0;

/// Traffic-light origin for a transparent macOS titlebar. The platform places
/// the close button here and lays minimize and zoom out from that frame.
pub const TRAFFIC_LIGHT_X: f32 = 14.0;
pub const TRAFFIC_LIGHT_Y: f32 = 18.0;
/// Right edge of the band those buttons occupy: origin, three 14px buttons,
/// 8px between them, then 12px before the first app control.
pub const TRAFFIC_LIGHT_CLEARANCE: f32 = TRAFFIC_LIGHT_X + 3.0 * 14.0 + 2.0 * 8.0 + 12.0;
pub const TITLEBAR_HEIGHT: f32 = 58.0;
