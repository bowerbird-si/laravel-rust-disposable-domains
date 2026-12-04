# Conformance

PHP is the oracle. The pinned PHP project in `php/` runs every case in `cases/` through
`propaganistas/laravel-disposable-email` 3.0.1 inside an isolated Orchestra Testbench application
per case, and writes the deterministic outputs to `fixtures/`.

```text
conformance/
├── cases/       inputs, one JSON file per group, each case with a stable id and ability
│   └── sources/ local JSON files used by offline fetcher and update-command cases
├── php/         Composer project pinning propaganistas/laravel-disposable-email 3.0.1 + Laravel 13
├── fixtures/    PHP's output, generated and committed, with manifest.json provenance
└── generate.sh  the regeneration command named in parity.toml
```

## Fixture count rule

`[fixtures] count` in `parity.toml` is the total number of case entries in `cases` across all
generated group files in `conformance/fixtures/*.json` (excluding `manifest.json` and any
hand-maintained files such as `differences.json`).

## Regeneration

Regenerate inside the pinned FrankenPHP 8.5 image (`[environment] image` in `parity.toml`):

```sh
scripts/kit parity regenerate
scripts/kit parity check     # fails if committed fixtures differ byte-for-byte
```

Never edit generated fixture files by hand.
