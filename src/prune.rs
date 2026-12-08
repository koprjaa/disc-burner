// Project: disc-burner
// File: src/prune.rs
// Description: The burn ledger, and deleting the originals of a disc only after its burn was verified.
// Author: Jan Alexandr Kopřiva
// License: AGPL-3.0-or-later

use crate::manifest::{Manifest, Work, gib};
use std::collections::BTreeMap;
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

pub(crate) fn burned(work: &Work, n: u32) -> bool {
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
    // delete only what the archive really holds: 7z reads the exclude list as wildcards,
    // and files may have been added or changed since `ba encrypt`
    let mut doomed = Vec::new();
    for p in &targets {
        if fs::symlink_metadata(p).is_ok() {
            doomed_files(p, &rel_of(&m.root, p), &m.exclude, &mut doomed)
                .map_err(|e| format!("{}: {e}", p.display()))?;
        }
    }
    let archive = work.archive(n);
    if !doomed.is_empty() {
        let have = archived(work, n, &m.root)?;
        // same size is not enough: a file edited in place since `ba encrypt` keeps its size
        let lost: Vec<&str> = doomed
            .iter()
            .filter(|(r, b)| match have.get(r) {
                Some((size, _)) if size != b => true,
                Some((_, Some(crc))) => crc32(&m.root.join(r)).ok() != Some(*crc),
                Some((_, None)) => *b != 0, // 7z stores no CRC only for empty files
                None => true,
            })
            .map(|(r, _)| r.as_str())
            .collect();
        if !lost.is_empty() {
            return Err(format!(
                "{} files are not in {} or differ from it, nothing deleted: {}",
                lost.len(),
                archive.display(),
                lost[..lost.len().min(10)].join(", ")
            ));
        }
    }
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

fn excluded(r: &str, exclude: &[String]) -> bool {
    exclude
        .iter()
        .any(|e| e == r || r.starts_with(&format!("{e}/")))
}

/// Every non-folder entry `remove_except` would delete, as (path relative to the root, size).
fn doomed_files(
    p: &Path,
    rel: &str,
    exclude: &[String],
    out: &mut Vec<(String, u64)>,
) -> std::io::Result<()> {
    if excluded(rel, exclude) {
        return Ok(());
    }
    let meta = fs::symlink_metadata(p)?;
    if !meta.is_dir() {
        out.push((rel.to_string(), meta.len()));
        return Ok(());
    }
    for e in fs::read_dir(p)? {
        let e = e?;
        let child = format!("{rel}/{}", e.file_name().to_string_lossy());
        doomed_files(&e.path(), &child, exclude, out)?;
    }
    Ok(())
}

const CRC_TABLE: [u32; 256] = {
    let mut t = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            k += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
};

/// CRC-32 (IEEE) of a file, the checksum 7z stores for every file.
fn crc32(p: &Path) -> std::io::Result<u32> {
    use std::io::Read;
    let mut f = fs::File::open(p)?;
    let mut buf = vec![0u8; 1 << 20];
    let mut c = !0u32;
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            return Ok(!c);
        }
        for &b in &buf[..n] {
            c = CRC_TABLE[((c ^ u32::from(b)) & 0xFF) as usize] ^ (c >> 8);
        }
    }
}

/// Path -> (size, CRC) of every entry in the archive of disc `n`, listed with its stored password.
fn archived(
    work: &Work,
    n: u32,
    root: &Path,
) -> Result<BTreeMap<String, (u64, Option<u32>)>, String> {
    let archive = work.archive(n);
    if !archive.exists() {
        return Err(format!(
            "{} is gone, cannot check what is archived; nothing deleted",
            archive.display()
        ));
    }
    let pw = crate::encrypt::read_passwords(&work.passwords())
        .remove(&n)
        .ok_or(format!(
            "no password for disc {n:02} in {}",
            work.passwords().display()
        ))?;
    let text = crate::encrypt::sevenzip(
        &["l".into(), "-slt".into(), archive.display().to_string()],
        root,
        &format!("{pw}\n"),
    )?;
    // the entries follow the "----------" line; above it is the archive itself
    let body = text.split_once("\n----------\n").map_or("", |(_, b)| b);
    let mut have = BTreeMap::new();
    let mut path = None;
    for l in body.lines() {
        if let Some(p) = l.strip_prefix("Path = ") {
            path = Some(p.to_string());
            have.insert(p.to_string(), (u64::MAX, None));
        } else if let Some(e) = path.as_ref().and_then(|p| have.get_mut(p)) {
            if let Some(size) = l.strip_prefix("Size = ") {
                e.0 = size.trim().parse().unwrap_or(u64::MAX);
            } else if let Some(crc) = l.strip_prefix("CRC = ") {
                e.1 = u32::from_str_radix(crc.trim(), 16).ok();
            }
        }
    }
    Ok(have)
}

/// Deletes a folder tree but keeps excluded paths: they were never archived, so they are on no disc.
fn remove_except(p: &Path, rel: &str, exclude: &[String]) -> std::io::Result<()> {
    let hit = |r: &str| excluded(r, exclude);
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
        if !crate::par2::which("7z") {
            eprintln!("7z not installed, skipping");
            return;
        }
        let w = Work::new(&t.path().join("work"));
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
        crate::encrypt::encrypt(&w, &m, None).unwrap();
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

    /// A real encrypted disc 1 of `root/b`, burned according to the ledger.
    fn burned_disc(t: &Path, exclude: Vec<String>) -> Option<(Work, Manifest)> {
        if !crate::par2::which("7z") {
            eprintln!("7z not installed, skipping");
            return None;
        }
        let w = Work::new(&t.join("work"));
        let m = Manifest {
            root: t.join("root"),
            exclude,
            discs: vec![Disc {
                disc: 1,
                bytes: 1,
                items: vec![Item {
                    rel: "b".into(),
                    bytes: 1,
                }],
            }],
        };
        crate::encrypt::encrypt(&w, &m, None).unwrap();
        record_burn(&w, 1).unwrap();
        Some((w, m))
    }

    #[test]
    fn keeps_files_that_7z_excluded_by_a_wildcard() {
        let t = tempfile::tempdir().unwrap();
        let b = t.path().join("root/b");
        fs::create_dir_all(&b).unwrap();
        fs::write(b.join("x.tmp"), b"never archived").unwrap();
        fs::write(b.join("y"), b"archived").unwrap();
        let Some((w, m)) = burned_disc(t.path(), vec!["b/*.tmp".into()]) else {
            return;
        };
        let _ = prune(&w, &m, 1, true);
        assert!(
            b.join("x.tmp").exists(),
            "7z left it out, so it is on no disc"
        );
    }

    #[test]
    fn keeps_files_added_after_the_archive_was_made() {
        let t = tempfile::tempdir().unwrap();
        let b = t.path().join("root/b");
        fs::create_dir_all(&b).unwrap();
        fs::write(b.join("y"), b"archived").unwrap();
        let Some((w, m)) = burned_disc(t.path(), vec![]) else {
            return;
        };
        fs::write(b.join("new"), b"added after encrypt").unwrap();
        fs::write(b.join("y"), b"changed after encrypt").unwrap();
        assert!(prune(&w, &m, 1, true).is_err());
        assert!(b.join("new").exists());
        assert_eq!(fs::read(b.join("y")).unwrap(), b"changed after encrypt");
    }

    #[test]
    fn keeps_files_changed_after_the_archive_was_made_at_the_same_size() {
        let t = tempfile::tempdir().unwrap();
        let b = t.path().join("root/b");
        fs::create_dir_all(&b).unwrap();
        fs::write(b.join("y"), b"archived").unwrap();
        let Some((w, m)) = burned_disc(t.path(), vec![]) else {
            return;
        };
        fs::write(b.join("y"), b"ARCHIVED").unwrap();
        assert!(prune(&w, &m, 1, true).is_err());
        assert_eq!(fs::read(b.join("y")).unwrap(), b"ARCHIVED");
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
