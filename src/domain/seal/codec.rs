use super::*;
impl ContractItem {
    fn json(&self) -> String {
        object!(file=>quote(&self.file), scope=>quote(&self.scope),line=>self.line,kind=>quote(self.kind.label()),name=>quote(&self.name),signature=>quote(&self.signature),sig_hash=>self.sig_hash)
    }
    fn read(j: &Json) -> Result<Self, ManifestError> {
        let signature = string(j, "signature")?.to_owned();
        let sig_hash = sig_hash(&signature);
        let Some(Json::Num(n)) = j.get("sig_hash") else {
            return Err(ManifestError::Field("sig_hash"));
        };
        if n.parse::<u64>().ok() != Some(sig_hash) {
            return Err(ManifestError::Field("sig_hash"));
        }
        Ok(Self {
            file: string(j, "file")?.into(),
            scope: string(j, "scope")?.into(),
            line: j
                .get("line")
                .and_then(Json::number)
                .ok_or(ManifestError::Field("line"))?,
            kind: Kind::parse(string(j, "kind")?).ok_or(ManifestError::Field("kind"))?,
            name: string(j, "name")?.into(),
            signature,
            sig_hash,
        })
    }
}
#[derive(Debug, PartialEq, Eq)]
pub enum ManifestError {
    Syntax(usize),
    Schema,
    Field(&'static str),
}
fn string<'a>(j: &'a Json, key: &'static str) -> Result<&'a str, ManifestError> {
    j.get(key)
        .and_then(Json::text)
        .ok_or(ManifestError::Field(key))
}
fn rows<'a>(j: &'a Json, key: &'static str) -> Result<&'a [Json], ManifestError> {
    match j.get(key) {
        Some(Json::Arr(rows)) => Ok(rows),
        _ => Err(ManifestError::Field(key)),
    }
}
impl SealManifest {
    pub fn to_json(&self) -> String {
        object!(schema=>quote(SCHEMA),items=>array(&self.items,ContractItem::json),reopened=>array(&self.reopened,|r| object!(item=>r.item.json(),new_sig=>r.new_sig.as_deref().map_or_else(||"null".into(),quote),applied=>r.applied,reason=>quote(&r.reason))))
    }
    pub fn from_json(text: &str) -> Result<Self, ManifestError> {
        let j = json::parse(text).map_err(|e| ManifestError::Syntax(e.at))?;
        if string(&j, "schema")? != SCHEMA {
            return Err(ManifestError::Schema);
        }
        let items = rows(&j, "items")?
            .iter()
            .map(ContractItem::read)
            .collect::<Result<_, _>>()?;
        let reopened = rows(&j, "reopened")?
            .iter()
            .map(|r| {
                let item = ContractItem::read(r.get("item").ok_or(ManifestError::Field("item"))?)?;
                let new_sig = match r.get("new_sig") {
                    Some(Json::Null) => None,
                    Some(Json::Str(s)) => Some(s.clone()),
                    _ => return Err(ManifestError::Field("new_sig")),
                };
                Ok(ReopenRecord {
                    item,
                    new_sig,
                    applied: match r.get("applied") {
                        None => false,
                        Some(Json::Bool(b)) => *b,
                        _ => return Err(ManifestError::Field("applied")),
                    },
                    reason: string(r, "reason")?.into(),
                })
            })
            .collect::<Result<_, _>>()?;
        Ok(Self { items, reopened })
    }
}
