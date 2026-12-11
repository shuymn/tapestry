#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reader {
    pub cell: String,
    pub file: String,
    pub line: u32,
    pub field: String,
    pub evidence: String,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub file: String,
    pub line: u32,
    pub writes: Vec<String>,
    pub readers: Vec<Reader>,
    pub unread: Vec<String>,
}

pub fn parse(text: &str) -> Result<Vec<Entry>, String> {
    let mut out: Vec<Entry> = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let w: Vec<&str> = line.split_whitespace().collect();
        let bad = || format!("isolation line {}: {line}", n + 1);
        match w.as_slice() {
            ["root", file, l, "writes", cells @ ..] => out.push(Entry {
                file: (*file).to_owned(),
                line: l.parse().map_err(|_| bad())?,
                writes: cells.iter().map(|c| (*c).to_owned()).collect(),
                readers: Vec::new(),
                unread: Vec::new(),
            }),
            ["reader", cell, "none"] => {
                let e = out.last_mut().ok_or_else(bad)?;
                if !e.writes.iter().any(|w| w == cell) {
                    return Err(bad());
                }
                e.unread.push((*cell).to_owned());
            }
            ["reader", cell, file, l, field, evidence, reason @ ..] => {
                let e = out.last_mut().ok_or_else(bad)?;
                if !e.writes.iter().any(|w| w == cell)
                    || !matches!(*evidence, "replaced" | "dropped")
                    || (*evidence == "replaced") == reason.is_empty()
                {
                    return Err(bad());
                }
                e.readers.push(Reader {
                    cell: (*cell).to_owned(),
                    file: (*file).to_owned(),
                    line: l.parse().map_err(|_| bad())?,
                    field: (*field).to_owned(),
                    evidence: (*evidence).to_owned(),
                    reason: reason.join(" "),
                });
            }
            _ => return Err(bad()),
        }
    }
    Ok(out)
}

pub fn same_file(chunk: &str, file: &str) -> bool {
    let c = chunk.trim_start_matches('@').replace('\\', "/");
    let f = file.replace('\\', "/");
    c == f || c.ends_with(&format!("/{f}"))
}
