# AGENTS.md: mzizi-cli

The Mzizi CLI, in Rust: one binary, `mz` (owner decision, #1). Crate `mzizi-cli`, binary
`mz`, with `mzizi` and `fundi` as deprecated compatibility names. The npm package
`@nyuchi/mzizi-cli` stays, as a thin launcher in `npm/` that runs the Rust binary.

- The port of the TypeScript CLI 0.13.0 is done (#1, #3). `docs/porting/` keeps the parity
  results and the vitest-to-Rust test maps.
- The language commands (`mz check`, `fix`, ...) are here, in `src/lang.rs`, over the
  `mzizi-lang-compiler` library that `mzizi-dev/mzizi` publishes; the spacing-floor check is
  `mz floor`. `mz chaos run` is `src/chaos/`, over the registry's `mzizi-chaos-engine` crate.
- Env prefix `MZ_` (the language repo's convention); the old `MZIZI_*` names are deprecated
  fallbacks. Config under `$XDG_CONFIG_HOME/mz/`.
- Rust only for the tool. No OpenSSL, no JS runtime, tests never use the network.
- Never publish (crates.io, npm) or tag from an agent; releases come from a tag through
  `.github/workflows/release.yml`.
- Commits in this repo: `git -c commit.gpgsign=false commit`.
