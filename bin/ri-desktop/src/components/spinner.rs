use std::time::Duration;

use gpui::{
    Animation, AnimationExt, Bounds, ElementId, IntoElement, ParentElement, PathBuilder, Pixels,
    Point, Rgba, Styled, canvas, div, point, px,
};

use crate::theme::Theme;

const SPIN_MS: u64 = 900;
const ARC: f32 = 0.72;
const _: () = assert!(ARC > 0.0 && ARC < 1.0, "a closed ring would look static");
const STEPS: usize = 24;
const STROKE_FRACTION: f32 = 0.12;
const STROKE_MIN: f32 = 1.0;

pub fn spinner(theme: Theme, id: impl Into<ElementId>, size: f32) -> impl IntoElement {
    let color = theme.muted_foreground;
    div().size(px(size)).flex_shrink_0().with_animation(
        id,
        Animation::new(Duration::from_millis(SPIN_MS)).repeat_synced(),
        move |el, t| el.child(spinner_arc(color, size, t)),
    )
}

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

fn arc_start(t: f32) -> f32 {
    t.rem_euclid(1.0) * std::f32::consts::TAU
}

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
