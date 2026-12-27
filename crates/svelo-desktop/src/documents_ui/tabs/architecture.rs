//! Architecture, calls, start, quality and security tabs wired and shown on
//! demand by `documents_ui::tabs`.

use crate::architecture_ui;
use crate::calls_ui;
use crate::context::Loaded;
use crate::quality_ui;
use crate::security_ui;
use crate::start_ui;
use crate::ui::AppWindow;

pub(super) fn wire(ui: &AppWindow) {
    start_ui::wire(ui);
    architecture_ui::wire(ui);
    calls_ui::wire(ui);
    quality_ui::wire(ui);
    security_ui::wire(ui);
}

pub(super) fn show(ui: &AppWindow, data: &Loaded, kind: &str) -> bool {
    match kind {
        "start" => start_ui::show(ui, data),
        "architecture" => architecture_ui::show(ui, data),
        "calls" => calls_ui::show(ui, data),
        "quality" => quality_ui::show(ui, data),
        "security" => security_ui::show(ui, data),
        _ => return false,
    }
    true
}
