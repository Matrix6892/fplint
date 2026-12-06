"""Run two green Rust patches against the same Git base (Python 3, Cargo, Git)."""
import json
from pathlib import Path
import subprocess
import tempfile


ROOT = Path(__file__).resolve().parents[2]


def run(cwd, *args, expected=0):
    result = subprocess.run(args, cwd=cwd, capture_output=True, encoding="utf-8",
                            errors="replace")
    if result.returncode != expected:
        raise SystemExit(f"{args} returned {result.returncode}, expected {expected}\n"
                         f"{result.stdout}\n{result.stderr}")
    return result.stdout


def build_fplint():
    output = run(ROOT, "cargo", "build", "--locked", "--offline", "--bin", "fplint",
                 "--message-format=json-render-diagnostics")
    for line in output.splitlines():
        msg = json.loads(line)
        if (msg["reason"] == "compiler-artifact" and msg["target"]["name"] == "fplint"
                and msg.get("executable")):
            return msg["executable"]
    raise SystemExit("Cargo did not report the fplint executable")


def make_base(repo):
    src = repo / "src"
    src.mkdir()
    (repo / "tests").mkdir()
    (repo / ".gitignore").write_text("/target/\n", encoding="utf-8")
    (repo / "Cargo.toml").write_text(
        "[package]\nname='discount'\nversion='0.1.0'\nedition='2021'\n",
        encoding="utf-8")
    before = "pub fn eligible(qty: u32) -> bool { qty > 10 }\n"
    (src / "lib.rs").write_text(before, encoding="utf-8")
    run(repo, "cargo", "generate-lockfile", "--offline")
    run(repo, "git", "init", "-q")
    run(repo, "git", "add", ".")
    run(repo, "git", "-c", "user.name=Demo", "-c", "user.email=demo@example.invalid",
        "-c", "commit.gpgSign=false", "commit", "-qm", "Boundary before the fix")
    base = run(repo, "git", "rev-parse", "HEAD").strip()
    (src / "lib.rs").write_text(before.replace("> 10", ">= 10"), encoding="utf-8")
    return base


def review(repo, binary, base, strict, expected_exit, expected_status):
    args = [binary, "review", "HEAD", "--format", "json"]
    if strict:
        args.append("--require-regression")
    report = json.loads(run(repo, *args, expected=expected_exit))
    rows = report["counterfactual"]
    if len(rows) != 1:
        raise SystemExit(f"Expected one changed test, got {rows}")
    row = rows[0]
    if (row["test"] != "discount_boundary" or row["status"] != expected_status
            or row["base_sha"] != base or report["base_sha"] != base or row["runs"] != "2/2"):
        raise SystemExit(f"Unexpected evidence: {row}")
    return row


def main():
    binary = build_fplint()
    with tempfile.TemporaryDirectory(prefix="fplint-demo-") as tmp:
        repo = Path(tmp)
        base = make_base(repo)
        print(f"Base {base[:12]}   Fix: qty > 10 -> qty >= 10", flush=True)
        for label, qty, status, strict_exit in [
            ("A", 12, "unchanged-behavior", 1),
            ("B", 10, "confirmed-regression (assertion)", 0),
        ]:
            statement = f"assert!(discount::eligible({qty}));"
            (repo / "tests/boundary.rs").write_text(
                f"#[test]\nfn discount_boundary() {{\n    {statement}\n}}\n", encoding="utf-8")
            run(repo, "cargo", "test", "--locked", "--offline")
            review(repo, binary, base, False, 0, status)
            row = review(repo, binary, base, True, strict_exit, status)
            print(f"Patch {label} | qty={qty} | cargo test: passed | {row['status']}"
                  f" | {row['runs']} | --require-regression: exit {strict_exit}", flush=True)
            if label == "B":
                location = row["location"] or ""
                if (not location.startswith("tests/boundary.rs:3:")
                        or f"discount::eligible({qty})" not in row["detail"]):
                    raise SystemExit(f"Missing the boundary assertion: {row}")
                print(f"  {location}  {statement}")


if __name__ == "__main__":
    main()
