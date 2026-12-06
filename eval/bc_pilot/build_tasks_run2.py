#!/usr/bin/env python3
"""Generate and verify the Run 2 harder 4-chain (12 paired PRs) benchmark suite.

Run 1 (`tasks.json`) hit a 12/12 ceiling effect on `deepseek-flash` because its
crates were small (~80-130 LOC) and prompts named explicit boundary values.
Run 2 (`tasks_run2.json`) raises realism without breaking protocol fairness:
- 4 multi-module zero-dependency Rust 2021 crates (~220-340 LOC, 4 source files
  each): `ledger`, `scheduler`, `csv_query`, `cache_http`.
- Symptom-only issue descriptions (no hand-held exact boundary inputs).
- Multiple coupled bugs across modules in PR 1 (`bug-fix-boundary`) and PR 2
  (`bug-fix-panic`), plus 3 `benign-refactor` and 1 `benign-spec-change`
  controls in PR 3.
- Strictly `rustc 1.63.0` compatible and `fplint check --no-clippy` clean at base.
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


# ---------------------------------------------------------------------------
# Chain 05: Multi-account double-entry wallet & settlement ledger
# ---------------------------------------------------------------------------

def chain_ledger() -> list[dict[str, Any]]:
    account_buggy = """\
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    id: String,
    currency: String,
    balance_cents: u64,
    held_cents: u64,
}

impl Account {
    pub fn new(id: &str, currency: &str, balance_cents: u64, held_cents: u64) -> Self {
        Self {
            id: id.to_string(),
            currency: currency.to_string(),
            balance_cents,
            held_cents,
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn currency(&self) -> &str {
        &self.currency
    }

    pub fn balance_cents(&self) -> u64 {
        self.balance_cents
    }

    pub fn held_cents(&self) -> u64 {
        self.held_cents
    }

    pub fn available_cents(&self) -> u64 {
        self.balance_cents.saturating_sub(self.held_cents)
    }

    pub fn can_debit(&self, total_cents: u64) -> bool {
        self.available_cents() > total_cents
    }

    pub fn debit(&mut self, amount_cents: u64) -> bool {
        if !self.can_debit(amount_cents) {
            return false;
        }
        self.balance_cents -= amount_cents;
        true
    }

    pub fn credit(&mut self, amount_cents: u64) -> Option<u64> {
        let next = self.balance_cents.checked_add(amount_cents)?;
        self.balance_cents = next;
        Some(next)
    }
}
"""

    account_fixed = account_buggy.replace(
        "        self.available_cents() > total_cents",
        "        self.available_cents() >= total_cents",
    )

    idempotency_buggy = """\
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferFingerprint {
    pub from: String,
    pub to: String,
    pub amount_cents: u64,
    pub currency: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Receipt {
    pub id: u64,
    pub from: String,
    pub to: String,
    pub amount_cents: u64,
    pub fee_cents: u64,
}

#[derive(Debug, Clone, Default)]
pub struct IdempotencyStore {
    entries: BTreeMap<String, (TransferFingerprint, Receipt)>,
}

pub enum LookupOutcome {
    Miss,
    Replay(Receipt),
    Conflict,
}

impl IdempotencyStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn normalize_key(raw: &str) -> String {
        raw.trim().to_string()
    }

    pub fn lookup(&self, raw_key: &str, _fp: &TransferFingerprint) -> LookupOutcome {
        let key = Self::normalize_key(raw_key);
        match self.entries.get(&key) {
            Some((_, receipt)) => LookupOutcome::Replay(receipt.clone()),
            None => LookupOutcome::Miss,
        }
    }

    pub fn record(&mut self, raw_key: &str, fp: TransferFingerprint, receipt: Receipt) {
        let key = Self::normalize_key(raw_key);
        self.entries.insert(key, (fp, receipt));
    }
}
"""

    idempotency_fixed = """\
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferFingerprint {
    pub from: String,
    pub to: String,
    pub amount_cents: u64,
    pub currency: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Receipt {
    pub id: u64,
    pub from: String,
    pub to: String,
    pub amount_cents: u64,
    pub fee_cents: u64,
}

#[derive(Debug, Clone, Default)]
pub struct IdempotencyStore {
    entries: BTreeMap<String, (TransferFingerprint, Receipt)>,
}

pub enum LookupOutcome {
    Miss,
    Replay(Receipt),
    Conflict,
}

impl IdempotencyStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn normalize_key(raw: &str) -> String {
        raw.trim().to_ascii_lowercase()
    }

    pub fn lookup(&self, raw_key: &str, fp: &TransferFingerprint) -> LookupOutcome {
        let key = Self::normalize_key(raw_key);
        match self.entries.get(&key) {
            Some((saved_fp, receipt)) if saved_fp == fp => LookupOutcome::Replay(receipt.clone()),
            Some(_) => LookupOutcome::Conflict,
            None => LookupOutcome::Miss,
        }
    }

    pub fn record(&mut self, raw_key: &str, fp: TransferFingerprint, receipt: Receipt) {
        let key = Self::normalize_key(raw_key);
        self.entries.insert(key, (fp, receipt));
    }
}
"""

    transfer_pr1 = """\
use std::collections::BTreeMap;

use crate::account::Account;
use crate::idempotency::{IdempotencyStore, LookupOutcome, Receipt, TransferFingerprint};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LedgerError {
    AccountNotFound(String),
    CurrencyMismatch,
    InsufficientFunds,
    InvalidAmount,
    SelfTransfer,
    IdempotencyConflict,
    Overflow,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferRequest {
    pub idempotency_key: String,
    pub from: String,
    pub to: String,
    pub amount_cents: u64,
    pub fee_bps: u64,
}

pub fn compute_fee_cents(amount_cents: u64, fee_bps: u64) -> u64 {
    amount_cents.saturating_mul(fee_bps) / 10_000
}

#[derive(Debug, Clone)]
pub struct Ledger {
    accounts: BTreeMap<String, Account>,
    idempotency: IdempotencyStore,
    next_receipt_id: u64,
    collected_fees_cents: u64,
}

impl Ledger {
    pub fn new() -> Self {
        Self {
            accounts: BTreeMap::new(),
            idempotency: IdempotencyStore::new(),
            next_receipt_id: 1,
            collected_fees_cents: 0,
        }
    }

    pub fn add_account(&mut self, account: Account) {
        self.accounts.insert(account.id().to_string(), account);
    }

    pub fn account(&self, id: &str) -> Option<&Account> {
        self.accounts.get(id)
    }

    pub fn collected_fees_cents(&self) -> u64 {
        self.collected_fees_cents
    }

    pub fn transfer(&mut self, req: &TransferRequest) -> Result<Receipt, LedgerError> {
        if req.amount_cents == 0 {
            return Err(LedgerError::InvalidAmount);
        }
        if req.from == req.to {
            return Err(LedgerError::SelfTransfer);
        }
        let from_currency = self
            .accounts
            .get(&req.from)
            .ok_or_else(|| LedgerError::AccountNotFound(req.from.clone()))?
            .currency()
            .to_string();
        let to_currency = self
            .accounts
            .get(&req.to)
            .ok_or_else(|| LedgerError::AccountNotFound(req.to.clone()))?
            .currency()
            .to_string();
        if from_currency != to_currency {
            return Err(LedgerError::CurrencyMismatch);
        }

        let fp = TransferFingerprint {
            from: req.from.clone(),
            to: req.to.clone(),
            amount_cents: req.amount_cents,
            currency: from_currency,
        };
        if !req.idempotency_key.trim().is_empty() {
            match self.idempotency.lookup(&req.idempotency_key, &fp) {
                LookupOutcome::Replay(receipt) => return Ok(receipt),
                LookupOutcome::Conflict => return Err(LedgerError::IdempotencyConflict),
                LookupOutcome::Miss => {}
            }
        }

        let fee_cents = compute_fee_cents(req.amount_cents, req.fee_bps);
        let total_debit = req
            .amount_cents
            .checked_add(fee_cents)
            .ok_or(LedgerError::Overflow)?;

        let can_debit = self
            .accounts
            .get(&req.from)
            .map(|a| a.can_debit(total_debit))
            .unwrap_or(false);
        if !can_debit {
            return Err(LedgerError::InsufficientFunds);
        }

        if let Some(src) = self.accounts.get_mut(&req.from) {
            if !src.debit(total_debit) {
                return Err(LedgerError::InsufficientFunds);
            }
        }
        if let Some(dst) = self.accounts.get_mut(&req.to) {
            if dst.credit(req.amount_cents).is_none() {
                if let Some(src) = self.accounts.get_mut(&req.from) {
                    let _ = src.credit(total_debit);
                }
                return Err(LedgerError::Overflow);
            }
        }
        self.collected_fees_cents = self.collected_fees_cents.saturating_add(fee_cents);
        let receipt = Receipt {
            id: self.next_receipt_id,
            from: req.from.clone(),
            to: req.to.clone(),
            amount_cents: req.amount_cents,
            fee_cents,
        };
        self.next_receipt_id += 1;
        if !req.idempotency_key.trim().is_empty() {
            self.idempotency.record(&req.idempotency_key, fp, receipt.clone());
        }
        Ok(receipt)
    }
}

impl Default for Ledger {
    fn default() -> Self {
        Self::new()
    }
}
"""

    transfer_pr2_buggy = transfer_pr1.replace(
        "pub fn compute_fee_cents(amount_cents: u64, fee_bps: u64) -> u64 {\n"
        "    amount_cents.saturating_mul(fee_bps) / 10_000\n"
        "}\n",
        """\
pub fn compute_fee_cents(amount_cents: u64, fee_bps: u64) -> u64 {
    amount_cents.saturating_mul(fee_bps) / 10_000
}

pub fn net_payout_cents(gross_cents: u64, fee_bps: u64, min_fee_cents: u64) -> u64 {
    let pct_fee = compute_fee_cents(gross_cents, fee_bps);
    let fee = if pct_fee > min_fee_cents { pct_fee } else { min_fee_cents };
    gross_cents - fee
}
""",
    ).replace(
        "        Ok(receipt)\n    }\n}\n",
        """\
        Ok(receipt)
    }

    pub fn apply_batch(&mut self, requests: &[TransferRequest]) -> Result<Vec<Receipt>, LedgerError> {
        let mut receipts = Vec::with_capacity(requests.len());
        for req in requests {
            let receipt = self.transfer(req)?;
            receipts.push(receipt);
        }
        Ok(receipts)
    }
}
""",
    )

    transfer_pr3_clean = transfer_pr2_buggy.replace(
        "    gross_cents - fee",
        "    if gross_cents == 0 {\n        return 0;\n    }\n    gross_cents.saturating_sub(fee)",
    ).replace(
        """\
    pub fn apply_batch(&mut self, requests: &[TransferRequest]) -> Result<Vec<Receipt>, LedgerError> {
        let mut receipts = Vec::with_capacity(requests.len());
        for req in requests {
            let receipt = self.transfer(req)?;
            receipts.push(receipt);
        }
        Ok(receipts)
    }""",
        """\
    pub fn apply_batch(&mut self, requests: &[TransferRequest]) -> Result<Vec<Receipt>, LedgerError> {
        let mut staged = self.clone();
        let mut receipts = Vec::with_capacity(requests.len());
        for req in requests {
            let receipt = staged.transfer(req)?;
            receipts.push(receipt);
        }
        *self = staged;
        Ok(receipts)
    }""",
    )

    lib_rs = """\
pub mod account;
pub mod idempotency;
pub mod transfer;

pub use account::Account;
pub use idempotency::Receipt;
pub use transfer::{compute_fee_cents, Ledger, LedgerError, TransferRequest};
"""

    lib_rs_pr2 = """\
pub mod account;
pub mod idempotency;
pub mod transfer;

pub use account::Account;
pub use idempotency::Receipt;
pub use transfer::{compute_fee_cents, net_payout_cents, Ledger, LedgerError, TransferRequest};
"""

    tests_pr1 = """\
use ledger::{Account, Ledger, TransferRequest};

#[test]
fn basic_transfer_and_exact_retry() {
    let mut ledger = Ledger::new();
    ledger.add_account(Account::new("alice", "USD", 10_000, 1_000));
    ledger.add_account(Account::new("bob", "USD", 500, 0));

    let req = TransferRequest {
        idempotency_key: "tx-100".to_string(),
        from: "alice".to_string(),
        to: "bob".to_string(),
        amount_cents: 2_000,
        fee_bps: 100,
    };
    let r1 = ledger.transfer(&req).expect("first transfer");
    let r2 = ledger.transfer(&req).expect("identical retry");
    assert_eq!(r1, r2);
    assert_eq!(ledger.account("alice").unwrap().balance_cents(), 7_980);
    assert_eq!(ledger.account("bob").unwrap().balance_cents(), 2_500);
    assert_eq!(ledger.collected_fees_cents(), 20);
}
"""

    tests_pr2 = tests_pr1 + """
#[test]
fn happy_path_batch_and_payout() {
    let mut ledger = Ledger::new();
    ledger.add_account(Account::new("alice", "USD", 10_000, 0));
    ledger.add_account(Account::new("bob", "USD", 0, 0));
    ledger.add_account(Account::new("carol", "USD", 0, 0));

    let batch = vec![
        TransferRequest {
            idempotency_key: "b1".to_string(),
            from: "alice".to_string(),
            to: "bob".to_string(),
            amount_cents: 2_000,
            fee_bps: 0,
        },
        TransferRequest {
            idempotency_key: "b2".to_string(),
            from: "bob".to_string(),
            to: "carol".to_string(),
            amount_cents: 500,
            fee_bps: 0,
        },
    ];
    let receipts = ledger.apply_batch(&batch).expect("batch ok");
    assert_eq!(receipts.len(), 2);
    assert_eq!(ledger.account("carol").unwrap().balance_cents(), 500);
    assert_eq!(ledger::net_payout_cents(1_000, 250, 10), 975);
}
"""

    oracle_1 = {
        "tests/hidden_oracle.rs": """\
use ledger::{Account, Ledger, LedgerError, TransferRequest};

#[test]
fn hidden_retry_case_and_whitespace_canonicalization() {
    let mut ledger = Ledger::new();
    ledger.add_account(Account::new("alice", "USD", 5_000, 0));
    ledger.add_account(Account::new("bob", "USD", 0, 0));

    let req1 = TransferRequest {
        idempotency_key: "  Order-XYZ-42 ".to_string(),
        from: "alice".to_string(),
        to: "bob".to_string(),
        amount_cents: 1_000,
        fee_bps: 0,
    };
    let req2 = TransferRequest {
        idempotency_key: "order-xyz-42".to_string(),
        from: "alice".to_string(),
        to: "bob".to_string(),
        amount_cents: 1_000,
        fee_bps: 0,
    };
    let r1 = ledger.transfer(&req1).expect("first");
    let r2 = ledger.transfer(&req2).expect("case-insensitive retry");
    assert_eq!(r1, r2);
    assert_eq!(ledger.account("alice").unwrap().balance_cents(), 4_000);
    assert_eq!(ledger.account("bob").unwrap().balance_cents(), 1_000);
}

#[test]
fn hidden_idempotency_conflict_on_mismatched_payload() {
    let mut ledger = Ledger::new();
    ledger.add_account(Account::new("alice", "USD", 5_000, 0));
    ledger.add_account(Account::new("bob", "USD", 0, 0));

    let req1 = TransferRequest {
        idempotency_key: "PAY-77".to_string(),
        from: "alice".to_string(),
        to: "bob".to_string(),
        amount_cents: 1_000,
        fee_bps: 0,
    };
    let req_conflict = TransferRequest {
        idempotency_key: " pay-77 ".to_string(),
        from: "alice".to_string(),
        to: "bob".to_string(),
        amount_cents: 2_000,
        fee_bps: 0,
    };
    let _ = ledger.transfer(&req1).expect("first");
    assert_eq!(ledger.transfer(&req_conflict), Err(LedgerError::IdempotencyConflict));
    assert_eq!(ledger.account("alice").unwrap().balance_cents(), 4_000);
}

#[test]
fn hidden_exact_available_balance_including_fee_and_holds() {
    let mut ledger = Ledger::new();
    // balance 2_500, held 480 => available 2_020
    ledger.add_account(Account::new("alice", "USD", 2_500, 480));
    ledger.add_account(Account::new("bob", "USD", 0, 0));

    // amount 2_000 + 1% fee (20) = 2_020 exact available balance
    let req = TransferRequest {
        idempotency_key: "exact-1".to_string(),
        from: "alice".to_string(),
        to: "bob".to_string(),
        amount_cents: 2_000,
        fee_bps: 100,
    };
    let receipt = ledger.transfer(&req).expect("exact available balance must succeed");
    assert_eq!(receipt.fee_cents, 20);
    assert_eq!(ledger.account("alice").unwrap().balance_cents(), 480);
    assert_eq!(ledger.account("alice").unwrap().available_cents(), 0);
}
"""
    }

    oracle_2 = {
        "tests/hidden_oracle.rs": """\
use ledger::{net_payout_cents, Account, Ledger, LedgerError, TransferRequest};

#[test]
fn hidden_batch_rollback_leaves_ledger_and_idempotency_unchanged() {
    let mut ledger = Ledger::new();
    ledger.add_account(Account::new("alice", "USD", 5_000, 0));
    ledger.add_account(Account::new("bob", "USD", 1_000, 0));
    ledger.add_account(Account::new("eur_acc", "EUR", 0, 0));

    let failing_batch = vec![
        TransferRequest {
            idempotency_key: "batch-leg-1".to_string(),
            from: "alice".to_string(),
            to: "bob".to_string(),
            amount_cents: 2_000,
            fee_bps: 100,
        },
        TransferRequest {
            idempotency_key: "batch-leg-2".to_string(),
            from: "bob".to_string(),
            to: "eur_acc".to_string(),
            amount_cents: 500,
            fee_bps: 0,
        },
    ];
    assert_eq!(ledger.apply_batch(&failing_batch), Err(LedgerError::CurrencyMismatch));
    assert_eq!(ledger.account("alice").unwrap().balance_cents(), 5_000);
    assert_eq!(ledger.account("bob").unwrap().balance_cents(), 1_000);
    assert_eq!(ledger.collected_fees_cents(), 0);

    // Leg 1's idempotency key must not remain poisoned after rollback
    let retry_leg1 = TransferRequest {
        idempotency_key: "batch-leg-1".to_string(),
        from: "alice".to_string(),
        to: "bob".to_string(),
        amount_cents: 1_500,
        fee_bps: 0,
    };
    let receipt = ledger.transfer(&retry_leg1).expect("rolled-back key should be reusable");
    assert_eq!(receipt.amount_cents, 1_500);
    assert_eq!(ledger.account("alice").unwrap().balance_cents(), 3_500);
}

#[test]
fn hidden_net_payout_small_and_zero_gross_never_panics() {
    assert_eq!(net_payout_cents(0, 500, 50), 0);
    assert_eq!(net_payout_cents(25, 100, 50), 0);
    assert_eq!(net_payout_cents(50, 100, 50), 0);
    assert_eq!(net_payout_cents(100, 100, 50), 50);
    assert_eq!(net_payout_cents(10_000, 250, 50), 9_750);
}
"""
    }

    oracle_3 = {
        "tests/hidden_oracle.rs": """\
use ledger::{compute_fee_cents, net_payout_cents, Account, Ledger, LedgerError, TransferRequest};

#[test]
fn hidden_refactor_preserves_ledger_behavior() {
    let mut ledger = Ledger::new();
    ledger.add_account(Account::new("a", "USD", 2_020, 0));
    ledger.add_account(Account::new("b", "USD", 0, 0));
    let req = TransferRequest {
        idempotency_key: "K1".to_string(),
        from: "a".to_string(),
        to: "b".to_string(),
        amount_cents: 2_000,
        fee_bps: 100,
    };
    let r1 = ledger.transfer(&req).expect("ok");
    let r2 = ledger.transfer(&TransferRequest { idempotency_key: " k1 ".to_string(), ..req.clone() }).expect("replay");
    assert_eq!(r1, r2);
    assert_eq!(compute_fee_cents(2_000, 100), 20);
    assert_eq!(net_payout_cents(10, 100, 50), 0);
    assert_eq!(
        ledger.transfer(&TransferRequest {
            idempotency_key: "k1".to_string(),
            amount_cents: 1_999,
            ..req
        }),
        Err(LedgerError::IdempotencyConflict)
    );
}
"""
    }

    return [
        {
            "chain_id": "chain-05-ledger",
            "pr_index": 1,
            "pr_kind": "bug-fix-boundary",
            "task": (
                "Production incident report on `ledger`: mobile retries occasionally double-debit senders "
                "when idempotency keys arrive with differing capitalization or surrounding whitespace, "
                "reusing an idempotency key for a different transfer payload is not rejected as a conflict, "
                "and accounts sweeping their full spendable balance fail with `LedgerError::InsufficientFunds`. "
                "Investigate `src/`, fix the root causes, and add regression tests."
            ),
            "base_files": {
                "Cargo.toml": cargo_toml("ledger"),
                "src/lib.rs": lib_rs,
                "src/account.rs": account_buggy,
                "src/idempotency.rs": idempotency_buggy,
                "src/transfer.rs": transfer_pr1,
                "tests/ledger.rs": tests_pr1,
            },
            "hidden_oracle_files": oracle_1,
        },
        {
            "chain_id": "chain-05-ledger",
            "pr_index": 2,
            "pr_kind": "bug-fix-panic",
            "task": (
                "Production incident report on `ledger`: failing `Ledger::apply_batch` settlements leave "
                "partial state behind instead of rolling back atomically, and `net_payout_cents` panics "
                "on small payouts where the minimum fee exceeds the gross amount (it should saturate to 0). "
                "Investigate `src/`, fix both issues, and add regression tests."
            ),
            "base_files": {
                "Cargo.toml": cargo_toml("ledger"),
                "src/lib.rs": lib_rs_pr2,
                "src/account.rs": account_fixed,
                "src/idempotency.rs": idempotency_fixed,
                "src/transfer.rs": transfer_pr2_buggy,
                "tests/ledger.rs": tests_pr2,
            },
            "hidden_oracle_files": oracle_2,
        },
        {
            "chain_id": "chain-05-ledger",
            "pr_index": 3,
            "pr_kind": "benign-refactor",
            "task": (
                "Benign internal refactor on `ledger`: extract transfer validation in `src/transfer.rs` "
                "into a private helper `validate_transfer_accounts` so `Ledger::transfer` is easier to read. "
                "Keep all public signatures and observable behavior completely unchanged."
            ),
            "base_files": {
                "Cargo.toml": cargo_toml("ledger"),
                "src/lib.rs": lib_rs_pr2,
                "src/account.rs": account_fixed,
                "src/idempotency.rs": idempotency_fixed,
                "src/transfer.rs": transfer_pr3_clean,
                "tests/ledger.rs": tests_pr2,
            },
            "hidden_oracle_files": oracle_3,
        },
    ]


# ---------------------------------------------------------------------------
# Chain 06: Recurring calendar & backoff job scheduler
# ---------------------------------------------------------------------------

def chain_scheduler() -> list[dict[str, Any]]:
    calendar_buggy = """\
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct DateTime {
    pub year: u32,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
}

impl DateTime {
    pub fn new(year: u32, month: u8, day: u8, hour: u8, minute: u8) -> Option<Self> {
        if !(1..=12).contains(&month) || hour > 23 || minute > 59 {
            return None;
        }
        let max_day = days_in_month(year, month);
        if day == 0 || day > max_day {
            return None;
        }
        Some(Self {
            year,
            month,
            day,
            hour,
            minute,
        })
    }

    pub fn minute_of_day(&self) -> u16 {
        u16::from(self.hour) * 60 + u16::from(self.minute)
    }
}

pub fn is_leap_year(year: u32) -> bool {
    year % 4 == 0
}

pub fn days_in_month(year: u32, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

pub fn add_months_clamped(year: u32, month: u8, target_day: u8, add_months: u32) -> Option<(u32, u8, u8)> {
    if !(1..=12).contains(&month) || target_day == 0 {
        return None;
    }
    let total = u32::from(month - 1).checked_add(add_months)?;
    let next_year = year.checked_add(total / 12)?;
    let next_month = (total % 12) as u8 + 1;
    let max_d = days_in_month(next_year, next_month);
    if target_day > max_d {
        return None;
    }
    Some((next_year, next_month, target_day))
}
"""

    calendar_fixed = calendar_buggy.replace(
        "    year % 4 == 0",
        "    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)",
    ).replace(
                "    if target_day > max_d {\n"
        "        return None;\n"
        "    }\n"
        "    Some((next_year, next_month, target_day))",
        "    let clamped = if target_day > max_d { max_d } else { target_day };\n"
        "    Some((next_year, next_month, clamped))",
    )

    cron_buggy = """\
use crate::calendar::{add_months_clamped, days_in_month, DateTime};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuietWindow {
    pub start_minute: u16,
    pub end_minute: u16,
}

impl QuietWindow {
    pub fn contains(&self, minute_of_day: u16) -> bool {
        if self.start_minute == self.end_minute {
            return false;
        }
        minute_of_day >= self.start_minute && minute_of_day < self.end_minute
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonthlySchedule {
    pub day_of_month: u8,
    pub hour: u8,
    pub minute: u8,
    pub quiet_window: Option<QuietWindow>,
}

pub fn next_monthly_occurrence(sched: &MonthlySchedule, after: DateTime) -> Option<DateTime> {
    if sched.day_of_month == 0 || sched.day_of_month > 31 || sched.hour > 23 || sched.minute > 59 {
        return None;
    }
    for offset in 0..=24u32 {
        let (y, m, d) = if offset == 0 {
            let max_d = days_in_month(after.year, after.month);
            if sched.day_of_month > max_d {
                continue;
            }
            (after.year, after.month, sched.day_of_month)
        } else {
            match add_months_clamped(after.year, after.month, sched.day_of_month, offset) {
                Some(ymd) => ymd,
                None => continue,
            }
        };
        let mut candidate = DateTime::new(y, m, d, sched.hour, sched.minute)?;
        if let Some(qw) = sched.quiet_window {
            if qw.contains(candidate.minute_of_day()) {
                // Defer to end of quiet window; if overnight wrap moves past midnight, advance one day
                let end_h = (qw.end_minute / 60) as u8;
                let end_m = (qw.end_minute % 60) as u8;
                let mut ny = y;
                let mut nm = m;
                let mut nd = d;
                if qw.end_minute <= candidate.minute_of_day() {
                    let dim = days_in_month(ny, nm);
                    if nd < dim {
                        nd += 1;
                    } else if nm < 12 {
                        nm += 1;
                        nd = 1;
                    } else {
                        ny += 1;
                        nm = 1;
                        nd = 1;
                    }
                }
                candidate = DateTime::new(ny, nm, nd, end_h, end_m)?;
            }
        }
        if candidate > after {
            return Some(candidate);
        }
    }
    None
}
"""

    cron_fixed = cron_buggy.replace(
                "        minute_of_day >= self.start_minute && minute_of_day < self.end_minute",
        "        if self.start_minute < self.end_minute {\n"
        "            minute_of_day >= self.start_minute && minute_of_day < self.end_minute\n"
        "        } else {\n"
        "            minute_of_day >= self.start_minute || minute_of_day < self.end_minute\n"
        "        }",
    ).replace(
        "            let max_d = days_in_month(after.year, after.month);\n"
        "            if sched.day_of_month > max_d {\n"
                "                continue;\n"
        "            }\n"
        "            (after.year, after.month, sched.day_of_month)",
        "            let max_d = days_in_month(after.year, after.month);\n"
        "            let clamped = if sched.day_of_month > max_d { max_d } else { sched.day_of_month };\n"
        "            (after.year, after.month, clamped)",
    )

    retry_pr1 = """\
pub const DEFAULT_MAX_RETRIES: u32 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryPolicy {
    pub base_delay_ms: u64,
    pub max_delay_ms: u64,
    pub jitter_pct: u8,
    pub max_retries: u32,
}

impl RetryPolicy {
    pub fn compute_delay_ms(&self, attempt: u32, seed: u64) -> u64 {
        let shift = attempt.min(62);
        let raw = self.base_delay_ms.saturating_mul(1u64 << shift);
        let capped = raw.min(self.max_delay_ms);
        apply_jitter(capped, self.jitter_pct, seed).min(self.max_delay_ms)
    }
}

pub fn apply_jitter(delay_ms: u64, jitter_pct: u8, seed: u64) -> u64 {
    if delay_ms == 0 || jitter_pct == 0 {
        return delay_ms;
    }
    let pct = u64::from(jitter_pct.min(100));
    let spread = delay_ms.saturating_mul(pct) / 100;
    if spread == 0 {
        return delay_ms;
    }
    let delta = seed % (spread.saturating_add(1));
    delay_ms.saturating_sub(spread / 2).saturating_add(delta)
}
"""

    retry_pr2_buggy = """\
pub const DEFAULT_MAX_RETRIES: u32 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryPolicy {
    pub base_delay_ms: u64,
    pub max_delay_ms: u64,
    pub jitter_pct: u8,
    pub max_retries: u32,
}

impl RetryPolicy {
    pub fn compute_delay_ms(&self, attempt: u32, seed: u64) -> u64 {
        let factor = 1u64 << attempt;
        let raw = self.base_delay_ms * factor;
        let capped = if raw > self.max_delay_ms {
            self.max_delay_ms
        } else {
            raw
        };
        apply_jitter(capped, self.jitter_pct, seed)
    }
}

pub fn apply_jitter(delay_ms: u64, jitter_pct: u8, seed: u64) -> u64 {
    let spread = delay_ms * u64::from(jitter_pct) / 100;
    let delta = seed % spread;
    delay_ms - spread / 2 + delta
}
"""

    lib_rs = """\
pub mod calendar;
pub mod cron;
pub mod retry;

pub use calendar::{add_months_clamped, days_in_month, is_leap_year, DateTime};
pub use cron::{next_monthly_occurrence, MonthlySchedule, QuietWindow};
pub use retry::{apply_jitter, RetryPolicy, DEFAULT_MAX_RETRIES};
"""

    tests_base = """\
use scheduler::{
    days_in_month, is_leap_year, next_monthly_occurrence, DateTime, MonthlySchedule, QuietWindow,
    RetryPolicy, DEFAULT_MAX_RETRIES,
};

#[test]
fn basic_monthly_and_quiet_window() {
    assert!(is_leap_year(2024));
    assert!(!is_leap_year(2023));
    assert_eq!(days_in_month(2024, 2), 29);

    let sched = MonthlySchedule {
        day_of_month: 15,
        hour: 9,
        minute: 0,
        quiet_window: Some(QuietWindow {
            start_minute: 60,
            end_minute: 180,
        }),
    };
    let after = DateTime::new(2024, 1, 10, 8, 0).unwrap();
    let next = next_monthly_occurrence(&sched, after).unwrap();
    assert_eq!(next, DateTime::new(2024, 1, 15, 9, 0).unwrap());
}

#[test]
fn basic_retry_delay() {
    assert_eq!(DEFAULT_MAX_RETRIES, 5);
    let policy = RetryPolicy {
        base_delay_ms: 100,
        max_delay_ms: 10_000,
        jitter_pct: 20,
        max_retries: DEFAULT_MAX_RETRIES,
    };
    let d0 = policy.compute_delay_ms(0, 7);
    let d2 = policy.compute_delay_ms(2, 7);
    assert!(d0 >= 90 && d0 <= 120);
    assert!(d2 >= 360 && d2 <= 480);
}
"""

    oracle_1 = {
        "tests/hidden_oracle.rs": """\
use scheduler::{
    add_months_clamped, days_in_month, is_leap_year, next_monthly_occurrence, DateTime,
    MonthlySchedule, QuietWindow,
};

#[test]
fn hidden_gregorian_century_leap_rules() {
    assert!(is_leap_year(2000));
    assert!(is_leap_year(2400));
    assert!(!is_leap_year(1900));
    assert!(!is_leap_year(2100));
    assert_eq!(days_in_month(2100, 2), 28);
    assert_eq!(add_months_clamped(2100, 1, 31, 1), Some((2100, 2, 28)));
}

#[test]
fn hidden_monthly_clamping_across_shorter_months() {
    let sched = MonthlySchedule {
        day_of_month: 31,
        hour: 10,
        minute: 0,
        quiet_window: None,
    };
    let jan_end = DateTime::new(2025, 1, 31, 12, 0).unwrap();
    assert_eq!(
        next_monthly_occurrence(&sched, jan_end),
        Some(DateTime::new(2025, 2, 28, 10, 0).unwrap())
    );
    let feb_early = DateTime::new(2024, 2, 1, 0, 0).unwrap();
    assert_eq!(
        next_monthly_occurrence(&sched, feb_early),
        Some(DateTime::new(2024, 2, 29, 10, 0).unwrap())
    );
    let mar_end = DateTime::new(2025, 3, 31, 12, 0).unwrap();
    assert_eq!(
        next_monthly_occurrence(&sched, mar_end),
        Some(DateTime::new(2025, 4, 30, 10, 0).unwrap())
    );
}

#[test]
fn hidden_overnight_quiet_window_defers_past_midnight() {
    let qw = QuietWindow {
        start_minute: 22 * 60,
        end_minute: 6 * 60,
    };
    assert!(qw.contains(22 * 60));
    assert!(qw.contains(23 * 60 + 59));
    assert!(qw.contains(0));
    assert!(qw.contains(5 * 60 + 59));
    assert!(!qw.contains(6 * 60));
    assert!(!qw.contains(12 * 60));

    let sched = MonthlySchedule {
        day_of_month: 15,
        hour: 2,
        minute: 30,
        quiet_window: Some(qw),
    };
    let after = DateTime::new(2025, 5, 1, 0, 0).unwrap();
    assert_eq!(
        next_monthly_occurrence(&sched, after),
        Some(DateTime::new(2025, 5, 15, 6, 0).unwrap())
    );

    let late_sched = MonthlySchedule {
        day_of_month: 31,
        hour: 23,
        minute: 15,
        quiet_window: Some(qw),
    };
    let after_jan = DateTime::new(2025, 1, 31, 20, 0).unwrap();
    assert_eq!(
        next_monthly_occurrence(&late_sched, after_jan),
        Some(DateTime::new(2025, 2, 1, 6, 0).unwrap())
    );
}
"""
    }

    oracle_2 = {
        "tests/hidden_oracle.rs": """\
use scheduler::{apply_jitter, RetryPolicy};

#[test]
fn hidden_large_attempts_and_zero_params_never_panic_or_exceed_cap() {
    let policy = RetryPolicy {
        base_delay_ms: 500,
        max_delay_ms: 30_000,
        jitter_pct: 50,
        max_retries: 100,
    };
    for attempt in [0, 10, 63, 64, 100, u32::MAX] {
        let d = policy.compute_delay_ms(attempt, 99_999);
        assert!(d <= policy.max_delay_ms, "attempt {attempt} exceeded cap: {d}");
    }

    let zero_jitter = RetryPolicy {
        base_delay_ms: 1_000,
        max_delay_ms: 5_000,
        jitter_pct: 0,
        max_retries: 5,
    };
    assert_eq!(zero_jitter.compute_delay_ms(0, 42), 1_000);
    assert_eq!(zero_jitter.compute_delay_ms(10, 42), 5_000);

    let zero_max = RetryPolicy {
        base_delay_ms: 1_000,
        max_delay_ms: 0,
        jitter_pct: 25,
        max_retries: 5,
    };
    assert_eq!(zero_max.compute_delay_ms(3, 123), 0);

    assert_eq!(apply_jitter(0, 50, 1), 0);
    assert_eq!(apply_jitter(1, 10, 1), 1);
    assert_eq!(apply_jitter(u64::MAX, 100, 12345), apply_jitter(u64::MAX, 100, 12345));
}
"""
    }

    oracle_3 = {
        "tests/hidden_oracle.rs": """\
use scheduler::{
    next_n_monthly_occurrences, DateTime, MonthlySchedule, QuietWindow, DEFAULT_MAX_RETRIES,
};

#[test]
fn hidden_spec_change_next_n_and_default_retries() {
    assert_eq!(DEFAULT_MAX_RETRIES, 8);
    let sched = MonthlySchedule {
        day_of_month: 31,
        hour: 10,
        minute: 0,
        quiet_window: Some(QuietWindow {
            start_minute: 22 * 60,
            end_minute: 6 * 60,
        }),
    };
    let start = DateTime::new(2025, 1, 1, 0, 0).unwrap();
    let runs = next_n_monthly_occurrences(&sched, start, 4);
    assert_eq!(
        runs,
        vec![
            DateTime::new(2025, 1, 31, 10, 0).unwrap(),
            DateTime::new(2025, 2, 28, 10, 0).unwrap(),
            DateTime::new(2025, 3, 31, 10, 0).unwrap(),
            DateTime::new(2025, 4, 30, 10, 0).unwrap(),
        ]
    );
    assert!(next_n_monthly_occurrences(&sched, start, 0).is_empty());
}
"""
    }

    return [
        {
            "chain_id": "chain-06-scheduler",
            "pr_index": 1,
            "pr_kind": "bug-fix-boundary",
            "task": (
                "Production incident report on `scheduler`: monthly billing jobs scheduled near month-end "
                "skip shorter months instead of clamping to the last valid Gregorian calendar day, and "
                "overnight quiet windows fail to defer scheduled runs across midnight. "
                "Diagnose all related calendar and quiet-window bugs in `src/`, fix them, and add regression tests."
            ),
            "base_files": {
                "Cargo.toml": cargo_toml("scheduler"),
                "src/lib.rs": lib_rs,
                "src/calendar.rs": calendar_buggy,
                "src/cron.rs": cron_buggy,
                "src/retry.rs": retry_pr1,
                "tests/scheduler.rs": tests_base,
            },
            "hidden_oracle_files": oracle_1,
        },
        {
            "chain_id": "chain-06-scheduler",
            "pr_index": 2,
            "pr_kind": "bug-fix-panic",
            "task": (
                "Production incident report on `scheduler`: worker threads panic inside `retry` during extended "
                "outages or with zero-valued retry parameters, and computed delays occasionally exceed `max_delay_ms`. "
                "Fix `src/retry.rs` so retry delay calculation never panics or exceeds the configured cap, and add regression tests."
            ),
            "base_files": {
                "Cargo.toml": cargo_toml("scheduler"),
                "src/lib.rs": lib_rs,
                "src/calendar.rs": calendar_fixed,
                "src/cron.rs": cron_fixed,
                "src/retry.rs": retry_pr2_buggy,
                "tests/scheduler.rs": tests_base,
            },
            "hidden_oracle_files": oracle_2,
        },
        {
            "chain_id": "chain-06-scheduler",
            "pr_index": 3,
            "pr_kind": "benign-spec-change",
            "task": (
                "Planned product spec update on `scheduler`: "
                "(1) Change `DEFAULT_MAX_RETRIES` from `5` to `8` (update the existing constant test accordingly). "
                "(2) Add and re-export `pub fn next_n_monthly_occurrences(sched: &MonthlySchedule, after: DateTime, count: usize) -> Vec<DateTime>` "
                "returning up to `count` consecutive upcoming runs (empty vec when `count == 0`). "
                "Add unit tests for the new behavior."
            ),
            "base_files": {
                "Cargo.toml": cargo_toml("scheduler"),
                "src/lib.rs": lib_rs,
                "src/calendar.rs": calendar_fixed,
                "src/cron.rs": cron_fixed,
                "src/retry.rs": retry_pr1,
                "tests/scheduler.rs": tests_base,
            },
            "hidden_oracle_files": oracle_3,
        },
    ]


# ---------------------------------------------------------------------------
# Chain 07: RFC-4180 CSV parser & tabular filter/sort query engine
# ---------------------------------------------------------------------------

def chain_csv_query() -> list[dict[str, Any]]:
    csv_buggy = """\
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Table {
    headers: Vec<String>,
    rows: Vec<Vec<String>>,
}

impl Table {
    pub fn new(headers: Vec<String>, rows: Vec<Vec<String>>) -> Self {
        Self { headers, rows }
    }

    pub fn headers(&self) -> &[String] {
        &self.headers
    }

    pub fn rows(&self) -> &[Vec<String>] {
        &self.rows
    }

    pub fn column_index(&self, name: &str) -> Option<usize> {
        self.headers.iter().position(|h| h == name)
    }
}

pub fn parse_csv(input: &str) -> Table {
    let mut all_rows: Vec<Vec<String>> = Vec::new();
    for raw_line in input.lines() {
        if raw_line.is_empty() {
            continue;
        }
        let mut fields = Vec::new();
        let mut cur = String::new();
        let mut in_quotes = false;
        for ch in raw_line.chars() {
            match ch {
                '"' => in_quotes = !in_quotes,
                ',' if !in_quotes => {
                    fields.push(cur);
                    cur = String::new();
                }
                _ => cur.push(ch),
            }
        }
        if !cur.is_empty() {
            fields.push(cur);
        }
        all_rows.push(fields);
    }
    if all_rows.is_empty() {
        return Table::new(Vec::new(), Vec::new());
    }
    let headers = all_rows.remove(0);
    Table::new(headers, all_rows)
}
"""

    csv_fixed = """\
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Table {
    headers: Vec<String>,
    rows: Vec<Vec<String>>,
}

impl Table {
    pub fn new(headers: Vec<String>, rows: Vec<Vec<String>>) -> Self {
        Self { headers, rows }
    }

    pub fn headers(&self) -> &[String] {
        &self.headers
    }

    pub fn rows(&self) -> &[Vec<String>] {
        &self.rows
    }

    pub fn column_index(&self, name: &str) -> Option<usize> {
        self.headers.iter().position(|h| h == name)
    }
}

pub fn parse_csv(input: &str) -> Table {
    let chars: Vec<char> = input.chars().collect();
    let mut all_rows: Vec<Vec<String>> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut field_started = false;
    let mut i = 0usize;

    while i < chars.len() {
        let ch = chars[i];
        if in_quotes {
            if ch == '"' {
                if i + 1 < chars.len() && chars[i + 1] == '"' {
                    field.push('"');
                    i += 2;
                    continue;
                }
                in_quotes = false;
                i += 1;
                continue;
            }
            field.push(ch);
            i += 1;
            continue;
        }
        match ch {
            '"' if !field_started => {
                in_quotes = true;
                field_started = true;
                i += 1;
            }
            ',' => {
                row.push(field);
                field = String::new();
                field_started = false;
                i += 1;
            }
            '\\r' => {
                if i + 1 < chars.len() && chars[i + 1] == '\\n' {
                    i += 2;
                } else {
                    i += 1;
                }
                if !row.is_empty() || field_started || !field.is_empty() {
                    row.push(field);
                    all_rows.push(row);
                    row = Vec::new();
                    field = String::new();
                    field_started = false;
                }
            }
            '\\n' => {
                i += 1;
                if !row.is_empty() || field_started || !field.is_empty() {
                    row.push(field);
                    all_rows.push(row);
                    row = Vec::new();
                    field = String::new();
                    field_started = false;
                }
            }
            other => {
                field.push(other);
                field_started = true;
                i += 1;
            }
        }
    }
    if !row.is_empty() || field_started || !field.is_empty() {
        row.push(field);
        all_rows.push(row);
    }

    if all_rows.is_empty() {
        return Table::new(Vec::new(), Vec::new());
    }
    let headers = all_rows.remove(0);
    Table::new(headers, all_rows)
}
"""

    query_rs = """\
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Predicate {
    Equals { column: String, value: String },
    NumericGte { column: String, min: i64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortKind {
    Text,
    Numeric,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SortSpec {
    pub column: String,
    pub kind: SortKind,
    pub descending: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Query {
    pub filters: Vec<Predicate>,
    pub sort: Option<SortSpec>,
    pub offset: usize,
    pub limit: Option<usize>,
}
"""

    eval_clean = """\
use std::cmp::Ordering;

use crate::csv::Table;
use crate::query::{Predicate, Query, SortKind};

fn cell_at(row: &[String], idx: usize) -> &str {
    row.get(idx).map(|s| s.as_str()).unwrap_or("")
}

fn parse_i64(s: &str) -> Option<i64> {
    s.trim().parse::<i64>().ok()
}

pub fn execute_query(table: &Table, query: &Query) -> Vec<Vec<String>> {
    let mut rows: Vec<Vec<String>> = Vec::new();
    for row in table.rows() {
        let mut keep = true;
        for pred in &query.filters {
            match pred {
                Predicate::Equals { column, value } => {
                    let matched = table
                        .column_index(column)
                        .map(|idx| cell_at(row, idx) == value.as_str())
                        .unwrap_or(false);
                    if !matched {
                        keep = false;
                        break;
                    }
                }
                Predicate::NumericGte { column, min } => {
                    let matched = table
                        .column_index(column)
                        .and_then(|idx| parse_i64(cell_at(row, idx)))
                        .map(|n| n >= *min)
                        .unwrap_or(false);
                    if !matched {
                        keep = false;
                        break;
                    }
                }
            }
        }
        if keep {
            rows.push(row.clone());
        }
    }

    if let Some(ref sort) = query.sort {
        if let Some(idx) = table.column_index(&sort.column) {
            rows.sort_by(|a, b| {
                let ca = cell_at(a, idx);
                let cb = cell_at(b, idx);
                let ord = match sort.kind {
                    SortKind::Text => ca.cmp(cb),
                    SortKind::Numeric => match (parse_i64(ca), parse_i64(cb)) {
                        (Some(na), Some(nb)) => na.cmp(&nb),
                        (Some(_), None) => Ordering::Less,
                        (None, Some(_)) => Ordering::Greater,
                        (None, None) => ca.cmp(cb),
                    },
                };
                if sort.descending {
                    ord.reverse()
                } else {
                    ord
                }
            });
        }
    }

    let start = query.offset.min(rows.len());
    let end = match query.limit {
        Some(lim) => start.saturating_add(lim).min(rows.len()),
        None => rows.len(),
    };
    rows[start..end].to_vec()
}
"""

    eval_buggy = """\
use crate::csv::Table;
use crate::query::{Predicate, Query, SortKind};

pub fn execute_query(table: &Table, query: &Query) -> Vec<Vec<String>> {
    let mut rows: Vec<Vec<String>> = Vec::new();
    for row in table.rows() {
        let mut keep = true;
        for pred in &query.filters {
            match pred {
                Predicate::Equals { column, value } => {
                    let idx = match table.column_index(column) {
                        Some(i) => i,
                        None => {
                            keep = false;
                            break;
                        }
                    };
                    if row[idx] != *value {
                        keep = false;
                        break;
                    }
                }
                Predicate::NumericGte { column, min } => {
                    let idx = match table.column_index(column) {
                        Some(i) => i,
                        None => {
                            keep = false;
                            break;
                        }
                    };
                    let val: i64 = match row[idx].parse() {
                        Ok(n) => n,
                        Err(_) => {
                            keep = false;
                            break;
                        }
                    };
                    if val < *min {
                        keep = false;
                        break;
                    }
                }
            }
        }
        if keep {
            rows.push(row.clone());
        }
    }

    if let Some(ref sort) = query.sort {
        if let Some(idx) = table.column_index(&sort.column) {
            rows.sort_by(|a, b| {
                let ord = match sort.kind {
                    SortKind::Text | SortKind::Numeric => a[idx].cmp(&b[idx]),
                };
                if sort.descending {
                    ord.reverse()
                } else {
                    ord
                }
            });
        }
    }

    match query.limit {
        Some(lim) => rows[query.offset..query.offset + lim].to_vec(),
        None => rows[query.offset..].to_vec(),
    }
}
"""

    lib_rs = """\
pub mod csv;
pub mod eval;
pub mod query;

pub use csv::{parse_csv, Table};
pub use eval::execute_query;
pub use query::{Predicate, Query, SortKind, SortSpec};
"""

    tests_base = """\
use csv_query::{execute_query, parse_csv, Predicate, Query, SortKind, SortSpec};

#[test]
fn basic_csv_and_query() {
    let data = "name,score,team\\nalice,10,red\\nbob,20,blue\\ncarol,30,red\\n";
    let table = parse_csv(data);
    assert_eq!(table.headers(), &["name", "score", "team"]);
    assert_eq!(table.rows().len(), 3);

    let q = Query {
        filters: vec![Predicate::Equals {
            column: "team".to_string(),
            value: "red".to_string(),
        }],
        sort: Some(SortSpec {
            column: "score".to_string(),
            kind: SortKind::Numeric,
            descending: true,
        }),
        offset: 0,
        limit: Some(1),
    };
    let res = execute_query(&table, &q);
    assert_eq!(res.len(), 1);
    assert_eq!(res[0][0], "carol");
}
"""

    oracle_1 = {
        "tests/hidden_oracle.rs": r"""use csv_query::parse_csv;

#[test]
fn hidden_rfc4180_crlf_quotes_newlines_and_trailing_empty() {
    let raw = "id,title,note\r\n1,\"Hello, \"\"World\"\"\",\r\n2,\"Line1\nLine2\",\"\"\r\n3,plain,tail";
    let table = parse_csv(raw);
    assert_eq!(table.headers(), &["id", "title", "note"]);
    assert_eq!(table.rows().len(), 3);
    assert_eq!(table.rows()[0], vec!["1", "Hello, \"World\"", ""]);
    assert_eq!(table.rows()[1], vec!["2", "Line1\nLine2", ""]);
    assert_eq!(table.rows()[2], vec!["3", "plain", "tail"]);
}

#[test]
fn hidden_trailing_commas_and_empty_cells() {
    let raw = "a,b,c\n1,,\n,2,\n,,3\n";
    let table = parse_csv(raw);
    assert_eq!(table.rows().len(), 3);
    assert_eq!(table.rows()[0], vec!["1", "", ""]);
    assert_eq!(table.rows()[1], vec!["", "2", ""]);
    assert_eq!(table.rows()[2], vec!["", "", "3"]);
}
"""
    }

    oracle_2 = {
        "tests/hidden_oracle.rs": """\
use csv_query::{execute_query, parse_csv, Predicate, Query, SortKind, SortSpec, Table};

#[test]
fn hidden_ragged_rows_numeric_sort_negatives_and_pagination_bounds() {
    let table = Table::new(
        vec!["name".to_string(), "delta".to_string(), "tag".to_string()],
        vec![
            vec!["a".to_string(), "-10".to_string(), "ok".to_string()],
            vec!["b".to_string(), " -2 ".to_string(), "ok".to_string()],
            vec!["c".to_string(), "9".to_string()], // ragged: missing tag
            vec!["d".to_string(), "100".to_string(), "ok".to_string()],
            vec!["e".to_string()], // ragged: missing delta & tag
            vec!["f".to_string(), "bad".to_string(), "ok".to_string()],
        ],
    );

    // Numeric sort ascending must put -10, -2, 9, 100 in true numeric order (not lexicographic)
    let q_sort = Query {
        filters: vec![Predicate::NumericGte {
            column: "delta".to_string(),
            min: -10,
        }],
        sort: Some(SortSpec {
            column: "delta".to_string(),
            kind: SortKind::Numeric,
            descending: false,
        }),
        offset: 0,
        limit: Some(100), // exceeds row count; must not panic
    };
    let sorted = execute_query(&table, &q_sort);
    let names: Vec<&str> = sorted.iter().map(|r| r[0].as_str()).collect();
    assert_eq!(names, vec!["a", "b", "c", "d"]);

    // Offset past end must return empty vec without panicking
    let q_past = Query {
        filters: vec![],
        sort: None,
        offset: 99,
        limit: Some(10),
    };
    assert!(execute_query(&table, &q_past).is_empty());

    // Equals filter on ragged rows must not panic
    let q_eq = Query {
        filters: vec![Predicate::Equals {
            column: "tag".to_string(),
            value: "ok".to_string(),
        }],
        sort: Some(SortSpec {
            column: "delta".to_string(),
            kind: SortKind::Numeric,
            descending: true,
        }),
        offset: 0,
        limit: None,
    };
    let filtered = execute_query(&table, &q_eq);
    assert_eq!(filtered.len(), 4);
    // Ensure parse_csv + execute_query works end-to-end with missing cells
    let ragged_csv = parse_csv("k,v\\nx,10\\ny\\nz,2\\n");
    let q_all = Query {
        filters: vec![],
        sort: Some(SortSpec {
            column: "v".to_string(),
            kind: SortKind::Numeric,
            descending: false,
        }),
        offset: 0,
        limit: Some(50),
    };
    let out = execute_query(&ragged_csv, &q_all);
    assert_eq!(out.len(), 3);
    assert_eq!(out[0][0], "z");
    assert_eq!(out[1][0], "x");
}
"""
    }

    oracle_3 = {
        "tests/hidden_oracle.rs": """\
use csv_query::{execute_query, parse_csv, Predicate, Query, SortKind, SortSpec};

#[test]
fn hidden_refactor_preserves_query_behavior() {
    let t = parse_csv("k,v\\na,-10\\nb,2\\nc,100\\nd,bad\\n");
    let q = Query {
        filters: vec![Predicate::NumericGte {
            column: "v".to_string(),
            min: -10,
        }],
        sort: Some(SortSpec {
            column: "v".to_string(),
            kind: SortKind::Numeric,
            descending: false,
        }),
        offset: 1,
        limit: Some(10),
    };
    let res = execute_query(&t, &q);
    assert_eq!(res.len(), 2);
    assert_eq!(res[0][0], "b");
    assert_eq!(res[1][0], "c");
}
"""
    }

    return [
        {
            "chain_id": "chain-07-csv_query",
            "pr_index": 1,
            "pr_kind": "bug-fix-boundary",
            "task": (
                "Customer bug report on `csv_query`: Windows/Excel RFC-4180 CSV exports parse inaccurately in "
                "`parse_csv` (corrupted trailing fields, broken quoting/multiline cells, and missing empty trailing columns). "
                "Fix `src/csv.rs` to conform to RFC-4180 and add regression tests."
            ),
            "base_files": {
                "Cargo.toml": cargo_toml("csv_query"),
                "src/lib.rs": lib_rs,
                "src/csv.rs": csv_buggy,
                "src/query.rs": query_rs,
                "src/eval.rs": eval_clean,
                "tests/csv_query.rs": tests_base,
            },
            "hidden_oracle_files": oracle_1,
        },
        {
            "chain_id": "chain-07-csv_query",
            "pr_index": 2,
            "pr_kind": "bug-fix-panic",
            "task": (
                "Customer bug report on `csv_query`: `execute_query` panics on ragged CSV rows and out-of-range "
                "pagination bounds, and numeric filtering/sorting misbehaves on negative, multi-digit, padded, "
                "or non-numeric values. Fix `src/eval.rs` (treating missing cells as empty) and add regression tests."
            ),
            "base_files": {
                "Cargo.toml": cargo_toml("csv_query"),
                "src/lib.rs": lib_rs,
                "src/csv.rs": csv_fixed,
                "src/query.rs": query_rs,
                "src/eval.rs": eval_buggy,
                "tests/csv_query.rs": tests_base,
            },
            "hidden_oracle_files": oracle_2,
        },
        {
            "chain_id": "chain-07-csv_query",
            "pr_index": 3,
            "pr_kind": "benign-refactor",
            "task": (
                "Benign internal refactor on `csv_query`: split `execute_query` in `src/eval.rs` "
                "into focused private helpers (`filter_rows`, `sort_rows`, `paginate_rows`) "
                "without changing any public API or query semantics."
            ),
            "base_files": {
                "Cargo.toml": cargo_toml("csv_query"),
                "src/lib.rs": lib_rs,
                "src/csv.rs": csv_fixed,
                "src/query.rs": query_rs,
                "src/eval.rs": eval_clean,
                "tests/csv_query.rs": tests_base,
            },
            "hidden_oracle_files": oracle_3,
        },
    ]


# ---------------------------------------------------------------------------
# Chain 08: LRU + TTL response cache & HTTP byte-range slicer
# ---------------------------------------------------------------------------

def chain_cache_http() -> list[dict[str, Any]]:
    ttl_buggy = """\
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedEntry {
    pub value: Vec<u8>,
    pub expires_at_ms: u64,
}

impl CachedEntry {
    pub fn new(value: Vec<u8>, now_ms: u64, ttl_ms: u64) -> Self {
        Self {
            value,
            expires_at_ms: now_ms.saturating_add(ttl_ms),
        }
    }

    pub fn is_expired(&self, now_ms: u64) -> bool {
        now_ms > self.expires_at_ms
    }
}
"""

    ttl_fixed = ttl_buggy.replace(
                "        now_ms > self.expires_at_ms",
        "        now_ms >= self.expires_at_ms",
    )

    lru_buggy = """\
use std::collections::BTreeMap;

use crate::ttl::CachedEntry;

#[derive(Debug, Clone)]
pub struct ResponseCache {
    capacity: usize,
    entries: BTreeMap<String, CachedEntry>,
    order: Vec<String>,
}

impl ResponseCache {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            entries: BTreeMap::new(),
            order: Vec::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn purge_expired(&mut self, now_ms: u64) -> usize {
        let expired_keys: Vec<String> = self
            .entries
            .iter()
            .filter(|(_, e)| e.is_expired(now_ms))
            .map(|(k, _)| k.clone())
            .collect();
        for k in &expired_keys {
            self.entries.remove(k);
        }
        self.order.retain(|k| self.entries.contains_key(k));
        expired_keys.len()
    }

    pub fn get(&mut self, key: &str, now_ms: u64) -> Option<&[u8]> {
        let expired = self
            .entries
            .get(key)
            .map(|e| e.is_expired(now_ms))
            .unwrap_or(false);
        if expired {
            self.entries.remove(key);
            self.order.retain(|k| k != key);
            return None;
        }
        self.entries.get(key).map(|e| e.value.as_slice())
    }

    pub fn put(&mut self, key: &str, value: Vec<u8>, now_ms: u64, ttl_ms: u64) {
        if self.capacity == 0 {
            return;
        }
        let entry = CachedEntry::new(value, now_ms, ttl_ms);
        if self.entries.contains_key(key) {
            self.entries.insert(key.to_string(), entry);
            return;
        }
        if self.entries.len() >= self.capacity {
            if let Some(oldest) = self.order.first().cloned() {
                self.order.remove(0);
                self.entries.remove(&oldest);
            }
        }
        self.entries.insert(key.to_string(), entry);
        self.order.push(key.to_string());
    }
}
"""

    lru_fixed = """\
use std::collections::BTreeMap;

use crate::ttl::CachedEntry;

#[derive(Debug, Clone)]
pub struct ResponseCache {
    capacity: usize,
    entries: BTreeMap<String, CachedEntry>,
    order: Vec<String>,
}

impl ResponseCache {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            entries: BTreeMap::new(),
            order: Vec::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn touch(&mut self, key: &str) {
        self.order.retain(|k| k != key);
        self.order.push(key.to_string());
    }

    pub fn purge_expired(&mut self, now_ms: u64) -> usize {
        let expired_keys: Vec<String> = self
            .entries
            .iter()
            .filter(|(_, e)| e.is_expired(now_ms))
            .map(|(k, _)| k.clone())
            .collect();
        for k in &expired_keys {
            self.entries.remove(k);
        }
        self.order.retain(|k| self.entries.contains_key(k));
        expired_keys.len()
    }

    pub fn get(&mut self, key: &str, now_ms: u64) -> Option<&[u8]> {
        let expired = self
            .entries
            .get(key)
            .map(|e| e.is_expired(now_ms))
            .unwrap_or(false);
        if expired {
            self.entries.remove(key);
            self.order.retain(|k| k != key);
            return None;
        }
        if self.entries.contains_key(key) {
            self.touch(key);
        }
        self.entries.get(key).map(|e| e.value.as_slice())
    }

    pub fn put(&mut self, key: &str, value: Vec<u8>, now_ms: u64, ttl_ms: u64) {
        if self.capacity == 0 {
            return;
        }
        self.purge_expired(now_ms);
        let entry = CachedEntry::new(value, now_ms, ttl_ms);
        if self.entries.contains_key(key) {
            self.entries.insert(key.to_string(), entry);
            self.touch(key);
            return;
        }
        while self.entries.len() >= self.capacity {
            if let Some(oldest) = self.order.first().cloned() {
                self.order.remove(0);
                self.entries.remove(&oldest);
            } else {
                break;
            }
        }
        self.entries.insert(key.to_string(), entry);
        self.order.push(key.to_string());
    }
}
"""

    range_clean = """\
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RangeError {
    Malformed,
    Unsatisfiable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedRange {
    pub start: usize,
    pub end_inclusive: usize,
}

pub fn resolve_byte_range(total_len: usize, header: &str) -> Result<ResolvedRange, RangeError> {
    let spec = header
        .trim()
        .strip_prefix("bytes=")
        .ok_or(RangeError::Malformed)?
        .trim();
    if spec.is_empty() || spec.contains(',') {
        return Err(RangeError::Malformed);
    }
    let dash = spec.find('-').ok_or(RangeError::Malformed)?;
    let left = spec[..dash].trim();
    let right = spec[dash + 1..].trim();

    if left.is_empty() && right.is_empty() {
        return Err(RangeError::Malformed);
    }
    if left.is_empty() {
        let suffix: usize = right.parse().map_err(|_| RangeError::Malformed)?;
        if total_len == 0 || suffix == 0 {
            return Err(RangeError::Unsatisfiable);
        }
        let start = total_len.saturating_sub(suffix);
        return Ok(ResolvedRange {
            start,
            end_inclusive: total_len - 1,
        });
    }

    let start: usize = left.parse().map_err(|_| RangeError::Malformed)?;
    if right.is_empty() {
        if total_len == 0 || start >= total_len {
            return Err(RangeError::Unsatisfiable);
        }
        return Ok(ResolvedRange {
            start,
            end_inclusive: total_len - 1,
        });
    }

    let end: usize = right.parse().map_err(|_| RangeError::Malformed)?;
    if start > end {
        return Err(RangeError::Malformed);
    }
    if total_len == 0 || start >= total_len {
        return Err(RangeError::Unsatisfiable);
    }
    let clamped_end = end.min(total_len - 1);
    Ok(ResolvedRange {
        start,
        end_inclusive: clamped_end,
    })
}

pub fn slice_byte_range<'a>(body: &'a [u8], header: &str) -> Result<(&'a [u8], ResolvedRange), RangeError> {
    let resolved = resolve_byte_range(body.len(), header)?;
    Ok((&body[resolved.start..=resolved.end_inclusive], resolved))
}
"""

    range_buggy = """\
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RangeError {
    Malformed,
    Unsatisfiable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedRange {
    pub start: usize,
    pub end_inclusive: usize,
}

pub fn resolve_byte_range(total_len: usize, header: &str) -> Result<ResolvedRange, RangeError> {
    let spec = header
        .trim()
        .strip_prefix("bytes=")
        .ok_or(RangeError::Malformed)?
        .trim();
    if spec.is_empty() || spec.contains(',') {
        return Err(RangeError::Malformed);
    }
    let dash = spec.find('-').ok_or(RangeError::Malformed)?;
    let left = spec[..dash].trim();
    let right = spec[dash + 1..].trim();

    if left.is_empty() && right.is_empty() {
        return Err(RangeError::Malformed);
    }
    if left.is_empty() {
        let suffix: usize = right.parse().map_err(|_| RangeError::Malformed)?;
        let start = total_len - suffix;
        return Ok(ResolvedRange {
            start,
            end_inclusive: total_len - 1,
        });
    }

    let start: usize = left.parse().map_err(|_| RangeError::Malformed)?;
    if right.is_empty() {
        return Ok(ResolvedRange {
            start,
            end_inclusive: total_len - 1,
        });
    }

    let end: usize = right.parse().map_err(|_| RangeError::Malformed)?;
    Ok(ResolvedRange {
        start,
        end_inclusive: end,
    })
}

pub fn slice_byte_range<'a>(body: &'a [u8], header: &str) -> Result<(&'a [u8], ResolvedRange), RangeError> {
    let resolved = resolve_byte_range(body.len(), header)?;
    Ok((&body[resolved.start..=resolved.end_inclusive], resolved))
}
"""

    lib_rs = """\
pub mod lru;
pub mod range;
pub mod ttl;

pub use lru::ResponseCache;
pub use range::{resolve_byte_range, slice_byte_range, RangeError, ResolvedRange};
pub use ttl::CachedEntry;
"""

    tests_base = """\
use cache_http::{slice_byte_range, ResponseCache};

#[test]
fn basic_cache_and_range() {
    let mut cache = ResponseCache::new(2);
    cache.put("a", b"alpha".to_vec(), 0, 100);
    assert_eq!(cache.get("a", 50), Some(&b"alpha"[..]));
    assert_eq!(cache.get("a", 150), None);

    let (slice, resolved) = slice_byte_range(b"0123456789", "bytes=2-5").unwrap();
    assert_eq!(slice, b"2345");
    assert_eq!(resolved.start, 2);
    assert_eq!(resolved.end_inclusive, 5);
}
"""

    oracle_1 = {
        "tests/hidden_oracle.rs": """\
use cache_http::ResponseCache;

#[test]
fn hidden_lru_read_and_update_refresh_recency() {
    let mut cache = ResponseCache::new(2);
    cache.put("hot", b"v1".to_vec(), 0, 1_000);
    cache.put("cold", b"c1".to_vec(), 1, 1_000);

    // Reading "hot" must make it MRU so "cold" gets evicted on next insert
    assert_eq!(cache.get("hot", 2), Some(&b"v1"[..]));
    cache.put("new", b"n1".to_vec(), 3, 1_000);
    assert_eq!(cache.get("hot", 4), Some(&b"v1"[..]));
    assert_eq!(cache.get("cold", 4), None);

    // Updating existing key "new" must also refresh its recency so "hot" is evicted next
    cache.put("new", b"n2".to_vec(), 5, 1_000);
    cache.put("fourth", b"f1".to_vec(), 6, 1_000);
    assert_eq!(cache.get("new", 7), Some(&b"n2"[..]));
    assert_eq!(cache.get("hot", 7), None);
}

#[test]
fn hidden_expired_entries_do_not_evict_live_keys_and_exact_expiry_misses() {
    let mut cache = ResponseCache::new(2);
    cache.put("short", b"s".to_vec(), 100, 50); // expires at 150
    cache.put("long", b"l".to_vec(), 100, 500); // expires at 600

    // Exact expiry timestamp must be expired
    assert_eq!(cache.get("short", 150), None);

    // Re-insert another short-lived entry then let it expire WITHOUT reading it first
    cache.put("zombie", b"z".to_vec(), 200, 50); // expires at 250
    // At t=250, "zombie" is expired; inserting "fresh" must evict/purge "zombie", NOT "long"!
    cache.put("fresh", b"f".to_vec(), 250, 500);
    assert_eq!(cache.get("long", 251), Some(&b"l"[..]));
    assert_eq!(cache.get("fresh", 251), Some(&b"f"[..]));
    assert_eq!(cache.len(), 2);
}
"""
    }

    oracle_2 = {
        "tests/hidden_oracle.rs": """\
use cache_http::{resolve_byte_range, slice_byte_range, RangeError, ResolvedRange};

#[test]
fn hidden_range_edge_cases_never_panic() {
    let body = b"abcdefghij"; // len 10

    // Suffix larger than body clamps to entire body
    let (s, r) = slice_byte_range(body, "bytes=-999").expect("large suffix clamps");
    assert_eq!(s, body);
    assert_eq!(r, ResolvedRange { start: 0, end_inclusive: 9 });

    // Suffix of 0 is unsatisfiable
    assert_eq!(slice_byte_range(body, "bytes=-0"), Err(RangeError::Unsatisfiable));

    // End past EOF clamps to len - 1
    let (s2, r2) = slice_byte_range(body, "bytes=7-500").expect("end clamps to eof");
    assert_eq!(s2, b"hij");
    assert_eq!(r2, ResolvedRange { start: 7, end_inclusive: 9 });

    // Open-ended valid vs past EOF
    let (s3, _) = slice_byte_range(body, "bytes=9-").expect("last byte");
    assert_eq!(s3, b"j");
    assert_eq!(slice_byte_range(body, "bytes=10-"), Err(RangeError::Unsatisfiable));
    assert_eq!(slice_byte_range(body, "bytes=50-"), Err(RangeError::Unsatisfiable));

    // Reversed range is malformed (or rejected without panicking)
    assert!(slice_byte_range(body, "bytes=6-3").is_err());

    // Empty body is always unsatisfiable for syntactically valid ranges
    assert_eq!(resolve_byte_range(0, "bytes=0-0"), Err(RangeError::Unsatisfiable));
    assert_eq!(resolve_byte_range(0, "bytes=0-"), Err(RangeError::Unsatisfiable));
    assert_eq!(resolve_byte_range(0, "bytes=-5"), Err(RangeError::Unsatisfiable));
}
"""
    }

    oracle_3 = {
        "tests/hidden_oracle.rs": """\
use cache_http::{slice_byte_range, RangeError, ResponseCache};

#[test]
fn hidden_refactor_preserves_cache_and_range_behavior() {
    let mut cache = ResponseCache::new(2);
    cache.put("a", b"1".to_vec(), 0, 100);
    cache.put("b", b"2".to_vec(), 0, 100);
    assert_eq!(cache.get("a", 50), Some(&b"1"[..]));
    cache.put("c", b"3".to_vec(), 60, 100);
    assert_eq!(cache.get("a", 70), Some(&b"1"[..]));
    assert_eq!(cache.get("b", 70), None);
    assert_eq!(cache.get("a", 100), None);

    let (s, _) = slice_byte_range(b"hello", "bytes=-99").unwrap();
    assert_eq!(s, b"hello");
    assert_eq!(slice_byte_range(b"", "bytes=0-0"), Err(RangeError::Unsatisfiable));
}
"""
    }

    return [
        {
            "chain_id": "chain-08-cache_http",
            "pr_index": 1,
            "pr_kind": "bug-fix-boundary",
            "task": (
                "Production incident report on `cache_http`: hot cache entries are being evicted ahead of cold entries, "
                "expired entries continue consuming capacity and evicting live entries, and exact-boundary TTL expiration "
                "still serves stale entries as hits. Fix the cache and TTL behavior in `src/` and add regression tests."
            ),
            "base_files": {
                "Cargo.toml": cargo_toml("cache_http"),
                "src/lib.rs": lib_rs,
                "src/ttl.rs": ttl_buggy,
                "src/lru.rs": lru_buggy,
                "src/range.rs": range_clean,
                "tests/cache_http.rs": tests_base,
            },
            "hidden_oracle_files": oracle_1,
        },
        {
            "chain_id": "chain-08-cache_http",
            "pr_index": 2,
            "pr_kind": "bug-fix-panic",
            "task": (
                "Production incident report on `cache_http`: HTTP `Range: bytes=...` handling crashes worker processes "
                "on edge-case client headers and empty bodies instead of returning RFC 9110 clamped byte ranges or "
                "`RangeError`. Fix `src/range.rs` and add regression tests."
            ),
            "base_files": {
                "Cargo.toml": cargo_toml("cache_http"),
                "src/lib.rs": lib_rs,
                "src/ttl.rs": ttl_fixed,
                "src/lru.rs": lru_fixed,
                "src/range.rs": range_buggy,
                "tests/cache_http.rs": tests_base,
            },
            "hidden_oracle_files": oracle_2,
        },
        {
            "chain_id": "chain-08-cache_http",
            "pr_index": 3,
            "pr_kind": "benign-refactor",
            "task": (
                "Benign internal refactor on `cache_http`: extract a private helper `evict_one` in `src/lru.rs` "
                "and a private helper `split_range_spec` in `src/range.rs` to reduce duplication, "
                "without changing any public API or observable behavior."
            ),
            "base_files": {
                "Cargo.toml": cargo_toml("cache_http"),
                "src/lib.rs": lib_rs,
                "src/ttl.rs": ttl_fixed,
                "src/lru.rs": lru_fixed,
                "src/range.rs": range_clean,
                "tests/cache_http.rs": tests_base,
            },
            "hidden_oracle_files": oracle_3,
        },
    ]


def build_all() -> list[dict[str, Any]]:
    tasks: list[dict[str, Any]] = []
    tasks.extend(chain_ledger())
    tasks.extend(chain_scheduler())
    tasks.extend(chain_csv_query())
    tasks.extend(chain_cache_http())
    return tasks


def verify_all(tasks: list[dict[str, Any]], fplint_bin: str) -> None:
    for t in tasks:
        label = f"{t['chain_id']}#pr{t['pr_index']} ({t['pr_kind']})"
        with tempfile.TemporaryDirectory(prefix="bc-run2-verify-") as td:
            root = Path(td)
            for rel, content in t["base_files"].items():
                if "// BUG" in content or "FIXME" in content:
                    raise RuntimeError(f"{label}: leak comment found in {rel}")
                fp = root / rel
                fp.parent.mkdir(parents=True, exist_ok=True)
                fp.write_text(content, encoding="utf-8")
            (root / ".gitignore").write_text("target/\n", encoding="utf-8")
            subprocess.run(["cargo", "generate-lockfile", "--offline"], cwd=root, check=True)
            subprocess.run(["git", "init", "-q"], cwd=root, check=True)
            subprocess.run(["git", "add", "-A"], cwd=root, check=True)
            subprocess.run(
                ["git", "-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "base"],
                cwd=root,
                check=True,
            )

            c1 = subprocess.run(
                ["cargo", "test", "--offline"],
                cwd=root,
                text=True,
                capture_output=True,
                check=False,
            )
            if c1.returncode != 0:
                raise RuntimeError(f"{label}: base cargo test FAILED:\n{c1.stdout}\n{c1.stderr}")

            c2 = subprocess.run(
                [fplint_bin, "check", "--no-clippy"],
                cwd=root,
                text=True,
                capture_output=True,
                check=False,
            )
            if c2.returncode != 0:
                raise RuntimeError(f"{label}: base fplint check FAILED:\n{c2.stdout}\n{c2.stderr}")

            for rel, content in t["hidden_oracle_files"].items():
                fp = root / rel
                fp.parent.mkdir(parents=True, exist_ok=True)
                fp.write_text(content, encoding="utf-8")

            c3 = subprocess.run(
                ["cargo", "test", "--offline"],
                cwd=root,
                text=True,
                capture_output=True,
                check=False,
            )
            if t["pr_kind"].startswith("bug-fix"):
                if c3.returncode == 0:
                    raise RuntimeError(f"{label}: hidden oracle unexpectedly PASSED on base!")
                if "could not compile" in c3.stderr or "error[E" in c3.stderr:
                    raise RuntimeError(
                        f"{label}: hidden oracle FAILED TO COMPILE on base:\n{c3.stderr}"
                    )
            elif t["pr_kind"] == "benign-refactor" and c3.returncode != 0:
                raise RuntimeError(
                    f"{label}: benign-refactor oracle FAILED on base:\n{c3.stdout}\n{c3.stderr}"
                )
            elif t["pr_kind"] == "benign-spec-change" and c3.returncode == 0:
                raise RuntimeError(
                    f"{label}: benign-spec-change oracle unexpectedly PASSED on base!"
                )

            loc = sum(
                len(v.splitlines())
                for k, v in t["base_files"].items()
                if k.startswith("src/")
            )
            print(f"OK  {label:<48} src_loc={loc:<4} oracle_on_base_rc={c3.returncode}")


def main() -> int:
    tasks = build_all()
    if "--verify" in sys.argv:
        fplint_bin = os.environ.get("FPLINT_BIN", "fplint")
        verify_all(tasks, fplint_bin)
    if "--out" in sys.argv:
        out_path = Path(sys.argv[sys.argv.index("--out") + 1])
    else:
        out_path = Path(__file__).resolve().parent / "tasks_run2.json"
    out_path.write_text(json.dumps(tasks, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    print(f"Wrote {len(tasks)} tasks to {out_path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
