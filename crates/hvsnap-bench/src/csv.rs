//! Raw samples, one row each.

use std::borrow::Cow;
use std::fmt::Write;

pub const HEADER: &str = "benchmark,variant,pattern,phase,param,iteration,value_ns,outcome";

#[derive(Debug, Clone)]
pub struct Sample {
    pub benchmark: &'static str,
    pub variant: &'static str,
    /// Which pages were dirty (`restore` only, otherwise empty).
    pub pattern: &'static str,
    pub phase: &'static str,
    /// Dirty pages, batch size or input length, depending on the benchmark.
    pub param: u64,
    pub iteration: u32,
    pub value_ns: f64,
    pub outcome: &'static str,
}

fn field(text: &str) -> Cow<'_, str> {
    if text.contains([',', '"', '\n', '\r']) {
        Cow::Owned(format!("\"{}\"", text.replace('"', "\"\"")))
    } else {
        Cow::Borrowed(text)
    }
}

pub fn render<'a>(samples: impl IntoIterator<Item = &'a Sample>) -> String {
    let mut out = format!("{HEADER}\n");
    for s in samples {
        // Writing to a String cannot fail.
        let _ = writeln!(
            out,
            "{},{},{},{},{},{},{:.1},{}",
            field(s.benchmark),
            field(s.variant),
            field(s.pattern),
            field(s.phase),
            s.param,
            s.iteration,
            s.value_ns,
            field(s.outcome),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_row_per_sample_with_quoting() {
        let sample = Sample {
            benchmark: "restore",
            variant: "full-copy",
            pattern: "scattered",
            phase: "sweep",
            param: 8,
            iteration: 3,
            value_ns: 1234.56,
            outcome: "a,\"b\"",
        };
        let text = render([&sample, &sample]);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0], HEADER);
        assert_eq!(lines[1], "restore,full-copy,scattered,sweep,8,3,1234.6,\"a,\"\"b\"\"\"");
    }
}
