//! Binary files of a workspace, such as cover images (ADR 0017).
//!
//! An image is kept apart from the pages, in the encrypted database
//! (`assets` table), so a page stays small to load; the page holds its
//! [`AssetId`]. Images are stored as the user gave them, after checking
//! that they are one of the formats the apps can draw. They never change:
//! undo only changes which image a page points to.
//!
//! Memory: only images added and not saved yet stay in memory; saved ones
//! are read from the store each time they are asked for (the apps keep the
//! decoded image they draw). Reading a photo from the encrypted database
//! takes about 20 ms, more than a frame of the interface, so the apps read
//! them on another thread: [`Workspace::pending_asset`] gives a
//! [`PendingAsset`] to read there, through an [`AssetReader`] (ADR 0021).
//!
//! An image no page points to any more stays in the database while undo
//! could bring it back. It goes when the workspace closes
//! ([`Workspace::close`], ADR 0022): the undo history goes with it, so
//! nothing can bring the image back, and opening a workspace stays instant.

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::{StoreError, TidyUp, Workspace};
use crate::ids::AssetId;

/// Why [`Workspace::close`] failed. Neither case loses a saved change.
#[derive(Debug)]
pub enum CloseError {
    /// The changes couldn't be saved: the workspace comes back, with its
    /// unsaved changes, to try again or to tell the user.
    NotSaved {
        /// The workspace, still open.
        workspace: Box<Workspace>,
        /// Why saving failed.
        error: StoreError,
    },
    /// Everything was saved, but tidying the store up failed; it is tried
    /// again at the next closing.
    NotTidiedUp(StoreError),
}

impl fmt::Display for CloseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CloseError::NotSaved { error, .. } => {
                write!(formatter, "the last changes couldn't be saved: {error}")
            }
            CloseError::NotTidiedUp(error) => {
                write!(formatter, "the workspace couldn't be tidied up: {error}")
            }
        }
    }
}

impl std::error::Error for CloseError {}

/// Reads the saved assets of a workspace from any thread, so a large photo
/// is read without making the interface wait. Clones share the same
/// connection to the database, and read in turn.
#[derive(Clone)]
pub struct AssetReader {
    stored_assets: Arc<dyn ReadStoredAssets>,
}

/// What a store gives to read its assets from another thread.
pub(crate) trait ReadStoredAssets: Send + Sync {
    /// The bytes of a saved asset, `Ok(None)` if the store doesn't hold it.
    fn load_asset(&self, asset_id: AssetId) -> Result<Option<Vec<u8>>, StoreError>;
}

impl AssetReader {
    /// A reader that reads through `stored_assets`.
    pub(crate) fn new(stored_assets: impl ReadStoredAssets + 'static) -> Self {
        Self {
            stored_assets: Arc::new(stored_assets),
        }
    }

    /// The bytes of a saved asset, `Ok(None)` if the store doesn't hold it.
    /// Takes as long as reading the database: call it off the interface's
    /// thread.
    pub fn load_asset(&self, asset_id: AssetId) -> Result<Option<Vec<u8>>, StoreError> {
        self.stored_assets.load_asset(asset_id)
    }
}

impl fmt::Debug for AssetReader {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("AssetReader")
    }
}

/// An asset to read later, on any thread: what
/// [`Workspace::pending_asset`] gives.
#[derive(Debug)]
pub struct PendingAsset {
    asset_id: AssetId,
    source: PendingSource,
}

/// Where a [`PendingAsset`] comes from.
#[derive(Debug)]
enum PendingSource {
    /// Not saved yet (or already read): its bytes are at hand.
    InMemory(Arc<[u8]>),
    /// Saved: read from the store.
    Stored(AssetReader),
    /// No such asset, or it couldn't be read.
    Missing,
}

impl PendingAsset {
    /// The asset's id.
    pub fn asset_id(&self) -> AssetId {
        self.asset_id
    }

    /// The asset's bytes, `Ok(None)` if there is no such asset. Takes as
    /// long as reading the database for a saved asset: call it off the
    /// interface's thread.
    pub fn read(self) -> Result<Option<Arc<[u8]>>, StoreError> {
        match self.source {
            PendingSource::InMemory(bytes) => Ok(Some(bytes)),
            PendingSource::Stored(reader) => Ok(reader.load_asset(self.asset_id)?.map(Arc::from)),
            PendingSource::Missing => Ok(None),
        }
    }
}

/// The largest image accepted, in bytes: a cover is a photo, not a poster.
pub const MAX_IMAGE_BYTES: usize = 20 * 1024 * 1024;

/// The largest file accepted in a file block, in bytes: the workspace
/// keeps a copy, so it grows by that much.
pub const MAX_FILE_BYTES: usize = 50 * 1024 * 1024;

/// The image formats the apps draw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageKind {
    /// PNG.
    Png,
    /// JPEG.
    Jpeg,
    /// GIF.
    Gif,
    /// WebP.
    Webp,
}

impl ImageKind {
    /// The format of `bytes`, read from their first bytes; `None` when they
    /// are none of these formats.
    ///
    /// ```
    /// use atelier_core::ImageKind;
    ///
    /// assert_eq!(ImageKind::of(b"\x89PNG\r\n\x1a\n..."), Some(ImageKind::Png));
    /// assert_eq!(ImageKind::of(b"plain text"), None);
    /// ```
    pub fn of(bytes: &[u8]) -> Option<Self> {
        if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            Some(Self::Png)
        } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
            Some(Self::Jpeg)
        } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
            Some(Self::Gif)
        } else if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
            Some(Self::Webp)
        } else {
            None
        }
    }
}

/// The width and height of an image, in pixels, read from its header
/// without decoding it: what the apps need to frame a cover. `None` when
/// the header can't be read.
///
/// ```
/// let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
/// png.extend_from_slice(&1500u32.to_be_bytes());
/// png.extend_from_slice(&600u32.to_be_bytes());
/// assert_eq!(atelier_core::image_size(&png), Some((1500, 600)));
/// ```
pub fn image_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let size = match ImageKind::of(bytes)? {
        ImageKind::Png if bytes.get(12..16)? == b"IHDR" => (
            big_endian(bytes.get(16..20)?),
            big_endian(bytes.get(20..24)?),
        ),
        ImageKind::Png => return None,
        ImageKind::Gif => (
            u32::from(u16::from_le_bytes(bytes.get(6..8)?.try_into().ok()?)),
            u32::from(u16::from_le_bytes(bytes.get(8..10)?.try_into().ok()?)),
        ),
        ImageKind::Jpeg => jpeg_size(bytes)?,
        ImageKind::Webp => webp_size(bytes)?,
    };
    (size.0 > 0 && size.1 > 0).then_some(size)
}

/// A number written on 4 bytes, most significant first.
fn big_endian(bytes: &[u8]) -> u32 {
    bytes
        .iter()
        .fold(0, |number, &byte| number << 8 | u32::from(byte))
}

/// A number written on several bytes, least significant first.
fn little_endian(bytes: &[u8]) -> u32 {
    bytes
        .iter()
        .rev()
        .fold(0, |number, &byte| number << 8 | u32::from(byte))
}

/// A JPEG's size, read from its "start of frame" segment: the segments
/// before it are skipped by their length.
fn jpeg_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut position = 2;
    loop {
        if *bytes.get(position)? != 0xff {
            return None;
        }
        let marker = *bytes.get(position + 1)?;
        let length = big_endian(bytes.get(position + 2..position + 4)?) as usize;
        // Start of frame markers, except the ones that are other tables.
        let is_frame = (0xc0..=0xcf).contains(&marker) && ![0xc4, 0xc8, 0xcc].contains(&marker);
        if is_frame {
            let height = big_endian(bytes.get(position + 5..position + 7)?);
            let width = big_endian(bytes.get(position + 7..position + 9)?);
            return Some((width, height));
        }
        position += 2 + length;
    }
}

/// A WebP's size, from its lossy (`VP8 `), lossless (`VP8L`) or extended
/// (`VP8X`) header.
fn webp_size(bytes: &[u8]) -> Option<(u32, u32)> {
    match bytes.get(12..16)? {
        b"VP8 " => Some((
            little_endian(bytes.get(26..28)?) & 0x3fff,
            little_endian(bytes.get(28..30)?) & 0x3fff,
        )),
        b"VP8L" => {
            let bits = little_endian(bytes.get(21..25)?);
            Some(((bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1))
        }
        b"VP8X" => Some((
            little_endian(bytes.get(24..27)?) + 1,
            little_endian(bytes.get(27..30)?) + 1,
        )),
        _ => None,
    }
}

/// Why an image or a file was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AssetError {
    /// The file is not a PNG, JPEG, GIF or WebP image.
    NotAnImage,
    /// The file is larger than allowed ([`MAX_IMAGE_BYTES`] for an image,
    /// [`MAX_FILE_BYTES`] for a file).
    TooLarge {
        /// Its size, in bytes.
        size: usize,
        /// The largest size allowed, in bytes.
        limit: usize,
    },
    /// The workspace couldn't write it to the disk (see
    /// [`StoreError`](super::StoreError)), whose message this is.
    NotSaved(String),
    /// The workspace is read-only ([`Workspace::is_read_only`]).
    ReadOnly,
}

impl fmt::Display for AssetError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AssetError::NotAnImage => {
                write!(formatter, "the file is not a PNG, JPEG, GIF or WebP image")
            }
            AssetError::TooLarge { size, limit } => write!(
                formatter,
                "the file is {} MB, more than the {} MB allowed",
                size.div_ceil(1024 * 1024),
                limit / (1024 * 1024)
            ),
            AssetError::NotSaved(reason) => {
                write!(formatter, "the workspace couldn't save it: {reason}")
            }
            AssetError::ReadOnly => write!(formatter, "the workspace is read-only"),
        }
    }
}

impl std::error::Error for AssetError {}

impl Workspace {
    /// Adds an image to the workspace and returns its id. It is saved with
    /// the next [`Workspace::save_changes`].
    pub fn add_image(&mut self, bytes: Vec<u8>) -> Result<AssetId, AssetError> {
        if self.is_read_only() {
            return Err(AssetError::ReadOnly);
        }
        if bytes.len() > MAX_IMAGE_BYTES {
            return Err(AssetError::TooLarge {
                size: bytes.len(),
                limit: MAX_IMAGE_BYTES,
            });
        }
        if ImageKind::of(&bytes).is_none() {
            return Err(AssetError::NotAnImage);
        }
        Ok(self.keep_new_asset(bytes))
    }

    /// Adds a file of any kind to the workspace (for a file block) and
    /// returns its id. It is saved with the next
    /// [`Workspace::save_changes`]. Refused past [`MAX_FILE_BYTES`].
    pub fn add_file(&mut self, bytes: Vec<u8>) -> Result<AssetId, AssetError> {
        if self.is_read_only() {
            return Err(AssetError::ReadOnly);
        }
        if bytes.len() > MAX_FILE_BYTES {
            return Err(AssetError::TooLarge {
                size: bytes.len(),
                limit: MAX_FILE_BYTES,
            });
        }
        Ok(self.keep_new_asset(bytes))
    }

    /// Adds an image like [`Workspace::add_image`], but writes it to the
    /// store at once instead of keeping it in memory until the next save:
    /// an import adds many files, which must not all sit in memory. If the
    /// import stops before a page uses it, the tidying when the app quits
    /// deletes it (ADR 0022).
    pub(crate) fn save_image_now(&mut self, bytes: Vec<u8>) -> Result<AssetId, AssetError> {
        if bytes.len() > MAX_IMAGE_BYTES {
            return Err(AssetError::TooLarge {
                size: bytes.len(),
                limit: MAX_IMAGE_BYTES,
            });
        }
        if ImageKind::of(&bytes).is_none() {
            return Err(AssetError::NotAnImage);
        }
        self.save_asset_now(&bytes)
    }

    /// Adds a file like [`Workspace::add_file`], but writes it to the store
    /// at once (see [`Workspace::save_image_now`]).
    pub(crate) fn save_file_now(&mut self, bytes: Vec<u8>) -> Result<AssetId, AssetError> {
        if bytes.len() > MAX_FILE_BYTES {
            return Err(AssetError::TooLarge {
                size: bytes.len(),
                limit: MAX_FILE_BYTES,
            });
        }
        self.save_asset_now(&bytes)
    }

    /// Writes a new asset to the store, alone, and returns its id. Its
    /// bytes are read back from the store when needed.
    fn save_asset_now(&mut self, bytes: &[u8]) -> Result<AssetId, AssetError> {
        let asset_id = AssetId::new();
        let changes = super::StoreChanges {
            saved_assets: vec![(asset_id, bytes)],
            ..Default::default()
        };
        self.store
            .save_changes(&changes)
            .map_err(|error| AssetError::NotSaved(error.to_string()))?;
        self.revision += 1;
        Ok(asset_id)
    }

    /// Keeps the bytes of a new asset in memory until they are saved, and
    /// returns its id.
    fn keep_new_asset(&mut self, bytes: Vec<u8>) -> AssetId {
        let asset_id = AssetId::new();
        self.loaded_assets.insert(asset_id, Arc::from(bytes));
        self.unsaved_assets.insert(asset_id);
        self.revision += 1;
        asset_id
    }

    /// The bytes of an asset: in memory if it isn't saved yet, otherwise
    /// read from the store (not kept: the caller keeps what it needs).
    /// `None` when there is no such asset or it can't be read (the error is
    /// kept for [`Workspace::take_load_errors`]).
    pub fn asset(&mut self, asset_id: AssetId) -> Option<Arc<[u8]>> {
        if let Some(bytes) = self.loaded_assets.get(&asset_id) {
            return Some(bytes.clone());
        }
        match self.store.load_asset(asset_id) {
            Ok(Some(bytes)) => Some(Arc::from(bytes)),
            Ok(None) => None,
            Err(error) => {
                self.load_errors.push(error);
                None
            }
        }
    }

    /// An asset to read later, on another thread: reading a saved photo
    /// takes about 20 ms, too long for the interface's thread. Instant: it
    /// reads nothing yet, unless the store can't be read from another thread
    /// (a database in memory), then it reads the asset now, as
    /// [`Workspace::asset`] does.
    pub fn pending_asset(&mut self, asset_id: AssetId) -> PendingAsset {
        let source = if let Some(bytes) = self.loaded_assets.get(&asset_id) {
            PendingSource::InMemory(bytes.clone())
        } else if let Some(reader) = self.store.asset_reader() {
            PendingSource::Stored(reader)
        } else {
            match self.asset(asset_id) {
                Some(bytes) => PendingSource::InMemory(bytes),
                None => PendingSource::Missing,
            }
        };
        PendingAsset { asset_id, source }
    }

    /// Deletes the saved images and files no document uses any more (as its
    /// cover, or in an image or file block, in the tree or in the trash),
    /// and returns how many went. Does nothing while
    /// something can be undone or isn't saved: undo could bring an image
    /// back. The apps don't call it: [`Workspace::close`] does this work
    /// when the app quits.
    pub fn remove_unused_images(&mut self) -> Result<usize, StoreError> {
        if self.is_read_only() {
            return Err(StoreError::ReadOnly);
        }
        if self.history.can_undo() || self.history.can_redo() || self.has_unsaved_changes() {
            return Ok(0);
        }
        let used = self.used_assets();
        self.store.remove_assets_except(&used)
    }

    /// Closes the workspace when the app quits: saves what isn't saved yet,
    /// then, for at most `time_limit`, deletes the images and files no
    /// document uses any more and gives their space back to the disk (the
    /// rest waits for the next closing). Opening a workspace then has
    /// nothing to tidy up, so it stays instant.
    ///
    /// It takes the workspace itself: the undo history goes with it, so
    /// nothing can bring a deleted image back.
    ///
    /// Never loses a change: if saving fails (a full disk…), the workspace
    /// is given back in [`CloseError::NotSaved`], with its changes, so the
    /// app can try again or tell the user. If saving works but tidying up
    /// fails, nothing is lost either ([`CloseError::NotTidiedUp`]): what
    /// was done stays done, the rest waits for the next closing.
    ///
    /// A read-only workspace has nothing to save and is not tidied up:
    /// nothing is written.
    pub fn close(mut self, time_limit: Duration) -> Result<TidyUp, CloseError> {
        if self.is_read_only() {
            return Ok(TidyUp {
                removed_assets: 0,
                finished: true,
            });
        }
        let deadline = Instant::now() + time_limit;
        if let Err(error) = self.save_changes() {
            return Err(CloseError::NotSaved {
                workspace: Box::new(self),
                error,
            });
        }
        let used = self.used_assets();
        self.store
            .tidy_up(&used, deadline)
            .map_err(CloseError::NotTidiedUp)
    }

    /// The assets some document uses: its cover, its image and file
    /// blocks, in the tree or in the trash.
    pub(super) fn used_assets(&self) -> Vec<AssetId> {
        self.index
            .values()
            .flat_map(|info| {
                info.cover
                    .into_iter()
                    .chain(info.block_assets.iter().copied())
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::page::PageCover;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n rest of the image";

    #[test]
    fn the_four_formats_are_recognized() {
        assert_eq!(ImageKind::of(PNG), Some(ImageKind::Png));
        assert_eq!(
            ImageKind::of(&[0xff, 0xd8, 0xff, 0xe0]),
            Some(ImageKind::Jpeg)
        );
        assert_eq!(ImageKind::of(b"GIF89a..."), Some(ImageKind::Gif));
        assert_eq!(
            ImageKind::of(b"RIFF\0\0\0\0WEBPVP8 "),
            Some(ImageKind::Webp)
        );
        assert_eq!(ImageKind::of(b"RIFF\0\0\0\0WAVE"), None, "a sound");
        assert_eq!(ImageKind::of(b""), None);
    }

    #[test]
    fn the_size_of_each_format_is_read_from_its_header() {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        png.extend_from_slice(&[0, 0, 5, 220, 0, 0, 2, 88]);
        assert_eq!(image_size(&png), Some((1500, 600)));

        let gif = b"GIF89a\xdc\x05\x58\x02";
        assert_eq!(image_size(gif), Some((1500, 600)));

        // An APP0 segment of 16 bytes, then the frame: height 600, width 1500.
        let mut jpeg = vec![0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10];
        jpeg.extend_from_slice(&[0; 14]);
        jpeg.extend_from_slice(&[0xff, 0xc0, 0x00, 0x11, 0x08, 0x02, 0x58, 0x05, 0xdc]);
        assert_eq!(image_size(&jpeg), Some((1500, 600)));

        let mut extended_webp = b"RIFF\0\0\0\0WEBPVP8X".to_vec();
        extended_webp.extend_from_slice(&[0; 8]);
        extended_webp.extend_from_slice(&[0xdb, 0x05, 0x00, 0x57, 0x02, 0x00]);
        assert_eq!(image_size(&extended_webp), Some((1500, 600)));

        assert_eq!(image_size(PNG), None, "a header cut short");
        assert_eq!(image_size(b"hello"), None);
    }

    #[test]
    fn an_asset_is_read_on_another_thread_saved_or_not() {
        let mut workspace = Workspace::new();
        let unsaved = workspace.add_image(PNG.to_vec()).unwrap();
        let pending = workspace.pending_asset(unsaved);
        let read = std::thread::spawn(move || pending.read()).join().unwrap();
        assert_eq!(read.unwrap().as_deref(), Some(PNG));

        workspace.save_changes().unwrap();
        assert!(workspace.loaded_assets.is_empty());
        let pending = workspace.pending_asset(unsaved);
        let read = std::thread::spawn(move || pending.read()).join().unwrap();
        assert_eq!(read.unwrap().as_deref(), Some(PNG), "read from the store");

        let unknown = workspace.pending_asset(AssetId::new());
        assert_eq!(unknown.read().unwrap(), None);
    }

    #[test]
    fn an_image_is_kept_and_saved() {
        let mut workspace = Workspace::new();
        let asset_id = workspace.add_image(PNG.to_vec()).unwrap();
        assert_eq!(workspace.asset(asset_id).as_deref(), Some(PNG));
        assert!(workspace.has_unsaved_changes());
        workspace.save_changes().unwrap();
        assert!(!workspace.has_unsaved_changes());
        assert_eq!(workspace.asset(asset_id).as_deref(), Some(PNG));
    }

    #[test]
    fn other_files_and_huge_images_are_refused() {
        let mut workspace = Workspace::new();
        assert_eq!(
            workspace.add_image(b"hello".to_vec()),
            Err(AssetError::NotAnImage)
        );
        let mut huge = PNG.to_vec();
        huge.resize(MAX_IMAGE_BYTES + 1, 0);
        assert_eq!(
            workspace.add_image(huge),
            Err(AssetError::TooLarge {
                size: MAX_IMAGE_BYTES + 1,
                limit: MAX_IMAGE_BYTES,
            })
        );
        assert!(!workspace.has_unsaved_changes());
    }

    #[test]
    fn a_saved_image_is_read_again_from_the_store_and_not_kept() {
        let mut workspace = Workspace::new();
        let asset_id = workspace.add_image(PNG.to_vec()).unwrap();
        assert!(workspace.loaded_assets.contains_key(&asset_id));
        workspace.save_changes().unwrap();
        assert!(
            workspace.loaded_assets.is_empty(),
            "nothing kept after saving"
        );
        assert_eq!(workspace.asset(asset_id).as_deref(), Some(PNG));
        assert!(workspace.loaded_assets.is_empty(), "nor after reading it");
    }

    #[test]
    fn images_no_page_uses_are_removed_when_nothing_can_be_undone() {
        let mut workspace = Workspace::new();
        let page = workspace.create_page("Trip");
        let caret = crate::workspace::PageCaret {
            page,
            caret: crate::caret::Caret::new(0, 0),
        };
        let used = workspace.add_image(PNG.to_vec()).unwrap();
        let replaced = workspace.add_image(PNG.to_vec()).unwrap();
        workspace.start_undo_step(caret, crate::workspace::EditKind::Other);
        workspace.edit_page(page, |page| {
            page.cover = Some(PageCover::centered(replaced))
        });
        workspace.start_undo_step(caret, crate::workspace::EditKind::Other);
        workspace.edit_page(page, |page| page.cover = Some(PageCover::centered(used)));
        workspace.save_changes().unwrap();
        assert_eq!(
            workspace.remove_unused_images(),
            Ok(0),
            "undo could bring it back"
        );

        workspace.history = Default::default();
        assert_eq!(workspace.remove_unused_images(), Ok(1));
        assert!(workspace.asset(used).is_some());
        assert!(workspace.asset(replaced).is_none());
    }

    #[test]
    fn a_page_points_to_its_cover_and_undo_takes_it_away() {
        let mut workspace = Workspace::new();
        let page = workspace.create_page("Trip");
        let caret = crate::workspace::PageCaret {
            page,
            caret: crate::caret::Caret::new(0, 0),
        };
        let image = workspace.add_image(PNG.to_vec()).unwrap();
        workspace.start_undo_step(caret, crate::workspace::EditKind::Other);
        workspace.edit_page(page, |page| page.cover = Some(PageCover::centered(image)));
        assert_eq!(
            workspace.page(page).unwrap().cover.unwrap().image(),
            Some(image)
        );
        workspace.undo(caret);
        assert_eq!(workspace.page(page).unwrap().cover, None);
        assert!(workspace.asset(image).is_some(), "the image itself stays");
    }

    #[test]
    fn an_image_shown_in_a_block_is_kept_until_its_block_goes() {
        let mut workspace = Workspace::new();
        let page = workspace.create_page("Trip");
        let photo = workspace.add_image(PNG.to_vec()).unwrap();
        workspace.edit_page(page, |page| page.place_image_block(0, photo));
        workspace.save_changes().unwrap();
        workspace.history = Default::default();
        assert_eq!(workspace.remove_unused_images(), Ok(0));
        assert!(workspace.asset(photo).is_some());
        assert_eq!(workspace.info(page).unwrap().block_assets, [photo]);

        workspace.edit_page(page, |page| {
            page.blocks
                .retain(|block| !matches!(block.kind, crate::block::BlockKind::Image { .. }))
        });
        workspace.save_changes().unwrap();
        workspace.history = Default::default();
        assert_eq!(workspace.remove_unused_images(), Ok(1));
        assert!(workspace.asset(photo).is_none());
    }

    #[test]
    fn the_copies_of_a_linked_image_are_kept_until_its_block_goes() {
        let mut workspace = Workspace::new();
        let page = workspace.create_page("Trip");
        let [light, original] = [
            workspace.add_image(PNG.to_vec()).unwrap(),
            workspace.add_image(PNG.to_vec()).unwrap(),
        ];
        workspace.edit_page(page, |page| {
            let index = page
                .place_linked_image_block(0, "https://example.com/cat.jpg")
                .unwrap();
            page.set_linked_image_preview(index, light);
            page.set_linked_image_full(index, Some(original));
        });
        workspace.save_changes().unwrap();
        workspace.history = Default::default();
        assert_eq!(workspace.remove_unused_images(), Ok(0));
        assert_eq!(
            workspace.info(page).unwrap().block_assets,
            [light, original]
        );

        // Forgetting the full-size copy frees it, and only it.
        workspace.edit_page(page, |page| {
            let index = page
                .blocks
                .iter()
                .position(|block| block.kind.holds_address())
                .unwrap();
            page.set_linked_image_full(index, None);
        });
        workspace.save_changes().unwrap();
        workspace.history = Default::default();
        assert_eq!(workspace.remove_unused_images(), Ok(1));
        assert!(workspace.asset(light).is_some());
        assert!(workspace.asset(original).is_none());
    }

    #[test]
    fn any_file_is_accepted_up_to_its_limit_and_kept_while_a_block_shows_it() {
        let mut workspace = Workspace::new();
        let page = workspace.create_page("Trip");
        let ticket = workspace.add_file(b"%PDF-1.7 a ticket".to_vec()).unwrap();
        assert_eq!(
            workspace.add_file(vec![0; MAX_FILE_BYTES + 1]),
            Err(AssetError::TooLarge {
                size: MAX_FILE_BYTES + 1,
                limit: MAX_FILE_BYTES,
            })
        );
        workspace.edit_page(page, |page| {
            page.place_file_block(0, ticket, 17, "Ticket.pdf")
        });
        workspace.save_changes().unwrap();
        workspace.history = Default::default();
        assert_eq!(workspace.remove_unused_images(), Ok(0));
        assert_eq!(
            workspace.asset(ticket).as_deref(),
            Some(&b"%PDF-1.7 a ticket"[..])
        );
    }

    #[test]
    fn a_deleted_file_block_frees_its_file() {
        let mut workspace = Workspace::new();
        let page = workspace.create_page("Trip");
        let archive = workspace.add_file(b"PK archive".to_vec()).unwrap();
        let ticket = workspace.add_file(b"%PDF ticket".to_vec()).unwrap();
        workspace.edit_page(page, |page| {
            page.place_file_block(0, archive, 10, "Photos.zip");
            page.place_file_block(1, ticket, 11, "Ticket.pdf");
        });
        workspace.save_changes().unwrap();
        workspace.edit_page(page, |page| {
            page.blocks.retain(|block| {
                !matches!(block.kind, crate::block::BlockKind::File { file, .. } if file == archive)
            })
        });
        workspace.save_changes().unwrap();
        workspace.history = Default::default();
        assert_eq!(workspace.remove_unused_images(), Ok(1));
        assert!(workspace.asset(archive).is_none());
        assert!(workspace.asset(ticket).is_some(), "still shown in a block");
    }

    #[test]
    fn files_of_trashed_pages_stay_until_the_trash_is_emptied() {
        let mut workspace = Workspace::new();
        let trip = workspace.create_page("Trip");
        let day_one = workspace.create_sub_page(trip, 1, "Day one").unwrap();
        let cover = workspace.add_image(PNG.to_vec()).unwrap();
        let photo = workspace.add_image(PNG.to_vec()).unwrap();
        let archive = workspace.add_file(b"PK archive".to_vec()).unwrap();
        workspace.edit_page(trip, |page| page.cover = Some(PageCover::centered(cover)));
        workspace.edit_page(day_one, |page| {
            page.place_image_block(0, photo);
            page.place_file_block(1, archive, 10, "Photos.zip");
        });
        workspace.move_to_trash(trip).unwrap();
        workspace.save_changes().unwrap();
        workspace.history = Default::default();
        assert_eq!(
            workspace.remove_unused_images(),
            Ok(0),
            "the trash can still bring them back"
        );

        workspace.empty_trash();
        workspace.save_changes().unwrap();
        workspace.history = Default::default();
        assert_eq!(workspace.remove_unused_images(), Ok(3));
        for asset in [cover, photo, archive] {
            assert!(workspace.asset(asset).is_none());
        }
    }

    #[test]
    fn an_image_replaced_by_a_pattern_is_no_longer_used() {
        let mut workspace = Workspace::new();
        let page = workspace.create_page("Notes");
        let image = workspace.add_image(PNG.to_vec()).unwrap();
        workspace.edit_page(page, |page| page.cover = Some(PageCover::centered(image)));
        workspace.edit_page(page, |page| {
            page.cover = Some(PageCover::Pattern(crate::page::CoverPattern::GraphPaper))
        });
        workspace.save_changes().unwrap();
        workspace.history = Default::default();
        assert_eq!(workspace.remove_unused_images(), Ok(1));
        assert!(workspace.asset(image).is_none());
    }
}
