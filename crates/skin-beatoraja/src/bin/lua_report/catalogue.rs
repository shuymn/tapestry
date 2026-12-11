use skin_beatoraja::Header;
use skin_beatoraja::lua::survey::Choice;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
    Option { option: usize, item: usize },
    File { file: usize, candidate: usize },
}

pub fn rows(header: &Header) -> Vec<Row> {
    let mut rows = Vec::new();
    for (option, o) in header.options.iter().enumerate() {
        if o.name.is_none() {
            continue;
        }
        for (item, i) in o.items.iter().enumerate() {
            if i.name.is_some() {
                rows.push(Row::Option { option, item });
            }
        }
    }
    for (file, f) in header.files.iter().enumerate() {
        if f.name.is_none() {
            continue;
        }
        for candidate in 0..f.candidates.len() {
            rows.push(Row::File { file, candidate });
        }
    }
    rows
}

pub fn choice(header: &Header, row: &Row) -> Option<Choice> {
    let mut c = Choice::default();
    match *row {
        Row::Option { option, item } => {
            let o = header.options.get(option)?;
            let name = o.name.as_deref()?;
            let item_name = o.items.get(item)?.name.as_deref()?;
            let first_option = header
                .options
                .iter()
                .position(|x| x.name.as_deref() == Some(name))?;
            let first_item = o
                .items
                .iter()
                .position(|x| x.name.as_deref() == Some(item_name))?;
            if first_option != option || first_item != item {
                return None;
            }
            c.options.push((name.to_owned(), item_name.to_owned()));
        }
        Row::File { file, candidate } => {
            let f = header.files.get(file)?;
            let name = f.name.as_deref()?;
            let candidate = f.candidates.get(candidate)?;
            let first = header
                .files
                .iter()
                .find(|x| x.name.as_deref() == Some(name))?;
            if !first.candidates.contains(candidate) {
                return None;
            }
            c.files.push((name.to_owned(), candidate.clone()));
        }
    }
    Some(c)
}
