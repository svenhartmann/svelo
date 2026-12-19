//! The Database tab in the software renderer, and its German texts.

use std::rc::Rc;

use slint::platform::software_renderer::{
    MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType,
};
use slint::{ComponentHandle, ModelRc, PhysicalSize, VecModel};

slint::slint! {
    import { DbView, DatabaseData, DbModel, DbEngine, DbRow, DbRel } from "../svelo-desktop-ui/ui/db_view.slint";
    import { EsClassData, EsClassModel } from "../svelo-desktop-ui/ui/es_class.slint";
    export { DatabaseData, DbModel, DbEngine, DbRow, DbRel, EsClassData, EsClassModel }
    export component Page inherits Window {
        out property <bool> listed: view.listed;
        view := DbView {}
    }
}

const W: usize = 600;
const H: usize = 400;

struct Pixels(Rc<MinimalSoftwareWindow>);

impl slint::platform::Platform for Pixels {
    fn create_window_adapter(
        &self,
    ) -> Result<Rc<dyn slint::platform::WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }
}

fn window() -> Rc<MinimalSoftwareWindow> {
    sized(W)
}

fn sized(width: usize) -> Rc<MinimalSoftwareWindow> {
    sized_h(width, H)
}

fn sized_h(width: usize, height: usize) -> Rc<MinimalSoftwareWindow> {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    window.set_size(PhysicalSize::new(width as u32, height as u32));
    slint::platform::set_platform(Box::new(Pixels(window.clone()))).expect("platform");
    window
}

fn frame(window: &MinimalSoftwareWindow) -> Vec<(u8, u8, u8, u8)> {
    frame_w(window, W)
}

fn frame_w(window: &MinimalSoftwareWindow, width: usize) -> Vec<(u8, u8, u8, u8)> {
    frame_wh(window, width, H)
}

fn frame_wh(window: &MinimalSoftwareWindow, width: usize, height: usize) -> Vec<(u8, u8, u8, u8)> {
    let mut buf = vec![PremultipliedRgbaColor::default(); width * height];
    window.request_redraw();
    window.draw_if_needed(|r| {
        r.render(&mut buf, width);
    });
    buf.iter()
        .map(|p| (p.red, p.green, p.blue, p.alpha))
        .collect()
}

fn engine(name: &str, count: i32) -> DbEngine {
    DbEngine {
        name: name.into(),
        count,
        orphan: false,
    }
}

fn model(active: i32, es: bool, rows: Vec<DbRow>) -> DbModel {
    DbModel {
        state: 1,
        engines: ModelRc::new(VecModel::from(vec![
            engine("elasticsearch", 3),
            engine("postgresql", 1),
            engine("redis", 1),
        ])),
        active,
        es,
        relational: false,
        rel: ModelRc::default(),
        more: 0,
        problem: "".into(),
        rows: ModelRc::new(VecModel::from(rows)),
    }
}

fn redis() -> Vec<DbRow> {
    vec![DbRow {
        id: "cache".into(),
        endpoint: "cache:6379".into(),
        services: "orders, billing".into(),
        database: "0".into(),
    }]
}

#[test]
fn db_texts_are_translated() {
    let slint = include_str!("../../../svelo-desktop-ui/ui/db_view.slint");
    let texts: Vec<&str> = slint
        .split("@tr(\"")
        .skip(1)
        .filter_map(|rest| rest.split('"').next())
        .collect();
    assert!(
        texts.len() >= 9 && texts.contains(&"Database name"),
        "the view has translatable texts"
    );
    let po = crate::tab_support::texts_check::po_de();
    let missing: Vec<_> = texts
        .iter()
        .filter(|t| po.get(**t).is_none_or(|g| g.is_empty()))
        .collect();
    assert!(missing.is_empty(), "no German text for {missing:?}");
}

#[test]
fn sub_items_and_the_list_appear_and_elasticsearch_shows_its_graph() {
    let window = window();
    let page = Page::new().expect("component");
    page.show().expect("shown");
    let data = page.global::<DatabaseData>();
    data.set_model(DbModel {
        state: 1,
        ..Default::default()
    });
    let empty = frame(&window);
    assert!(!page.get_listed(), "no sub-item, no list");
    data.set_model(model(2, false, Vec::new()));
    let strip = frame(&window);
    assert!(page.get_listed());
    assert_ne!(strip, empty, "the sub-items appear");
    data.set_model(model(2, false, redis()));
    assert_ne!(frame(&window), strip, "the list rows appear");
    let es = page.global::<EsClassData>();
    es.set_model(EsClassModel {
        state: 1,
        ..Default::default()
    });
    data.set_model(model(0, true, Vec::new()));
    let graph = frame(&window);
    assert!(!page.get_listed(), "Elasticsearch shows no list");
    assert_ne!(graph, strip, "the Elasticsearch view takes the body");
}

#[test]
fn a_relational_sub_item_shows_its_lines_and_a_problem() {
    let window = window();
    let page = Page::new().expect("component");
    page.show().expect("shown");
    let data = page.global::<DatabaseData>();
    let line = |kind, text: &str, detail: &str| DbRel {
        kind,
        text: text.into(),
        detail: detail.into(),
        file: "orders/Order.java".into(),
        open_file: "orders/Order.java".into(),
        line: 7,
        clickable: kind == 2,
        expandable: false,
        open: false,
        key: "".into(),
        flags: 0,
    };
    let mut m = model(1, false, Vec::new());
    m.relational = true;
    data.set_model(m.clone());
    let strip = frame(&window);
    assert!(!page.get_listed(), "a relational sub-item shows no list");
    m.rel = ModelRc::new(VecModel::from(vec![
        line(0, "pg", ""),
        line(1, "orders", "shop"),
        line(2, "orders", ""),
        line(3, "orders", "billing, orders"),
    ]));
    data.set_model(m.clone());
    let lines = frame(&window);
    assert_ne!(lines, strip, "the lines appear");
    m.problem = "editor: not found".into();
    data.set_model(m);
    assert_ne!(frame(&window), lines, "the problem appears");
}

fn long(kind: i32, text: &str) -> DbRel {
    DbRel {
        kind,
        text: text.into(),
        detail: "a_very_long_column_type_name_without_any_break_points_at_all".into(),
        file: "db/migrations/V1__create_orders_and_everything_else.sql".into(),
        open_file: "db/migrations/V1__create_orders_and_everything_else.sql".into(),
        line: 7,
        clickable: kind == 2 || kind == 10,
        expandable: kind == 2,
        open: false,
        key: "k".into(),
        flags: 3,
    }
}

#[test]
fn table_details_objects_and_more_appear_and_stay_inside_a_narrow_pane() {
    let window = window();
    let page = Page::new().expect("component");
    page.show().expect("shown");
    let data = page.global::<DatabaseData>();
    let mut m = model(1, false, Vec::new());
    m.relational = true;
    let show = |rows: Vec<DbRel>, more: i32| {
        let mut m = m.clone();
        m.rel = ModelRc::new(VecModel::from(rows));
        m.more = more;
        data.set_model(m);
        frame(&window)
    };
    let closed = show(vec![long(2, "orders")], 0);
    let mut open = long(2, "orders");
    open.open = true;
    let detail = vec![open, long(6, "shop"), long(7, "id"), long(8, "customer_id")];
    let opened = show(detail.clone(), 0);
    assert_ne!(opened, closed, "the open detail appears");
    let marks = show(detail.clone(), 0);
    let mut flat = detail.clone();
    flat[2].flags = 0;
    assert_ne!(
        show(flat, 0),
        marks,
        "the primary-key and nullable marks appear"
    );
    let mut objects = detail;
    objects.extend([long(9, "view"), long(10, "v_orders")]);
    let grouped = show(objects.clone(), 0);
    assert_ne!(grouped, opened, "the object group appears");
    assert_ne!(show(objects, 5), grouped, "the Show more button appears");
}

/// The first row of each block of ink: the sub-item tabs, the separator, then the content.
fn ink_starts(f: &[(u8, u8, u8, u8)], width: usize) -> Vec<usize> {
    let bg = f[f.len() - 1];
    let mut starts = Vec::new();
    let mut prev = false;
    for y in 0..H {
        let ink = f[y * width..(y + 1) * width].iter().any(|p| *p != bg);
        if ink && !prev {
            starts.push(y);
        }
        prev = ink;
    }
    starts
}

fn rel_model(rows: Vec<DbRel>) -> DbModel {
    let mut m = model(1, false, Vec::new());
    m.relational = true;
    m.rel = ModelRc::new(VecModel::from(rows));
    m
}

#[test]
fn a_list_sub_item_starts_right_below_the_bar_like_a_relational_one() {
    let window = window();
    let page = Page::new().expect("component");
    page.show().expect("shown");
    let data = page.global::<DatabaseData>();
    // Ink starts at the tallest glyph: both first lines need ascenders, or the font decides
    // ("pg" starts 3 px lower than "cache" in DejaVu).
    data.set_model(rel_model(vec![long(0, "cache")]));
    let rel = ink_starts(&frame(&window), W);
    data.set_model(model(2, false, redis()));
    let list = ink_starts(&frame(&window), W);
    assert!(rel.len() >= 3 && list.len() >= 3, "{rel:?} {list:?}");
    assert!(
        list[2].abs_diff(rel[2]) <= 2,
        "the list starts at {} but a relational one at {}: a blank band",
        list[2],
        rel[2]
    );
}

#[test]
fn long_column_and_object_rows_wrap_inside_the_narrowest_pane() {
    const NARROW: usize = 360; // DbView's min-width
    let long_text = "x_".repeat(100);
    let rows = |text: &str| {
        let mut col = long(7, text);
        col.detail = text.into();
        let mut obj = long(10, text);
        obj.detail = text.into();
        vec![col, obj]
    };
    // Tall enough that the wrapped rows never need the scroll bar, whose track sits in the right
    // margin (DejaVu on Linux CI wraps into more lines than the macOS font).
    const TALL: usize = 2 * H;
    let window = sized_h(NARROW, TALL);
    let page = Page::new().expect("component");
    page.show().expect("shown");
    let draw = |text: &str| {
        page.global::<DatabaseData>()
            .set_model(rel_model(rows(text)));
        frame_wh(&window, NARROW, TALL)
    };
    let short = draw("id");
    let wide = draw(&long_text);
    let ink = |f: &[(u8, u8, u8, u8)], x0: usize| {
        let bg = f[f.len() - 1];
        (0..TALL)
            .filter(|y| {
                f[y * NARROW + x0..(y + 1) * NARROW]
                    .iter()
                    .any(|p| *p != bg)
            })
            .count()
    };
    assert_eq!(
        ink(&wide, NARROW - 6),
        ink(&short, NARROW - 6), // the separator spans the pane
        "ink in the right margin: a row does not wrap"
    );
    assert!(
        ink(&wide, 0) > ink(&short, 0) + 40,
        "the rows grow taller when they wrap"
    );
}

#[test]
fn enter_and_space_toggle_a_table_and_a_letter_does_not() {
    use slint::platform::{Key, WindowEvent};
    use std::cell::RefCell;
    let window = window();
    let page = Page::new().expect("component");
    page.show().expect("shown");
    let data = page.global::<DatabaseData>();
    let keys = Rc::new(RefCell::new(Vec::<String>::new()));
    let seen = keys.clone();
    data.on_toggle(move |k| seen.borrow_mut().push(k.to_string()));
    let mut table = long(2, "orders");
    table.key = "svc\u{1}orders".into();
    data.set_model(rel_model(vec![table]));
    frame(&window);
    let press = |text: slint::SharedString| {
        let w = page.window();
        w.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        w.dispatch_event(WindowEvent::KeyReleased { text });
    };
    press(Key::Tab.into());
    press("x".into());
    assert!(keys.borrow().is_empty(), "a letter does not toggle");
    press(Key::Return.into());
    press(" ".into());
    assert_eq!(*keys.borrow(), ["svc\u{1}orders", "svc\u{1}orders"]);
}

#[test]
fn a_table_access_line_shows_and_a_second_writer_changes_its_look() {
    let window = window();
    let page = Page::new().expect("component");
    page.show().expect("shown");
    let data = page.global::<DatabaseData>();
    let access = |flags| DbRel {
        text: "orders".into(),
        detail: "billing".into(),
        file: "shop, stock".into(),
        flags,
        ..long(11, "orders")
    };
    let draw = |rows: Vec<DbRel>| {
        data.set_model(rel_model(rows));
        frame(&window)
    };
    let none = draw(vec![long(1, "shop")]);
    let one = draw(vec![long(1, "shop"), access(1)]);
    let two = draw(vec![long(1, "shop"), access(2)]);
    assert_ne!(one, none, "the access line appears");
    assert_ne!(two, one, "two writers show the warning");
}
