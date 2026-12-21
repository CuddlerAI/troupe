# Contributing to Troupe

We develop Troupe in a private repository and publish a one-way source snapshot for each release. We do not currently accept or merge external pull requests. Changes made directly in this repository would be lost on the next sync.

Use [GitHub Issues](https://github.com/CuddlerAI/troupe/issues/new/choose) to report a bug or suggest a feature. Include the release, operating system, and the smallest example that shows the problem. Describe the intended outcome for feature requests. Remove private repository names, paths, and credentials. Report suspected vulnerabilities through [the private reporting process](SECURITY.md).

## Build and test a snapshot

Use a Git checkout. Install Git, Make, Bash, ShellCheck, rustup, and Node.js with npm. The repository selects Rust using `rust-toolchain.toml`. With nvm, run `nvm install` and `nvm use` to select the version in `.nvmrc`. See the [desktop build instructions](README.md#build-troupeapp-from-source) for packaging on macOS.

On Linux, use Python 3.11, procps, a C compiler, and the [pinned herdr-core release](README.md#connect-a-control-plane). Full tests use Linux process information from `/proc`. The layout checks use headless Chromium.

```sh
export ELECTRON_SKIP_BINARY_DOWNLOAD=1
make install
make check-static
make check-contract
make check
npx playwright-core install chromium-headless-shell
make layout-check
```

The static checks include type checking, formatting, and source rules. The contract check compares generated artifacts with the committed versions. The full suite runs the backend, client, and isolated terminal tests. For a custom comparison point, set `CONTRACT_BASE` to a commit in your checkout. A standalone snapshot compares local edits with `HEAD`.
