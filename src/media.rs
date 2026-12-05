// Project: disc-burner
// File: src/media.rs
// Description: Checks before an archive burn: the medium is blank and the payload fits.
// Author: Jan Alexandr Kopřiva
// License: AGPL-3.0-or-later

use std::process::Command;

#[derive(Debug, PartialEq)]
pub struct Media {
    pub blank: bool,
    /// Free space in bytes.
    pub space: u64,
}

/// Parses `Media status : is blank` and `Media space  : 12138152s` (2048-byte sectors).
pub fn parse(text: &str) -> Result<Media, String> {
    let status = text
        .lines()
        .rev()
        .find_map(|l| l.strip_prefix("Media status :"))
        .ok_or("xorriso did not report the media status (is a disc in the drive?)")?;
    let space = text
        .lines()
        .rev()
        .find_map(|l| l.strip_prefix("Media space  :"))
        .and_then(|s| s.trim().strip_suffix('s'))
        .and_then(|s| s.trim().parse::<u64>().ok())
        .ok_or("xorriso did not report the free space")?;
    Ok(Media {
        blank: status.contains("is blank"),
        space: space * 2048,
    })
}

pub fn query(dev: &str) -> Result<Media, String> {
    let out = Command::new("xorriso")
        .args(["-outdev", dev, "-toc", "-tell_media_space"])
        .output()
        .map_err(|e| format!("cannot start xorriso: {e}"))?;
    parse(&format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    ))
}

/// ISO 9660 + Rock Ridge + Joliet adds directory records and padding; 1 % plus 16 MiB covers
/// it with room to spare for the few large files of an archive disc.
pub fn needed(payload: u64) -> u64 {
    payload + payload / 100 + 16 * 1024 * 1024
}

/// A write-once disc must be blank and the payload must fit, otherwise nothing is burned.
pub fn check(m: &Media, payload: u64) -> Result<(), String> {
    if !m.blank {
        return Err("the disc is not blank".into());
    }
    if needed(payload) > m.space {
        return Err(format!(
            "the payload does not fit: {} bytes needed with overhead, {} free",
            needed(payload),
            m.space
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLANK: &str = "Media current: stdio file, overwriteable\nMedia status : is blank\nMedia space  : 12138152s\n";
    const USED: &str = "Media status : is written , is appendable\nMedia space  : 100s\n";

    #[test]
    fn parses_xorriso_output() {
        assert_eq!(
            parse(BLANK).unwrap(),
            Media {
                blank: true,
                space: 12138152 * 2048
            }
        );
        assert!(!parse(USED).unwrap().blank);
        assert!(parse("no disc").is_err());
    }

    #[test]
    fn refuses_written_disc_and_too_much_data() {
        let m = parse(BLANK).unwrap();
        assert!(check(&m, 1_000_000).is_ok());
        assert!(check(&m, m.space).is_err());
        assert!(check(&parse(USED).unwrap(), 1).is_err());
    }
}
