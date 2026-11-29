//! Deterministic, Git/Syncthing-friendly JSONL export and idempotent merge.
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::{BufWriter, Write};
use std::path::Path;

use chrono::{DateTime, NaiveDate, Utc};
use chrono_tz::Tz;
use rusqlite::TransactionBehavior;
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use crate::{
    Error, Result, Store,
    domain::{
        pomodoro::{Config as PomodoroConfig, State},
        tasks::{Quadrant, Task, TaskInput, TaskStatus},
    },
    model::{ActivityTemplate, Entry, EntryClock, EntryTask, NewEntry, format_time},
    storage::{entries, pomodoro as pomo_store, tasks},
    store::{insert_entry, validate_entry},
};

const SYNC_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct SyncExportSummary {
    pub tasks: usize,
    pub entries: usize,
    pub skipped_running: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct SyncMergeSummary {
    pub tasks_imported: usize,
    pub tasks_updated: usize,
    pub tasks_skipped: usize,
    pub entries_imported: usize,
    pub entries_skipped: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct PomodoroRecord {
    focus_seconds: i64,
    break_seconds: i64,
    long_break_seconds: i64,
    rounds: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct TaskRefRecord {
    title: String,
    created_utc: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    quadrant_snapshot: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum SyncRecord {
    Meta {
        schema_version: u32,
        day_start_minutes: u32,
        pomodoro: PomodoroRecord,
    },
    Task {
        sync_key: String,
        title: String,
        activity: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        category: Option<String>,
        #[serde(default)]
        description: String,
        #[serde(default)]
        tags: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        quadrant: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        due_date: Option<String>,
        status: String,
        created_utc: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        completed_utc: Option<i64>,
    },
    Entry {
        sync_key: String,
        start: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        end: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start_utc: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        end_utc: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timezone: Option<String>,
        activity: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        category: Option<String>,
        #[serde(default)]
        description: String,
        #[serde(default)]
        tags: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        task_ref: Option<TaskRefRecord>,
    },
}

fn task_sync_key(created_utc: i64, title: &str) -> String {
    crate::digest::sha256_hex(
        serde_json::to_vec(&("task", created_utc, title)).expect("serializing tuple"),
    )
}

#[allow(clippy::too_many_arguments)]
fn entry_sync_key(
    start: &str,
    end: Option<&str>,
    start_utc: Option<i64>,
    end_utc: Option<i64>,
    timezone: Option<&str>,
    activity: &str,
    category: Option<&str>,
    description: &str,
    tags: &[String],
) -> String {
    let mut sorted_tags: Vec<&str> = tags.iter().map(String::as_str).collect();
    sorted_tags.sort_unstable();
    sorted_tags.dedup();
    crate::digest::sha256_hex(
        serde_json::to_vec(&(
            "entry",
            start,
            end,
            start_utc,
            end_utc,
            timezone,
            activity,
            category,
            description,
            sorted_tags,
        ))
        .expect("serializing tuple"),
    )
}

fn entry_key_from_stored(entry: &Entry) -> String {
    let start = format_time(entry.start);
    let end = entry.end.map(format_time);
    let (start_utc, end_utc, timezone) = match entry.clock {
        Some(clock) => (
            Some(clock.start_utc.timestamp()),
            clock.end_utc.map(|t| t.timestamp()),
            Some(clock.zone.name()),
        ),
        None => (None, None, None),
    };
    entry_sync_key(
        &start,
        end.as_deref(),
        start_utc,
        end_utc,
        timezone,
        &entry.activity,
        entry.category.as_deref(),
        &entry.description,
        &entry.tags,
    )
}

fn normalize_tags(tags: Vec<String>) -> Vec<String> {
    let set: BTreeSet<String> = tags
        .into_iter()
        .map(|tag| tag.trim().to_owned())
        .filter(|tag| !tag.is_empty())
        .collect();
    set.into_iter().collect()
}

/// Export all tasks and non-running entries to a deterministic, sorted JSONL file.
/// Writes atomically via a sibling temporary file so Git and Syncthing never observe
/// a partial snapshot, and repeated exports of unchanged state produce identical bytes.
pub fn export_jsonl(store: &mut Store, path: &Path) -> Result<SyncExportSummary> {
    let tx = store
        .conn
        .transaction_with_behavior(TransactionBehavior::Deferred)?;
    let day_start_minutes = crate::store::day_start_from(&tx)?;
    let pomo_config = crate::store::pomodoro_config_from(&tx)?;
    let all_tasks = tasks::list_from(&tx, None)?;
    let all_entries = entries::load_entries(&tx)?;
    drop(tx);

    let task_lookup: HashMap<i64, (&str, i64)> = all_tasks
        .iter()
        .map(|task| (task.id, (task.title.as_str(), task.created_utc.timestamp())))
        .collect();

    let mut task_records: Vec<(i64, String, String, SyncRecord)> = all_tasks
        .iter()
        .map(|task| {
            let created_utc = task.created_utc.timestamp();
            let sync_key = task_sync_key(created_utc, &task.title);
            let mut tags = task.tags.clone();
            tags.sort();
            tags.dedup();
            let record = SyncRecord::Task {
                sync_key: sync_key.clone(),
                title: task.title.clone(),
                activity: task.activity.clone(),
                category: task.category.clone(),
                description: task.description.clone(),
                tags,
                quadrant: task.quadrant.map(|q| q.key().to_owned()),
                due_date: task.due_date.map(|d| d.to_string()),
                status: task.status.key().to_owned(),
                created_utc,
                completed_utc: task.completed_utc.map(|t| t.timestamp()),
            };
            (created_utc, task.title.clone(), sync_key, record)
        })
        .collect();
    task_records.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
    });

    let mut skipped_running = 0usize;
    let mut entry_records: Vec<(String, Option<String>, String, String, SyncRecord)> = Vec::new();
    for entry in &all_entries {
        if entry.running {
            skipped_running += 1;
            continue;
        }
        let start = format_time(entry.start);
        let end = entry.end.map(format_time);
        let (start_utc, end_utc, timezone) = match entry.clock {
            Some(clock) => (
                Some(clock.start_utc.timestamp()),
                clock.end_utc.map(|t| t.timestamp()),
                Some(clock.zone.name().to_owned()),
            ),
            None => (None, None, None),
        };
        let mut tags = entry.tags.clone();
        tags.sort();
        tags.dedup();
        let sync_key = entry_sync_key(
            &start,
            end.as_deref(),
            start_utc,
            end_utc,
            timezone.as_deref(),
            &entry.activity,
            entry.category.as_deref(),
            &entry.description,
            &tags,
        );
        let task_ref = entry.task.and_then(|link| {
            task_lookup
                .get(&link.id)
                .map(|(title, created_utc)| TaskRefRecord {
                    title: (*title).to_owned(),
                    created_utc: *created_utc,
                    quadrant_snapshot: link.quadrant.map(|q| q.key().to_owned()),
                })
        });
        let record = SyncRecord::Entry {
            sync_key: sync_key.clone(),
            start: start.clone(),
            end: end.clone(),
            start_utc,
            end_utc,
            timezone,
            activity: entry.activity.clone(),
            category: entry.category.clone(),
            description: entry.description.clone(),
            tags,
            task_ref,
        };
        entry_records.push((start, end, entry.activity.clone(), sync_key, record));
    }
    entry_records.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
            .then_with(|| a.3.cmp(&b.3))
    });

    let meta = SyncRecord::Meta {
        schema_version: SYNC_SCHEMA_VERSION,
        day_start_minutes,
        pomodoro: PomodoroRecord {
            focus_seconds: pomo_config.focus_seconds,
            break_seconds: pomo_config.break_seconds,
            long_break_seconds: pomo_config.long_break_seconds,
            rounds: pomo_config.rounds,
        },
    };

    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let mut temp = NamedTempFile::new_in(parent)?;
    {
        let mut writer = BufWriter::new(&mut temp);
        serde_json::to_writer(&mut writer, &meta)?;
        writer.write_all(b"\n")?;
        for (_, _, _, record) in &task_records {
            serde_json::to_writer(&mut writer, record)?;
            writer.write_all(b"\n")?;
        }
        for (_, _, _, _, record) in &entry_records {
            serde_json::to_writer(&mut writer, record)?;
            writer.write_all(b"\n")?;
        }
        writer.flush()?;
    }
    temp.persist(path).map_err(|error| error.error)?;

    Ok(SyncExportSummary {
        tasks: task_records.len(),
        entries: entry_records.len(),
        skipped_running,
    })
}

struct ParsedTask {
    title: String,
    activity: String,
    category: Option<String>,
    description: String,
    tags: Vec<String>,
    quadrant: Option<Quadrant>,
    due_date: Option<NaiveDate>,
    status: TaskStatus,
    created_utc: DateTime<Utc>,
    completed_utc: Option<DateTime<Utc>>,
}

struct ParsedEntry {
    sync_key: String,
    entry: NewEntry,
    task_ref: Option<(i64, String, Option<Quadrant>)>,
}

fn parse_utc(seconds: i64, context: &str) -> Result<DateTime<Utc>> {
    DateTime::from_timestamp(seconds, 0)
        .ok_or_else(|| Error::Input(format!("{context} timestamp {seconds} is out of range")))
}

fn parse_sync_file(path: &Path) -> Result<(Vec<ParsedTask>, Vec<ParsedEntry>)> {
    let raw = fs::read_to_string(path).map_err(|error| {
        Error::Input(format!("cannot read sync file {}: {error}", path.display()))
    })?;
    let mut parsed_tasks = Vec::new();
    let mut parsed_entries = Vec::new();
    for (idx, line) in raw.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let line_no = idx + 1;
        let record: SyncRecord = serde_json::from_str(trimmed).map_err(|error| {
            Error::Input(format!(
                "invalid JSONL record at {}:{line_no}: {error}",
                path.display()
            ))
        })?;
        match record {
            SyncRecord::Meta {
                schema_version,
                day_start_minutes,
                pomodoro,
            } => {
                if schema_version != SYNC_SCHEMA_VERSION {
                    return Err(Error::Input(format!(
                        "unsupported sync schema_version {schema_version} at line {line_no}; expected {SYNC_SCHEMA_VERSION}"
                    )));
                }
                if day_start_minutes >= 24 * 60 {
                    return Err(Error::Input(format!(
                        "invalid day_start_minutes {day_start_minutes} at line {line_no}"
                    )));
                }
                PomodoroConfig {
                    focus_seconds: pomodoro.focus_seconds,
                    break_seconds: pomodoro.break_seconds,
                    long_break_seconds: pomodoro.long_break_seconds,
                    rounds: pomodoro.rounds,
                }
                .validate_values()?;
            }
            SyncRecord::Task {
                title,
                activity,
                category,
                description,
                tags,
                quadrant,
                due_date,
                status,
                created_utc,
                completed_utc,
                ..
            } => {
                let title = title.trim().to_owned();
                let activity = activity.trim().to_owned();
                if title.is_empty() || activity.is_empty() {
                    return Err(Error::Input(format!(
                        "task record at line {line_no} has an empty title or activity"
                    )));
                }
                let quadrant = quadrant.as_deref().map(Quadrant::parse).transpose()?;
                let due_date = due_date
                    .as_deref()
                    .map(|raw| {
                        raw.parse::<NaiveDate>().map_err(|_| {
                            Error::Input(format!("invalid due_date {raw:?} at line {line_no}"))
                        })
                    })
                    .transpose()?;
                let status = TaskStatus::parse(&status)?;
                let created_utc =
                    parse_utc(created_utc, &format!("task line {line_no} created_utc"))?;
                let completed_utc = completed_utc
                    .map(|secs| parse_utc(secs, &format!("task line {line_no} completed_utc")))
                    .transpose()?;
                parsed_tasks.push(ParsedTask {
                    title,
                    activity,
                    category: category
                        .map(|c| c.trim().to_owned())
                        .filter(|c| !c.is_empty()),
                    description,
                    tags: normalize_tags(tags),
                    quadrant,
                    due_date,
                    status,
                    created_utc,
                    completed_utc,
                });
            }
            SyncRecord::Entry {
                start,
                end,
                start_utc,
                end_utc,
                timezone,
                activity,
                category,
                description,
                tags,
                task_ref,
                ..
            } => {
                let activity = activity.trim().to_owned();
                if activity.is_empty() {
                    return Err(Error::Input(format!(
                        "entry record at line {line_no} has an empty activity"
                    )));
                }
                let start_dt = entries::parse_datetime(&start)?;
                let end_dt = end.as_deref().map(entries::parse_datetime).transpose()?;
                let clock = match (start_utc, timezone.as_deref()) {
                    (Some(start_secs), Some(tz_name)) => {
                        let zone = tz_name.parse::<Tz>().map_err(|_| {
                            Error::Input(format!(
                                "entry at line {line_no} has unknown timezone {tz_name:?}"
                            ))
                        })?;
                        let start_utc =
                            parse_utc(start_secs, &format!("entry line {line_no} start_utc"))?;
                        let end_utc = end_utc
                            .map(|secs| parse_utc(secs, &format!("entry line {line_no} end_utc")))
                            .transpose()?;
                        Some(EntryClock {
                            start_utc,
                            end_utc,
                            zone,
                        })
                    }
                    (None, None) if end_utc.is_none() => None,
                    _ => {
                        return Err(Error::Input(format!(
                            "entry at line {line_no} has incomplete UTC clock metadata"
                        )));
                    }
                };
                let category = category
                    .map(|c| c.trim().to_owned())
                    .filter(|c| !c.is_empty());
                let tags = normalize_tags(tags);
                let canonical_start = format_time(start_dt);
                let canonical_end = end_dt.map(format_time);
                let sync_key = entry_sync_key(
                    &canonical_start,
                    canonical_end.as_deref(),
                    clock.map(|c| c.start_utc.timestamp()),
                    clock.and_then(|c| c.end_utc.map(|t| t.timestamp())),
                    clock.map(|c| c.zone.name()),
                    &activity,
                    category.as_deref(),
                    &description,
                    &tags,
                );
                let parsed_ref = match task_ref {
                    Some(tr) => Some((
                        tr.created_utc,
                        tr.title.trim().to_owned(),
                        tr.quadrant_snapshot
                            .as_deref()
                            .map(Quadrant::parse)
                            .transpose()?,
                    )),
                    None => None,
                };
                let entry = NewEntry {
                    activity,
                    category,
                    description,
                    tags,
                    start: start_dt,
                    end: end_dt,
                    clock,
                    task: None,
                };
                validate_entry(&entry)?;
                parsed_entries.push(ParsedEntry {
                    sync_key,
                    entry,
                    task_ref: parsed_ref,
                });
            }
        }
    }
    Ok((parsed_tasks, parsed_entries))
}

fn task_fields_equal(local: &Task, incoming: &ParsedTask) -> bool {
    local.activity == incoming.activity
        && local.category == incoming.category
        && local.description == incoming.description
        && local.tags == incoming.tags
        && local.quadrant == incoming.quadrant
        && local.due_date == incoming.due_date
        && local.status == incoming.status
        && local.completed_utc == incoming.completed_utc
}

/// Merge a JSONL sync file into the local database atomically and idempotently.
/// Preserves any currently running timer/session and skips already-present records.
pub fn merge_jsonl(store: &mut Store, path: &Path, dry_run: bool) -> Result<SyncMergeSummary> {
    let (incoming_tasks, incoming_entries) = parse_sync_file(path)?;
    let tx = store
        .conn
        .transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut summary = SyncMergeSummary::default();

    let active_task_ids: HashSet<i64> = {
        let mut ids = HashSet::new();
        if let Some(current_id) = entries::current_id(&tx)?
            && let Some(link) = entries::find_entry(&tx, current_id)?.task
        {
            ids.insert(link.id);
        }
        if let Some(session) = pomo_store::load(&tx, false)?
            && session.state() != State::Stopped
            && let Some(task_id) = session.task_id
        {
            ids.insert(task_id);
        }
        ids
    };

    let existing_tasks = tasks::list_from(&tx, None)?;
    let mut task_map: HashMap<(i64, String), Task> = existing_tasks
        .into_iter()
        .map(|task| ((task.created_utc.timestamp(), task.title.clone()), task))
        .collect();

    for incoming in incoming_tasks {
        let key = (incoming.created_utc.timestamp(), incoming.title.clone());
        if let Some(local) = task_map.get_mut(&key) {
            if task_fields_equal(local, &incoming) {
                summary.tasks_skipped += 1;
                continue;
            }
            // Do not downgrade a finished task back to open from a stale snapshot.
            if local.status != TaskStatus::Open && incoming.status == TaskStatus::Open {
                summary.tasks_skipped += 1;
                continue;
            }
            let status_progress = local.status == TaskStatus::Open
                && incoming.status != TaskStatus::Open
                && !active_task_ids.contains(&local.id);
            let newer_completion = local.status != TaskStatus::Open
                && incoming.status != TaskStatus::Open
                && incoming.completed_utc > local.completed_utc;

            local.activity = incoming.activity;
            local.category = incoming.category;
            local.description = incoming.description;
            local.tags = incoming.tags;
            local.quadrant = incoming.quadrant;
            local.due_date = incoming.due_date;
            tasks::update(&tx, local)?;

            if status_progress || newer_completion {
                local.status = incoming.status;
                local.completed_utc = incoming.completed_utc;
                tasks::update_status(&tx, local)?;
            }
            summary.tasks_updated += 1;
        } else {
            let input = TaskInput {
                title: incoming.title.clone(),
                activity: ActivityTemplate {
                    activity: incoming.activity.clone(),
                    category: incoming.category.clone(),
                    description: incoming.description.clone(),
                    tags: incoming.tags.clone(),
                },
                quadrant: incoming.quadrant,
                due_date: incoming.due_date,
            };
            let id = tasks::insert(&tx, &input, incoming.created_utc)?;
            let mut created = Task {
                id,
                title: incoming.title,
                activity: incoming.activity,
                category: incoming.category,
                description: incoming.description,
                tags: incoming.tags,
                quadrant: incoming.quadrant,
                due_date: incoming.due_date,
                status: incoming.status,
                created_utc: incoming.created_utc,
                completed_utc: incoming.completed_utc,
            };
            if created.status != TaskStatus::Open || created.completed_utc.is_some() {
                tasks::update_status(&tx, &created)?;
            } else {
                created.completed_utc = None;
            }
            task_map.insert(key, created);
            summary.tasks_imported += 1;
        }
    }

    let mut existing_keys: HashSet<String> = entries::load_entries(&tx)?
        .iter()
        .map(entry_key_from_stored)
        .collect();

    for mut incoming in incoming_entries {
        if existing_keys.contains(&incoming.sync_key) {
            summary.entries_skipped += 1;
            continue;
        }
        if let Some((created_utc, title, quadrant)) = incoming.task_ref
            && let Some(task) = task_map.get(&(created_utc, title))
        {
            incoming.entry.task = Some(EntryTask {
                id: task.id,
                quadrant,
            });
        }
        insert_entry(&tx, &incoming.entry)?;
        existing_keys.insert(incoming.sync_key);
        summary.entries_imported += 1;
    }

    if dry_run {
        tx.rollback()?;
    } else {
        tx.commit()?;
    }
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        application::{tasks as task_ops, workflows},
        domain::time::Moment,
    };
    use tempfile::tempdir;

    fn moment(iso: &str) -> Moment {
        Moment::at(iso.parse().unwrap(), chrono_tz::UTC)
    }

    #[test]
    fn jsonl_export_is_byte_deterministic_and_round_trips_into_fresh_store() {
        let dir = tempdir().unwrap();
        let sync_path = dir.path().join("sync.jsonl");
        let mut machine_a = Store::open(&dir.path().join("a.db")).unwrap();

        let task = task_ops::add(
            &mut machine_a,
            TaskInput {
                title: "Ship v0.2".into(),
                activity: ActivityTemplate {
                    activity: "Release".into(),
                    category: Some("Work".into()),
                    description: "Verify tags and binaries".into(),
                    tags: vec!["rust".into(), "release".into()],
                },
                quadrant: Some(Quadrant::Do),
                due_date: Some("2026-11-30".parse().unwrap()),
            },
            &moment("2026-11-28T08:00:00Z"),
        )
        .unwrap();
        workflows::start_task_at(&mut machine_a, task.id, &moment("2026-11-28T09:00:00Z")).unwrap();
        workflows::stop_with(
            &mut machine_a,
            workflows::StopTime::Now,
            &moment("2026-11-28T10:30:00Z"),
        )
        .unwrap();
        // Start a still-running timer: export must skip it without error.
        workflows::start_input(
            &mut machine_a,
            "Live work@Ops",
            &moment("2026-11-28T11:00:00Z"),
        )
        .unwrap();

        let first = export_jsonl(&mut machine_a, &sync_path).unwrap();
        assert_eq!(
            first,
            SyncExportSummary {
                tasks: 1,
                entries: 1,
                skipped_running: 1
            }
        );
        let bytes_first = fs::read(&sync_path).unwrap();
        export_jsonl(&mut machine_a, &sync_path).unwrap();
        assert_eq!(
            bytes_first,
            fs::read(&sync_path).unwrap(),
            "repeated export must be byte-for-byte deterministic for Git"
        );

        let mut machine_b = Store::open(&dir.path().join("b.db")).unwrap();
        let preview = merge_jsonl(&mut machine_b, &sync_path, true).unwrap();
        assert_eq!(preview.tasks_imported, 1);
        assert_eq!(preview.entries_imported, 1);
        assert!(machine_b.entries().unwrap().is_empty());

        let applied = merge_jsonl(&mut machine_b, &sync_path, false).unwrap();
        assert_eq!(applied, preview);
        let imported_entries = machine_b.entries().unwrap();
        assert_eq!(imported_entries.len(), 1);
        assert_eq!(imported_entries[0].activity, "Release");
        assert!(imported_entries[0].task.is_some());

        // Second merge is a complete no-op.
        let again = merge_jsonl(&mut machine_b, &sync_path, false).unwrap();
        assert_eq!(
            again,
            SyncMergeSummary {
                tasks_imported: 0,
                tasks_updated: 0,
                tasks_skipped: 1,
                entries_imported: 0,
                entries_skipped: 1,
            }
        );

        // Machine B finishes the task and exports; Machine A merges and receives completion.
        let b_task = task_ops::list(&machine_b, None).unwrap()[0].id;
        workflows::set_task_status_at(
            &mut machine_b,
            b_task,
            TaskStatus::Done,
            &moment("2026-11-28T12:00:00Z"),
        )
        .unwrap();
        export_jsonl(&mut machine_b, &sync_path).unwrap();
        let back = merge_jsonl(&mut machine_a, &sync_path, false).unwrap();
        assert_eq!(back.tasks_updated, 1);
        assert_eq!(back.entries_skipped, 1);
        assert_eq!(
            task_ops::get(&machine_a, task.id).unwrap().status,
            TaskStatus::Done
        );
        // Machine A's running timer was untouched.
        assert_eq!(machine_a.current().unwrap().unwrap().activity, "Live work");
    }
}
