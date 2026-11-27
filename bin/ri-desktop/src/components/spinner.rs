//! A small spinning ring for work that is still in flight.
//!
//! The work log bar already opens itself while a tool call runs, but nothing in
//! the bar itself says the call is still going: the duration reads "live" only
//! while the model is writing, not while a command is executing. A ring that
//! turns is the cheapest signal that fits the 12px chrome around it.
//!
//! GPUI has no element transform, so the ring cannot be an SVG rotated by a
//! style. It is drawn instead: a stroked arc built with [`PathBuilder`] and
//! painted onto a canvas, its start angle taken from the animation's progress.
//! `repeat_synced` phase-locks the turn to the app's shared clock, so a spinner
//! beside a skeleton-bar shimmer advances together instead of each starting when
//! it mounted. Like the skeleton, this renders statically and schedules no
//! frames when the app has reduce-motion set.

use std::time::Duration;

use gpui::{
    Animation, AnimationExt, Bounds, ElementId, IntoElement, ParentElement, PathBuilder, Pixels,
    Point, Rgba, Styled, canvas, div, point, px,
};

use crate::theme::Theme;

/// One full turn. Quick enough to read as motion, slow enough not to strobe at
/// the small size the bar uses it.
const SPIN_MS: u64 = 900;
/// How much of the ring is drawn, as a fraction of a turn. The gap is what makes
/// the turn legible: a closed circle spinning reads as static.
const ARC: f32 = 0.72;
// The ring must not close, or it reads as static while it turns.
const _: () = assert!(ARC > 0.0 && ARC < 1.0, "a closed ring would look static");
/// Line segments approximating the arc. The curve is smooth at this size well
/// before this count, and the path is rebuilt every frame.
const STEPS: usize = 24;
/// Stroke width as a fraction of the diameter, so the ring scales with `size`.
const STROKE_FRACTION: f32 = 0.12;
/// Narrowest stroke, so a tiny ring still has a visible line.
const STROKE_MIN: f32 = 1.0;

/// A ring that spins once per [`SPIN_MS`], `size` px across.
///
/// `id` keeps the animation's phase stable across frames; pass something unique
/// to the spinner's position in the tree, as with any animated element.
pub fn spinner(theme: Theme, id: impl Into<ElementId>, size: f32) -> impl IntoElement {
    let color = theme.muted_foreground;
    div().size(px(size)).flex_shrink_0().with_animation(
        id,
        Animation::new(Duration::from_millis(SPIN_MS)).repeat_synced(),
        move |el, t| el.child(spinner_arc(color, size, t)),
    )
}

/// The stroked arc for one frame, its start angle set by `t` in `0..1`.
fn spinner_arc(color: Rgba, size: f32, t: f32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds: Bounds<Pixels>, _, window, _| {
            let mut arc = PathBuilder::stroke(px(stroke_width(size)));
            for (step, at) in arc_points(bounds.center(), size, t).into_iter().enumerate() {
                if step == 0 {
                    arc.move_to(at);
                } else {
                    arc.line_to(at);
                }
            }
            if let Ok(path) = arc.build() {
                window.paint_path(path, color);
            }
        },
    )
    .size(px(size))
}

/// Points along the ring, from the arc's leading edge to its trailing edge, for
/// progress `t`. Sampled on the stack as a fixed polyline: zero heap
/// allocations per animation frame.
fn arc_points(center: Point<Pixels>, size: f32, t: f32) -> [Point<Pixels>; STEPS + 1] {
    let radius = (size - stroke_width(size)) / 2.0;
    let start = arc_start(t);
    let sweep = ARC * std::f32::consts::TAU;
    std::array::from_fn(|step| {
        let angle = start + sweep * step as f32 / STEPS as f32;
        point(
            center.x + px(radius * angle.cos()),
            center.y + px(radius * angle.sin()),
        )
    })
}

/// The arc's leading angle for progress `t`, in radians. Wraps, so the ring is
/// continuous across the loop seam rather than jumping back to zero.
fn arc_start(t: f32) -> f32 {
    t.rem_euclid(1.0) * std::f32::consts::TAU
}

/// Stroke width for a ring `size` px across.
fn stroke_width(size: f32) -> f32 {
    (size * STROKE_FRACTION).max(STROKE_MIN)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stroke_scales_with_the_ring_but_never_vanishes() {
        assert_eq!(stroke_width(12.0), 12.0 * STROKE_FRACTION);
        assert_eq!(
            stroke_width(2.0),
            STROKE_MIN,
            "clamped so a tiny ring shows"
        );
    }

    /// Every sampled point must sit on the ring, not spiral off it: the radius
    /// is constant across the arc.
    #[test]
    fn every_arc_point_rides_the_ring() {
        let center = point(px(6.0), px(6.0));
        let size = 12.0;
        let radius = (size - stroke_width(size)) / 2.0;
        for at in arc_points(center, size, 0.3) {
            let dx = (at.x - center.x).as_f32();
            let dy = (at.y - center.y).as_f32();
            let r = (dx * dx + dy * dy).sqrt();
            assert!((r - radius).abs() < 0.05, "point off the ring: {r}");
        }
    }

    /// The polyline must cover exactly the intended fraction of a turn, so the
    /// gap reads the same at every phase.
    #[test]
    fn the_arc_spans_a_partial_turn() {
        let points = arc_points(point(px(0.0), px(0.0)), 12.0, 0.0);
        assert_eq!(points.len(), STEPS + 1);
        let angle = |p: Point<Pixels>| p.y.as_f32().atan2(p.x.as_f32());
        let span = (angle(points[STEPS]) - angle(points[0])).rem_euclid(std::f32::consts::TAU);
        assert!((span - ARC * std::f32::consts::TAU).abs() < 0.01);
    }

    #[test]
    fn the_start_angle_wraps_a_full_turn() {
        let tau = std::f32::consts::TAU;
        assert_eq!(arc_start(0.0), 0.0);
        assert!((arc_start(0.25) - tau / 4.0).abs() < 1e-6);
        assert!(
            (arc_start(1.0) - arc_start(0.0)).abs() < 1e-6,
            "a full turn lands on the same angle, so the loop seam is continuous"
        );
    }
}
