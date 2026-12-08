// Project: disc-burner
// File: src/pack.rs
// Description: Splits source folders into units that fit a disc and packs them onto discs (first-fit decreasing).
// Author: Jan Alexandr Kopřiva
// License: AGPL-3.0-or-later

use crate::manifest::{BDR_RAW, Disc, Item, Manifest};
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

/// Bytes of a file or folder; symlinks are not followed and not counted, excluded paths are skipped.
fn size(p: &Path, rel: &str, exclude: &BTreeSet<String>) -> u64 {
    if is_excluded(rel, exclude) {
        return 0;
    }
    let Ok(meta) = fs::symlink_metadata(p) else {
        return 0;
    };
    if meta.file_type().is_symlink() {
        0
    } else if meta.is_file() {
        meta.len()
    } else if meta.is_dir() {
        children(p)
            .iter()
            .map(|(name, c)| size(c, &format!("{rel}/{name}"), exclude))
            .sum()
    } else {
        0
    }
}

fn is_excluded(rel: &str, exclude: &BTreeSet<String>) -> bool {
    exclude.contains(rel) || exclude.iter().any(|e| rel.starts_with(&format!("{e}/")))
}

fn children(p: &Path) -> Vec<(String, std::path::PathBuf)> {
    let mut v: Vec<_> = fs::read_dir(p)
        .map(|rd| {
            rd.filter_map(Result::ok)
                .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

/// A folder larger than `cap` is split into its children, recursively; a single file stays whole.
pub fn units(p: &Path, rel: &str, cap: u64, exclude: &BTreeSet<String>) -> Vec<Item> {
    let b = size(p, rel, exclude);
    if b == 0 {
        return vec![];
    }
    if b <= cap || !p.is_dir() {
        return vec![Item {
            rel: rel.to_string(),
            bytes: b,
        }];
    }
    children(p)
        .into_iter()
        .flat_map(|(name, c)| units(&c, &format!("{rel}/{name}"), cap, exclude))
        .collect()
}

/// Whether `bytes` of archive plus its par2 pass the check of `ba archive` on a blank BD-R.
fn fits_bdr(bytes: u64) -> bool {
    let par2 = bytes / 100 * u64::from(crate::par2::REDUNDANCY) + (16 << 20); // + packet headers
    crate::media::needed(bytes + par2) <= BDR_RAW
}

/// First-fit decreasing. Items larger than `cap` (single files) get a disc of their own
/// as long as they fit a blank BD-R. Discs are numbered from `start`, fullest first.
pub fn pack(items: Vec<Item>, cap: u64, start: u32) -> Result<Vec<Disc>, String> {
    let mut ordered = items;
    ordered.sort_by(|a, b| b.bytes.cmp(&a.bytes).then(a.rel.cmp(&b.rel)));
    let mut discs: Vec<Disc> = Vec::new();
    for it in ordered {
        if !fits_bdr(it.bytes) {
            return Err(format!(
                "{} ({} bytes) does not fit on a BD-R with its par2",
                it.rel, it.bytes
            ));
        }
        let slot = if it.bytes <= cap {
            discs.iter_mut().find(|d| d.bytes + it.bytes <= cap)
        } else {
            None
        };
        match slot {
            Some(d) => {
                d.bytes += it.bytes;
                d.items.push(it);
            }
            None => discs.push(Disc {
                disc: 0,
                bytes: it.bytes,
                items: vec![it],
            }),
        }
    }
    discs.sort_by_key(|d| std::cmp::Reverse(d.bytes));
    for (i, d) in discs.iter_mut().enumerate() {
        d.disc = start + i as u32;
        d.items
            .sort_by(|a, b| b.bytes.cmp(&a.bytes).then(a.rel.cmp(&b.rel)));
    }
    Ok(discs)
}

/// Parses `20G`, `500M`, `23GiB` or plain bytes. G and M are decimal, GiB and MiB binary.
pub fn parse_size(s: &str) -> Result<u64, String> {
    let t = s.trim();
    let split = t
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(t.len());
    let (num, unit) = t.split_at(split);
    let n: f64 = num.parse().map_err(|_| format!("bad size: {s}"))?;
    let mult = match unit.trim().to_ascii_lowercase().as_str() {
        "" | "b" => 1.0,
        "k" | "kb" => 1e3,
        "m" | "mb" => 1e6,
        "g" | "gb" => 1e9,
        "kib" => 1024.0,
        "mib" => 1024.0 * 1024.0,
        "gib" => 1024.0 * 1024.0 * 1024.0,
        _ => return Err(format!("bad size unit: {s}")),
    };
    Ok((n * mult) as u64)
}

/// Builds or extends a manifest. With an existing manifest (`append`), items whose path is
/// already on a disc are skipped and numbering continues after the last disc.
pub fn plan(
    root: &Path,
    sources: &[String],
    cap: u64,
    exclude: Vec<String>,
    existing: Option<Manifest>,
) -> Result<Manifest, String> {
    if !fits_bdr(cap) {
        return Err(format!(
            "--cap {cap} bytes leaves no room for par2 on a BD-R; use at most 21G"
        ));
    }
    let root = fs::canonicalize(root).map_err(|e| format!("{}: {e}", root.display()))?;
    let ex: BTreeSet<String> = exclude.iter().cloned().collect();
    let mut items = Vec::new();
    for s in sources {
        let p = fs::canonicalize(s).map_err(|e| format!("{s}: {e}"))?;
        let rel = p
            .strip_prefix(&root)
            .map_err(|_| format!("{s} is not inside the root {}", root.display()))?;
        let rel = rel.to_string_lossy().replace('\\', "/");
        if rel.is_empty() {
            return Err(format!("{s} is the root itself; pass folders inside it"));
        }
        items.extend(units(&p, &rel, cap, &ex));
    }
    let (start, mut discs, exclude) = match existing {
        Some(m) => {
            if m.root != root {
                return Err(format!(
                    "the work folder belongs to root {}, not {}",
                    m.root.display(),
                    root.display()
                ));
            }
            let done: BTreeSet<&str> = m
                .discs
                .iter()
                .flat_map(|d| d.items.iter().map(|i| i.rel.as_str()))
                .collect();
            items.retain(|i| {
                !done.contains(i.rel.as_str())
                    && !done.iter().any(|d| i.rel.starts_with(&format!("{d}/")))
            });
            let start = m.discs.iter().map(|d| d.disc).max().unwrap_or(0) + 1;
            let mut all_ex = m.exclude.clone();
            all_ex.extend(exclude);
            all_ex.sort();
            all_ex.dedup();
            (start, m.discs, all_ex)
        }
        None => (1, vec![], exclude),
    };
    if items.is_empty() {
        return Err("nothing new to pack".into());
    }
    discs.extend(pack(items, cap, start)?);
    Ok(Manifest {
        root,
        exclude,
        discs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn it(rel: &str, bytes: u64) -> Item {
        Item {
            rel: rel.into(),
            bytes,
        }
    }

    #[test]
    fn first_fit_decreasing_fills_discs() {
        let d = pack(
            vec![it("a", 6), it("b", 5), it("c", 4), it("d", 3), it("e", 2)],
            10,
            1,
        )
        .unwrap();
        assert_eq!(d.len(), 2);
        assert_eq!(d[0].bytes, 10);
        assert_eq!(d[1].bytes, 10);
        assert_eq!(d[0].disc, 1);
        assert_eq!(d[1].disc, 2);
        let names: Vec<_> = d[0].items.iter().map(|i| i.rel.as_str()).collect();
        assert_eq!(names, ["a", "c"]);
    }

    #[test]
    fn oversize_file_gets_its_own_disc_but_must_fit_a_bdr() {
        let d = pack(vec![it("big", 15), it("s", 3)], 10, 7).unwrap();
        assert_eq!(d.iter().map(|d| d.bytes).collect::<Vec<_>>(), [15, 3]);
        assert_eq!(d[0].disc, 7);
        assert!(pack(vec![it("huge", BDR_RAW + 1)], 10, 1).is_err());
    }

    #[test]
    fn refuses_what_cannot_be_burned_with_its_par2() {
        // the archive plus 10 % par2 must still fit a blank BD-R at `ba archive`
        assert!(pack(vec![it("big", BDR_RAW - 1)], 10, 1).is_err());
        let t = tempfile::tempdir().unwrap();
        fs::create_dir_all(t.path().join("a")).unwrap();
        fs::write(t.path().join("a/f"), b"x").unwrap();
        let src = t.path().join("a").to_string_lossy().into_owned();
        assert!(plan(t.path(), &[src], BDR_RAW, vec![], None).is_err());
    }

    #[test]
    fn sizes() {
        assert_eq!(parse_size("20G").unwrap(), 20_000_000_000);
        assert_eq!(parse_size("1.5M").unwrap(), 1_500_000);
        assert_eq!(parse_size("2GiB").unwrap(), 2 << 30);
        assert_eq!(parse_size("123").unwrap(), 123);
        assert!(parse_size("5X").is_err());
    }

    #[test]
    fn splits_folders_over_the_cap_skips_excluded_and_symlinks() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        fs::create_dir_all(root.join("src/a")).unwrap();
        fs::create_dir_all(root.join("src/b")).unwrap();
        fs::write(root.join("src/a/x"), vec![0u8; 600]).unwrap();
        fs::write(root.join("src/b/y"), vec![0u8; 500]).unwrap();
        fs::write(root.join("src/b/skip"), vec![0u8; 400]).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("src/a/x"), root.join("src/link")).unwrap();
        let ex: BTreeSet<String> = ["src/b/skip".to_string()].into();
        let u = units(&root.join("src"), "src", 1000, &ex);
        assert_eq!(u, vec![it("src/a", 600), it("src/b", 500)]);
        let whole = units(&root.join("src"), "src", 5000, &ex);
        assert_eq!(whole, vec![it("src", 1100)]);
    }

    #[test]
    fn append_skips_what_is_already_planned_and_continues_numbering() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        for n in ["a", "b", "c"] {
            fs::create_dir_all(root.join(n)).unwrap();
            fs::write(root.join(n).join("f"), vec![0u8; 100]).unwrap();
        }
        let src = |n: &str| root.join(n).to_string_lossy().into_owned();
        let m1 = plan(root, &[src("a"), src("b")], 150, vec![], None).unwrap();
        assert_eq!(m1.discs.len(), 2);
        let m2 = plan(root, &[src("a"), src("b"), src("c")], 150, vec![], Some(m1)).unwrap();
        assert_eq!(m2.discs.len(), 3);
        assert_eq!(m2.discs[2].disc, 3);
        assert_eq!(m2.discs[2].items[0].rel, "c");
        assert!(plan(root, &[src("a")], 150, vec![], Some(m2)).is_err());
    }
}
