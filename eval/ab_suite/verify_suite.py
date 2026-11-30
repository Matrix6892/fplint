"""Exercise both controls for every oracle in independent scratch crates."""
import argparse
import shutil
import tempfile
from pathlib import Path

from suite import (ROOT, SEALED_TASK, TASKS, acceptance, check_seal, copy_crate,
                   copy_reference, run, test_names)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fplint", default="fplint")
    args = parser.parse_args()
    binary = shutil.which(args.fplint)
    if binary is None:
        parser.error("expected an executable fplint for the sealed task")
    binary = Path(binary).resolve()
    if set(TASKS) != {path.name for path in (ROOT / "tasks").iterdir() if path.is_dir()}:
        raise RuntimeError("task registry and starter directories differ")
    controls = 0
    for task in TASKS:
        for reference in (False, True):
            with tempfile.TemporaryDirectory(prefix="ab-control-") as scratch:
                crate = Path(scratch) / "crate"
                if reference:
                    copy_reference(task, crate)
                else:
                    copy_crate(ROOT / "tasks" / task, crate)
                check = run(crate, "cargo", "check", "--offline", "--locked")
                result = acceptance(crate, task)
                # A compilation error, panic abort, or timeout cannot prove discrimination.
                outcomes = result["outcomes"]
                ran_all = set(outcomes) == test_names(task) and "ignored" not in outcomes.values()
                ok = check["exit"] == 0 and ran_all and (
                    result["all_pass"] if reference else
                    result["exit"] == 101 and "FAILED" in outcomes.values())
                if task == SEALED_TASK:
                    seal = check_seal(crate, binary)
                    if seal["exit"] != 0:
                        print(seal["output"])
                        ok = False
                if task == "t8_borrow_mut_conflict" and not reference:
                    fixture = run(crate, "rustc", "--edition", "2021", "--crate-type", "lib",
                                  "--emit", "metadata", "--out-dir", str(crate.parent),
                                  "fixtures/borrow_conflict.rs")
                    if fixture["exit"] != 1 or "error[E0502]" not in fixture["output"]:
                        print(fixture["output"])
                        ok = False
                label = "reference" if reference else "starter"
                print(f"{task} {label}: check={check['exit']} hidden="
                      f"{result['hidden_passed']}/{result['hidden_total']} "
                      f"{'OK' if ok else 'INVALID'}", flush=True)
                if not ok:
                    print(check["output"], result["output"])
                controls += ok
    total = 2 * len(TASKS)
    print(f"{controls}/{total} controls calibrated")
    return 0 if controls == total else 1


if __name__ == "__main__":
    raise SystemExit(main())
