# CLAUDE.md

See [README.md](README.md).

## Language Server And Formatting

Language server: `rust-analyzer`.

Format, lint and test:

```bash
cargo fmt
cargo clippy --all-targets -- -D warnings
cargo test
```

## Conventions

Code:
- Prefer simple flow and short names.
- Prefer less code when behavior stays clear.
- Use comments for non-obvious behavior only.
- Keep hardware, audio, and manual tests opt-in.

Docs:
- Use short phrases over descriptive sentences.
- Use examples over long descriptions.
- Keep facts current with the code.
- Avoid speculative EVO 8 claims unless they are marked as validation notes.
