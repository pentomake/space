use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use chrono::{Datelike as _, NaiveDateTime};
use rusqlite::{Connection, params};
use tokio::sync::watch;

use space_proto::{HarnessId, UsageBucket, UsageModelRow, UsageStreak, UsageSummary, UsageTotals};

pub const DEFAULT_MODEL_LABEL: &str = "(default)";

const MAX_OFFSET_MINUTES: i64 = 14 * 60;

const MAX_MODEL_ROWS: i64 = 128;

const DAY_MS: i64 = 24 * 60 * 60 * 1000;

#[derive(Debug, thiserror::Error)]
pub enum UsageError {
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn blocking<T>(f: impl FnOnce() -> T) -> T {
    if tokio::runtime::Handle::try_current()
        .is_ok_and(|h| h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread)
    {
        tokio::task::block_in_place(f)
    } else {
        f()
    }
}

struct UsageInner {
    conn: Mutex<Connection>,

    revision: watch::Sender<u64>,
}

#[derive(Clone)]
pub struct UsageStore {
    inner: Arc<UsageInner>,
    path: PathBuf,
}

impl UsageStore {
    pub fn open(root: &Path) -> Result<Self, UsageError> {
        std::fs::create_dir_all(root)?;
        let path = root.join("usage.sqlite3");
        let conn = Connection::open(&path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS usage (
                id      INTEGER PRIMARY KEY,
                at_ms   INTEGER NOT NULL,
                harness TEXT NOT NULL,
                model   TEXT NOT NULL,
                chat_id TEXT NOT NULL,
                input   INTEGER NOT NULL,
                output  INTEGER NOT NULL
             ) STRICT;
             CREATE INDEX IF NOT EXISTS usage_at ON usage(at_ms);
             CREATE INDEX IF NOT EXISTS usage_model ON usage(model);",
        )?;
        let (revision, _) = watch::channel(0);
        Ok(Self {
            inner: Arc::new(UsageInner {
                conn: Mutex::new(conn),
                revision,
            }),
            path,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn watch(&self) -> watch::Receiver<u64> {
        self.inner.revision.subscribe()
    }

    pub fn record(
        &self,
        harness: HarnessId,
        model: Option<&str>,
        chat_id: &str,
        at_ms: i64,
        input: u64,
        output: u64,
    ) -> Result<(), UsageError> {
        if input == 0 && output == 0 {
            return Ok(());
        }
        let model = model.map(str::trim).filter(|m| !m.is_empty());
        let model = model.unwrap_or(DEFAULT_MODEL_LABEL);
        let input = input.min(i64::MAX as u64) as i64;
        let output = output.min(i64::MAX as u64) as i64;
        blocking(|| {
            lock(&self.inner.conn).execute(
                "INSERT INTO usage (at_ms, harness, model, chat_id, input, output)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![at_ms, harness.as_str(), model, chat_id, input, output],
            )
        })?;
        self.inner.revision.send_modify(|revision| *revision += 1);
        Ok(())
    }

    pub fn summary(&self, utc_offset_minutes: i64) -> Result<UsageSummary, UsageError> {
        self.summary_at(utc_offset_minutes, crate::now_ms())
    }

    pub(crate) fn summary_at(
        &self,
        utc_offset_minutes: i64,
        now_ms: i64,
    ) -> Result<UsageSummary, UsageError> {
        let offset_ms = utc_offset_minutes.clamp(-MAX_OFFSET_MINUTES, MAX_OFFSET_MINUTES) * 60_000;
        let today = now_ms.saturating_add(offset_ms).div_euclid(DAY_MS);

        blocking(|| {
            let conn = lock(&self.inner.conn);
            Ok(UsageSummary {
                lifetime: totals(&conn)?,
                peak_day: peak_day(&conn, offset_ms)?,
                by_model: models(&conn)?,
                daily: daily(&conn, offset_ms, today)?,
                streak: streak(&conn, offset_ms, today)?,
            })
        })
    }
}

fn totals(conn: &Connection) -> Result<UsageTotals, rusqlite::Error> {
    conn.query_row(
        "SELECT COALESCE(SUM(input), 0), COALESCE(SUM(output), 0), COUNT(*) FROM usage",
        [],
        |row| {
            Ok(UsageTotals {
                input: row.get::<_, i64>(0)?.max(0) as u64,
                output: row.get::<_, i64>(1)?.max(0) as u64,
                runs: row.get::<_, i64>(2)?.max(0) as u64,
            })
        },
    )
}

fn peak_day(conn: &Connection, offset_ms: i64) -> Result<Option<UsageBucket>, rusqlite::Error> {
    let mut stmt = conn.prepare(
        "SELECT (at_ms + ?1) / ?2, SUM(input), SUM(output)
         FROM usage GROUP BY 1
         ORDER BY SUM(input) + SUM(output) DESC, 1 ASC
         LIMIT 1",
    )?;
    let mut rows = stmt.query(params![offset_ms, DAY_MS])?;
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    let day: i64 = row.get(0)?;
    let wall = wall_clock(day * DAY_MS);
    Ok(Some(UsageBucket {
        label: format!("{} {}", wall.format("%b"), wall.day()),
        at: day * DAY_MS,
        input: row.get::<_, i64>(1)?.max(0) as u64,
        output: row.get::<_, i64>(2)?.max(0) as u64,
    }))
}

fn models(conn: &Connection) -> Result<Vec<UsageModelRow>, rusqlite::Error> {
    let mut stmt = conn.prepare(
        "SELECT harness, model, SUM(input), SUM(output), COUNT(*)
         FROM usage
         GROUP BY harness, model
         ORDER BY SUM(input) + SUM(output) DESC, model ASC
         LIMIT ?1",
    )?;
    let rows = stmt.query_map(params![MAX_MODEL_ROWS], |row| {
        let harness: String = row.get(0)?;
        Ok((
            harness,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)?.max(0) as u64,
            row.get::<_, i64>(3)?.max(0) as u64,
            row.get::<_, i64>(4)?.max(0) as u64,
        ))
    })?;
    let mut models = Vec::new();
    for row in rows {
        let (harness, model, input, output, runs) = row?;

        let Some(harness) = HarnessId::from_slug(&harness) else {
            continue;
        };
        models.push(UsageModelRow {
            harness,
            model,
            input,
            output,
            runs,
        });
    }
    Ok(models)
}

fn wall_clock(local_ms: i64) -> NaiveDateTime {
    chrono::DateTime::from_timestamp_millis(local_ms)
        .map(|at| at.naive_utc())
        .unwrap_or_default()
}

fn daily(
    conn: &Connection,
    offset_ms: i64,
    today: i64,
) -> Result<Vec<UsageBucket>, rusqlite::Error> {
    let weekday = (today + 4).rem_euclid(7);
    let start = today - 52 * 7 - weekday;
    let mut stmt = conn.prepare(
        "SELECT (at_ms + ?1) / ?2, SUM(input), SUM(output)
         FROM usage WHERE at_ms + ?1 >= ?3 GROUP BY 1",
    )?;
    let mut found: BTreeMap<i64, (u64, u64)> = BTreeMap::new();
    for row in stmt.query_map(params![offset_ms, DAY_MS, start * DAY_MS], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, i64>(1)?.max(0) as u64,
            row.get::<_, i64>(2)?.max(0) as u64,
        ))
    })? {
        let (day, input, output) = row?;
        found.insert(day, (input, output));
    }
    Ok((start..=today)
        .map(|day| {
            let wall = wall_clock(day * DAY_MS);
            let (input, output) = found.get(&day).copied().unwrap_or_default();
            UsageBucket {
                label: format!("{} {}", wall.format("%b"), wall.day()),
                at: day * DAY_MS,
                input,
                output,
            }
        })
        .collect())
}

fn streak(conn: &Connection, offset_ms: i64, today: i64) -> Result<UsageStreak, rusqlite::Error> {
    let mut stmt = conn.prepare("SELECT DISTINCT (at_ms + ?1) / ?2 FROM usage ORDER BY 1")?;
    let mut days = BTreeSet::new();
    for day in stmt.query_map(params![offset_ms, DAY_MS], |row| row.get::<_, i64>(0))? {
        days.insert(day?);
    }
    if days.is_empty() {
        return Ok(UsageStreak::default());
    }
    let mut cursor = if days.contains(&today) {
        today
    } else if days.contains(&(today - 1)) {
        today - 1
    } else {
        return Ok(UsageStreak {
            current: 0,
            longest: longest_streak(&days),
            active_days: days.len().min(u32::MAX as usize) as u32,
        });
    };
    let mut current = 0u32;
    while days.contains(&cursor) {
        current = current.saturating_add(1);
        cursor -= 1;
    }
    Ok(UsageStreak {
        current,
        longest: longest_streak(&days).max(current),
        active_days: days.len().min(u32::MAX as usize) as u32,
    })
}

fn longest_streak(days: &BTreeSet<i64>) -> u32 {
    let mut longest = 0u32;
    let mut run = 0u32;
    let mut previous: Option<i64> = None;
    for day in days {
        run = if previous.is_some_and(|p| *day == p + 1) {
            run.saturating_add(1)
        } else {
            1
        };
        longest = longest.max(run);
        previous = Some(*day);
    }
    longest
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR_MS: i64 = 60 * 60 * 1000;

    fn store() -> (tempfile::TempDir, UsageStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = UsageStore::open(dir.path()).unwrap();
        (dir, store)
    }

    fn at(day: i64, hour: i64) -> i64 {
        day * DAY_MS + hour * HOUR_MS
    }

    const NOW_DAY: i64 = 20_000;
    const NOW_MS: i64 = NOW_DAY * DAY_MS + 22 * HOUR_MS + 30 * 60_000;

    fn today() -> i64 {
        NOW_DAY
    }

    fn summary_at_now(store: &UsageStore, offset: i64) -> UsageSummary {
        store.summary_at(offset, NOW_MS).unwrap()
    }

    #[test]
    fn records_aggregate_by_model_and_grid() {
        let (_dir, store) = store();
        let now = today();
        store
            .record(
                HarnessId::ClaudeCode,
                Some("opus"),
                "c1",
                at(now, 10),
                100,
                20,
            )
            .unwrap();
        store
            .record(
                HarnessId::ClaudeCode,
                Some("opus"),
                "c1",
                at(now, 11),
                50,
                5,
            )
            .unwrap();
        store
            .record(HarnessId::Codex, None, "c2", at(now - 2, 9), 30, 10)
            .unwrap();

        store
            .record(HarnessId::Codex, None, "c2", at(now, 9), 0, 0)
            .unwrap();

        let summary = summary_at_now(&store, 0);
        assert_eq!(summary.lifetime.input, 180);
        assert_eq!(summary.lifetime.output, 35);
        assert_eq!(summary.lifetime.runs, 3);
        assert_eq!(summary.by_model.len(), 2);
        assert_eq!(summary.by_model[0].model, "opus");
        assert_eq!(summary.by_model[0].total(), 175);
        assert_eq!(summary.by_model[1].model, DEFAULT_MODEL_LABEL);

        let peak = summary.peak_day.expect("a peak day");
        assert_eq!(peak.total(), 175);
        let wall = wall_clock(NOW_DAY * DAY_MS);
        let label = format!(
            "{} {}",
            wall.format("%b"),
            wall.format("%e").to_string().trim()
        );
        assert_eq!(peak.label, label);

        assert!(summary.daily.len() >= 365, "{}", summary.daily.len());
        assert_eq!(summary.daily.last().unwrap().at, NOW_DAY * DAY_MS);
        assert_eq!(summary.daily.last().unwrap().total(), 175);
        let two_days_ago = summary
            .daily
            .iter()
            .find(|bucket| bucket.at == (NOW_DAY - 2) * DAY_MS)
            .expect("day bucket");
        assert_eq!(two_days_ago.total(), 40);
        let first_day = summary.daily.first().unwrap().at.div_euclid(DAY_MS);
        assert_eq!((first_day + 4).rem_euclid(7), 0, "grid starts on a Sunday");
    }

    #[test]
    fn offset_moves_day_boundaries() {
        let (_dir, store) = store();

        let now = today();
        store
            .record(HarnessId::Mock, Some("m"), "c", at(now - 1, 23), 7, 3)
            .unwrap();

        assert_eq!(summary_at_now(&store, 0).daily.last().unwrap().total(), 0);
        assert_eq!(summary_at_now(&store, 60).daily.last().unwrap().total(), 10);
    }

    #[test]
    fn streak_counts_consecutive_days_ending_today() {
        let (_dir, store) = store();
        let now = today();
        for day in [now - 3, now - 2, now - 1, now] {
            store
                .record(HarnessId::Mock, None, "c", at(day, 12), 1, 1)
                .unwrap();
        }
        let summary = summary_at_now(&store, 0);
        assert_eq!(summary.streak.current, 4);
        assert_eq!(summary.streak.longest, 4);
        assert_eq!(summary.streak.active_days, 4);
    }

    #[test]
    fn streak_survives_an_unused_today() {
        let (_dir, store) = store();
        let now = today();
        store
            .record(HarnessId::Mock, None, "c", at(now - 2, 12), 1, 1)
            .unwrap();
        store
            .record(HarnessId::Mock, None, "c", at(now - 1, 12), 1, 1)
            .unwrap();
        let summary = summary_at_now(&store, 0);
        assert_eq!(summary.streak.current, 2);
        assert_eq!(summary.streak.longest, 2);
    }

    #[test]
    fn records_wake_watchers() {
        let (_dir, store) = store();
        let mut watcher = store.watch();
        let before = *watcher.borrow_and_update();
        store
            .record(HarnessId::Mock, None, "c", at(today(), 12), 4, 2)
            .unwrap();
        assert!(watcher.has_changed().unwrap());
        assert_ne!(*watcher.borrow_and_update(), before);
        let summary = summary_at_now(&store, 0);
        assert_eq!(summary.lifetime.input, 4);
        assert_eq!(summary.lifetime.output, 2);
        assert_eq!(summary.lifetime.runs, 1);
    }

    #[test]
    fn unknown_model_label_and_harness_round_trip() {
        let (_dir, store) = store();
        store
            .record(HarnessId::Opencode, Some("  "), "c", at(today(), 1), 1, 2)
            .unwrap();
        let summary = summary_at_now(&store, 0);
        assert_eq!(summary.by_model[0].model, DEFAULT_MODEL_LABEL);
        assert_eq!(summary.by_model[0].harness, HarnessId::Opencode);
    }

    #[test]
    fn model_rows_are_bounded_to_the_busiest() {
        let (_dir, store) = store();
        for ix in 0..140 {
            store
                .record(
                    HarnessId::Mock,
                    Some(&format!("m{ix}")),
                    "c",
                    at(today(), 12),
                    ix as u64 + 1,
                    0,
                )
                .unwrap();
        }
        let summary = summary_at_now(&store, 0);
        assert_eq!(summary.by_model.len(), MAX_MODEL_ROWS as usize);
        assert_eq!(summary.by_model[0].model, "m139");

        assert_eq!(summary.lifetime.runs, 140);
    }
}
