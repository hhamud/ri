//! Bundled Lucide icons.
//!
//! The geometry is generated from the `lucide-react` package pinned by
//! `ri-web` (see `assets/icons/lucide/README.md`), so these are the same shapes
//! the Electron renderer draws. Sizes mirror the Tailwind classes `ri-web`
//! uses: `w-3 h-3` is [`ICON_SM`], `h-3.5 w-3.5` is [`ICON_XS`], `w-4 h-4` is
//! [`ICON_MD`], and `w-5 h-5` is [`ICON_LG`].
//!
//! GPUI rasterizes an SVG into a monochrome alpha mask and tints it with the
//! inherited text color, so an icon's color comes from `text_color` on the
//! element or an ancestor.

use std::borrow::Cow;

use gpui::{AssetSource, SharedString, Styled, Svg, px, svg};

/// `w-3 h-3` — session-row and footer glyphs in the drawer.
pub const ICON_SM: f32 = 12.0;
/// `h-3.5 w-3.5` — the header's "Open in Zed" glyph.
pub const ICON_XS: f32 = 14.0;
/// `w-4 h-4` — the default control glyph size.
pub const ICON_MD: f32 = 16.0;
/// `w-5 h-5` — the drawer toggle in the header.
pub const ICON_LG: f32 = 20.0;

macro_rules! icons {
    ($($variant:ident => $slug:literal),+ $(,)?) => {
        /// A Lucide icon bundled with the native client.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum Icon {
            $($variant),+
        }

        impl Icon {
            /// The upstream Lucide slug for this icon.
            pub fn slug(self) -> &'static str {
                match self {
                    $(Self::$variant => $slug),+
                }
            }

            /// Static asset key used by [`IconAssets`] so GPUI caches each
            /// rasterized glyph without hashing or copying SVG bytes per frame.
            pub fn asset_path(self) -> &'static str {
                match self {
                    $(Self::$variant => concat!("icons/lucide/", $slug, ".svg")),+
                }
            }

            /// Look up an icon from its static asset key.
            pub fn from_asset_path(path: &str) -> Option<Self> {
                match path {
                    $(concat!("icons/lucide/", $slug, ".svg") => Some(Self::$variant)),+,
                    _ => None,
                }
            }

            /// The bundled SVG bytes, tinted at render time by the text color.
            pub fn bytes(self) -> &'static [u8] {
                match self {
                    $(Self::$variant => include_bytes!(concat!(
                        "../../assets/icons/lucide/",
                        $slug,
                        ".svg"
                    ))),+
                }
            }
        }

        /// Every bundled icon, for exhaustive tests and asset audits.
        pub const ALL_ICONS: &[Icon] = &[$(Icon::$variant),+];
    };
}

icons! {
    Archive => "archive",
    ArchiveRestore => "archive-restore",
    ArrowLeft => "arrow-left",
    ArrowUpRight => "arrow-up-right",
    BarChart3 => "bar-chart-3",
    ChevronDown => "chevron-down",
    ChevronLeft => "chevron-left",
    ChevronRight => "chevron-right",
    Download => "download",
    ExternalLink => "external-link",
    FileCode => "file-code",
    FileImage => "file-image",
    FileText => "file-text",
    FolderOpen => "folder-open",
    FolderPlus => "folder-plus",
    GitBranch => "git-branch",
    Globe => "globe",
    Menu => "menu",
    Moon => "moon",
    MoreHorizontal => "more-horizontal",
    Paperclip => "paperclip",
    Pin => "pin",
    Plus => "plus",
    RefreshCw => "refresh-cw",
    Send => "send",
    Search => "search",
    Settings => "settings",
    ShieldCheck => "shield-check",
    Square => "square",
    Sun => "sun",
    Trash2 => "trash-2",
    Wand2 => "wand-2",
    X => "x",
}

/// Zero-copy [`AssetSource`] serving the bundled Lucide icons to GPUI's SVG
/// renderer so `icon_at` avoids hashing and heap-copying SVG bytes every frame.
pub struct IconAssets;

impl AssetSource for IconAssets {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        Ok(Icon::from_asset_path(path).map(|kind| Cow::Borrowed(kind.bytes())))
    }

    fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
        if path.is_empty() || path == "icons" || path == "icons/lucide" {
            Ok(ALL_ICONS
                .iter()
                .map(|kind| SharedString::new_static(kind.asset_path()))
                .collect())
        } else {
            Ok(Vec::new())
        }
    }
}

/// An icon at an explicit size, matching a Tailwind size from `ri-web`
/// ([`ICON_SM`], [`ICON_XS`], [`ICON_MD`], or [`ICON_LG`]).
pub fn icon_at(kind: Icon, size: f32) -> Svg {
    svg()
        .path(SharedString::new_static(kind.asset_path()))
        .size(px(size))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::SvgRenderer;
    use std::sync::Arc;

    /// The bundled assets are what the enum claims they are: a canonical 24x24
    /// Lucide document with at least one shape, so an icon can never silently
    /// render as a blank box.
    #[test]
    fn every_icon_is_a_non_empty_lucide_document() {
        const SHAPES: [&str; 7] = [
            "<path",
            "<circle",
            "<rect",
            "<line",
            "<polyline",
            "<polygon",
            "<ellipse",
        ];
        for &kind in ALL_ICONS {
            let svg = std::str::from_utf8(kind.bytes())
                .unwrap_or_else(|e| panic!("{}: not utf-8: {e}", kind.slug()));
            assert!(
                svg.starts_with("<svg"),
                "{}: missing <svg root",
                kind.slug()
            );
            assert!(
                svg.contains(r#"viewBox="0 0 24 24""#),
                "{}: unexpected viewBox",
                kind.slug()
            );
            assert!(
                svg.contains(r#"stroke-width="2""#),
                "{}: Lucide stroke weight changed",
                kind.slug()
            );
            assert!(
                SHAPES.iter().any(|shape| svg.contains(shape)),
                "{}: no drawable shape",
                kind.slug()
            );
        }
    }

    /// Slugs are unique, so no two variants can quietly share one asset.
    #[test]
    fn icon_slugs_are_unique() {
        let mut slugs: Vec<&str> = ALL_ICONS.iter().map(|kind| kind.slug()).collect();
        let total = slugs.len();
        slugs.sort_unstable();
        slugs.dedup();
        assert_eq!(slugs.len(), total, "duplicate icon slug");
    }

    #[test]
    fn icon_assets_serves_every_bundled_icon() {
        let assets = IconAssets;
        let listed = assets.list("icons/lucide").expect("list succeeds");
        assert_eq!(listed.len(), ALL_ICONS.len());
        for &kind in ALL_ICONS {
            let loaded = assets
                .load(kind.asset_path())
                .expect("load succeeds")
                .expect("icon exists");
            assert_eq!(&*loaded, kind.bytes());
        }
        assert!(
            assets
                .load("icons/lucide/does-not-exist.svg")
                .unwrap()
                .is_none()
        );
    }

    /// Rasterize every icon through GPUI's own SVG renderer.
    ///
    /// This is the code path `svg().paint()` uses, so it catches the failure a
    /// screenshot would be needed for otherwise: an asset that parses but
    /// paints nothing (an unresolvable paint color, a stripped stroke) would
    /// still pass the text checks above and render as an invisible gap.
    #[test]
    fn every_icon_rasterizes_to_visible_pixels() {
        let renderer = SvgRenderer::new(Arc::new(()));
        // 24x24 source, rendered at 2x then doubled by the renderer, so the
        // resulting frame is 96x96 and coverage is stable across icons.
        let image = renderer
            .render_single_frame(Icon::Menu.bytes(), 2.0)
            .expect("renderer accepts a bundled icon");
        let expected = image.size(0);
        assert_eq!(expected.width.0, 96, "unexpected raster width");
        assert_eq!(expected.height.0, 96, "unexpected raster height");

        // Each icon must rasterize to distinct pixels. Coverage alone cannot
        // tell two different glyphs apart, so this is what proves the enum's
        // assets are actually different icons rather than one shape repeated.
        let mut rendered: Vec<(Icon, Vec<u8>)> = Vec::with_capacity(ALL_ICONS.len());

        for &kind in ALL_ICONS {
            // Every icon declares the same viewBox, so the rendered frame size
            // must match; a mismatch means an asset drifted from Lucide's grid.
            let image = renderer
                .render_single_frame(kind.bytes(), 2.0)
                .unwrap_or_else(|e| panic!("{}: render failed: {e}", kind.slug()));
            assert_eq!(
                image.size(0),
                expected,
                "{}: rendered at an unexpected size",
                kind.slug()
            );

            let bytes = image
                .as_bytes(0)
                .unwrap_or_else(|| panic!("{}: no frame", kind.slug()));
            let covered = bytes
                .chunks_exact(4)
                // GPUI stores these frames as BGRA, so alpha is the last byte.
                .filter(|pixel| pixel[3] > 0)
                .count();
            let total = bytes.len() / 4;
            let coverage = covered as f64 / total as f64;

            assert!(
                coverage > 0.02,
                "{}: renders as {:.3}% coverage — effectively invisible",
                kind.slug(),
                coverage * 100.0
            );
            assert!(
                coverage < 0.85,
                "{}: renders as {:.1}% coverage — a filled block, not a stroke icon",
                kind.slug(),
                coverage * 100.0
            );

            rendered.push((kind, bytes.to_vec()));
        }

        for (index, (kind, pixels)) in rendered.iter().enumerate() {
            if let Some((other, _)) = rendered[index + 1..]
                .iter()
                .find(|(_, other_pixels)| other_pixels == pixels)
            {
                panic!(
                    "{} and {} rasterize to identical pixels; one asset is wrong",
                    kind.slug(),
                    other.slug()
                );
            }
        }
    }
}
