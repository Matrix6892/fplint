#!/usr/bin/env python3
"""Export standalone T0 and T2 starts from the same frozen task inputs."""

import argparse
import hashlib
import os
from pathlib import Path
import shlex
import shutil
import tempfile

from suite import ROOT, SEAL, TASKS, copy_crate

STARTER_INPUTS = {"Cargo.toml", "Cargo.lock", "PROMPT.md", "src", "fixtures", SEAL}
POLICY = ("fplint.toml", "clippy.toml")


def check_t0(t0):
    # Resolve symlinked parents and treat dangling instruction symlinks as contamination.
    for directory in (t0.resolve(), *t0.resolve().parents):
        candidate = directory / "AGENTS.md"
        if os.path.lexists(candidate):
            raise ValueError(f"T0 inherits instructions from {candidate}")
    for task in TASKS:
        candidate = t0 / task / "AGENTS.md"
        if os.path.lexists(candidate):
            raise ValueError(f"T0 task contains instructions at {candidate}")


def export(output, agents, binary):
    if os.path.lexists(output):
        raise ValueError(f"choose a new output path: {output}")
    output = output.resolve()
    check_t0(output / "t0")
    agent_instructions = agents.read_bytes()
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix=".ab-export-", dir=output.parent) as scratch:
        stage = Path(scratch) / "suite"
        tool_dir = stage / "t2-tools" / "bin"
        tool_dir.mkdir(parents=True)
        shutil.copy2(binary, tool_dir / "fplint")
        for task in TASKS:
            source = ROOT / "tasks" / task
            unexpected = {path.name for path in source.iterdir()} - STARTER_INPUTS
            if unexpected:
                raise ValueError(f"unexpected starter inputs for {task}: {sorted(unexpected)}")
            if any(source.rglob("AGENTS.md")):
                raise ValueError(f"starter contains nested instructions: {task}")
            t0 = stage / "t0" / task
            t2 = stage / "t2" / task
            copy_crate(source, t0)
            copy_crate(t0, t2)
            (t2 / "AGENTS.md").write_bytes(agent_instructions)
            for name in POLICY:
                shutil.copyfile(ROOT / "policy" / name, t2 / name)
        check_t0(stage / "t0")
        stage.rename(output)
    check_t0(output / "t0")


def instructions(output):
    for name, path in (("T2 AGENTS.md", output / "t2" / TASKS[0] / "AGENTS.md"),
                       ("T2 fplint", output / "t2-tools" / "bin" / "fplint")):
        print(f"{name} SHA-256 {hashlib.sha256(path.read_bytes()).hexdigest()}")
    print("T0 ancestor AGENTS.md check passed. Select one task and use separate fresh contexts.")
    print("Set TASK to the requested ID. Deliver only that arm's task and, for T2, its tool directory.")
    print("Give each runner PROMPT.md verbatim and use the same model, seed, toolchain and budgets.")
    print("Keep the export root, other arms, oracles and prior runs outside each runner's access.")
    for arm in ("t0", "t2"):
        print(f"\n{arm.upper()}\ncd {shlex.quote(str(output / arm))}/\"$TASK\"")
        if arm == "t2":
            print(f'export PATH={shlex.quote(str(output / "t2-tools" / "bin"))}:"$PATH"')
            print("fplint --no-clippy src")
        print("cargo test --offline --locked")
    print("\nFreeze first-ready submissions under runs/<arm>/<task> for offline grading.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    parser.add_argument("--agents", type=Path, default=ROOT.parents[1] / "AGENTS.md")
    parser.add_argument("--fplint", default="fplint")
    args = parser.parse_args()
    binary = shutil.which(args.fplint)
    if binary is None or not args.agents.is_file():
        parser.error("expected an executable fplint and a frozen T2 AGENTS.md")
    try:
        export(args.output, args.agents, Path(binary))
    except (OSError, ValueError) as error:
        parser.error(str(error))
    instructions(args.output.resolve())


if __name__ == "__main__":
    main()
