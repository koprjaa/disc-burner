// ba: vypalování a ověření BD-R/DVD na Linuxu přes xorriso (náhrada BurnAware `ba.cmd` z Windows).
// Každé pálení končí ověřením zpětným čtením, jako ImgBurn /VERIFY.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

const HELP: &str = "ba: vypalování disků přes xorriso, s ověřením

  ba info                          disk v mechanice, obsah a rychlosti
  ba data <cesta>... [--label L]   vypálit soubory/složky a ověřit (porovná obsah)
  ba iso <obraz.iso>               vypálit hotový obraz a ověřit (zpětné čtení)
  ba makeiso <cesta>... -o <out.iso> [--label L]   jen vytvořit obraz a ověřit
  ba verify <cesta>... | <obraz.iso>               ověřit už vypálený disk
  ba copy <out.iso>                přečíst disk do obrazu
  ba unpack <obraz.iso> <cil>      rozbalit obraz
  ba erase                         smazat přepisovatelný disk (RW)

Volby: --dev /dev/sr0 (nebo BA_DEV), --speed 4 (násobek, výchozí 4; RITEK 2)
Souborový systém: ISO 9660 level 3 + Rock Ridge + Joliet (soubory > 4 GiB jdou).
Mechanika jako soubor pro test: --dev stdio:/cesta/test.iso";

struct Opts {
    dev: String,
    speed: String,
    label: Option<String>,
    out: Option<PathBuf>,
    args: Vec<String>,
}

fn parse(mut raw: impl Iterator<Item = String>) -> Result<Opts, String> {
    let mut o = Opts {
        dev: std::env::var("BA_DEV").unwrap_or_else(|_| "/dev/sr0".into()),
        speed: "4".into(),
        label: None,
        out: None,
        args: vec![],
    };
    while let Some(a) = raw.next() {
        let mut val = || raw.next().ok_or(format!("{a} chce hodnotu"));
        match a.as_str() {
            "--dev" => o.dev = val()?,
            "--speed" => o.speed = val()?,
            "--label" => o.label = Some(val()?),
            "-o" => o.out = Some(val()?.into()),
            _ => o.args.push(a),
        }
    }
    Ok(o)
}

fn xorriso(args: &[String]) -> Result<(), String> {
    eprintln!("> xorriso {}", args.join(" "));
    // -return_with SORRY: rozdíl při -compare_r nebo chyba zápisu = nenulový kód, ne jen hláška
    let st = Command::new("xorriso")
        .args(["-return_with", "SORRY", "32"])
        .args(args)
        .status()
        .map_err(|e| format!("xorriso nejde spustit: {e}"))?;
    if st.success() { Ok(()) } else { Err(format!("xorriso skončil s {st}")) }
}

fn s(x: &str) -> String {
    x.to_string()
}

/// Holé číslo bere xorriso jako násobek jednotky vloženého média (BD i DVD), proto beze změny.
/// Dřív se přidávalo „bd" i u DVD: --speed 2 na DVD-R dalo ~6,5× (revize 18. 11., ověřeno na man xorriso).
fn speed_arg(speed: &str) -> String {
    speed.into()
}

/// ISO 9660 volid má limit 32 BAJTŮ; velká písmena až před ořezem (ß → SS prodlouží řetězec).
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
            let name = src.file_name().ok_or(format!("{p}: bez jména"))?.to_string_lossy().into_owned();
            Ok((src.to_string_lossy().into_owned(), format!("/{name}")))
        })
        .collect::<Result<Vec<_>, String>>()
        .and_then(|t| {
            // dva zdroje se stejným jménem by se na disku slily; BD-R je jednorázové, proto odmítnout předem
            let mut videno = std::collections::BTreeSet::new();
            match t.iter().find(|(_, d)| !videno.insert(d.clone())) {
                Some((_, d)) => Err(format!("dva zdroje se stejným cílem {d}: přejmenuj jeden z nich")),
                None => Ok(t),
            }
        })
}

fn compare_args(t: &[(String, String)]) -> Vec<String> {
    t.iter().flat_map(|(src, dst)| [s("-compare_r"), src.clone(), dst.clone()]).collect()
}

fn burn_data(o: &Opts, dev: &str) -> Result<(), String> {
    if o.args.is_empty() {
        return Err("chybí co vypálit".into());
    }
    let t = targets(&o.args)?;
    let label = volid(o.label.as_deref().unwrap_or_else(|| t[0].1.trim_start_matches('/')));
    let mut a = vec![s("-outdev"), s(dev)];
    if !dev.starts_with("stdio:") {
        a.extend([s("-speed"), speed_arg(&o.speed)]);
    }
    a.extend([
        s("-volid"), label,
        s("-compliance"), s("iso_9660_level=3"),
        s("-rockridge"), s("on"),
        s("-joliet"), s("on"),
        s("-file_size_limit"), s("off"), s("--"),
    ]);
    for (src, dst) in &t {
        a.extend([s("-map"), src.clone(), dst.clone()]);
    }
    a.push(s("-commit"));
    xorriso(&a)?;
    eprintln!("ověřuji obsah disku proti zdroji…");
    verify_tree(dev, &t)
}

fn verify_tree(dev: &str, t: &[(String, String)]) -> Result<(), String> {
    let mut a = vec![s("-indev"), s(dev)];
    a.extend(compare_args(t));
    eprintln!("> xorriso {}", a.join(" "));
    // xorriso při rozdílu v -compare_r vrací 0 (ověřeno 4. 11. 2026), proto rozhoduje jeho výpis
    let out = Command::new("xorriso").args(&a).output().map_err(|e| format!("xorriso nejde spustit: {e}"))?;
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    eprint!("{text}");
    if !out.status.success() {
        return Err(format!("xorriso skončil s {}", out.status));
    }
    posudek(&text, t.len())?;
    eprintln!("OVĚŘENO: obsah disku sedí se zdrojem");
    Ok(())
}

/// Rozhodne z výpisu xorrisa, jestli je disk ověřený. `zdroju` = počet -compare_r v jednom běhu.
fn posudek(text: &str, zdroju: usize) -> Result<(), String> {
    let real = real_diffs(text);
    // fail closed: „Differences detected" bez jediného rozpoznaného řádku = neznámý formát výpisu, ne úspěch
    if text.contains("Differences detected") && tagged(text) == 0 {
        return Err("xorriso hlásí rozdíly, ale výpis nejde rozpoznat: nepovažuji za ověřené".into());
    }
    if real > 0 {
        return Err(format!("OBSAH DISKU SE LIŠÍ OD ZDROJE, {real} rozdílů (viz výpis výše)"));
    }
    // každé -compare_r končí jedním souhrnným řádkem (xorriso opts_a_c.c); „match" u jednoho zdroje
    // nesmí zakrýt „Comparison failed due to error." u jiného
    let souhrnu = text
        .lines()
        .filter(|l| l.contains("match as far as expectable") || l.contains("Differences detected"))
        .count();
    if souhrnu != zdroju {
        return Err(format!("xorriso potvrdil porovnání jen u {souhrnu} z {zdroju} zdrojů, výsledek neznámý"));
    }
    Ok(())
}

/// Rozdílový řádek: "<typ> '<cesta>' (DISK) : <co> : …". ctime/atime se při kopírování a přejmenování mění samy, obsah ne.
fn real_diffs(text: &str) -> usize {
    text.lines()
        .filter_map(|l| l.split_once("(DISK) : ").or_else(|| l.split_once("(ISO) : ")).map(|(_, co)| co))
        .filter(|co| !co.starts_with("st_ctime") && !co.starts_with("st_atime")) // jen pole za tagem, ne cesta
        .count()
}

fn tagged(text: &str) -> usize {
    text.lines().filter(|l| l.contains("(DISK) : ") || l.contains("(ISO) : ")).count()
}

#[cfg(test)]
mod tests {
    use super::{Opts, posudek, real_diffs, run, tagged, volid};

    #[test]
    fn unpack_neprepise_plnou_slozku_ani_soubor() {
        let cil = std::env::temp_dir().join(format!("ba-test-unpack-{}", std::process::id()));
        std::fs::create_dir_all(&cil).unwrap();
        std::fs::write(cil.join("dulezite.txt"), "nepřepsat").unwrap();
        let o = |dest: String| Opts { dev: "/dev/null".into(), speed: "4".into(), label: None, out: None, args: vec!["x.iso".into(), dest] };
        let plna = run("unpack", &o(cil.display().to_string())).unwrap_err();
        assert!(plna.contains("nepřepisuju"), "{plna}");
        let soubor = run("unpack", &o(cil.join("dulezite.txt").display().to_string())).unwrap_err();
        assert!(soubor.contains("nepřepisuju"), "{soubor}");
        assert_eq!(std::fs::read_to_string(cil.join("dulezite.txt")).unwrap(), "nepřepsat");
        std::fs::remove_dir_all(&cil).unwrap();
    }

    const SHODA: &str = "Both file objects match as far as expectable.";

    #[test]
    fn posudek_vsechny_zdroje_sedi() {
        assert!(posudek(SHODA, 1).is_ok());
        assert!(posudek(&format!("{SHODA}\n{SHODA}\n"), 2).is_ok());
        // jen ctime rozdíl = pořád ověřeno
        let ctime = "d '/a' (DISK) : st_ctime :  Nov  4 11:21  <>  Nov  4 11:20\nDifferences detected.";
        assert!(posudek(&format!("{SHODA}\n{ctime}"), 2).is_ok());
    }

    #[test]
    fn posudek_selhane_porovnani_u_jednoho_zdroje_neni_overeni() {
        let text = format!("{SHODA}\nComparison failed due to error.\n");
        assert!(posudek(&text, 2).is_err());
        assert!(posudek(SHODA, 2).is_err(), "chybí souhrn druhého zdroje");
        assert!(posudek("", 1).is_err());
    }

    #[test]
    fn posudek_obsah_lisi_nebo_neznamy_vypis() {
        let obsah = "- '/a.7z' (DISK) : CONTENT  :  differs by at least 1 bytes\nDifferences detected.";
        assert!(posudek(obsah, 1).is_err());
        assert!(posudek("Differences detected.", 1).is_err());
    }

    #[test]
    fn volid_32_bajtu_a_velka_pismena() {
        let v = volid("žluťoučký_kůň_úpěl_ďábelské_ódy_x");
        assert!(v.len() <= 32 && v.starts_with("ŽLUŤOUČKÝ"));
        assert!(volid("straße").len() <= 32);
        assert_eq!(tagged("Differences detected."), 0);
    }

    #[test]
    fn ctime_v_ceste_neni_filtr() {
        let l = "- '/a/st_ctime /x' (DISK) : CONTENT  :  differs\nDifferences detected.";
        assert_eq!(real_diffs(l), 1);
    }

    #[test]
    fn ctime_neni_chyba_obsah_ano() {
        let ctime = "d '/a/b' (DISK) : st_ctime :  Nov  4 11:21  <>  Nov  4 11:20      diff= 112 s\nDifferences detected.";
        assert_eq!(real_diffs(ctime), 0);
        let obsah = "- '/a/velky.7z' (DISK) : CONTENT  :  differs by at least 1 bytes. First at 5367042944\nDifferences detected.";
        assert_eq!(real_diffs(obsah), 1);
        let chybi = "? '/Složka/navic.txt'  (ISO) : cannot find this file in ISO image\n";
        assert_eq!(real_diffs(chybi), 1);
        assert_eq!(real_diffs("Both file objects match as far as expectable."), 0);
    }
}

/// Zpětné čtení: prvních len(obraz) bajtů zařízení se musí shodovat s obrazem.
fn verify_image(dev: &str, image: &Path) -> Result<(), String> {
    let path = dev.strip_prefix("stdio:").unwrap_or(dev);
    let mut a = BufReader::with_capacity(1 << 20, File::open(image).map_err(|e| format!("{}: {e}", image.display()))?);
    let mut b = BufReader::with_capacity(1 << 20, File::open(path).map_err(|e| format!("{path}: {e}"))?);
    let len = std::fs::metadata(image).map_err(|e| e.to_string())?.len();
    let (mut ba, mut bb) = (vec![0u8; 1 << 20], vec![0u8; 1 << 20]);
    let mut done = 0u64;
    while done < len {
        let n = ((len - done) as usize).min(ba.len());
        a.read_exact(&mut ba[..n]).map_err(|e| format!("čtení obrazu: {e}"))?;
        b.read_exact(&mut bb[..n]).map_err(|e| format!("čtení disku u bajtu {done}: {e}"))?;
        if ba[..n] != bb[..n] {
            let off = ba[..n].iter().zip(&bb[..n]).position(|(x, y)| x != y).unwrap_or(0);
            return Err(format!("NESHODA na bajtu {}", done + off as u64));
        }
        done += n as u64;
    }
    eprintln!("OVĚŘENO: {len} bajtů disku sedí s obrazem");
    Ok(())
}

fn run(cmd: &str, o: &Opts) -> Result<(), String> {
    let dev = o.dev.as_str();
    match cmd {
        "info" => xorriso(&[s("-outdev"), s(dev), s("-toc"), s("-list_speeds")]),
        "data" => burn_data(o, dev),
        "makeiso" => {
            let out = o.out.as_ref().ok_or("chybí -o <out.iso>")?;
            if out.exists() {
                return Err(format!("{} už existuje, nepřepisuju", out.display()));
            }
            burn_data(o, &format!("stdio:{}", out.display()))
        }
        "iso" => {
            let [img] = o.args.as_slice() else { return Err("ba iso <obraz.iso>".into()) };
            let mut a = vec![s("-as"), s("cdrecord"), s("-v"), format!("dev={dev}")];
            if !dev.starts_with("stdio:") {
                a.push(format!("speed={}", o.speed));
            }
            a.extend([s("-dao"), img.clone()]);
            xorriso(&a)?;
            eprintln!("ověřuji zpětným čtením…");
            verify_image(dev, Path::new(img))
        }
        "verify" => match o.args.as_slice() {
            [img] if img.ends_with(".iso") && Path::new(img).is_file() => verify_image(dev, Path::new(img)),
            [] => Err("ba verify <cesta>... | <obraz.iso>".into()),
            paths => verify_tree(dev, &targets(paths)?),
        },
        "copy" => {
            let [out] = o.args.as_slice() else { return Err("ba copy <out.iso>".into()) };
            if Path::new(out).exists() {
                return Err(format!("{out} už existuje, nepřepisuju"));
            }
            xorriso(&[s("-indev"), s(dev), s("-check_media"), format!("data_to={out}"), s("--")])
        }
        "unpack" => {
            let [img, dest] = o.args.as_slice() else { return Err("ba unpack <obraz.iso> <cil>".into()) };
            // xorriso při rozbalení přepíše existující soubory (výchozí -overwrite nondir), proto jen do prázdné/nové složky
            if Path::new(dest).exists() && std::fs::read_dir(dest).map_or(true, |mut d| d.next().is_some()) {
                return Err(format!("{dest} už existuje a není prázdná složka, nepřepisuju"));
            }
            xorriso(&[s("-osirrox"), s("on"), s("-indev"), img.clone(), s("-extract"), s("/"), dest.clone()])
        }
        "erase" => xorriso(&[s("-outdev"), s(dev), s("-blank"), s("as_needed")]),
        _ => Err(format!("neznámý příkaz {cmd}\n\n{HELP}")),
    }
}

fn main() -> ExitCode {
    let mut it = std::env::args().skip(1);
    let Some(cmd) = it.next().filter(|c| !matches!(c.as_str(), "-h" | "--help" | "help")) else {
        println!("{HELP}");
        return ExitCode::SUCCESS;
    };
    match parse(it).and_then(|o| run(&cmd, &o)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("CHYBA: {e}");
            ExitCode::FAILURE
        }
    }
}
