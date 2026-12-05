// Project: disc-burner
// File: src/label.rs
// Description: Renders a ring-shaped print label per disc: a capacity ring by top-level folder, the contents and the disc facts.
// Author: Jan Alexandr Kopřiva
// License: AGPL-3.0-or-later

use crate::manifest::{BDR_RAW, Disc, by_top, gib};
use ab_glyph::{Font, FontVec, PxScale, ScaleFont, point};
use image::{Rgba, RgbaImage};
use std::f64::consts::PI;

pub const DISC_MM: f64 = 120.0;
const INK: [u8; 3] = [22, 22, 22];
const GRAYS: [u8; 4] = [22, 70, 42, 95];
const MIN_LIST: u64 = 10 * 1024 * 1024; // smaller top folders are listed together

pub struct Label<'a> {
    pub disc: &'a Disc,
    /// Highest disc number in the series, printed as NN/MM.
    pub last: u32,
    pub date: String,
    /// Optional line naming the source (for example the archive folder).
    pub source: Option<String>,
}

struct Canvas {
    img: RgbaImage,
    dpi: f64,
}

impl Canvas {
    fn mm(&self, v: f64) -> f64 {
        v / 25.4 * self.dpi
    }
    fn center(&self) -> f64 {
        self.img.width() as f64 / 2.0
    }

    /// Blends `color` with `alpha` (0..1) over the pixel.
    fn blend(&mut self, x: i64, y: i64, color: [u8; 3], alpha: f64) {
        if x < 0
            || y < 0
            || x >= self.img.width() as i64
            || y >= self.img.height() as i64
            || alpha <= 0.0
        {
            return;
        }
        let p = self.img.get_pixel_mut(x as u32, y as u32);
        let a = alpha.min(1.0);
        let dst_a = p[3] as f64 / 255.0;
        let out_a = a + dst_a * (1.0 - a);
        for c in 0..3 {
            let v = (color[c] as f64 * a + p[c] as f64 * dst_a * (1.0 - a)) / out_a.max(1e-9);
            p[c] = v.round().clamp(0.0, 255.0) as u8;
        }
        p[3] = (out_a * 255.0).round() as u8;
    }
}

/// Top-level folders as shown on the label, with folders under 10 MiB folded into one line.
pub fn display_items(disc: &Disc) -> Vec<(String, u64)> {
    let (mut big, mut small) = (Vec::new(), 0u64);
    for (name, b) in by_top(&disc.items) {
        if b >= MIN_LIST {
            big.push((name, b));
        } else {
            small += b;
        }
    }
    if small >= 1024 * 1024 {
        big.push(("small items".to_string(), small));
    }
    big
}

pub fn fmt_size(n: u64) -> String {
    if n >= 1 << 30 {
        format!("{:.2} GiB", gib(n))
    } else if n >= 1 << 20 {
        format!("{} MB", n >> 20)
    } else {
        format!("{} KB", (n >> 10).max(1))
    }
}

struct Slice {
    start: f64,
    sweep: f64,
    mid: f64,
    deg: f64,
}

/// One arc per item, clockwise from 12 o'clock, proportional to the raw disc capacity.
fn slices(items: &[(String, u64)]) -> Vec<Slice> {
    let mut start = -90.0;
    items
        .iter()
        .map(|(_, b)| {
            let deg = 360.0 * *b as f64 / BDR_RAW as f64;
            let sweep = if deg > 1.2 {
                (deg - 1.1).max(0.4)
            } else {
                deg.max(0.25)
            };
            let s = Slice {
                start,
                sweep,
                mid: start + sweep / 2.0,
                deg,
            };
            start += deg;
            s
        })
        .collect()
}

/// The ring geometry at one point (millimetres from the centre): colour and coverage.
fn geometry(x: f64, y: f64, sl: &[Slice]) -> Option<([u8; 3], f64)> {
    let r = (x * x + y * y).sqrt();
    if !(7.5..=60.0).contains(&r) {
        return None;
    }
    let (r0, r1) = (54.2, 57.6); // inside the 58 mm printable edge
    if (r0..=r1).contains(&r) {
        let a = y.atan2(x) * 180.0 / PI; // clockwise, 0 at 3 o'clock, as on screen
        for (i, s) in sl.iter().enumerate() {
            let rel = (a - s.start).rem_euclid(360.0);
            if rel <= s.sweep {
                let g = GRAYS[i % 4];
                return Some(([g, g, g], 1.0));
            }
        }
    }
    let line = |radius: f64, width: f64| (r - radius).abs() <= width / 2.0;
    if line(r1, 0.18) {
        return Some((INK, 28.0 / 255.0));
    }
    if line(r0, 0.10) {
        return Some((INK, 28.0 / 255.0));
    }
    if line(12.0, 0.12) {
        return Some((INK, 40.0 / 255.0));
    }
    Some(([255, 255, 255], 0.0))
}

fn draw_text(cv: &mut Canvas, font: &FontVec, size_mm: f64, x: f64, y: f64, text: &str) {
    let scale = PxScale::from(cv.mm(size_mm) as f32);
    let sf = font.as_scaled(scale);
    let mut caret = x as f32;
    let baseline = y as f32 + sf.ascent();
    let mut prev = None;
    for ch in text.chars() {
        let id = sf.glyph_id(ch);
        if let Some(p) = prev {
            caret += sf.kern(p, id);
        }
        let g = id.with_scale_and_position(scale, point(caret, baseline));
        caret += sf.h_advance(id);
        prev = Some(id);
        if let Some(og) = font.outline_glyph(g) {
            let b = og.px_bounds();
            og.draw(|gx, gy, c| {
                cv.blend(
                    b.min.x as i64 + gx as i64,
                    b.min.y as i64 + gy as i64,
                    INK,
                    c as f64,
                );
            });
        }
    }
}

fn text_width(font: &FontVec, px: f32, text: &str) -> f32 {
    let sf = font.as_scaled(PxScale::from(px));
    text.chars().map(|c| sf.h_advance(sf.glyph_id(c))).sum()
}

/// Word wrap; a single word longer than the line is broken by characters.
fn wrap(font: &FontVec, px: f32, text: &str, max: f32) -> Vec<String> {
    if text_width(font, px, text) <= max {
        return vec![text.to_string()];
    }
    let mut lines = Vec::new();
    let mut cur = String::new();
    for w in text.split(' ') {
        let trial = if cur.is_empty() {
            w.to_string()
        } else {
            format!("{cur} {w}")
        };
        if text_width(font, px, &trial) <= max {
            cur = trial;
            continue;
        }
        if !cur.is_empty() {
            lines.push(std::mem::take(&mut cur));
        }
        if text_width(font, px, w) <= max {
            cur = w.to_string();
        } else {
            for ch in w.chars() {
                if !cur.is_empty() && text_width(font, px, &format!("{cur}{ch}")) > max {
                    lines.push(std::mem::take(&mut cur));
                }
                cur.push(ch);
            }
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    lines
}

fn draw_block(
    cv: &mut Canvas,
    font: &FontVec,
    lines: &[String],
    x_mm: f64,
    y_mm: f64,
    max_mm: f64,
) {
    let size = 1.95;
    let px = cv.mm(size) as f32;
    let (cx, step, max) = (cv.center(), cv.mm(2.35), cv.mm(max_mm) as f32);
    let mut row = 0.0;
    for l in lines {
        for part in wrap(font, px, l, max) {
            draw_text(
                cv,
                font,
                size,
                cx + cv.mm(x_mm),
                cx + cv.mm(y_mm) + row * step,
                &part,
            );
            row += 1.0;
        }
    }
}

/// Renders the label at `dpi`; the same input always gives the same pixels.
pub fn render(l: &Label, font: &FontVec, dpi: f64) -> RgbaImage {
    let size = (DISC_MM / 25.4 * dpi).round() as u32;
    let mut cv = Canvas {
        img: RgbaImage::new(size, size),
        dpi,
    };
    let items = display_items(l.disc);
    let sl = slices(&items);
    let c = cv.center();
    let per_mm = cv.mm(1.0);
    const SS: usize = 3;
    for py in 0..size {
        for px in 0..size {
            let (mut acc, mut cover) = ([0.0f64; 3], 0.0f64);
            for sy in 0..SS {
                for sx in 0..SS {
                    let x = (px as f64 + (sx as f64 + 0.5) / SS as f64 - c) / per_mm;
                    let y = (py as f64 + (sy as f64 + 0.5) / SS as f64 - c) / per_mm;
                    if let Some((col, a)) = geometry(x, y, &sl) {
                        // white disc plate under every shape
                        for k in 0..3 {
                            acc[k] += col[k] as f64 * a + 255.0 * (1.0 - a);
                        }
                        cover += 1.0;
                    }
                }
            }
            if cover > 0.0 {
                let n = (SS * SS) as f64;
                let rgb = acc.map(|v| (v / cover).round() as u8);
                cv.img.put_pixel(
                    px,
                    py,
                    Rgba([rgb[0], rgb[1], rgb[2], (255.0 * cover / n).round() as u8]),
                );
            }
        }
    }

    // numbers along the ring for arcs wide enough to hold them
    for (i, s) in sl.iter().enumerate() {
        if s.deg < 7.0 {
            continue;
        }
        let text = (i + 1).to_string();
        let a = s.mid * PI / 180.0;
        let (x, y) = (c + cv.mm(52.15) * a.cos(), c + cv.mm(52.15) * a.sin());
        let w = text_width(font, cv.mm(1.7) as f32, &text) as f64;
        let half = cv.mm(1.7) / 2.0;
        draw_text(&mut cv, font, 1.7, x - w / 2.0, y - half, &text);
    }

    let shown = items.len().min(6);
    let mut contents: Vec<String> = items[..shown.min(5)]
        .iter()
        .enumerate()
        .map(|(i, (n, b))| format!("{:02}. {n}. {}.", i + 1, fmt_size(*b)))
        .collect();
    if items.len() > 5 {
        let rest: u64 = items[5..].iter().map(|(_, b)| b).sum();
        contents.push(format!("+{} more. {}.", items.len() - 5, fmt_size(rest)));
    }
    let mut meta = vec![
        format!("Archive disc {:02}/{:02}.", l.disc.disc, l.last),
        format!("{}.", l.date),
        format!("{:.2} GiB of {:.2} GiB.", gib(l.disc.bytes), gib(BDR_RAW)),
        format!(
            "{:.0} percent full.",
            100.0 * l.disc.bytes as f64 / BDR_RAW as f64
        ),
    ];
    if let Some(s) = &l.source {
        meta.push(format!("{s}."));
    }
    meta.push("BD-R SL.".into());
    // keep the text inside the ring: outside the hub, inside the capacity bar
    draw_block(&mut cv, font, &contents, 4.0, -36.0, 36.0);
    draw_block(&mut cv, font, &meta, -28.0, 16.0, 24.0);
    // the centre hole stays transparent even where text ran over it
    let hole = cv.mm(7.5);
    for py in 0..size {
        for px in 0..size {
            let (dx, dy) = (px as f64 + 0.5 - c, py as f64 + 0.5 - c);
            if dx * dx + dy * dy < hole * hole {
                cv.img.put_pixel(px, py, Rgba([0, 0, 0, 0]));
            }
        }
    }
    cv.img
}

pub fn load_font(path: &std::path::Path) -> Result<FontVec, String> {
    let data = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    FontVec::try_from_vec(data).map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
pub fn test_font() -> Option<FontVec> {
    [
        "/System/Library/Fonts/Supplemental/Arial.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/TTF/DejaVuSans.ttf",
    ]
    .iter()
    .find_map(|p| load_font(std::path::Path::new(p)).ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::Item;

    fn disc() -> Disc {
        Disc {
            disc: 3,
            bytes: 9_000_000_000,
            items: vec![
                Item {
                    rel: "photos/2019".into(),
                    bytes: 6_000_000_000,
                },
                Item {
                    rel: "music".into(),
                    bytes: 2_900_000_000,
                },
                Item {
                    rel: "notes".into(),
                    bytes: 100_000,
                },
            ],
        }
    }

    #[test]
    fn small_folders_are_folded_and_slices_follow_capacity() {
        let d = disc();
        let items = display_items(&d);
        assert_eq!(items[0], ("photos".to_string(), 6_000_000_000));
        assert_eq!(items.len(), 2, "100 KB is below the 1 MiB fold threshold");
        let s = slices(&items);
        assert!((s[0].deg - 360.0 * 6e9 / BDR_RAW as f64).abs() < 1e-9);
        assert!((s[1].start - (s[0].start + s[0].deg)).abs() < 1e-9);
    }

    #[test]
    fn render_is_deterministic_round_and_has_a_hole() {
        let Some(font) = test_font() else {
            eprintln!("no test font found, skipping");
            return;
        };
        let d = disc();
        let l = Label {
            disc: &d,
            last: 5,
            date: "2026-12-05".into(),
            source: None,
        };
        let a = render(&l, &font, 150.0);
        let b = render(&l, &font, 150.0);
        assert_eq!(a.as_raw(), b.as_raw());
        let c = a.width() / 2;
        assert_eq!(a.get_pixel(c, c)[3], 0, "centre hole");
        assert_eq!(a.get_pixel(0, 0)[3], 0, "outside the disc");
        assert_eq!(a.get_pixel(c, c / 2)[3], 255, "on the disc");
        let inked = a.pixels().filter(|p| p[3] > 0 && p[0] < 100).count();
        assert!(inked > 1000, "text and ring were drawn");
    }
}
