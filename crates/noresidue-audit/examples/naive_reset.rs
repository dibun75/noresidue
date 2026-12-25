//! Audits a VMM whose reset restores only RAM and the general registers.
//!
//!     cargo run --release -p noresidue-audit --example naive_reset
//!
//! It looks correct, and passes any test that compares RAM. Use it as the
//! starting point for auditing a VMM of your own.

use noresidue_audit::{audit_with, survey, Options, Result, Stop, Subject, RAM_SIZE};
use noresidue_core::{Vm, VmConfig, PAGE_SIZE, RAM_BASE};

struct Naive {
    vm: Vm,
    ram: Vec<u8>,
    registers: [u64; 32],
}

impl Naive {
    fn new() -> Result<Self> {
        let vm = Vm::new(VmConfig { ram_size: RAM_SIZE, ..VmConfig::default() })?;
        Ok(Self { vm, ram: vec![0; RAM_SIZE], registers: [0; 32] })
    }
}

impl Subject for Naive {
    fn write(&mut self, ipa: u64, bytes: &[u8]) -> Result<()> {
        self.vm.write(ipa, bytes)
    }

    fn read(&mut self, ipa: u64, bytes: &mut [u8]) -> Result<()> {
        self.vm.read(ipa, bytes)
    }

    fn run(&mut self, pc: u64) -> Result<Stop> {
        Subject::run(&mut self.vm, pc)
    }

    fn snapshot(&mut self) -> Result<()> {
        self.vm.read_guest_mem(RAM_BASE, &mut self.ram)?;
        self.registers = self.vm.registers()?;
        Ok(())
    }

    fn reset(&mut self) -> Result<()> {
        let mut now = vec![0; RAM_SIZE];
        self.vm.read_guest_mem(RAM_BASE, &mut now)?;
        for (n, (old, new)) in self.ram.chunks(PAGE_SIZE).zip(now.chunks(PAGE_SIZE)).enumerate() {
            if old != new {
                self.vm.write_guest_mem(RAM_BASE + (n * PAGE_SIZE) as u64, old)?;
            }
        }
        for (n, &value) in self.registers[..31].iter().enumerate() {
            self.vm.set_reg(n as u8, value)?;
        }
        self.vm.set_pc(self.registers[31])?;
        Ok(())
    }

    fn registers(&mut self) -> Result<[u64; 32]> {
        self.vm.registers()
    }
}

fn main() -> Result<()> {
    // The survey resets the VM thousands of times, and copying all of RAM is slow.
    // It describes the CPU and not the reset, so a faster VM can make it.
    let survey = survey(|| Ok(Naive::new()?.vm))?;
    let options = Options { trials: 200, ..Options::default() };
    let report = audit_with(&survey, options, Naive::new)?;
    println!("{} trials, {} kinds of residue", report.trials, report.residues.len());
    for residue in &report.residues {
        println!("\nafter this program:");
        if residue.program.is_empty() {
            println!("  (nothing: what the audit's own probe leaves behind is enough)");
        }
        for op in &residue.program {
            println!("  {op}");
        }
        println!("the next run saw {} differences, such as:", residue.differences.len());
        for difference in residue.differences.iter().take(8) {
            println!("  {difference}");
        }
    }
    Ok(())
}
