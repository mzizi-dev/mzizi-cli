# Contributing

Open a pull request into `main`. Every pull request names an issue (`Closes #n`, `Refs #n`,
or `No issue: <reason>`) and adds an entry under `## [Unreleased]` in `CHANGELOG.md`.

Before you push, run the same gate CI runs:

```sh
cargo run -- ready          # all of it, or one by one:
cargo fmt -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
node --test npm/test/
```

Rules specific to this repo:

- The port of the TypeScript CLI (0.13.0) is done. A change to what a command prints or exits
  with is a change to its interface: say so in the changelog.
- No live network in tests. Record the response once under `tests/fixtures/recorded/`.
- No OpenSSL, no JavaScript runtime in the Rust binary; TLS is rustls.
- Every GitHub Action is pinned to a full commit SHA with the version in a comment.
- Nothing is published from a pull request. Releases come from a tag, by the release workflow.
