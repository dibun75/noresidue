//! Host metadata. Deliberately no hostname, user name or serial number: reports
//! are meant to be shared.

use std::process::Command;

pub struct Host {
    pub fields: Vec<(&'static str, String)>,
    pub qos_raised: bool,
}

fn output(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program).args(args).output().ok()?;
    let text = String::from_utf8(out.stdout).ok()?.trim().to_owned();
    (out.status.success() && !text.is_empty()).then_some(text)
}

fn sysctl(name: &str) -> Option<String> {
    output("/usr/sbin/sysctl", &["-n", name])
}

/// Only the quoted source name: the other lines of `pmset` carry a battery id.
fn power_source(pmset: &str) -> Option<String> {
    pmset.lines().next()?.split('\'').nth(1).map(str::to_owned)
}

pub fn capture() -> Host {
    let unknown = || "unknown".to_owned();
    let cores = || {
        let total = sysctl("hw.physicalcpu")?;
        Some(match (sysctl("hw.perflevel0.physicalcpu"), sysctl("hw.perflevel1.physicalcpu")) {
            (Some(p), Some(e)) => format!("{total} ({p} performance, {e} efficiency)"),
            _ => total,
        })
    };
    let ram = || {
        let bytes: u64 = sysctl("hw.memsize")?.parse().ok()?;
        Some(format!("{} GiB", bytes >> 30))
    };
    let macos = || {
        let version = output("/usr/bin/sw_vers", &["-productVersion"])?;
        let build = output("/usr/bin/sw_vers", &["-buildVersion"])?;
        Some(format!("{version} ({build})"))
    };
    let power = output("/usr/bin/pmset", &["-g", "batt"]).and_then(|s| power_source(&s));
    let fields = vec![
        ("Chip", sysctl("machdep.cpu.brand_string").unwrap_or_else(unknown)),
        ("Model", sysctl("hw.model").unwrap_or_else(unknown)),
        ("Cores", cores().unwrap_or_else(unknown)),
        ("RAM", ram().unwrap_or_else(unknown)),
        ("Host page size", sysctl("hw.pagesize").map_or_else(unknown, |s| format!("{s} B"))),
        ("macOS", macos().unwrap_or_else(unknown)),
        ("rustc on PATH", output("rustc", &["--version"]).unwrap_or_else(unknown)),
        ("Power source", power.unwrap_or_else(unknown)),
        (
            "Load average (1 min) at start",
            crate::sys::load_average().map_or_else(unknown, |l| format!("{l:.2}")),
        ),
        ("Run at (UTC)", output("/bin/date", &["-u", "+%Y-%m-%d %H:%M:%S"]).unwrap_or_else(unknown)),
    ];
    Host { fields, qos_raised: false }
}

#[cfg(test)]
mod tests {
    #[test]
    fn power_source_drops_the_battery_line() {
        let text = "Now drawing from 'AC Power'\n -InternalBattery-0 (id=123)\t100%";
        assert_eq!(super::power_source(text).as_deref(), Some("AC Power"));
        assert_eq!(super::power_source("nonsense"), None);
    }
}
