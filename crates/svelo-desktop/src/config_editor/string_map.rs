//! Read, write, parse and format `BTreeMap<String, String>` TOML tables
//! (e.g. `[services.module_mappings]`) for [`super::value::FieldValue::StringMap`].

use std::fmt;

use toml_edit::{InlineTable, Item, TableLike, Value};

pub(super) fn read(table: &dyn TableLike) -> Option<Vec<(String, String)>> {
    table
        .iter()
        .map(|(k, item)| Some((k.to_string(), item.as_value()?.as_str()?.to_string())))
        .collect()
}

pub(super) fn to_inline(pairs: &[(String, String)]) -> InlineTable {
    let mut table = InlineTable::new();
    for (key, value) in pairs {
        table.insert(key, Value::from(value.as_str()));
    }
    table
}

pub(super) fn update(table: &mut dyn TableLike, pairs: &[(String, String)]) {
    let dropped: Vec<String> = table
        .iter()
        .map(|(k, _)| k.to_string())
        .filter(|k| !pairs.iter().any(|(name, _)| name == k))
        .collect();
    for key in dropped {
        table.remove(&key);
    }
    for (name, val) in pairs {
        let Some(old) = table.get_mut(name).and_then(Item::as_value_mut) else {
            table.insert(name, Item::Value(Value::from(val.as_str())));
            continue;
        };
        if old.as_str() == Some(val.as_str()) {
            continue;
        }
        let mut new = Value::from(val.as_str());
        *new.decor_mut() = old.decor().clone();
        *old = new;
    }
}

pub(super) fn parse_line(line: &str) -> Result<(String, String), String> {
    let (key, value) = line
        .split_once('=')
        .ok_or_else(|| format!("{line:?}: expected pattern = service"))?;
    let key = key.trim();
    let value = value.trim();
    if key.is_empty() {
        return Err(format!("{line:?}: expected a pattern before ="));
    }
    if value.is_empty() {
        return Err(format!("{line:?}: expected a service name after ="));
    }
    Ok((key.to_string(), value.to_string()))
}

pub(super) fn display(pairs: &[(String, String)], f: &mut fmt::Formatter<'_>) -> fmt::Result {
    let lines: Vec<String> = pairs.iter().map(|(k, v)| format!("{k} = {v}")).collect();
    f.write_str(&lines.join("\n"))
}
