use gpui::Rgba;

use super::{Theme, ThemeId};

fn with_alpha(color: Rgba, alpha: f32) -> Rgba {
    Rgba { a: alpha, ..color }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Alphas {
    pub canvas: f32,
    pub chrome: f32,
    pub well: f32,
    pub pop: f32,
    pub scrim: f32,
}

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

    pub fn scrim(&self, frost: Frost) -> Rgba {
        with_alpha(self.background, frost.alphas(self.id).scrim)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const THEMES: [ThemeId; 2] = [ThemeId::Light, ThemeId::Nord];

    fn surfaces(theme: Theme, frost: Frost) -> [(&'static str, Rgba, Rgba); 4] {
        [
            ("canvas", theme.surface_canvas(frost), theme.background),
            ("chrome", theme.surface_chrome(frost), theme.sidebar),
            ("well", theme.surface_well(frost), theme.muted),
            ("pop", theme.surface_pop(frost), theme.popover),
        ]
    }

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
