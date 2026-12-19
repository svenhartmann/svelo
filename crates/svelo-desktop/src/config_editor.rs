//! UI-free core of the `svelo.toml` editor (ADR 0002 decision 8).
//!
//! * [`catalogue`]: every field with path, kind, group and description.
//! * [`ConfigEditor`]: the project's file as a `toml_edit` document;
//!   [`ConfigEditor::fields`] and [`ConfigEditor::entries`] give each
//!   value with its [`Provenance`]; `set`/`unset` and the entry edits keep
//!   comments, formatting and unknown keys.
//! * [`ConfigEditor::validate`]: the engine's own checks, errors by path.
//! * [`preview::run`]: `svelo check` with the saved and the edited
//!   configuration, on a worker thread.
//! * [`ConfigEditor::save`] and [`bind`]: atomic save and the document's
//!   dirty/save hooks.
//!
//! The Settings view (`settings_view_ui`) shows it.

pub mod catalogue;
mod defaults;
mod document;
mod error;
pub mod preview;
mod provenance;
mod save;
mod string_map;
#[cfg(test)]
pub(crate) mod tests;
mod toml_path;
mod validate;
mod value;

pub use {
    catalogue::{FIELDS, Field, Group, Kind},
    document::ConfigEditor,
    error::{FieldError, SaveError},
    provenance::{EntryState, FieldState, Provenance},
    save::{InputError, PART, bind, write_atomic},
    value::FieldValue,
};
// The Settings view's tests build preview results.
#[cfg(test)]
pub use preview::{CheckSummary, Preview};
