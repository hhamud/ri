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
    pub bubble: Rgba,
    pub brand: Rgba,
    pub prompt: Rgba,
    pub subtle: Rgba,
    pub added: Rgba,
    pub removed: Rgba,
    pub danger_bg: Rgba,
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

pub fn root_font_px(window_width: f32) -> f32 {
    let fluid = window_width * 0.01 + 11.0;
    fluid.clamp(14.0, 18.0)
}

pub const ARTIFACT_EVIDENCE_BREAKPOINT: f32 = 760.0;

pub const DEFAULT_WINDOW_WIDTH: f32 = 1440.0;
pub const DEFAULT_WINDOW_HEIGHT: f32 = 900.0;
pub const MIN_WINDOW_WIDTH: f32 = 480.0;
pub const MIN_WINDOW_HEIGHT: f32 = 480.0;
pub const NARROW_SHELL: f32 = 800.0;
pub const SESSION_DRAWER_WIDTH: f32 = 242.0;
/// How narrow and how wide the drawer's edge can be dragged.
pub const DRAWER_MIN_WIDTH: f32 = 208.0;
pub const DRAWER_MAX_WIDTH: f32 = 420.0;
/// The drawer never grows past this much room for the conversation.
pub const DRAWER_MIN_CHAT: f32 = 340.0;
pub const FILES_COLUMN_WIDTH: f32 = 280.0;

pub const EXECUTION_PANEL_WIDTH: f32 = 330.0;
pub const EXECUTION_PANEL_MIN: f32 = 260.0;
pub const EXECUTION_PANEL_MAX: f32 = 640.0;
pub const EXECUTION_PANEL_MIN_CHAT: f32 = 420.0;
pub const EXECUTION_PANEL_RESIZE_HANDLE: f32 = 6.0;

pub const BROWSER_PANE_WIDTH: f32 = 520.0;
pub const BROWSER_PANE_MIN: f32 = 360.0;
pub const BROWSER_PANE_MAX: f32 = 960.0;
pub const BROWSER_PANE_MIN_CHAT: f32 = 360.0;
pub const BROWSER_RESIZE_HANDLE: f32 = 6.0;

pub const TRAFFIC_LIGHT_X: f32 = 14.0;
pub const TRAFFIC_LIGHT_Y: f32 = 18.0;
pub const TRAFFIC_LIGHT_CLEARANCE: f32 = TRAFFIC_LIGHT_X + 3.0 * 14.0 + 2.0 * 8.0 + 12.0;
pub const TITLEBAR_HEIGHT: f32 = 58.0;
