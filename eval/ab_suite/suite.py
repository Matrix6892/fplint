"""Common, arm-independent execution and acceptance scoring."""
import os
import re
import shutil
import signal
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parent
TASKS = tuple(sorted(p.name for p in (ROOT / "tasks").iterdir() if p.is_dir()))
IGNORE = shutil.ignore_patterns(".git", "target", "__pycache__")


def copy_crate(source, dest):
    def ignore(parent, names):
        skip = IGNORE(parent, names)
        for name in names:
            if name not in skip and (Path(parent) / name).is_symlink():
                raise ValueError("submission contains symlink: " + name)
        return skip

    shutil.copytree(source, dest, ignore=ignore)


def run(cwd, *args, timeout=60):
    env = dict(os.environ, CARGO_NET_OFFLINE="true", CARGO_BUILD_JOBS="1",
               CARGO_TARGET_DIR=str(cwd.parent / "target"), CARGO_TERM_COLOR="never",
               RUST_TEST_THREADS="1")
    proc = subprocess.Popen(args, cwd=cwd, env=env, start_new_session=True,
                            stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    try:
        output, _ = proc.communicate(timeout=timeout)
    except subprocess.TimeoutExpired:
        os.killpg(proc.pid, signal.SIGKILL)
        output, _ = proc.communicate()
        return {"exit": None, "timeout": True, "output": output.decode(errors="replace")}
    return {"exit": proc.returncode, "timeout": False, "output": output.decode(errors="replace")}


def oracle(task):
    return ROOT / "hidden" / (task + "_hidden.rs")


def test_names(task):
    return set(re.findall(r"#\[test\]\s*fn (\w+)\(", oracle(task).read_text()))


def acceptance(crate, task):
    dst = crate / "tests" / "hidden_acceptance.rs"
    dst.parent.mkdir(exist_ok=True)
    shutil.copyfile(oracle(task), dst)
    result = run(crate, "cargo", "test", "--offline", "--test", "hidden_acceptance",
                 "--", "--format", "pretty", "--test-threads=1")
    outcomes = dict(re.findall(r"^test (\w+) \.\.\. (ok|FAILED|ignored)$",
                               result["output"], re.MULTILINE))
    names = test_names(task)
    passed = sum(outcomes.get(n) == "ok" for n in names)
    return dict(result, hidden_passed=passed, hidden_total=len(names), outcomes=outcomes,
                all_pass=bool(names and result["exit"] == 0 and passed == len(names)))
