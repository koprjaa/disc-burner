# disc-burner

Burns and verifies BD-R and DVD discs on Linux, and prepares encrypted archive discs.

[![CI](https://github.com/koprjaa/disc-burner/actions/workflows/ci.yml/badge.svg)](https://github.com/koprjaa/disc-burner/actions/workflows/ci.yml)
[![License: AGPL-3.0-or-later](https://img.shields.io/badge/license-AGPL--3.0--or--later-blue.svg)](LICENSE)

## What it does

`ba` wraps `xorriso`. After a data burn it compares the disc with the source files, and after an image burn it reads the disc back byte by byte. A difference makes the command fail. It never overwrites an existing image or a non-empty folder.

For long-term archives it also runs the whole pipeline around the burn:

1. `pack` splits folders onto discs. A folder larger than a disc is split by its subfolders, and the discs are filled largest item first.
2. `encrypt` writes one AES-256 7z archive per disc with encrypted file names. Each disc gets its own random password, stored in a file only you can read. Passwords are handed to 7z on stdin, never on the command line.
3. `par2` adds 10 % recovery data, so an archive with a few bad sectors can still be repaired.
4. `archive` refuses a disc that is not blank or too small, burns the archive and its recovery files, verifies, and records the disc in a ledger.
5. `label` draws a print label with a capacity ring by top-level folder, and `print` masks it to the printable ring and sends it to a disc printer over IPP.
6. `prune` deletes the originals of a disc, but only after the ledger shows a verified burn, and only if every file is in the archive with the same size and CRC. Files you excluded from the archive are kept.

| Label | Print preview |
|---|---|
| ![Disc label](docs/label.png) | ![Print preview on the tray](docs/print-preview.png) |

## Install

Needs Rust and `xorriso` (libisoburn). The archive pipeline also uses `7z` (p7zip) and `par2` (par2cmdline). Printing needs `ipptool` (CUPS).

```bash
cargo install --path .
ba doctor
```

## Use

```bash
ba info
ba data backup.7z --label BACKUP_27 --speed 4
ba iso image.iso
ba verify backup.7z
```

An archive run, with the state kept in `./ba-work`:

```bash
ba pack ~/archive/photos ~/archive/music --root ~/archive --cap 20G --exclude-file exclude.txt
ba encrypt
ba par2
ba archive 1
ba label --disc 1 --font RobotoCondensed-Regular.ttf --source "Family archive"
ba print 1 --printer ipp://printer.local/ipp/print
ba prune 1          # lists what would go
ba prune 1 --yes
```

`ba par2 verify --dir /mnt/disc` checks an old disc against its recovery data, and `ba par2 repair` fixes a copied archive. `--notify CMD` runs `CMD "<message>"` when a burn finishes or fails. `ba --help` lists all commands. The drive defaults to `/dev/sr0`; change it with `--dev` or `BA_DEV`. Pass `--dev stdio:/path/test.iso` to try everything without a disc.

## License

AGPL-3.0-or-later.
