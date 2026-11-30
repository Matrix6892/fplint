#[derive(Default, Debug, PartialEq, Eq)]
pub struct FileDiff {
    pub old_path: Option<String>,
    pub new_path: Option<String>,
    pub hunks: Vec<HunkRange>,
}
#[derive(Default, Debug, PartialEq, Eq)]
pub struct HunkRange {
    pub old_start: usize,
    pub old_count: usize,
    pub new_start: usize,
    pub new_count: usize,
}
/// Decode Git's core.quotePath representation before interpreting path prefixes.
fn pathname(field: &str) -> Option<String> {
    let field = field.split('\t').next()?;
    if field == "/dev/null" {
        return None;
    }
    if !field.starts_with('"') {
        return Some(field.to_owned());
    }
    let mut bytes = field.bytes().skip(1).peekable();
    let mut path = Vec::new();
    while let Some(b) = bytes.next() {
        match b {
            b'"' => return String::from_utf8(path).ok(),
            b'\\' => {
                let e = bytes.next()?;
                let v = match e {
                    b'a' => 7,
                    b'b' => 8,
                    b't' => 9,
                    b'n' => 10,
                    b'v' => 11,
                    b'f' => 12,
                    b'r' => 13,
                    b'"' | b'\\' => e,
                    b'0'..=b'7' => {
                        let mut n = u16::from(e - b'0');
                        for _digit in 0..2 {
                            let d = bytes.next_if(|v| matches!(v, b'0'..=b'7'))?;
                            n = n * 8 + u16::from(d - b'0');
                        }
                        u8::try_from(n).ok()?
                    }
                    _ => return None,
                };
                path.push(v);
            }
            _ => path.push(b),
        }
    }
    None
}
fn coordinates(s: &str) -> Option<(usize, usize)> {
    let (start, len) = s.split_once(',').unwrap_or((s, "1"));
    Some((start.parse().ok()?, len.parse().ok()?))
}
fn header(line: &str) -> Option<HunkRange> {
    let mut words = line.strip_prefix("@@ ")?.split_whitespace();
    let (old_start, old_count) = coordinates(words.next()?.strip_prefix('-')?)?;
    let (new_start, new_count) = coordinates(words.next()?.strip_prefix('+')?)?;
    (words.next() == Some("@@")).then_some(HunkRange {
        old_start,
        old_count,
        new_start,
        new_count,
    })
}
#[derive(Default)]
pub(super) struct Patch {
    pub file: FileDiff,
    pub edits: Vec<(String, String)>,
}
fn take_hunk<'a>(
    lines: &mut std::iter::Peekable<impl Iterator<Item = &'a str>>,
    h: HunkRange,
    patch: &mut Patch,
) {
    let (mut old, mut new) = (h.old_start, h.new_start);
    let (mut old_left, mut new_left) = (h.old_count, h.new_count);
    let mut pending = None;
    while old_left > 0 || new_left > 0 {
        let Some(&line) = lines.peek() else { break };
        let tag = line.as_bytes().first();
        match tag {
            Some(b' ') if old_left > 0 && new_left > 0 => {
                finish(&mut pending, patch, &h);
                old = old.saturating_add(1);
                new = new.saturating_add(1);
                old_left -= 1;
                new_left -= 1;
            }
            Some(b'-') if old_left > 0 => {
                let (r, minus, _) = pending.get_or_insert_with(|| block(old, new));
                minus.push_str(&line[1..]);
                minus.push('\n');
                r.old_count += 1;
                old = old.saturating_add(1);
                old_left -= 1;
            }
            Some(b'+') if new_left > 0 => {
                let (r, _, plus) = pending.get_or_insert_with(|| block(old, new));
                plus.push_str(&line[1..]);
                plus.push('\n');
                r.new_count += 1;
                new = new.saturating_add(1);
                new_left -= 1;
            }
            Some(b'\\') => {}
            _ => break,
        }
        lines.next();
    }
    finish(&mut pending, patch, &h);
}
type Edit = (HunkRange, String, String);
fn block(old_start: usize, new_start: usize) -> Edit {
    (
        HunkRange {
            old_start,
            new_start,
            ..HunkRange::default()
        },
        String::new(),
        String::new(),
    )
}
fn finish(pending: &mut Option<Edit>, patch: &mut Patch, header: &HunkRange) {
    if let Some((mut r, minus, plus)) = pending.take() {
        // In unified diff a zero-length side is anchored after the preceding line.
        if r.old_count == 0 && header.old_count > 0 {
            r.old_start = r.old_start.saturating_sub(1);
        }
        if r.new_count == 0 && header.new_count > 0 {
            r.new_start = r.new_start.saturating_sub(1);
        }
        patch.file.hunks.push(r);
        patch.edits.push((minus, plus));
    }
}
fn finish_file(patch: &mut Patch, out: &mut Vec<Patch>) {
    if patch.file.old_path.is_some() || patch.file.new_path.is_some() {
        out.push(std::mem::take(patch));
    }
}
fn strip(path: Option<String>, prefix: &str) -> Option<String> {
    path.map(|p| p.strip_prefix(prefix).unwrap_or(&p).to_owned())
}
pub(super) fn patches(diff: &str, old_prefix: &str, new_prefix: &str) -> Vec<Patch> {
    let mut out = Vec::new();
    let mut patch = Patch::default();
    let mut lines = diff.lines().peekable();
    let mut headers = false;
    while let Some(line) = lines.next() {
        if let Some(h) = header(line) {
            take_hunk(&mut lines, h, &mut patch);
        } else if line.starts_with("diff --git ") {
            finish_file(&mut patch, &mut out);
            headers = false;
        } else if let Some(field) = line.strip_prefix("--- ") {
            if headers {
                finish_file(&mut patch, &mut out);
            }
            headers = true;
            patch.file.old_path = strip(pathname(field), old_prefix);
        } else if let Some(field) = line.strip_prefix("+++ ") {
            patch.file.new_path = strip(pathname(field), new_prefix);
        } else if let Some(field) = line.strip_prefix("rename from ") {
            patch.file.old_path = pathname(field);
        } else if let Some(field) = line.strip_prefix("rename to ") {
            patch.file.new_path = pathname(field);
        }
    }
    finish_file(&mut patch, &mut out);
    out
}
pub fn parse_unified_diff_with_prefixes(
    diff: &str,
    old_prefix: &str,
    new_prefix: &str,
) -> Vec<FileDiff> {
    patches(diff, old_prefix, new_prefix)
        .into_iter()
        .map(|p| p.file)
        .collect()
}
pub fn parse_unified_diff(diff: &str) -> Vec<FileDiff> {
    parse_unified_diff_with_prefixes(diff, "a/", "b/")
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn paths_and_exact_changes() {
        let diff="--- \"left/src/a b.rs\"\n+++ \"right/src/a b.rs\"\n@@ -7,4 +7,4 @@\n a\n-x\n+y\n m\n-z\n+w\n";
        let f = &parse_unified_diff_with_prefixes(diff, "left/", "right/")[0];
        assert_eq!(f.new_path.as_deref(), Some("src/a b.rs"));
        assert_eq!(
            f.hunks,
            vec![block(8, 8), block(10, 10)]
                .into_iter()
                .map(|(mut h, _, _)| {
                    h.new_count = 1;
                    h.old_count = 1;
                    h
                })
                .collect::<Vec<_>>()
        );
    }
    #[test]
    fn rename_and_deleted_paths() {
        let diff="diff --git a/x b/y\nrename from x\nrename to y\ndiff --git a/file b/file\n--- a/file\n+++ /dev/null\n@@ -1 +0,0 @@\n-x\n";
        let f = parse_unified_diff(diff);
        assert_eq!(f[0].old_path.as_deref(), Some("x"));
        assert_eq!(f[0].new_path.as_deref(), Some("y"));
        assert_eq!(f[1].old_path.as_deref(), Some("file"));
        assert_eq!(f[1].new_path, None);
        assert_eq!(f[1].hunks[0].new_count, 0);
    }
}
