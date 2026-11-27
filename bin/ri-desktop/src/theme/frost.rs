//! Frost alpha ladder and the surfaces it drives.

use gpui::Rgba;

use super::{Theme, ThemeId};

fn with_alpha(color: Rgba, alpha: f32) -> Rgba {
    Rgba { a: alpha, ..color }
}

/// How much of the window's blurred backdrop each surface lets through.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Alphas {
    pub canvas: f32,
    pub chrome: f32,
    pub well: f32,
    pub pop: f32,
    /// How much the shell dims the backdrop before any surface composites.
    pub scrim: f32,
}

/// Frost intensity. `Off` is the default and matches the proposal: every surface
/// is the theme colour at full opacity. The other levels stay so the ladder can
/// still be reviewed; they are not what the app paints on launch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Frost {
    #[default]
    Off,
    Low,
    Med,
    High,
}

impl Frost {
    pub const ALL: [Frost; 4] = [Frost::Off, Frost::Low, Frost::Med, Frost::High];

    pub fn as_str(self) -> &'static str {
        match self {
            Frost::Off => "off",
            Frost::Low => "low",
            Frost::Med => "med",
            Frost::High => "high",
        }
    }

    /// Canvas is Off 1, Low 0.85, Med 0.70, High 0.55 on both themes. Chrome
    /// (the sidebar) is denser: Off 1, Low 0.93, Med 0.86, High 0.74. Off is
    /// the default, so the running app is the opaque mock. The scrim is 0
    /// at every level so it does not composite on top of a translucent canvas.
    ///
    /// Wells keep a strictly decreasing per-theme ladder. `pop` stays
    /// near-opaque (>= 0.95): a popover floats over content, not over the
    /// blurred backdrop.
    pub fn alphas(self, id: ThemeId) -> Alphas {
        let (canvas, chrome, scrim) = match self {
            Frost::Off => (1.0, 1.0, 0.0),
            Frost::Low => (0.85, 0.93, 0.0),
            Frost::Med => (0.70, 0.86, 0.0),
            Frost::High => (0.55, 0.74, 0.0),
        };
        let (well, pop) = match (id, self) {
            (_, Frost::Off) => (1.0, 1.0),
            (ThemeId::Nord, Frost::Low) => (0.82, 1.0),
            (ThemeId::Nord, Frost::Med) => (0.70, 0.98),
            (ThemeId::Nord, Frost::High) => (0.54, 0.96),
            (ThemeId::Light, Frost::Low) => (0.90, 1.0),
            (ThemeId::Light, Frost::Med) => (0.82, 0.98),
            (ThemeId::Light, Frost::High) => (0.70, 0.96),
        };
        Alphas {
            canvas,
            chrome,
            well,
            pop,
            scrim,
        }
    }
}

impl Theme {
    /// The four composed surfaces the frost ladder drives. Every panel should use
    /// one of these rather than a raw token, so each layer of the frost has
    /// exactly one control point.
    ///
    /// Each is the theme's *own* token with an alpha applied - never a second
    /// colour. A composed surface built from anything else silently stops
    /// reproducing the theme: light `--sidebar-rgb` once sat at 250 while the
    /// token was `#f4f4f4` (244), which made frost composite from a colour the
    /// theme does not contain and broke `Off`. [`surface_alpha_matches_tokens`]
    /// guards against that returning.
    pub fn surface_canvas(&self, frost: Frost) -> Rgba {
        with_alpha(self.background, frost.alphas(self.id).canvas)
    }

    pub fn surface_chrome(&self, frost: Frost) -> Rgba {
        with_alpha(self.sidebar, frost.alphas(self.id).chrome)
    }

    pub fn surface_well(&self, frost: Frost) -> Rgba {
        with_alpha(self.muted, frost.alphas(self.id).well)
    }

    pub fn surface_pop(&self, frost: Frost) -> Rgba {
        with_alpha(self.popover, frost.alphas(self.id).pop)
    }

    /// Backdrop dim kept for capture callers. Alpha is 0 at every frost level.
    ///
    /// The surface alpha is the glass. A scrim under a 70% canvas composites
    /// again (`1 - (1 - canvas) * (1 - scrim)`), which is how Med used to read
    /// as ~87% (dark) and ~95% (light). The helper stays so those callers still
    /// compile; it paints nothing.
    pub fn scrim(&self, frost: Frost) -> Rgba {
        with_alpha(self.background, frost.alphas(self.id).scrim)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const THEMES: [ThemeId; 2] = [ThemeId::Light, ThemeId::Nord];

    /// A theme's four surfaces, paired with the token each must be composed from.
    fn surfaces(theme: Theme, frost: Frost) -> [(&'static str, Rgba, Rgba); 4] {
        [
            ("canvas", theme.surface_canvas(frost), theme.background),
            ("chrome", theme.surface_chrome(frost), theme.sidebar),
            ("well", theme.surface_well(frost), theme.muted),
            ("pop", theme.surface_pop(frost), theme.popover),
        ]
    }

    /// Every composed surface must be its theme's *own* token with an alpha on it,
    /// never a second colour.
    ///
    /// This guards a bug that already happened: a hand-written RGB triple for the
    /// light theme's sidebar sat at 250 while `sidebar` was `#f4f4f4` (244), so
    /// every light surface was composited from a colour the theme does not
    /// contain - and `Off` silently stopped reproducing the theme, while the
    /// reversibility claim had already been reported as verified.
    #[test]
    fn composed_surfaces_are_built_from_their_own_tokens() {
        for id in THEMES {
            let theme = Theme::get(id);
            for frost in Frost::ALL {
                for (name, surface, token) in surfaces(theme, frost) {
                    assert_eq!(
                        (surface.r, surface.g, surface.b),
                        (token.r, token.g, token.b),
                        "{id:?}/{frost:?}: surface_{name} drifted from its token"
                    );
                }
            }
        }
    }

    /// `Off` must reproduce the pre-frost rendering exactly. Without this the
    /// theme is not reversible, and could not ship independently of everything
    /// else - which is the whole reason it is a setting rather than a rewrite.
    #[test]
    fn frost_off_reproduces_the_theme_exactly() {
        for id in THEMES {
            let theme = Theme::get(id);
            for (name, surface, token) in surfaces(theme, Frost::Off) {
                assert_eq!(
                    surface.a, 1.0,
                    "{id:?}: surface_{name} is not opaque at Off"
                );
                assert_eq!(
                    (surface.r, surface.g, surface.b),
                    (token.r, token.g, token.b),
                    "{id:?}: surface_{name} is not the raw token at Off"
                );
            }
        }
    }

    /// Each step must be a real change, or a level on the control would do
    /// nothing.
    ///
    /// The three layers that track frost must be *strictly* more transparent at
    /// every step. Popovers are only non-increasing: they are held at 100% for
    /// both Off and Low, because there is no reason to make something float
    /// translucently over content just because the panel behind it got a tint.
    #[test]
    fn every_step_of_the_ladder_is_a_real_change() {
        for id in THEMES {
            let theme = Theme::get(id);
            for index in 0..3 {
                let alphas: Vec<f32> = Frost::ALL
                    .iter()
                    .map(|frost| surfaces(theme, *frost)[index].1.a)
                    .collect();
                let name = surfaces(theme, Frost::Med)[index].0;
                assert!(
                    alphas.windows(2).all(|pair| pair[0] > pair[1]),
                    "{id:?}: surface_{name} ladder is not strictly decreasing: {alphas:?}"
                );
            }
            let pop: Vec<f32> = Frost::ALL
                .iter()
                .map(|frost| theme.surface_pop(*frost).a)
                .collect();
            assert!(
                pop.windows(2).all(|pair| pair[0] >= pair[1]),
                "{id:?}: popover must never get *more* opaque as frost rises: {pop:?}"
            );
            assert!(
                pop[0] > pop[3],
                "{id:?}: the popover never responds to frost at all"
            );
        }
    }

    /// Default Med is 70% glass. The scrim must not add a second layer:
    /// `1 - (1 - canvas) * (1 - scrim)` is the opacity you actually see.
    #[test]
    fn default_med_is_seventy_percent_effective_and_text_is_opaque() {
        for id in THEMES {
            let theme = Theme::get(id);
            assert_eq!(
                theme.foreground.a, 1.0,
                "{id:?}: foreground must stay opaque"
            );
            let canvas = theme.surface_canvas(Frost::Med).a;
            let scrim = theme.scrim(Frost::Med).a;
            let effective = 1.0 - (1.0 - canvas) * (1.0 - scrim);
            assert!(
                (effective - 0.70).abs() < 1e-5,
                "{id:?}: effective Med opacity {effective} is not 0.70 (canvas {canvas}, scrim {scrim})"
            );
            assert_eq!(
                scrim, 0.0,
                "{id:?}: scrim must not composite under the canvas"
            );
        }
    }

    /// Popovers are the one layer that floats over content, and nothing on this
    /// platform can blur what sits behind them, so text would ghost through
    /// unblurred. They stay dense at every level - unlike chrome, which is free to
    /// go far lower precisely because it never overlaps anything.
    #[test]
    fn popovers_stay_near_opaque_at_every_level() {
        for id in THEMES {
            let theme = Theme::get(id);
            for frost in Frost::ALL {
                let alpha = theme.surface_pop(frost).a;
                assert!(
                    alpha >= 0.95,
                    "{id:?}/{frost:?}: popover alpha {alpha} is too transparent to read over content"
                );
                // And the chrome must actually be the freer of the two, or the
                // ladder is not expressing the distinction it claims to.
                if frost != Frost::Off {
                    assert!(
                        theme.surface_chrome(frost).a < alpha,
                        "{id:?}/{frost:?}: chrome should be more translucent than a popover"
                    );
                }
            }
        }
    }
}
