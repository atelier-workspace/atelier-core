//! The files of an export: one or several `.zip` archives, seen as one set
//! of paths (ADR 0024).
//!
//! The archives stay where they are: only their list of files is read when
//! they are opened, and a file's bytes are read when the import needs them,
//! so a big export never sits whole in memory. An archive holding other
//! archives (an export split in parts) is opened in turn.
//!
//! A path met in several archives keeps its first version: exports of
//! related pages repeat the same files (a database exported with every page
//! that shows it).

use std::collections::HashMap;
use std::fs::File;
use std::io::{Cursor, Read, Seek};
use std::path::{Path, PathBuf};

use zip::ZipArchive;

use super::ImportError;

/// Something an archive can be read from: a file on disk, or bytes in
/// memory.
trait ArchiveSource: Read + Seek {}

impl<Source: Read + Seek> ArchiveSource for Source {}

/// Where a file of the export is.
enum Place {
    /// In `archives[archive]`, at `entry`.
    Archive { archive: usize, entry: usize },
    /// On the disk, in a folder given to [`ExportFiles::add_folder`].
    Disk(PathBuf),
}

/// The files of one or several `.zip` exports, or of a folder, by path.
pub struct ExportFiles {
    /// The open archives.
    archives: Vec<ZipArchive<Box<dyn ArchiveSource>>>,
    /// Where each file is.
    places: HashMap<String, Place>,
    /// The paths, in the order they were found.
    paths: Vec<String>,
    /// Whether an archive found inside an archive stays a file.
    keeps_inner_archives: bool,
}

impl ExportFiles {
    /// No archive yet.
    pub fn new() -> Self {
        Self {
            archives: Vec::new(),
            places: HashMap::new(),
            paths: Vec::new(),
            keeps_inner_archives: false,
        }
    }

    /// No file yet, for notes that are plain files: a `.zip` among them is
    /// an attachment and is not opened.
    pub fn keeping_inner_archives() -> Self {
        Self {
            keeps_inner_archives: true,
            ..Self::new()
        }
    }

    /// Adds every file of the folder at `path`, under paths relative to it.
    /// Hidden files and folders (settings, caches) and symbolic links are
    /// left out. A file's content is read only when it is asked for.
    pub fn add_folder(&mut self, path: &Path) -> Result<(), ImportError> {
        let unreadable = |path: &Path| ImportError::UnreadableFile {
            path: path.display().to_string(),
        };
        let mut folders = vec![(path.to_path_buf(), String::new())];
        while let Some((folder, prefix)) = folders.pop() {
            let mut entries = std::fs::read_dir(&folder)
                .and_then(|entries| entries.collect::<Result<Vec<_>, _>>())
                .map_err(|_| unreadable(&folder))?;
            entries.sort_by_key(std::fs::DirEntry::file_name);
            for entry in entries {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') {
                    continue;
                }
                // The type of the entry itself: a link is not followed.
                let kind = entry.file_type().map_err(|_| unreadable(&entry.path()))?;
                let relative = format!("{prefix}{name}");
                if kind.is_dir() {
                    folders.push((entry.path(), format!("{relative}/")));
                } else if kind.is_file() && !self.places.contains_key(&relative) {
                    self.places
                        .insert(relative.clone(), Place::Disk(entry.path()));
                    self.paths.push(relative);
                }
            }
        }
        Ok(())
    }

    /// Adds the `.zip` file at `path`.
    pub fn add_zip_file(&mut self, path: &Path) -> Result<(), ImportError> {
        let file_name = path
            .file_name()
            .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
        let file = File::open(path).map_err(|_| ImportError::NotAnArchive {
            file_name: file_name.clone(),
        })?;
        self.add_archive(Box::new(file), &file_name)
    }

    /// Adds a `.zip` archive held in memory; `file_name` names it in
    /// errors.
    pub fn add_zip_bytes(&mut self, bytes: Vec<u8>, file_name: &str) -> Result<(), ImportError> {
        self.add_archive(Box::new(Cursor::new(bytes)), file_name)
    }

    /// Every path of the export, in the order the archives listed them.
    /// Folders are not listed, only files.
    pub fn paths(&self) -> &[String] {
        &self.paths
    }

    /// Whether the export holds a file at `path`.
    pub fn contains(&self, path: &str) -> bool {
        self.places.contains_key(path)
    }

    /// The bytes of the file at `path`.
    pub fn read(&mut self, path: &str) -> Result<Vec<u8>, ImportError> {
        let unreadable = || ImportError::UnreadableFile {
            path: path.to_string(),
        };
        let (archive_index, entry_index) = match self.places.get(path).ok_or_else(unreadable)? {
            Place::Disk(file) => return std::fs::read(file).map_err(|_| unreadable()),
            &Place::Archive { archive, entry } => (archive, entry),
        };
        let mut entry = self.archives[archive_index]
            .by_index(entry_index)
            .map_err(|_| unreadable())?;
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).map_err(|_| unreadable())?;
        Ok(bytes)
    }

    /// Opens an archive and lists its files. An archive inside it is
    /// opened too (read into memory: such parts are what a big export is
    /// split into, each of a reasonable size).
    fn add_archive(
        &mut self,
        source: Box<dyn ArchiveSource>,
        file_name: &str,
    ) -> Result<(), ImportError> {
        let archive = ZipArchive::new(source).map_err(|_| ImportError::NotAnArchive {
            file_name: file_name.to_string(),
        })?;
        let archive_index = self.archives.len();
        self.archives.push(archive);
        let mut inner_archives = Vec::new();
        for entry_index in 0..self.archives[archive_index].len() {
            let Ok(entry) = self.archives[archive_index].by_index_raw(entry_index) else {
                continue;
            };
            if entry.is_dir() {
                continue;
            }
            // A path that would leave the export (`../`) is ignored: nothing
            // of an export lives outside it.
            let Some(path) = entry.enclosed_name() else {
                continue;
            };
            let path = path.to_string_lossy().replace('\\', "/");
            if path.ends_with(".zip") && !self.keeps_inner_archives {
                inner_archives.push((entry_index, path));
                continue;
            }
            if !self.places.contains_key(&path) {
                let place = Place::Archive {
                    archive: archive_index,
                    entry: entry_index,
                };
                self.places.insert(path.clone(), place);
                self.paths.push(path);
            }
        }
        for (entry_index, inner_name) in inner_archives {
            let mut bytes = Vec::new();
            self.archives[archive_index]
                .by_index(entry_index)
                .and_then(|mut entry| Ok(entry.read_to_end(&mut bytes)?))
                .map_err(|_| ImportError::NotAnArchive {
                    file_name: inner_name.clone(),
                })?;
            self.add_zip_bytes(bytes, &inner_name)?;
        }
        Ok(())
    }
}

impl Default for ExportFiles {
    /// Same as [`ExportFiles::new`].
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DocumentId;
    use crate::test_support::zip_of;

    #[test]
    fn files_are_listed_in_order_and_read_on_demand() {
        let mut export = ExportFiles::new();
        export
            .add_zip_bytes(
                zip_of(&[("Notes 1.html", b"<p>Hi</p>"), ("Notes/a.png", b"PNG")]),
                "a.zip",
            )
            .unwrap();
        assert_eq!(export.paths(), ["Notes 1.html", "Notes/a.png"]);
        assert!(export.contains("Notes/a.png"));
        assert_eq!(export.read("Notes 1.html").unwrap(), b"<p>Hi</p>");
        assert_eq!(
            export.read("Missing.html"),
            Err(ImportError::UnreadableFile {
                path: "Missing.html".into()
            })
        );
    }

    #[test]
    fn several_archives_share_one_set_of_paths_and_the_first_version_wins() {
        let mut export = ExportFiles::new();
        export
            .add_zip_bytes(zip_of(&[("Books 1.html", b"first")]), "a.zip")
            .unwrap();
        export
            .add_zip_bytes(
                zip_of(&[("Books 1.html", b"second"), ("Notes 2.html", b"")]),
                "b.zip",
            )
            .unwrap();
        assert_eq!(export.paths(), ["Books 1.html", "Notes 2.html"]);
        assert_eq!(export.read("Books 1.html").unwrap(), b"first");
    }

    #[test]
    fn an_archive_inside_an_archive_is_opened_too() {
        let part = zip_of(&[("Notes 1.html", b"inside")]);
        let mut export = ExportFiles::new();
        export
            .add_zip_bytes(zip_of(&[("Export-Part-1.zip", &part)]), "export.zip")
            .unwrap();
        assert_eq!(export.paths(), ["Notes 1.html"]);
        assert_eq!(export.read("Notes 1.html").unwrap(), b"inside");
    }

    #[test]
    fn a_file_that_is_not_an_archive_is_refused() {
        let mut export = ExportFiles::new();
        assert_eq!(
            export.add_zip_bytes(b"%PDF-1.4".to_vec(), "notes.pdf"),
            Err(ImportError::NotAnArchive {
                file_name: "notes.pdf".into()
            })
        );
    }

    #[test]
    fn a_path_leaving_the_export_is_ignored() {
        let mut export = ExportFiles::new();
        export
            .add_zip_bytes(
                zip_of(&[("../escape.html", b""), ("Notes 1.html", b"")]),
                "a.zip",
            )
            .unwrap();
        assert_eq!(export.paths(), ["Notes 1.html"]);
    }

    #[test]
    fn a_folder_is_read_without_its_hidden_files() {
        let folder = std::env::temp_dir().join(format!("atelier-import-{:?}", DocumentId::new()));
        std::fs::create_dir_all(folder.join("Sub")).unwrap();
        std::fs::create_dir_all(folder.join(".hidden")).unwrap();
        std::fs::write(folder.join("Sub/a.md"), "A").unwrap();
        std::fs::write(folder.join(".hidden/b.md"), "B").unwrap();
        let mut export = ExportFiles::new();
        let added = export.add_folder(&folder);
        let read = export.read("Sub/a.md");
        std::fs::remove_dir_all(&folder).unwrap();
        assert_eq!(added, Ok(()));
        assert_eq!(export.paths(), ["Sub/a.md"]);
        assert_eq!(read, Ok(b"A".to_vec()));
    }

    #[test]
    fn an_inner_archive_can_stay_a_file() {
        let part = zip_of(&[("a.md", b"")]);
        let mut export = ExportFiles::keeping_inner_archives();
        export
            .add_zip_bytes(zip_of(&[("files.zip", &part)]), "notes.zip")
            .unwrap();
        assert_eq!(export.paths(), ["files.zip"]);
    }
}
