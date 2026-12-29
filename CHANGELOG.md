# Changelog

## Unreleased

- Resets restore `SMPRI_EL1` on the chips that have it (Apple M4 and newer); earlier versions left it
  for the next run to read.
- The host cannot restore `CSSELR_EL1` on the M4, so it is documented as a known limitation
  (finding 11) rather than scrubbed.
- Benchmarks for the Apple M4 Pro, kept alongside the Apple M1 numbers.

## 0.3.0

- Crash reports name the line of source.
- `noresidue fuzz` learns signatures, lengths and keywords from the comparisons that a C target makes.
- `--resume DIR` keeps useful inputs, and continues from them.
- `--coverage-html FILE` writes a page that shows which lines ran.
- The dashboard lists crashes as they are found, and shows coverage over time and the speed of each
  process.
- A website: https://dibun75.github.io/noresidue/

C targets must be built again with `targets/build.sh`.

## 0.2.0

- `targets/build.sh --asan` builds C targets with AddressSanitizer. Its runtime is part of the guest.
- Crash reports, saved files and `noresidue run` name the function in which a crash happened.
- `noresidue fuzz` shrinks the input of each crash.
- `noresidue fuzz --jobs N` fuzzes with N processes that share what they find.
- C targets run their constructors before the snapshot.

## 0.1.0

First public version.

- Snapshot and reset of a single-vCPU ARM64 guest on Hypervisor.framework, copying back only the pages
  that changed.
- `noresidue audit`: compares a guest after a reset with one in a new VM, with a self-test and a
  shareable report.
- `noresidue fuzz`: coverage-guided fuzzing of ELF or raw targets, with every crash confirmed in a new VM,
  and a live dashboard.
- `noresidue run` for single guests, and start-up code for C targets with a libFuzzer entry point.
- Benchmarks with an HTML report.
