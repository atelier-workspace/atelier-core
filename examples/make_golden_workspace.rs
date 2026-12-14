//! Makes the golden workspace of a release (ADR 0037), at each release
//! candidate:
//!
//! ```text
//! cargo run --example make_golden_workspace -- 0.1.0-rc.1
//! ATELIER_BLESS=1 cargo test --test golden
//! ```
//!
//! The first command writes `tests/fixtures/workspaces/v0.1.0-rc.1/`: the
//! workspace (`workspace.db`, `keys`) filled with every kind of content
//! (`tests/support/golden_content.rs`), and its recovery phrase
//! (`phrase.txt`, a test phrase, not a secret). The second writes its
//! `expected.txt`. Commit the folder; it is never deleted.
//!
//! Refuses a folder that already exists: a golden workspace is never made
//! again.

#[path = "../tests/support/golden_content.rs"]
mod golden_content;

use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use atelier_core::{
    MemoryKeyVault, OpenedFolder, RecoveryPhrase, StoreError, open_workspace_folder,
};

/// The command that writes the transcripts (`expected.txt`).
const BLESS_COMMAND: &str = "ATELIER_BLESS=1 cargo test --test golden";

fn main() -> ExitCode {
    let Some(version) = std::env::args().nth(1) else {
        eprintln!("usage: cargo run --example make_golden_workspace -- <version, like 0.1.0-rc.1>");
        return ExitCode::FAILURE;
    };
    let version = version.trim_start_matches('v');
    let folder = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/workspaces")
        .join(format!("v{version}"));
    if folder.exists() {
        eprintln!(
            "{} already exists: a golden workspace is never made again.\n\
             To write its transcript: {BLESS_COMMAND}\n\
             To try again, delete the folder first.",
            folder.display()
        );
        return ExitCode::FAILURE;
    }
    // The key is kept nowhere but in the phrase: the test opens it the way
    // a new computer would.
    let mut vault = MemoryKeyVault::default();
    let opened = open_workspace_folder(&folder, &mut vault);
    let Ok(OpenedFolder::New(mut new)) = opened else {
        eprintln!("{} could not be created: {opened:?}", folder.display());
        return ExitCode::FAILURE;
    };
    let made = new.create(&mut vault).and_then(|workspace| {
        let phrase = RecoveryPhrase::parse(&new.phrase().to_text()).map_err(StoreError::Key)?;
        Ok((workspace, phrase))
    });
    let (mut workspace, phrase) = match made {
        Ok(made) => made,
        Err(error) => {
            eprintln!("{} could not be created: {error}", folder.display());
            return ExitCode::FAILURE;
        }
    };
    golden_content::fill_every_kind(&mut workspace);
    if let Err(error) = workspace.close(Duration::from_secs(30)) {
        eprintln!("the workspace could not be closed: {error}");
        return ExitCode::FAILURE;
    }
    let written = std::fs::write(folder.join("phrase.txt"), phrase.words().join(" ") + "\n")
        // The lock file only matters while an app has the workspace open.
        .and_then(|()| std::fs::remove_file(folder.join(atelier_core::LOCK_FILE_NAME)));
    if let Err(error) = written {
        eprintln!("{}: {error}", folder.display());
        return ExitCode::FAILURE;
    }
    println!(
        "Made {}. Now write its transcript:\n  {BLESS_COMMAND}",
        folder.display()
    );
    ExitCode::SUCCESS
}
