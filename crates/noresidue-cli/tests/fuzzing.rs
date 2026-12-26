//! Runs the real program on real targets. Needs Hypervisor.framework.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn build_with_asan(target: &str) -> PathBuf {
    let dir = root().join("targets").join(target);
    let mut script = Command::new("sh");
    script.arg(root().join("targets/build.sh")).arg("--asan").arg(&dir);
    let output = script.output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    dir.join("target-asan.elf")
}

fn noresidue(args: &[&str]) -> Output {
    Command::new(root().join("scripts/hv-runner.sh"))
        .arg(env!("CARGO_BIN_EXE_noresidue"))
        .args(args)
        .output()
        .unwrap()
}

fn stdout(output: &Output) -> String {
    assert!(output.stderr.is_empty(), "{}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout.clone()).unwrap()
}

/// An empty directory that goes away with the test.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("noresidue-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &str {
        self.0.to_str().unwrap()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn sanitizer_reports_planted_bugs_and_nothing_else() {
    let target = build_with_asan("planted_bugs");
    let dir = TempDir::new("planted");
    let input = dir.0.join("input");
    let run = |bytes: &[u8]| {
        std::fs::write(&input, bytes).unwrap();
        let args = ["run", "--file", target.to_str().unwrap(), "--input", input.to_str().unwrap()];
        stdout(&noresidue(&args))
    };
    let bugs = [
        ('a', "heap-buffer-overflow, read of 1 byte "),
        ('b', "heap-buffer-overflow, write of 1 byte "),
        ('c', "heap-buffer-overflow, read of 1 byte "),
        ('d', "stack-buffer-overflow, write of 1 byte "),
        ('e', "global-buffer-overflow, read of 4 bytes "),
        ('f', "global-buffer-overflow, read of 1 byte "),
        ('g', "stack-buffer-overflow, read of 14 bytes "),
        ('h', "heap-buffer-overflow, write of 14 bytes "),
        ('i', "heap-buffer-overflow, read of 1 byte "),
        ('j', "heap-use-after-free, read of 1 byte "),
        ('k', "double-free of "),
        ('l', "which malloc did not return"),
        ('m', "heap-use-after-free, read of 1 byte "),
        ('n', "stack-use-after-scope, read of 1 byte "),
        ('o', "heap-buffer-overflow, read of 4 bytes "),
        ('p', "input-buffer-overflow, read of 8 bytes "),
        ('q', "input-buffer-overflow, read of 1 byte "),
        ('r', "read from unmapped address 0x41000000"),
        ('s', "access to unmapped address 0x0 "),
    ];
    for (bug, expected) in bugs {
        let correct = run(&[bug as u8, b'.', 0, 0, 0, 0, 0, 0]);
        assert!(correct.contains("halted, code 0x0"), "{bug}, correct: {correct}");
        let wrong = run(&[bug as u8, b'!', 0, 0, 0, 0, 0, 0]);
        assert!(wrong.contains(expected), "{bug}: {wrong}");
        assert!(wrong.contains(" in run+0x"), "{bug}: {wrong}");
    }
}

#[test]
fn workers_find_the_same_crashes_and_shrink_them() {
    let dir = TempDir::new("workers");
    let args = ["fuzz", "--iters", "60001", "--jobs", "3", "--save", dir.path()];
    let report = stdout(&noresidue(&args));
    assert!(report.starts_with("60001 execs in "), "{report}");
    assert!(report.contains(", 3 processes\n"), "{report}");
    assert!(report.contains(" bytes, shrunk from "), "{report}");
    assert!(!report.contains("NOT CONFIRMED"), "{report}");
    let mut saved = 0;
    for file in std::fs::read_dir(&dir.0).unwrap() {
        let file = file.unwrap();
        // The built-in parser has two bugs, and is known for them.
        let name = file.file_name().into_string().unwrap();
        let known = ["unmapped-memory-40000178", "illegal-instruction-400001b0"];
        saved += usize::from(known.contains(&&*name));
    }
    assert_eq!(saved, 2, "{report}");

    // A target that cannot start fails once, and does not hang.
    let input = dir.0.join("not-a-target");
    std::fs::write(&input, [0; 64]).unwrap();
    let output = noresidue(&["fuzz", "--target", input.to_str().unwrap(), "--jobs", "3"]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&output.stderr).lines().count(), 1);
}
