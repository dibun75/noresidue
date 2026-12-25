# Security

noresidue is young, and has been tested on one chip by its author. Do not rely on it as your only
barrier against hostile code.

**In scope**

- State that passes from one run to the next through a reset, other than what is listed below.
- A guest that reads or writes host memory, or crashes the host process.

**Known limits, not vulnerabilities**

- A guest can read a running counter and can tell performance cores from efficiency cores.
- Cache and branch predictor side channels, and implementation-defined registers, are not covered.
- noresidue does not sandbox its own process, and trusts Hypervisor.framework and the kernel.

**Reporting:** please use "Report a vulnerability" under the repository's Security tab, not a public
issue. Include the chip, the macOS version and, if you can, the guest program. Only the latest version is
supported.
