//! Fuzzing with several processes, because macOS allows one VM per process.
//!
//! The parent starts copies of itself. A worker reports counters, crashes and
//! inputs that reached new code on its standard output. The parent passes inputs
//! that are new to everyone on to the other workers, on their standard input.
//! Closing that ends the worker.

use crate::fuzz::{keep, Finding, Found, Link};
use crate::stats::Stats;
use crate::triage::Site;
use std::collections::HashSet;
use std::error::Error;
use std::path::PathBuf;
use std::io::{self, BufReader, BufWriter, Read, Stdout, Write};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

const REPORT_EVERY: Duration = Duration::from_millis(100);

/// (index, increase) of each counter that changed; the serial output.
const COUNTERS: u8 = 1;
/// Coverage points reached for the first time; the input that did.
const COVERED: u8 = 2;
/// Iteration, kind, pc, caller and length of the label; the label and the input.
const FOUND: u8 = 3;
/// Nothing; an input from another worker.
const INPUT: u8 = 4;

struct Message {
    tag: u8,
    words: Vec<u64>,
    bytes: Vec<u8>,
}

fn send(to: &mut impl Write, tag: u8, words: &[u64], bytes: &[u8]) -> io::Result<()> {
    to.write_all(&[tag])?;
    to.write_all(&(words.len() as u32).to_le_bytes())?;
    to.write_all(&(bytes.len() as u32).to_le_bytes())?;
    for word in words {
        to.write_all(&word.to_le_bytes())?;
    }
    to.write_all(bytes)?;
    to.flush()
}

/// `None` once the other side has closed the pipe.
fn receive(from: &mut impl Read) -> io::Result<Option<Message>> {
    let mut tag = [0];
    if from.read(&mut tag)? == 0 {
        return Ok(None);
    }
    let mut lengths = [[0; 4]; 2];
    from.read_exact(lengths.as_flattened_mut())?;
    let [words, bytes] = lengths.map(|n| u32::from_le_bytes(n) as usize);
    let mut words = vec![[0; 8]; words];
    from.read_exact(words.as_flattened_mut())?;
    let mut bytes = vec![0; bytes];
    from.read_exact(&mut bytes)?;
    let words = words.into_iter().map(u64::from_le_bytes).collect();
    Ok(Some(Message { tag: tag[0], words, bytes }))
}

/// A worker's side.
pub struct Worker {
    out: BufWriter<Stdout>,
    inbox: Receiver<Vec<u8>>,
    is_first: bool,
    parent_is_gone: bool,
    reported: Vec<u64>,
    next_report: Instant,
}

impl Worker {
    pub fn new(number: u32) -> Self {
        let (sender, inbox) = mpsc::channel();
        // Reads all the time, so that the parent never waits for us.
        std::thread::spawn(move || {
            let mut stdin = io::stdin().lock();
            while let Ok(Some(message)) = receive(&mut stdin) {
                if sender.send(message.bytes).is_err() {
                    break;
                }
            }
        });
        Self {
            out: BufWriter::new(io::stdout()),
            inbox,
            is_first: number == 0,
            parent_is_gone: false,
            reported: Vec::new(),
            next_report: Instant::now(),
        }
    }

    fn report(&mut self, stats: &Stats) -> io::Result<()> {
        let mut changes = Vec::new();
        for (n, counter) in stats.counters().enumerate() {
            let now = counter.load(Relaxed);
            if self.reported.len() == n {
                self.reported.push(0);
            }
            let before = std::mem::replace(&mut self.reported[n], now);
            if now != before {
                changes.extend([n as u64, now - before]);
            }
        }
        let serial = if self.is_first { stats.serial_tail() } else { Vec::new() };
        send(&mut self.out, COUNTERS, &changes, &serial)
    }
}

impl Link for Worker {
    fn received(&mut self) -> Option<Vec<u8>> {
        self.inbox.try_recv().inspect_err(|err| {
            self.parent_is_gone = *err == TryRecvError::Disconnected;
        }).ok()
    }

    fn covered(&mut self, points: &[u64], input: &[u8]) -> io::Result<()> {
        send(&mut self.out, COVERED, points, input)
    }

    fn found(&mut self, finding: Finding, label: String) -> io::Result<()> {
        let Site { kind, pc, caller } = finding.site;
        let words = [finding.iteration, kind as u64, pc, caller, label.len() as u64];
        send(&mut self.out, FOUND, &words, &[label.as_bytes(), &finding.input].concat())
    }

    fn tick(&mut self, stats: &Stats) -> io::Result<()> {
        let now = Instant::now();
        if now >= self.next_report {
            self.next_report = now + REPORT_EVERY;
            self.report(stats)?;
        }
        Ok(())
    }

    fn finish(&mut self, stats: &Stats) -> io::Result<()> {
        self.report(stats)
    }

    fn is_stopped(&self) -> bool {
        self.parent_is_gone
    }
}

/// What the workers found together.
struct Shared {
    resume: Option<PathBuf>,
    covered: HashSet<u64>,
    seen: HashSet<Site>,
    findings: Vec<Finding>,
    kept: usize,
    /// `None` once told to stop.
    inboxes: Vec<Option<ChildStdin>>,
}

/// Fuzzes with `jobs` workers, and keeps their useful inputs in `resume`.
pub fn run(jobs: u32, resume: Option<PathBuf>, stats: &Stats) -> Result<Found, Box<dyn Error>> {
    let mut children = Vec::new();
    for worker in 0..jobs {
        let mut child = Command::new(std::env::current_exe()?);
        // The same arguments, so that nothing can be forgotten here.
        child.args(std::env::args_os().skip(1)).args(["--worker", &worker.to_string()]);
        children.push(child.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?);
    }
    let shared = Mutex::new(Shared {
        resume,
        covered: HashSet::new(),
        seen: HashSet::new(),
        findings: Vec::new(),
        kept: 0,
        inboxes: children.iter_mut().map(|child| child.stdin.take()).collect(),
    });
    let lock = || shared.lock().unwrap_or_else(PoisonError::into_inner);
    let result = std::thread::scope(|scope| {
        let readers: Vec<_> = children
            .iter_mut()
            .enumerate()
            .map(|(worker, child)| {
                let stdout = child.stdout.take().expect("piped above");
                scope.spawn(move || {
                    let mut from = BufReader::new(stdout);
                    while let Some(message) = receive(&mut from)? {
                        handle(worker, message, &mut lock(), stats)?;
                        if stats.stop.load(Relaxed) {
                            // Workers report often enough to notice it here.
                            lock().inboxes.fill_with(|| None);
                        }
                    }
                    io::Result::Ok(())
                })
            })
            .collect();
        readers.into_iter().try_for_each(|reader| reader.join().expect("readers do not panic"))
    });
    lock().inboxes.clear();
    for (worker, child) in children.iter_mut().enumerate() {
        let status = child.wait()?;
        if !status.success() {
            return Err(format!("worker {worker} failed: {status}").into());
        }
    }
    result?;
    let shared = shared.into_inner().unwrap_or_else(PoisonError::into_inner);
    Ok(Found { findings: shared.findings, kept: shared.kept, covered: shared.covered })
}

fn handle(
    worker: usize,
    message: Message,
    shared: &mut Shared,
    stats: &Stats,
) -> io::Result<()> {
    match (message.tag, &message.words[..]) {
        (COUNTERS, changes) => {
            let counters: Vec<_> = stats.counters().collect();
            for [n, increase] in changes.as_chunks().0 {
                counters[*n as usize].fetch_add(*increase, Relaxed);
                // `execs` comes first.
                if *n == 0 {
                    stats.worker_execs[worker].fetch_add(*increase, Relaxed);
                }
            }
            stats.push_serial(&message.bytes);
        }
        (COVERED, points) => {
            let before = shared.covered.len();
            shared.covered.extend(points);
            stats.covered.store(shared.covered.len() as u64, Relaxed);
            if shared.covered.len() == before {
                return Ok(());
            }
            shared.kept += 1;
            if let Some(dir) = &shared.resume {
                keep(dir, &message.bytes)?;
            }
            for (n, inbox) in shared.inboxes.iter_mut().enumerate() {
                if let Some(inbox) = inbox.as_mut().filter(|_| n != worker) {
                    // Fails if that worker has finished already.
                    let _ = send(inbox, INPUT, &[], &message.bytes);
                }
            }
        }
        (FOUND, &[iteration, kind, pc, caller, label]) => {
            let site = Site { kind: kind as usize, pc, caller };
            if shared.seen.insert(site) {
                let (label, input) = message.bytes.split_at(label as usize);
                stats.push_crash(String::from_utf8_lossy(label).into_owned());
                shared.findings.push(Finding::new(iteration, site, input.to_vec()));
            }
        }
        (tag, _) => unreachable!("message {tag} from our own program"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_survive_the_pipe() {
        let mut pipe = Vec::new();
        send(&mut pipe, FOUND, &[1, u64::MAX], b"input").unwrap();
        send(&mut pipe, INPUT, &[], b"").unwrap();
        let mut from = &pipe[..];
        let first = receive(&mut from).unwrap().unwrap();
        assert_eq!((first.tag, &first.words[..], &first.bytes[..]), (FOUND, &[1, u64::MAX][..], &b"input"[..]));
        assert_eq!(receive(&mut from).unwrap().unwrap().tag, INPUT);
        assert!(receive(&mut from).unwrap().is_none());
        assert!(receive(&mut &pipe[..12]).is_err());
    }

    #[test]
    fn counters_add_up() {
        let (worker, parent) = (Stats::new(), Stats::new());
        worker.execs.store(5, Relaxed);
        worker.reset.record(Duration::from_micros(3));
        let changes: Vec<u64> = worker
            .counters()
            .enumerate()
            .flat_map(|(n, counter)| [n as u64, counter.load(Relaxed)])
            .collect();
        let mut shared = Shared {
            resume: None,
            covered: HashSet::new(),
            seen: HashSet::new(),
            findings: Vec::new(),
            kept: 0,
            inboxes: Vec::new(),
        };
        for _ in 0..2 {
            let message = Message { tag: COUNTERS, words: changes.clone(), bytes: Vec::new() };
            handle(0, message, &mut shared, &parent).unwrap();
        }
        assert_eq!(parent.execs.load(Relaxed), 10);
        assert_eq!(parent.reset.percentiles([50.0]), worker.reset.percentiles([50.0]));
        for (points, kept) in [(vec![4, 8], 1), (vec![8], 1), (vec![8, 12], 2)] {
            let message = Message { tag: COVERED, words: points, bytes: Vec::new() };
            handle(0, message, &mut shared, &parent).unwrap();
            assert_eq!(shared.kept, kept);
        }
        for _ in 0..2 {
            let words = vec![7, 1, 2, 3, 4];
            let message = Message { tag: FOUND, words, bytes: b"what\x09".to_vec() };
            handle(0, message, &mut shared, &parent).unwrap();
        }
        assert_eq!(shared.findings.len(), 1);
        assert_eq!(shared.findings[0].input, [9]);
        assert_eq!(parent.crashes(), ["what"]);
        assert_eq!(parent.worker_execs[0].load(Relaxed), 10);
    }
}
