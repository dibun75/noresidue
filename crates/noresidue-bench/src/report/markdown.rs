//! The summary printed on stdout.

use super::*;

fn table(out: &mut String, t: &Table) {
    let line = |cells: Vec<String>| {
        format!("| {} |\n", cells.iter().map(|c| c.replace('|', "\\|")).collect::<Vec<_>>().join(" | "))
    };
    out.push_str(&line(t.header.iter().map(|&h| h.to_owned()).collect()));
    out.push_str(&line(t.header.iter().map(|_| "---".to_owned()).collect()));
    for row in &t.rows {
        out.push_str(&line(row.clone()));
    }
    out.push('\n');
}

pub fn render(r: &Results) -> String {
    let mut out = String::from("# noresidue benchmarks\n\n");
    let host = Table {
        header: vec!["Host", "value"],
        rows: r.host.fields.iter().map(|(k, v)| vec![(*k).to_owned(), v.clone()]).collect(),
    };
    table(&mut out, &host);
    table(&mut out, &cold_table(r));
    table(&mut out, &exit_table(r));
    for series in r.restore.series() {
        table(&mut out, &restore_table(series));
        for line in crossover_lines(series) {
            out.push_str(&line);
            out.push('\n');
        }
        out.push('\n');
    }
    table(&mut out, &fuzz_table(r));
    out.push_str("Method\n\n");
    for note in method_notes(r) {
        out.push_str(&format!("- {note}\n"));
    }
    out.push_str(&format!("\nTotal run time: {:.0} s\n", r.wall.as_secs_f64()));
    out
}
