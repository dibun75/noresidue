//! The live dashboard. Runs on its own thread and only reads [`Stats`].

use crate::fuzz::exit_table;
use crate::stats::{Stats, OUTCOMES};
use crate::FuzzArgs;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Color, Style, Stylize};
use ratatui::text::Line;
use ratatui::widgets::{Block, Gauge, Paragraph, Row, Sparkline, Table};
use ratatui::Frame;
use std::collections::VecDeque;
use std::io;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

const FRAME: Duration = Duration::from_millis(66); // 15 Hz
const HISTORY: usize = 512;

struct View {
    iters: u64,
    seed: u64,
    /// Execs per second, one entry per frame, newest last.
    rates: VecDeque<u64>,
    last: (Instant, u64),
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
    let mut view = View::new(args.iters, args.seed);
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
    fn new(iters: u64, seed: u64) -> Self {
        Self {
            iters,
            seed,
            rates: VecDeque::with_capacity(HISTORY),
            last: (Instant::now(), 0),
            done: false,
        }
    }

    fn sample(&mut self, stats: &Stats) {
        if self.done {
            return;
        }
        self.done = stats.finished.load(Relaxed);
        let (now, execs) = (Instant::now(), stats.execs.load(Relaxed));
        let secs = (now - self.last.0).as_secs_f64();
        if secs > 0.0 {
            if self.rates.len() == HISTORY {
                self.rates.pop_front();
            }
            self.rates.push_back(((execs - self.last.1) as f64 / secs) as u64);
            self.last = (now, execs);
        }
    }

    fn draw(&self, frame: &mut Frame, stats: &Stats) {
        let [top, rate, middle, serial, help] = Layout::vertical([
            Constraint::Length(3),
            Constraint::Length(6),
            Constraint::Length(10),
            Constraint::Min(3),
            Constraint::Length(1),
        ])
        .areas(frame.area());
        let [latency, exits, outcomes] = Layout::horizontal([
            Constraint::Length(22),
            Constraint::Fill(1),
            Constraint::Fill(1),
        ])
        .areas(middle);

        let execs = stats.execs.load(Relaxed);
        let state = if self.done { "done" } else { "fuzzing" };
        let progress = Gauge::default()
            .block(Block::bordered().title(format!(" noresidue: {state}, seed {} ", self.seed)))
            .gauge_style(Color::Cyan)
            .ratio((execs as f64 / self.iters as f64).clamp(0.0, 1.0))
            .label(format!("{execs} / {}", self.iters));
        frame.render_widget(progress, top);

        let shown = usize::from(rate.width.saturating_sub(2)).min(self.rates.len());
        let recent: Vec<u64> = self.rates.range(self.rates.len() - shown..).copied().collect();
        let now = recent.last().copied().unwrap_or(0);
        let peak = recent.iter().max().copied().unwrap_or(0);
        let title = format!(" execs/sec: {now} now, {peak} peak ");
        let sparkline = Sparkline::default()
            .block(Block::bordered().title(title))
            .style(Color::Green)
            .data(&recent);
        frame.render_widget(sparkline, rate);

        let latencies = match stats.reset.percentiles([50.0, 95.0, 99.0]) {
            Some([p50, p95, p99]) => [("p50", p50), ("p95", p95), ("p99", p99)]
                .map(|(name, micros)| Line::from(format!("{name} {micros:>10.1} us")))
                .to_vec(),
            None => vec![Line::from("no resets yet")],
        };
        let latencies = Paragraph::new(latencies).block(Block::bordered().title(" reset latency "));
        frame.render_widget(latencies, latency);

        let rows = exit_table(stats)
            .map(|(class, name, count)| Row::new([class.into(), name.into(), count.to_string()]));
        let widths = [Constraint::Length(5), Constraint::Fill(1), Constraint::Length(10)];
        let table = Table::new(rows, widths)
            .header(Row::new(["EC", "cause", "exits"]).bold())
            .block(Block::bordered().title(" ESR_EL2 exits "));
        frame.render_widget(table, exits);

        let rows = OUTCOMES.iter().zip(&stats.outcomes).map(|(name, count)| {
            let count = count.load(Relaxed);
            let style = if count == 0 { Style::new().dim() } else { Style::new() };
            Row::new([name.to_string(), count.to_string()]).style(style)
        });
        let unique = stats.unique_findings.load(Relaxed);
        let covered = stats.covered.load(Relaxed);
        let title = format!(" outcomes, {unique} unique, {covered} blocks ");
        let table = Table::new(rows, [Constraint::Fill(1), Constraint::Length(10)])
            .block(Block::bordered().title(title));
        frame.render_widget(table, outcomes);

        let text = printable(&stats.serial_tail());
        let height = usize::from(serial.height.saturating_sub(2));
        let lines: Vec<&str> = text.lines().collect();
        let visible = lines[lines.len().saturating_sub(height)..].join("\n");
        let output = Paragraph::new(visible).block(Block::bordered().title(" serial output "));
        frame.render_widget(output, serial);

        frame.render_widget(Line::from(" q quit").dim(), help);
    }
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
        let mut view = View::new(1_000, 7);
        assert!(render(100, 30, &view, &stats).contains("no resets yet"));
        stats.execs.store(250, Relaxed);
        stats.hvc.store(4321, Relaxed);
        stats.outcomes[1].store(17, Relaxed);
        stats.covered.store(62, Relaxed);
        stats.reset.record(Duration::from_micros(12));
        stats.push_serial(b"first\nguest says \x1b[2J hi\n");
        std::thread::sleep(Duration::from_millis(2));
        view.sample(&stats);
        let screen = render(100, 30, &view, &stats);
        for text in ["250 / 1000", "seed 7", "p99", "4321", "17", "guest says .[2J hi", "peak", "62 blocks"] {
            assert!(screen.contains(text), "missing {text:?} in\n{screen}");
        }
        assert!(!screen.contains('\x1b'));
    }

    #[test]
    fn tiny_terminals_do_not_panic() {
        let mut view = View::new(1, 0);
        let stats = Stats::new();
        std::thread::sleep(Duration::from_millis(1));
        view.sample(&stats);
        for (width, height) in [(1, 1), (5, 40), (200, 2)] {
            render(width, height, &view, &stats);
        }
    }
}
