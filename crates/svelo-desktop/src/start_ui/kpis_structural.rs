//! Builders for the 4 structural review KPIs in Start -> Key figures (R1):
//! System Propagation Cost (`card::SYSTEM_PC`), Decoupling Level
//! (`card::DECOUPLING`), Hub-Like Dependencies (`card::HUB_LIKE`), and
//! Core-Periphery profile counts/shares in `StartGlance`.

use slint::SharedString;
use svelo_engine::core::{HubLikeDependency, ReviewKpis};

use crate::format::Locale;
use crate::ui::{StartGlance, StartKpiCard};

/// Card kinds appended to `kpis::card` and shared with `start_kpis.slint`.
pub const SYSTEM_PC: i32 = 9;
pub const DECOUPLING: i32 = 10;
pub const HUB_LIKE: i32 = 11;

fn card(kind: i32, value: String, args: &[String]) -> StartKpiCard {
    let arg = |i: usize| SharedString::from(args.get(i).map_or("", String::as_str));
    StartKpiCard {
        kind,
        value: value.into(),
        a: arg(0),
        b: arg(1),
        c: arg(2),
        d: arg(3),
        ..Default::default()
    }
}

/// Global MacCormack propagation cost: `a` = CCD, `b` = N², `c` = N.
pub fn system_pc(k: &ReviewKpis, l: Locale) -> Option<StartKpiCard> {
    let sp = k.system_propagation_cost.as_ref()?;
    if !sp.pc.is_finite() {
        return None;
    }
    let ccd = i64::try_from(sp.ccd).unwrap_or(i64::MAX);
    let nodes = u64::try_from(sp.nodes).unwrap_or(u64::MAX);
    let n_squared = i64::try_from(nodes.saturating_mul(nodes)).unwrap_or(i64::MAX);
    let args = [l.int(ccd), l.int(n_squared), l.count(sp.nodes)];
    Some(card(SYSTEM_PC, l.pct(sp.pc * 100.0, 1), &args))
}

/// Decoupling Level (Mo, Cai, Kazman, ICSE 2016): `a` = independent modules,
/// `b` = DRH layers, `c` = design-rule nodes, `d` = total nodes.
pub fn decoupling(k: &ReviewKpis, l: Locale) -> Option<StartKpiCard> {
    let dl = k.decoupling_level.as_ref()?;
    if !dl.dl.is_finite() {
        return None;
    }
    let args = [
        l.count(dl.independent_modules),
        l.count(dl.layers),
        l.count(dl.design_rule_nodes),
        l.count(dl.total_nodes),
    ];
    Some(card(DECOUPLING, l.pct(dl.dl * 100.0, 1), &args))
}

/// Highest-degree hub-like module, breaking ties by lowest module name.
fn top_hub(k: &ReviewKpis) -> Option<&HubLikeDependency> {
    k.hub_like_dependencies.iter().max_by(|a, b| {
        a.total_degree
            .cmp(&b.total_degree)
            .then_with(|| b.module.cmp(&a.module))
    })
}

/// Hub-like dependency count; `a` = top hub module, `b` = fan-in,
/// `c` = fan-out, `d` = total degree. Empty list renders `None recorded`.
pub fn hub_like(k: &ReviewKpis, l: Locale) -> StartKpiCard {
    let Some(top) = top_hub(k) else {
        return StartKpiCard {
            empty: true,
            ..card(HUB_LIKE, String::new(), &[])
        };
    };
    let args = [
        top.module.clone(),
        l.int(i64::from(top.fan_in)),
        l.int(i64::from(top.fan_out)),
        l.int(i64::from(top.total_degree)),
    ];
    StartKpiCard {
        node: top.module.as_str().into(),
        ..card(HUB_LIKE, l.count(k.hub_like_dependencies.len()), &args)
    }
}

/// Populate Core-Periphery counts and shares in `StartGlance`, leaving
/// `core_periphery_known = false` when unmeasured (never zeroed as measured).
pub fn fill_core_periphery(gl: &mut StartGlance, k: &ReviewKpis) {
    let Some(cp) = &k.core_periphery else {
        gl.core_periphery_known = false;
        gl.cp_core = 0;
        gl.cp_shared = 0;
        gl.cp_control = 0;
        gl.cp_periphery = 0;
        gl.cp_isolated = 0;
        gl.cp_core_share = 0.0;
        gl.cp_shared_share = 0.0;
        gl.cp_control_share = 0.0;
        gl.cp_periphery_share = 0.0;
        gl.cp_isolated_share = 0.0;
        return;
    };
    let n = |v: usize| i32::try_from(v).unwrap_or(i32::MAX);
    let share = |v: f64| {
        if v.is_finite() {
            v.clamp(0.0, 1.0) as f32
        } else {
            0.0
        }
    };
    gl.core_periphery_known = true;
    gl.cp_core = n(cp.core);
    gl.cp_shared = n(cp.shared);
    gl.cp_control = n(cp.control);
    gl.cp_periphery = n(cp.periphery);
    gl.cp_isolated = n(cp.isolated);
    gl.cp_core_share = share(cp.core_share);
    gl.cp_shared_share = share(cp.shared_share);
    gl.cp_control_share = share(cp.control_share);
    gl.cp_periphery_share = share(cp.periphery_share);
    gl.cp_isolated_share = share(cp.isolated_share);
}
