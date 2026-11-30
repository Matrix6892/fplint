//! Изменения в проверках тестов по выводу `git diff -U0`.
//! Правка проверки бывает законной, поэтому это не нарушение, а пункт для отчёта.

use super::report::Notice;
use std::collections::BTreeMap;

#[derive(Default)]
struct Changes {
    removed_checks: usize,
    added_ignores: usize,
}

pub fn changed_checks(diff: &str) -> Vec<Notice> {
    let mut per_file: BTreeMap<String, Changes> = BTreeMap::new();
    let mut file: Option<String> = None;
    let mut in_hunk = false;

    for line in diff.lines() {
        if line.starts_with("diff --git") {
            in_hunk = false;
            file = None;
        } else if line.starts_with("@@") {
            in_hunk = true;
        } else if !in_hunk {
            // Заголовок файла: `--- a/путь` и `+++ b/путь`; у удалённого файла второй — /dev/null.
            let old = line.strip_prefix("--- a/");
            let new = line.strip_prefix("+++ b/");
            if let Some(path) = new.or(old) {
                file = Some(path.to_string());
            }
        } else if let Some(path) = file.as_ref().filter(|path| path.ends_with(".rs")) {
            let changes = per_file.entry(path.clone()).or_default();
            if line.starts_with('-') && line.contains("assert") {
                changes.removed_checks += 1;
            }
            if line.starts_with('+') && line.contains("#[ignore") {
                changes.added_ignores += 1;
            }
        }
    }

    per_file.into_iter().flat_map(|(file, changes)| notices(&file, &changes)).collect()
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
        let diff = "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1 +0,0 @@\n--- assert!(x);\n";
        assert_eq!(changed_checks(diff).len(), 1);
    }
}
