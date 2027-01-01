# mz

The Mzizi CLI, in Rust. One binary, `mz`. Start with a component:

```sh
npx @nyuchi/mzizi-cli add button    # one shot, no install
mz add button                       # once it is installed
mz add profile                      # a whole set: every part of a profile page, with its styles
```

`mz add` reads the Mzizi registry at api.mzizi.dev, works out what your project is (Rust, React,
Astro, Swift or Kotlin) and installs the Mzizi component that fits it, with everything it depends on. No account and no
API key. **The full guide is [docs.mzizi.dev/toolchain/cli](https://docs.mzizi.dev/toolchain/cli).**

| Command                                                                           | What it does                                                                             |
| --------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------- |
| `mz add <name...>`                                                                | Installs components or a whole set, or the `resilience`, `chaos` or `harness` library    |
| `mz update [name...]`                                                             | Finds old parts, token values and styles, and replaces what nobody changed               |
| `mz ready`                                                                        | Runs every check the project has, before a push                                          |
| `mz floor [path...]`                                                              | Checks your source against the Bundu spacing floor                                       |
| `mz chaos run <plan.json>`                                                        | Breaks a service's dependency on purpose, from a seed, and says whether the service held |
| `mz check`, `fix`, `contract`, `outline`, `hash`, `ir`, `build`, `run`, `harness` | The Mzizi language, on `.mz` files                                                       |
| `mz explore`, `plan`, `chat`                                                      | The fundi architecture agent                                                             |

`mz <command> --help` describes each one. This repository is public, Apache-2.0, and a Bundu
Foundation project. `mz` is on npm as `@nyuchi/mzizi-cli` and on crates.io as `mzizi-cli`.

## Sets

A set is a whole piece of an app: `shell`, `profile`, `chat`, `tasks`, `payments` or `events`. In an
Astro project:

```sh
mz add profile
```

writes the parts to `src/components/mzizi/` and the stylesheets they need to `src/styles/mzizi/`,
with Mzizi's colours and spacing if the project has none. Load the styles once, in your layout:

```astro
---
import "../styles/mzizi/index.css";
import ProfileCard from "../components/mzizi/mzizi-profile-card.astro";
---
<ProfileCard name="Tariro Moyo" handle="@tariro" detail="Mutare" switchHref="/settings" />
```

Tailwind is not needed. Where a part carries utility classes and the project has no Tailwind, `mz` writes
the styles of just those classes to `styles/mzizi/classes.css`.

A React project gets the same set as `.tsx` in `components/ui/`, and a Rust project gets the crate's
`cargo add` line. A part that is not ready for your kind of project yet is named and left out.

`mz add` keeps a record in `mz.lock`: which file came from which part, and a fingerprint of it as it
was written. Commit it. A file you have changed is never replaced unless you pass `--overwrite`.

## Updates

```sh
mz update            # what is old here, and what would change
mz update --diff     # every line of it
mz update --write    # change it
```

`mz update` compares the project with the newest Mzizi and with every release before it:

- **Parts.** A file that is an earlier version, as Mzizi wrote it, is replaced, with any new file it
  needs. A file you changed is named and kept, and `--diff` shows what Mzizi changed in it since. It
  works in a project from before `mz.lock` too. A comment you put above a part, such as where the
  copy came from, is not a change, and it stays. To take Mzizi's own in place of a file you changed,
  `mz add <name> --overwrite` and look at `git diff`.
- **Values.** A token in your own stylesheet that still has an earlier Mzizi value gets today's. A
  value Mzizi never had is yours and is not touched.
- **Styles.** Lines with a style Mzizi no longer allows, such as a thick coloured edge down one side
  of a card, are listed with what to use instead. So are token names that are gone and parts that
  have a new name. Those need a person, so `--write` leaves them.

- **Rust crates.** An old `mzizi-*` crate in `Cargo.toml` is named with the `cargo` command to run.

`mz update --check` exits non-zero when something is old, for CI. `mz update button` looks at one part.

## Before a push

```sh
mz ready             # format, lint, types, tests and build, side by side
mz ready --fix       # put right what the tools can, then check
mz ready --list      # what it would run here, and run nothing
mz ready --hook      # run it before every push from now on
```

`mz ready` runs the checks on your own computer, so a push is not what finds the fault and a
workflow is not what pays for it. It has no formatter or linter of its own: it finds what the
project uses.

| Project                         | What runs                                                                                              |
| ------------------------------- | ------------------------------------------------------------------------------------------------------ |
| On Vite+                        | `vp check` (format, lint and types), `vp test`, then the build                                         |
| Other JavaScript and TypeScript | Its own scripts, or Biome, Prettier, ESLint, oxlint, `tsc`, `astro check` and Vitest where it has them |
| Rust                            | `cargo fmt`, `cargo clippy` with no warnings, and `cargo test`                                         |
| `.mz` files                     | `mz check` and `mz contract`                                                                           |
| Any project with `mz.lock`      | `mz floor` on the project's own files                                                                  |

The project's scripts come first: `ci:prepare`, `ci:check`, `ci:test` or `test`, and `ci:build` or
`build`, the same names that the shared GitHub workflow reads. What a `check` script covers is not
run twice.

A whole pass is remembered for that commit, on that computer only, so `mz ready --once` (what the
hook runs) answers at once when nothing has changed. `--only test` and `--skip build` run a part,
which is not remembered as a pass. A Python, Go, Swift or Kotlin project is named and left out.
Browser tests, security scans and checks of workflow files are not part of it.

## Chaos runs

`mz chaos run` puts itself where one of your service's dependencies would be, and answers late, with
a 5xx, or not at all, as a seeded plan says. Your service passes when every answer comes in time,
every error is an [RFC 9457](https://www.rfc-editor.org/rfc/rfc9457) problem document, and it serves
again once the faults stop.

```sh
mz add chaos          # the fault library for your language, and chaos/plan.json
# point your service's dependency at http://127.0.0.1:4010 (the plan's `listen`), start it, then:
ENVIRONMENT=ci mz chaos run chaos/plan.json --target http://localhost:8787/
# or let your own tests decide; they find the dependency's address in MZ_CHAOS_URL:
ENVIRONMENT=ci mz chaos run chaos/plan.json --target "npm test"
```

The nth call to the dependency gets the nth fault, so the same seed gives the same run. It exits 0
when the rules held, 1 when one broke and 2 when the run proved nothing, such as a service that
never called the dependency. It refuses to run in production, and no flag changes that.

## Names

- The binary is `mz`. `mzizi` and `fundi` are the TypeScript CLI's old names; they run the
  same program, print a deprecation note, and keep `check` meaning `floor`.
- Environment: `MZ_MCP_URL`, `MZ_MODEL`, `MZ_AUTH_TOKEN` (the old `MZIZI_*` names still
  work, deprecated). `ANTHROPIC_API_KEY` and `WORKOS_ACCESS_TOKEN` are external names.
- Sign-in token: OS keychain when available (macOS Keychain, Windows Credential Manager, or the Linux Secret Service over D-Bus), else `$XDG_CONFIG_HOME/mz/auth.json` (mode 0600). A headless Linux box has no keychain, so it uses the file.

## Install

See [`docs/install.md`](docs/install.md): `cargo install mzizi-cli`, `install.sh`,
Homebrew, and the npm wrapper `@nyuchi/mzizi-cli`. The latest release is 0.19.1 (30 December 2026).

## Develop

```sh
cargo fmt -- --check
cargo clippy --all-targets -- -D warnings
cargo test
```

Tests never touch the network: registry and MCP responses are recorded fixtures served
from a local socket. The TypeScript CLI this replaced (0.13.0) is gone from its old repository;
`docs/porting/` maps each of its tests to the Rust one, with the parity results.

## Contributing and security

[CONTRIBUTING.md](CONTRIBUTING.md), [SECURITY.md](SECURITY.md),
[CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md). Security reports: `security@nyuchi.com`.
Contact: `support@bundu.org`.
