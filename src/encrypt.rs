// Project: disc-burner
// File: src/encrypt.rs
// Description: One AES-256 7z archive per disc, with encrypted headers and a random password kept in a 0600 file.
// Author: Jan Alexandr Kopřiva
// License: AGPL-3.0-or-later

use crate::manifest::{Disc, Manifest, Work};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

const ALPHABET: &[u8] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789!#%()*+-=?@_";

/// 24 characters from the OS random source, without modulo bias.
pub fn password() -> Result<String, String> {
    let mut out = String::new();
    let limit = 256 - (256 % ALPHABET.len());
    while out.len() < 24 {
        let mut b = [0u8; 32];
        getrandom::fill(&mut b).map_err(|e| e.to_string())?;
        for x in b {
            if (x as usize) < limit && out.len() < 24 {
                out.push(ALPHABET[x as usize % ALPHABET.len()] as char);
            }
        }
    }
    Ok(out)
}

/// `DISC_NN=password` lines.
pub fn read_passwords(path: &Path) -> BTreeMap<u32, String> {
    fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let (k, v) = l.split_once('=')?;
            Some((k.strip_prefix("DISC_")?.parse().ok()?, v.to_string()))
        })
        .collect()
}

/// Adds a password for each disc that has none yet. The file is created with mode 0600
/// and passwords are never printed.
fn ensure_passwords(work: &Work, discs: &[&Disc]) -> Result<BTreeMap<u32, String>, String> {
    let path = work.passwords();
    let mut known = read_passwords(&path);
    let mut new = String::new();
    for d in discs {
        if let std::collections::btree_map::Entry::Vacant(e) = known.entry(d.disc) {
            let pw = password()?;
            new += &format!("DISC_{:02}={pw}\n", d.disc);
            e.insert(pw);
        }
    }
    if !new.is_empty() {
        let mut opts = fs::OpenOptions::new();
        opts.create(true).append(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
        let mut f = opts
            .open(&path)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        // mode() applies only on create; an existing file may have been left readable by others
        #[cfg(unix)]
        f.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o600))
            .map_err(|e| format!("{}: {e}", path.display()))?;
        f.write_all(new.as_bytes())
            .and_then(|_| f.sync_all())
            .map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(known)
}

/// Runs 7z with the password on stdin (never on the command line, where `ps` would show it).
pub(crate) fn sevenzip(args: &[String], cwd: &Path, stdin: &str) -> Result<String, String> {
    let mut child = Command::new("7z")
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot start 7z: {e}"))?;
    child
        .stdin
        .take()
        .ok_or("7z stdin")?
        .write_all(stdin.as_bytes())
        .map_err(|e| e.to_string())?;
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    if out.status.success() {
        Ok(text)
    } else {
        let tail: Vec<&str> = text.lines().rev().take(4).collect();
        Err(format!(
            "7z exited with {}: {}",
            out.status,
            tail.into_iter().rev().collect::<Vec<_>>().join(" | ")
        ))
    }
}

/// Archives every selected disc, then tests each archive with its password.
pub fn encrypt(work: &Work, m: &Manifest, only: Option<&[u32]>) -> Result<(), String> {
    let mut discs = Vec::new();
    for d in work.select(m, only)? {
        let out = work.archive(d.disc);
        // a new archive would no longer match its par2 files, or the disc already burned from it
        if out.exists() {
            println!(
                "disc {:02}: {} already there (delete it to encrypt again)",
                d.disc,
                out.display()
            );
        } else if crate::prune::burned(work, d.disc) {
            // prune checks the originals against the archive on disk, so it must be the burned one
            println!(
                "disc {:02}: already burned according to {}, not encrypting again",
                d.disc,
                work.ledger().display()
            );
        } else {
            discs.push(d);
        }
    }
    let enc = work.enc();
    fs::create_dir_all(&enc).map_err(|e| format!("{}: {e}", enc.display()))?;
    // only for archives made now: a new password for an existing one would not open it
    let pws = ensure_passwords(work, &discs)?;
    let exclude = enc.join("exclude.txt");
    fs::write(&exclude, m.exclude.join("\n") + "\n").map_err(|e| e.to_string())?;
    for d in discs {
        let out = work.archive(d.disc);
        let part = out.with_extension("7z.part");
        let _ = fs::remove_file(&part);
        let list = enc.join(format!("disc_{:02}.list", d.disc));
        let rels: Vec<&str> = d.items.iter().map(|i| i.rel.as_str()).collect();
        fs::write(&list, rels.join("\n") + "\n").map_err(|e| e.to_string())?;
        eprintln!(
            "disc {:02}: encrypting {} items ({:.2} GiB)",
            d.disc,
            rels.len(),
            crate::manifest::gib(d.bytes)
        );
        let pw = &pws[&d.disc];
        let mut args = vec![
            "a".to_string(),
            "-t7z".into(),
            "-mx=0".into(),
            "-mhe=on".into(),
            "-p".into(),
            "-y".into(),
            "-scsUTF-8".into(),
            part.display().to_string(),
            format!("@{}", list.display()),
        ];
        if !m.exclude.is_empty() {
            args.push(format!("-x@{}", exclude.display()));
        }
        sevenzip(&args, &m.root, &format!("{pw}\n{pw}\n"))?;
        // the archive must open with the password we stored, otherwise it is useless
        let tested = sevenzip(
            &["t".into(), part.display().to_string()],
            &m.root,
            &format!("{pw}\n"),
        )?;
        if !tested.contains("Everything is Ok") {
            return Err(format!("disc {:02}: archive test did not pass", d.disc));
        }
        fs::rename(&part, &out).map_err(|e| format!("{}: {e}", out.display()))?;
        eprintln!("disc {:02}: {} ok", d.disc, out.display());
    }
    eprintln!(
        "passwords: {} (mode 0600; move them to your password manager)",
        work.passwords().display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords_are_24_chars_from_the_alphabet_and_differ() {
        let a = password().unwrap();
        let b = password().unwrap();
        assert_eq!(a.len(), 24);
        assert!(a.bytes().all(|c| ALPHABET.contains(&c)));
        assert_ne!(a, b);
    }

    #[test]
    fn archives_open_with_the_stored_password_and_skip_excluded_files() {
        if !crate::par2::which("7z") {
            eprintln!("7z not installed, skipping");
            return;
        }
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("root");
        fs::create_dir_all(root.join("a")).unwrap();
        fs::write(root.join("a/keep.txt"), b"kept").unwrap();
        fs::write(root.join("a/skip.txt"), b"left out").unwrap();
        let w = Work::new(&t.path().join("work"));
        let m = Manifest {
            root: root.clone(),
            exclude: vec!["a/skip.txt".into()],
            discs: vec![Disc {
                disc: 1,
                bytes: 4,
                items: vec![crate::manifest::Item {
                    rel: "a".into(),
                    bytes: 4,
                }],
            }],
        };
        encrypt(&w, &m, None).unwrap();
        let pw = read_passwords(&w.passwords())[&1].clone();
        let list = sevenzip(
            &[
                "l".into(),
                "-slt".into(),
                w.archive(1).display().to_string(),
            ],
            &root,
            &format!("{pw}\n"),
        )
        .unwrap();
        assert!(list.contains("a/keep.txt"));
        assert!(!list.contains("skip.txt"));
        assert!(
            sevenzip(
                &["t".into(), w.archive(1).display().to_string()],
                &root,
                "wrong\n"
            )
            .is_err()
        );
    }

    #[test]
    fn running_again_keeps_an_existing_archive_and_its_par2() {
        if !crate::par2::which("7z") || !crate::par2::which("par2") {
            eprintln!("7z or par2 not installed, skipping");
            return;
        }
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("root");
        fs::create_dir_all(root.join("a")).unwrap();
        fs::write(root.join("a/f"), b"first").unwrap();
        let w = Work::new(&t.path().join("work"));
        let m = Manifest {
            root: root.clone(),
            exclude: vec![],
            discs: vec![Disc {
                disc: 1,
                bytes: 5,
                items: vec![crate::manifest::Item {
                    rel: "a".into(),
                    bytes: 5,
                }],
            }],
        };
        encrypt(&w, &m, None).unwrap();
        let idx = crate::par2::create(&w.archive(1)).unwrap();
        fs::write(root.join("a/f"), b"second").unwrap();
        encrypt(&w, &m, None).unwrap();
        assert!(
            crate::par2::verify(&idx).unwrap(),
            "par2 must still match the archive that will be burned"
        );
    }

    fn one_disc(t: &Path) -> (Work, Manifest) {
        let root = t.join("root");
        fs::create_dir_all(root.join("a")).unwrap();
        fs::write(root.join("a/f"), b"first").unwrap();
        let m = Manifest {
            root,
            exclude: vec![],
            discs: vec![Disc {
                disc: 1,
                bytes: 5,
                items: vec![crate::manifest::Item {
                    rel: "a".into(),
                    bytes: 5,
                }],
            }],
        };
        (Work::new(&t.join("work")), m)
    }

    #[test]
    fn no_new_password_for_an_archive_that_already_exists() {
        if !crate::par2::which("7z") {
            eprintln!("7z not installed, skipping");
            return;
        }
        let t = tempfile::tempdir().unwrap();
        let (w, m) = one_disc(t.path());
        encrypt(&w, &m, None).unwrap();
        // the user moved the passwords to a password manager, as the tool tells them to
        fs::remove_file(w.passwords()).unwrap();
        encrypt(&w, &m, None).unwrap();
        assert!(
            !read_passwords(&w.passwords()).contains_key(&1),
            "a fresh password would not open the existing disc_01.7z"
        );
    }

    #[test]
    fn a_burned_disc_is_not_encrypted_again() {
        if !crate::par2::which("7z") {
            eprintln!("7z not installed, skipping");
            return;
        }
        let t = tempfile::tempdir().unwrap();
        let (w, m) = one_disc(t.path());
        encrypt(&w, &m, None).unwrap();
        crate::prune::record_burn(&w, 1).unwrap();
        // archive deleted after the burn, a file added: a new archive would not match the disc,
        // yet prune would trust it and delete the new file
        fs::remove_file(w.archive(1)).unwrap();
        fs::write(m.root.join("a/new"), b"only on disk").unwrap();
        let _ = encrypt(&w, &m, None);
        assert!(!w.archive(1).exists());
    }

    #[cfg(unix)]
    #[test]
    fn existing_readable_password_file_is_tightened_to_0600() {
        use std::os::unix::fs::PermissionsExt;
        let t = tempfile::tempdir().unwrap();
        let w = Work::new(t.path());
        fs::create_dir_all(&w.dir).unwrap();
        fs::write(w.passwords(), "").unwrap();
        fs::set_permissions(w.passwords(), fs::Permissions::from_mode(0o644)).unwrap();
        let d = Disc {
            disc: 1,
            bytes: 1,
            items: vec![],
        };
        ensure_passwords(&w, &[&d]).unwrap();
        let mode = fs::metadata(w.passwords()).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn password_file_round_trip_keeps_existing_entries() {
        let t = tempfile::tempdir().unwrap();
        let w = Work::new(t.path());
        let d = |n| Disc {
            disc: n,
            bytes: 1,
            items: vec![],
        };
        let (d1, d2) = (d(1), d(2));
        let first = ensure_passwords(&w, &[&d1]).unwrap();
        let both = ensure_passwords(&w, &[&d1, &d2]).unwrap();
        assert_eq!(first[&1], both[&1]);
        assert_eq!(read_passwords(&w.passwords()).len(), 2);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(w.passwords()).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }
}
