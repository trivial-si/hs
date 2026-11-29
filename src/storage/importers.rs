//! Importers for external JSON time-tracking histories (Watson and Timewarrior).
//! Reuses `import_sources` and `import_entries` so repeated imports are idempotent
//! and mid-file conflicts roll back atomically.
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use chrono::{DateTime, NaiveDateTime, Utc};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::Value;

use crate::{
    Error, Result,
    domain::{
        import::ImportSummary,
        time::{Moment, local_at},
    },
    model::{EntryClock, NewEntry},
    store::insert_entry,
};

struct ImportedRow {
    legacy_id: i64,
    label: String,
    entry: NewEntry,
    fingerprint: String,
    source_start: String,
    source_end: Option<String>,
}

pub(crate) struct ExternalSnapshot {
    kind: &'static str,
    rows: Vec<ImportedRow>,
}

/// Derive a stable non-negative 63-bit integer ID from a canonical key string.
fn stable_legacy_id(namespace: &str, key: &str) -> i64 {
    let hex = crate::digest::sha256_hex(format!("{namespace}:{key}").as_bytes());
    let raw = u64::from_str_radix(&hex[..16], 16).expect("sha256 hex prefix is 16 hex digits");
    (raw & (i64::MAX as u64)) as i64
}

fn json_unix_seconds(value: &Value, context: &str) -> Result<i64> {
    if let Some(secs) = value.as_i64() {
        return Ok(secs);
    }
    if let Some(secs) = value.as_f64()
        && secs.is_finite()
        && secs >= i64::MIN as f64
        && secs <= i64::MAX as f64
    {
        return Ok(secs.trunc() as i64);
    }
    Err(Error::Input(format!(
        "{context} has an invalid Unix timestamp"
    )))
}

fn utc_from_seconds(seconds: i64, context: &str) -> Result<DateTime<Utc>> {
    DateTime::from_timestamp(seconds, 0)
        .ok_or_else(|| Error::Input(format!("{context} timestamp {seconds} is out of range")))
}

fn parse_timewarrior_utc(raw: &str, context: &str) -> Result<DateTime<Utc>> {
    if let Ok(dt) = DateTime::parse_from_rfc3339(raw) {
        return Ok(dt.with_timezone(&Utc));
    }
    if let Ok(naive) = NaiveDateTime::parse_from_str(raw, "%Y%m%dT%H%M%SZ") {
        return Ok(DateTime::<Utc>::from_naive_utc_and_offset(naive, Utc));
    }
    Err(Error::Input(format!(
        "{context} has an invalid UTC timestamp {raw:?}"
    )))
}

fn clean_tags(raw: Vec<String>) -> Vec<String> {
    let set: BTreeSet<String> = raw
        .into_iter()
        .map(|tag| tag.trim().to_owned())
        .filter(|tag| !tag.is_empty())
        .collect();
    set.into_iter().collect()
}

/// Read a Watson `frames` JSON file (`[[project, start, stop, [tags], updated, id?], ...]`).
pub(crate) fn read_watson_snapshot(path: &Path, now: &Moment) -> Result<ExternalSnapshot> {
    let raw = fs::read_to_string(path).map_err(|error| {
        Error::Input(format!(
            "cannot read Watson frames file {}: {error}",
            path.display()
        ))
    })?;
    let frames: Vec<Value> = serde_json::from_str(&raw).map_err(|error| {
        Error::Input(format!(
            "invalid Watson JSON in {}: {error}",
            path.display()
        ))
    })?;
    let mut rows = Vec::with_capacity(frames.len());
    let mut seen_ids = BTreeSet::new();
    for (index, item) in frames.iter().enumerate() {
        let label = format!("frame {}", index + 1);
        let arr = item
            .as_array()
            .ok_or_else(|| Error::Input(format!("Watson {label} must be a JSON array")))?;
        if arr.len() < 4 {
            return Err(Error::Input(format!(
                "Watson {label} must have at least 4 elements [project, start, stop, tags]"
            )));
        }
        let project = arr[0]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| Error::Input(format!("Watson {label} has a missing or empty project")))?
            .to_owned();
        let start_secs = json_unix_seconds(&arr[1], &format!("Watson {label} start"))?;
        let start_utc = utc_from_seconds(start_secs, &format!("Watson {label} start"))?;
        let end_secs = if arr[2].is_null() {
            None
        } else {
            Some(json_unix_seconds(&arr[2], &format!("Watson {label} stop"))?)
        };
        let end_utc = end_secs
            .map(|s| utc_from_seconds(s, &format!("Watson {label} stop")))
            .transpose()?;
        if end_utc.is_some_and(|end| end < start_utc) {
            return Err(Error::Input(format!(
                "Watson {label} ends before it starts"
            )));
        }
        let tags_val = arr[3]
            .as_array()
            .ok_or_else(|| Error::Input(format!("Watson {label} tags must be a JSON array")))?;
        let mut raw_tags = Vec::with_capacity(tags_val.len());
        for tag in tags_val {
            let text = tag
                .as_str()
                .ok_or_else(|| Error::Input(format!("Watson {label} contains a non-string tag")))?;
            raw_tags.push(text.to_owned());
        }
        let tags = clean_tags(raw_tags);
        let frame_id = arr
            .get(5)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let identity_key = frame_id
            .clone()
            .unwrap_or_else(|| format!("start:{start_secs}:project:{project}"));
        let legacy_id = stable_legacy_id("watson", &identity_key);
        if !seen_ids.insert(legacy_id) {
            return Err(Error::Input(format!(
                "duplicate Watson frame identity at {label} ({identity_key:?})"
            )));
        }
        let source_start = start_utc.to_rfc3339();
        let source_end = end_utc.map(|u| u.to_rfc3339());
        let fingerprint = crate::digest::sha256_hex(serde_json::to_vec(&(
            "watson",
            &identity_key,
            &project,
            start_secs,
            end_secs,
            &tags,
        ))?);
        let entry = NewEntry {
            activity: project,
            category: None,
            description: String::new(),
            tags,
            start: local_at(start_utc, now.zone)?,
            end: end_utc.map(|u| local_at(u, now.zone)).transpose()?,
            clock: Some(EntryClock {
                start_utc,
                end_utc,
                zone: now.zone,
            }),
            task: None,
        };
        rows.push(ImportedRow {
            legacy_id,
            label: frame_id.unwrap_or(label),
            entry,
            fingerprint,
            source_start,
            source_end,
        });
    }
    Ok(ExternalSnapshot {
        kind: "Watson",
        rows,
    })
}

/// Read a Timewarrior JSON export (`timew export`).
pub(crate) fn read_timewarrior_snapshot(path: &Path, now: &Moment) -> Result<ExternalSnapshot> {
    let raw = fs::read_to_string(path).map_err(|error| {
        Error::Input(format!(
            "cannot read Timewarrior export {}: {error}",
            path.display()
        ))
    })?;
    let items: Vec<Value> = serde_json::from_str(&raw).map_err(|error| {
        Error::Input(format!(
            "invalid Timewarrior JSON in {}: {error}",
            path.display()
        ))
    })?;
    let mut rows = Vec::with_capacity(items.len());
    let mut seen_ids = BTreeSet::new();
    for (index, item) in items.iter().enumerate() {
        let label = format!("interval {}", index + 1);
        let obj = item
            .as_object()
            .ok_or_else(|| Error::Input(format!("Timewarrior {label} must be a JSON object")))?;
        let raw_start = obj
            .get("start")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::Input(format!("Timewarrior {label} is missing 'start'")))?;
        let start_utc = parse_timewarrior_utc(raw_start, &format!("Timewarrior {label}"))?;
        let raw_end = match obj.get("end") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.as_str()),
            Some(_) => {
                return Err(Error::Input(format!(
                    "Timewarrior {label} 'end' must be a timestamp string"
                )));
            }
        };
        let end_utc = raw_end
            .map(|raw| parse_timewarrior_utc(raw, &format!("Timewarrior {label} end")))
            .transpose()?;
        if end_utc.is_some_and(|end| end < start_utc) {
            return Err(Error::Input(format!(
                "Timewarrior {label} ends before it starts"
            )));
        }
        let mut raw_tags = Vec::new();
        if let Some(tags_val) = obj.get("tags") {
            let arr = tags_val.as_array().ok_or_else(|| {
                Error::Input(format!("Timewarrior {label} 'tags' must be an array"))
            })?;
            for tag in arr {
                let text = tag.as_str().ok_or_else(|| {
                    Error::Input(format!("Timewarrior {label} contains a non-string tag"))
                })?;
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    raw_tags.push(trimmed.to_owned());
                }
            }
        }
        let description = match obj.get("annotation") {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(s)) => s.trim().to_owned(),
            Some(_) => {
                return Err(Error::Input(format!(
                    "Timewarrior {label} 'annotation' must be a string"
                )));
            }
        };
        // First tag becomes the hs activity name; remaining tags stay as hs tags.
        let (activity, extra_tags) = if let Some((first, rest)) = raw_tags.split_first() {
            (first.clone(), clean_tags(rest.to_vec()))
        } else {
            ("Timewarrior".to_owned(), Vec::new())
        };
        // Timewarrior's numeric `id` shifts on every new interval; the UTC start
        // instant is the stable natural key across repeated `timew export` runs.
        let identity_key = start_utc.to_rfc3339();
        let legacy_id = stable_legacy_id("timewarrior", &identity_key);
        if !seen_ids.insert(legacy_id) {
            return Err(Error::Input(format!(
                "duplicate Timewarrior interval start {identity_key} at {label}"
            )));
        }
        let fingerprint = crate::digest::sha256_hex(serde_json::to_vec(&(
            "timewarrior",
            &identity_key,
            &end_utc.map(|u| u.to_rfc3339()),
            &activity,
            &extra_tags,
            &description,
        ))?);
        let entry = NewEntry {
            activity,
            category: None,
            description,
            tags: extra_tags,
            start: local_at(start_utc, now.zone)?,
            end: end_utc.map(|u| local_at(u, now.zone)).transpose()?,
            clock: Some(EntryClock {
                start_utc,
                end_utc,
                zone: now.zone,
            }),
            task: None,
        };
        rows.push(ImportedRow {
            legacy_id,
            label: identity_key.clone(),
            entry,
            fingerprint,
            source_start: raw_start.to_owned(),
            source_end: raw_end.map(str::to_owned),
        });
    }
    Ok(ExternalSnapshot {
        kind: "Timewarrior",
        rows,
    })
}

impl ExternalSnapshot {
    fn import_vocabulary(&self, tx: &Connection, summary: &mut ImportSummary) -> Result<()> {
        let mut categories = BTreeSet::new();
        let mut activities = BTreeMap::<(&str, &str), ()>::new();
        let mut tags = BTreeSet::new();
        for row in &self.rows {
            if let Some(cat) = row.entry.category.as_deref() {
                categories.insert(cat);
            }
            activities.insert(
                (
                    row.entry.activity.as_str(),
                    row.entry.category.as_deref().unwrap_or(""),
                ),
                (),
            );
            for tag in &row.entry.tags {
                tags.insert(tag.as_str());
            }
        }
        for name in categories {
            summary.categories += tx.execute(
                "INSERT INTO categories(name) VALUES (?1) ON CONFLICT(name) DO NOTHING",
                [name],
            )?;
        }
        for (name, category) in activities.into_keys() {
            summary.activities += tx.execute(
                "INSERT INTO activities(name, category_id, archived)
                 VALUES (?1, (SELECT id FROM categories WHERE name=?2), 0)
                 ON CONFLICT(name, category_id) DO NOTHING",
                params![name, category],
            )?;
        }
        for name in tags {
            summary.tags += tx.execute(
                "INSERT INTO tags(name, autocomplete) VALUES (?1, 1) ON CONFLICT(name) DO NOTHING",
                [name],
            )?;
        }
        Ok(())
    }

    pub(crate) fn import_into(
        &self,
        tx: &Transaction<'_>,
        source_name: &str,
    ) -> Result<ImportSummary> {
        tx.execute(
            "INSERT INTO import_sources(name) VALUES (?) ON CONFLICT(name) DO NOTHING",
            [source_name],
        )?;
        let source_id: i64 = tx.query_row(
            "SELECT id FROM import_sources WHERE name=?",
            [source_name],
            |r| r.get(0),
        )?;
        let mut summary = ImportSummary::default();
        self.import_vocabulary(tx, &mut summary)?;
        for row in &self.rows {
            let previous: Option<String> = tx
                .query_row(
                    "SELECT fingerprint FROM import_entries WHERE source_id=? AND legacy_id=?",
                    params![source_id, row.legacy_id],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(previous) = previous {
                if previous != row.fingerprint {
                    return Err(Error::Conflict(format!(
                        "{} source {source_name:?}, {} changed since its first import; no changes were imported",
                        self.kind, row.label
                    )));
                }
                summary.skipped += 1;
                continue;
            }
            let id = insert_entry(tx, &row.entry)?;
            tx.execute(
                "INSERT INTO import_entries(source_id, legacy_id, entry_id, fingerprint, source_start, source_end)
                 VALUES (?1,?2,?3,?4,?5,?6)",
                params![
                    source_id,
                    row.legacy_id,
                    id,
                    row.fingerprint,
                    row.source_start,
                    row.source_end
                ],
            )?;
            summary.imported += 1;
            summary.unresolved += usize::from(row.entry.end.is_none());
        }
        Ok(summary)
    }
}
