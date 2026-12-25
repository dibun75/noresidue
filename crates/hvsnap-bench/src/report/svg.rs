//! A minimal static SVG plot. Colors come from CSS classes so that one drawing
//! works in light and dark mode; tooltips are native `<title>` elements, so no
//! script is needed.

use super::html::escape;
use std::fmt::Write;

const WIDTH: f64 = 760.0;
const HEIGHT: f64 = 340.0;
const LEFT: f64 = 66.0;
const RIGHT: f64 = 20.0;
const TOP: f64 = 16.0;
const BOTTOM: f64 = 52.0;

/// Maps data to pixels after applying a transform.
#[derive(Clone, Copy)]
pub enum Scale {
    Linear,
    Log,
    /// `log2(v + 1)`: a log axis that still has room for zero.
    Log1p,
}

impl Scale {
    fn apply(self, v: f64) -> f64 {
        match self {
            Self::Linear => v,
            Self::Log => v.log10(),
            Self::Log1p => (v + 1.0).log2(),
        }
    }
}

#[derive(Clone, Copy)]
pub struct Axis {
    pub scale: Scale,
    pub min: f64,
    pub max: f64,
}

impl Axis {
    /// 0.0 at `min`, 1.0 at `max`.
    pub fn fraction(&self, v: f64) -> f64 {
        let (lo, hi) = (self.scale.apply(self.min), self.scale.apply(self.max));
        (self.scale.apply(v) - lo) / (hi - lo)
    }
}

/// A 1, 2 or 5 step that gives about `target` intervals over `span`.
pub fn nice_step(span: f64, target: f64) -> f64 {
    let raw = span / target;
    let magnitude = 10f64.powf(raw.log10().floor());
    let factor = [1.0, 2.0, 5.0, 10.0].into_iter().find(|f| f * magnitude >= raw).unwrap_or(10.0);
    factor * magnitude
}

pub fn linear_ticks(min: f64, max: f64) -> Vec<f64> {
    let step = nice_step(max - min, 5.0);
    let first = (min / step).ceil() as i64;
    let last = (max / step).floor() as i64;
    (first..=last).map(|i| i as f64 * step).collect()
}

/// 1-2-5 ticks inside the range, thinned to whole decades for wide ranges.
pub fn log_ticks(min: f64, max: f64) -> Vec<f64> {
    let factors: &[f64] = if max / min > 1000.0 { &[1.0] } else { &[1.0, 2.0, 5.0] };
    let decades = min.log10().floor() as i32..=max.log10().ceil() as i32;
    decades
        .flat_map(|d| factors.iter().map(move |f| f * 10f64.powi(d)))
        .filter(|&t| t >= min * 0.999 && t <= max * 1.001)
        .collect()
}

fn tick_label(v: f64) -> String {
    if v >= 1000.0 {
        super::num(v)
    } else {
        format!("{v}")
    }
}

pub struct Plot {
    x: Axis,
    y: Axis,
    body: String,
}

impl Plot {
    pub fn new(
        x: Axis,
        y: Axis,
        x_ticks: &[f64],
        y_ticks: &[f64],
        x_title: &str,
        y_title: &str,
    ) -> Self {
        let mut plot = Self { x, y, body: String::new() };
        let (bottom, right) = (HEIGHT - BOTTOM, WIDTH - RIGHT);
        for &t in y_ticks {
            let py = plot.py(t);
            let _ = write!(
                plot.body,
                "<line class='grid' x1='{LEFT}' x2='{right}' y1='{py:.1}' y2='{py:.1}'/>\
                 <text class='tick' x='{:.1}' y='{:.1}' text-anchor='end'>{}</text>",
                LEFT - 6.0,
                py + 4.0,
                tick_label(t)
            );
        }
        for &t in x_ticks {
            let px = plot.px(t);
            let _ = write!(
                plot.body,
                "<text class='tick' x='{px:.1}' y='{:.1}' text-anchor='middle'>{}</text>",
                bottom + 17.0,
                tick_label(t)
            );
        }
        let _ = write!(
            plot.body,
            "<line class='axis' x1='{LEFT}' x2='{right}' y1='{bottom}' y2='{bottom}'/>\
             <text class='title' x='{:.1}' y='{:.1}' text-anchor='middle'>{}</text>\
             <text class='title' transform='translate(14 {:.1}) rotate(-90)' text-anchor='middle'>{}</text>",
            (LEFT + right) / 2.0,
            HEIGHT - 10.0,
            escape(x_title),
            (TOP + bottom) / 2.0,
            escape(y_title)
        );
        plot
    }

    fn px(&self, v: f64) -> f64 {
        LEFT + self.x.fraction(v) * (WIDTH - LEFT - RIGHT)
    }

    fn py(&self, v: f64) -> f64 {
        HEIGHT - BOTTOM - self.y.fraction(v) * (HEIGHT - TOP - BOTTOM)
    }

    fn path(&self, points: impl Iterator<Item = (f64, f64)>) -> String {
        points
            .map(|(x, y)| format!("{:.1},{:.1}", self.px(x), self.py(y)))
            .collect::<Vec<_>>()
            .join(" ")
    }

    pub fn line(&mut self, class: &str, points: &[(f64, f64)]) {
        let path = self.path(points.iter().copied());
        let _ = write!(self.body, "<polyline class='line {class}' points='{path}'/>");
    }

    /// A marker with a hover target larger than itself. Hollow markers are
    /// filled with the surface color.
    pub fn marker(&mut self, class: &str, x: f64, y: f64, hollow: bool, tip: &str) {
        let (px, py) = (self.px(x), self.py(y));
        let kind = if hollow { "hollow" } else { "solid" };
        let _ = write!(
            self.body,
            "<g><title>{}</title><circle class='hit' cx='{px:.1}' cy='{py:.1}' r='11'/>\
             <circle class='dot {kind} {class}' cx='{px:.1}' cy='{py:.1}' r='4'/></g>",
            escape(tip)
        );
    }

    /// A column from the baseline between two x values, with a 2px gap.
    pub fn column(&mut self, class: &str, from: f64, to: f64, value: f64, tip: &str) {
        let (left, right) = (self.px(from), self.px(to));
        let (top, bottom) = (self.py(value), HEIGHT - BOTTOM);
        let width = (right - left - 2.0).max(1.0);
        // Keeps a single observation visible next to a tall mode.
        let height = (bottom - top).max(1.5);
        let r = 4f64.min(width / 2.0).min(height);
        let _ = write!(
            self.body,
            "<g><title>{}</title><rect class='hit' x='{left:.1}' y='{TOP}' width='{:.1}' height='{:.1}'/>\
             <path class='col {class}' d='M{x0:.1} {bottom:.1}v{v:.1}q0 -{r:.1} {r:.1} -{r:.1}h{h:.1}q{r:.1} 0 {r:.1} {r:.1}v{d:.1}z'/></g>",
            escape(tip),
            right - left,
            bottom - TOP,
            x0 = left + 1.0,
            v = -(height - r),
            h = width - 2.0 * r,
            d = height - r,
        );
    }

    /// Dashed, named reference line across the plot.
    pub fn horizontal_rule(&mut self, y: f64, label: &str) {
        let py = self.py(y);
        let right = WIDTH - RIGHT;
        let _ = write!(
            self.body,
            "<line class='rule' x1='{LEFT}' x2='{right}' y1='{py:.1}' y2='{py:.1}'/>\
             <text class='note' x='{:.1}' y='{:.1}'>{}</text>",
            LEFT + 6.0,
            py - 5.0,
            escape(label)
        );
    }

    /// `row` staggers the labels of rules that sit close together.
    pub fn vertical_rule(&mut self, x: f64, row: u32, label: &str) {
        let px = self.px(x);
        let bottom = HEIGHT - BOTTOM;
        let (anchor, offset) =
            if self.x.fraction(x) > 0.7 { ("end", -5.0) } else { ("start", 5.0) };
        let _ = write!(
            self.body,
            "<line class='rule' x1='{px:.1}' x2='{px:.1}' y1='{TOP}' y2='{bottom}'/>\
             <text class='note' x='{:.1}' y='{:.1}' text-anchor='{anchor}'>{}</text>",
            px + offset,
            TOP + 11.0 + 14.0 * f64::from(row),
            escape(label)
        );
    }

    pub fn finish(self, description: &str) -> String {
        format!(
            "<svg viewBox='0 0 {WIDTH} {HEIGHT}' role='img' aria-label='{}'>{}</svg>",
            escape(description),
            self.body
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ticks_are_clean() {
        assert_eq!(linear_ticks(0.0, 47.0), [0.0, 10.0, 20.0, 30.0, 40.0]);
        assert_eq!(log_ticks(1.0, 10.0), [1.0, 2.0, 5.0, 10.0]);
        assert_eq!(log_ticks(1.0, 10_000.0), [1.0, 10.0, 100.0, 1000.0, 10_000.0]);
    }

    #[test]
    fn log1p_axis_places_zero_at_its_start() {
        let axis = Axis { scale: Scale::Log1p, min: 0.0, max: 3.0 };
        assert_eq!(axis.fraction(0.0), 0.0);
        assert_eq!(axis.fraction(1.0), 0.5);
        assert_eq!(axis.fraction(3.0), 1.0);
    }
}
