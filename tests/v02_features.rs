//! End-to-end CLI integration tests for v0.2.0 features:
//! - filtered reports and exports (`--category`, `--tag`, `--task`)
//! - CSV export (`--format csv`, RFC 4180 quoting)
//! - configurable Pomodoro defaults (`hs config pomo`)
//! - compact status bar output (`hs status --short`)
//! - weekly timesheet grid (`hs report --timesheet`, human & `--json`)
//! - Watson and Timewarrior importers (`hs import watson`, `hs import timewarrior`)
//! - deterministic Git/Syncthing JSONL sync (`hs sync export`, `hs sync merge`)
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::TempDir;

struct Harness {
    dir: TempDir,
    db: PathBuf,
}

impl Harness {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("hs.db");
        Self { dir, db }
    }

    fn run_raw(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_hs"))
            .arg("--db")
            .arg(&self.db)
            .args(args)
            .env("TZ", "UTC")
            .env("NO_COLOR", "1")
            .env("HS_NO_NOTIFY", "1")
            .output()
            .unwrap()
    }

    fn run(&self, args: &[&str]) -> String {
        let out = self.run_raw(args);
        assert!(
            out.status.success(),
            "command failed: {args:?}\nstderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }
}

#[test]
fn filtered_reports_csv_export_and_timesheet_cover_human_and_json_modes() {
    let h = Harness::new();
    h.run(&[
        "task",
        "add",
        "Ship release",
        "--quadrant",
        "do",
        "--activity",
        "Release@Work",
    ]);
    h.run(&[
        "add",
        "2026-11-23 09:00-11:00 Release@Work, Cut, \"quoted\" notes #rust #release",
    ]);
    h.run(&["add", "2026-11-24 10:00-11:30 Release@Work #release"]);
    h.run(&["add", "2026-11-24 13:00-14:00 Reading@Study #books"]);
    // Link one entry to task #1 by starting and stopping on task 1 isn't dated in past,
    // so test --task filtering via `hs start --task 1` + `hs stop`.
    h.run(&["start", "--task", "1"]);
    h.run(&["stop"]);

    // Filtered report by category + tag
    let report_json: Value = serde_json::from_str(&h.run(&[
        "--json",
        "report",
        "--from",
        "2026-11-23",
        "--to",
        "2026-11-25",
        "--category",
        "work",
        "--tag",
        "RUST",
    ]))
    .unwrap();
    assert_eq!(report_json["total_seconds"], 7200);
    assert_eq!(report_json["groups"].as_array().unwrap().len(), 1);

    // Filtered CSV export checks RFC 4180 quoting for commas & embedded quotes
    let csv = h.run(&[
        "export",
        "--from",
        "2026-11-23",
        "--to",
        "2026-11-25",
        "--category",
        "Work",
        "--format",
        "csv",
    ]);
    let lines: Vec<&str> = csv.lines().collect();
    assert_eq!(
        lines[0],
        "id,start,end,activity,category,description,tags,minutes,state,seconds,start_utc,end_utc,timezone,task_id,quadrant"
    );
    assert_eq!(lines.len(), 3, "header + 2 Work entries: {csv}");
    assert!(
        lines[1].contains("\"Cut, \"\"quoted\"\" notes #rust #release\""),
        "RFC 4180 quoting missing: {}",
        lines[1]
    );

    // Filtered export by --task 1 returns only the linked task entry
    let task_csv = h.run(&["export", "--all", "--task", "1", "--format", "csv"]);
    assert_eq!(task_csv.lines().count(), 2, "{task_csv}");

    // Human timesheet grid
    let sheet_human = h.run(&[
        "report",
        "--from",
        "2026-11-23",
        "--to",
        "2026-11-25",
        "--group-by",
        "category",
        "--timesheet",
    ]);
    assert!(sheet_human.contains("Mon 11-23"));
    assert!(sheet_human.contains("Tue 11-24"));
    assert!(sheet_human.contains("Work"));
    assert!(sheet_human.contains("Study"));
    assert!(sheet_human.contains("3h30m"));
    assert!(sheet_human.contains("4h30m"));

    // JSON timesheet
    let sheet_json: Value = serde_json::from_str(&h.run(&[
        "--json",
        "report",
        "--from",
        "2026-11-23",
        "--to",
        "2026-11-25",
        "--group-by",
        "category",
        "--timesheet",
    ]))
    .unwrap();
    assert_eq!(sheet_json["kind"], "timesheet");
    assert_eq!(sheet_json["schema_version"], 1);
    assert_eq!(sheet_json["days"].as_array().unwrap().len(), 3);
    assert_eq!(sheet_json["total_seconds"], 16200);

    // --timesheet with --group-by day returns clean exit code 2 input error
    let invalid = h.run_raw(&[
        "report",
        "--from",
        "2026-11-23",
        "--to",
        "2026-11-25",
        "--group-by",
        "day",
        "--timesheet",
    ]);
    assert_eq!(invalid.status.code(), Some(2));
}

#[test]
fn config_pomo_applies_defaults_to_pomo_start_and_status_short_outputs_one_line() {
    let h = Harness::new();

    // Idle short status prints nothing (0 bytes)
    let idle = h.run(&["status", "--short"]);
    assert!(
        idle.is_empty(),
        "expected empty idle short status, got {idle:?}"
    );

    // --json and --short cannot be combined
    let conflict = h.run_raw(&["--json", "status", "--short"]);
    assert_eq!(conflict.status.code(), Some(2));

    // Default config pomo output
    let defaults = h.run(&["config", "pomo"]);
    assert!(defaults.contains("focus: 25m") && defaults.contains("break: 5m"));

    // Update Pomodoro defaults and verify `hs pomo start --detach` picks them up
    let updated = h.run(&[
        "config",
        "pomo",
        "--focus",
        "50m",
        "--break",
        "10m",
        "--long-break",
        "20m",
        "--rounds",
        "2",
    ]);
    assert!(updated.contains("focus: 50m") && updated.contains("rounds: 2"));

    h.run(&["pomo", "start", "Deep work@Product", "--detach"]);
    let pomo_json: Value = serde_json::from_str(&h.run(&["--json", "pomo", "status"])).unwrap();
    let remaining = pomo_json["session"]["remaining_seconds"].as_i64().unwrap();
    assert!(
        (2990..=3000).contains(&remaining),
        "expected ~50m remaining, got {remaining}"
    );

    // Compact status bar line while Pomodoro focus is running
    let short_running = h.run(&["status", "--short"]);
    assert_eq!(short_running.lines().count(), 1);
    assert!(
        short_running.contains("Deep work@Product"),
        "{short_running}"
    );

    // Compact status bar line while paused
    h.run(&["pomo", "pause"]);
    let short_paused = h.run(&["status", "--short"]);
    assert!(short_paused.starts_with("paused "), "{short_paused}");

    // Stop Pomodoro, start ordinary tracking, check short status
    h.run(&["pomo", "stop"]);
    h.run(&["start", "Email@Ops"]);
    let short_manual = h.run(&["status", "--short"]);
    assert_eq!(short_manual.lines().count(), 1);
    assert!(short_manual.contains("Email@Ops"), "{short_manual}");

    // Reset Pomodoro defaults
    let reset = h.run(&["config", "pomo", "--reset"]);
    assert!(reset.contains("focus: 25m") && reset.contains("rounds: 4"));
}

#[test]
fn watson_and_timewarrior_importers_and_jsonl_sync_work_via_cli() {
    let h = Harness::new();

    // Watson frames fixture
    let watson_path = h.path("frames");
    fs::write(
        &watson_path,
        r#"[["Backend", 1795856400, 1795860000, ["rust", "cli"], 1795860000, "w1"]]"#,
    )
    .unwrap();
    let preview = h.run(&[
        "import",
        "watson",
        watson_path.to_str().unwrap(),
        "--dry-run",
    ]);
    assert!(preview.starts_with("Preview:"), "{preview}");
    let imported = h.run(&["import", "watson", watson_path.to_str().unwrap()]);
    assert!(imported.starts_with("Imported:"), "{imported}");
    let rerun = h.run(&["import", "watson", watson_path.to_str().unwrap()]);
    assert!(
        rerun.contains("0 new entries") && rerun.contains("1 unchanged"),
        "{rerun}"
    );

    // Timewarrior JSON fixture
    let timew_path = h.path("timew.json");
    fs::write(
        &timew_path,
        r#"[{"id": 1, "start": "20261129T080000Z", "end": "20261129T090000Z", "tags": ["Writing", "docs"], "annotation": "Release notes"}]"#,
    )
    .unwrap();
    let tw = h.run(&["import", "timewarrior", timew_path.to_str().unwrap()]);
    assert!(
        tw.starts_with("Imported:") && tw.contains("1 new entries"),
        "{tw}"
    );

    // Add a task and sync-export to JSONL
    h.run(&["task", "add", "Publish v0.2.0", "--quadrant", "do"]);
    let sync_path = h.path("sync.jsonl");
    let exp = h.run(&["sync", "export", sync_path.to_str().unwrap()]);
    assert!(
        exp.contains("1 tasks") && exp.contains("2 entries"),
        "{exp}"
    );
    let bytes1 = fs::read(&sync_path).unwrap();
    h.run(&["sync", "export", sync_path.to_str().unwrap()]);
    assert_eq!(bytes1, fs::read(&sync_path).unwrap());

    // Merge into a brand-new database via CLI
    let peer = Harness::new();
    let merge_preview = peer.run(&["sync", "merge", sync_path.to_str().unwrap(), "--dry-run"]);
    assert!(merge_preview.starts_with("Preview:"), "{merge_preview}");
    let merged = peer.run(&["sync", "merge", sync_path.to_str().unwrap()]);
    assert!(
        merged.contains("1 tasks imported") && merged.contains("2 entries imported"),
        "{merged}"
    );
    let merged_again = peer.run(&["sync", "merge", sync_path.to_str().unwrap()]);
    assert!(
        merged_again.contains("0 tasks imported")
            && merged_again.contains("1 tasks skipped")
            && merged_again.contains("0 entries imported")
            && merged_again.contains("2 entries skipped"),
        "{merged_again}"
    );
    assert!(Path::new(&sync_path).exists());
}
