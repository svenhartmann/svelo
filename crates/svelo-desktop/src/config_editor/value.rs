//! A field's value as a form edits it, and its conversion to and from TOML.

use std::fmt;

use toml_edit::{Array, InlineTable, Item, TableLike, Value};

use super::catalogue::Kind;
use super::string_map;

/// A typed field value. Enum fields hold [`FieldValue::Text`].
#[derive(Debug, Clone, PartialEq)]
pub enum FieldValue {
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(String),
    List(Vec<String>),
    /// Name → number, in file order.
    Map(Vec<(String, f64)>),
    /// Pattern → service name, in file order.
    StringMap(Vec<(String, String)>),
    /// Slot (or `pack.slot`) → glob list, in file order.
    StringListMap(Vec<(String, Vec<String>)>),
}

impl FieldValue {
    /// Read `item` as a value of `kind`; `None` when the TOML has another
    /// type (validation then names the field).
    pub fn from_item(kind: Kind, item: &Item) -> Option<FieldValue> {
        if kind == Kind::Map {
            return numbers(item.as_table_like()?).map(FieldValue::Map);
        }
        if kind == Kind::StringMap {
            return string_map::read(item.as_table_like()?).map(FieldValue::StringMap);
        }
        if kind == Kind::StringListMap {
            return string_list_map(item.as_table_like()?).map(FieldValue::StringListMap);
        }
        let value = item.as_value()?;
        match kind {
            Kind::Bool => value.as_bool().map(FieldValue::Bool),
            Kind::Int => value.as_integer().map(FieldValue::Int),
            Kind::Float => number(value).map(FieldValue::Float),
            Kind::Text | Kind::Enum(_) => value.as_str().map(|s| FieldValue::Text(s.into())),
            Kind::List => strings(value.as_array()?).map(FieldValue::List),
            Kind::Map | Kind::StringMap | Kind::StringListMap | Kind::Table | Kind::TableArray => {
                None
            }
        }
    }

    /// The TOML value, formatted the way `toml_edit` writes new values.
    pub fn to_value(&self) -> Value {
        match self {
            FieldValue::Bool(b) => Value::from(*b),
            FieldValue::Int(i) => Value::from(*i),
            FieldValue::Float(x) => Value::from(*x),
            FieldValue::Text(s) => Value::from(s.as_str()),
            FieldValue::List(items) => Value::Array(items.iter().map(String::as_str).collect()),
            FieldValue::Map(pairs) => {
                let mut table = InlineTable::new();
                for (name, weight) in pairs {
                    table.insert(name, Value::from(*weight));
                }
                Value::InlineTable(table)
            }
            FieldValue::StringMap(pairs) => Value::InlineTable(string_map::to_inline(pairs)),
            FieldValue::StringListMap(pairs) => Value::InlineTable(inline_string_list_map(pairs)),
        }
    }

    /// Write this value over `item`, which holds the old one. A list keeps
    /// the items that stay with their comments; a table (standard or
    /// inline) keeps the entries that stay as written. Any other value is
    /// replaced, keeping the comments around it.
    pub fn update(&self, item: &mut Item) {
        if let (FieldValue::List(items), Some(array)) = (self, item.as_array_mut()) {
            return update_list(array, items);
        }
        if let (FieldValue::Map(pairs), Some(table)) = (self, item.as_table_like_mut()) {
            return update_map(table, pairs);
        }
        if let (FieldValue::StringMap(pairs), Some(table)) = (self, item.as_table_like_mut()) {
            return string_map::update(table, pairs);
        }
        if let (FieldValue::StringListMap(pairs), Some(table)) = (self, item.as_table_like_mut()) {
            return update_string_list_map(table, pairs);
        }
        let mut new = self.to_value();
        if let Some(old) = item.as_value() {
            *new.decor_mut() = old.decor().clone();
        }
        *item = Item::Value(new);
    }

    /// Whether this value can be stored in a field of `kind`.
    pub fn fits(&self, kind: Kind) -> bool {
        match (self, kind) {
            (FieldValue::Text(s), Kind::Enum(allowed)) => allowed.contains(&s.as_str()),
            (FieldValue::Bool(_), Kind::Bool)
            | (FieldValue::Int(_), Kind::Int)
            | (FieldValue::Float(_), Kind::Float)
            | (FieldValue::Text(_), Kind::Text)
            | (FieldValue::List(_), Kind::List)
            | (FieldValue::Map(_), Kind::Map)
            | (FieldValue::StringMap(_), Kind::StringMap)
            | (FieldValue::StringListMap(_), Kind::StringListMap) => true,
            _ => false,
        }
    }

    /// Parse what a user typed into a text input for a field of `kind`:
    /// lists one entry per line, maps one `name = number` per line (the
    /// inverse of [`fmt::Display`]).
    pub fn parse(kind: Kind, input: &str) -> Result<FieldValue, String> {
        let value = Self::parse_raw(kind, input.trim())?;
        if value.fits(kind) {
            return Ok(value);
        }
        Err(match kind {
            Kind::Enum(allowed) => format!("expected one of {}", allowed.join(", ")),
            _ => "value does not fit the field".into(),
        })
    }

    fn parse_raw(kind: Kind, input: &str) -> Result<FieldValue, String> {
        match kind {
            Kind::Bool => parse_bool(input),
            Kind::Int => parse_int(input),
            Kind::Float => parse_float(input),
            Kind::Text | Kind::Enum(_) => Ok(FieldValue::Text(input.into())),
            Kind::List => Ok(FieldValue::List(lines(input).map(String::from).collect())),
            Kind::Map => Ok(FieldValue::Map(
                lines(input).map(map_line).collect::<Result<_, _>>()?,
            )),
            Kind::StringMap => Ok(FieldValue::StringMap(
                lines(input)
                    .map(string_map::parse_line)
                    .collect::<Result<_, _>>()?,
            )),
            Kind::StringListMap => Ok(FieldValue::StringListMap(
                lines(input)
                    .map(string_list_map_line)
                    .collect::<Result<_, _>>()?,
            )),
            Kind::Table | Kind::TableArray => Err("a section has no value".into()),
        }
    }
}

impl fmt::Display for FieldValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FieldValue::Bool(b) => write!(f, "{b}"),
            FieldValue::Int(i) => write!(f, "{i}"),
            FieldValue::Float(x) => write!(f, "{x}"),
            FieldValue::Text(s) => f.write_str(s),
            FieldValue::List(items) => f.write_str(&items.join("\n")),
            FieldValue::Map(pairs) => {
                let lines: Vec<String> = pairs.iter().map(|(k, v)| format!("{k} = {v}")).collect();
                f.write_str(&lines.join("\n"))
            }
            FieldValue::StringMap(pairs) => string_map::display(pairs, f),
            FieldValue::StringListMap(pairs) => {
                let lines: Vec<String> = pairs
                    .iter()
                    .map(|(k, vals)| format!("{k} = {}", vals.join(", ")))
                    .collect();
                f.write_str(&lines.join("\n"))
            }
        }
    }
}

fn strings(array: &Array) -> Option<Vec<String>> {
    array.iter().map(|v| v.as_str().map(String::from)).collect()
}

fn numbers(table: &dyn TableLike) -> Option<Vec<(String, f64)>> {
    table
        .iter()
        .map(|(k, item)| Some((k.to_string(), number(item.as_value()?)?)))
        .collect()
}

fn number(value: &Value) -> Option<f64> {
    value
        .as_float()
        .or_else(|| value.as_integer().map(|i| i as f64))
}

fn prefix(value: &Value) -> Option<&str> {
    value.decor().prefix()?.as_str()
}

/// Rebuild `array` as `items`: an item that stays keeps its comments, a
/// new one goes on a line of its own in a multi-line array.
fn update_list(array: &mut Array, items: &[String]) {
    // Without a trailing comma the text before `]` is the last value's
    // suffix; move it to `trailing`, which stays at the end.
    if !array.trailing_comma()
        && let Some(last) = array.iter_mut().last()
    {
        let suffix = last.decor().suffix().and_then(|s| s.as_str()).unwrap_or("");
        let suffix = suffix.to_string();
        last.decor_mut().set_suffix("");
        let trailing = array.trailing().as_str().unwrap_or("");
        array.set_trailing(format!("{suffix}{trailing}"));
    }
    let old: Vec<Value> = array.iter().cloned().collect();
    let mut used = vec![false; old.len()];
    let picks: Vec<Option<usize>> = items
        .iter()
        .map(|item| {
            let i = (0..old.len()).find(|&i| !used[i] && old[i].as_str() == Some(item))?;
            used[i] = true;
            Some(i)
        })
        .collect();
    // A comment after a value's comma opens the next prefix (or `trailing`);
    // split it off so it stays with its value. `lines[i + 1]` follows
    // value `i`, `lines[0]` follows `[`.
    let (mut lines, owns): (Vec<&str>, Vec<Option<&str>>) = old
        .iter()
        .map(|v| match prefix(v) {
            Some(p) => {
                let (line, own) = split_line(p);
                (line, Some(own))
            }
            None => ("", None),
        })
        .unzip();
    let trailing = array.trailing().as_str().unwrap_or("").to_string();
    let (line, rest) = split_line(&trailing);
    lines.push(line);
    let indent = owns
        .last()
        .copied()
        .flatten()
        .and_then(|p| p.rsplit_once('\n'))
        .map(|(_, indent)| format!("\n{indent}"));
    array.clear();
    let mut carry = lines[0];
    for (k, (pick, item)) in picks.iter().zip(items).enumerate() {
        let (mut value, own) = match pick {
            Some(i) => (old[*i].clone(), owns[*i]),
            None => (Value::from(item.as_str()), indent.as_deref()),
        };
        // An item on the line before it is spaced by its new place.
        let own = match own {
            Some(o) if !o.contains('\n') => Some(if k == 0 { "" } else { " " }),
            o => o,
        };
        if let Some(prefix) = join(carry, own) {
            value.decor_mut().set_prefix(prefix);
        }
        carry = pick.map_or("", |i| lines[i + 1]);
        array.push_formatted(value);
    }
    array.set_trailing(join(carry, Some(rest)).unwrap_or_default());
}

/// The text before a value (or `]`): the comment ending the previous
/// line, and the rest from the first line break on.
fn split_line(text: &str) -> (&str, &str) {
    text.find('\n').map_or(("", text), |i| text.split_at(i))
}

/// A same-line comment, then `own` on the next line; `None`: default
/// formatting.
fn join(line: &str, own: Option<&str>) -> Option<String> {
    match own {
        _ if line.is_empty() => own.map(String::from),
        Some(own) if own.starts_with('\n') => Some(format!("{line}{own}")),
        own => Some(format!("{line}\n{}", own.unwrap_or(""))),
    }
}

/// Set `table` to `pairs`: entries that stay keep their formatting, a
/// changed weight keeps its comments and stays an integer if it was one
/// and still is whole.
fn update_map(table: &mut dyn TableLike, pairs: &[(String, f64)]) {
    let dropped: Vec<String> = table
        .iter()
        .map(|(k, _)| k.to_string())
        .filter(|k| !pairs.iter().any(|(name, _)| name == k))
        .collect();
    for key in dropped {
        table.remove(&key);
    }
    for (name, weight) in pairs {
        let Some(old) = table.get_mut(name).and_then(Item::as_value_mut) else {
            table.insert(name, Item::Value(Value::from(*weight)));
            continue;
        };
        if number(old) == Some(*weight) {
            continue;
        }
        let mut new = if old.is_integer() && weight.fract() == 0.0 {
            Value::from(*weight as i64)
        } else {
            Value::from(*weight)
        };
        *new.decor_mut() = old.decor().clone();
        *old = new;
    }
}

fn parse_bool(input: &str) -> Result<FieldValue, String> {
    match input {
        "true" => Ok(FieldValue::Bool(true)),
        "false" => Ok(FieldValue::Bool(false)),
        _ => Err("expected true or false".into()),
    }
}

fn parse_int(input: &str) -> Result<FieldValue, String> {
    Ok(FieldValue::Int(
        input
            .parse::<u32>()
            .map_err(|_| "expected a whole number of at least 0".to_string())?
            .into(),
    ))
}

fn parse_float(input: &str) -> Result<FieldValue, String> {
    Ok(FieldValue::Float(
        input
            .parse::<f64>()
            .ok()
            .filter(|x| x.is_finite())
            .ok_or("expected a number")?,
    ))
}

fn lines(input: &str) -> impl Iterator<Item = &str> {
    input.lines().map(str::trim).filter(|l| !l.is_empty())
}

fn map_line(line: &str) -> Result<(String, f64), String> {
    let (name, number) = line
        .split_once('=')
        .ok_or_else(|| format!("{line:?}: expected name = number"))?;
    let number = number
        .trim()
        .parse::<f64>()
        .map_err(|_| format!("{line:?}: expected a number after ="))?;
    Ok((name.trim().to_string(), number))
}

fn string_or_list(item: &Item) -> Option<Vec<String>> {
    let value = item.as_value()?;
    if let Some(s) = value.as_str() {
        return Some(vec![s.to_string()]);
    }
    strings(value.as_array()?)
}

fn string_list_map(table: &dyn TableLike) -> Option<Vec<(String, Vec<String>)>> {
    let mut out = Vec::new();
    for (k, item) in table.iter() {
        if let Some(sub) = item.as_table_like() {
            for (slot, val) in sub.iter() {
                out.push((format!("{k}.{slot}"), string_or_list(val)?));
            }
        } else {
            out.push((k.to_string(), string_or_list(item)?));
        }
    }
    Some(out)
}

fn inline_string_list_map(pairs: &[(String, Vec<String>)]) -> InlineTable {
    let mut table = InlineTable::new();
    for (key, vals) in pairs {
        let arr = Value::Array(vals.iter().map(String::as_str).collect());
        if let Some((pack, slot)) = key.split_once('.') {
            if !table.contains_key(pack) {
                table.insert(pack, Value::InlineTable(InlineTable::new()));
            }
            if let Some(sub) = table.get_mut(pack).and_then(Value::as_inline_table_mut) {
                sub.insert(slot, arr);
            }
        } else {
            table.insert(key, arr);
        }
    }
    table
}

fn update_string_list_map(table: &mut dyn TableLike, pairs: &[(String, Vec<String>)]) {
    let keys: Vec<String> = table.iter().map(|(k, _)| k.to_string()).collect();
    for key in keys {
        table.remove(&key);
    }
    for (key, vals) in pairs {
        let arr = Item::Value(Value::Array(vals.iter().map(String::as_str).collect()));
        if let Some((pack, slot)) = key.split_once('.') {
            if table.get(pack).is_none() {
                table.insert(pack, Item::Value(Value::InlineTable(InlineTable::new())));
            }
            if let Some(sub) = table.get_mut(pack).and_then(Item::as_table_like_mut) {
                sub.insert(slot, arr);
            }
        } else {
            table.insert(key, arr);
        }
    }
}

fn string_list_map_line(line: &str) -> Result<(String, Vec<String>), String> {
    let (key, rhs) = line
        .split_once('=')
        .ok_or_else(|| format!("{line:?}: expected slot = glob1, glob2"))?;
    let key = key.trim();
    if key.is_empty() {
        return Err(format!("{line:?}: expected a slot name before ="));
    }
    let vals: Vec<String> = rhs
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect();
    if vals.is_empty() {
        return Err(format!("{line:?}: expected at least one pattern after ="));
    }
    Ok((key.to_string(), vals))
}
