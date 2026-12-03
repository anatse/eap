# Contributing

Use Rust 1.98.1 with Clippy and Node.js 22.23.1. On Debian or Ubuntu, install `build-essential cmake pkg-config libssl-dev libsasl2-dev zlib1g-dev`.

```sh
rustup toolchain install 1.98.1 --profile minimal --component clippy
cargo +1.98.1 fetch --locked
make pr CARGO='cargo +1.98.1'
```

Describe the behavior change and verification in your pull request. For changes to a capability, link the relevant [OpenSpec](openspec/specs/) requirement or proposal. Use the [deployment guide](docs/ru/manual/13-devops-and-deployment.md) if your test needs the complete stack.
