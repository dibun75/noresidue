//! Checks that a VM snapshot reset leaves nothing behind.
//!
//! The method is differential. A *probe* guest reports everything it can see:
//! every readable system register, the SIMD registers, what a function returns
//! and what a virtual address maps to. It first runs in a VM where nothing else
//! has run. Then, many times over, a random *mutator* guest changes state, the
//! VM is reset, and the probe runs again. Any difference is residue.
//!
//! Nothing here depends on how the reset works: any VMM that can implement
//! [`Subject`] can be audited.

mod image;
mod ops;
mod registers;
mod subject;

pub use ops::Op;
pub use registers::{name, Register};
pub use subject::{Stop, Subject};

use image::Image;
use std::fmt;

pub type Error = Box<dyn std::error::Error>;
pub type Result<T> = std::result::Result<T, Error>;

/// RAM every subject must provide, from [`RAM_BASE`](noresidue_core::RAM_BASE).
pub const RAM_SIZE: usize = 16 * 1024 * 1024;

/// One thing that differed after a reset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Difference {
    pub what: String,
    pub expected: String,
    pub found: String,
}

impl fmt::Display for Difference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: expected {}, found {}", self.what, self.expected, self.found)
    }
}

/// State that survived a reset, and the shortest program found that shows it.
#[derive(Debug, Clone)]
pub struct Residue {
    pub trial: u64,
    pub program: Vec<Op>,
    pub differences: Vec<Difference>,
    /// Whether `program` alone shows it in a VM where nothing else ran.
    pub reproduced: bool,
}

#[derive(Debug, Clone)]
pub struct Report {
    pub trials: u64,
    /// Registers the probe reads.
    pub readable: usize,
    /// Registers the mutators change.
    pub writable: usize,
    /// Readable, but different on every read, so not comparable.
    pub unstable: Vec<Register>,
    pub residues: Vec<Residue>,
}

#[derive(Debug, Clone, Copy)]
pub struct Options {
    pub trials: u64,
    pub seed: u64,
    /// Stop after this many programs that left residue.
    pub max_residues: usize,
}

impl Default for Options {
    fn default() -> Self {
        Self { trials: 10_000, seed: 1, max_residues: 8 }
    }
}

/// Audits the subjects that `create` makes. Each call must return a new VM with
/// [`RAM_SIZE`] bytes of zeroed RAM, and drop order guarantees that the previous
/// one is gone.
pub fn audit<S: Subject>(
    options: Options,
    mut create: impl FnMut() -> Result<S>,
) -> Result<Report> {
    let survey = registers::survey(&mut create)?;
    audit_with(&survey, options, create)
}

/// What the registers of this CPU allow. Reusable between audits.
pub use registers::Survey;

/// Finds the registers a guest can read and write.
pub fn survey<S: Subject>(mut create: impl FnMut() -> Result<S>) -> Result<Survey> {
    registers::survey(&mut create)
}

/// [`audit`] with a [`Survey`] made earlier.
pub fn audit_with<S: Subject>(
    survey: &Survey,
    options: Options,
    mut create: impl FnMut() -> Result<S>,
) -> Result<Report> {
    let image = Image::new(survey);
    let expected = {
        let mut vm = image.boot(&mut create)?;
        image.probe(&mut vm)?
    };
    let mut rng = Rng(options.seed);
    let mut residues: Vec<Residue> = Vec::new();
    let mut vm = Some(image.boot(&mut create)?);
    let mut trials = 0;
    let mut found = 0;
    // Different programs often show the same residue, so this counts them all.
    while trials < options.trials && found < options.max_residues {
        let program = ops::random_program(&mut rng, survey);
        let subject = match &mut vm {
            Some(subject) => subject,
            // Residue would spoil every later trial, so start afresh.
            empty => empty.insert(image.boot(&mut create)?),
        };
        let differences = trial(&image, subject, &program, &expected)?;
        trials += 1;
        if differences.is_empty() {
            continue;
        }
        vm = None;
        found += 1;
        let residue = shrink(&image, &mut create, &expected, trials, program, differences)?;
        let is_new = |r: &Residue| r.differences.iter().map(|d| &d.what).ne(residue.differences.iter().map(|d| &d.what));
        if residues.iter().all(is_new) {
            residues.push(residue);
        }
    }
    Ok(Report {
        trials,
        readable: survey.readable.len(),
        writable: survey.writable.len(),
        unstable: survey.unstable.clone(),
        residues,
    })
}

/// Runs `program`, resets, and compares what the probe sees.
fn trial<S: Subject>(
    image: &Image,
    vm: &mut S,
    program: &[Op],
    expected: &image::View,
) -> Result<Vec<Difference>> {
    // How the mutator ends does not matter, only what is left of it.
    let quiet = *program == [Op::UseOtherTranslation];
    if quiet {
        vm.run(image::QUIET)?;
    } else {
        vm.write(image::MUTATOR, &ops::assemble(program))?;
        vm.run(image::MUTATOR)?;
    }
    vm.reset()?;
    let differences = if quiet {
        image.probe_quietly(vm)?
    } else {
        let mut differences = image.compare_idle(vm, expected)?;
        differences.extend(image.probe(vm)?.differences(expected));
        differences
    };
    vm.reset()?;
    Ok(differences)
}

/// Drops operations one at a time for as long as the residue stays.
fn shrink<S: Subject>(
    image: &Image,
    create: &mut impl FnMut() -> Result<S>,
    expected: &image::View,
    trial_number: u64,
    mut program: Vec<Op>,
    mut differences: Vec<Difference>,
) -> Result<Residue> {
    // Cache and TLB residue is a matter of luck, so each program gets a few goes.
    let mut attempt = |program: &[Op]| -> Result<Vec<Difference>> {
        let mut vm = image.boot(create)?;
        for _ in 0..4 {
            let differences = trial(image, &mut vm, program, expected)?;
            if !differences.is_empty() {
                return Ok(differences);
            }
        }
        Ok(Vec::new())
    };
    let alone = attempt(&program)?;
    let reproduced = !alone.is_empty();
    if reproduced {
        differences = alone;
        let mut at = 0;
        while at < program.len() {
            let mut shorter = program.clone();
            shorter.remove(at);
            let still = attempt(&shorter)?;
            if still.is_empty() {
                at += 1;
            } else {
                program = shorter;
                differences = still;
            }
        }
    }
    Ok(Residue { trial: trial_number, program, differences, reproduced })
}

/// SplitMix64.
pub(crate) struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    pub fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound as u64) as usize
    }
}
