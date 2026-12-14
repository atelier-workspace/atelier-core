//! Crash test of an upgrade (ADR 0037): the process is killed (SIGKILL)
//! at chosen moments while it backs a workspace up and upgrades it. Then
//! the workspace must be entirely old or entirely new, never a mix; it
//! must pass SQLite's integrity check and hold every page; every backup
//! left must be whole; and opening it again must finish the job.
//!
//! It lives inside the crate, unlike `tests/crash.rs`: no released layout
//! needs an upgrade yet, so only test steps (reachable from here) make one
//! happen. Like `tests/crash.rs`, it runs this test program again as a
//! child process ([`child_process`]), told what to do by environment
//! variables, and kills it.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

use rusqlite::Transaction;

use super::{APP_VERSION, MigrationStep, UpgradePlan};
use crate::crypto::{InsecureFileKeyVault, RecoveryPhrase, WorkspaceKey};
use crate::storage::backup::{BackupFolder, BackupKind, check_backup_of};
use crate::storage::folder::{DATABASE_FILE_NAME, OpenedFolder, open_workspace_folder_with};
use crate::storage::sqlite::{
    SCHEMA_VERSION, connect_with_key, database_error, layout_version, written_by_version,
};

/// Tells the child process where the test's files are.
const ROOT_VARIABLE: &str = "ATELIER_UPGRADE_CRASH_ROOT";
/// What the child writes before each report, to tell it from the test
/// runner's own lines.
const REPORT_MARK: &str = "@upgrade-crash ";
/// The layout the test pretends an older release saved.
const OLDER: u32 = SCHEMA_VERSION - 1;
/// How many pages the workspace holds: enough for its backup to take a
/// little time.
const PAGE_COUNT: usize = 200;
/// How many rows of 4 KB the test step writes: enough for its transaction
/// to take a little time.
const FILLER_ROWS: u32 = 4_000;
/// How many times the child is killed.
const ROUNDS: u32 = 12;

/// A slow test step from [`OLDER`]: fills a table, then marks the
/// database. Killed half-way, neither may be left.
const SLOW_STEP: MigrationStep = MigrationStep {
    from: OLDER,
    keeps_older_readers: false,
    run: |transaction: &Transaction<'_>| {
        transaction
            .execute_batch(&format!(
                "CREATE TABLE upgrade_test_filler (id INTEGER PRIMARY KEY, body BLOB);
                 WITH RECURSIVE counter(number) AS (
                     SELECT 1 UNION ALL SELECT number + 1 FROM counter
                     WHERE number < {FILLER_ROWS})
                 INSERT INTO upgrade_test_filler SELECT number, randomblob(4096) FROM counter;
                 INSERT INTO meta (name, value) VALUES ('upgraded', x'01');"
            ))
            .map_err(database_error)
    },
};

fn plan() -> UpgradePlan {
    UpgradePlan {
        oldest_layout: OLDER,
        steps: &[SLOW_STEP],
    }
}

/// The files of one test: the workspace, a clean copy to start each round
/// from, its backups, and the file that keeps its key.
struct TestFolders {
    root: PathBuf,
}

impl TestFolders {
    fn workspace(&self) -> PathBuf {
        self.root.join("workspace")
    }
    fn clean_copy(&self) -> PathBuf {
        self.root.join("clean copy")
    }
    fn backups(&self) -> BackupFolder {
        BackupFolder::new(self.root.join("backups"))
    }
    fn vault(&self) -> InsecureFileKeyVault {
        InsecureFileKeyVault::new(self.root.join("vault"))
    }
}

// --- The child process -------------------------------------------------------

/// The child process's entry point: does nothing in a normal test run, and
/// upgrades the workspace when the crash test starts it.
#[test]
fn child_process() {
    let Ok(root) = std::env::var(ROOT_VARIABLE) else {
        return;
    };
    let folders = TestFolders {
        root: PathBuf::from(root),
    };
    let opened = open_workspace_folder_with(&folders.workspace(), &mut folders.vault(), plan());
    let Ok(OpenedFolder::NeedsUpgrade(pending)) = opened else {
        panic!("the workspace waits for its upgrade: {opened:?}");
    };
    report("upgrading");
    pending
        .upgrade(&folders.backups(), SystemTime::now())
        .expect("the upgrade succeeds");
    report("upgraded");
}

/// Reports a step to the parent, at once.
fn report(step: &str) {
    let mut output = std::io::stdout().lock();
    writeln!(output, "{REPORT_MARK}{step}").unwrap();
    output.flush().unwrap();
}

// --- The parent ---------------------------------------------------------------

/// A child process upgrading the workspace, and its reports.
struct ChildProcess {
    process: Child,
    reports: BufReader<ChildStdout>,
}

impl ChildProcess {
    fn start(folders: &TestFolders) -> Self {
        let mut process = Command::new(std::env::current_exe().unwrap())
            .args([
                "storage::migrations::crash_tests::child_process",
                "--exact",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(ROOT_VARIABLE, &folders.root)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let reports = BufReader::new(process.stdout.take().unwrap());
        Self { process, reports }
    }

    /// Reads reports until `expected`.
    fn wait_for(&mut self, expected: &str) {
        let mut line = String::new();
        loop {
            line.clear();
            let read = self.reports.read_line(&mut line).unwrap();
            assert!(read > 0, "the child ended before {expected:?}");
            // The test runner writes "test … ... " without a line break:
            // the report may follow it on the same line.
            if let Some((_, step)) = line.trim_end().split_once(REPORT_MARK)
                && step == expected
            {
                return;
            }
        }
    }

    /// Kills the process (SIGKILL: no clean-up of any kind runs) and waits
    /// for it to be gone.
    fn kill(mut self) {
        // Already ended (it finished first): nothing to kill.
        let _ = self.process.kill();
        self.process.wait().unwrap();
    }

    /// Waits for the process to end by itself, and checks it succeeded.
    fn wait_for_success(mut self) {
        assert!(self.process.wait().unwrap().success());
    }
}

/// Creates the workspace the way the app does, with [`PAGE_COUNT`] pages,
/// marks it as saved by an older release, and keeps a clean copy of it.
/// Returns its key.
fn older_release_workspace(folders: &TestFolders) -> WorkspaceKey {
    let opened = open_workspace_folder_with(&folders.workspace(), &mut folders.vault(), plan());
    let Ok(OpenedFolder::New(mut new)) = opened else {
        panic!("a new folder creates a workspace");
    };
    let mut workspace = new.create(&mut folders.vault()).unwrap();
    let phrase = RecoveryPhrase::parse(&new.phrase().to_text()).unwrap();
    for number in 0..PAGE_COUNT {
        workspace.create_page(format!("Page {number}"));
    }
    workspace.save_changes().unwrap();
    workspace.close(Duration::from_secs(5)).unwrap();
    let key = phrase.workspace_key().unwrap();
    connect_with_key(&folders.workspace().join(DATABASE_FILE_NAME), &key)
        .unwrap()
        .pragma_update(None, "user_version", OLDER)
        .unwrap();
    copy_folder(&folders.workspace(), &folders.clean_copy());
    key
}

/// Puts the workspace back as the older release left it, with no backup.
fn start_round(folders: &TestFolders) {
    std::fs::remove_dir_all(folders.workspace()).unwrap();
    copy_folder(&folders.clean_copy(), &folders.workspace());
    let _ = std::fs::remove_dir_all(folders.backups().path());
}

fn copy_folder(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        std::fs::copy(entry.path(), to.join(entry.file_name())).unwrap();
    }
}

/// What a killed upgrade left.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    /// Entirely old: the upgrade didn't commit.
    Old,
    /// Entirely new: the upgrade committed.
    New,
}

/// Checks the workspace after a kill: whole, old or new, with every page;
/// its backups whole. Returns which it is.
fn check_after_kill(folders: &TestFolders, key: &WorkspaceKey) -> Outcome {
    let database_path = folders.workspace().join(DATABASE_FILE_NAME);
    let connection = connect_with_key(&database_path, key).unwrap();
    let integrity: String = connection
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .unwrap();
    assert_eq!(integrity, "ok");
    let pages: i64 = connection
        .query_row("SELECT count(*) FROM pages", [], |row| row.get(0))
        .unwrap();
    assert_eq!(pages, PAGE_COUNT as i64, "every page is still there");
    let marked: bool = connection
        .query_row(
            "SELECT count(*) FROM meta WHERE name = 'upgraded'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .unwrap()
        == 1;
    let has_filler: bool = connection
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE name = 'upgrade_test_filler'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .unwrap()
        == 1;
    let outcome = match layout_version(&connection).unwrap() {
        OLDER => {
            assert!(!marked && !has_filler, "an old layout holds no step's work");
            Outcome::Old
        }
        SCHEMA_VERSION => {
            assert!(marked && has_filler, "a new layout holds the step's work");
            assert_eq!(
                written_by_version(&connection).as_deref(),
                Some(APP_VERSION)
            );
            Outcome::New
        }
        other => panic!("layout {other}: neither old nor new"),
    };
    drop(connection);

    let workspace_id = crate::storage::sqlite::peek_database(&database_path, key)
        .unwrap()
        .workspace_id
        .unwrap();
    for backup in folders.backups().list().unwrap() {
        assert_eq!(
            backup.kind(),
            BackupKind::BeforeUpgrade { from_layout: OLDER }
        );
        check_backup_of(backup.path(), Some(key), workspace_id, OLDER)
            .expect("a backup left is whole");
    }
    outcome
}

/// Opens the workspace again, finishing the upgrade if it needs one.
fn open_again(folders: &TestFolders) {
    let workspace =
        match open_workspace_folder_with(&folders.workspace(), &mut folders.vault(), plan())
            .unwrap()
        {
            OpenedFolder::NeedsUpgrade(pending) => pending
                .upgrade(&folders.backups(), SystemTime::now())
                .unwrap()
                .open()
                .unwrap(),
            OpenedFolder::Unlocked(workspace) => workspace,
            other => panic!("unexpected: {other:?}"),
        };
    assert_eq!(workspace.document_count(), PAGE_COUNT);
}

/// Random numbers from a fixed seed (xorshift), so a failing run can be
/// replayed.
struct Random(u64);

impl Random {
    fn below(&mut self, limit: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % limit.max(1)
    }
}

#[test]
fn a_process_killed_while_upgrading_leaves_the_workspace_old_or_new() {
    let root = tempfile::tempdir().unwrap();
    let folders = TestFolders {
        root: root.path().to_path_buf(),
    };
    let key = older_release_workspace(&folders);

    // One upgrade to its end, to know how long it takes.
    let mut child = ChildProcess::start(&folders);
    child.wait_for("upgrading");
    let started = Instant::now();
    child.wait_for("upgraded");
    let full_time = started.elapsed();
    child.wait_for_success();
    assert_eq!(check_after_kill(&folders, &key), Outcome::New);

    // Kills spread from the start to a little after the end, each moved
    // a little at random.
    let mut random = Random(0x5EED_0037);
    let mut outcomes = Vec::new();
    for round in 0..ROUNDS {
        start_round(&folders);
        let spread = full_time.mul_f64(1.2 * f64::from(round) / f64::from(ROUNDS - 1));
        let jitter = Duration::from_micros(random.below(full_time.as_micros() as u64 / 20));
        let mut child = ChildProcess::start(&folders);
        child.wait_for("upgrading");
        std::thread::sleep(spread + jitter);
        child.kill();
        let outcome = check_after_kill(&folders, &key);
        open_again(&folders);
        if !outcomes.contains(&outcome) {
            outcomes.push(outcome);
        }
    }
    assert_eq!(
        outcomes.len(),
        2,
        "the kills fell before and after the commit"
    );
}
