//! Runs the real program on real targets. Needs Hypervisor.framework.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn build(target: &str, asan: bool) -> PathBuf {
    let dir = root().join("targets").join(target);
    let mut script = Command::new("sh");
    script.arg(root().join("targets/build.sh")).args(asan.then_some("--asan")).arg(&dir);
    let output = script.output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    dir.join(if asan { "target-asan.elf" } else { "target.elf" })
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
    let target = build("planted_bugs", true);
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
        // Code shared by several lines has none of its own, as for `r`.
        let place = if bug == 'r' { " in run+0x" } else { " in run, fuzz.c:" };
        assert!(wrong.contains(place), "{bug}: {wrong}");
    }
}

#[test]
fn values_are_learned_from_comparisons() {
    let dir = TempDir::new("magic");
    let resume = dir.0.join("resume");
    let page = dir.0.join("coverage.html");
    for asan in [false, true] {
        let target = build("magic_values", asan);
        let args = [
            "fuzz", "--target", target.to_str().unwrap(), "--iters", "30000",
            "--resume", resume.to_str().unwrap(), "--coverage-html", page.to_str().unwrap(),
        ];
        let report = stdout(&noresidue(&args));
        // The second time around, the first run's inputs lead there at once.
        assert!(report.contains("1 unique crashes"), "{report}");
        assert!(report.contains("abort called\n            in LLVMFuzzerTestOneInput, fuzz.c:17 "), "{report}");
        assert!(report.contains("input 7f4d414749430d0a261226206f70656ebeef0000 (20 bytes"), "{report}");
        let html = std::fs::read_to_string(&page).unwrap();
        assert!(html.contains("<h1>100% of lines reached</h1>"));
        assert!(html.contains("<code>fuzz.c</code>") && !html.contains(env!("CARGO_MANIFEST_DIR")));
        assert!(html.contains("<span id=\"f1-17\" data-n=\"17\" class=\"c\">    abort();"));
        std::fs::remove_file(&page).unwrap();
    }
    assert!(std::fs::read_dir(&resume).unwrap().count() > 5);

    let target = build("magic_values", false);
    let args = ["fuzz", "--target", target.to_str().unwrap(), "--iters", "30000", "--no-compares"];
    assert!(stdout(&noresidue(&args)).contains("\n0 unique crashes"));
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
