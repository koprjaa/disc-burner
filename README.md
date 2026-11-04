# disc-burn

`ba`: burning BD-R/DVD on Linux via `xorriso`, every burn ends with a read-back verification. Replaces the BurnAware `ba.cmd` from Windows.

```
ba info
ba data disc_27.7z --label ARCHIVE_27 --speed 4   # RITEK media: --speed 2
ba iso image.iso
ba verify disc_27.7z
```

`ba --help` lists all commands. Needs `xorriso` (libisoburn).

License: AGPL-3.0-or-later.
