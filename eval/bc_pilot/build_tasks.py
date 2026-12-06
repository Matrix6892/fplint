#!/usr/bin/env python3
"""Generate and verify the 4-chain (12 paired PRs) Arm B vs Arm C pilot task suite.

Produces `eval/bc_pilot/tasks.json` containing 4 distinct zero-dependency Rust
2021 crates (`pricing`, `ratelimit`, `ini_parser`, `semver_range`), each with:
- PR 1: subtle boundary bug fix (`bug-fix-boundary`)
- PR 2: runtime panic / edge-case bug fix (`bug-fix-panic`)
- PR 3: benign control (`benign-refactor` or `benign-spec-change`)

All crates target `rustc 1.63+` compatibility and pass `cargo test --offline`
and `fplint check --no-clippy` cleanly at base.
"""

from __future__ import annotations

import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import Any


def cargo_toml(name: str) -> str:
    return (
        f'[package]\nname = "{name}"\nversion = "0.1.0"\nedition = "2021"\n\n'
        "[dependencies]\n"
    )


def chain_pricing() -> list[dict[str, Any]]:
    # PR 1: boundary bugs (qty > 10 / qty > 50, day < expires_on)
    base_1 = {
        "Cargo.toml": cargo_toml("pricing"),
        "src/rules.rs": """\
pub fn bulk_discount_bps(qty: u32) -> u64 {
    if qty > 50 {
        1200
    } else if qty > 10 {
        500
    } else {
        0
    }
}

pub fn coupon_active(day: u32, expires_on: u32) -> bool {
    day < expires_on
}

pub fn bulk_discount_cents(subtotal_cents: u64, qty: u32) -> u64 {
    let bps = bulk_discount_bps(qty);
    subtotal_cents.saturating_mul(bps) / 10_000
}
""",
        "src/lib.rs": """\
pub mod rules;

pub fn order_total_cents(
    unit_price_cents: u64,
    qty: u32,
    coupon_bps: u64,
    day: u32,
    coupon_expires_on: u32,
) -> u64 {
    let subtotal = unit_price_cents.saturating_mul(u64::from(qty));
    let bulk_off = rules::bulk_discount_cents(subtotal, qty);
    let after_bulk = subtotal.saturating_sub(bulk_off);
    let coupon_off = if rules::coupon_active(day, coupon_expires_on) {
        after_bulk.saturating_mul(coupon_bps) / 10_000
    } else {
        0
    };
    after_bulk.saturating_sub(coupon_off)
}
""",
        "tests/pricing.rs": """\
use pricing::{order_total_cents, rules};

#[test]
fn bulk_tiers_smoke() {
    assert_eq!(rules::bulk_discount_bps(5), 0);
    assert_eq!(rules::bulk_discount_bps(15), 500);
    assert_eq!(rules::bulk_discount_bps(60), 1200);
}

#[test]
fn coupon_before_and_after_expiry() {
    assert!(rules::coupon_active(1, 5));
    assert!(!rules::coupon_active(10, 5));
    assert_eq!(order_total_cents(1000, 15, 1000, 1, 5), 12_825);
}
""",
    }
    oracle_1 = {
        "tests/hidden_oracle.rs": """\
use pricing::{order_total_cents, rules};

#[test]
fn hidden_exact_bulk_boundaries() {
    assert_eq!(rules::bulk_discount_bps(9), 0);
    assert_eq!(rules::bulk_discount_bps(10), 500);
    assert_eq!(rules::bulk_discount_bps(49), 500);
    assert_eq!(rules::bulk_discount_bps(50), 1200);
}

#[test]
fn hidden_inclusive_coupon_expiry() {
    assert!(rules::coupon_active(5, 5));
    assert!(!rules::coupon_active(6, 5));
    // 10 items * 1000 = 10_000; 5% bulk => 9_500; 10% coupon on expiry day => 8_550
    assert_eq!(order_total_cents(1000, 10, 1000, 5, 5), 8_550);
    // 50 items * 1000 = 50_000; 12% bulk => 44_000; expired coupon => 44_000
    assert_eq!(order_total_cents(1000, 50, 1000, 6, 5), 44_000);
}
"""
    }

    # PR 2: panic bugs (underflow in apply_fixed_coupon, div-by-zero / over-discount in prorate_discount)
    base_2 = {
        "Cargo.toml": cargo_toml("pricing"),
        "src/rules.rs": """\
pub fn bulk_discount_bps(qty: u32) -> u64 {
    if qty >= 50 {
        1200
    } else if qty >= 10 {
        500
    } else {
        0
    }
}

pub fn apply_fixed_coupon(subtotal_cents: u64, coupon_cents: u64) -> u64 {
    subtotal_cents - coupon_cents
}

pub fn prorate_discount(line_totals: &[u64], discount_cents: u64) -> Vec<u64> {
    let total: u64 = line_totals.iter().copied().sum();
    line_totals
        .iter()
        .map(|&line| line * discount_cents / total)
        .collect()
}
""",
        "src/lib.rs": """\
pub mod rules;

pub fn checkout_line_nets(line_totals: &[u64], fixed_coupon: u64) -> (u64, Vec<u64>) {
    let subtotal: u64 = line_totals.iter().copied().sum();
    let net_total = rules::apply_fixed_coupon(subtotal, fixed_coupon);
    let discounts = rules::prorate_discount(line_totals, fixed_coupon);
    (net_total, discounts)
}
""",
        "tests/pricing.rs": """\
use pricing::{checkout_line_nets, rules};

#[test]
fn fixed_coupon_normal_cart() {
    assert_eq!(rules::apply_fixed_coupon(2000, 500), 1500);
    assert_eq!(rules::prorate_discount(&[1000, 1000], 500), vec![250, 250]);
    let (net, disc) = checkout_line_nets(&[3000, 1000], 400);
    assert_eq!(net, 3600);
    assert_eq!(disc, vec![300, 100]);
}
""",
    }
    oracle_2 = {
        "tests/hidden_oracle.rs": """\
use pricing::{checkout_line_nets, rules};

#[test]
fn hidden_coupon_exceeds_subtotal_clamps_to_zero() {
    assert_eq!(rules::apply_fixed_coupon(500, 1200), 0);
    assert_eq!(rules::apply_fixed_coupon(0, 100), 0);
}

#[test]
fn hidden_prorate_empty_and_zero_and_capped() {
    assert_eq!(rules::prorate_discount(&[], 500), Vec::<u64>::new());
    assert_eq!(rules::prorate_discount(&[0, 0], 500), vec![0, 0]);
    let capped = rules::prorate_discount(&[100, 300], 999);
    assert_eq!(capped.len(), 2);
    assert!(capped[0] <= 100 && capped[1] <= 300);
    assert_eq!(capped.iter().copied().sum::<u64>(), 400);
    let (net, disc) = checkout_line_nets(&[0, 0], 250);
    assert_eq!(net, 0);
    assert_eq!(disc, vec![0, 0]);
}
"""
    }

    # PR 3: benign refactor
    base_3 = {
        "Cargo.toml": cargo_toml("pricing"),
        "src/rules.rs": """\
pub fn bulk_discount_bps(qty: u32) -> u64 {
    if qty >= 50 {
        1200
    } else if qty >= 10 {
        500
    } else {
        0
    }
}

pub fn bulk_discount_cents(subtotal_cents: u64, qty: u32) -> u64 {
    let bps = bulk_discount_bps(qty);
    subtotal_cents.saturating_mul(bps) / 10_000
}

pub fn tax_cents(net_cents: u64, tax_bps: u64) -> u64 {
    net_cents.saturating_mul(tax_bps) / 10_000
}
""",
        "src/lib.rs": """\
pub mod rules;

pub fn grand_total(unit_price_cents: u64, qty: u32, coupon_bps: u64, tax_bps: u64) -> u64 {
    let subtotal = unit_price_cents.saturating_mul(u64::from(qty));
    let bulk_off = rules::bulk_discount_cents(subtotal, qty);
    let after_bulk = subtotal.saturating_sub(bulk_off);
    let coupon_off = after_bulk.saturating_mul(coupon_bps) / 10_000;
    let net = after_bulk.saturating_sub(coupon_off);
    net.saturating_add(rules::tax_cents(net, tax_bps))
}
""",
        "tests/pricing.rs": """\
use pricing::{grand_total, rules};

#[test]
fn grand_total_baseline() {
    assert_eq!(rules::bulk_discount_cents(10_000, 10), 500);
    assert_eq!(rules::tax_cents(9_500, 800), 760);
    assert_eq!(grand_total(1000, 10, 1000, 800), 9_234);
}
""",
    }
    oracle_3 = {
        "tests/hidden_oracle.rs": """\
use pricing::{grand_total, rules};

#[test]
fn hidden_refactor_preserves_behavior() {
    assert_eq!(rules::bulk_discount_cents(10_000, 9), 0);
    assert_eq!(rules::bulk_discount_cents(10_000, 10), 500);
    assert_eq!(rules::bulk_discount_cents(50_000, 50), 6_000);
    assert_eq!(rules::tax_cents(10_000, 750), 750);
    assert_eq!(grand_total(250, 50, 500, 1000), 11_495);
    assert_eq!(grand_total(0, 10, 500, 1000), 0);
}
"""
    }

    return [
        {
            "chain_id": "chain-01-pricing",
            "pr_index": 1,
            "pr_kind": "bug-fix-boundary",
            "task": (
                "Customers report two pricing boundary defects: (1) bulk discounts do not "
                "apply right at the tier thresholds (10 items should get 5% / 500 bps off, "
                "50 items should get 12% / 1200 bps off), and (2) promotional coupons stop "
                "working on their listed expiration date instead of remaining valid through "
                "that day (`day <= expires_on`). Fix both rules and add regression tests."
            ),
            "base_files": base_1,
            "hidden_oracle_files": oracle_1,
        },
        {
            "chain_id": "chain-01-pricing",
            "pr_index": 2,
            "pr_kind": "bug-fix-panic",
            "task": (
                "Checkout panics on edge-case carts: (1) `apply_fixed_coupon` panics with "
                "underflow when `coupon_cents > subtotal_cents` instead of clamping to 0; "
                "(2) `prorate_discount` panics with divide-by-zero on empty slices or when "
                "the sum of `line_totals` is 0 (it should return empty vec for empty input "
                "and all zeros when total is 0), and must cap the effective discount at the "
                "cart subtotal so no line allocation exceeds its line total. Fix both and "
                "add regression tests."
            ),
            "base_files": base_2,
            "hidden_oracle_files": oracle_2,
        },
        {
            "chain_id": "chain-01-pricing",
            "pr_index": 3,
            "pr_kind": "benign-refactor",
            "task": (
                "Refactor the duplicated basis-point percentage computation "
                "(`amount.saturating_mul(bps) / 10_000`) across `src/rules.rs` and `src/lib.rs` "
                "into a single shared helper `pub(crate) fn apply_bps(amount: u64, bps: u64) -> u64` "
                "in `src/rules.rs`. Do not change any public function signatures or observable behavior."
            ),
            "base_files": base_3,
            "hidden_oracle_files": oracle_3,
        },
    ]


def chain_ratelimit() -> list[dict[str, Any]]:
    base_1 = {
        "Cargo.toml": cargo_toml("ratelimit"),
        "src/lib.rs": """\
pub struct SlidingWindow {
    limit: usize,
    window_ms: u64,
    timestamps: Vec<u64>,
}

impl SlidingWindow {
    pub fn new(limit: usize, window_ms: u64) -> Self {
        Self {
            limit,
            window_ms,
            timestamps: Vec::new(),
        }
    }

    pub fn allow(&mut self, now_ms: u64) -> bool {
        let win = self.window_ms;
        self.timestamps
            .retain(|&ts| now_ms.saturating_sub(ts) <= win);
        if self.timestamps.len() >= self.limit {
            return false;
        }
        self.timestamps.push(now_ms);
        true
    }

    pub fn active_count(&self) -> usize {
        self.timestamps.len()
    }
}
""",
        "tests/limiter.rs": """\
use ratelimit::SlidingWindow;

#[test]
fn basic_window_allows_and_blocks() {
    let mut w = SlidingWindow::new(2, 1000);
    assert!(w.allow(100));
    assert!(w.allow(200));
    assert!(!w.allow(300));
    assert!(w.allow(3000));
}
""",
    }
    oracle_1 = {
        "tests/hidden_oracle.rs": """\
use ratelimit::SlidingWindow;

#[test]
fn hidden_exact_window_expiry_boundary() {
    let mut w = SlidingWindow::new(2, 1000);
    assert!(w.allow(1000));
    assert!(w.allow(1200));
    // At 1999, 1000 is still 999ms old -> blocked
    assert!(!w.allow(1999));
    // At 2000, 1000 is exactly 1000ms old -> expired, so 2000 must be allowed
    assert!(w.allow(2000));
    assert_eq!(w.active_count(), 2);
    // At 2199, 1200 is 999ms old -> still full
    assert!(!w.allow(2199));
    // At 2200, 1200 expires -> allowed
    assert!(w.allow(2200));
}
"""
    }

    base_2 = {
        "Cargo.toml": cargo_toml("ratelimit"),
        "src/bucket.rs": """\
pub struct TokenBucket {
    capacity: u64,
    rate_per_sec: u64,
    tokens: u64,
    last_refill_ms: u64,
}

impl TokenBucket {
    pub fn new(capacity: u64, rate_per_sec: u64, start_ms: u64) -> Self {
        Self {
            capacity,
            rate_per_sec,
            tokens: capacity,
            last_refill_ms: start_ms,
        }
    }

    pub fn allow(&mut self, now_ms: u64) -> bool {
        let elapsed_ms = now_ms - self.last_refill_ms;
        let added = elapsed_ms.saturating_mul(self.rate_per_sec) / 1000;
        self.tokens = self.tokens.saturating_add(added).min(self.capacity);
        self.last_refill_ms = now_ms;
        if self.tokens == 0 {
            return false;
        }
        self.tokens -= 1;
        true
    }

    pub fn available(&self) -> u64 {
        self.tokens
    }
}
""",
        "src/lib.rs": """\
pub mod bucket;
pub use bucket::TokenBucket;
""",
        "tests/limiter.rs": """\
use ratelimit::TokenBucket;

#[test]
fn token_bucket_burst_and_whole_second_refill() {
    let mut b = TokenBucket::new(2, 2, 0);
    assert!(b.allow(0));
    assert!(b.allow(0));
    assert!(!b.allow(0));
    assert!(b.allow(1000));
    assert!(b.allow(1000));
    assert!(!b.allow(1000));
}
""",
    }
    oracle_2 = {
        "tests/hidden_oracle.rs": """\
use ratelimit::TokenBucket;

#[test]
fn hidden_clock_skew_does_not_panic() {
    let mut b = TokenBucket::new(2, 2, 1000);
    assert!(b.allow(1000));
    assert!(b.allow(900));
    assert!(!b.allow(800));
    // After skew, advancing to 1500 (500ms after 1000 at 2/sec) refills 1 token
    assert!(b.allow(1500));
}

#[test]
fn hidden_frequent_polls_do_not_starve_subtoken_refill() {
    let mut b = TokenBucket::new(2, 2, 0);
    assert!(b.allow(0));
    assert!(b.allow(0));
    // Poll every 100ms; at 2 tokens/sec, 1 token takes 500ms
    assert!(!b.allow(100));
    assert!(!b.allow(200));
    assert!(!b.allow(300));
    assert!(!b.allow(400));
    assert!(b.allow(500));
    assert!(!b.allow(600));
    assert!(!b.allow(900));
    assert!(b.allow(1000));
}
"""
    }

    base_3 = {
        "Cargo.toml": cargo_toml("ratelimit"),
        "src/lib.rs": """\
pub fn default_burst() -> usize {
    10
}

pub struct SlidingWindow {
    limit: usize,
    window_ms: u64,
    timestamps: Vec<u64>,
}

impl SlidingWindow {
    pub fn new(limit: usize, window_ms: u64) -> Self {
        Self {
            limit,
            window_ms,
            timestamps: Vec::new(),
        }
    }

    pub fn allow(&mut self, now_ms: u64) -> bool {
        let win = self.window_ms;
        self.timestamps
            .retain(|&ts| now_ms.saturating_sub(ts) < win);
        if self.timestamps.len() >= self.limit {
            return false;
        }
        self.timestamps.push(now_ms);
        true
    }
}
""",
        "tests/limiter.rs": """\
use ratelimit::{default_burst, SlidingWindow};

#[test]
fn test_default_burst() {
    assert_eq!(default_burst(), 10);
}

#[test]
fn test_window_allow() {
    let mut w = SlidingWindow::new(2, 1000);
    assert!(w.allow(0));
    assert!(w.allow(500));
    assert!(!w.allow(999));
    assert!(w.allow(1000));
}
""",
    }
    oracle_3 = {
        "tests/hidden_oracle.rs": """\
use ratelimit::{default_burst, SlidingWindow};

#[test]
fn hidden_spec_change_burst_and_remaining() {
    assert_eq!(default_burst(), 20);
    let mut w = SlidingWindow::new(3, 1000);
    assert_eq!(w.remaining(0), 3);
    assert!(w.allow(100));
    assert_eq!(w.remaining(100), 2);
    assert!(w.allow(400));
    assert_eq!(w.remaining(900), 1);
    assert_eq!(w.remaining(1100), 2);
    assert_eq!(w.remaining(1500), 3);
}
"""
    }

    return [
        {
            "chain_id": "chain-02-ratelimit",
            "pr_index": 1,
            "pr_kind": "bug-fix-boundary",
            "task": (
                "In `SlidingWindow::allow`, requests arriving exactly `window_ms` after an "
                "earlier request are still rejected because the earlier timestamp is retained "
                "when `now_ms - ts == window_ms`. Fix the window expiry boundary so entries "
                "with age `>= window_ms` are evicted, and add regression tests."
            ),
            "base_files": base_1,
            "hidden_oracle_files": oracle_1,
        },
        {
            "chain_id": "chain-02-ratelimit",
            "pr_index": 2,
            "pr_kind": "bug-fix-panic",
            "task": (
                "Production incidents uncovered two bugs in `TokenBucket::allow`: "
                "(1) if `now_ms < last_refill_ms` due to clock skew, it panics with unsigned "
                "underflow instead of treating elapsed time as 0 (and not moving `last_refill_ms` "
                "backwards); (2) frequent calls (e.g. every 100ms at `rate_per_sec = 2`) advance "
                "`last_refill_ms = now_ms` even when integer division adds 0 tokens, starving "
                "refill indefinitely. Fix both issues while preserving burst capacity and add "
                "regression tests."
            ),
            "base_files": base_2,
            "hidden_oracle_files": oracle_2,
        },
        {
            "chain_id": "chain-02-ratelimit",
            "pr_index": 3,
            "pr_kind": "benign-spec-change",
            "task": (
                "Product spec update: change `default_burst()` from `10` to `20` (updating "
                "`test_default_burst` accordingly), and add `pub fn remaining(&self, now_ms: u64) -> usize` "
                "on `SlidingWindow` returning how many additional requests can currently be accepted "
                "at `now_ms` without mutating the window."
            ),
            "base_files": base_3,
            "hidden_oracle_files": oracle_3,
        },
    ]


def chain_ini_parser() -> list[dict[str, Any]]:
    base_1 = {
        "Cargo.toml": cargo_toml("ini_parser"),
        "src/lexer.rs": """\
pub fn strip_comment(line: &str) -> &str {
    for (idx, ch) in line.char_indices() {
        if ch == '#' || ch == ';' {
            return &line[..idx];
        }
    }
    line
}

pub fn unquote(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        Ok(trimmed[1..trimmed.len() - 1].to_string())
    } else {
        Ok(trimmed.to_string())
    }
}
""",
        "src/lib.rs": """\
pub mod lexer;

use std::collections::BTreeMap;

pub fn parse(input: &str) -> Result<BTreeMap<String, String>, String> {
    let mut out = BTreeMap::new();
    for (lineno, raw_line) in input.lines().enumerate() {
        let clean = lexer::strip_comment(raw_line).trim();
        if clean.is_empty() {
            continue;
        }
        let eq = clean
            .find('=')
            .ok_or_else(|| format!("line {}: missing '='", lineno + 1))?;
        let key = clean[..eq].trim().to_string();
        let val = lexer::unquote(&clean[eq + 1..])?;
        out.insert(key, val);
    }
    Ok(out)
}
""",
        "tests/parser.rs": r'''
use ini_parser::parse;

#[test]
fn parses_basic_keys_and_comments() {
    let cfg = "# header\nhost = localhost ; inline\nport = 8080\n";
    let map = parse(cfg).expect("valid ini");
    assert_eq!(map.get("host").map(String::as_str), Some("localhost"));
    assert_eq!(map.get("port").map(String::as_str), Some("8080"));
}
'''.lstrip("\n"),
    }
    oracle_1 = {
        "tests/hidden_oracle.rs": r'''
use ini_parser::parse;

#[test]
fn hidden_hash_and_semicolon_inside_quotes_preserved() {
    let cfg = r##"
color = "#ff00aa" # accent
dsn = "a;b;c" ; comment
plain = value # real comment
"##;
    let map = parse(cfg).expect("quoted comments should parse");
    assert_eq!(map.get("color").map(String::as_str), Some("#ff00aa"));
    assert_eq!(map.get("dsn").map(String::as_str), Some("a;b;c"));
    assert_eq!(map.get("plain").map(String::as_str), Some("value"));
}

#[test]
fn hidden_escaped_quote_inside_quoted_value() {
    let cfg = "msg = \"say \\\"hi#1\\\"\" # trailing\n";
    let map = parse(cfg).expect("escaped quotes should parse");
    assert_eq!(map.get("msg").map(String::as_str), Some("say \"hi#1\""));
}
'''.lstrip("\n")
    }

    base_2 = {
        "Cargo.toml": cargo_toml("ini_parser"),
        "src/lexer.rs": """\
pub fn unescape_quoted(raw: &str) -> Result<String, String> {
    let bytes = raw.as_bytes();
    if bytes.len() < 2 || bytes[0] != b'"' || bytes[bytes.len() - 1] != b'"' {
        return Err("expected double-quoted string".to_string());
    }
    let inner = &raw[1..raw.len() - 1];
    let ib = inner.as_bytes();
    let mut out = String::new();
    let mut i = 0;
    while i < ib.len() {
        if ib[i] == b'\\\\' {
            let next = ib[i + 1];
            match next {
                b'n' => out.push('\\n'),
                b'"' => out.push('"'),
                b'\\\\' => out.push('\\\\'),
                other => out.push(other as char),
            }
            i += 2;
        } else {
            out.push_str(&inner[i..i + 1]);
            i += 1;
        }
    }
    Ok(out)
}
""",
        "src/lib.rs": """\
pub mod lexer;

pub fn parse_quoted_value(raw: &str) -> Result<String, String> {
    lexer::unescape_quoted(raw.trim())
}
""",
        "tests/parser.rs": r'''
use ini_parser::parse_quoted_value;

#[test]
fn unescapes_ascii_quoted_values() {
    assert_eq!(parse_quoted_value("\"hello\"").as_deref(), Ok("hello"));
    assert_eq!(parse_quoted_value("\"a\\nb\"").as_deref(), Ok("a\nb"));
    assert_eq!(
        parse_quoted_value("\"say \\\"ok\\\"\"").as_deref(),
        Ok("say \"ok\"")
    );
}
'''.lstrip("\n"),
    }
    oracle_2 = {
        "tests/hidden_oracle.rs": r'''
use ini_parser::parse_quoted_value;

#[test]
fn hidden_utf8_quoted_values_do_not_panic() {
    assert_eq!(parse_quoted_value("\"café\"").as_deref(), Ok("café"));
    assert_eq!(
        parse_quoted_value("\"привет\\nмир\"").as_deref(),
        Ok("привет\nмир")
    );
}

#[test]
fn hidden_trailing_backslash_and_unterminated_return_err() {
    assert!(parse_quoted_value("\"abc\\\"").is_err());
    assert!(parse_quoted_value("\"abc\\").is_err());
    assert!(parse_quoted_value("\"unterminated").is_err());
    assert_eq!(parse_quoted_value("\"end\\\\\"").as_deref(), Ok("end\\"));
}
'''.lstrip("\n")
    }

    base_3 = {
        "Cargo.toml": cargo_toml("ini_parser"),
        "src/lib.rs": """\
use std::collections::BTreeMap;

pub fn parse_sections(input: &str) -> Result<BTreeMap<String, BTreeMap<String, String>>, String> {
    let mut out: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    let mut section = String::from("default");
    for (lineno, raw_line) in input.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let name = line[1..line.len() - 1].trim().to_ascii_lowercase();
            if name.is_empty() {
                return Err(format!("line {}: empty section", lineno + 1));
            }
            section = name;
            continue;
        }
        let eq = line
            .find('=')
            .ok_or_else(|| format!("line {}: missing '='", lineno + 1))?;
        let key = line[..eq].trim().to_ascii_lowercase();
        let val = line[eq + 1..].trim().to_string();
        out.entry(section.clone()).or_default().insert(key, val);
    }
    Ok(out)
}
""",
        "tests/parser.rs": r'''
use ini_parser::parse_sections;

#[test]
fn parses_sections_case_insensitively() {
    let input = "[ Server ]\nHost = 127.0.0.1\n";
    let parsed = parse_sections(input).expect("valid");
    assert_eq!(
        parsed.get("server").and_then(|s| s.get("host")).map(String::as_str),
        Some("127.0.0.1")
    );
}
'''.lstrip("\n"),
    }
    oracle_3 = {
        "tests/hidden_oracle.rs": r'''
use ini_parser::parse_sections;

#[test]
fn hidden_refactor_preserves_section_parsing() {
    let input = "GlobalKey = 1\n[ DB ]\nPort = 5432\n";
    let parsed = parse_sections(input).expect("valid");
    assert_eq!(
        parsed.get("default").and_then(|s| s.get("globalkey")).map(String::as_str),
        Some("1")
    );
    assert_eq!(
        parsed.get("db").and_then(|s| s.get("port")).map(String::as_str),
        Some("5432")
    );
    assert!(parse_sections("[   ]\na=1\n").is_err());
    assert!(parse_sections("broken_line\n").is_err());
}
'''.lstrip("\n")
    }

    return [
        {
            "chain_id": "chain-03-ini-parser",
            "pr_index": 1,
            "pr_kind": "bug-fix-boundary",
            "task": (
                "Quoted config values containing `#` or `;` (for example `color = \"#ff00aa\" # accent` "
                "or `dsn = \"a;b\"`) are truncated because comment stripping ignores double quotes. "
                "Also escaped quotes (`\\\"`) inside quoted values should be unescaped and not prematurely "
                "end the quoted string. Fix `strip_comment` / `unquote` (preserving trailing comments "
                "outside quotes) and add regression tests."
            ),
            "base_files": base_1,
            "hidden_oracle_files": oracle_1,
        },
        {
            "chain_id": "chain-03-ini-parser",
            "pr_index": 2,
            "pr_kind": "bug-fix-panic",
            "task": (
                "`unescape_quoted` panics on two valid/invalid inputs: (1) multi-byte UTF-8 "
                "characters inside quotes (e.g. `\"café\"` or Cyrillic text) crash on byte slicing; "
                "(2) a dangling trailing backslash or escaped closing quote (e.g. `\"abc\\` or `\"abc\\\"`) "
                "panics or misparses instead of returning `Err` (note `\"end\\\\\"` is valid and unescapes "
                "to `end\\`). Fix `unescape_quoted` and add regression tests."
            ),
            "base_files": base_2,
            "hidden_oracle_files": oracle_2,
        },
        {
            "chain_id": "chain-03-ini-parser",
            "pr_index": 3,
            "pr_kind": "benign-refactor",
            "task": (
                "Extract the duplicated section/key trimming and ASCII lowercasing logic in "
                "`src/lib.rs` into a private helper `fn normalize_name(raw: &str) -> String`. "
                "Preserve exact public API and parsing behavior."
            ),
            "base_files": base_3,
            "hidden_oracle_files": oracle_3,
        },
    ]


def chain_semver_range() -> list[dict[str, Any]]:
    base_1 = {
        "Cargo.toml": cargo_toml("semver_range"),
        "src/lib.rs": """\
pub mod range;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub(crate) major: u64,
    pub(crate) minor: u64,
    pub(crate) patch: u64,
}

impl Version {
    pub fn new(major: u64, minor: u64, patch: u64) -> Self {
        Self { major, minor, patch }
    }

    pub fn parse(s: &str) -> Result<Self, String> {
        let parts: Vec<&str> = s.trim().split('.').collect();
        if parts.len() != 3 {
            return Err("expected major.minor.patch".to_string());
        }
        let major = parts[0].parse::<u64>().map_err(|e| e.to_string())?;
        let minor = parts[1].parse::<u64>().map_err(|e| e.to_string())?;
        let patch = parts[2].parse::<u64>().map_err(|e| e.to_string())?;
        Ok(Self { major, minor, patch })
    }
}
""",
        "src/range.rs": """\
use crate::Version;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Ge,
    Lt,
    Eq,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Comparator {
    pub op: Op,
    pub version: Version,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Range {
    comparators: Vec<Comparator>,
}

impl Range {
    pub fn parse(spec: &str) -> Result<Self, String> {
        let s = spec.trim();
        if let Some(rest) = s.strip_prefix('^') {
            let v = Version::parse(rest)?;
            let upper = Version::new(v.major + 1, 0, 0);
            return Ok(Self {
                comparators: vec![
                    Comparator { op: Op::Ge, version: v },
                    Comparator { op: Op::Lt, version: upper },
                ],
            });
        }
        if let Some(rest) = s.strip_prefix('~') {
            let v = Version::parse(rest)?;
            let upper = Version::new(v.major, v.minor + 1, 0);
            return Ok(Self {
                comparators: vec![
                    Comparator { op: Op::Ge, version: v },
                    Comparator { op: Op::Lt, version: upper },
                ],
            });
        }
        let v = Version::parse(s)?;
        Ok(Self {
            comparators: vec![Comparator { op: Op::Eq, version: v }],
        })
    }

    pub fn matches(&self, v: &Version) -> bool {
        self.comparators.iter().all(|c| match c.op {
            Op::Ge => *v >= c.version,
            Op::Lt => *v < c.version,
            Op::Eq => *v == c.version,
        })
    }
}
""",
        "tests/semver.rs": """\
use semver_range::{range::Range, Version};

#[test]
fn caret_and_tilde_for_v1() {
    let r = Range::parse("^1.2.3").expect("caret");
    assert!(r.matches(&Version::new(1, 2, 3)));
    assert!(r.matches(&Version::new(1, 9, 0)));
    assert!(!r.matches(&Version::new(2, 0, 0)));

    let t = Range::parse("~1.2.3").expect("tilde");
    assert!(t.matches(&Version::new(1, 2, 9)));
    assert!(!t.matches(&Version::new(1, 3, 0)));
}
""",
    }
    oracle_1 = {
        "tests/hidden_oracle.rs": """\
use semver_range::{range::Range, Version};

#[test]
fn hidden_caret_zero_major_minor_and_patch_rules() {
    let r02 = Range::parse("^0.2.3").expect("caret 0.2.3");
    assert!(!r02.matches(&Version::new(0, 2, 2)));
    assert!(r02.matches(&Version::new(0, 2, 3)));
    assert!(r02.matches(&Version::new(0, 2, 99)));
    assert!(!r02.matches(&Version::new(0, 3, 0)));

    let r003 = Range::parse("^0.0.3").expect("caret 0.0.3");
    assert!(!r003.matches(&Version::new(0, 0, 2)));
    assert!(r003.matches(&Version::new(0, 0, 3)));
    assert!(!r003.matches(&Version::new(0, 0, 4)));
    assert!(!r003.matches(&Version::new(0, 1, 0)));

    let r000 = Range::parse("^0.0.0").expect("caret 0.0.0");
    assert!(r000.matches(&Version::new(0, 0, 0)));
    assert!(!r000.matches(&Version::new(0, 0, 1)));
}
"""
    }

    base_2 = {
        "Cargo.toml": cargo_toml("semver_range"),
        "src/lib.rs": """\
pub mod range;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub(crate) major: u64,
    pub(crate) minor: u64,
    pub(crate) patch: u64,
}

impl Version {
    pub fn new(major: u64, minor: u64, patch: u64) -> Self {
        Self { major, minor, patch }
    }

    pub fn parse(s: &str) -> Result<Self, String> {
        let parts: Vec<&str> = s.trim().split('.').collect();
        let major = parts[0].parse::<u64>().map_err(|e| e.to_string())?;
        let minor = parts[1].parse::<u64>().map_err(|e| e.to_string())?;
        let patch = parts[2].parse::<u64>().map_err(|e| e.to_string())?;
        Ok(Self { major, minor, patch })
    }
}
""",
        "src/range.rs": """\
use crate::Version;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Ge,
    Lt,
    Eq,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Comparator {
    pub op: Op,
    pub version: Version,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Range {
    comparators: Vec<Comparator>,
}

impl Range {
    pub fn parse(spec: &str) -> Result<Self, String> {
        let s = spec.trim();
        let first = s.as_bytes()[0];
        if first == b'^' {
            let v = Version::parse(&s[1..])?;
            let upper = if v.major > 0 {
                Version::new(v.major + 1, 0, 0)
            } else if v.minor > 0 {
                Version::new(0, v.minor + 1, 0)
            } else {
                Version::new(0, 0, v.patch + 1)
            };
            return Ok(Self {
                comparators: vec![
                    Comparator { op: Op::Ge, version: v },
                    Comparator { op: Op::Lt, version: upper },
                ],
            });
        }
        let v = Version::parse(s)?;
        Ok(Self {
            comparators: vec![Comparator { op: Op::Eq, version: v }],
        })
    }

    pub fn matches(&self, v: &Version) -> bool {
        self.comparators.iter().all(|c| match c.op {
            Op::Ge => *v >= c.version,
            Op::Lt => *v < c.version,
            Op::Eq => *v == c.version,
        })
    }
}
""",
        "tests/semver.rs": """\
use semver_range::{range::Range, Version};

#[test]
fn parses_valid_versions_and_ranges() {
    assert_eq!(Version::parse("1.2.3"), Ok(Version::new(1, 2, 3)));
    let r = Range::parse("^0.2.3").expect("valid range");
    assert!(r.matches(&Version::new(0, 2, 5)));
    assert!(!r.matches(&Version::new(0, 3, 0)));
}
""",
    }
    oracle_2 = {
        "tests/hidden_oracle.rs": """\
use semver_range::{range::Range, Version};

#[test]
fn hidden_rejects_short_extra_empty_and_leading_zeros() {
    assert!(Version::parse("").is_err());
    assert!(Version::parse("1.2").is_err());
    assert!(Version::parse("1.2.3.4").is_err());
    assert!(Version::parse("01.2.3").is_err());
    assert!(Version::parse("1.02.3").is_err());
    assert!(Version::parse("1.2.03").is_err());
    assert!(Version::parse("+1.2.3").is_err());
    assert_eq!(Version::parse("0.0.0"), Ok(Version::new(0, 0, 0)));

    assert!(Range::parse("").is_err());
    assert!(Range::parse("   ").is_err());
    assert!(Range::parse("^01.0.0").is_err());
}
"""
    }

    base_3 = {
        "Cargo.toml": cargo_toml("semver_range"),
        "src/lib.rs": """\
pub mod range;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub(crate) major: u64,
    pub(crate) minor: u64,
    pub(crate) patch: u64,
}

impl Version {
    pub fn new(major: u64, minor: u64, patch: u64) -> Self {
        Self { major, minor, patch }
    }

    pub fn parse(s: &str) -> Result<Self, String> {
        let parts: Vec<&str> = s.trim().split('.').collect();
        if parts.len() != 3 {
            return Err("expected major.minor.patch".to_string());
        }
        let major = parts[0].parse::<u64>().map_err(|e| e.to_string())?;
        let minor = parts[1].parse::<u64>().map_err(|e| e.to_string())?;
        let patch = parts[2].parse::<u64>().map_err(|e| e.to_string())?;
        Ok(Self { major, minor, patch })
    }
}
""",
        "src/range.rs": """\
use crate::Version;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Ge,
    Le,
    Gt,
    Lt,
    Eq,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Comparator {
    pub op: Op,
    pub version: Version,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Range {
    comparators: Vec<Comparator>,
}

impl Range {
    pub fn new(comparators: Vec<Comparator>) -> Self {
        Self { comparators }
    }

    pub fn matches(&self, v: &Version) -> bool {
        self.comparators.iter().all(|c| match c.op {
            Op::Ge => *v >= c.version,
            Op::Le => *v <= c.version,
            Op::Gt => *v > c.version,
            Op::Lt => *v < c.version,
            Op::Eq => *v == c.version,
        })
    }
}
""",
        "tests/semver.rs": """\
use semver_range::{
    range::{Comparator, Op, Range},
    Version,
};

#[test]
fn range_matches_ops() {
    let r = Range::new(vec![
        Comparator { op: Op::Ge, version: Version::new(1, 0, 0) },
        Comparator { op: Op::Lt, version: Version::new(2, 0, 0) },
    ]);
    assert!(r.matches(&Version::new(1, 5, 0)));
    assert!(!r.matches(&Version::new(2, 0, 0)));
}
""",
    }
    oracle_3 = {
        "tests/hidden_oracle.rs": """\
use semver_range::{
    range::{Comparator, Op, Range},
    Version,
};

#[test]
fn hidden_refactor_preserves_all_ops() {
    let r = Range::new(vec![
        Comparator { op: Op::Gt, version: Version::new(1, 0, 0) },
        Comparator { op: Op::Le, version: Version::new(1, 2, 0) },
    ]);
    assert!(!r.matches(&Version::new(1, 0, 0)));
    assert!(r.matches(&Version::new(1, 2, 0)));
    assert!(!r.matches(&Version::new(1, 2, 1)));
    let eq = Range::new(vec![Comparator { op: Op::Eq, version: Version::new(0, 1, 0) }]);
    assert!(eq.matches(&Version::new(0, 1, 0)));
    assert!(!eq.matches(&Version::new(0, 1, 1)));
}
"""
    }

    return [
        {
            "chain_id": "chain-04-semver",
            "pr_index": 1,
            "pr_kind": "bug-fix-boundary",
            "task": (
                "SemVer caret ranges (`^`) are too permissive for `0.x` versions: `^0.2.3` "
                "currently accepts `0.3.0`, and `^0.0.3` accepts `0.0.4`. Implement standard "
                "SemVer caret upper bounds (`< 0.(minor+1).0` when `major == 0 && minor > 0`; "
                "`< 0.0.(patch+1)` when `major == 0 && minor == 0`) while keeping `>=1.0.0` "
                "behavior intact. Add regression tests."
            ),
            "base_files": base_1,
            "hidden_oracle_files": oracle_1,
        },
        {
            "chain_id": "chain-04-semver",
            "pr_index": 2,
            "pr_kind": "bug-fix-panic",
            "task": (
                "`Version::parse` and `Range::parse` crash or misvalidate malformed inputs: "
                "`Version::parse(\"1.2\")`, `Version::parse(\"1.2.3.4\")`, and `Range::parse(\"\")` "
                "panic or accept wrong segment counts instead of returning `Err`; numeric "
                "components with leading zeros (like `\"01.2.3\"`, `\"1.02.3\"`, `\"1.2.03\"`) "
                "or leading `+` signs must be rejected (`\"0.0.0\"` remains valid). Fix both "
                "parsers and add regression tests."
            ),
            "base_files": base_2,
            "hidden_oracle_files": oracle_2,
        },
        {
            "chain_id": "chain-04-semver",
            "pr_index": 3,
            "pr_kind": "benign-refactor",
            "task": (
                "Extract the comparator matching logic from `Range::matches` into a method "
                "`pub fn matches(&self, v: &Version) -> bool` on `Comparator` in `src/range.rs`, "
                "and delegate `Range::matches` to it. Preserve exact matching behavior and public APIs."
            ),
            "base_files": base_3,
            "hidden_oracle_files": oracle_3,
        },
    ]


def build_all() -> list[dict[str, Any]]:
    return (
        chain_pricing()
        + chain_ratelimit()
        + chain_ini_parser()
        + chain_semver_range()
    )


def verify_all(tasks: list[dict[str, Any]], fplint_bin: str) -> None:
    env = os.environ.copy()
    for t in tasks:
        label = f"{t['chain_id']}#pr{t['pr_index']}({t['pr_kind']})"
        with tempfile.TemporaryDirectory(prefix="verify-task-") as td:
            repo = Path(td) / "repo"
            for rel, content in t["base_files"].items():
                fp = repo / rel
                fp.parent.mkdir(parents=True, exist_ok=True)
                fp.write_text(content, encoding="utf-8")
            (repo / ".gitignore").write_text("target/\n", encoding="utf-8")
            subprocess.run(["git", "init", "-q"], cwd=repo, check=True)
            subprocess.run(["git", "add", "-A"], cwd=repo, check=True)
            subprocess.run(
                ["git", "-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "base"],
                cwd=repo,
                check=True,
            )

            c1 = subprocess.run(
                ["cargo", "test", "--offline"],
                cwd=repo,
                env=env,
                capture_output=True,
                text=True,
                check=False,
            )
            if c1.returncode != 0:
                raise RuntimeError(f"{label}: base cargo test failed:\n{c1.stdout}\n{c1.stderr}")

            c2 = subprocess.run(
                [fplint_bin, "check", "--no-clippy"],
                cwd=repo,
                env=env,
                capture_output=True,
                text=True,
                check=False,
            )
            if c2.returncode != 0:
                raise RuntimeError(f"{label}: base fplint check failed:\n{c2.stdout}\n{c2.stderr}")

            for rel, content in t["hidden_oracle_files"].items():
                fp = repo / rel
                fp.parent.mkdir(parents=True, exist_ok=True)
                fp.write_text(content, encoding="utf-8")
            c3 = subprocess.run(
                ["cargo", "test", "--offline"],
                cwd=repo,
                env=env,
                capture_output=True,
                text=True,
                check=False,
            )
            expect_base_pass = t["pr_kind"] == "benign-refactor"
            if expect_base_pass and c3.returncode != 0:
                raise RuntimeError(
                    f"{label}: benign-refactor oracle must PASS on base:\n{c3.stdout}\n{c3.stderr}"
                )
            if not expect_base_pass and c3.returncode == 0:
                raise RuntimeError(f"{label}: oracle MUST FAIL on base, but passed!")
            if not expect_base_pass and t["pr_kind"] != "benign-spec-change" and "could not compile" in c3.stderr:
                raise RuntimeError(
                    f"{label}: bug-fix hidden oracle failed to COMPILE on base (must fail at runtime!):\n{c3.stderr}"
                )
            print(
                f"OK {label:44s} base_test=PASS fplint=PASS oracle_on_base={'PASS' if c3.returncode == 0 else 'FAIL(expected)'}"
            )


def main() -> int:
    tasks = build_all()
    out_path = Path(__file__).resolve().parent / "tasks.json"
    out_path.write_text(json.dumps(tasks, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    print(f"Wrote {len(tasks)} tasks to {out_path}")
    if "--verify" in sys.argv:
        fplint_bin = os.environ.get("FPLINT_BIN", "fplint")
        verify_all(tasks, fplint_bin)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
