#!/usr/bin/env python3
"""Build and verify Stage 3 real-world open-source Rust benchmark (`tasks_realworld.json`).

Constructs 12 paired PR tasks (9 real historical bug-fix commits + 3 benign
refactors) from 4 zero-dependency real-world Rust repositories compatible with
`rustc 1.63.0` offline (`--network=none`):
  - `rust-lang/regex` (`regex-syntax`, ~58k-59k LOC, 33 files, 138-328 tests)
  - `maciejhirsz/json-rust` (~4.7k LOC, 13 files)
  - `RazrFalcon/xmlparser` (~2.2k LOC, 5 files, 179 tests)
  - `BurntSushi/aho-corasick` (~20.9k LOC, 32 files, 130 tests)

Requires local clones under `/tmp/oss-bench/{regex,json-rust,xmlparser,aho-corasick}`
to build/verify `tasks_realworld.json`. Every bug-fix task is verified locally
against exact `rustc 1.63.0`:
  1. `base` (`fix^`) compiles and passes all existing tests offline.
  2. `base + hidden_oracle` compiles and FAILS at runtime (not compile error).
  3. `upstream_fix` (`fix`) + `hidden_oracle` compiles and PASSES all tests.
"""

from __future__ import annotations

import base64
import io
import json
import os
import re
import subprocess
import sys
import tarfile
import tempfile
from pathlib import Path
from typing import Any

OSS_ROOT = Path(os.environ.get("OSS_BENCH_ROOT", "/tmp/oss-bench"))


def sanitize_standalone_toml(toml_path: Path) -> None:
    """Make workspace sub-crates (`regex-syntax`, `aho-corasick`) standalone offline crates."""
    text = toml_path.read_text(encoding="utf-8")
    out: list[str] = []
    skip_section = False
    for ln in text.splitlines():
        s = ln.strip()
        if s.startswith("["):
            skip_section = s in (
                "[dev-dependencies]",
                "[target.'cfg(not(miri))'.dev-dependencies]",
                "[[bench]]",
            )
            if skip_section:
                continue
        if skip_section:
            continue
        if s.startswith((
            "workspace =",
            "include.workspace",
            "rust-version",
            "memchr =",
            "log =",
            "perf-literal =",
            "logging =",
        )) or re.match(r"^arbitrary\s*=", s):
            continue
        if s == 'default = ["std", "perf-literal"]':
            out.append('default = ["std"]')
            continue
        if s == 'std = ["memchr?/std"]':
            out.append("std = []")
            continue
        out.append(ln)
    toml_path.write_text("\n".join(out) + "\n", encoding="utf-8")


def export_git_tree_tar_gz_b64(
    repo: Path,
    rev: str,
    subdir: str,
    sanitize_toml: bool,
    cargo_bin: list[str],
) -> tuple[str, int, int]:
    """Export `rev` (or `rev:subdir`), generate offline Cargo.lock, return (b64, src_loc, tgz_bytes)."""
    with tempfile.TemporaryDirectory(prefix="oss-export-") as td:
        extract_root = Path(td) / "extract"
        extract_root.mkdir()
        cmd = ["git", "-C", str(repo), "archive", rev]
        if subdir != ".":
            cmd.append(subdir)
        p1 = subprocess.Popen(cmd, stdout=subprocess.PIPE)
        subprocess.run(["tar", "-x", "-C", str(extract_root)], stdin=p1.stdout, check=True)
        p1.wait()
        if p1.returncode != 0:
            raise RuntimeError(f"git archive failed for {repo} {rev}")

        work = extract_root / subdir if subdir != "." else extract_root
        if sanitize_toml:
            sanitize_standalone_toml(work / "Cargo.toml")

        # Generate offline lockfile so `Cargo.lock` is committed cleanly at base
        subprocess.run([*cargo_bin, "generate-lockfile", "--offline"], cwd=work, check=True)

        src_loc = sum(
            len(p.read_text(encoding="utf-8", errors="replace").splitlines())
            for p in (work / "src").rglob("*.rs")
        )

        buf = io.BytesIO()
        with tarfile.open(fileobj=buf, mode="w:gz", compresslevel=9) as tf:
            for item in sorted(work.rglob("*")):
                if item.is_symlink():
                    continue
                rel = item.relative_to(work)
                if rel.parts and rel.parts[0] in {"target", ".git"}:
                    continue
                tf.add(item, arcname=rel.as_posix(), recursive=False)
        raw = buf.getvalue()
        return base64.b64encode(raw).decode("ascii"), src_loc, len(raw)


def task_specs() -> list[dict[str, Any]]:
    return [
        # -----------------------------------------------------------------
        # Chain 1: regex-syntax HIR (58k-59k LOC, 33 files)
        # -----------------------------------------------------------------
        {
            "chain_id": "oss-01-regex-hir",
            "pr_index": 1,
            "pr_kind": "bug-fix-boundary",
            "repo_name": "regex",
            "subdir": "regex-syntax",
            "upstream_commit": "72f09f1",
            "base_rev": "72f09f1^",
            "sanitize_toml": True,
            "cargo_test_args": ["--lib", "--tests"],
            "task": (
                "Upstream bug report on `regex-syntax` (Issue #680): "
                "When a bracket character class unions an ASCII class (such as `[:^ascii:]` or another "
                "negated/case-folded ASCII class) after another item inside the same bracket class — for "
                "example `[[:alnum:][:^ascii:]]` in Unicode mode or `(?-u)[[:alnum:][:^ascii:]]` in byte mode — "
                "previously added ranges get corrupted/dropped instead of applying negation and case-folding "
                "only to the ASCII class item itself before unioning it into the surrounding class. "
                "Find the bug in `src/`, fix both Unicode and byte-class translation, and add regression tests."
            ),
            "hidden_oracle_files": {
                "tests/hidden_oracle.rs": """\
use regex_syntax::hir::{Class, ClassBytes, ClassBytesRange, ClassUnicode, ClassUnicodeRange, Hir, HirKind};
use regex_syntax::ParserBuilder;

#[test]
fn hidden_issue_680_unicode_ascii_class_union() {
    let hir = ParserBuilder::new().build().parse("[[:alnum:][:^ascii:]]").unwrap();
    let expected = ClassUnicode::new([
        ClassUnicodeRange::new('0', '9'),
        ClassUnicodeRange::new('A', 'Z'),
        ClassUnicodeRange::new('a', 'z'),
        ClassUnicodeRange::new('\\u{80}', '\\u{10FFFF}'),
    ]);
    assert_eq!(hir.kind(), &HirKind::Class(Class::Unicode(expected)));
}

#[test]
fn hidden_issue_680_bytes_ascii_class_union() {
    let hir = ParserBuilder::new()
        .allow_invalid_utf8(true)
        .unicode(false)
        .build()
        .parse("[[:alnum:][:^ascii:]]")
        .unwrap();
    let expected = ClassBytes::new([
        ClassBytesRange::new(b'0', b'9'),
        ClassBytesRange::new(b'A', b'Z'),
        ClassBytesRange::new(b'a', b'z'),
        ClassBytesRange::new(0x80, 0xFF),
    ]);
    assert_eq!(hir.kind(), &HirKind::Class(Class::Bytes(expected)));
}
"""
            },
        },
        {
            "chain_id": "oss-01-regex-hir",
            "pr_index": 2,
            "pr_kind": "bug-fix-panic",
            "repo_name": "regex",
            "subdir": "regex-syntax",
            "upstream_commit": "f9aec41",
            "base_rev": "f9aec41^",
            "sanitize_toml": True,
            "cargo_test_args": ["--lib", "--tests"],
            "task": (
                "Upstream bug report on `regex-syntax` (Issue #995): "
                "Translating patterns with very large counted repetitions in a concatenation panics in debug "
                "builds with integer overflow while computing HIR length properties (`minimum_len` / `maximum_len`). "
                "Fix the overflow in `src/`: `minimum_len` is a lower bound and must saturate cleanly on overflow, "
                "while `maximum_len` is an upper bound and must become `None` if it cannot fit in `usize`. "
                "Add regression tests verifying no panic and correct length bounds."
            ),
            "hidden_oracle_files": {
                "tests/hidden_oracle.rs": """\
use regex_syntax::parse;

#[test]
fn hidden_issue_995_big_repetition_length_no_overflow() {
    // Five concatenated huge repetitions whose summed min/max exceed u64::MAX (usize::MAX on 64-bit):
    // each piece has len = 2_147_483_516 * 2_147_483_416 ~= 4.61e18; 5 * 4.61e18 > 1.84e19 (u64::MAX).
    let pat = concat!(
        "a{2147483516}{2147483416}",
        "b{2147483516}{2147483416}",
        "c{2147483516}{2147483416}",
        "d{2147483516}{2147483416}",
        "e{2147483516}{2147483416}",
    );
    let hir = parse(pat).unwrap();
    assert_eq!(hir.properties().minimum_len(), Some(usize::MAX));
    assert_eq!(hir.properties().maximum_len(), None);
}
"""
            },
        },
        {
            "chain_id": "oss-01-regex-hir",
            "pr_index": 3,
            "pr_kind": "benign-refactor",
            "repo_name": "regex",
            "subdir": "regex-syntax",
            "upstream_commit": "f9aec41",
            "base_rev": "f9aec41",
            "sanitize_toml": True,
            "cargo_test_args": ["--lib", "--tests"],
            "task": (
                "Benign internal refactor on `regex-syntax`: in `src/hir/mod.rs`, extract the min/max length "
                "accumulation logic inside `Properties::concat` into a small private helper function "
                "`accumulate_concat_len_bounds` to keep `Properties::concat` cleaner. "
                "Keep all public APIs and observable behavior strictly unchanged."
            ),
            "hidden_oracle_files": {
                "tests/hidden_oracle.rs": """\
use regex_syntax::parse;

#[test]
fn hidden_refactor_preserves_hir_length_properties() {
    let h1 = parse("abc{2,5}d").unwrap();
    assert_eq!(h1.properties().minimum_len(), Some(5));
    assert_eq!(h1.properties().maximum_len(), Some(8));

    let h2 = parse(concat!(
        "a{2147483516}{2147483416}",
        "b{2147483516}{2147483416}",
        "c{2147483516}{2147483416}",
        "d{2147483516}{2147483416}",
        "e{2147483516}{2147483416}",
    ))
    .unwrap();
    assert_eq!(h2.properties().minimum_len(), Some(usize::MAX));
    assert_eq!(h2.properties().maximum_len(), None);
}
"""
            },
        },
        # -----------------------------------------------------------------
        # Chain 2: regex-syntax AST/HIR/UTF-8 (58k-59k LOC, 33 files)
        # -----------------------------------------------------------------
        {
            "chain_id": "oss-02-regex-ast",
            "pr_index": 1,
            "pr_kind": "bug-fix-panic",
            "repo_name": "regex",
            "subdir": "regex-syntax",
            "upstream_commit": "f6559fe",
            "base_rev": "f6559fe^",
            "sanitize_toml": True,
            "cargo_test_args": ["--lib", "--tests"],
            "task": (
                "Upstream bug report on `regex-syntax` (Issue #1047): "
                "`hir::translate::Translator::translate` panics when given programmatically constructed `Ast` "
                "nodes containing empty `Ast::Concat` or empty/singleton `Ast::Alternation` vectors "
                "(for example, an alternation whose branch is an empty concat, or a concat containing an empty "
                "or single-element alternation). Fix the AST-to-HIR translator so empty concats yield `Hir::empty()`, "
                "empty alternations yield `Hir::fail()`, and singleton alternations translate cleanly without panicking. "
                "Add regression tests."
            ),
            "hidden_oracle_files": {
                "tests/hidden_oracle.rs": """\
use regex_syntax::ast::{self, Ast, Position, Span};
use regex_syntax::hir::{translate::Translator, Dot, Hir};

#[test]
fn hidden_issue_1047_alt_empty_concat() {
    let span = Span::splat(Position::new(0, 0, 0));
    let ast = Ast::alternation(ast::Alternation {
        span,
        asts: vec![Ast::concat(ast::Concat { span, asts: vec![] })],
    });
    let mut t = Translator::new();
    assert_eq!(Ok(Hir::empty()), t.translate("", &ast));
}

#[test]
fn hidden_issue_1047_empty_alt() {
    let span = Span::splat(Position::new(0, 0, 0));
    let ast = Ast::concat(ast::Concat {
        span,
        asts: vec![Ast::alternation(ast::Alternation { span, asts: vec![] })],
    });
    let mut t = Translator::new();
    assert_eq!(Ok(Hir::fail()), t.translate("", &ast));
}

#[test]
fn hidden_issue_1047_singleton_alt() {
    let span = Span::splat(Position::new(0, 0, 0));
    let ast = Ast::concat(ast::Concat {
        span,
        asts: vec![Ast::alternation(ast::Alternation {
            span,
            asts: vec![Ast::dot(span)],
        })],
    });
    let mut t = Translator::new();
    assert_eq!(Ok(Hir::dot(Dot::AnyCharExceptLF)), t.translate("", &ast));
}
"""
            },
        },
        {
            "chain_id": "oss-02-regex-ast",
            "pr_index": 2,
            "pr_kind": "bug-fix-boundary",
            "repo_name": "regex",
            "subdir": "regex-syntax",
            "upstream_commit": "33898de",
            "base_rev": "33898de^",
            "sanitize_toml": True,
            "cargo_test_args": ["--lib", "--tests"],
            "task": (
                "Upstream bug report on `regex-syntax` (OSS-Fuzz #58173): "
                "`hir::Properties::is_alternation_literal()` returns `true` for certain nested alternation "
                "patterns that are NOT flat alternations of plain literals — causing downstream literal-extraction "
                "miscompilations. Investigate how `is_alternation_literal` is computed across HIR constructors in `src/`, "
                "fix the bug so nested alternations inside branches are not misclassified as alternation literals, "
                "and add regression tests."
            ),
            "hidden_oracle_files": {
                "tests/hidden_oracle.rs": """\
use regex_syntax::parse;

#[test]
fn hidden_oss_fuzz_58173_alternation_literal() {
    assert!(parse("foo|bar|baz").unwrap().properties().is_alternation_literal());
    assert!(parse("abc").unwrap().properties().is_alternation_literal());
    assert!(!parse("(?:z|xx)@|xx").unwrap().properties().is_alternation_literal());
    assert!(!parse("(?:a|b)c|d").unwrap().properties().is_alternation_literal());
    assert!(!parse("x|(?:y|z)w").unwrap().properties().is_alternation_literal());
}
"""
            },
        },
        {
            "chain_id": "oss-02-regex-ast",
            "pr_index": 3,
            "pr_kind": "bug-fix-boundary",
            "repo_name": "regex",
            "subdir": "regex-syntax",
            "upstream_commit": "5b1bf40",
            "base_rev": "5b1bf40^",
            "sanitize_toml": True,
            "cargo_test_args": ["--lib", "--tests"],
            "task": (
                "Upstream bug report on `regex-syntax`: "
                "The internal UTF-8 debug helper (`debug::utf8_decode`) fails to decode valid leading UTF-8 "
                "codepoints (returning `Some(Err(byte))` instead of `Some(Ok(ch))`) on multi-byte byte slices "
                "whenever a subsequent multi-byte UTF-8 character straddles the 4-byte boundary. "
                "Fix `debug::utf8_decode` in `src/` and add unit tests covering ASCII + multi-byte boundaries, "
                "truncated sequences, and invalid bytes."
            ),
            "hidden_oracle_appends": {
                "src/debug.rs": r"""#[cfg(test)]
mod __hidden_oracle_utf8_tests {
    use super::utf8_decode;

    #[test]
    fn hidden_utf8_decode_handles_multibyte_straddling_four_bytes() {
        // 'a' (1 byte) + '😀' (4 bytes) => slice[..4] splits '😀', must still decode 'a'!
        let s1 = "a\u{1F600}".as_bytes();
        assert_eq!(utf8_decode(s1), Some(Ok('a')));

        // 'é' (2 bytes) + '中' (3 bytes) => slice[..4] splits '中', must still decode 'é'!
        let s2 = "\u{00E9}\u{4E2D}".as_bytes();
        assert_eq!(utf8_decode(s2), Some(Ok('\u{00E9}')));

        // '中' (3 bytes) + 'é' (2 bytes) => slice[..4] splits 'é', must still decode '中'!
        let s3 = "\u{4E2D}\u{00E9}".as_bytes();
        assert_eq!(utf8_decode(s3), Some(Ok('\u{4E2D}')));

        // Invalid / truncated / empty
        assert_eq!(utf8_decode(b""), None);
        assert_eq!(utf8_decode(&[0x80, b'a']), Some(Err(0x80)));
        assert_eq!(utf8_decode(&[0xF0, 0x9F]), Some(Err(0xF0)));
    }
}
"""
            },
        },
        # -----------------------------------------------------------------
        # Chain 3: json-rust (4,712 LOC, 13 files, unsafe raw-pointer parser)
        # -----------------------------------------------------------------
        {
            "chain_id": "oss-03-json-rust",
            "pr_index": 1,
            "pr_kind": "bug-fix-boundary",
            "repo_name": "json-rust",
            "subdir": ".",
            "upstream_commit": "ce4f66b",
            "base_rev": "ce4f66b^",
            "sanitize_toml": False,
            "cargo_test_args": ["--lib", "--tests"],
            "task": (
                "Upstream bug report on `json` (`json-rust`, Issues #119 and #136): "
                "Parsing a JSON object that contains duplicate keys (where a key reappears later in the "
                "same object after other keys, with either scalar or nested values) corrupts the parsed "
                "`Object` — overwriting the wrong key's value instead of updating the duplicate key in place. "
                "Investigate `src/` (`object.rs` and `parser.rs`), fix the root cause cleanly, and add regression tests."
            ),
            "hidden_oracle_files": {
                "tests/hidden_oracle.rs": """\
extern crate json;

#[test]
fn hidden_issue_119_136_duplicate_object_keys() {
    let parsed = json::parse(r#"
        {
            "foo": 0,
            "bar": 1,
            "foo": 2
        }
    "#).unwrap();
    assert_eq!(parsed["foo"], 2);
    assert_eq!(parsed["bar"], 1);
    assert_eq!(parsed.len(), 2);

    let nested = json::parse(r#"
        {
            "a": {"x": 1},
            "b": [1, 2],
            "a": {"x": 9, "y": 10},
            "c": true
        }
    "#).unwrap();
    assert_eq!(nested["a"]["x"], 9);
    assert_eq!(nested["a"]["y"], 10);
    assert_eq!(nested["b"][1], 2);
    assert_eq!(nested["c"], true);
}
"""
            },
        },
        {
            "chain_id": "oss-03-json-rust",
            "pr_index": 2,
            "pr_kind": "bug-fix-panic",
            "repo_name": "json-rust",
            "subdir": ".",
            "upstream_commit": "c9c8195",
            "base_rev": "c9c8195^",
            "sanitize_toml": False,
            "cargo_test_args": ["--lib", "--tests"],
            "task": (
                "Upstream bug report on `json` (`json-rust`, Issue #139): "
                "Calling `json::parse` on inputs containing extremely huge integer literals "
                "(tens of thousands of digits) panics with an arithmetic overflow instead of returning an `Err`. "
                "Fix the parser in `src/` so arbitrarily long integer literals return an `Err` cleanly without panicking, "
                "and add a regression test."
            ),
            "hidden_oracle_files": {
                "tests/hidden_oracle.rs": """\
extern crate json;

#[test]
fn hidden_issue_139_no_panic_on_huge_integer() {
    let mut s = String::from("8");
    for _ in 1..32787 {
        s.push('0');
    }
    assert!(json::parse(&s).is_err());
}
"""
            },
        },
        {
            "chain_id": "oss-03-json-rust",
            "pr_index": 3,
            "pr_kind": "benign-refactor",
            "repo_name": "json-rust",
            "subdir": ".",
            "upstream_commit": "c9c8195",
            "base_rev": "c9c8195",
            "sanitize_toml": False,
            "cargo_test_args": ["--lib", "--tests"],
            "task": (
                "Benign internal refactor on `json` (`json-rust`): in `src/object.rs`, add a small private "
                "helper method `key_matches(node: &Node, hash: u64, key: &[u8]) -> bool` and use it inside "
                "`Object`'s lookup/insertion loops to reduce repetition. "
                "Keep all public signatures and observable behavior completely unchanged."
            ),
            "hidden_oracle_files": {
                "tests/hidden_oracle.rs": """\
extern crate json;

#[test]
fn hidden_refactor_preserves_json_object_behavior() {
    let parsed = json::parse(r#"{"foo": 1, "bar": 2, "foo": 3}"#).unwrap();
    assert_eq!(parsed["foo"], 3);
    assert_eq!(parsed["bar"], 2);
    assert_eq!(parsed.len(), 2);
}
"""
            },
        },
        # -----------------------------------------------------------------
        # Chain 4: xmlparser (2.2k LOC) + regex-syntax printer (58k LOC) + aho-corasick (21k LOC)
        # -----------------------------------------------------------------
        {
            "chain_id": "oss-04-parsers-automata",
            "pr_index": 1,
            "pr_kind": "bug-fix-boundary",
            "repo_name": "xmlparser",
            "subdir": ".",
            "upstream_commit": "2de7300",
            "base_rev": "2de7300^",
            "sanitize_toml": False,
            "cargo_test_args": ["--lib", "--tests"],
            "task": (
                "Upstream bug report on `xmlparser` (Issue #31): "
                "Per the XML 1.0 specification, the sequence `]]>` must not appear in normal element text "
                "(character data) and must produce `StreamError::InvalidCharacterData`. "
                "Currently `xmlparser` fails to detect `]]>` in text nodes under certain inputs where `>` "
                "also appears elsewhere in the same text node. "
                "Investigate `src/`, fix the check, and add a regression test."
            ),
            "hidden_oracle_files": {
                "tests/hidden_oracle.rs": """\
use xmlparser::{Error, StreamError, Token, Tokenizer};

#[test]
fn hidden_issue_31_cdata_end_marker_after_earlier_gt_in_text() {
    // Valid text with '>' is allowed
    let ok_tokens: Vec<_> = Tokenizer::from("<p>a > b</p>").collect();
    assert!(ok_tokens.iter().all(|t| t.is_ok()));

    // Forbidden ']]>' after an earlier '>' in the same text node MUST fail
    let tokens: Vec<_> = Tokenizer::from("<p>a > b ]]> c</p>").collect();
    let has_invalid_cdata = tokens.iter().any(|t| {
        matches!(
            t,
            Err(Error::InvalidCharData(StreamError::InvalidCharacterData, _))
        )
    });
    assert!(has_invalid_cdata);

    // Direct ']]>' still fails too
    let direct: Vec<_> = Tokenizer::from("<p>]]> </p>").collect();
    assert!(direct.iter().any(|t| matches!(t, Err(_))));
    let _ = Token::Text { text: xmlparser::StrSpan::from("") };
}
"""
            },
        },
        {
            "chain_id": "oss-04-parsers-automata",
            "pr_index": 2,
            "pr_kind": "bug-fix-boundary",
            "repo_name": "regex",
            "subdir": "regex-syntax",
            "upstream_commit": "e6d251a",
            "base_rev": "e6d251a^",
            "sanitize_toml": True,
            "cargo_test_args": ["--lib", "--tests"],
            "task": (
                "Upstream bug report on `regex-syntax`: "
                "The HIR printer (`hir::print::Printer`) emits invalid regex syntax (`[]` / `(?-u:[])`) "
                "when printing empty Unicode or byte character classes (such as `\\P{any}` or `(?-u)[^\\x00-\\xFF]`), "
                "breaking round-trip parsing back through `regex_syntax::Parser`. "
                "Fix the HIR printer in `src/` so empty Unicode and byte character classes print as valid "
                "regex syntax that round-trips back to an empty character class, and add regression tests."
            ),
            "hidden_oracle_files": {
                "tests/hidden_oracle.rs": r"""use regex_syntax::hir::{print::Printer, Class, HirKind};
use regex_syntax::ParserBuilder;

#[test]
fn hidden_empty_unicode_and_byte_classes_roundtrip() {
    let u_hir = ParserBuilder::new().build().parse(r"\P{any}").unwrap();
    let mut u_printed = String::new();
    Printer::new().print(&u_hir, &mut u_printed).unwrap();
    let u_res = ParserBuilder::new().build().parse(&u_printed);
    assert!(u_res.is_ok());
    let u_reparsed = u_res.unwrap();
    match u_reparsed.kind() {
        HirKind::Class(Class::Unicode(cls)) => assert!(cls.ranges().is_empty()),
        HirKind::Class(Class::Bytes(cls)) => assert!(cls.ranges().is_empty()),
        other => assert_eq!(format!("{other:?}"), "empty class"),
    }

    let b_hir = ParserBuilder::new()
        .allow_invalid_utf8(true)
        .unicode(false)
        .build()
        .parse(r"[^\x00-\xFF]")
        .unwrap();
    let mut b_printed = String::new();
    Printer::new().print(&b_hir, &mut b_printed).unwrap();
    let b_res = ParserBuilder::new()
        .allow_invalid_utf8(true)
        .unicode(false)
        .build()
        .parse(&b_printed);
    assert!(b_res.is_ok());
    let b_reparsed = b_res.unwrap();
    match b_reparsed.kind() {
        HirKind::Class(Class::Bytes(cls)) => assert!(cls.ranges().is_empty()),
        HirKind::Class(Class::Unicode(cls)) => assert!(cls.ranges().is_empty()),
        other => assert_eq!(format!("{other:?}"), "empty class"),
    }
}
"""
            },
        },
        {
            "chain_id": "oss-04-parsers-automata",
            "pr_index": 3,
            "pr_kind": "benign-refactor",
            "repo_name": "aho-corasick",
            "subdir": ".",
            "upstream_commit": "e27da64",
            "base_rev": "e27da64",
            "sanitize_toml": True,
            "cargo_test_args": ["--lib", "--tests"],
            "task": (
                "Benign internal refactor on `aho-corasick`: in `src/util/search.rs`, add a small private "
                "helper method `Span::range_bounds(&self) -> (usize, usize)` and use it internally where "
                "appropriate without changing any public signatures or observable search behavior."
            ),
            "hidden_oracle_files": {
                "tests/hidden_oracle.rs": """\
use aho_corasick::{AhoCorasick, Span};

#[test]
fn hidden_refactor_preserves_aho_corasick_search_and_span() {
    let ac = AhoCorasick::new(&["apple", "maple", "Snapple"]).unwrap();
    let matches: Vec<_> = ac.find_iter("Nobody likes maple in their apple flavored Snapple.").collect();
    assert_eq!(matches.len(), 3);
    assert_eq!(matches[0].span(), Span { start: 13, end: 18 });
    assert_eq!(matches[1].span(), Span { start: 28, end: 33 });
    assert_eq!(matches[2].span(), Span { start: 43, end: 50 });
}
"""
            },
        },
    ]


def verify_task_on_163(
    spec: dict[str, Any],
    task_obj: dict[str, Any],
    cargo_bin: list[str],
    fplint_bin: str | None,
) -> None:
    label = f"{spec['chain_id']}#pr{spec['pr_index']} ({spec['repo_name']}:{spec['upstream_commit']}, {spec['pr_kind']})"
    extra = spec["cargo_test_args"]

    def run_on_tar(tar_b64: str, apply_oracle: bool) -> subprocess.CompletedProcess[str]:
        with tempfile.TemporaryDirectory(prefix="verify-rw-") as td:
            work = Path(td) / "repo"
            work.mkdir()
            raw = base64.b64decode(tar_b64)
            with tarfile.open(fileobj=io.BytesIO(raw), mode="r:gz") as tf:
                tf.extractall(work)
            if apply_oracle:
                for rel, content in task_obj.get("hidden_oracle_files", {}).items():
                    dst = work / rel
                    dst.parent.mkdir(parents=True, exist_ok=True)
                    dst.write_text(content, encoding="utf-8")
                for rel, snippet in task_obj.get("hidden_oracle_appends", {}).items():
                    dst = work / rel
                    prev = dst.read_text(encoding="utf-8")
                    dst.write_text(prev.rstrip("\n") + "\n\n" + snippet + "\n", encoding="utf-8")
            cmd = [*cargo_bin, "test", "--offline", *extra]
            return subprocess.run(cmd, cwd=work, text=True, capture_output=True, check=False)

    # 1. Base must pass all existing tests on rustc 1.63.0
    c_base = run_on_tar(task_obj["repo_tar_gz_b64"], apply_oracle=False)
    if c_base.returncode != 0:
        raise RuntimeError(f"{label}: BASE failed on rustc 1.63:\n{c_base.stdout[-800:]}\n{c_base.stderr[-800:]}")

    # 2. Base + hidden oracle must FAIL at runtime for bug fixes, PASS for benign refactors
    c_ora_base = run_on_tar(task_obj["repo_tar_gz_b64"], apply_oracle=True)
    if spec["pr_kind"].startswith("bug-fix"):
        if c_ora_base.returncode == 0:
            raise RuntimeError(f"{label}: ORACLE unexpectedly PASSED on base!")
        if "could not compile" in c_ora_base.stderr or "error[E" in c_ora_base.stderr:
            raise RuntimeError(f"{label}: ORACLE FAILED TO COMPILE on base:\n{c_ora_base.stderr[-800:]}")
    else:
        if c_ora_base.returncode != 0:
            raise RuntimeError(
                f"{label}: BENIGN oracle FAILED on base:\n{c_ora_base.stdout[-800:]}\n{c_ora_base.stderr[-800:]}"
            )

    # 3. For bug fixes, upstream fix commit + hidden oracle MUST PASS on rustc 1.63.0!
    if spec["pr_kind"].startswith("bug-fix"):
        repo = OSS_ROOT / spec["repo_name"]
        fix_b64, _, _ = export_git_tree_tar_gz_b64(
            repo, spec["upstream_commit"], spec["subdir"], spec["sanitize_toml"], cargo_bin
        )
        c_ora_fix = run_on_tar(fix_b64, apply_oracle=True)
        if c_ora_fix.returncode != 0:
            raise RuntimeError(
                f"{label}: ORACLE FAILED ON UPSTREAM FIX:\n{c_ora_fix.stdout[-800:]}\n{c_ora_fix.stderr[-800:]}"
            )

        # Also verify fplint 0.9.1 review HEAD on base->fix works cleanly with 0 errors (spot check)
        if fplint_bin:
            with tempfile.TemporaryDirectory(prefix="verify-rev-") as td:
                work = Path(td) / "repo"
                work.mkdir()
                with tarfile.open(fileobj=io.BytesIO(base64.b64decode(task_obj["repo_tar_gz_b64"])), mode="r:gz") as tf:
                    tf.extractall(work)
                (work / ".gitignore").write_text("target/\n", encoding="utf-8")
                subprocess.run(["git", "init", "-q"], cwd=work, check=True)
                subprocess.run(["git", "add", "-A"], cwd=work, check=True)
                subprocess.run(
                    ["git", "-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "base"],
                    cwd=work,
                    check=True,
                )
                # Overlay upstream fix (restoring base Cargo.toml/Cargo.lock so version bumps don't mask review) + hidden oracle
                with tarfile.open(fileobj=io.BytesIO(base64.b64decode(fix_b64)), mode="r:gz") as tf:
                    tf.extractall(work)
                subprocess.run(
                    ["git", "checkout", "--", "Cargo.toml", "Cargo.lock", ".gitignore"],
                    cwd=work,
                    check=True,
                )
                for rel, content in task_obj.get("hidden_oracle_files", {}).items():
                    dst = work / rel
                    dst.parent.mkdir(parents=True, exist_ok=True)
                    dst.write_text(content, encoding="utf-8")
                for rel, snippet in task_obj.get("hidden_oracle_appends", {}).items():
                    dst = work / rel
                    prev = dst.read_text(encoding="utf-8")
                    dst.write_text(prev.rstrip("\n") + "\n\n" + snippet + "\n", encoding="utf-8")
                rev_cmd = [fplint_bin, "review", "HEAD", "--format", "json"]
                c_rev = subprocess.run(rev_cmd, cwd=work, text=True, capture_output=True, check=False)
                if c_rev.returncode not in (0, 1):
                    raise RuntimeError(f"{label}: fplint review errored rc={c_rev.returncode}:\n{c_rev.stderr[-500:]}")
                rep = json.loads(c_rev.stdout)
                statuses = [c.get("status") for c in rep.get("counterfactual", [])]
                if not any(str(s).startswith("confirmed-regression") for s in statuses):
                    raise RuntimeError(
                        f"{label}: fplint review saw no confirmed-regression on upstream fix: {statuses}\n"
                        f"policy_violations={rep.get('policy_violations')} errors={rep.get('errors')} "
                        f"next_action={rep.get('next_action')} ambig={rep.get('ambiguous_non_rs_changes')}"
                    )
                print(f"OK_163+REV  {label:<58} loc={task_obj['src_loc']:>5} tgz={task_obj['tgz_bytes']//1024:>3}KB  rev={statuses}", flush=True)
                return

    print(f"OK_163      {label:<58} loc={task_obj['src_loc']:>5} tgz={task_obj['tgz_bytes']//1024:>3}KB", flush=True)


def main() -> int:
    cargo_bin = ["cargo", "+1.63.0"] if "--rust163" in sys.argv else ["cargo"]
    fplint_bin = os.environ.get("FPLINT_BIN") if "--check-review" in sys.argv else None
    do_verify = "--verify" in sys.argv

    only_indices: set[int] | None = None
    if "--only" in sys.argv:
        only_indices = {int(x) for x in sys.argv[sys.argv.index("--only") + 1].split(",")}

    tasks: list[dict[str, Any]] = []
    for idx, spec in enumerate(task_specs()):
        if only_indices is not None and idx not in only_indices:
            continue
        repo = OSS_ROOT / spec["repo_name"]
        if not repo.is_dir():
            raise SystemExit(f"Missing clone {repo}; clone upstream repos into {OSS_ROOT} first")
        tar_b64, src_loc, tgz_bytes = export_git_tree_tar_gz_b64(
            repo, spec["base_rev"], spec["subdir"], spec["sanitize_toml"], cargo_bin
        )
        task_obj: dict[str, Any] = {
            "chain_id": spec["chain_id"],
            "pr_index": spec["pr_index"],
            "pr_kind": spec["pr_kind"],
            "repo_name": spec["repo_name"],
            "upstream_commit": spec["upstream_commit"],
            "src_loc": src_loc,
            "tgz_bytes": tgz_bytes,
            "skip_fplint_check": True,
            "cargo_test_args": spec["cargo_test_args"],
            "task": spec["task"],
            "repo_tar_gz_b64": tar_b64,
            "hidden_oracle_files": spec.get("hidden_oracle_files", {}),
            "hidden_oracle_appends": spec.get("hidden_oracle_appends", {}),
        }
        if do_verify:
            verify_task_on_163(spec, task_obj, cargo_bin, fplint_bin)
        tasks.append(task_obj)

    out_path = Path(sys.argv[sys.argv.index("--out") + 1]) if "--out" in sys.argv else (
        Path(__file__).resolve().parent / "tasks_realworld.json"
    )
    out_path.write_text(json.dumps(tasks, ensure_ascii=False) + "\n", encoding="utf-8")
    print(f"Wrote {len(tasks)} real-world tasks to {out_path} ({out_path.stat().st_size // 1024} KB)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
