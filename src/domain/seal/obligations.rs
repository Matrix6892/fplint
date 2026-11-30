use super::*;
pub fn analyze_obligations(
    files: &[(String, String)],
    manifest: Option<&SealManifest>,
) -> Vec<ObligationStatus> {
    let mut obligations = Vec::new();
    for (file, src) in files {
        if test_file(file) {
            continue;
        }
        let s = Syntax::new(src);
        let production = production(src);
        let mut functions = BTreeMap::new();
        for (item, index) in declarations(file, src, true) {
            if item.kind == Kind::Fn {
                if let Some(open) = s.body_open(index + 2) {
                    functions.insert(open, item);
                }
            }
        }
        for (i, t) in s.tokens.iter().enumerate() {
            if !production.contains(&t.start)
                || !matches!(s.text(i), "todo" | "unimplemented")
                || s.text(i + 1) != "!"
                || !matches!(s.text(i + 2), "(" | "[" | "{")
            {
                continue;
            }
            let owner = s
                .functions
                .iter()
                .rev()
                .find(|f| f.body.contains(&i))
                .and_then(|f| functions.get(&f.body.start.saturating_sub(1)));
            let sealed = owner.is_some_and(|item| {
                manifest.is_some_and(|m| {
                    m.items
                        .iter()
                        .any(|c| c.key() == item.key() && c.signature == item.signature)
                })
            });
            obligations.push((
                owner.cloned(),
                ObligationStatus {
                    file: file.clone(),
                    line: t.line,
                    fn_name: owner.map_or_else(String::new, |c| c.name.clone()),
                    kind: t.text.clone(),
                    contract_sealed: sealed,
                    has_test_ref: false,
                },
            ));
        }
    }
    if !obligations.is_empty() {
        for (file, src) in files {
            let s = Syntax::new(src);
            let refs = references::References::new(file, &s);
            let kept = production(src);
            let integration = test_file(file);
            for (i, t) in s.tokens.iter().enumerate() {
                if !integration && kept.contains(&t.start) {
                    continue;
                }
                for (owner, status) in &mut obligations {
                    if owner.as_ref().is_some_and(|c| refs.matches(&s, i, c)) {
                        status.has_test_ref = true;
                    }
                }
            }
        }
    }
    obligations.into_iter().map(|(_, o)| o).collect()
}
pub fn checklist(open: &[ObligationStatus], format: &crate::domain::args::Format) -> String {
    if *format == crate::domain::args::Format::Json {
        return array(
            open,
            |o| object!(file=>quote(&o.file),line=>o.line,fn_name=>quote(&o.fn_name),kind=>quote(&o.kind),contract_sealed=>o.contract_sealed,has_test_ref=>o.has_test_ref),
        );
    }
    let entries: Vec<_> = open
        .iter()
        .map(|o| {
            format!(
                "{} ({}:{}, {}, {})",
                o.fn_name,
                o.file,
                o.line,
                if o.contract_sealed {
                    "sealed"
                } else {
                    "UNSEALED"
                },
                if o.has_test_ref {
                    "tested"
                } else {
                    "UNTESTED!"
                }
            )
        })
        .collect();
    if entries.is_empty() {
        "obligations: 0 open".into()
    } else {
        format!(
            "obligations: {} open — {}",
            entries.len(),
            entries.join(", ")
        )
    }
}
