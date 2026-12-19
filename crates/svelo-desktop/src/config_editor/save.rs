//! Saving: validate, refuse when the file changed on disk, then replace
//! it atomically (temporary file in the same directory, then rename).
//!
//! No `.bak` copy: `svelo.toml` is project content under version
//! control, the rename never leaves a half-written file, and an invalid
//! configuration is never written. (`desktop.toml` keeps a `.bak` only
//! of a file it could not read, which cannot happen here: an unreadable
//! file does not load into the editor.)

use std::cell::RefCell;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use super::document::ConfigEditor;
use super::error::{FieldError, SaveError};
use crate::documents::{self, DocId};

impl ConfigEditor {
    /// Write the edited text to [`ConfigEditor::path`], creating
    /// `.svelo/` when needed. Returns the written file.
    pub fn save(&mut self) -> Result<PathBuf, SaveError> {
        let text = self.text();
        self.validate().map_err(SaveError::Invalid)?;
        let on_disk = match fs::read_to_string(self.path()) {
            Ok(text) => Some(text),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(SaveError::Io(format!("{}: {e}", self.path().display()))),
        };
        if on_disk != self.disk {
            return Err(SaveError::ChangedOnDisk);
        }
        write_atomic(self.path(), text.as_bytes())
            .map_err(|e| SaveError::Io(format!("{}: {e}", self.path().display())))?;
        self.disk = Some(text);
        Ok(self.path().to_path_buf())
    }
}

/// Replace `path` with `bytes` so readers see the old or the new file,
/// never a part: a new temporary file in the same directory, synced, then
/// renamed over it; removed again on failure. Keeps the permissions of an
/// existing file and creates missing directories. Used for
/// `svelo.toml`, `desktop.toml` and exports.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("no parent directory"))?;
    fs::create_dir_all(dir)?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    let result = publish(&tmp, path, bytes);
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

fn publish(tmp: &Path, path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(tmp)?;
    if let Ok(metadata) = fs::metadata(path) {
        file.set_permissions(metadata.permissions())?;
    }
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(tmp, path)
}

/// The part of a document the configuration editor owns
/// (`documents::mark_dirty`).
pub const PART: &str = "config";

/// Connect `editor` to document `doc`: every edit marks its [`PART`]
/// dirty (or clean when the text is back to the file), and
/// `documents::save(doc)` saves through the editor. A Save button in the
/// view should call `documents::save_part(doc, PART)`, so the part is
/// marked clean in one place. While `input` holds an error (text the
/// view could not apply), saving refuses and writes nothing.
pub fn bind(doc: DocId, editor: &Rc<RefCell<ConfigEditor>>, input: &InputError) {
    editor.borrow_mut().on_change(move |dirty, what| {
        if dirty {
            documents::mark_dirty(doc, PART, what);
        } else {
            documents::mark_clean(doc, PART);
        }
    });
    documents::set_save_hook(doc, PART, save_hook(Rc::clone(editor), Rc::clone(input)));
}

/// Input the view holds that is no value yet, shared with the save hook.
pub type InputError = Rc<RefCell<Option<FieldError>>>;

/// The hook `documents::set_save_hook` takes.
pub fn save_hook(
    editor: Rc<RefCell<ConfigEditor>>,
    input: InputError,
) -> impl FnMut() -> Result<(), String> {
    move || {
        if let Some(e) = input.borrow().clone() {
            return Err(SaveError::Invalid(e).to_string());
        }
        editor
            .borrow_mut()
            .save()
            .map(drop)
            .map_err(|e| e.to_string())
    }
}
