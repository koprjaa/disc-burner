// Project: disc-burner
// File: src/main.rs
// Description: Burns BD-R/DVD discs on Linux with xorriso and verifies every burn; prepares encrypted archive discs.
// Author: Jan Alexandr Kopřiva
// License: AGPL-3.0-or-later

mod encrypt;
mod label;
mod manifest;
mod media;
mod pack;
mod par2;
mod print;
mod prune;

use manifest::Work;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

const HELP: &str = "ba: burn discs with xorriso and verify them

  ba info                          disc in the drive, its contents and speeds
  ba data <path>... [--label L]    burn files/folders and verify (compares contents)
  ba iso <image.iso>               burn a finished image and verify (read-back)
  ba makeiso <path>... -o <out.iso> [--label L]   only create an image and verify it
  ba verify <path>... | <image.iso>                verify an already burned disc
  ba copy <out.iso>                read the disc into an image
  ba unpack <image.iso> <dest>     extract an image
  ba erase                         blank a rewritable (RW) disc

Encrypted archive discs (state in --work, default ./ba-work):
  ba pack <folder>... --root R [--cap 20G] [--exclude-file F] [--append]
                                   split folders onto discs, write MANIFEST.json/.md
  ba encrypt [--disc N,M]          one AES-256 7z per disc (skips existing), passwords in passwords.env (0600)
  ba par2 [--disc N,M]             add 10 % recovery data to each archive
  ba par2 verify|repair <file.7z> | --dir <mounted disc>
  ba archive N                     check the disc is blank and big enough, burn disc N, verify, log it
  ba label [--disc N] --font F.ttf [--date D] [--source S] [--dpi 600]
                                   ring-shaped print label per disc (labels/label_NN.png)
  ba print N... [--printer ipp://host/ipp/print] [--ring 22-116]
                                   mask to the printable ring and preview; with --printer, print over IPP
  ba prune N [--yes]               after a verified burn: list, then delete the originals of disc N
  ba doctor                        which external tools are missing

Options: --dev /dev/sr0 (or BA_DEV), --speed 4 (multiplier, default 4), --notify CMD (runs CMD \"message\")
File system: ISO 9660 level 3 + Rock Ridge + Joliet (files over 4 GiB work).
Use a file as the drive for testing: --dev stdio:/path/test.iso";

struct Opts {
    dev: String,
    speed: String,
    label: Option<String>,
    out: Option<PathBuf>,
    args: Vec<String>,
    /// `--key value` options of the archive commands.
    kv: BTreeMap<String, String>,
    flags: BTreeSet<String>,
}

const VALUED: &[&str] = &[
    "--work",
    "--root",
    "--cap",
    "--exclude-file",
    "--disc",
    "--dir",
    "--font",
    "--date",
    "--source",
    "--dpi",
    "--printer",
    "--ring",
    "--notify",
];
const FLAGS: &[&str] = &["--append", "--yes"];

fn parse(mut raw: impl Iterator<Item = String>) -> Result<Opts, String> {
    let mut o = Opts {
        dev: std::env::var("BA_DEV").unwrap_or_else(|_| "/dev/sr0".into()),
        speed: "4".into(),
        label: None,
        out: None,
        args: vec![],
        kv: BTreeMap::new(),
        flags: BTreeSet::new(),
    };
    while let Some(a) = raw.next() {
        let mut val = || raw.next().ok_or(format!("{a} needs a value"));
        match a.as_str() {
            "--dev" => o.dev = val()?,
            "--speed" => o.speed = val()?,
            "--label" => o.label = Some(val()?),
            "-o" => o.out = Some(val()?.into()),
            k if VALUED.contains(&k) => {
                let v = val()?;
                o.kv.insert(k.to_string(), v);
            }
            f if FLAGS.contains(&f) => {
                o.flags.insert(f.to_string());
            }
            f if f.starts_with("--") => return Err(format!("unknown option {f}")),
            _ => o.args.push(a),
        }
    }
    Ok(o)
}

impl Opts {
    fn work(&self) -> Work {
        // absolute, because 7z runs from the archive root
        let dir = Path::new(self.kv.get("--work").map_or("ba-work", String::as_str));
        Work::new(&std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf()))
    }
    fn discs(&self) -> Result<Option<Vec<u32>>, String> {
        self.kv
            .get("--disc")
            .map(|s| {
                s.split(',')
                    .map(|n| {
                        n.trim()
                            .parse()
                            .map_err(|_| format!("bad disc number: {n}"))
                    })
                    .collect()
            })
            .transpose()
    }
    fn notify(&self, msg: &str) {
        eprintln!("{msg}");
        if let Some(cmd) = self.kv.get("--notify") {
            // the message is passed as $1, never spliced into the shell text
            let _ = Command::new("sh")
                .arg("-c")
                .arg(format!("{cmd} \"$1\""))
                .arg("ba")
                .arg(msg)
                .status();
        }
    }
}

fn xorriso(args: &[String]) -> Result<(), String> {
    eprintln!("> xorriso {}", args.join(" "));
    // -return_with SORRY: a -compare_r difference or a write error gives a non-zero exit code, not just a message
    let st = Command::new("xorriso")
        .args(["-return_with", "SORRY", "32"])
        .args(args)
        .status()
        .map_err(|e| format!("cannot start xorriso: {e}"))?;
    if st.success() {
        Ok(())
    } else {
        Err(format!("xorriso exited with {st}"))
    }
}

fn s(x: &str) -> String {
    x.to_string()
}

/// xorriso reads a bare number as a multiple of the loaded medium's unit (BD and DVD), so it passes through unchanged.
/// Appending "bd" also on DVD made --speed 2 on DVD-R burn at about 6.5x (checked against man xorriso).
fn speed_arg(speed: &str) -> String {
    speed.into()
}

/// The ISO 9660 volume id is limited to 32 BYTES; uppercase before truncating (ß -> SS makes the string longer).
fn volid(name: &str) -> String {
    let mut out = String::new();
    for c in name.to_uppercase().chars() {
        if out.len() + c.len_utf8() > 32 {
            break;
        }
        out.push(c);
    }
    out
}

fn targets(paths: &[String]) -> Result<Vec<(String, String)>, String> {
    paths
        .iter()
        .map(|p| {
            let src = std::fs::canonicalize(p).map_err(|e| format!("{p}: {e}"))?;
            let name = src
                .file_name()
                .ok_or(format!("{p}: has no file name"))?
                .to_string_lossy()
                .into_owned();
            Ok((src.to_string_lossy().into_owned(), format!("/{name}")))
        })
        .collect::<Result<Vec<_>, String>>()
        .and_then(|t| {
            // two sources with the same name would merge on the disc; BD-R is write-once, so refuse up front
            let mut seen = std::collections::BTreeSet::new();
            match t.iter().find(|(_, d)| !seen.insert(d.clone())) {
                Some((_, d)) => Err(format!(
                    "two sources map to the same target {d}: rename one of them"
                )),
                None => Ok(t),
            }
        })
}

fn compare_args(t: &[(String, String)]) -> Vec<String> {
    t.iter()
        .flat_map(|(src, dst)| [s("-compare_r"), src.clone(), dst.clone()])
        .collect()
}

fn burn_data(o: &Opts, dev: &str) -> Result<(), String> {
    if o.args.is_empty() {
        return Err("nothing to burn".into());
    }
    let t = targets(&o.args)?;
    let label = volid(
        o.label
            .as_deref()
            .unwrap_or_else(|| t[0].1.trim_start_matches('/')),
    );
    let mut a = vec![s("-outdev"), s(dev)];
    if !dev.starts_with("stdio:") {
        a.extend([s("-speed"), speed_arg(&o.speed)]);
    }
    a.extend([
        s("-volid"),
        label,
        s("-compliance"),
        s("iso_9660_level=3"),
        s("-rockridge"),
        s("on"),
        s("-joliet"),
        s("on"),
        s("-file_size_limit"),
        s("off"),
        s("--"),
    ]);
    for (src, dst) in &t {
        a.extend([s("-map"), src.clone(), dst.clone()]);
    }
    a.push(s("-commit"));
    xorriso(&a)?;
    eprintln!("verifying disc contents against the source...");
    verify_tree(dev, &t)
}

fn verify_tree(dev: &str, t: &[(String, String)]) -> Result<(), String> {
    let mut a = vec![s("-indev"), s(dev)];
    a.extend(compare_args(t));
    eprintln!("> xorriso {}", a.join(" "));
    // xorriso returns 0 even when -compare_r finds a difference (checked 2026-11-04), so its output decides
    let out = Command::new("xorriso")
        .args(&a)
        .output()
        .map_err(|e| format!("cannot start xorriso: {e}"))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    eprint!("{text}");
    if !out.status.success() {
        return Err(format!("xorriso exited with {}", out.status));
    }
    verdict(&text, t.len())?;
    eprintln!("VERIFIED: disc contents match the source");
    Ok(())
}

/// Decides from xorriso's output whether the disc is verified. `sources` = number of -compare_r in one run.
fn verdict(text: &str, sources: usize) -> Result<(), String> {
    let real = real_diffs(text);
    // fail closed: "Differences detected" without a single recognised line = unknown output format, not success
    if text.contains("Differences detected") && tagged(text) == 0 {
        return Err("xorriso reports differences but the output is not recognised: not treating it as verified".into());
    }
    if real > 0 {
        return Err(format!(
            "DISC CONTENTS DIFFER FROM THE SOURCE, {real} differences (see output above)"
        ));
    }
    // each -compare_r ends with one summary line (xorriso opts_a_c.c); a "match" for one source
    // must not hide "Comparison failed due to error." for another
    let summaries = text
        .lines()
        .filter(|l| l.contains("match as far as expectable") || l.contains("Differences detected"))
        .count();
    if summaries != sources {
        return Err(format!(
            "xorriso confirmed the comparison for only {summaries} of {sources} sources, result unknown"
        ));
    }
    Ok(())
}

/// A difference line: "<type> '<path>' (DISK) : <what> : ...". ctime/atime change on copy and rename by themselves, contents do not.
fn real_diffs(text: &str) -> usize {
    text.lines()
        .filter_map(|l| {
            l.split_once("(DISK) : ")
                .or_else(|| l.split_once("(ISO) : "))
                .map(|(_, what)| what)
        })
        .filter(|what| !what.starts_with("st_ctime") && !what.starts_with("st_atime")) // only the field after the tag, not the path
        .count()
}

fn tagged(text: &str) -> usize {
    text.lines()
        .filter(|l| l.contains("(DISK) : ") || l.contains("(ISO) : "))
        .count()
}

/// Read-back: the first len(image) bytes of the device must match the image.
fn verify_image(dev: &str, image: &Path) -> Result<(), String> {
    let path = dev.strip_prefix("stdio:").unwrap_or(dev);
    let mut a = BufReader::with_capacity(
        1 << 20,
        File::open(image).map_err(|e| format!("{}: {e}", image.display()))?,
    );
    let mut b = BufReader::with_capacity(
        1 << 20,
        File::open(path).map_err(|e| format!("{path}: {e}"))?,
    );
    let len = std::fs::metadata(image).map_err(|e| e.to_string())?.len();
    let (mut ba, mut bb) = (vec![0u8; 1 << 20], vec![0u8; 1 << 20]);
    let mut done = 0u64;
    while done < len {
        let n = ((len - done) as usize).min(ba.len());
        a.read_exact(&mut ba[..n])
            .map_err(|e| format!("reading the image: {e}"))?;
        b.read_exact(&mut bb[..n])
            .map_err(|e| format!("reading the disc at byte {done}: {e}"))?;
        if ba[..n] != bb[..n] {
            let off = ba[..n]
                .iter()
                .zip(&bb[..n])
                .position(|(x, y)| x != y)
                .unwrap_or(0);
            return Err(format!("MISMATCH at byte {}", done + off as u64));
        }
        done += n as u64;
    }
    eprintln!("VERIFIED: {len} bytes of the disc match the image");
    Ok(())
}

fn run(cmd: &str, o: &Opts) -> Result<(), String> {
    let dev = o.dev.as_str();
    match cmd {
        "info" => xorriso(&[s("-outdev"), s(dev), s("-toc"), s("-list_speeds")]),
        "data" => burn_data(o, dev),
        "makeiso" => {
            let out = o.out.as_ref().ok_or("missing -o <out.iso>")?;
            if out.exists() {
                return Err(format!("{} already exists, not overwriting", out.display()));
            }
            burn_data(o, &format!("stdio:{}", out.display()))
        }
        "iso" => {
            let [img] = o.args.as_slice() else {
                return Err("usage: ba iso <image.iso>".into());
            };
            let mut a = vec![s("-as"), s("cdrecord"), s("-v"), format!("dev={dev}")];
            if !dev.starts_with("stdio:") {
                a.push(format!("speed={}", o.speed));
            }
            a.extend([s("-dao"), img.clone()]);
            xorriso(&a)?;
            eprintln!("verifying by reading back...");
            verify_image(dev, Path::new(img))
        }
        "verify" => match o.args.as_slice() {
            [img] if img.ends_with(".iso") && Path::new(img).is_file() => {
                verify_image(dev, Path::new(img))
            }
            [] => Err("usage: ba verify <path>... | <image.iso>".into()),
            paths => verify_tree(dev, &targets(paths)?),
        },
        "copy" => {
            let [out] = o.args.as_slice() else {
                return Err("usage: ba copy <out.iso>".into());
            };
            if Path::new(out).exists() {
                return Err(format!("{out} already exists, not overwriting"));
            }
            xorriso(&[
                s("-indev"),
                s(dev),
                s("-check_media"),
                format!("data_to={out}"),
                s("--"),
            ])
        }
        "unpack" => {
            let [img, dest] = o.args.as_slice() else {
                return Err("usage: ba unpack <image.iso> <dest>".into());
            };
            // xorriso overwrites existing files when extracting (default -overwrite nondir), so only into an empty or new folder
            if Path::new(dest).exists()
                && std::fs::read_dir(dest).map_or(true, |mut d| d.next().is_some())
            {
                return Err(format!(
                    "{dest} already exists and is not an empty folder, not overwriting"
                ));
            }
            xorriso(&[
                s("-osirrox"),
                s("on"),
                s("-indev"),
                img.clone(),
                s("-extract"),
                s("/"),
                dest.clone(),
            ])
        }
        "erase" => xorriso(&[s("-outdev"), s(dev), s("-blank"), s("as_needed")]),
        "pack" => cmd_pack(o),
        "encrypt" => {
            let w = o.work();
            encrypt::encrypt(&w, &w.load()?, o.discs()?.as_deref())
        }
        "par2" => cmd_par2(o),
        "archive" => cmd_archive(o),
        "label" => cmd_label(o),
        "print" => cmd_print(o),
        "prune" => {
            let [n] = o.args.as_slice() else {
                return Err("usage: ba prune N [--yes]".into());
            };
            let n = n.parse().map_err(|_| format!("bad disc number: {n}"))?;
            let w = o.work();
            prune::prune(&w, &w.load()?, n, o.flags.contains("--yes"))
        }
        "doctor" => {
            let missing: Vec<&str> = ["xorriso", "7z", "par2", "ipptool"]
                .into_iter()
                .filter(|t| !par2::which(t))
                .collect();
            if missing.is_empty() {
                println!("all tools found: xorriso, 7z, par2, ipptool");
            } else {
                println!(
                    "missing: {} (ipptool is only needed for printing)",
                    missing.join(", ")
                );
            }
            Ok(())
        }
        _ => Err(format!("unknown command {cmd}\n\n{HELP}")),
    }
}

fn cmd_pack(o: &Opts) -> Result<(), String> {
    if o.args.is_empty() {
        return Err(
            "usage: ba pack <folder>... --root R [--cap 20G] [--exclude-file F] [--append]".into(),
        );
    }
    let root =
        o.kv.get("--root")
            .ok_or("--root is required: the folder the archive paths are relative to")?;
    let cap = pack::parse_size(o.kv.get("--cap").map_or("20G", String::as_str))?;
    let exclude: Vec<String> = match o.kv.get("--exclude-file") {
        Some(f) => std::fs::read_to_string(f)
            .map_err(|e| format!("{f}: {e}"))?
            .lines()
            .map(|l| l.trim().trim_matches('/').to_string())
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .collect(),
        None => vec![],
    };
    let w = o.work();
    let existing = if w.manifest().exists() {
        if !o.flags.contains("--append") {
            return Err(format!(
                "{} exists; pass --append to add discs after it, or use another --work",
                w.manifest().display()
            ));
        }
        Some(w.load()?)
    } else {
        None
    };
    let before = existing.as_ref().map_or(0, |m| m.discs.len());
    let m = pack::plan(Path::new(root), &o.args, cap, exclude, existing)?;
    w.save(&m)?;
    for d in &m.discs[before..] {
        println!(
            "disc {:02}: {:.2} GiB, {} items",
            d.disc,
            manifest::gib(d.bytes),
            d.items.len()
        );
    }
    println!("manifest: {}", w.manifest_md().display());
    Ok(())
}

fn cmd_par2(o: &Opts) -> Result<(), String> {
    match o.args.first().map(String::as_str) {
        Some(op @ ("verify" | "repair")) => {
            let files: Vec<PathBuf> = match (o.kv.get("--dir"), o.args.get(1)) {
                (Some(dir), _) => std::fs::read_dir(dir)
                    .map_err(|e| format!("{dir}: {e}"))?
                    .filter_map(Result::ok)
                    .map(|e| e.path())
                    .filter(|p| p.extension().is_some_and(|x| x == "7z"))
                    .collect(),
                (None, Some(f)) => vec![PathBuf::from(f)],
                (None, None) => {
                    return Err(format!(
                        "usage: ba par2 {op} <file.7z> | --dir <mounted disc>"
                    ));
                }
            };
            if files.is_empty() {
                return Err("no .7z archive found".into());
            }
            let mut bad = 0;
            for f in files {
                let idx = PathBuf::from(format!("{}.par2", f.display()));
                if op == "repair" {
                    par2::repair(&idx)?;
                    println!("{}: repaired", f.display());
                } else if par2::verify(&idx)? {
                    println!("{}: OK", f.display());
                } else {
                    println!(
                        "{}: DAMAGED (repair a copy with `ba par2 repair`)",
                        f.display()
                    );
                    bad += 1;
                }
            }
            if bad > 0 {
                Err(format!("{bad} archive(s) damaged"))
            } else {
                Ok(())
            }
        }
        Some(other) => Err(format!("unknown par2 action {other}")),
        None => {
            let w = o.work();
            let m = w.load()?;
            for d in w.select(&m, o.discs()?.as_deref())? {
                let a = w.archive(d.disc);
                if !a.exists() {
                    return Err(format!("{} missing; run `ba encrypt` first", a.display()));
                }
                if Path::new(&format!("{}.par2", a.display())).exists() {
                    println!("disc {:02}: par2 already there", d.disc);
                    continue;
                }
                eprintln!(
                    "disc {:02}: creating {} % recovery data",
                    d.disc,
                    par2::REDUNDANCY
                );
                let idx = par2::create(&a)?;
                if !par2::verify(&idx)? {
                    return Err(format!("disc {:02}: fresh par2 does not verify", d.disc));
                }
                println!("disc {:02}: par2 ok", d.disc);
            }
            Ok(())
        }
    }
}

fn cmd_archive(o: &Opts) -> Result<(), String> {
    let [n] = o.args.as_slice() else {
        return Err("usage: ba archive N".into());
    };
    let n: u32 = n.parse().map_err(|_| format!("bad disc number: {n}"))?;
    let w = o.work();
    let archive = w.archive(n);
    let par2s = par2::files_of(&archive);
    if std::fs::metadata(&archive).map_or(true, |m| m.len() == 0) {
        return Err(format!(
            "{} missing or empty; run `ba encrypt --disc {n}`",
            archive.display()
        ));
    }
    if par2s.is_empty() {
        return Err(format!(
            "no par2 files for disc {n}; run `ba par2 --disc {n}`"
        ));
    }
    // an empty par2 volume means par2 is still running or was killed
    if let Some(p) = par2s
        .iter()
        .find(|p| std::fs::metadata(p).map_or(true, |m| m.len() == 0))
    {
        return Err(format!("{} is empty (par2 still running?)", p.display()));
    }
    let mut files = vec![archive.display().to_string()];
    files.extend(par2s.iter().map(|p| p.display().to_string()));
    let payload: u64 = files
        .iter()
        .map(|f| std::fs::metadata(f).map_or(0, |m| m.len()))
        .sum();
    let m = media::query(&o.dev)?;
    media::check(&m, payload)?;
    eprintln!(
        "disc {n:02}: {:.2} GiB onto a blank medium with {:.2} GiB free",
        manifest::gib(payload),
        manifest::gib(m.space)
    );
    let burn = Opts {
        dev: o.dev.clone(),
        speed: o.speed.clone(),
        label: Some(format!("ARCHIVE_{n:02}")),
        out: None,
        args: files,
        kv: BTreeMap::new(),
        flags: BTreeSet::new(),
    };
    match burn_data(&burn, &o.dev) {
        Ok(()) => {
            prune::record_burn(&w, n)?;
            o.notify(&format!("disc {n:02} burned and verified"));
            Ok(())
        }
        Err(e) => {
            o.notify(&format!("disc {n:02} FAILED: {e}"));
            Err(e)
        }
    }
}

fn cmd_label(o: &Opts) -> Result<(), String> {
    let font_path =
        o.kv.get("--font")
            .ok_or("--font F.ttf is required (any TrueType font, a condensed one fits best)")?;
    let font = label::load_font(Path::new(font_path))?;
    let dpi: f64 = o.kv.get("--dpi").map_or(Ok(print::DPI), |d| {
        d.parse().map_err(|_| format!("bad dpi: {d}"))
    })?;
    let w = o.work();
    let m = w.load()?;
    let last = m.discs.iter().map(|d| d.disc).max().unwrap_or(0);
    std::fs::create_dir_all(w.labels()).map_err(|e| e.to_string())?;
    for d in w.select(&m, o.discs()?.as_deref())? {
        let l = label::Label {
            disc: d,
            last,
            date: o.kv.get("--date").cloned().unwrap_or_else(prune::today),
            source: o.kv.get("--source").cloned(),
        };
        let img = label::render(&l, &font, dpi);
        let out = w.label(d.disc);
        img.save(&out)
            .map_err(|e| format!("{}: {e}", out.display()))?;
        println!("{}", out.display());
    }
    Ok(())
}

fn cmd_print(o: &Opts) -> Result<(), String> {
    if o.args.is_empty() {
        return Err("usage: ba print N... [--printer ipp://host/ipp/print]".into());
    }
    let ring = match o.kv.get("--ring") {
        Some(r) => {
            let (a, b) = r
                .split_once('-')
                .ok_or("--ring wants INNER-OUTER in mm, e.g. 22-116")?;
            print::Ring {
                inner_mm: a.parse().map_err(|_| "bad --ring")?,
                outer_mm: b.parse().map_err(|_| "bad --ring")?,
            }
        }
        None => print::Ring {
            inner_mm: 22.0,
            outer_mm: 116.0,
        },
    };
    let w = o.work();
    let mut jobs = Vec::new();
    for n in &o.args {
        let n: u32 = n.parse().map_err(|_| format!("bad disc number: {n}"))?;
        let png = w.label(n);
        let p = print::prepare(&png, &w.preview(), &ring)?;
        println!(
            "disc {n:02}: {} ink pixels outside {}-{} mm; preview {}",
            p.cut,
            ring.inner_mm,
            ring.outer_mm,
            p.preview.display()
        );
        jobs.push((format!("label_{n:02}"), p.jpeg));
    }
    match o.kv.get("--printer") {
        Some(uri) => print::print(&jobs, uri, &w.preview()),
        None => Ok(()),
    }
}

fn main() -> ExitCode {
    let mut it = std::env::args().skip(1);
    let Some(cmd) = it
        .next()
        .filter(|c| !matches!(c.as_str(), "-h" | "--help" | "help"))
    else {
        println!("{HELP}");
        return ExitCode::SUCCESS;
    };
    match parse(it).and_then(|o| run(&cmd, &o)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("ERROR: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Opts, real_diffs, run, tagged, verdict, volid};

    #[test]
    fn unpack_does_not_overwrite_full_folder_or_file() {
        let dest = std::env::temp_dir().join(format!("ba-test-unpack-{}", std::process::id()));
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(dest.join("important.txt"), "keep me").unwrap();
        let o = |target: String| Opts {
            kv: Default::default(),
            flags: Default::default(),
            dev: "/dev/null".into(),
            speed: "4".into(),
            label: None,
            out: None,
            args: vec!["x.iso".into(), target],
        };
        let full = run("unpack", &o(dest.display().to_string())).unwrap_err();
        assert!(full.contains("not overwriting"), "{full}");
        let file = run(
            "unpack",
            &o(dest.join("important.txt").display().to_string()),
        )
        .unwrap_err();
        assert!(file.contains("not overwriting"), "{file}");
        assert_eq!(
            std::fs::read_to_string(dest.join("important.txt")).unwrap(),
            "keep me"
        );
        std::fs::remove_dir_all(&dest).unwrap();
    }

    const MATCH: &str = "Both file objects match as far as expectable.";

    #[test]
    fn verdict_all_sources_match() {
        assert!(verdict(MATCH, 1).is_ok());
        assert!(verdict(&format!("{MATCH}\n{MATCH}\n"), 2).is_ok());
        // only a ctime difference = still verified
        let ctime =
            "d '/a' (DISK) : st_ctime :  Nov  4 11:21  <>  Nov  4 11:20\nDifferences detected.";
        assert!(verdict(&format!("{MATCH}\n{ctime}"), 2).is_ok());
    }

    #[test]
    fn verdict_failed_comparison_for_one_source_is_not_verified() {
        let text = format!("{MATCH}\nComparison failed due to error.\n");
        assert!(verdict(&text, 2).is_err());
        assert!(
            verdict(MATCH, 2).is_err(),
            "summary of the second source is missing"
        );
        assert!(verdict("", 1).is_err());
    }

    #[test]
    fn verdict_contents_differ_or_unknown_output() {
        let contents =
            "- '/a.7z' (DISK) : CONTENT  :  differs by at least 1 bytes\nDifferences detected.";
        assert!(verdict(contents, 1).is_err());
        assert!(verdict("Differences detected.", 1).is_err());
    }

    #[test]
    fn volid_32_bytes_and_uppercase() {
        let v = volid("žluťoučký_kůň_úpěl_ďábelské_ódy_x");
        assert!(v.len() <= 32 && v.starts_with("ŽLUŤOUČKÝ"));
        assert!(volid("straße").len() <= 32);
        assert_eq!(tagged("Differences detected."), 0);
    }

    #[test]
    fn ctime_in_path_is_not_filtered() {
        let l = "- '/a/st_ctime /x' (DISK) : CONTENT  :  differs\nDifferences detected.";
        assert_eq!(real_diffs(l), 1);
    }

    #[test]
    fn ctime_is_not_an_error_contents_are() {
        let ctime = "d '/a/b' (DISK) : st_ctime :  Nov  4 11:21  <>  Nov  4 11:20      diff= 112 s\nDifferences detected.";
        assert_eq!(real_diffs(ctime), 0);
        let contents = "- '/a/big.7z' (DISK) : CONTENT  :  differs by at least 1 bytes. First at 5367042944\nDifferences detected.";
        assert_eq!(real_diffs(contents), 1);
        let missing = "? '/Folder/extra.txt'  (ISO) : cannot find this file in ISO image\n";
        assert_eq!(real_diffs(missing), 1);
        assert_eq!(
            real_diffs("Both file objects match as far as expectable."),
            0
        );
    }
}
