// Project: disc-burner
// File: src/prune.rs
// Description: The burn ledger, and deleting the originals of a disc only after its burn was verified.
// Author: Jan Alexandr Kopřiva
// License: AGPL-3.0-or-later

use crate::manifest::{Manifest, Work, gib};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

const HEADER: &str =
    "| disc | volume | burned and verified | originals deleted |\n|---|---|---|---|\n";

/// Today as YYYY-MM-DD (UTC), without a date library.
pub fn today() -> String {
    let days = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() / 86_400)
        .unwrap_or(0) as i64;
    // Howard Hinnant's civil_from_days
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

fn rows(text: &str) -> Vec<String> {
    text.lines()
        .filter(|l| l.starts_with("| ") && !l.starts_with("| disc"))
        .map(str::to_string)
        .collect()
}

fn write_ledger(path: &Path, mut rows: Vec<String>) -> Result<(), String> {
    rows.sort();
    let body = format!("# Burn ledger\n\n{HEADER}{}\n", rows.join("\n"));
    crate::manifest::write_atomic(path, body.as_bytes())
}

/// Records a verified burn of disc `n`.
pub fn record_burn(work: &Work, n: u32) -> Result<(), String> {
    let path = work.ledger();
    let mut r: Vec<String> = rows(&fs::read_to_string(&path).unwrap_or_default())
        .into_iter()
        .filter(|l| !l.starts_with(&format!("| {n:02} |")))
        .collect();
    r.push(format!("| {n:02} | ARCHIVE_{n:02} | {} | |", today()));
    write_ledger(&path, r)
}

fn burned(work: &Work, n: u32) -> bool {
    rows(&fs::read_to_string(work.ledger()).unwrap_or_default())
        .iter()
        .any(|l| l.starts_with(&format!("| {n:02} | ARCHIVE_{n:02} | 2")))
}

fn tree_size(p: &Path) -> u64 {
    match fs::symlink_metadata(p) {
        Ok(m) if m.is_dir() => fs::read_dir(p)
            .map(|rd| {
                rd.filter_map(Result::ok)
                    .map(|e| tree_size(&e.path()))
                    .sum()
            })
            .unwrap_or(0),
        Ok(m) => m.len(),
        Err(_) => 0,
    }
}

/// Lists, or with `yes` deletes, the originals of disc `n` and its staging files.
/// Refuses unless the ledger has a verified burn of that disc.
pub fn prune(work: &Work, m: &Manifest, n: u32, yes: bool) -> Result<(), String> {
    if !burned(work, n) {
        return Err(format!(
            "disc {n:02} has no verified burn in {}; run `ba archive {n}` first",
            work.ledger().display()
        ));
    }
    let disc = work.select(m, Some(&[n]))?[0];
    let mut targets: Vec<PathBuf> = disc.items.iter().map(|i| m.root.join(&i.rel)).collect();
    for p in &targets {
        // never step outside the root, whatever the manifest says
        let rel = p
            .strip_prefix(&m.root)
            .map_err(|_| format!("{} is outside the root", p.display()))?;
        if rel.as_os_str().is_empty()
            || rel
                .components()
                .any(|c| c == std::path::Component::ParentDir)
        {
            return Err(format!("refusing to delete {}", p.display()));
        }
    }
    let archive = work.archive(n);
    targets.push(archive.clone());
    targets.extend(crate::par2::files_of(&archive));

    let total: u64 = targets.iter().map(|p| tree_size(p)).sum();
    if !yes {
        for p in &targets {
            println!("would delete {}", p.display());
        }
        println!(
            "{} paths, {:.2} GiB; run again with --yes to delete",
            targets.len(),
            gib(total)
        );
        return Ok(());
    }
    let log_path = work.dir.join(format!("pruned_{n:02}.log"));
    let mut log = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .map_err(|e| format!("{}: {e}", log_path.display()))?;
    let (mut gone, mut missing) = (0, 0);
    for p in &targets {
        let res = match fs::symlink_metadata(p) {
            Err(_) => {
                missing += 1;
                let _ = writeln!(log, "MISSING {}", p.display());
                continue;
            }
            Ok(meta) if meta.is_dir() => remove_except(p, &rel_of(&m.root, p), &m.exclude),
            Ok(_) => fs::remove_file(p),
        };
        res.map_err(|e| format!("{}: {e}", p.display()))?;
        gone += 1;
        let _ = writeln!(log, "DELETED {}", p.display());
    }
    // folders left empty under the item tops
    let tops: std::collections::BTreeSet<&str> = disc
        .items
        .iter()
        .filter_map(|i| i.rel.split('/').next())
        .collect();
    for top in tops {
        remove_empty(&m.root.join(top));
    }
    let msg = format!("{gone} deleted, {missing} missing, {:.2} GiB", gib(total));
    let _ = writeln!(log, "{} {msg}", today());

    let path = work.ledger();
    let r: Vec<String> = rows(&fs::read_to_string(&path).unwrap_or_default())
        .into_iter()
        .map(|l| {
            if l.starts_with(&format!("| {n:02} |")) {
                let mut cells: Vec<&str> = l.trim_matches('|').split('|').map(str::trim).collect();
                cells.resize(4, "");
                format!(
                    "| {} | {} | {} | {} ({msg}) |",
                    cells[0],
                    cells[1],
                    cells[2],
                    today()
                )
            } else {
                l
            }
        })
        .collect();
    write_ledger(&path, r)?;
    println!("disc {n:02}: {msg}; log {}", log_path.display());
    Ok(())
}

fn rel_of(root: &Path, p: &Path) -> String {
    p.strip_prefix(root)
        .map(|r| r.to_string_lossy().replace('\\', "/"))
        .unwrap_or_default()
}

/// Deletes a folder tree but keeps excluded paths: they were never archived, so they are on no disc.
fn remove_except(p: &Path, rel: &str, exclude: &[String]) -> std::io::Result<()> {
    let hit = |r: &str| {
        exclude
            .iter()
            .any(|e| e == r || r.starts_with(&format!("{e}/")))
    };
    if hit(rel) {
        return Ok(());
    }
    if !exclude.iter().any(|e| e.starts_with(&format!("{rel}/"))) {
        return fs::remove_dir_all(p);
    }
    for e in fs::read_dir(p)? {
        let e = e?;
        let child = format!("{rel}/{}", e.file_name().to_string_lossy());
        if hit(&child) {
            continue;
        }
        if e.file_type()?.is_dir() {
            remove_except(&e.path(), &child, exclude)?;
        } else {
            fs::remove_file(e.path())?;
        }
    }
    let _ = fs::remove_dir(p); // stays when an excluded file is left inside
    Ok(())
}

fn remove_empty(p: &Path) {
    if let Ok(rd) = fs::read_dir(p) {
        for e in rd.filter_map(Result::ok) {
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                remove_empty(&e.path());
            }
        }
        let _ = fs::remove_dir(p); // fails unless empty, which is the point
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::{Disc, Item};

    #[test]
    fn date_is_iso() {
        let d = today();
        assert_eq!(d.len(), 10);
        assert!(d.starts_with("20"));
    }

    #[test]
    fn deletes_only_after_a_verified_burn_and_only_listed_items() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("root");
        fs::create_dir_all(root.join("keep")).unwrap();
        fs::create_dir_all(root.join("go/sub")).unwrap();
        fs::write(root.join("go/sub/f"), b"x").unwrap();
        fs::write(root.join("go/sub/private"), b"never archived").unwrap();
        fs::write(root.join("keep/f"), b"y").unwrap();
        let w = Work::new(&t.path().join("work"));
        fs::create_dir_all(w.enc()).unwrap();
        fs::write(w.archive(1), b"7z").unwrap();
        let m = Manifest {
            root: root.clone(),
            exclude: vec!["go/sub/private".into()],
            discs: vec![Disc {
                disc: 1,
                bytes: 1,
                items: vec![Item {
                    rel: "go/sub".into(),
                    bytes: 1,
                }],
            }],
        };
        assert!(prune(&w, &m, 1, true).is_err(), "no ledger entry yet");
        record_burn(&w, 1).unwrap();
        prune(&w, &m, 1, false).unwrap();
        assert!(root.join("go/sub/f").exists(), "dry run deletes nothing");
        prune(&w, &m, 1, true).unwrap();
        assert!(!root.join("go/sub/f").exists(), "archived file deleted");
        assert!(
            root.join("go/sub/private").exists(),
            "excluded file kept, it is on no disc"
        );
        assert!(root.join("keep/f").exists());
        assert!(!w.archive(1).exists());
        let ledger = fs::read_to_string(w.ledger()).unwrap();
        assert!(
            ledger.contains("| 01 | ARCHIVE_01 | 2") && ledger.contains("2 deleted, 0 missing")
        );
    }

    #[test]
    fn refuses_paths_that_escape_the_root() {
        let t = tempfile::tempdir().unwrap();
        let w = Work::new(t.path());
        record_burn(&w, 2).unwrap();
        let m = Manifest {
            root: t.path().join("root"),
            exclude: vec![],
            discs: vec![Disc {
                disc: 2,
                bytes: 1,
                items: vec![Item {
                    rel: "../outside".into(),
                    bytes: 1,
                }],
            }],
        };
        assert!(prune(&w, &m, 2, true).is_err());
    }
}
