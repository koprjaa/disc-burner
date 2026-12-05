// Project: disc-burner
// File: src/print.rs
// Description: Prepares labels for disc printing (mask to the printable ring, preview) and prints them over IPP.
// Author: Jan Alexandr Kopřiva
// License: AGPL-3.0-or-later

//! The printer's disc tray takes a 120 x 120 mm page. Over plain IPP nothing guarantees the
//! printer masks the area outside the disc, so ink there would land on the tray. Everything
//! outside the printable ring (default 22 to 116 mm, from the Canon TS700 manual) is made white
//! and the amount of ink that was cut off is reported.

use crate::label::DISC_MM;
use image::{Rgb, RgbImage, RgbaImage, imageops};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

pub const DPI: f64 = 600.0;

pub struct Ring {
    pub inner_mm: f64,
    pub outer_mm: f64,
}

pub struct Prepared {
    /// What goes to the printer.
    pub jpeg: PathBuf,
    pub preview: PathBuf,
    /// Ink pixels that fell outside the printable ring.
    pub cut: u64,
}

fn radius(px: u32, x: u32, y: u32) -> f64 {
    let c = px as f64 / 2.0;
    ((x as f64 + 0.5 - c).powi(2) + (y as f64 + 0.5 - c).powi(2)).sqrt()
}

/// Flattens a label onto white at printer resolution and whitens everything outside the ring.
pub fn mask(label: &RgbaImage, ring: &Ring) -> (RgbImage, u64) {
    let size = (DISC_MM / 25.4 * DPI).round() as u32;
    let img = if label.width() == size {
        label.clone()
    } else {
        imageops::resize(label, size, size, imageops::FilterType::Lanczos3)
    };
    let per_mm = DPI / 25.4;
    let (ri, ro) = (ring.inner_mm / 2.0 * per_mm, ring.outer_mm / 2.0 * per_mm);
    let mut out = RgbImage::new(size, size);
    let mut cut = 0;
    for (x, y, p) in img.enumerate_pixels() {
        let a = p[3] as f64 / 255.0;
        let rgb = [0, 1, 2].map(|k| (p[k] as f64 * a + 255.0 * (1.0 - a)).round() as u8);
        let r = radius(size, x, y);
        if r < ri || r > ro {
            let gray = (rgb[0] as u32 + rgb[1] as u32 + rgb[2] as u32) / 3;
            if gray < 242 {
                cut += 1; // darker than 95 % white = ink
            }
            out.put_pixel(x, y, Rgb([255, 255, 255]));
        } else {
            out.put_pixel(x, y, Rgb(rgb));
        }
    }
    (out, cut)
}

/// What the printed disc will look like: grey tray, silver disc, the print multiplied on it,
/// cut-off ink in red and the printable ring as blue lines.
pub fn preview(label: &RgbaImage, masked: &RgbImage, ring: &Ring) -> RgbImage {
    let size = masked.width();
    let per_mm = DPI / 25.4;
    let (ri, ro) = (ring.inner_mm / 2.0 * per_mm, ring.outer_mm / 2.0 * per_mm);
    let (rd, rh) = (60.0 * per_mm, 7.5 * per_mm);
    let line = 1.2 * DPI / 300.0;
    let full = if label.width() == size {
        label.clone()
    } else {
        imageops::resize(label, size, size, imageops::FilterType::Triangle)
    };
    let mut out = RgbImage::new(size, size);
    for (x, y, p) in out.enumerate_pixels_mut() {
        let r = radius(size, x, y);
        let tray = Rgb([0x8a, 0x8f, 0x96]);
        *p = if r > rd || r < rh {
            tray
        } else {
            let m = masked.get_pixel(x, y);
            let silver = [0xd9, 0xdc, 0xe0];
            Rgb([0, 1, 2].map(|k| (silver[k] as u32 * m[k] as u32 / 255) as u8))
        };
        let src = full.get_pixel(x, y);
        let outside = r < ri || r > ro;
        if outside && src[3] > 0 && (src[0] as u32 + src[1] as u32 + src[2] as u32) / 3 < 242 {
            *p = Rgb([0xc0, 0x39, 0x2b]);
        }
        if (r - ro).abs() < line || (r - ri).abs() < line {
            let ang = (y as f64 - size as f64 / 2.0).atan2(x as f64 - size as f64 / 2.0);
            if (ang * r / (6.0 * line)).rem_euclid(2.0) < 1.2 {
                *p = Rgb([0x1e, 0x6f, 0xd9]); // dashed
            }
        }
    }
    imageops::resize(&out, 900, 900, imageops::FilterType::Triangle)
}

pub fn prepare(label_png: &Path, out_dir: &Path, ring: &Ring) -> Result<Prepared, String> {
    let label = image::open(label_png)
        .map_err(|e| format!("{}: {e}", label_png.display()))?
        .to_rgba8();
    let size = (DISC_MM / 25.4 * DPI).round() as u32;
    if label.width() < size {
        eprintln!(
            "warning: {} is {} px wide, below {size} px ({DPI} dpi); text will be soft",
            label_png.display(),
            label.width()
        );
    }
    let (masked, cut) = mask(&label, ring);
    std::fs::create_dir_all(out_dir).map_err(|e| format!("{}: {e}", out_dir.display()))?;
    let stem = label_png
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let jpeg = out_dir.join(format!("{stem}.jpg"));
    let f = std::fs::File::create(&jpeg).map_err(|e| format!("{}: {e}", jpeg.display()))?;
    image::codecs::jpeg::JpegEncoder::new_with_quality(std::io::BufWriter::new(f), 100)
        .encode_image(&masked)
        .map_err(|e| format!("{}: {e}", jpeg.display()))?;
    let pv = out_dir.join(format!("{stem}-preview.png"));
    preview(&label, &masked, ring)
        .save(&pv)
        .map_err(|e| format!("{}: {e}", pv.display()))?;
    Ok(Prepared {
        jpeg,
        preview: pv,
        cut,
    })
}

const IPP_TEST: &str = r#"{
  NAME "Disc label"
  OPERATION Print-Job
  GROUP operation-attributes-tag
  ATTR charset attributes-charset utf-8
  ATTR naturalLanguage attributes-natural-language en
  ATTR uri printer-uri $uri
  ATTR name requesting-user-name $user
  ATTR mimeMediaType document-format image/jpeg
  ATTR name job-name $jobname
  GROUP job-attributes-tag
  ATTR collection media-col {
    MEMBER collection media-size {
      MEMBER integer x-dimension 12000
      MEMBER integer y-dimension 12000
    }
    MEMBER keyword media-source disc
    MEMBER keyword media-type disc
    MEMBER integer media-top-margin 10
    MEMBER integer media-bottom-margin 10
    MEMBER integer media-left-margin 10
    MEMBER integer media-right-margin 10
  }
  ATTR keyword print-scaling fill
  ATTR enum print-quality 5
  ATTR keyword print-color-mode color
  FILE $filename
  STATUS successful-ok
}
"#;

fn ask(prompt: &str) -> String {
    print!("{prompt}");
    let _ = std::io::stdout().flush();
    let mut s = String::new();
    let _ = std::io::stdin().lock().read_line(&mut s);
    s.trim().to_string()
}

/// Sends prepared labels one by one; asks before the first and waits between discs.
pub fn print(jobs: &[(String, PathBuf)], uri: &str, dir: &Path) -> Result<(), String> {
    if ask(&format!(
        "Print {} disc label(s) on {uri}? [y/N] ",
        jobs.len()
    )) != "y"
    {
        println!("not printed");
        return Ok(());
    }
    let test = dir.join("disc-label.test");
    std::fs::write(&test, IPP_TEST).map_err(|e| format!("{}: {e}", test.display()))?;
    for (i, (name, jpeg)) in jobs.iter().enumerate() {
        println!("== {name} -> {uri}");
        let st = Command::new("ipptool")
            .args(["-tS", "-d"])
            .arg(format!("jobname={name}"))
            .arg("-f")
            .arg(jpeg)
            .arg(uri)
            .arg(&test)
            .status()
            .map_err(|e| format!("cannot start ipptool: {e}"))?;
        if !st.success() {
            return Err(format!("printing {name} failed ({st})"));
        }
        if i + 1 < jobs.len() {
            ask("Disc done? Enter for the next one ");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn ink_outside_the_ring_is_whitened_and_counted() {
        let size = (DISC_MM / 25.4 * DPI).round() as u32;
        let mut label = RgbaImage::from_pixel(size, size, Rgba([0, 0, 0, 255]));
        label.put_pixel(size / 2, size / 2, Rgba([0, 0, 0, 0])); // transparent = no ink
        let ring = Ring {
            inner_mm: 22.0,
            outer_mm: 116.0,
        };
        let (out, cut) = mask(&label, &ring);
        let c = size / 2;
        assert_eq!(
            *out.get_pixel(0, 0),
            Rgb([255, 255, 255]),
            "corner whitened"
        );
        assert_eq!(*out.get_pixel(c, c), Rgb([255, 255, 255]), "hub whitened");
        assert_eq!(
            *out.get_pixel(c, c - (30.0 / 25.4 * DPI) as u32),
            Rgb([0, 0, 0]),
            "ring kept"
        );
        let area = |d_mm: f64| PI * (d_mm / 2.0 / 25.4 * DPI).powi(2);
        let expected = size as f64 * size as f64 - area(116.0) + area(22.0) - 1.0;
        assert!(
            (cut as f64 - expected).abs() / expected < 0.01,
            "{cut} vs {expected}"
        );
    }

    use std::f64::consts::PI;
}
