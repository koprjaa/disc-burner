# disc-burner

Burns BD-R and DVD discs on Linux and verifies every burn.

[![CI](https://github.com/koprjaa/disc-burner/actions/workflows/ci.yml/badge.svg)](https://github.com/koprjaa/disc-burner/actions/workflows/ci.yml)
[![License: AGPL-3.0-or-later](https://img.shields.io/badge/license-AGPL--3.0--or--later-blue.svg)](LICENSE)

## What it does

`ba` wraps `xorriso`. After a data burn it compares the disc with the source files, and after an image burn it reads the disc back byte by byte. A difference makes the command fail. It never overwrites an existing image or a non-empty folder.

## Install

Needs Rust and `xorriso` (libisoburn).

```bash
cargo install --path .
```

## Use

```bash
ba info
ba data backup.7z --label ARCHIVE_27 --speed 4
ba iso image.iso
ba verify backup.7z
```

A good burn ends with `VERIFIED: disc contents match the source`. If anything differs, `ba` prints the differing files and exits with code 1:

```
ERROR: DISC CONTENTS DIFFER FROM THE SOURCE, 2 differences (see output above)
```

`ba --help` lists all commands. The drive defaults to `/dev/sr0`; change it with `--dev` or `BA_DEV`. Pass `--dev stdio:/path/test.iso` to try it without a disc.

## License

AGPL-3.0-or-later.
