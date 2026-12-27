//! System, flow and data tabs (Services, Runtime, Access, Screens, Domain,
//! Database, Elasticsearch) wired and shown on demand by `documents_ui::tabs`.

use crate::access_ui;
use crate::context::Loaded;
use crate::db_ui;
use crate::domain_ui;
use crate::es_ui;
use crate::runtime_ui;
use crate::screens_ui;
use crate::services_ui;
use crate::ui::AppWindow;

pub(super) fn wire(ui: &AppWindow) {
    services_ui::wire(ui);
    runtime_ui::wire(ui);
    access_ui::wire(ui);
    screens_ui::wire(ui);
    domain_ui::wire(ui);
    es_ui::wire(ui);
    db_ui::wire(ui);
}

pub(super) fn show(ui: &AppWindow, data: &Loaded, kind: &str) {
    match kind {
        "services" => services_ui::show(ui, data),
        "runtime" => runtime_ui::show(ui, data),
        "access" => access_ui::show(ui, data),
        "screens" => screens_ui::show(ui, data),
        "domain" => domain_ui::show(ui, data),
        "database" | "elasticsearch" => {
            es_ui::show(ui, data);
            db_ui::show(ui, data);
        }
        _ => {}
    }
}
