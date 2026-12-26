//! A web page that shows which lines of the source a campaign reached.

use crate::fuzz::Finding;
use crate::target::Target;
use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

const STYLE: &str = include_str!("coverage.css");

/// Whether each line with code ran.
type Files = BTreeMap<PathBuf, BTreeMap<u32, bool>>;

/// `None` if the target does not say where its code comes from.
pub fn page(
    target: &Target,
    blocks: &[u64],
    covered: &HashSet<u64>,
    findings: &[Finding],
) -> Option<String> {
    let files = lines(target, blocks, covered);
    let root = common_parent(files.keys())?;
    let name = |path: &Path| path.strip_prefix(&root).unwrap_or(path).display().to_string();
    let numbers: BTreeMap<_, _> = files.keys().zip(1..).collect();

    let mut crashes = String::new();
    let mut crash_lines = HashSet::new();
    let confirmed = findings.iter().filter(|finding| finding.is_confirmed());
    for (finding, pc) in confirmed.filter_map(|f| Some((f, f.site.location()?))) {
        let place = escape(&target.place(pc));
        let link = target.line_at(pc).and_then(|(path, line)| {
            crash_lines.insert((path, line));
            Some(format!("<a href=\"#f{}-{line}\">{place}</a>", numbers.get(&path.to_path_buf())?))
        });
        let what = escape(&finding.what);
        let _ = writeln!(crashes, "<li><b>{what}</b><br>{}</li>", link.unwrap_or(place));
    }

    let mut list = String::new();
    let mut sources = String::new();
    let (mut all_hit, mut all_lines) = (0, 0);
    for (path, lines) in &files {
        let (hit, total) = (lines.values().filter(|&&hit| hit).count(), lines.len());
        all_hit += hit;
        all_lines += total;
        let percent = percent(hit, total);
        let (n, name) = (numbers[path], escape(&name(path)));
        let _ = writeln!(
            list,
            "<li><a href=\"#f{n}\"><code>{name}</code></a>\
             <div class=\"meter\"><i style=\"width:{percent:.1}%\"></i></div>\
             <span class=\"n\">{hit} of {total}</span></li>"
        );
        let _ = writeln!(sources, "<h2 id=\"f{n}\"><code>{name}</code></h2>");
        let Ok(source) = std::fs::read(path) else {
            sources.push_str("<p>This file could not be read.</p>\n");
            continue;
        };
        sources.push_str("<div class=\"source\" tabindex=\"0\"><pre>");
        for (line, text) in (1..).zip(String::from_utf8_lossy(&source).lines()) {
            let class = match lines.get(&line) {
                _ if crash_lines.contains(&(path.as_path(), line)) => " class=\"c\"",
                Some(true) => " class=\"h\"",
                Some(false) => " class=\"m\"",
                None => "",
            };
            let text = escape(text);
            let _ = write!(sources, "<span id=\"f{n}-{line}\" data-n=\"{line}\"{class}>{text}</span>");
        }
        sources.push_str("</pre></div>\n");
    }
    let crashes = match &*crashes {
        "" => String::new(),
        crashes => format!("<h2>Crashes</h2>\n<ul class=\"crashes\">\n{crashes}</ul>\n"),
    };
    Some(format!(
        "<!DOCTYPE html>\n<html lang=\"en\">\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <title>Fuzzing coverage</title>\n<style>\n{STYLE}</style>\n<main>\n\
         <h1>{:.0}% of lines reached</h1>\n\
         <p>{all_hit} of {all_lines} lines with code. \u{25cf} ran, \u{25cb} never ran, \u{2716} crashed.\n\
         Lines without a mark have no code of their own.</p>\n\
         <ul class=\"files\">\n{list}</ul>\n{crashes}{sources}</main>\n</html>\n",
        percent(all_hit, all_lines)
    ))
}

fn percent(part: usize, whole: usize) -> f64 {
    part as f64 / whole.max(1) as f64 * 100.0
}

/// A line counts as reached if any of the blocks it became was.
fn lines(target: &Target, blocks: &[u64], covered: &HashSet<u64>) -> Files {
    let mut files = Files::new();
    for block in blocks {
        for pc in target.block(*block, blocks) {
            if let Some((path, line)) = target.line_at(pc) {
                if !files.contains_key(path) {
                    files.insert(path.into(), BTreeMap::new());
                }
                let lines = files.get_mut(path).expect("inserted above");
                *lines.entry(line).or_default() |= covered.contains(block);
            }
        }
    }
    files
}

/// The page may be shared, and need not say where on this Mac the source is.
fn common_parent<'a>(mut paths: impl Iterator<Item = &'a PathBuf>) -> Option<PathBuf> {
    let first = paths.next()?.parent()?.to_path_buf();
    Some(paths.fold(first, |mut root, path| {
        while !path.starts_with(&root) && root.pop() {}
        root
    }))
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_do_not_name_the_home_directory() {
        let paths = ["/home/me/lib/a.c", "/home/me/lib/inc/b.h", "/home/me/lib/z.c"].map(PathBuf::from);
        assert_eq!(common_parent(paths.iter()), Some("/home/me/lib".into()));
        assert_eq!(common_parent(paths[1..2].iter()), Some("/home/me/lib/inc".into()));
        assert_eq!(common_parent([].iter()), None);
        assert_eq!(escape("a<b && \"c\""), "a&lt;b &amp;&amp; &quot;c&quot;");
    }
}
