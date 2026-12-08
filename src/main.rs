#![forbid(unsafe_code)]
//! SigmaOS-release-engineering — component release CLI.
//!
//! Commands:
//!   version [file]                     read VERSION file
//!   bump <major|minor|patch> [file]    bump + write VERSION
//!   changelog <file>                   parse CHANGELOG.md sections
//!   tags [repo]                        git tags (newest first)
//!   latest-tag [repo]                  git describe --tags
//!   notes <version> [repo]             release notes from git log
//!   validate <version>                 parse-check a version string

use std::path::PathBuf;
use std::process::ExitCode;

use release_engineering::{self as re, BumpPart, Version};

fn fail(msg: impl std::fmt::Display) -> ExitCode {
    eprintln!("sigmaos-release: {msg}");
    ExitCode::from(1)
}

fn usage() -> ExitCode {
    eprintln!("usage: sigmaos-release <version|bump|changelog|tags|latest-tag|notes|validate> ...");
    ExitCode::from(2)
}

fn repo_arg(args: &[String], idx: usize) -> PathBuf {
    args.get(idx)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first() else {
        return usage();
    };
    match cmd.as_str() {
        "version" => {
            let file = args
                .get(1)
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("VERSION"));
            match re::read_version_file(&file) {
                Ok(v) => {
                    println!("{v}");
                    ExitCode::SUCCESS
                }
                Err(e) => fail(format!("cannot read {}: {e}", file.display())),
            }
        }
        "bump" => {
            let (part_s, file) = match (args.get(1), args.get(2)) {
                (Some(p), f) => (
                    p.clone(),
                    f.map(PathBuf::from)
                        .unwrap_or_else(|| PathBuf::from("VERSION")),
                ),
                _ => return usage(),
            };
            let Some(part) = BumpPart::parse(&part_s) else {
                return fail(format!("bad bump part {part_s}"));
            };
            let cur = match re::read_version_file(&file) {
                Ok(v) => v,
                Err(e) => return fail(format!("cannot read {}: {e}", file.display())),
            };
            let Some(v) = Version::parse(&cur) else {
                return fail(format!("cannot parse version {cur:?}"));
            };
            let Some(bumped) = v.bump(part) else {
                return fail("cannot bump non-numeric version");
            };
            match re::write_version_file(&file, &bumped.render()) {
                Ok(()) => {
                    println!("{} -> {}", cur, bumped.render());
                    ExitCode::SUCCESS
                }
                Err(e) => fail(format!("write failed: {e}")),
            }
        }
        "changelog" => {
            let file = args
                .get(1)
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("CHANGELOG.md"));
            match std::fs::read_to_string(&file) {
                Ok(text) => {
                    for e in re::parse_changelog(&text) {
                        let date = if e.date.is_empty() {
                            "".to_string()
                        } else {
                            format!(" ({})", e.date)
                        };
                        println!("## [{}]{} — {} items", e.version, date, e.items.len());
                        for i in &e.items {
                            println!("  - {i}");
                        }
                    }
                    ExitCode::SUCCESS
                }
                Err(e) => fail(format!("cannot read {}: {e}", file.display())),
            }
        }
        "tags" => {
            let repo = repo_arg(&args, 1);
            match re::git_tags(&repo) {
                Ok(tags) => {
                    for t in tags {
                        println!("{t}");
                    }
                    ExitCode::SUCCESS
                }
                Err(e) => fail(format!("git tag failed: {e}")),
            }
        }
        "latest-tag" => {
            let repo = repo_arg(&args, 1);
            match re::latest_tag(&repo) {
                Ok(t) => {
                    println!("{t}");
                    ExitCode::SUCCESS
                }
                Err(e) => fail(format!("git describe failed: {e}")),
            }
        }
        "notes" => {
            let Some(version) = args.get(1) else {
                return usage();
            };
            let repo = repo_arg(&args, 2);
            match re::release_notes(&repo, version) {
                Ok(notes) => {
                    print!("{notes}");
                    ExitCode::SUCCESS
                }
                Err(e) => fail(format!("notes failed: {e}")),
            }
        }
        "validate" => {
            let Some(v) = args.get(1) else {
                return usage();
            };
            match Version::parse(v) {
                Some(p) => {
                    println!(
                        "OK: {} (epoch={} upstream={} revision={})",
                        p.render(),
                        p.epoch,
                        p.upstream,
                        p.revision
                    );
                    ExitCode::SUCCESS
                }
                None => fail(format!("invalid version {v:?}")),
            }
        }
        _ => usage(),
    }
}
