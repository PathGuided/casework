// Data commands only read inputs. Export is bound to the exact input and plan
// previewed by the caller and cannot replace an existing path.
use crate::read_file;
use anyhow::{Context, Result, ensure};
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{Error, MapAccess, Visitor},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fmt,
    marker::PhantomData,
    path::Path,
};
use tempfile::NamedTempFile;

const SAMPLE: usize = 5;

pub fn report(result: Result<Value>, command: &str) -> Result<(u8, Value)> {
    match result {
        Ok(value) => Ok((0, value)),
        Err(e) => Ok((
            2,
            json!({"status":"error", "error":crate::short(&format!("{e:#}")),
            "help":[format!("casework {command} --help")]}),
        )),
    }
}

// Reject duplicate keys before a JSON map can silently discard one.
#[derive(Serialize, Clone, Eq, PartialEq, Hash)]
#[serde(transparent)]
struct Fields<T>(BTreeMap<String, T>);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Fields<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Unique<T>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for Unique<T> {
            type Value = Fields<T>;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("unique field names")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut input: A) -> Result<Self::Value, A::Error> {
                let mut fields = BTreeMap::new();
                while let Some((name, value)) = input.next_entry::<String, T>()? {
                    if name.is_empty() || fields.insert(name, value).is_some() {
                        return Err(A::Error::custom("empty or duplicate field name"));
                    }
                }
                Ok(Fields(fields))
            }
        }
        d.deserialize_map(Unique(PhantomData))
    }
}

type Row = Fields<String>;
type Predicate = Fields<Vec<String>>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Clause {
    #[serde(rename = "where")]
    include: Predicate,
    #[serde(default, deserialize_with = "present")]
    except: Option<Predicate>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Source {
    row: usize,
    field: String,
}

// A missing option is legal. Explicit null could silently remove an exclusion.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    select: Vec<Clause>,
    field: String,
    #[serde(default, deserialize_with = "present")]
    value: Option<String>,
    #[serde(default, deserialize_with = "present")]
    from: Option<Source>,
}

fn matches(row: &Row, predicate: &Predicate) -> bool {
    predicate
        .0
        .iter()
        .all(|(key, values)| values.contains(&row.0[key]))
}

fn schema(rows: &[Row]) -> Result<&Row> {
    let first = rows.first().context("empty inventory has no schema")?;
    ensure!(
        rows.iter().all(|r| r.0.keys().eq(first.0.keys())),
        "inconsistent inventory columns"
    );
    Ok(first)
}

// Independent column domains disclose no row-level associations.
pub fn columns(file: &Path, full: bool) -> Result<Value> {
    let rows: Vec<Row> = serde_json::from_slice(&read_file(file)?).context("invalid inventory")?;
    let first = schema(&rows)?;
    let mut columns = Vec::new();
    let mut omitted = 0;
    for key in first.0.keys() {
        if !full && (columns.len() == 16 || key.len() > 128) {
            break;
        }
        let values: BTreeSet<_> = rows.iter().map(|row| &row.0[key]).collect();
        let sample: Vec<_> = values
            .iter()
            .filter(|s| full || s.len() <= 64)
            .take(if full { values.len() } else { 8 })
            .collect();
        omitted += values.len() - sample.len();
        columns.push(json!({"field":key,"values":sample,"omitted":values.len()-sample.len()}));
    }
    let hidden = first.0.len() - columns.len();
    let mut result =
        json!({"status":"columns","rows":rows.len(),"columns":columns,"omittedColumns":hidden});
    if hidden + omitted > 0 {
        result["help"] = json!([
            "add --full for all distinct values",
            "inspect the input file for row associations"
        ]);
    } else {
        result["help"] = json!(["use casework edit --help to preview a selection"]);
    }
    Ok(result)
}

pub fn edit(
    file: &Path,
    plan_file: &Path,
    output: Option<&Path>,
    snapshot: Option<&str>,
    full: bool,
) -> Result<Value> {
    let input = read_file(file)?;
    let bytes = read_file(plan_file)?;
    let mut rows: Vec<Row> = serde_json::from_slice(&input).context("invalid inventory")?;
    let plan: Plan = serde_json::from_slice(&bytes).context("invalid plan")?;
    let token = format!(
        "{:x}",
        Sha256::new()
            .chain_update(&input)
            .chain_update([0])
            .chain_update(&bytes)
            .finalize()
    );
    ensure!(
        snapshot.is_none_or(|id| id == token),
        "inventory or plan changed, preview again"
    );
    let first = schema(&rows)?;
    ensure!(
        first.0.contains_key(&plan.field),
        "unknown destination field"
    );
    ensure!(!plan.select.is_empty(), "supply at least one clause");
    for clause in &plan.select {
        for pred in std::iter::once(&clause.include).chain(&clause.except) {
            for (field, values) in &pred.0 {
                ensure!(
                    first.0.contains_key(field),
                    "unknown selector field {field}"
                );
                ensure!(!values.is_empty(), "empty alternatives for {field}");
            }
        }
    }
    let value = match (plan.value, plan.from) {
        (Some(s), None) => s,
        (None, Some(src)) => src
            .row
            .checked_sub(1)
            .and_then(|i| rows.get(i))
            .and_then(|r| r.0.get(&src.field))
            .context("unknown source row or field")?
            .clone(),
        _ => anyhow::bail!("use exactly one of value or from"),
    };
    // Later rows can shrink. Measure the whole edit before copying a large value.
    let mut size = serde_json::to_vec(&rows)?.len() as u64;
    let value_size = serde_json::to_vec(&value)?.len() as u64;
    let mut matched = 0;
    let mut changed = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        if plan.select.iter().any(|c| {
            matches(row, &c.include) && !c.except.as_ref().is_some_and(|p| matches(row, p))
        }) {
            matched += 1;
            let old = &row.0[&plan.field];
            if old != &value {
                size = size - serde_json::to_vec(old)?.len() as u64 + value_size;
                changed.push(index + 1);
            }
        }
    }
    ensure!(size <= 262144, "expanded inventory exceeds 256 KiB");
    let shown = if full {
        changed.len()
    } else {
        changed.len().min(SAMPLE)
    };
    let mut result = json!({
        "status":"preview", "snapshot":token, "matched":matched, "changed":changed.len(),
        "rows":&changed[..shown], "omitted":changed.len()-shown
    });
    if let Some(path) = output {
        ensure!(snapshot.is_some(), "preview first");
        for number in changed {
            let old = rows[number - 1].0.get_mut(&plan.field).unwrap();
            old.clone_from(&value);
        }
        let mut tmp = NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
        serde_json::to_writer(tmp.as_file_mut(), &rows)?;
        tmp.persist_noclobber(path)
            .context("cannot export, choose a new writable path")?;
        result["status"] = json!("exported");
    } else {
        result["help"] = json!([
            "add --full for all changed row numbers",
            "add --snapshot <snapshot> --output <new-file>"
        ]);
    }
    Ok(result)
}

pub fn group(file: &Path, full: bool) -> Result<Value> {
    let rows: Vec<Row> = serde_json::from_slice(&read_file(file)?).context("invalid records")?;
    let mut indices = HashMap::new();
    let mut groups: Vec<(&Row, usize)> = Vec::new();
    for row in &rows {
        let i = indices.entry(row).or_insert_with(|| {
            groups.push((row, 0));
            groups.len() - 1
        });
        groups[*i].1 += 1;
    }
    let mut items = Vec::new();
    for (row, count) in &groups {
        if !full && (items.len() == SAMPLE || serde_json::to_vec(row)?.len() > 512) {
            break;
        }
        items.push(json!({"row":row,"count":count}));
    }
    let mut result = json!({"status":"grouped","total":rows.len(),"unique":groups.len(),
        "omitted":groups.len()-items.len(),"groups":items});
    if items.len() < groups.len() {
        result["help"] = json!(["add --full for all records and counts"]);
    }
    Ok(result)
}
