//! Labels of the Matrix's top rows and columns: the building-block names
//! of `svelo_report::package_map::short_names`, as in the arc42 views.

use std::collections::BTreeMap;

use crate::tree::Tree;
use svelo_engine::report::package_map::short_names;

/// Label per node of `roots`, from their full names.
pub fn root_labels(tree: &Tree, roots: &[usize]) -> BTreeMap<usize, String> {
    let names: Vec<&str> = roots.iter().map(|&r| tree.nodes[r].name.as_str()).collect();
    roots.iter().copied().zip(short_names(&names)).collect()
}
