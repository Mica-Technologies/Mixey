# Vendored third-party code

| Folder | Project | Version | License |
|---|---|---|---|
| `signalsmith-stretch/` | [Signalsmith Stretch](https://github.com/Signalsmith-Audio/signalsmith-stretch) | 1.3.1 | MIT (see its `LICENSE.txt`) |
| `signalsmith-linear/` | [Signalsmith Linear](https://github.com/Signalsmith-Audio/linear) | as bundled with Stretch 1.3.1 | MIT (see its `LICENSE.txt`) |

Both are header-only C++ libraries, copied unmodified from the copies bundled in the
`signalsmith-stretch` 0.1.3 crate on crates.io. Only the headers, licences and READMEs are kept
(demo programs, web builds and tests are left out). Mixey compiles them through its own small
C shim (`../shim/stretch_shim.cpp`) with the `cc` crate, so no libclang/bindgen is needed.

To update: replace these files with a newer upstream release, keep the licences, and run
`cargo test -p mixey-voice`.
