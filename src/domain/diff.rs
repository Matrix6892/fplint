//! Изменения в проверках тестов по выводу `git diff -U0`.
//! Правка проверки бывает законной, поэтому это не нарушение, а пункт для отчёта.

mod patch;
pub use patch::{parse_unified_diff, parse_unified_diff_with_prefixes, FileDiff, HunkRange};
mod integrity;
pub(super) mod syntax;
pub use integrity::{
    audit_test_integrity, test_functions, IntegrityKind, TestFunction, TestIntegrityNotice,
};

use super::report::Notice;
use std::collections::BTreeMap;

#[derive(Default)]
struct Changes {
    removed_checks: usize,
    added_ignores: usize,
}

pub fn changed_checks(diff: &str) -> Vec<Notice> {
    let mut per_file = BTreeMap::<String, Changes>::new();
    for p in patch::patches(diff, "a/", "b/") {
        let Some(path) = p
            .file
            .new_path
            .or(p.file.old_path)
            .filter(|f| f.ends_with(".rs"))
        else {
            continue;
        };
        let changes = per_file.entry(path).or_default();
        for (old, new) in p.edits {
            let minus = syntax::words(&old);
            changes.removed_checks += minus
                .windows(2)
                .filter(|w| matches!(w, [name,bang] if integrity::assertion_macro(&name.text) && bang.text=="!"))
                .count();
            changes.added_ignores += syntax::words(&new)
                .windows(3)
                .filter(|w| matches!(w,[a,b,c] if a.text=="#" && b.text=="[" && c.text=="ignore"))
                .count();
        }
    }
    per_file
        .into_iter()
        .flat_map(|(f, c)| notices(&f, &c))
        .collect()
}

fn notices(file: &str, changes: &Changes) -> Vec<Notice> {
    let mut found: Vec<Notice> = Vec::new();
    if changes.removed_checks > 0 {
        found.push(Notice {
            file: file.to_string(),
            message: format!(
                "изменено или удалено проверок: {} → в отчёте объясни, какое требование изменилось",
                changes.removed_checks
            ),
        });
    }
    if changes.added_ignores > 0 {
        found.push(Notice {
            file: file.to_string(),
            message: "тест отключён через #[ignore] → в отчёте объясни почему".to_string(),
        });
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIFF: &str = "\
diff --git a/src/price.rs b/src/price.rs
--- a/src/price.rs
+++ b/src/price.rs
@@ -40 +40 @@ mod tests {
-        assert_eq!(total(&order), 90);
+        assert_eq!(total(&order), 100);
@@ -52,0 +53 @@ mod tests {
+    #[ignore]
diff --git a/src/new.rs b/src/new.rs
--- /dev/null
+++ b/src/new.rs
@@ -0,0 +1,2 @@
+#[test]
+fn added() { assert!(true); }
diff --git a/README.md b/README.md
--- a/README.md
+++ b/README.md
@@ -1 +1 @@
-assert in prose
+text
";

    #[test]
    fn edited_expectation_and_ignore_are_noticed_new_tests_are_not() {
        let found = changed_checks(DIFF);
        let files: Vec<&str> = found.iter().map(|n| n.file.as_str()).collect();
        assert_eq!(files, vec!["src/price.rs", "src/price.rs"]);
        assert!(found.iter().any(|n| n.message.contains("проверок: 1")));
        assert!(found.iter().any(|n| n.message.contains("#[ignore]")));
    }

    #[test]
    fn removed_line_that_looks_like_a_header_is_still_counted() {
        let diff =
            "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1 +0,0 @@\n--- assert!(x);\n";
        assert_eq!(changed_checks(diff).len(), 1);
    }
}
