"""Exercise both controls for every oracle in independent scratch crates."""
import tempfile
from pathlib import Path

from suite import ROOT, TASKS, acceptance, copy_crate, run, test_names
import shutil


def main():
    valid = len(TASKS) == 6
    for task in TASKS:
        for reference in (False, True):
            with tempfile.TemporaryDirectory(prefix="ab-control-") as scratch:
                crate = Path(scratch) / "crate"
                copy_crate(ROOT / "tasks" / task, crate)
                if reference:
                    shutil.copytree(ROOT / "reference" / task, crate, dirs_exist_ok=True)
                check = run(crate, "cargo", "check", "--offline")
                result = acceptance(crate, task)
                # A compilation error, panic abort, or timeout cannot prove discrimination.
                outcomes = result["outcomes"]
                ran_all = set(outcomes) == test_names(task)
                ok = check["exit"] == 0 and ran_all and (
                    result["all_pass"] if reference else
                    result["exit"] == 101 and "FAILED" in outcomes.values())
                label = "reference" if reference else "starter"
                print(f"{task} {label}: check={check['exit']} hidden="
                      f"{result['hidden_passed']}/{result['hidden_total']} "
                      f"{'OK' if ok else 'INVALID'}", flush=True)
                if not ok:
                    print(check["output"], result["output"])
                    valid = False
    return 0 if valid else 1


if __name__ == "__main__":
    raise SystemExit(main())
