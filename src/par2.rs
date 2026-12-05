// Project: disc-burner
// File: src/par2.rs
// Description: par2 recovery data for disc archives: create, verify (also straight from a mounted disc), repair.
// Author: Jan Alexandr Kopřiva
// License: AGPL-3.0-or-later

//! An encrypted archive is fragile: a few bad sectors make the whole disc unreadable.
//! 10 % parity lets the archive be repaired from up to about that much damage.

use std::path::{Path, PathBuf};
use std::process::Command;

pub const REDUNDANCY: u32 = 10;

/// par2 uses every core; run it at the lowest CPU and IO priority so the machine stays usable.
fn par2(args: &[String]) -> Result<(bool, String), String> {
    let mut cmd = if cfg!(target_os = "linux") && which("ionice") {
        let mut c = Command::new("nice");
        c.args(["-n", "19", "ionice", "-c3", "par2"]);
        c
    } else if which("nice") {
        let mut c = Command::new("nice");
        c.args(["-n", "19", "par2"]);
        c
    } else {
        Command::new("par2")
    };
    let out = cmd
        .args(args)
        .output()
        .map_err(|e| format!("cannot start par2: {e}"))?;
    Ok((
        out.status.success(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    ))
}

pub fn which(tool: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(tool).is_file()))
}

fn index(file: &Path) -> PathBuf {
    PathBuf::from(format!("{}.par2", file.display()))
}

/// Writes `<file>.par2` and its volume files next to `file`.
pub fn create(file: &Path) -> Result<PathBuf, String> {
    let idx = index(file);
    if idx.exists() {
        return Err(format!("{} already exists", idx.display()));
    }
    let (ok, out) = par2(&[
        "c".into(),
        format!("-r{REDUNDANCY}"),
        idx.display().to_string(),
        file.display().to_string(),
    ])?;
    if !ok {
        return Err(format!("par2 create failed: {}", tail(&out)));
    }
    Ok(idx)
}

pub fn verify(idx: &Path) -> Result<bool, String> {
    Ok(par2(&["v".into(), idx.display().to_string()])?.0)
}

pub fn repair(idx: &Path) -> Result<(), String> {
    let (ok, out) = par2(&["r".into(), idx.display().to_string()])?;
    if ok || out.contains("Repair complete") {
        Ok(())
    } else {
        Err(format!("par2 repair failed: {}", tail(&out)))
    }
}

/// All par2 files belonging to `file` (`<file>.par2`, `<file>.vol*.par2`).
pub fn files_of(file: &Path) -> Vec<PathBuf> {
    let name = file
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let dir = file.parent().unwrap_or(Path::new("."));
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(Result::ok)
                .map(|e| e.path())
                .filter(|p| {
                    let n = p
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    n.starts_with(&name) && n.ends_with(".par2")
                })
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

fn tail(s: &str) -> String {
    let lines: Vec<&str> = s.lines().filter(|l| !l.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(3)..].join(" | ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn detects_and_repairs_five_percent_damage() {
        if !which("par2") {
            eprintln!("par2 not installed, skipping");
            return;
        }
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("payload.bin");
        let mut data = vec![0u8; 2 * 1024 * 1024];
        getrandom::fill(&mut data).unwrap();
        fs::write(&f, &data).unwrap();
        let idx = create(&f).unwrap();
        assert!(verify(&idx).unwrap());
        assert!(files_of(&f).len() > 1);
        let mut bad = data.clone();
        let start = bad.len() / 2;
        let end = start + bad.len() / 20;
        for b in &mut bad[start..end] {
            *b ^= 0xFF;
        }
        fs::write(&f, &bad).unwrap();
        assert!(!verify(&idx).unwrap());
        repair(&idx).unwrap();
        assert_eq!(fs::read(&f).unwrap(), data);
    }
}
