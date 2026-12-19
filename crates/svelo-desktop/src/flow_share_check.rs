//! Screens, Domain and Access read one flow (and Screens/Domain one domain
//! model) per document. Its own module: a test in either tab would close an
//! import cycle between them.

use crate::tab_support::{Domain, Flow};

#[test]
fn screens_domain_and_access_share_one_flow_analysis() {
    let dir = tempfile::tempdir().unwrap();
    let flow = Flow::unshared(dir.path());
    let domain = Domain::unshared(dir.path());
    let flow_runs = std::cell::Cell::new(0);
    let domain_runs = std::cell::Cell::new(0);
    flow.get_with(|_| {
        flow_runs.set(flow_runs.get() + 1);
        Err("seeded".into())
    });
    domain.get_with(|_| {
        domain_runs.set(domain_runs.get() + 1);
        Err("seeded-domain".into())
    });
    let screens = crate::screens_ui::load(dir.path().into(), &flow, &domain);
    assert!(
        matches!(&*screens.flow, Err(e) if e == "seeded"),
        "Screens reads the shared flow slot"
    );
    assert!(
        screens.domain.is_none(),
        "Screens reads the shared domain slot"
    );
    let dom = crate::domain_ui::load(dir.path().into(), &flow, &domain);
    assert!(
        matches!(&*dom.flow, Err(e) if e == "seeded"),
        "Domain reads the shared flow slot"
    );
    assert!(
        matches!(&*flow.get(), Err(e) if e == "seeded"),
        "Access reads the shared flow slot"
    );
    assert_eq!(flow_runs.get(), 1);
    assert_eq!(domain_runs.get(), 1);
}
