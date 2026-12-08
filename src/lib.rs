#![forbid(unsafe_code)]
// SPDX-License-Identifier: GPL-3.0-or-later
//! SigmaOS-release-engineering: component release tooling.
//!
//! - Debian/distro version parsing (`1.2.3`, `1:2.0-1`, `22.04`,
//!   `1.0~rc1` upstream-revision split like dpkg)
//! - semver-ish bump (major/minor/patch)
//! - Keep-a-Changelog section parsing
//! - git tag listing / describe via `git(1)` (env SIGMAOS_GIT)
//! - VERSION file get/set (atomic)
//! - release-notes skeleton generation from `git log <lasttag>..HEAD`
//!
//! Env overrides: `SIGMAOS_GIT`, `SIGMAOS_RELEASE_NOW`.

use std::fs;
use std::io;
use std::path::Path;
use std::process::Command;

fn git_bin() -> String {
    std::env::var("SIGMAOS_GIT").unwrap_or_else(|_| "git".to_string())
}

fn run_git(args: &[&str], cwd: &Path) -> io::Result<String> {
    let out = Command::new(git_bin())
        .args(args)
        .current_dir(cwd)
        .output()?;
    if !out.status.success() {
        return Err(io::Error::other(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

// ================= versions =================

/// Parsed upstream version (epoch:upstream-revision).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    /// Epoch (0 default).
    pub epoch: u64,
    /// Upstream part.
    pub upstream: String,
    /// Debian revision ("" if none).
    pub revision: String,
}

impl Version {
    /// Parse `epoch:upstream-revision` (epoch/revision optional).
    /// Upstream must not contain whitespace or `-` unless followed by
    /// digits (heuristic; dpkg is stricter but this suffices).
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim();
        if s.is_empty() {
            return None;
        }
        let (epoch, rest) = match s.split_once(':') {
            Some((e, r)) => (e.parse().ok()?, r),
            None => (0, s),
        };
        // revision = last '-' followed by digit-start
        let (upstream, revision) = match rsplit_revision(rest) {
            Some((u, r)) => (u.to_string(), r.to_string()),
            None => (rest.to_string(), String::new()),
        };
        if upstream.is_empty() {
            return None;
        }
        Some(Self {
            epoch,
            upstream,
            revision,
        })
    }

    /// Render back.
    pub fn render(&self) -> String {
        let mut s = String::new();
        if self.epoch > 0 {
            s.push_str(&format!("{}:", self.epoch));
        }
        s.push_str(&self.upstream);
        if !self.revision.is_empty() {
            s.push('-');
            s.push_str(&self.revision);
        }
        s
    }

    /// Split upstream into numeric dotted components for bumping.
    /// Non-numeric trailing parts (e.g. `~rc1`) are preserved.
    pub fn bump(&self, part: BumpPart) -> Option<Self> {
        let comps: Vec<&str> = self.upstream.split('.').collect();
        let mut nums: Vec<u64> = Vec::new();
        let mut suffix = String::new();
        for (i, c) in comps.iter().enumerate() {
            match c.parse::<u64>() {
                Ok(n) => nums.push(n),
                Err(_) => {
                    // first non-numeric component → suffix
                    suffix = comps[i..].join(".");
                    break;
                }
            }
        }
        if nums.is_empty() {
            return None;
        }
        match part {
            BumpPart::Major => {
                nums[0] += 1;
                for n in nums.iter_mut().skip(1) {
                    *n = 0;
                }
            }
            BumpPart::Minor => {
                if nums.len() < 2 {
                    nums.push(0);
                }
                nums[1] += 1;
                for n in nums.iter_mut().skip(2) {
                    *n = 0;
                }
            }
            BumpPart::Patch => {
                while nums.len() < 3 {
                    nums.push(0);
                }
                *nums.last_mut().unwrap() += 1;
            }
        }
        let mut up = nums
            .iter()
            .map(|n| n.to_string())
            .collect::<Vec<_>>()
            .join(".");
        if !suffix.is_empty() {
            up.push('.');
            up.push_str(&suffix);
        }
        Some(Self {
            epoch: self.epoch,
            upstream: up,
            revision: self.revision.clone(),
        })
    }
}

/// Which component to bump.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BumpPart {
    /// First component.
    Major,
    /// Second component.
    Minor,
    /// Third/last component.
    Patch,
}

impl BumpPart {
    /// Parse name.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "major" | "ma" => Some(Self::Major),
            "minor" | "mi" => Some(Self::Minor),
            "patch" | "pa" | "bugfix" => Some(Self::Patch),
            _ => None,
        }
    }
}

/// Split `upstream-revision` at last `-` followed by a digit.
fn rsplit_revision(s: &str) -> Option<(&str, &str)> {
    let bytes = s.as_bytes();
    for i in (0..bytes.len()).rev() {
        if bytes[i] == b'-' && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit() {
            return Some((&s[..i], &s[i + 1..]));
        }
    }
    None
}

// ================= changelog =================

/// One changelog release section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangelogEntry {
    /// Version string.
    pub version: String,
    /// Date (may be empty).
    pub date: String,
    /// Bullet lines.
    pub items: Vec<String>,
}

/// Parse Keep-a-Changelog `## [x.y.z] - date` sections.
pub fn parse_changelog(text: &str) -> Vec<ChangelogEntry> {
    let mut entries = Vec::new();
    let mut cur: Option<ChangelogEntry> = None;
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with("## [") {
            if let Some(e) = cur.take() {
                entries.push(e);
            }
            // ## [1.2.3] - 2024-01-01  or  ## [Unreleased]
            let inner = t
                .trim_start_matches("## [")
                .trim_end_matches(']')
                .to_string();
            let (ver, date) = match inner.rsplit_once("] - ") {
                Some((v, d)) => (v.to_string(), d.trim().to_string()),
                None => (inner.trim_end_matches(']').to_string(), String::new()),
            };
            cur = Some(ChangelogEntry {
                version: ver,
                date,
                items: Vec::new(),
            });
        } else if let Some(e) = cur.as_mut() {
            if t.starts_with("- ") || t.starts_with("* ") {
                e.items.push(t[2..].trim().to_string());
            }
        }
    }
    if let Some(e) = cur {
        entries.push(e);
    }
    entries
}

// ================= VERSION file =================

/// Read version from a VERSION file (first semver-ish token).
pub fn read_version_file(path: &Path) -> io::Result<String> {
    let text = fs::read_to_string(path)?;
    Ok(text.lines().next().unwrap_or("").trim().to_string())
}

/// Write version atomically.
pub fn write_version_file(path: &Path, version: &str) -> io::Result<()> {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, format!("{version}\n"))?;
    fs::rename(&tmp, path)
}

// ================= git integration =================

/// List git tags sorted by version-ish (creatordate order from git).
pub fn git_tags(repo: &Path) -> io::Result<Vec<String>> {
    let out = run_git(&["tag", "--list", "--sort=-creatordate"], repo)?;
    Ok(out
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect())
}

/// Latest tag via `git describe --tags --abbrev=0`.
pub fn latest_tag(repo: &Path) -> io::Result<String> {
    Ok(run_git(&["describe", "--tags", "--abbrev=0"], repo)?
        .trim()
        .to_string())
}

/// Commit subjects since `tag`..HEAD (for release notes).
pub fn commits_since(repo: &Path, tag: &str) -> io::Result<Vec<String>> {
    let range = format!("{tag}..HEAD");
    let out = run_git(&["log", "--pretty=format:%s", &range], repo)?;
    Ok(out
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect())
}

/// Generate release-notes skeleton for `version`.
pub fn release_notes(repo: &Path, version: &str) -> io::Result<String> {
    let mut s = format!("# Release {version}\n\n");
    match latest_tag(repo) {
        Ok(tag) => {
            s.push_str(&format!("Changes since {tag}:\n\n"));
            match commits_since(repo, &tag) {
                Ok(commits) => {
                    for c in commits {
                        s.push_str(&format!("- {c}\n"));
                    }
                }
                Err(e) => s.push_str(&format!("(git log failed: {e})\n")),
            }
        }
        Err(_) => s.push_str("(no prior tag)\n"),
    }
    Ok(s)
}

/// Current timestamp YYYYMMDD-HHMMSS (civil, UTC).
pub fn timestamp() -> String {
    if let Ok(t) = std::env::var("SIGMAOS_RELEASE_NOW") {
        return t;
    }
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    civil(secs)
}

fn civil(secs: u64) -> String {
    let days = secs / 86400;
    let rem = secs % 86400;
    let (h, m, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let z = days as i64 + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let yr = if mo <= 2 { y + 1 } else { y };
    format!("{yr:04}{mo:02}{d:02}-{h:02}{m:02}{s:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_parse_render() {
        let v = Version::parse("1:2.3-4").unwrap();
        assert_eq!(v.epoch, 1);
        assert_eq!(v.upstream, "2.3");
        assert_eq!(v.revision, "4");
        assert_eq!(v.render(), "1:2.3-4");
        let v2 = Version::parse("22.04").unwrap();
        assert_eq!(v2.epoch, 0);
        assert_eq!(v2.revision, "");
        assert!(Version::parse("").is_none());
    }

    #[test]
    fn version_bump() {
        let v = Version::parse("1.2.3").unwrap();
        assert_eq!(v.bump(BumpPart::Major).unwrap().render(), "2.0.0");
        assert_eq!(v.bump(BumpPart::Minor).unwrap().render(), "1.3.0");
        assert_eq!(v.bump(BumpPart::Patch).unwrap().render(), "1.2.4");
        let v2 = Version::parse("22.04").unwrap();
        assert_eq!(v2.bump(BumpPart::Major).unwrap().render(), "23.0");
        assert_eq!(v2.bump(BumpPart::Minor).unwrap().render(), "22.5");
        // preserves revision + epoch
        let v3 = Version::parse("1:1.2.3-1ubuntu1").unwrap();
        let b = v3.bump(BumpPart::Patch).unwrap();
        assert_eq!(b.epoch, 1);
        assert_eq!(b.revision, "1ubuntu1");
    }

    #[test]
    fn changelog_parse() {
        let text = "# Changelog\n\n## [Unreleased]\n\n## [1.2.0] - 2024-05-01\n### Added\n- feature a\n- feature b\n\n## [1.1.0] - 2024-01-01\n- old thing\n";
        let entries = parse_changelog(text);
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].version, "Unreleased");
        assert_eq!(entries[1].version, "1.2.0");
        assert_eq!(entries[1].date, "2024-05-01");
        assert_eq!(entries[1].items, vec!["feature a", "feature b"]);
        assert_eq!(entries[2].items, vec!["old thing"]);
    }

    #[test]
    fn version_file_roundtrip() {
        let dir = std::env::temp_dir().join(format!(
            "sigmaos-rel-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let vf = dir.join("VERSION");
        write_version_file(&vf, "1.2.3").unwrap();
        assert_eq!(read_version_file(&vf).unwrap(), "1.2.3");
        let _ = fs::remove_dir_all(&dir);
    }
}
