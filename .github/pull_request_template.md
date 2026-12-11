## Problem

<!-- What is wrong or missing, in a sentence or two. Link the issue it answers. -->

## Change

<!-- What you changed, and why this is the fix. -->

## Scope

<!-- What this change does not touch. -->

## How it ran

<!-- The real run and its output: the command the change touched, run against an isolated
stack as ".qoop/workflow.md" shows under "Verify where it runs", with its output pasted.
A screenshot for anything visual. Say what you could not check. -->

## Checks

- [ ] `cargo fmt --all --check`
- [ ] `cargo clippy --workspace --all-targets --locked -- -D warnings`
- [ ] `uv run --no-project python scripts/check-prose.py`
- [ ] the tests I touched, then `cargo test --workspace --locked`
- [ ] one change in this pull request, rebased onto the current `main`
