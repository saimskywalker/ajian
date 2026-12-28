## What this changes

<!-- One or two sentences. What is different after this merges? -->

## Why

<!-- The problem it solves. Link the issue: Closes #<n> -->

## Checklist

- [ ] `cargo fmt --all -- --check` leaves no diff
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` is clean
- [ ] `cargo test --workspace` passes
- [ ] New parsers or structures have a fuzz target
- [ ] If this changes recovery or repair: benchmark before and after below
- [ ] If this fixes a bug: there is a test that fails without the fix
- [ ] Nothing in recovery or repair can write to a source

### Benchmark

<!-- For recovery or repair changes: the rows of bench/ results that moved. -->
