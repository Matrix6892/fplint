# Codex and T3 Code

Put the scripts in the project’s `hooks/` directory with their executable bits set.
Append the following instructions to the root `AGENTS.md` for Codex, including Codex sessions in T3 Code.

```markdown
After each edit, run `hooks/post-edit.sh` from the project root with the paths
of all edited Rust files as separate quoted arguments. Exit 1 requires a code
fix. Exit 2 means the check was incomplete. Inspect the diagnostic and retry.
Before handoff run `hooks/pre-handoff.sh` and report the gate that failed or passed.
```

For example, a multi-file edit takes one subprocess invocation.

```sh
hooks/post-edit.sh 'src/domain/price.rs' 'src/rows.rs'
hooks/pre-handoff.sh
```

These are agent instructions. Use the same pre-handoff script as a CI step for enforcement.

For Claude Code, merge `claude-code.json` into `.claude/settings.json` and install
`jq`. The adapter reads the edited path from the hook event and sends failed
checks to Claude on stderr with hook exit 2. Run the handoff script from the
project root before completion. [Claude Code hooks](https://code.claude.com/docs/en/hooks)
