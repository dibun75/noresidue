//! The self-contained report: inline CSS and SVG, no scripts, nothing fetched.

use super::svg::{linear_ticks, log_ticks, Axis, Plot, Scale};
use super::*;
use crate::stats::percentile;
use std::fmt::Write;

pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

const STYLE: &str = "
:root { color-scheme: light dark; --page:#f9f9f9; --surface:#ffffff; --ink:#191919; --ink2:#666666;
  --grid:#e7e7e7; --axis:#c2c2c2; --s1:#257de0; --s2:#f47230; --s3:#00b894; }
@media (prefers-color-scheme: dark) { :root { --page:#0b0b0b; --surface:#191919; --ink:#efefef;
  --ink2:#9c9c9c; --grid:#303030; --axis:#474747; --s1:#338ced; --s2:#e76624; --s3:#00a888; } }
body { margin:0 auto; max-width:860px; padding:24px 16px; background:var(--page); color:var(--ink);
  font:14px/1.5 system-ui,-apple-system,sans-serif; }
h1 { font-size:22px; } h2 { font-size:17px; margin:32px 0 8px; } h3 { font-size:14px; margin:0 0 4px; }
.card { background:var(--surface); border-radius:8px; padding:16px; margin:12px 0; }
.scroll { overflow-x:auto; }
table { border-collapse:collapse; font-size:13px; font-variant-numeric:tabular-nums; width:100%; }
th,td { text-align:left; padding:4px 8px; border-bottom:1px solid var(--grid); vertical-align:top; }
th { color:var(--ink2); font-weight:600; }
summary { cursor:pointer; color:var(--ink2); }
.tiles { display:flex; flex-wrap:wrap; gap:12px; }
.tile { background:var(--surface); border-radius:8px; padding:12px 16px; flex:1 1 170px; }
.tile b { display:block; font-size:28px; font-weight:600; } .tile span { color:var(--ink2); }
.legend { color:var(--ink2); margin:4px 0; } .legend i { display:inline-block; width:14px; height:3px;
  vertical-align:middle; margin:0 6px 0 14px; }
.k1 { background:var(--s1); } .k2 { background:var(--s2); } .k3 { background:var(--s3); }
.k4 { background:repeating-linear-gradient(90deg,var(--s2) 0 4px,transparent 4px 7px); }
svg { display:block; width:100%; height:auto; }
.grid { stroke:var(--grid); } .axis { stroke:var(--axis); }
.tick,.title,.note { fill:var(--ink2); font-size:11px; font-variant-numeric:tabular-nums; }
.title { font-size:12px; }
.rule { stroke:var(--ink2); stroke-width:1.5; stroke-dasharray:6 4; }
.line { fill:none; stroke-width:2; stroke-linejoin:round; stroke-linecap:round; }
.line.s1 { stroke:var(--s1); } .line.s2 { stroke:var(--s2); } .line.s3 { stroke:var(--s3); }
.line.dashed { stroke-dasharray:5 5; } .col.s1 { fill:var(--s1); }
.dot.solid { stroke:var(--surface); stroke-width:2; } .dot.solid.s1 { fill:var(--s1); }
.dot.solid.s2 { fill:var(--s2); } .dot.solid.s3 { fill:var(--s3); }
.dot.hollow { fill:var(--surface); stroke-width:2; } .dot.hollow.s1 { stroke:var(--s1); }
.dot.hollow.s2 { stroke:var(--s2); } .dot.hollow.s3 { stroke:var(--s3); }
.hit { fill:transparent; } g:hover .dot,g:hover .col { filter:brightness(1.25); }
";

fn table(out: &mut String, t: &Table) {
    out.push_str("<div class='scroll'><table><tr>");
    for h in &t.header {
        let _ = write!(out, "<th>{}</th>", escape(h));
    }
    out.push_str("</tr>");
    for row in &t.rows {
        out.push_str("<tr>");
        for cell in row {
            let _ = write!(out, "<td>{}</td>", escape(cell));
        }
        out.push_str("</tr>");
    }
    out.push_str("</table></div>");
}

fn card(out: &mut String, title: &str, body: &str) {
    let _ = write!(out, "<div class='card'><h3>{}</h3>{body}</div>", escape(title));
}

/// Counts in equal-width bins (in the axis's own scale) with their edges.
fn bins(values: &[f64], axis: Axis, count: usize) -> Vec<(f64, f64, usize)> {
    let edge = |i: usize| {
        let t = i as f64 / count as f64;
        match axis.scale {
            Scale::Log => axis.min * (axis.max / axis.min).powf(t),
            _ => axis.min + (axis.max - axis.min) * t,
        }
    };
    let mut counts = vec![0; count];
    for &v in values {
        let i = (axis.fraction(v) * count as f64) as usize;
        counts[i.min(count - 1)] += 1;
    }
    (0..count).map(|i| (edge(i), edge(i + 1), counts[i])).collect()
}

/// Latency distribution with percentile rules. `values` are in the unit named.
fn histogram(values: &[f64], unit: &str, log_x: bool) -> String {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let (lo, hi) = (sorted[0], sorted[sorted.len() - 1]);
    let x = if log_x {
        Axis { scale: Scale::Log, min: lo * 0.95, max: hi * 1.05 }
    } else {
        let pad = ((hi - lo) * 0.05).max(hi * 0.01);
        Axis { scale: Scale::Linear, min: (lo - pad).max(0.0), max: hi + pad }
    };
    let columns = bins(&sorted, x, if values.len() < 100 { 24 } else { 60 });
    let tallest = columns.iter().map(|c| c.2).max().unwrap_or(1) as f64;
    // Log counts when one mode would otherwise flatten everything else.
    let log_y = log_x;
    let y = if log_y {
        Axis { scale: Scale::Log, min: 0.8, max: tallest * 1.3 }
    } else {
        Axis { scale: Scale::Linear, min: 0.0, max: tallest * 1.15 }
    };
    let x_ticks = if log_x { log_ticks(x.min, x.max) } else { linear_ticks(x.min, x.max) };
    let y_ticks = if log_y { log_ticks(1.0, y.max) } else { linear_ticks(0.0, y.max) };
    let mut plot = Plot::new(
        x,
        y,
        &x_ticks,
        &y_ticks,
        &format!("latency, {unit}{}", if log_x { " (log scale)" } else { "" }),
        if log_y { "samples per bin (log scale)" } else { "samples per bin" },
    );
    for (from, to, count) in columns {
        if count > 0 {
            let tip = format!("{} to {} {unit}: {count} samples", num(from), num(to));
            plot.column("s1", from, to, count as f64, &tip);
        }
    }
    for (row, p) in [50.0, 95.0, 99.0].into_iter().enumerate() {
        let v = percentile(&sorted, p);
        // Short names only: the values would run across the neighbouring rules.
        plot.vertical_rule(v, row as u32, &format!("p{p}"));
    }
    let caption = [50.0, 95.0, 99.0]
        .map(|p| format!("p{p} {} {unit}", num(percentile(&sorted, p))))
        .join(", ");
    format!(
        "<div class='legend'>{}</div>{}",
        escape(&caption),
        plot.finish(&format!("Histogram of latency in {unit}: {caption}"))
    )
}

fn dirty_ticks(max: u64) -> Vec<f64> {
    let mut ticks: Vec<f64> = if max > 512 {
        vec![0.0, 1.0, 4.0, 16.0, 64.0, 256.0, 1024.0]
    } else {
        std::iter::once(0.0).chain((0..10).map(|i| f64::from(1u32 << i))).collect()
    };
    ticks.push(max as f64);
    ticks
}

/// One line of a restore chart.
struct Curve {
    /// Marker and line color, then the line's full class.
    color: &'static str,
    line: &'static str,
    name: &'static str,
    /// Dirty pages, phase and cost, ascending by pages.
    points: Vec<(u64, &'static str, Summary)>,
}

/// Full copies get one line per pattern: re-protecting RAM costs more when the
/// dirty pages were scattered, so pooling the two would describe neither.
fn curves(r: &Results) -> [Curve; 4] {
    let dirty = |s: &restore::Series| s.points.iter().map(|p| (p.pages, p.phase, p.incremental)).collect();
    let full = |s: &restore::Series| s.points.iter().map(|p| (p.pages, p.phase, p.full)).collect();
    let (contiguous, scattered) = (&r.restore.contiguous, &r.restore.scattered);
    [
        Curve { color: "s2", line: "s2", name: "full-copy, contiguous", points: full(contiguous) },
        Curve { color: "s2", line: "s2 dashed", name: "full-copy, scattered", points: full(scattered) },
        Curve { color: "s1", line: "s1", name: "dirty-contiguous", points: dirty(contiguous) },
        Curve { color: "s3", line: "s3", name: "dirty-scattered", points: dirty(scattered) },
    ]
}

const LEGEND: &str = "<div class='legend'><i class='k1'></i>dirty-contiguous<i class='k3'></i>dirty-scattered\
     <i class='k2'></i>full-copy (contiguous pages dirty)<i class='k4'></i>full-copy (scattered pages dirty)</div>";

fn draw_curves(plot: &mut Plot, curves: &[Curve], from: u64, unit: &str, ns_per_unit: f64) {
    for c in curves {
        let line: Vec<_> = c
            .points
            .iter()
            .filter(|p| p.0 >= from)
            .map(|p| (p.0 as f64, p.2.p50 / ns_per_unit))
            .collect();
        plot.line(c.line, &line);
    }
    // Markers last, so that no line crosses them.
    for c in curves {
        for &(pages, phase, s) in c.points.iter().filter(|p| p.0 >= from) {
            let [p50, p95, p99] = [s.p50, s.p95, s.p99].map(|v| num(v / ns_per_unit));
            let tip = format!(
                "{}, {pages} dirty pages ({phase}): p50 {p50} {unit}, p95 {p95} {unit}, p99 {p99} {unit}, n {}",
                c.name, s.n
            );
            plot.marker(c.color, pages as f64, s.p50 / ns_per_unit, phase != "sweep", &tip);
        }
    }
}

fn crossover_rules(plot: &mut Plot, r: &Results) {
    for (row, series) in r.restore.series().into_iter().enumerate() {
        if let Crossover::Between { below, above, interpolated } = series.crossover {
            let label = format!("{} crossover, {below} to {above}", series.pattern.name());
            plot.vertical_rule(interpolated, row as u32, &label);
        }
    }
}

fn last_page(curves: &[Curve]) -> u64 {
    curves.iter().filter_map(|c| c.points.last()).map(|p| p.0).max().unwrap_or(1)
}

fn restore_latency_chart(r: &Results) -> String {
    let curves = curves(r);
    let p50s = || curves.iter().flat_map(|c| &c.points).map(|p| p.2.p50 / 1e3);
    let max_pages = last_page(&curves);
    let x = Axis { scale: Scale::Log1p, min: 0.0, max: max_pages as f64 };
    let y = Axis {
        scale: Scale::Log,
        min: p50s().fold(f64::MAX, f64::min) * 0.7,
        max: p50s().fold(0.0, f64::max) * 2.5,
    };
    let mut plot = Plot::new(
        x,
        y,
        &dirty_ticks(max_pages),
        &log_ticks(y.min, y.max),
        "dirty 16 KiB pages (log scale of pages + 1)",
        "p50 restore latency, µs (log scale)",
    );
    crossover_rules(&mut plot, r);
    draw_curves(&mut plot, &curves, 0, "µs", 1e3);
    plot.finish("Median restore latency against dirty pages, for contiguous and scattered dirty pages and full copies")
}

/// The same medians on linear axes from the end of the sweep, where the log
/// chart squeezes them together.
fn crossover_chart(r: &Results) -> String {
    let curves = curves(r);
    let from = *restore::SWEEP.last().expect("sweep is not empty");
    let highest = curves
        .iter()
        .flat_map(|c| &c.points)
        .filter(|p| p.0 >= from)
        .map(|p| p.2.p50 / 1e6)
        .fold(0.0, f64::max);
    let x = Axis { scale: Scale::Linear, min: from as f64, max: last_page(&curves) as f64 };
    let y = Axis { scale: Scale::Linear, min: 0.0, max: highest * 1.25 };
    let mut plot = Plot::new(
        x,
        y,
        &linear_ticks(x.min, x.max),
        &linear_ticks(y.min, y.max),
        "dirty 16 KiB pages",
        "p50 restore latency, ms",
    );
    crossover_rules(&mut plot, r);
    draw_curves(&mut plot, &curves, from, "ms", 1e6);
    plot.finish("Median restore latency from 512 dirty pages up, linear axes")
}

fn speedup_chart(r: &Results) -> String {
    let all = || r.restore.series().into_iter().flat_map(|s| &s.points);
    let max_pages = all().map(|p| p.pages).max().unwrap_or(1);
    let lo = all().map(restore::Point::speedup).fold(1.0, f64::min);
    let hi = all().map(restore::Point::speedup).fold(1.0, f64::max);
    let x = Axis { scale: Scale::Log1p, min: 0.0, max: max_pages as f64 };
    let y = Axis { scale: Scale::Log, min: lo * 0.7, max: hi * 1.5 };
    let mut plot = Plot::new(
        x,
        y,
        &dirty_ticks(max_pages),
        &log_ticks(y.min, y.max),
        "dirty 16 KiB pages (log scale of pages + 1)",
        "speedup, full p50 / dirty-page p50 (log)",
    );
    plot.horizontal_rule(1.0, "break-even 1x");
    for (series, class) in r.restore.series().into_iter().zip(["s1", "s3"]) {
        let line: Vec<_> = series.points.iter().map(|p| (p.pages as f64, p.speedup())).collect();
        plot.line(class, &line);
        for p in &series.points {
            let name = series.pattern.name();
            let tip = format!("{} {name} dirty pages ({}): {}x", p.pages, p.phase, num(p.speedup()));
            plot.marker(class, p.pages as f64, p.speedup(), p.phase != "sweep", &tip);
        }
    }
    plot.finish("Speedup of dirty-page restore over a full copy, for contiguous and scattered dirty pages")
}

pub fn render(r: &Results) -> String {
    let mut out = String::from(
        "<!doctype html><html lang='en'><head><meta charset='utf-8'>\
         <meta name='viewport' content='width=device-width, initial-scale=1'>\
         <meta http-equiv='Content-Security-Policy' content=\"default-src 'none'; style-src 'unsafe-inline'\">\
         <title>noresidue benchmarks</title><style>",
    );
    out.push_str(STYLE);
    out.push_str("</style></head><body><h1>noresidue benchmarks</h1>");

    let f = &r.fuzz;
    let tiles = [
        (num(f.execs_per_sec()), "fuzz execs/sec, all iterations"),
        (num(f.execs_per_sec_without_timeouts()), "execs/sec without timeouts"),
        (f.count("timeout").to_string(), "timed-out iterations"),
        (format!("{:.0} MiB", f.rss.current as f64 / MIB as f64), "RSS after fuzzing"),
    ];
    out.push_str("<div class='tiles'>");
    for (value, label) in tiles {
        let _ = write!(out, "<div class='tile'><b>{}</b><span>{}</span></div>", escape(&value), escape(label));
    }
    out.push_str("</div>");

    out.push_str("<h2>Restore: dirty pages against full copy</h2>");
    for series in r.restore.series() {
        let title = match series.pattern {
            restore::Pattern::Contiguous => "Contiguous dirty pages (best case, one protect call)",
            restore::Pattern::Scattered => "Scattered dirty pages (worst case, one protect call per page)",
        };
        let _ = write!(out, "<h3>{title}</h3><p>{}</p>", escape(&crossover_lines(series).join(" ")));
    }
    let marks = "<div class='legend'>Filled markers: sweep. Hollow markers: probe and refine points. \
                 Hover a marker for p50, p95 and p99.</div>";
    card(&mut out, "Median restore latency", &format!("{LEGEND}{marks}{}", restore_latency_chart(r)));
    card(&mut out, "From 512 pages up, linear axes", &format!("{LEGEND}{marks}{}", crossover_chart(r)));
    let legend = "<div class='legend'><i class='k1'></i>dirty-contiguous<i class='k3'></i>dirty-scattered</div>";
    card(&mut out, "Speedup over a full copy", &format!("{legend}{}", speedup_chart(r)));
    for series in r.restore.series() {
        let mut t = String::from("<details open><summary>Table</summary>");
        table(&mut t, &restore_table(series));
        t.push_str("</details>");
        card(&mut out, &format!("Restore percentiles, {} dirty pages", series.pattern.name()), &t);
    }

    out.push_str("<h2>Cold boot</h2>");
    let cold: Vec<f64> = bench::values(&r.cold.samples, |s| s.variant == "new_to_first_byte")
        .iter()
        .map(|ns| ns / 1e3)
        .collect();
    card(&mut out, "Vm::new to first UART byte", &histogram(&cold, "µs", false));
    let mut t = String::new();
    table(&mut t, &cold_table(r));
    card(&mut out, "Percentiles", &t);

    out.push_str("<h2>Exit round trips</h2>");
    for (variant, label, _) in EXIT_VARIANTS {
        let ns = bench::values(&r.exits.samples, |s| s.variant == variant);
        card(&mut out, label, &histogram(&ns, "ns", true));
    }
    let mut t = String::new();
    table(&mut t, &exit_table(r));
    card(&mut out, "Percentiles and what they include", &t);

    out.push_str("<h2>Fuzzing</h2>");
    let us: Vec<f64> = f.samples.iter().map(|s| s.value_ns / 1e3).collect();
    card(&mut out, "Iteration latency, timeouts included", &histogram(&us, "µs", true));
    let mut t = String::new();
    table(&mut t, &fuzz_table(r));
    card(&mut out, "Summary", &t);

    out.push_str("<h2>Host</h2>");
    let host = Table {
        header: vec!["Field", "value"],
        rows: r.host.fields.iter().map(|(k, v)| vec![(*k).to_owned(), v.clone()]).collect(),
    };
    let mut t = String::new();
    table(&mut t, &host);
    card(&mut out, "Measured on", &t);

    out.push_str("<h2>Method</h2><div class='card'><ul>");
    for note in method_notes(r) {
        let _ = write!(out, "<li>{}</li>", escape(&note));
    }
    let _ = write!(
        out,
        "</ul><p>Total run time {:.0} s. Raw samples: noresidue-bench.csv next to this file.</p></div></body></html>",
        r.wall.as_secs_f64()
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_markup() {
        assert_eq!(escape("<a href='x'>&\""), "&lt;a href=&#39;x&#39;&gt;&amp;&quot;");
    }

    #[test]
    fn bins_cover_every_value() {
        let axis = Axis { scale: Scale::Log, min: 1.0, max: 100.0 };
        let b = bins(&[1.0, 9.0, 11.0, 100.0], axis, 2);
        assert_eq!((b[0].2, b[1].2), (2, 2));
    }
}
