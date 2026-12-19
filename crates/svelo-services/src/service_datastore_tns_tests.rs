use super::service_datastore_tns::*;

#[test]
fn descriptor_reads_host_port_and_service_ignoring_credentials() {
    let r = descriptor(
        "(DESCRIPTION=\n (ADDRESS=(PROTOCOL=TCP)(HOST=Db1)(PORT=1521))\n (CONNECT_DATA=(SERVICE_NAME=svc)(PASSWORD=x)))",
    )
    .unwrap();
    assert_eq!(r.hosts, ["Db1"]);
    assert_eq!(r.port, Some(1521));
    assert_eq!(r.name.as_deref(), Some("svc"));
}

#[test]
fn every_address_is_listed() {
    let r = descriptor(
        "(DESCRIPTION=(ADDRESS_LIST=(ADDRESS=(HOST=a)(PORT=1))(ADDRESS=(HOST=b)(PORT=1))))",
    )
    .unwrap();
    assert_eq!(r.hosts, ["a", "b"]);
}

#[test]
fn broken_nested_and_deep_input_is_an_error_not_a_panic() {
    for bad in [
        "",
        "(DESCRIPTION=(HOST=h)",
        "(DESCRIPTION=(HOST=h)))",
        "DESCRIPTION",
        "(A=(B=",
        "(A=x(B=y))",
    ] {
        assert!(descriptor(bad).is_err(), "{bad}");
    }
    let deep = format!("(DESCRIPTION={}x{})", "(A=".repeat(100), ")".repeat(100));
    assert!(descriptor(&deep).is_err());
}

#[test]
fn entries_are_case_insensitive_and_skip_comments() {
    let (map, broken) = entries(
        "# c\nA.World, B =\n (DESCRIPTION=(ADDRESS=(HOST=h)(PORT=1)))\n\nC=(DESCRIPTION=(HOST=x))\n",
    );
    assert!(broken.is_empty());
    assert!(map.contains_key("a.world") && map.contains_key("b") && map.contains_key("c"));
}

#[test]
fn load_respects_discovery_excludes_and_keeps_unexcluded_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let write = |rel: &str, text: &str| {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    write(
        ".svelo/svelo.toml",
        "[project]\nexclude = [\"**/ignored_tns/**\"]\n",
    );
    write(
        "config/tnsnames.ora",
        "CFG_DB = (DESCRIPTION=(ADDRESS=(HOST=cfghost)(PORT=1531)))\n",
    );
    write(
        "ignored_tns/sub/tnsnames.ora",
        "IGNORED_DB = (DESCRIPTION=(ADDRESS=(HOST=ignoredhost)(PORT=1532)))\nBROKEN = nope\n",
    );
    write(
        "fixtures/sub/tnsnames.ora",
        "FIXTURE_DB = (DESCRIPTION=(ADDRESS=(HOST=fixturehost)(PORT=1533)))\n",
    );

    let mut report = svelo_core::ServiceTopology::default();
    let discovery = svelo_flow_common::support::Discovery::new(root, &mut report).unwrap();
    let tns = load(root, &discovery);

    assert_eq!(tns.files, 1);
    assert!(tns.problems.is_empty(), "{:?}", tns.problems);
    assert!(tns.aliases.contains_key("cfg_db"));
    assert!(!tns.aliases.contains_key("ignored_db"));
    assert!(!tns.aliases.contains_key("fixture_db"));
}
