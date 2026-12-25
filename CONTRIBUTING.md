# Contributing

## The most useful thing: audit your Mac

Results so far come from one chip. If you have another, run

```sh
cargo run --release -p noresidue-cli --features self-test -- audit --self-test --report report.md
```

It takes about a minute. Open an audit report issue with the file, or add it to
[reports/](reports/README.md) in a pull request. The report holds the chip, the macOS version and the
results, and nothing else about your Mac. Reports that find something are the most interesting.

## Changing code

```sh
cargo test --workspace -- --test-threads=1
cargo test --release -p noresidue-audit --features sabotage -- --test-threads=1
cargo clippy --workspace --all-targets --all-features -- -D warnings -W clippy::undocumented_unsafe_blocks
```

- Tests need a real Mac. macOS allows one VM per process, hence `--test-threads=1`. GitHub's runners
  cannot start VMs, so the checks there cover only the build, clippy and the tests that need no guest.
- `cargo run` and `cargo test` sign binaries with the hypervisor entitlement. To start one directly, use
  `scripts/hv-runner.sh <binary>`.
- `noresidue-core` stays under 1,800 lines, tests included, and has no dependencies.
- Every `unsafe` block has a comment that says why it is sound. Check declarations against the headers in
  the macOS SDK.
- If you add state that a guest can change, make the audit see it. If you add a step to the reset, add
  it to `RestoreStep`, so that the self-test leaves it out once.
- Surprising hardware behaviour goes into [FINDINGS.md](FINDINGS.md) with a command that shows it.
- [SPEC.md](SPEC.md) describes the current behaviour. Change it together with the code.

Contributions are licensed under MIT and Apache-2.0, like the project.
