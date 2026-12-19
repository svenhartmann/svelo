//! Services tab → Service Coupling & Self-Calls view model (ADR 0035, R6).

use svelo_engine::core::display::one_line;
use svelo_engine::core::{
    ServiceCouplingMetrics, ServiceCouplingReport, ServiceDependencyKind, ServicePairCoupling,
    ServiceSelfCall, SharedTypeRef,
};

use crate::tab_support::model;
use crate::ui::{
    SvcCoupling, SvcCouplingMetricRow, SvcCouplingPairRow, SvcSelfCallRow, SvcSelfCallSite,
    SvcSharedTypeRow,
};

pub const COUPLING_PAGE: usize = 20;

/// State of the Services → Service coupling & self-calls section.
#[derive(Default)]
pub struct Coupling {
    report: Option<Result<ServiceCouplingReport, String>>,
    open_pair: Option<usize>,
    pair_limit: usize,
}

impl Coupling {
    #[cfg(test)]
    pub fn new(report: ServiceCouplingReport) -> Self {
        Self::from_result(Ok(report))
    }

    pub fn from_result(result: Result<ServiceCouplingReport, String>) -> Self {
        Self {
            report: Some(result),
            open_pair: None,
            pair_limit: COUPLING_PAGE,
        }
    }

    pub fn choose_pair(&mut self, i: usize) {
        let len = self
            .report
            .as_ref()
            .and_then(|r| r.as_ref().ok())
            .map_or(0, |r| r.pairs.len());
        self.open_pair = (self.open_pair != Some(i) && i < len).then_some(i);
    }

    pub fn more_pairs(&mut self) {
        self.pair_limit += COUPLING_PAGE;
    }

    pub fn model(&self) -> SvcCoupling {
        let Some(res) = &self.report else {
            return SvcCoupling::default();
        };
        let report = match res {
            Ok(report) => report,
            Err(err) => {
                return SvcCoupling {
                    state: 2,
                    error: one_line(err).as_ref().into(),
                    ..Default::default()
                };
            }
        };
        build_model(report, self.open_pair, self.pair_limit)
    }
}

fn kind_index(kind: ServiceDependencyKind) -> i32 {
    match kind {
        ServiceDependencyKind::ConfiguredHttp => 0,
        ServiceDependencyKind::Startup => 1,
        ServiceDependencyKind::HttpCall => 2,
        ServiceDependencyKind::GrpcCall => 3,
        ServiceDependencyKind::Event => 4,
        ServiceDependencyKind::ConfiguredReference => 5,
    }
}

fn map_self_call(sc: &ServiceSelfCall) -> SvcSelfCallRow {
    let sites = sc.evidence.iter().map(|e| {
        let location = match e.line {
            Some(line) => format!("{}:{line}", e.file),
            None => e.file.clone(),
        };
        SvcSelfCallSite {
            location: one_line(&location).as_ref().into(),
            file: e.file.as_str().into(),
            line: e.line.unwrap_or(0) as i32,
            description: one_line(&e.description).as_ref().into(),
        }
    });
    SvcSelfCallRow {
        service: one_line(&sc.service).as_ref().into(),
        kind: kind_index(sc.kind),
        count: sc.evidence.len().max(1) as i32,
        sites: model(sites),
    }
}

fn map_metric(m: &ServiceCouplingMetrics) -> SvcCouplingMetricRow {
    SvcCouplingMetricRow {
        service: one_line(&m.service).as_ref().into(),
        fan_in: m.fan_in as i32,
        fan_out: m.fan_out as i32,
        instability: format!("{:.2}", m.instability).into(),
        shared_types: m.shared_type_count as i32,
        self_calls: m.self_call_count as i32,
    }
}

fn map_shared_type(st: &SharedTypeRef) -> SvcSharedTypeRow {
    SvcSharedTypeRow {
        type_name: one_line(&st.type_name).as_ref().into(),
        location: format!("{}:{}", st.file, st.line).into(),
        file: st.file.as_str().into(),
        line: st.line as i32,
    }
}

fn map_pair(p: &ServicePairCoupling, open: bool) -> SvcCouplingPairRow {
    let shared_types = if open {
        model(p.shared_types.iter().map(map_shared_type))
    } else {
        model(std::iter::empty())
    };
    SvcCouplingPairRow {
        from_service: one_line(&p.from_service).as_ref().into(),
        to_service: one_line(&p.to_service).as_ref().into(),
        call_count: p.call_count as i32,
        shared_type_count: p.shared_types.len() as i32,
        shared_tables: p.shared_tables.join(", ").into(),
        open,
        shared_types,
    }
}

fn build_model(
    report: &ServiceCouplingReport,
    open_pair: Option<usize>,
    pair_limit: usize,
) -> SvcCoupling {
    let self_call_count: usize = report
        .self_calls
        .iter()
        .map(|sc| sc.evidence.len().max(1))
        .sum();
    let shared_type_total: usize = report.pairs.iter().map(|p| p.shared_types.len()).sum();
    let has_unmeasured_types = report
        .limitations
        .iter()
        .any(|l| l.contains("unmeasured") || l.contains("incomplete") || l.contains("absent"));
    SvcCoupling {
        state: 1,
        error: Default::default(),
        self_call_count: self_call_count as i32,
        pair_count: report.pairs.len() as i32,
        shared_type_total: shared_type_total as i32,
        shared_libraries: report.attributed_shared_libraries.join(", ").into(),
        self_calls: model(report.self_calls.iter().map(map_self_call)),
        metrics: model(report.metrics.iter().map(map_metric)),
        pairs: model(
            report
                .pairs
                .iter()
                .take(pair_limit)
                .enumerate()
                .map(|(i, p)| map_pair(p, open_pair == Some(i))),
        ),
        pairs_more: report.pairs.len() > pair_limit,
        has_unmeasured_types,
        limitations: model(
            report
                .limitations
                .iter()
                .map(|l| one_line(l).as_ref().into()),
        ),
    }
}
