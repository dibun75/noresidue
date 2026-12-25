# Audit reports

One file per chip and macOS version. Each was written by

```sh
cargo run --release -p noresidue-cli --features self-test -- audit --self-test --report reports/<chip>-macos-<version>.md
```

which takes about a minute. A report holds the chip name, the macOS version and the results, and
nothing else about the Mac. Reports from other chips are welcome, above all the ones that find something.

| Chip | macOS | Result |
|---|---|---|
| [Apple M1](apple-m1-macos-27.3.md) | 27.3 | No residue in 10,000 trials. 108 of 108 missing steps caught |
