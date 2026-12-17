//! Crash tests: the app's process is killed (SIGKILL on macOS and Linux)
//! while it saves, writes files, tidies up when quitting, imports, makes a
//! backup or restores one (ADR 0032), then
//! the workspace is opened again. Whatever the moment, it must open, be
//! valid, and hold exactly what one of its saves held: nothing half
//! written, nothing saved lost.
//!
//! Each test runs this test program again as a child process (the
//! [`child_process`] entry point, told what to do by environment
//! variables), reads what it reports on its standard output, and kills it
//! at a chosen or random moment. The random moments come from a fixed
//! seed, so a failure can be replayed.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

use atelier_core::{
    AssetId, BackupFolder, BackupKind, BackupSource, Block, BlockKind, DocumentId, ExportFiles,
    ImportDestination, ImportJob, InsecureFileKeyVault, OpenedFolder, SearchFilter,
    SqlitePageStore, StoreError, Workspace, WorkspaceId, WorkspaceKey, inspect_backup,
    open_workspace_folder, restore_backup,
};

/// Tells the child process which scenario to play.
const SCENARIO_VARIABLE: &str = "ATELIER_CRASH_SCENARIO";
/// Tells the child process which workspace folder to use.
const FOLDER_VARIABLE: &str = "ATELIER_CRASH_FOLDER";
/// What the child writes before each report, to tell it from the test
/// runner's own lines.
const REPORT_MARK: &str = "@crash ";
/// The page every save of the typing scenario changes.
const DIARY_TITLE: &str = "Diary";
/// Every how many saves the typing scenario adds a file of a few MB.
const SAVES_PER_FILE: u32 = 4;

// --- The child process -------------------------------------------------------

/// The child process's entry point: does nothing in a normal test run, and
/// plays a scenario when a crash test starts it.
#[test]
fn child_process() {
    let Ok(scenario) = std::env::var(SCENARIO_VARIABLE) else {
        return;
    };
    let folder = PathBuf::from(std::env::var(FOLDER_VARIABLE).unwrap());
    match scenario.as_str() {
        "typing" => keep_typing(&folder),
        "versioning" => keep_typing_with_history(&folder),
        "closing" => close_after_deleting_files(&folder),
        "importing" => import_then_save(&folder),
        "holding" => hold_the_folder(&folder),
        "backing up" => keep_backing_up(&folder),
        "restoring" => keep_restoring(&folder),
        other => panic!("unknown crash scenario {other}"),
    }
}

/// Reports a step to the parent, at once.
fn report(step: &str) {
    let mut output = std::io::stdout().lock();
    writeln!(output, "{REPORT_MARK}{step}").unwrap();
    output.flush().unwrap();
}

/// The key of every encrypted database of these tests (the folder
/// scenario uses the real keys file instead).
fn test_key() -> WorkspaceKey {
    WorkspaceKey::from_bytes(&[7; 32]).unwrap()
}

/// Opens the encrypted workspace saved in `folder`.
fn open_encrypted(folder: &Path) -> Workspace {
    let mut store =
        SqlitePageStore::open_encrypted(&folder.join("workspace.db"), &test_key()).unwrap();
    // The id a backup is made under (a workspace folder writes its own).
    if store.workspace_id().unwrap().is_none() {
        store.set_workspace_id(WorkspaceId::new()).unwrap();
    }
    Workspace::open(store).unwrap()
}

/// Where the backups of the workspace in `folder` go.
fn backups_of(folder: &Path) -> BackupFolder {
    BackupFolder::new(folder.join("backups"))
}

/// The text of line `number` of the diary, long enough that a save writes
/// a few pages of the database.
fn line_text(number: u32) -> String {
    format!("line {number}: ").repeat(40)
}

/// The bytes of the file added at save `number`: 1 to 3 MB that don't
/// compress, different for every save.
fn file_bytes(number: u32) -> Vec<u8> {
    let size = 1_000_000 + (number as usize * 370_001) % 2_000_000;
    let mut state = u64::from(number).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..size)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state as u8
        })
        .collect()
}

/// The diary page, created and saved if the workspace is new.
fn diary(workspace: &mut Workspace) -> DocumentId {
    if let Some(&page) = workspace.root_documents().first() {
        return page;
    }
    let page = workspace.create_page(DIARY_TITLE);
    workspace.save_changes().unwrap();
    page
}

/// Where the clock of the history scenario starts (seconds since 1970): in
/// the future of any real save, so every save finds its page idle.
const HISTORY_CLOCK_START: u64 = 1_900_000_000;
/// How far the history scenario's clock moves at each save (seconds):
/// more than the idle time after which a save archives the old content.
const HISTORY_CLOCK_STEP: u64 = 1_000;

/// Save after save, adds a line to the diary, a quarter of an hour later by
/// the history's clock each time, so every save archives the diary as it
/// was (ADR 0079), until the parent kills the process.
fn keep_typing_with_history(folder: &Path) {
    let mut workspace = open_encrypted(folder);
    // The diary is made on the scenario's clock too: a version far older
    // than the others would be pruned.
    let page = match workspace.root_documents().first() {
        Some(&page) => page,
        None => {
            let page = workspace.create_page(DIARY_TITLE);
            workspace.save_changes_at(HISTORY_CLOCK_START).unwrap();
            page
        }
    };
    let mut number = line_count(&mut workspace, page);
    // Stops at 40 lines, so the versions stay within the 50 of a day.
    while number < 40 {
        number += 1;
        workspace.edit_page(page, |page| {
            page.blocks
                .push(Block::new(BlockKind::Paragraph, line_text(number)));
        });
        report(&format!("saving {number}"));
        workspace
            .save_changes_at(HISTORY_CLOCK_START + u64::from(number) * HISTORY_CLOCK_STEP)
            .unwrap();
        report(&format!("saved {number}"));
        // Slow enough for the parent to choose its moment.
        std::thread::sleep(Duration::from_millis(3));
    }
    std::thread::sleep(Duration::from_secs(60));
}

/// Save after save, adds a line to the diary, and a file every
/// [`SAVES_PER_FILE`] saves, until the parent kills the process. Save `n`
/// leaves the diary with lines 1 to `n` and the files of their saves.
fn keep_typing(folder: &Path) {
    let mut workspace = open_encrypted(folder);
    let page = diary(&mut workspace);
    let mut number = line_count(&mut workspace, page);
    loop {
        number += 1;
        let file = number.is_multiple_of(SAVES_PER_FILE).then(|| {
            let bytes = file_bytes(number);
            let size = bytes.len() as u64;
            (workspace.add_file(bytes).unwrap(), size)
        });
        workspace.edit_page(page, |page| {
            page.blocks
                .push(Block::new(BlockKind::Paragraph, line_text(number)));
            if let Some((file, size)) = file {
                page.blocks.push(Block::new(
                    BlockKind::File { file, size },
                    format!("file {number}"),
                ));
            }
        });
        report(&format!("saving {number}"));
        workspace.save_changes().unwrap();
        report(&format!("saved {number}"));
    }
}

/// Save after save, adds a line to the diary (and a file now and then),
/// then makes a backup and prunes the old ones, until the parent kills
/// the process.
fn keep_backing_up(folder: &Path) {
    let mut workspace = open_encrypted(folder);
    let page = diary(&mut workspace);
    let source = workspace.backup_source().unwrap().unwrap();
    let backups = backups_of(folder);
    let mut number = line_count(&mut workspace, page);
    loop {
        number += 1;
        let file = number.is_multiple_of(SAVES_PER_FILE).then(|| {
            let bytes = file_bytes(number);
            let size = bytes.len() as u64;
            (workspace.add_file(bytes).unwrap(), size)
        });
        workspace.edit_page(page, |page| {
            page.blocks
                .push(Block::new(BlockKind::Paragraph, line_text(number)));
            if let Some((file, size)) = file {
                page.blocks.push(Block::new(
                    BlockKind::File { file, size },
                    format!("file {number}"),
                ));
            }
        });
        workspace.save_changes().unwrap();
        report(&format!("backing up {number}"));
        backups
            .back_up(&source, BackupKind::Regular, std::time::SystemTime::now())
            .unwrap();
        backups.prune().unwrap();
        report(&format!("backed up {number}"));
    }
}

/// Restores the backups of the folder one after the other, again and
/// again, until the parent kills the process. The workspace isn't open.
fn keep_restoring(folder: &Path) {
    // The app keeps the source it took while the workspace was open.
    let source: BackupSource = open_encrypted(folder).backup_source().unwrap().unwrap();
    let backups = backups_of(folder);
    let regular: Vec<PathBuf> = backups
        .list()
        .unwrap()
        .into_iter()
        .filter(|backup| backup.kind() == BackupKind::Regular)
        .map(|backup| backup.path().to_path_buf())
        .collect();
    let mut round = 0usize;
    loop {
        let backup = &regular[round % regular.len()];
        report(&format!("restoring {round}"));
        restore_backup(&source, backup, &backups, std::time::SystemTime::now()).unwrap();
        report(&format!("restored {round}"));
        round += 1;
    }
}

/// Removes the diary's file blocks, saves, then closes the workspace, which
/// deletes the files and gives their space back to the disk (ADR 0022):
/// the parent kills the process along the way.
fn close_after_deleting_files(folder: &Path) {
    let mut workspace = open_encrypted(folder);
    let page = diary(&mut workspace);
    workspace.edit_page(page, |page| {
        page.blocks
            .retain(|block| !matches!(block.kind, BlockKind::File { .. }))
    });
    workspace.save_changes().unwrap();
    report("closing");
    workspace.close(Duration::from_secs(60)).unwrap();
    report("closed");
}

/// The Notion export every import of these tests reads.
fn notion_export() -> ExportFiles {
    let mut export = ExportFiles::new();
    export
        .add_zip_file(
            &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/notion/workspace.zip"),
        )
        .unwrap();
    export
}

/// Imports the Notion export a little at a time, as the app does, then
/// saves.
fn import_then_save(folder: &Path) {
    let mut workspace = open_encrypted(folder);
    let mut job = ImportJob::new(notion_export(), ImportDestination::TopLevel).unwrap();
    report("importing");
    while !job.work(&mut workspace, Instant::now() + Duration::from_millis(2)) {}
    job.finish(&mut workspace);
    report("saving");
    workspace.save_changes().unwrap();
    report("saved");
}

/// Opens the workspace folder the way the app does (taking its lock), and
/// keeps it open until killed.
fn hold_the_folder(folder: &Path) {
    let mut vault = InsecureFileKeyVault::new(vault_folder(folder));
    match open_workspace_folder(folder, &mut vault) {
        Ok(OpenedFolder::Unlocked(_workspace)) => {
            report("opened");
            loop {
                std::thread::sleep(Duration::from_secs(1));
            }
        }
        Err(StoreError::AlreadyOpen(_)) => report("already open"),
        Ok(other) => panic!("unexpected outcome: {other:?}"),
        Err(error) => panic!("unexpected error: {error}"),
    }
}

// --- The parent: starting, watching and killing the child ------------------

/// A child process playing a scenario, and its reports.
struct ChildProcess {
    process: Child,
    reports: BufReader<ChildStdout>,
}

impl ChildProcess {
    fn start(scenario: &str, folder: &Path) -> Self {
        let mut process = Command::new(std::env::current_exe().unwrap())
            .args([
                "child_process",
                "--exact",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(SCENARIO_VARIABLE, scenario)
            .env(FOLDER_VARIABLE, folder)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let reports = BufReader::new(process.stdout.take().unwrap());
        Self { process, reports }
    }

    /// The child's next report, `None` once it has ended.
    fn next_report(&mut self) -> Option<String> {
        let mut line = String::new();
        loop {
            line.clear();
            if self.reports.read_line(&mut line).unwrap() == 0 {
                return None;
            }
            // The test runner writes "test child_process ... " without a
            // line break: the first report follows it on the same line.
            if let Some((_, step)) = line.trim_end().split_once(REPORT_MARK) {
                return Some(step.to_string());
            }
        }
    }

    /// Reads reports until one `stop_at` accepts, which it returns.
    fn wait_for(&mut self, mut stop_at: impl FnMut(&str) -> bool) -> String {
        loop {
            let step = self
                .next_report()
                .expect("the child process ended before the expected step");
            if stop_at(&step) {
                return step;
            }
        }
    }

    /// Kills the process (SIGKILL: no clean-up of any kind runs) and waits
    /// for it to be gone.
    fn kill(mut self) {
        // Already ended (it finished its work first): nothing to kill.
        let _ = self.process.kill();
        self.process.wait().unwrap();
    }

    /// Waits for the process to end by itself, and checks it succeeded.
    fn wait_for_success(mut self) {
        assert!(self.process.wait().unwrap().success());
    }
}

/// Random numbers from a fixed seed (xorshift), so a failing run can be
/// replayed: no dependency is needed for this.
struct Random(u64);

impl Random {
    fn below(&mut self, limit: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % limit
    }
}

/// The number in a report like `saved 12`.
fn number_in(step: &str) -> u32 {
    step.rsplit(' ').next().unwrap().parse().unwrap()
}

// --- Checking what a crash left ---------------------------------------------

/// How many lines the diary holds.
fn line_count(workspace: &mut Workspace, page: DocumentId) -> u32 {
    let page = workspace.open_page(page).unwrap();
    page.blocks
        .iter()
        .filter(|block| block.kind == BlockKind::Paragraph && !block.text.is_empty())
        .count() as u32
}

/// Opens the workspace a crash left, checks the database file and the
/// workspace are sound, and returns it.
fn reopen_and_check(folder: &Path) -> Workspace {
    let store = SqlitePageStore::open_encrypted(&folder.join("workspace.db"), &test_key())
        .expect("the database opens after a crash");
    store.check_integrity().expect("the database file is sound");
    let mut workspace = Workspace::open(store).expect("the workspace opens after a crash");
    assert_eq!(workspace.validate(), Ok(()));
    assert!(workspace.take_load_errors().is_empty());
    workspace
}

/// Checks that the diary holds exactly what save `n` wrote, for some `n` at
/// least `last_reported` (the child may have saved again before dying), and
/// returns `n`. With `with_files` false, the file blocks were removed.
fn check_diary(workspace: &mut Workspace, last_reported: u32, with_files: bool) -> u32 {
    let page = workspace.root_documents()[0];
    let saved = line_count(workspace, page);
    assert!(
        saved >= last_reported,
        "save {last_reported} was reported, but only {saved} lines came back"
    );
    let blocks = workspace.open_page(page).unwrap().blocks.clone();
    assert_eq!(blocks[0].text, DIARY_TITLE);
    let mut expected = vec![(BlockKind::Title, DIARY_TITLE.to_string())];
    let mut files: Vec<(AssetId, u32)> = Vec::new();
    // The empty paragraph of a new page comes first.
    expected.push((BlockKind::Paragraph, String::new()));
    for number in 1..=saved {
        expected.push((BlockKind::Paragraph, line_text(number)));
        if with_files && number.is_multiple_of(SAVES_PER_FILE) {
            let BlockKind::File { file, size } = blocks[expected.len()].kind else {
                panic!("the file of save {number} is missing");
            };
            assert_eq!(size, file_bytes(number).len() as u64);
            files.push((file, number));
            expected.push((BlockKind::File { file, size }, format!("file {number}")));
        }
    }
    let found: Vec<(BlockKind, String)> = blocks
        .into_iter()
        .map(|block| (block.kind, block.text))
        .collect();
    assert_eq!(found, expected, "the diary of save {saved}");
    for (file, number) in files {
        assert_eq!(
            workspace.asset(file).as_deref(),
            Some(file_bytes(number).as_slice()),
            "the file of save {number} came back whole"
        );
    }
    check_search_index(workspace, page, saved);
    saved
}

/// Checks that the search index says what save `saved` wrote, no more, no
/// less: it is written in the same transaction as the page (ADR 0027). No
/// line number up to `saved` starts with `saved + 1`, so that number is
/// found only if a newer save leaked into the index.
fn check_search_index(workspace: &Workspace, page: DocumentId, saved: u32) {
    let found = |query: String| -> Vec<DocumentId> {
        workspace
            .search(&query, SearchFilter::Everything, 10)
            .unwrap()
            .into_iter()
            .map(|result| result.document)
            .collect()
    };
    if saved > 0 {
        assert_eq!(
            found(format!("line {saved}")),
            [page],
            "the last saved line is indexed"
        );
    }
    assert!(
        found(format!("line {}", saved + 1)).is_empty(),
        "no newer line is indexed"
    );
}

// --- The crash tests ---------------------------------------------------------

/// Killed again and again while it saves lines and files of a few MB:
/// each time, the workspace opens again with exactly one of its saves,
/// never older than the last one reported.
#[test]
fn a_process_killed_while_saving_always_leaves_its_last_save() {
    let folder = tempfile::tempdir().unwrap();
    let mut random = Random(0x5EED_0001);
    let mut last_reported = 0;
    for round in 0..16 {
        let mut child = ChildProcess::start("typing", folder.path());
        // Half the rounds die while a file is being written, the others
        // at any moment of a run of saves.
        let step = if round % 2 == 0 {
            let target = last_reported + 1 + random.below(3) as u32;
            child.wait_for(|step| step.starts_with("saved") && number_in(step) >= target)
        } else {
            child.wait_for(|step| {
                step.starts_with("saving") && number_in(step).is_multiple_of(SAVES_PER_FILE)
            })
        };
        std::thread::sleep(Duration::from_micros(random.below(15_000)));
        child.kill();
        let reported = if step.starts_with("saved") {
            number_in(&step)
        } else {
            number_in(&step) - 1
        };
        let mut workspace = reopen_and_check(folder.path());
        last_reported = check_diary(&mut workspace, reported, true);
    }
    assert!(last_reported >= 16, "the child saved along the way");
}

/// Killed again and again while it saves and archives the old diary: each
/// save and the version of what it replaced are one transaction, so the
/// versions that come back are exactly the saves before the last one, each
/// whole and each one line shorter than the next.
#[test]
fn a_process_killed_while_saving_keeps_the_history_in_step_with_the_page() {
    let folder = tempfile::tempdir().unwrap();
    let mut random = Random(0x5EED_0007);
    let mut last_reported = 0;
    for _ in 0..10 {
        let mut child = ChildProcess::start("versioning", folder.path());
        let target = last_reported + 1 + random.below(3) as u32;
        let step = child.wait_for(|step| step.starts_with("saved") && number_in(step) >= target);
        std::thread::sleep(Duration::from_micros(random.below(10_000)));
        child.kill();
        let mut workspace = reopen_and_check(folder.path());
        let page = workspace.root_documents()[0];
        let saved = line_count(&mut workspace, page);
        assert!(
            saved >= number_in(&step),
            "the last reported save came back"
        );
        assert!(
            saved <= 40,
            "the scenario stays within the 50 versions of a day"
        );

        let versions = workspace.page_versions(page).unwrap();
        let mut line_counts = Vec::new();
        for version in &versions {
            let old = workspace
                .page_version(page, version.id)
                .unwrap()
                .expect("a listed version loads");
            line_counts.push(
                old.blocks
                    .iter()
                    .filter(|block| block.kind == BlockKind::Paragraph && !block.text.is_empty())
                    .count() as u32,
            );
        }
        let expected: Vec<u32> = (0..saved).rev().collect();
        assert_eq!(
            line_counts, expected,
            "one version per save before the last"
        );
        last_reported = saved;
    }
}

/// Killed while closing deletes unused files and gives their space back
/// to the disk: nothing of the diary is lost, and the next closing
/// finishes the work.
#[test]
fn a_process_killed_while_closing_loses_nothing() {
    let mut random = Random(0x5EED_0002);
    for _ in 0..6 {
        let folder = tempfile::tempdir().unwrap();
        let mut typing = ChildProcess::start("typing", folder.path());
        let step = typing.wait_for(|step| step == format!("saved {}", 3 * SAVES_PER_FILE));
        typing.kill();
        let reported = number_in(&step);

        let mut closing = ChildProcess::start("closing", folder.path());
        closing.wait_for(|step| step == "closing");
        std::thread::sleep(Duration::from_micros(random.below(40_000)));
        closing.kill();

        let mut workspace = reopen_and_check(folder.path());
        check_diary(&mut workspace, reported, false);
        workspace.close(Duration::from_secs(60)).unwrap();
        let mut closed_again = reopen_and_check(folder.path());
        check_diary(&mut closed_again, reported, false);
        assert_eq!(
            closed_again
                .close(Duration::from_secs(60))
                .unwrap()
                .removed_assets,
            0,
            "the unused files are all gone"
        );
    }
}

/// Killed during a Notion import: the workspace holds the whole import or
/// none of it, and the files written before the crash go at the next
/// closing.
#[test]
fn a_process_killed_while_importing_leaves_all_of_it_or_nothing() {
    // A full import first, to know what it brings and how long it takes.
    // The time runs from "importing" to "saved", the window the kills below
    // aim at: counting the start of the process too (opening the encrypted
    // workspace) made most kills land after the save on a slow machine.
    let folder = tempfile::tempdir().unwrap();
    let mut child = ChildProcess::start("importing", folder.path());
    child.wait_for(|step| step == "importing");
    let started = Instant::now();
    child.wait_for(|step| step == "saved");
    let import_time = started.elapsed();
    child.wait_for_success();
    let imported = reopen_and_check(folder.path()).document_count();
    assert!(imported > 5);

    let mut random = Random(0x5EED_0003);
    let mut outcomes = [0, 0];
    for _ in 0..8 {
        let folder = tempfile::tempdir().unwrap();
        let mut child = ChildProcess::start("importing", folder.path());
        child.wait_for(|step| step == "importing");
        let limit = import_time.as_micros() as u64;
        std::thread::sleep(Duration::from_micros(random.below(limit)));
        child.kill();

        let workspace = reopen_and_check(folder.path());
        let found = workspace.document_count();
        assert!(
            found == 0 || found == imported,
            "{found} documents of {imported}: an import is never half saved"
        );
        outcomes[usize::from(found == imported)] += 1;
        workspace.close(Duration::from_secs(60)).unwrap();
        assert_eq!(
            reopen_and_check(folder.path())
                .close(Duration::from_secs(60))
                .unwrap()
                .removed_assets,
            0,
            "the files of a stopped import went at the first closing"
        );
    }
    assert!(outcomes[0] > 0, "some imports were stopped: {outcomes:?}");
}

/// How many lines the diary of the database at `path` holds.
fn diary_lines_in(path: &Path) -> u32 {
    let store = SqlitePageStore::open_encrypted(path, &test_key()).unwrap();
    let mut workspace = Workspace::open(store).unwrap();
    let page = workspace.root_documents()[0];
    line_count(&mut workspace, page)
}

/// Killed while it makes backups (and prunes them): the workspace keeps
/// its last save, every backup with its final name is whole and opens
/// with the key, and what a killed backup left goes with the next one.
#[test]
fn a_process_killed_while_backing_up_leaves_whole_backups() {
    let folder = tempfile::tempdir().unwrap();
    let mut random = Random(0x5EED_0004);
    let mut last_reported = 0;
    for _ in 0..8 {
        let mut child = ChildProcess::start("backing up", folder.path());
        let step = child
            .wait_for(|step| step.starts_with("backing up") && number_in(step) > last_reported);
        std::thread::sleep(Duration::from_micros(random.below(20_000)));
        child.kill();
        let mut workspace = reopen_and_check(folder.path());
        last_reported = check_diary(&mut workspace, number_in(&step), true);
        drop(workspace);
        for backup in backups_of(folder.path()).list().unwrap() {
            let summary = inspect_backup(backup.path(), &test_key())
                .unwrap_or_else(|error| panic!("{}: {error}", backup.path().display()));
            assert_eq!(summary.document_count, 1);
            let lines = diary_lines_in(backup.path());
            assert!(lines >= 1 && lines <= last_reported, "{lines} lines");
        }
    }
    let leftovers = std::fs::read_dir(folder.path().join("backups"))
        .unwrap()
        .filter(|entry| {
            entry
                .as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .ends_with(".partial")
        })
        .count();
    assert!(leftovers <= 1, "only the last killed backup may be left");
}

/// Killed while it restores backups: the workspace is always one of the
/// backups, whole, never a mix, and never lost.
#[test]
fn a_process_killed_while_restoring_leaves_one_whole_version() {
    let folder = tempfile::tempdir().unwrap();
    // Three backups of three different diaries, a second apart.
    let mut expected_lines = Vec::new();
    {
        let mut workspace = open_encrypted(folder.path());
        let page = diary(&mut workspace);
        let source = workspace.backup_source().unwrap().unwrap();
        for number in 1..=3u32 {
            workspace.edit_page(page, |page| {
                page.blocks
                    .push(Block::new(BlockKind::Paragraph, line_text(number)));
            });
            workspace.save_changes().unwrap();
            backups_of(folder.path())
                .back_up(
                    &source,
                    BackupKind::Regular,
                    std::time::SystemTime::now() + Duration::from_secs(u64::from(number)),
                )
                .unwrap();
            expected_lines.push(number);
        }
        workspace.close(Duration::from_secs(5)).unwrap();
    }
    let mut random = Random(0x5EED_0005);
    let mut outcomes = Vec::new();
    for _ in 0..8 {
        let mut child = ChildProcess::start("restoring", folder.path());
        let target = random.below(5) as u32;
        child.wait_for(|step| step.starts_with("restored") && number_in(step) >= target);
        std::thread::sleep(Duration::from_micros(random.below(30_000)));
        child.kill();
        let mut workspace = reopen_and_check(folder.path());
        let page = workspace.root_documents()[0];
        let lines = line_count(&mut workspace, page);
        assert!(expected_lines.contains(&lines), "{lines} lines");
        if !outcomes.contains(&lines) {
            outcomes.push(lines);
        }
    }
    assert!(outcomes.len() > 1, "the kills fell at different moments");
}

// --- Several apps on one workspace ------------------------------------------

/// Where the tests keep the workspace key (a plain file: tests only).
fn vault_folder(folder: &Path) -> PathBuf {
    folder.with_extension("vault")
}

/// Creates the workspace in `folder` the way the app does, and closes it.
fn create_workspace_folder(folder: &Path) {
    let mut vault = InsecureFileKeyVault::new(vault_folder(folder));
    let Ok(OpenedFolder::New(mut new)) = open_workspace_folder(folder, &mut vault) else {
        panic!("a new workspace");
    };
    let workspace = new.create(&mut vault).unwrap();
    workspace.close(Duration::from_secs(5)).unwrap();
}

/// A second app can't open a workspace another app has open, in another
/// process or in the same one; once the first is killed, the workspace
/// opens again: a crash leaves no lock behind.
#[test]
fn only_one_app_opens_a_workspace_and_a_crash_leaves_no_lock() {
    let parent = tempfile::tempdir().unwrap();
    let folder = parent.path().join("workspace");
    create_workspace_folder(&folder);
    let mut vault = InsecureFileKeyVault::new(vault_folder(&folder));

    let mut first = ChildProcess::start("holding", &folder);
    first.wait_for(|step| step == "opened");
    let mut second = ChildProcess::start("holding", &folder);
    second.wait_for(|step| step == "already open");
    second.wait_for_success();
    assert!(matches!(
        open_workspace_folder(&folder, &mut vault),
        Err(StoreError::AlreadyOpen(_))
    ));

    first.kill();
    let Ok(OpenedFolder::Unlocked(workspace)) = open_workspace_folder(&folder, &mut vault) else {
        panic!("the lock went with the killed app");
    };
    // And this process now holds it, against itself too.
    assert!(matches!(
        open_workspace_folder(&folder, &mut vault),
        Err(StoreError::AlreadyOpen(_))
    ));
    let mut third = ChildProcess::start("holding", &folder);
    third.wait_for(|step| step == "already open");
    third.wait_for_success();
    drop(workspace);
}
