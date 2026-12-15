# RelayKit

![Rust CI](https://github.com/Arax7X/relaykit/actions/workflows/rust.yml/badge.svg)

RelayKit is an original Rust CLI for routing structured signals to named destinations. It is a local routing planner, not a Discord bot or webhook client.

## Features

- Add and list normalized signal routes
- Assign route priorities
- Dispatch structured `key=value` fields
- Deduplicate destination matches
- Export route and dispatch data as JSON

## Usage

```bash
cargo run -- add-route --signal trade-open --destination "#urgent" --priority 10
cargo run -- add-route --signal trade-open --destination "#audit"
cargo run -- dispatch --signal trade-open --field symbol=EURUSD --field side=BUY
cargo run -- routes
cargo run -- --json dispatch --signal trade-open
```

Routes are stored in the local `relaykit.jsonl` file. The file is excluded from Git.

## Development

```bash
cargo test
cargo fmt --check
cargo clippy -- -D warnings
```
