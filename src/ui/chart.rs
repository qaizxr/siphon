//! Lightweight, non-interactive charts for live readings.

use gpui::{
    Bounds, Hsla, IntoElement, LineCap, LineJoin, PathBuilder, PathStyle, Point, StrokeOptions,
    Styled, Window, canvas, fill, linear_color_stop, linear_gradient, point, px, size,
};

/// Fit the data to the available frame. With a fixed time window, newly
/// collected samples begin at the right edge and the past stays blank.
pub fn sparkline(
    samples: impl IntoIterator<Item = f64>,
    color: Hsla,
    height: f32,
    window_size: usize,
) -> impl IntoElement {
    rate_plot(samples, color, height, window_size, 1.)
}

pub fn rate_plot(
    samples: impl IntoIterator<Item = f64>,
    color: Hsla,
    height: f32,
    window_size: usize,
    ceiling: f64,
) -> impl IntoElement {
    let points: Vec<_> = samples.into_iter().filter(|v| v.is_finite()).collect();
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let w = f32::from(bounds.size.width);
            let h = f32::from(bounds.size.height);
            if w <= 3. || h <= 3. || points.len() < 2 {
                return;
            }
            let max = points.iter().copied().fold(ceiling.max(1.), f64::max);
            let step = w / (points.len().max(window_size) - 1) as f32;
            let left = bounds.right() - px(step * (points.len() - 1) as f32);
            let mut stroke = PathBuilder::stroke(px(1.75));
            let mut area = PathBuilder::fill();
            area.move_to(point(left, bounds.bottom()));
            for (i, val) in points.iter().enumerate() {
                let ratio = (*val / max).clamp(0.0, 1.0) as f32;
                let x = left + px(i as f32 * step);
                let y = bounds.bottom() - px((h - 3.) * ratio + 1.5);
                let sample = point(x, y);
                if i == 0 {
                    stroke.move_to(sample);
                } else {
                    stroke.line_to(sample);
                }
                area.line_to(sample);
            }
            area.line_to(point(bounds.right(), bounds.bottom()));
            area.close();
            if let Ok(path) = area.build() {
                window.paint_path(
                    path,
                    linear_gradient(
                        180.,
                        linear_color_stop(color.opacity(0.26), 0.),
                        linear_color_stop(color.opacity(0.01), 1.),
                    ),
                );
            }
            if let Ok(path) = stroke.build() {
                window.paint_path(path, color);
            }
        },
    )
    .w_full()
    .h(px(height))
}

/// Geometry and paint options for the smooth 60-sample area plot.
#[derive(Clone, Copy)]
pub struct SmoothPlot {
    pub height: f32,
    pub stroke_width: f32,
    pub paper: Hsla,
    /// Horizontal dashed rules drawn at 25, 50 and 75 percent.
    pub grid: Option<Hsla>,
    /// Value treated as the top of the plot. Samples above it are clamped.
    pub ceiling: f64,
    /// When false, the newest portion of the series collapses to a low
    /// baseline, matching the idle state of the design reference.
    pub active: bool,
}

/// Smooth, filled 60-point plot matching the desktop design reference:
/// cubic midpoint segments, optional dashed grid, 30% to 0% gradient fill
/// and a right-aligned endpoint halo, dot and paper ring.
pub fn smooth_plot(
    samples: impl IntoIterator<Item = f64>,
    color: Hsla,
    style: SmoothPlot,
) -> impl IntoElement {
    let raw: Vec<f64> = samples.into_iter().filter(|v| v.is_finite()).collect();
    let ceiling = style.ceiling.max(1.);
    let mut values = [4f32; 60];
    let raw = &raw[raw.len().saturating_sub(60)..];
    let start = 60 - raw.len();
    for (slot, value) in values[start..].iter_mut().zip(raw.iter()) {
        *slot = ((*value / ceiling * 100.) as f32).clamp(4., 100.);
    }
    if !style.active {
        values[51..].fill(4.);
    }
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let w = f32::from(bounds.size.width);
            let h = f32::from(bounds.size.height);
            if w <= 14. || h <= 4. {
                return;
            }
            let plot_w = w - 10.;
            let x_at = |i: usize| bounds.left() + px(i as f32 * plot_w / 59.);
            let y_at = |value: f32| bounds.bottom() - px(value * h / 100.);
            let points: Vec<Point<gpui::Pixels>> =
                (0..60).map(|i| point(x_at(i), y_at(values[i]))).collect();

            if let Some(grid_color) = style.grid {
                for ratio in [0.25_f32, 0.5, 0.75] {
                    let y = bounds.top() + px(h * ratio);
                    let mut line = PathBuilder::stroke(px(1.)).dash_array(&[px(3.), px(5.)]);
                    line.move_to(point(bounds.left(), y));
                    line.line_to(point(bounds.right(), y));
                    if let Ok(path) = line.build() {
                        window.paint_path(path, grid_color);
                    }
                }
            }

            let mut curve = PathBuilder::fill();
            curve.move_to(points[0]);
            for i in 1..points.len() {
                let mid_x = (points[i].x + points[i - 1].x) / 2.;
                curve.cubic_bezier_to(
                    points[i],
                    point(mid_x, points[i - 1].y),
                    point(mid_x, points[i].y),
                );
            }
            let line_end = points[59];
            curve.line_to(point(line_end.x, bounds.bottom()));
            curve.line_to(point(bounds.left(), bounds.bottom()));
            curve.close();
            if let Ok(path) = curve.build() {
                window.paint_path(
                    path,
                    linear_gradient(
                        180.,
                        linear_color_stop(color.opacity(0.30), 0.),
                        linear_color_stop(color.opacity(0.0), 1.),
                    ),
                );
            }

            let mut stroke = PathBuilder::stroke(px(style.stroke_width)).with_style(
                PathStyle::Stroke(StrokeOptions {
                    line_width: style.stroke_width,
                    line_cap: LineCap::Round,
                    line_join: LineJoin::Round,
                    miter_limit: 4.,
                }),
            );
            stroke.move_to(points[0]);
            for i in 1..points.len() {
                let mid_x = (points[i].x + points[i - 1].x) / 2.;
                stroke.cubic_bezier_to(
                    points[i],
                    point(mid_x, points[i - 1].y),
                    point(mid_x, points[i].y),
                );
            }
            if let Ok(path) = stroke.build() {
                window.paint_path(path, color);
            }

            let center = point(bounds.right() - px(10.), line_end.y);
            paint_dot(window, center, 7., color.opacity(0.15));
            paint_dot(window, center, 4.1, style.paper);
            paint_dot(window, center, 3.5, color);
        },
    )
    .w_full()
    .h(px(style.height))
}

fn paint_dot(window: &mut Window, center: Point<gpui::Pixels>, radius: f32, color: Hsla) {
    let r = px(radius);
    let bounds = Bounds::new(center - point(r, r), size(r * 2., r * 2.));
    window.paint_quad(fill(bounds, color).corner_radii(r));
}
