//! The command reference is generated from the help. Every option and argument of `stw change`, `stw review` and
//! `stw claim` (all subcommands) must have a description there.
use std::process::Command;

fn help(path: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .args(path)
        .arg("--help")
        .output()
        .unwrap();
    assert!(out.status.success(), "{path:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap()
}

fn subcommands(help: &str) -> Vec<String> {
    help.lines()
        .skip_while(|l| *l != "Commands:")
        .skip(1)
        .take_while(|l| l.starts_with("  "))
        .filter_map(|l| l.split_whitespace().next().map(str::to_string))
        .filter(|name| name != "help")
        .collect()
}

/// Entries of `Arguments:` and `Options:` whose first following line has no text.
fn undescribed(help: &str) -> Vec<String> {
    let lines: Vec<&str> = help.lines().collect();
    let mut missing = Vec::new();
    let mut in_list = false;
    for (n, line) in lines.iter().enumerate() {
        if matches!(*line, "Arguments:" | "Options:") {
            in_list = true;
            continue;
        }
        if !line.starts_with(' ') && !line.is_empty() {
            in_list = false;
        }
        let indent = line.len() - line.trim_start().len();
        if in_list && (2..=6).contains(&indent) && !line.trim().is_empty() {
            let next = lines.get(n + 1).copied().unwrap_or("");
            if next.trim().is_empty() || next.trim_start().starts_with('[') {
                missing.push(line.trim().to_string());
            }
        }
    }
    missing
}

fn walk(path: &mut Vec<String>, missing: &mut Vec<String>) {
    let args: Vec<&str> = path.iter().map(String::as_str).collect();
    let text = help(&args);
    for entry in undescribed(&text) {
        missing.push(format!("stw {}: {entry}", path.join(" ")));
    }
    for sub in subcommands(&text) {
        path.push(sub);
        walk(path, missing);
        path.pop();
    }
}

#[test]
fn every_option_of_change_review_and_claim_has_a_description() {
    let mut missing = Vec::new();
    for group in ["change", "review", "claim"] {
        walk(&mut vec![group.to_string()], &mut missing);
    }
    assert!(
        missing.is_empty(),
        "no description in the help:\n{}",
        missing.join("\n")
    );
}

#[test]
fn the_check_finds_an_option_without_text() {
    let text = "Usage: stw x\n\nOptions:\n      --a <A>\n          \n\n      --b\n          Does b\n\n      --c <C>\n          \n          [default: 1]\n\nOther:\n";
    assert_eq!(
        undescribed(text),
        vec!["--a <A>".to_string(), "--c <C>".to_string()]
    );
}
