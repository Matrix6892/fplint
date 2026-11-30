# Cursor

Save the following block as `.cursor/rules/fplint.mdc`. Keep the executable
scripts in the project’s `hooks/` directory. [Cursor project rules](https://cursor.com/docs/rules)

```mdc
---
description: Check Rust edits and verify the complete Cargo project before handoff
alwaysApply: true
---

After editing Rust, run `hooks/post-edit.sh` in the project root with each edited
.rs path as a separate quoted argument. Fix reported issues and rerun the check.
Before handoff, run `hooks/pre-handoff.sh` and include its outcome in the summary.
```
