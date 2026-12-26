# Changelog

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
