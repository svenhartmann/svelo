//! The readers of the later reader tickets (10-15, 20) by file extension. Each runs after
//! the readers `Scan::file` already has for the extension; all are stubs until their ticket.
use super::access::Accesses;
use super::sql_ddl::{Dialect, Mention, Note};
use super::{access_gophp, access_script, declared, django, gorm, liquibase, php, ruby};

/// Number of extension classes; each has its own file budget per service.
pub(super) const CLASSES: usize = 8;

/// The budget class of a file extension: 0 the sources read before the reader tickets
/// (cs, java, kt, py, ts, sql), 1 script (js, mjs, jsx, tsx), 2 go, 3 php, 4 rb,
/// 5 rs and prisma, 6 xml, 7 yaml, yml and json. No class takes budget from another.
pub(super) fn class(ext: &str) -> usize {
    match ext {
        "js" | "mjs" | "jsx" | "tsx" => 1,
        "go" => 2,
        "php" => 3,
        "rb" => 4,
        "rs" | "prisma" => 5,
        "xml" => 6,
        "yaml" | "yml" | "json" => 7,
        _ => 0,
    }
}

/// The one diagnostic of a service whose class has reached `MAX_FILES`.
pub(super) fn limit_message(class: usize, service: &str, max: usize) -> String {
    match class {
        0 => format!(
            "Table scan of the service stopped after {max} files; tables in later files are unknown."
        ),
        6 => format!(
            "Service {service} has more than {max} XML files; later ones are not checked for MyBatis mappers."
        ),
        7 => format!(
            "Service {service} has more than {max} YAML and JSON files; later ones are not checked for changelogs."
        ),
        _ => {
            let name = [
                "",
                "JavaScript and TypeScript",
                "Go",
                "PHP",
                "Ruby",
                "Rust and Prisma",
            ][class];
            format!("Service {service} has more than {max} {name} files; later ones are not read.")
        }
    }
}

pub(super) fn more(
    file: &str,
    text: &str,
    dialect: Dialect,
    found: &mut Vec<Mention>,
    accesses: &mut Accesses,
    notes: &mut Vec<(String, Note)>,
) {
    match file.rsplit('.').next().unwrap_or("") {
        "py" => {
            django::read(file, text, found, notes);
            access_script::read(file, text, dialect, accesses, notes);
        }
        "ts" | "tsx" | "js" | "jsx" | "mjs" => {
            access_script::read(file, text, dialect, accesses, notes)
        }
        "go" => {
            gorm::read(file, text, found, notes);
            access_gophp::read(file, text, dialect, accesses, notes);
        }
        "php" => {
            php::read(file, text, found, notes);
            access_gophp::read(file, text, dialect, accesses, notes);
        }
        "rb" => ruby::read(file, text, found, notes),
        "rs" | "prisma" => declared::read(file, text, found, notes),
        "yaml" | "yml" | "json" | "xml" => liquibase::read(file, text, found, notes),
        _ => {}
    }
}

/// Runs `f` on a thread with a 64 MiB stack and returns its result; a failed spawn runs it
/// here, a panic goes on to the caller. sqlparser nodes are dropped, cloned and rendered
/// recursively, so their depth (≤ 20 000 tokens, `MAX_VIEW_TOKENS`) must fit the stack: 4 MiB
/// was the smallest that survived the worst probes. One thread per scan, not per file (a
/// thread per file cost about 15 % on 2 000 tiny files).
pub(super) fn on_big_stack<T: Send>(f: impl FnOnce() -> T + Send) -> T {
    let mut f = Some(f);
    let spawned = std::thread::scope(|s| {
        let job = std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn_scoped(s, || (f.take().unwrap())());
        job.map(|j| j.join())
    });
    match spawned {
        Ok(Ok(value)) => value,
        Ok(Err(panic)) => std::panic::resume_unwind(panic),
        Err(_) => (f.take().expect("not started"))(),
    }
}
