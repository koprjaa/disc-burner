// Project: disc-burner
// File: src/manifest.rs
// Description: The work folder of an archive run: which items go on which disc, and where every step writes.
// Author: Jan Alexandr Kopřiva
// License: AGPL-3.0-or-later

use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Measured raw capacity of a blank single-layer BD-R.
pub const BDR_RAW: u64 = 24_220_008_448;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Item {
    /// Path relative to the manifest root, with `/` separators.
    pub rel: String,
    pub bytes: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Disc {
    pub disc: u32,
    pub bytes: u64,
    pub items: Vec<Item>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Manifest {
    /// Folder the items are relative to; 7z runs from here.
    pub root: PathBuf,
    /// Paths relative to the root that are left out of the archives.
    #[serde(default)]
    pub exclude: Vec<String>,
    pub discs: Vec<Disc>,
}

/// Paths of one work folder.
pub struct Work {
    pub dir: PathBuf,
}

impl Work {
    pub fn new(dir: &Path) -> Self {
        Work {
            dir: dir.to_path_buf(),
        }
    }
    pub fn manifest(&self) -> PathBuf {
        self.dir.join("MANIFEST.json")
    }
    pub fn manifest_md(&self) -> PathBuf {
        self.dir.join("MANIFEST.md")
    }
    pub fn enc(&self) -> PathBuf {
        self.dir.join("enc")
    }
    pub fn archive(&self, n: u32) -> PathBuf {
        self.enc().join(format!("disc_{n:02}.7z"))
    }
    pub fn passwords(&self) -> PathBuf {
        self.dir.join("passwords.env")
    }
    pub fn ledger(&self) -> PathBuf {
        self.dir.join("BURN_LEDGER.md")
    }
    pub fn labels(&self) -> PathBuf {
        self.dir.join("labels")
    }
    pub fn label(&self, n: u32) -> PathBuf {
        self.labels().join(format!("label_{n:02}.png"))
    }
    pub fn preview(&self) -> PathBuf {
        self.dir.join("preview")
    }

    pub fn load(&self) -> Result<Manifest, String> {
        let p = self.manifest();
        let text = fs::read_to_string(&p)
            .map_err(|e| format!("{}: {e} (run `ba pack` first)", p.display()))?;
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", p.display()))
    }

    pub fn save(&self, m: &Manifest) -> Result<(), String> {
        fs::create_dir_all(&self.dir).map_err(|e| format!("{}: {e}", self.dir.display()))?;
        let json = serde_json::to_string_pretty(m).map_err(|e| e.to_string())?;
        write_atomic(&self.manifest(), json.as_bytes())?;
        write_atomic(&self.manifest_md(), markdown(m).as_bytes())
    }

    /// The discs selected by `--disc N[,M...]`, or all of them.
    pub fn select<'a>(
        &self,
        m: &'a Manifest,
        only: Option<&[u32]>,
    ) -> Result<Vec<&'a Disc>, String> {
        match only {
            None => Ok(m.discs.iter().collect()),
            Some(ns) => ns
                .iter()
                .map(|n| {
                    m.discs
                        .iter()
                        .find(|d| d.disc == *n)
                        .ok_or(format!("disc {n} is not in the manifest"))
                })
                .collect(),
        }
    }
}

pub fn write_atomic(path: &Path, data: &[u8]) -> Result<(), String> {
    let tmp = path.with_extension("part");
    let mut f = fs::File::create(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
    f.write_all(data)
        .and_then(|_| f.sync_all())
        .map_err(|e| format!("{}: {e}", tmp.display()))?;
    fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
}

/// Size of the top-level folder (first path component) of each item, largest first.
pub fn by_top(items: &[Item]) -> Vec<(String, u64)> {
    let mut agg: Vec<(String, u64)> = Vec::new();
    for it in items {
        let top = it.rel.split('/').next().unwrap_or(&it.rel).to_string();
        match agg.iter_mut().find(|(k, _)| *k == top) {
            Some((_, b)) => *b += it.bytes,
            None => agg.push((top, it.bytes)),
        }
    }
    agg.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    agg
}

pub fn gib(b: u64) -> f64 {
    b as f64 / (1u64 << 30) as f64
}

fn markdown(m: &Manifest) -> String {
    let mut s = format!(
        "# Archive discs ({})\n\nRoot: `{}`\n\n",
        m.discs.len(),
        m.root.display()
    );
    for d in &m.discs {
        s += &format!(
            "## Disc {:02}: {:.2} GiB ({:.0} %)\n",
            d.disc,
            gib(d.bytes),
            100.0 * d.bytes as f64 / BDR_RAW as f64
        );
        for (top, b) in by_top(&d.items) {
            s += &format!("- {:.2} GiB `{top}`\n", gib(b));
        }
        s.push('\n');
    }
    s
}
