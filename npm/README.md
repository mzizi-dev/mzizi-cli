# @nyuchi/mzizi-cli

The Mzizi CLI. Install a component from the Mzizi registry, with everything it depends on:

```sh
npx @nyuchi/mzizi-cli add button
npm i -g @nyuchi/mzizi-cli && mz --help
pnpm dlx @nyuchi/mzizi-cli --version
```

It works out whether your project is Rust, React, Astro, Swift or Kotlin, and needs no account and
no API key. The same `mz` checks the Bundu spacing floor (`mz floor`), runs seeded faults against a
service (`mz chaos run`), and carries the Mzizi language (`mz check`, `mz build`, `mz run`).

**Guide:** [docs.mzizi.dev/toolchain/cli](https://docs.mzizi.dev/toolchain/cli).
**Source:** [mzizi-dev/mzizi-cli](https://github.com/mzizi-dev/mzizi-cli), public, Apache-2.0.

This package is a thin launcher for that Rust binary and contains no CLI logic.

Every platform binary is bundled in this one package (macOS arm64 and x64, Linux x64 and arm64
on glibc and musl, Windows x64); the launcher picks yours. Set `MZ_BIN` to use your own binary.
`mzizi` and `fundi` are the old names of `mz`, kept as bins for one release.
Node 18 or later. See [docs/install.md](https://github.com/mzizi-dev/mzizi-cli/blob/main/docs/install.md).
