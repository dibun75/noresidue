//! The live dashboard. Runs on its own thread and only reads [`Stats`].

use crate::fuzz::exit_table;
use crate::stats::{Stats, OUTCOMES};
use crate::FuzzArgs;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Style, Stylize};
use ratatui::symbols::Marker;
use ratatui::text::Line;
use ratatui::widgets::{
    Axis, Block, BorderType, Chart, Dataset, Gauge, GraphType, Paragraph, Row, Sparkline, Table,
};
use ratatui::Frame;
use std::collections::VecDeque;
use std::io;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

const FRAME: Duration = Duration::from_millis(66); // 15 Hz
const HISTORY: usize = 512;
/// Rates are over this many frames, because workers only report every 100 ms.
const WINDOW: usize = 8;

struct View {
    iters: u64,
    seed: u64,
    jobs: usize,
    /// Of the last frames, newest last: when, and the inputs run by all workers
    /// together and by each.
    recent: VecDeque<(Instant, u64, Vec<u64>)>,
    /// Inputs per second, one entry per frame, newest last.
    rates: VecDeque<u64>,
    start: Instant,
    /// Seconds since the start, and blocks reached by then.
    coverage: Vec<(f64, f64)>,
    done: bool,
}

pub fn show(stats: &Stats, args: &FuzzArgs) -> io::Result<()> {
    let mut terminal = ratatui::try_init().inspect_err(|_| stats.stop.store(true, Relaxed))?;
    let result = poll_and_draw(&mut terminal, stats, args);
    ratatui::restore();
    // Whatever ended the dashboard also ends the run.
    stats.stop.store(true, Relaxed);
    result
}

fn poll_and_draw(
    terminal: &mut ratatui::DefaultTerminal,
    stats: &Stats,
    args: &FuzzArgs,
) -> io::Result<()> {
    let jobs = crate::fuzz::jobs(args)? as usize;
    let mut view = View::new(args.iters, args.seed, jobs);
    loop {
        view.sample(stats);
        terminal.draw(|frame| view.draw(frame, stats))?;
        let next_frame = Instant::now() + FRAME;
        while event::poll(next_frame.saturating_duration_since(Instant::now()))? {
            if let Event::Key(key) = event::read()? {
                let ctrl_c =
                    key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL);
                let quit = matches!(key.code, KeyCode::Char('q') | KeyCode::Esc) || ctrl_c;
                if quit && key.kind == KeyEventKind::Press {
                    return Ok(());
                }
            }
        }
        // The fuzz loop failed and nobody will press a key to see why.
        if stats.stop.load(Relaxed) {
            return Ok(());
        }
    }
}

impl View {
    fn new(iters: u64, seed: u64, jobs: usize) -> Self {
        Self {
            iters,
            seed,
            jobs,
            recent: VecDeque::with_capacity(WINDOW + 1),
            rates: VecDeque::with_capacity(HISTORY),
            start: Instant::now(),
            coverage: Vec::new(),
            done: false,
        }
    }

    fn sample(&mut self, stats: &Stats) {
        if self.done || stats.checking.load(Relaxed) {
            self.done = stats.finished.load(Relaxed);
            return;
        }
        let now = Instant::now();
        let execs = stats.execs.load(Relaxed);
        let each = stats.worker_execs[..self.jobs].iter().map(|n| n.load(Relaxed)).collect();
        if self.recent.len() > WINDOW {
            self.recent.pop_front();
        }
        self.recent.push_back((now, execs, each));
        if self.rates.len() == HISTORY {
            self.rates.pop_front();
        }
        self.rates.push_back(self.rate(|(_, execs, _)| *execs));

        let covered = stats.covered.load(Relaxed) as f64;
        // The line only bends where the number changes.
        if self.coverage.last().is_none_or(|&(_, last)| last != covered) {
            let secs = (now - self.start).as_secs_f64();
            if let Some(&(_, last)) = self.coverage.last() {
                self.coverage.push((secs, last));
            }
            self.coverage.push((secs, covered));
        }
    }

    /// How much a number grew per second over the last frames.
    fn rate(&self, number: impl Fn(&(Instant, u64, Vec<u64>)) -> u64) -> u64 {
        let (Some(first), Some(last)) = (self.recent.front(), self.recent.back()) else {
            return 0;
        };
        let secs = (last.0 - first.0).as_secs_f64();
        if secs > 0.0 { ((number(last) - number(first)) as f64 / secs) as u64 } else { 0 }
    }

    fn draw(&self, frame: &mut Frame, stats: &Stats) {
        let crashes = stats.crashes();
        let [top, charts, middle, bottom, help] = Layout::vertical([
            Constraint::Length(3),
            Constraint::Length(9),
            Constraint::Length(10),
            Constraint::Min(3),
            Constraint::Length(1),
        ])
        .areas(frame.area());
        let [speed, coverage] = Layout::horizontal([Constraint::Fill(1); 2]).areas(charts);
        let [processes, outcomes, details] = Layout::horizontal([Constraint::Fill(1); 3]).areas(middle);
        let [latency, exits] =
            Layout::vertical([Constraint::Length(5), Constraint::Min(0)]).areas(details);

        self.draw_progress(frame, top, stats);
        self.draw_speed(frame, speed);
        self.draw_coverage(frame, coverage);
        self.draw_processes(frame, processes, stats);
        draw_outcomes(frame, outcomes, stats);
        draw_latency(frame, latency, stats);
        draw_exits(frame, exits, stats);

        let output = printable(&stats.serial_tail());
        if output.is_empty() {
            draw_crashes(frame, bottom, &crashes);
        } else {
            let [left, right] =
                Layout::horizontal([Constraint::Fill(2), Constraint::Fill(1)]).areas(bottom);
            draw_crashes(frame, left, &crashes);
            draw_tail(frame, right, " serial output ", &output, Style::new());
        }
        frame.render_widget(Line::from(" q quit").dim(), help);
    }

    fn draw_progress(&self, frame: &mut Frame, area: Rect, stats: &Stats) {
        let execs = stats.execs.load(Relaxed);
        let state = match (self.done, stats.checking.load(Relaxed)) {
            (true, _) => "done",
            (_, true) => "shrinking and confirming crashes",
            _ => "fuzzing",
        };
        let progress = Gauge::default()
            .block(panel(format!(" noresidue: {state}, seed {} ", self.seed)))
            .gauge_style(Color::Cyan)
            .ratio((execs as f64 / self.iters as f64).clamp(0.0, 1.0))
            .label(format!("{execs} / {}", self.iters));
        frame.render_widget(progress, area);
    }

    fn draw_speed(&self, frame: &mut Frame, area: Rect) {
        let shown = usize::from(area.width.saturating_sub(2)).min(self.rates.len());
        let recent: Vec<u64> = self.rates.range(self.rates.len() - shown..).copied().collect();
        let now = recent.last().copied().unwrap_or(0);
        let peak = recent.iter().max().copied().unwrap_or(0);
        let sparkline = Sparkline::default()
            .block(panel(format!(" execs/sec: {now} now, {peak} peak ")))
            .style(Color::Green)
            .data(&recent);
        frame.render_widget(sparkline, area);
    }

    fn draw_coverage(&self, frame: &mut Frame, area: Rect) {
        let mut line = self.coverage.clone();
        let covered = line.last().map_or(0.0, |&(_, covered)| covered);
        let end = self.recent.back().map_or(0.0, |(now, ..)| (*now - self.start).as_secs_f64());
        line.push((end, covered));
        let top = (covered * 1.1).max(1.0);
        let dataset = Dataset::default()
            .marker(Marker::Braille)
            .graph_type(GraphType::Line)
            .style(Color::Yellow)
            .data(&line);
        let dim = Style::new().dim();
        let chart = Chart::new(vec![dataset])
            .block(panel(format!(" coverage: {covered} blocks ")))
            .x_axis(Axis::default().bounds([0.0, end.max(0.1)]).style(dim).labels([
                "0 s".into(),
                format!("{end:.0} s"),
            ]))
            .y_axis(Axis::default().bounds([0.0, top]).style(dim).labels([
                "0".into(),
                format!("{top:.0}"),
            ]));
        frame.render_widget(chart, area);
    }

    /// One bar for each worker, in columns if there are many.
    fn draw_processes(&self, frame: &mut Frame, area: Rect, stats: &Stats) {
        let block = panel(format!(" {} process{} ", self.jobs, if self.jobs == 1 { "" } else { "es" }));
        let inner = block.inner(area);
        frame.render_widget(block, area);
        let rates: Vec<u64> = match self.jobs {
            1 => vec![self.rate(|(_, execs, _)| *execs)],
            jobs => (0..jobs).map(|n| self.rate(|(_, _, each)| each[n])).collect(),
        };
        let active = !stats.checking.load(Relaxed);
        let best = rates.iter().max().copied().unwrap_or(0).max(1);
        let rows = usize::from(inner.height).max(1);
        // Not a `Layout`, which takes seconds for 64 columns.
        let width = inner.width / rates.len().div_ceil(rows) as u16;
        for (column, rates) in rates.chunks(rows).enumerate() {
            let area = Rect { x: inner.x + column as u16 * width, width, ..inner };
            // Number, bar, rate.
            let space = usize::from(area.width).saturating_sub(11);
            let lines = rates.iter().enumerate().map(|(row, &rate)| {
                let rate = if active { rate } else { 0 };
                let bar = "\u{2588}".repeat((rate as usize * space).div_ceil(best as usize));
                Line::from(vec![
                    format!("{:>2} ", column * rows + row + 1).dim(),
                    format!("{bar:<space$}").cyan(),
                    format!(" {rate:>6}").into(),
                ])
            });
            frame.render_widget(Paragraph::new(lines.collect::<Vec<_>>()), area);
        }
    }
}

fn panel<'a>(title: impl Into<Line<'a>>) -> Block<'a> {
    let block = Block::bordered().border_type(BorderType::Rounded);
    block.border_style(Color::DarkGray).title(title.into().style(Color::White))
}

fn draw_outcomes(frame: &mut Frame, area: Rect, stats: &Stats) {
    let rows = OUTCOMES.iter().zip(&stats.outcomes).map(|(name, count)| {
        let count = count.load(Relaxed);
        let style = if count == 0 { Style::new().dim() } else { Style::new() };
        Row::new([name.to_string(), count.to_string()]).style(style)
    });
    let table = Table::new(rows, [Constraint::Fill(1), Constraint::Length(10)]);
    frame.render_widget(table.block(panel(" outcomes ")), area);
}

fn draw_latency(frame: &mut Frame, area: Rect, stats: &Stats) {
    let latencies = match stats.reset.percentiles([50.0, 95.0, 99.0]) {
        Some([p50, p95, p99]) => [("p50", p50), ("p95", p95), ("p99", p99)]
            .map(|(name, micros)| Line::from(format!("{name} {micros:>10.1} us")))
            .to_vec(),
        None => vec![Line::from("no resets yet")],
    };
    frame.render_widget(Paragraph::new(latencies).block(panel(" reset latency ")), area);
}

fn draw_exits(frame: &mut Frame, area: Rect, stats: &Stats) {
    let rows = exit_table(stats).map(|(_, name, count)| Row::new([name.into(), count.to_string()]));
    let table = Table::new(rows, [Constraint::Fill(1), Constraint::Length(10)]);
    frame.render_widget(table.block(panel(" VM exits ")), area);
}

fn draw_crashes(frame: &mut Frame, area: Rect, crashes: &[String]) {
    let title = format!(" crashes: {} ", crashes.len());
    // Function names come from the target, which is no more trusted than its output.
    let crashes: Vec<_> = crashes.iter().map(|crash| printable(crash.as_bytes())).collect();
    draw_tail(frame, area, &title, &crashes.join("\n"), Style::new().red());
}

/// The last lines that fit.
fn draw_tail(frame: &mut Frame, area: Rect, title: &str, text: &str, style: Style) {
    let height = usize::from(area.height.saturating_sub(2));
    let lines: Vec<&str> = text.lines().collect();
    let visible = lines[lines.len().saturating_sub(height)..].join("\n");
    frame.render_widget(Paragraph::new(visible).style(style).block(panel(title.to_string())), area);
}

/// Guest output is untrusted: no control character may reach the terminal.
fn printable(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|&byte| match byte {
            b'\n' | b' '..=b'~' => char::from(byte),
            _ => '.',
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{backend::TestBackend, Terminal};

    fn render(width: u16, height: u16, view: &View, stats: &Stats) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| view.draw(frame, stats)).unwrap();
        terminal.backend().to_string()
    }

    #[test]
    fn dashboard_shows_every_panel() {
        let stats = Stats::new();
        let mut view = View::new(1_000, 7, 3);
        assert!(render(120, 32, &view, &stats).contains("no resets yet"));
        view.sample(&stats);
        stats.execs.store(250, Relaxed);
        stats.worker_execs[2].store(250, Relaxed);
        stats.hvc.store(4321, Relaxed);
        stats.outcomes[1].store(17, Relaxed);
        stats.covered.store(62, Relaxed);
        stats.reset.record(Duration::from_micros(12));
        stats.push_crash("assertion failed in parse\x1b[2J, a.c:9".into());
        std::thread::sleep(Duration::from_millis(2));
        view.sample(&stats);
        let texts = [
            "250 / 1000", "seed 7", "p99", "4321", "17", "peak", "62 blocks", "3 processes",
            "crashes: 1", "in parse.[2J, a.c:9", "\u{2588}",
        ];
        let screen = render(120, 32, &view, &stats);
        for text in texts {
            assert!(screen.contains(text), "missing {text:?} in\n{screen}");
        }
        assert!(!screen.contains("serial output"));
        stats.push_serial(b"first\nguest says \x1b[2J hi\n");
        let screen = render(120, 32, &view, &stats);
        assert!(screen.contains("guest says .[2J hi"), "{screen}");
        assert!(!screen.contains('\x1b'));
    }

    #[test]
    fn odd_sizes_do_not_panic() {
        let stats = Stats::new();
        stats.push_serial(b"output");
        for jobs in [1, 9, 64] {
            let mut view = View::new(1, 0, jobs);
            for execs in [0, 5] {
                stats.execs.store(execs, Relaxed);
                stats.worker_execs[0].store(execs, Relaxed);
                view.sample(&stats);
                std::thread::sleep(Duration::from_millis(1));
            }
            for (width, height) in [(1, 1), (5, 40), (200, 2), (80, 24)] {
                render(width, height, &view, &stats);
            }
        }
    }
}
