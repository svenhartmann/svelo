//! The services World's state: islands, connections and filters
//! (`repositoryWorldState` and `renderRepositoryWorld` in the web).

use std::collections::BTreeSet;

use svelo_engine::core::{Graph, ServiceDependencyKind as Kind, ServiceTopology};

use super::super::layout::{Cell, Layout, Plate};
use super::inventory::{self, Island};
use super::links::{self, Direction, Link, Source};
use crate::tab_support::Topology;

/// The filters of the web's `repositoryWorldState`.
#[derive(Debug, Clone, PartialEq)]
pub struct Filter {
    /// One deployment variant; `None`: all.
    pub deployment: Option<String>,
    pub source: Source,
    /// One kind; `None`: communication (all but startup).
    pub kind: Option<Kind>,
    /// The package dependencies of the source graph instead of `kind`.
    pub packages: bool,
    pub direction: Direction,
    pub cycles_only: bool,
    pub all_projects: bool,
    /// Animated dots along calls and events.
    pub flow: bool,
}

/// How a connection is drawn (`worldDraw`): cyclic red, into the selected
/// island in the accent colour, otherwise green.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EdgeTone {
    Cycle,
    Into,
    Other,
}

/// The kinds of the "Connections" filter after "Communication".
pub const KINDS: [Kind; 6] = [
    Kind::HttpCall,
    Kind::GrpcCall,
    Kind::Event,
    Kind::ConfiguredHttp,
    Kind::ConfiguredReference,
    Kind::Startup,
];

pub struct ServicesWorld {
    topology: Topology,
    pub(crate) inventory: Vec<Island>,
    /// The deployment variants (`repositoryDeploymentScopes`).
    pub(crate) scopes: Vec<String>,
    pub(crate) filter: Filter,
    /// Inventory indices of the islands shown, in layout order.
    pub(crate) shown: Vec<usize>,
    pub(crate) links: Vec<Link>,
    /// Package dependencies between all islands (see [`links::packages`]).
    packages: Vec<Link>,
    /// The selected island (inventory index).
    pub(crate) selected: Option<usize>,
    pub(crate) layout: Layout,
    /// Detail entries opened, by the connection's ends and kind.
    open: BTreeSet<(usize, usize, Option<Kind>)>,
}

impl ServicesWorld {
    /// The services World of a topology, if it applies (see
    /// [`inventory::available`]).
    pub fn new(topology: Topology) -> Option<Self> {
        let t = topology.as_ref().as_ref().ok()?;
        let inventory = inventory::inventory(t);
        if !inventory::available(t, &inventory) {
            return None;
        }
        let scopes = inventory::deployment_scopes(t);
        let filter = Filter {
            deployment: inventory::default_deployment(&scopes),
            source: Source::All,
            kind: None,
            packages: false,
            direction: Direction::Both,
            cycles_only: false,
            all_projects: false,
            flow: false,
        };
        let mut w = ServicesWorld {
            topology,
            inventory,
            scopes,
            filter,
            shown: Vec::new(),
            links: Vec::new(),
            packages: Vec::new(),
            selected: None,
            layout: Layout::default(),
            open: BTreeSet::new(),
        };
        w.refresh();
        Some(w)
    }

    pub(crate) fn topology(&self) -> &ServiceTopology {
        match &*self.topology {
            Ok(t) => t,
            Err(_) => unreachable!("built from a topology"),
        }
    }

    /// Recompute islands, connections and the ground plan after a filter
    /// change; a selection that is no longer shown is dropped.
    pub(crate) fn refresh(&mut self) {
        let f = &self.filter;
        let t = self.topology();
        let shown = inventory::shown(t, &self.inventory, f.deployment.as_deref(), f.all_projects);
        // As the web: all variants link through the whole inventory.
        let pool: Vec<usize> = match f.deployment {
            None => (0..self.inventory.len()).collect(),
            Some(_) => shown.clone(),
        };
        let mut links = links::connections(t, &self.inventory, &pool, f.source);
        // Package dependencies come from source imports.
        if matches!(f.source, Source::All | Source::Code) {
            let both = |l: &&Link| pool.contains(&l.from) && pool.contains(&l.to);
            links.extend(self.packages.iter().filter(both).cloned());
            links::mark_cycles(&mut links, self.inventory.len());
        }
        self.links = links;
        self.layout = islands(shown.len());
        self.selected = self.selected.filter(|s| shown.contains(s));
        self.shown = shown;
    }

    /// The connections the filters let through (indices into `links`).
    pub(crate) fn visible(&self) -> Vec<usize> {
        let f = &self.filter;
        links::visible(
            &self.links,
            f.kind,
            f.packages,
            f.cycles_only,
            f.direction,
            self.selected,
        )
    }

    /// Add the package dependencies of the source graph `g`; without
    /// service communication they are the connections shown.
    pub fn with_packages(mut self, g: &Graph, roots: &[String]) -> Self {
        self.packages = links::packages(g, &self.inventory, roots);
        self.filter.packages = !self.packages.is_empty() && !self.communicates();
        self.refresh();
        self
    }

    /// Whether any service dependency is known: else the evidence and
    /// kind filters have nothing to choose.
    pub(crate) fn communicates(&self) -> bool {
        !self.topology().dependencies.is_empty()
    }

    /// The layout area of an island.
    pub(crate) fn area(&self, island: usize) -> Option<usize> {
        self.shown.iter().position(|&i| i == island)
    }

    pub(crate) fn island(&self, area: usize) -> &Island {
        &self.inventory[self.shown[area]]
    }

    pub(crate) fn tone(&self, link: &Link) -> EdgeTone {
        if link.cyclic {
            EdgeTone::Cycle
        } else if Some(link.to) == self.selected {
            EdgeTone::Into
        } else {
            EdgeTone::Other
        }
    }

    /// Per area: whether a visible connection of it is cyclic (red plate).
    pub(crate) fn cyclic_areas(&self, visible: &[usize]) -> Vec<bool> {
        let mut out = vec![false; self.shown.len()];
        for l in visible.iter().map(|&i| &self.links[i]).filter(|l| l.cyclic) {
            for end in [l.from, l.to] {
                if let Some(a) = self.area(end) {
                    out[a] = true;
                }
            }
        }
        out
    }

    /// `worldMatches`: the island's path contains the term.
    pub(crate) fn matches(&self, area: usize, query: &str) -> bool {
        query.is_empty() || self.island(area).path.to_lowercase().contains(query)
    }

    /// Select the island of a layout area, or none.
    pub(crate) fn select_area(&mut self, area: Option<usize>) {
        self.selected = area.and_then(|a| self.shown.get(a).copied());
    }

    /// Open or close the detail entry of connection `i` (of `links`).
    pub(crate) fn toggle_link(&mut self, i: usize) {
        let Some(l) = self.links.get(i) else { return };
        let key = (l.from, l.to, l.kind);
        if !self.open.remove(&key) {
            self.open.insert(key);
        }
    }

    /// Whether the detail entry of connection `i` shows its evidence.
    pub(crate) fn is_open(&self, i: usize) -> bool {
        self.links
            .get(i)
            .is_some_and(|l| self.open.contains(&(l.from, l.to, l.kind)))
    }

    /// A filter that changes which islands are shown: selection off.
    pub(crate) fn set_islands(&mut self, deployment: Option<String>, all_projects: bool) {
        self.filter.deployment = deployment;
        self.filter.all_projects = all_projects;
        self.selected = None;
        self.refresh();
    }
}

/// One 2×2 island per project in a square grid, five units apart, four
/// flat facets each (`renderRepositoryWorld`).
fn islands(n: usize) -> Layout {
    let columns = ((n as f64).sqrt().ceil() as usize).max(1);
    let mut out = Layout::default();
    for area in 0..n {
        let (x, y) = ((area % columns * 5) as i64, (area / columns * 5) as i64);
        out.plates.push(Plate {
            area,
            x: x as f64,
            y: y as f64,
            w: 2.0,
            h: 2.0,
        });
        for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            out.cells.push(Cell {
                x: x + dx,
                y: y + dy,
                z: 0.08,
                value: None,
                area,
                entities: vec![area],
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Five islands: three columns, a gap of three tiles, four facets each.
    #[test]
    fn islands_are_two_by_two_in_a_square_grid() {
        let l = islands(5);
        let at: Vec<(f64, f64)> = l.plates.iter().map(|p| (p.x, p.y)).collect();
        assert_eq!(
            at,
            [(0.0, 0.0), (5.0, 0.0), (10.0, 0.0), (0.0, 5.0), (5.0, 5.0)]
        );
        assert_eq!(l.plates[1].x - l.plates[0].x - l.plates[0].w, 3.0);
        assert_eq!(l.cells.len(), 20);
        let first: Vec<(i64, i64)> = l.cells[..4].iter().map(|c| (c.x, c.y)).collect();
        assert_eq!(first, [(0, 0), (1, 0), (0, 1), (1, 1)]);
        assert!(l.cells.iter().all(|c| c.z == 0.08 && c.value.is_none()));
        assert_eq!(l.cells[19].area, 4);
    }

    fn link(from: usize, to: usize, cyclic: bool) -> Link {
        Link {
            from,
            to,
            kind: Some(Kind::HttpCall),
            evidence: Vec::new(),
            cyclic,
        }
    }

    /// Without a selection connections are green; with one, those into it
    /// take the accent; cyclic ones stay red either way.
    #[test]
    fn selection_tones() {
        let topology = std::sync::Arc::new(Ok(inventory::tests::topology(
            vec![
                inventory::tests::project("a", "application"),
                inventory::tests::project("b", "application"),
            ],
            Vec::new(),
        )));
        let mut w = ServicesWorld::new(topology).expect("two projects");
        let (into, out, cyc) = (link(0, 1, false), link(1, 0, false), link(0, 1, true));
        assert_eq!(w.tone(&into), EdgeTone::Other);
        w.select_area(Some(1));
        assert_eq!(w.selected, Some(1));
        assert_eq!(
            [w.tone(&into), w.tone(&out), w.tone(&cyc)],
            [EdgeTone::Into, EdgeTone::Other, EdgeTone::Cycle]
        );
        w.links = vec![into, cyc];
        assert_eq!(w.cyclic_areas(&[0]), [false, false]);
        assert_eq!(w.cyclic_areas(&[0, 1]), [true, true]);
        assert!(w.matches(0, "a") && !w.matches(0, "zz"));
        w.set_islands(None, true);
        assert_eq!(w.selected, None, "changing the islands drops the selection");
    }

    /// Crates without service communication: their source dependencies
    /// are the World's connections by default, merged per pair of
    /// islands with the references as evidence.
    #[test]
    fn package_dependencies_show_without_communication() {
        use svelo_engine::core::{Edge, Graph, Node, NodeId, NodeKind, Ref};
        let topology = std::sync::Arc::new(Ok(inventory::tests::topology(
            vec![
                inventory::tests::project("crates/a", "library"),
                inventory::tests::project("crates/b", "library"),
            ],
            Vec::new(),
        )));
        let mut g: Graph =
            serde_json::from_str(r#"{"schema_version":1,"root":".","nodes":[],"edges":[]}"#)
                .expect("an empty graph");
        let node = |id: u32, name: &str, parent: Option<u32>| Node {
            id: NodeId(id),
            name: name.into(),
            kind: NodeKind::Module,
            parent: parent.map(NodeId),
            lang: None,
        };
        g.nodes = vec![
            node(1, "a", None),
            node(2, "a/src/x.rs", Some(1)),
            node(3, "b", None),
            node(4, "b/src/y.rs", Some(3)),
            node(5, "b/src/z.rs", Some(3)),
        ];
        let edge = |from: u32, to: u32| Edge {
            from: NodeId(from),
            to: NodeId(to),
            refs: vec![Ref {
                file: "a/src/x.rs".into(),
                line: 3,
                raw: "use b::y;".into(),
            }],
            count: None,
        };
        g.edges = vec![edge(2, 4), edge(2, 5), edge(4, 5)];
        let w = ServicesWorld::new(topology)
            .expect("two projects")
            .with_packages(&g, &["crates".to_string()]);
        assert!(w.filter.packages, "no communication: packages by default");
        let visible = w.visible();
        assert_eq!(visible.len(), 1, "one connection a → b, none inside b");
        let l = &w.links[visible[0]];
        assert_eq!((l.from, l.to, l.kind, l.evidence.len()), (0, 1, None, 2));
        assert_eq!(l.evidence[0].file, "a/src/x.rs");
    }

    /// A connection entry opens and closes by its ends and kind, so it
    /// stays open when the filters renumber the connections.
    #[test]
    fn connection_entries_toggle_by_their_ends() {
        let topology = std::sync::Arc::new(Ok(inventory::tests::topology(
            vec![
                inventory::tests::project("a", "application"),
                inventory::tests::project("b", "application"),
            ],
            Vec::new(),
        )));
        let mut w = ServicesWorld::new(topology).expect("two projects");
        w.links = vec![link(0, 1, false), link(1, 0, false)];
        assert!(
            !w.is_open(0) && !w.is_open(1),
            "closed at first, as the web"
        );
        w.toggle_link(1);
        assert!(w.is_open(1) && !w.is_open(0));
        w.links.reverse();
        assert!(w.is_open(0), "the same connection at a new index");
        w.toggle_link(0);
        assert!(!w.is_open(0));
        w.toggle_link(7);
    }
}
