//! Services → API contracts: the web viewer's `renderApiContracts`
//! (`viewer_engineering_quality.js`) over `svelo_engine::read_api_contracts`,
//! the engine behind `svelo contracts` and MCP `api_contracts`.

use std::collections::BTreeSet;

use svelo_engine::{ApiContract, ApiContractReport, ApiOperation};

use crate::tab_support::model;
use crate::ui::{SvcChange, SvcContract, SvcContractDetail, SvcContracts, SvcOperation};

/// Contracts, operations and changes per page, as the web's.
pub const PAGE: usize = 20;

/// The section's state; `Default` while the contracts are not read.
#[derive(Default)]
pub struct Contracts {
    report: Option<ApiContractReport>,
    /// The open contract (index into the report).
    open: Option<usize>,
    limit: usize,
    /// Operations and changes shown of the open contract.
    detail: usize,
}

fn operation(c: &ApiContract, op: &ApiOperation) -> SvcOperation {
    let schemas: BTreeSet<&str> = op
        .request_references
        .iter()
        .chain(&op.response_references)
        .map(String::as_str)
        .collect();
    let users = c
        .usages
        .iter()
        .filter(|u| u.operation == op.id || u.operation == "*");
    let (mapped, unmapped): (Vec<_>, Vec<_>) = users.partition(|u| u.mapped_service);
    let names = |list: Vec<&svelo_engine::ApiUsage>| {
        list.iter()
            .map(|u| u.consumer.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    SvcOperation {
        title: match &op.operation_id {
            Some(id) => format!("{} · {id}", op.id),
            None => op.id.clone(),
        }
        .into(),
        pointer: if op.pointer.is_empty() {
            String::new()
        } else {
            format!("{}#{}", c.source_path, op.pointer)
        }
        .into(),
        schemas: schemas.into_iter().collect::<Vec<_>>().join(", ").into(),
        consumers: names(mapped).into(),
        unmapped: names(unmapped).into(),
    }
}

impl Contracts {
    pub fn new(report: ApiContractReport) -> Self {
        Contracts {
            report: Some(report),
            open: None,
            limit: PAGE,
            detail: PAGE,
        }
    }

    /// Open listed contract `i`, or close it when it is open.
    pub fn choose(&mut self, i: usize) {
        let len = self.total_count();
        self.open = (self.open != Some(i) && i < len).then_some(i);
        self.detail = PAGE;
    }

    fn total_count(&self) -> usize {
        self.report.as_ref().map_or(0, |r| {
            r.contracts.len() + r.data_contracts.as_ref().map_or(0, |d| d.contracts.len())
        })
    }

    pub fn more(&mut self) {
        self.limit += PAGE;
    }

    pub fn more_details(&mut self) {
        self.detail += PAGE;
    }

    pub fn model(&self) -> SvcContracts {
        let Some(report) = &self.report else {
            return SvcContracts::default();
        };
        let mut rows: Vec<SvcContract> = report
            .contracts
            .iter()
            .enumerate()
            .map(|(i, c)| SvcContract {
                provider: c.provider.as_str().into(),
                source: format!(
                    "{} · {} · {}",
                    c.source_path, c.source_status, c.comparison_status
                )
                .into(),
                operations: c.operations.len() as i32,
                callers: c.configured_callers.join(", ").into(),
                usage_status: c.usage_status.as_str().into(),
                mapped: c.mapped_service,
                no_baseline: c.comparison_status == "no_baseline",
                open: self.open == Some(i),
            })
            .collect();
        let api_len = rows.len();
        if let Some(dc) = &report.data_contracts {
            for (j, c) in dc.contracts.iter().enumerate() {
                rows.push(odcs_row(
                    c,
                    &dc.comparison_status,
                    self.open == Some(api_len + j),
                ));
            }
        }
        let total = rows.len();
        rows.truncate(self.limit);
        let detail = self
            .open
            .map(|i| self.detail_for(report, i))
            .unwrap_or_default();
        SvcContracts {
            state: 1,
            status: report.status.as_str().into(),
            total: total as i32,
            contracts: model(rows),
            more: total > self.limit,
            detail,
            notes: model(
                report
                    .limitations
                    .iter()
                    .chain(&report.diagnostics)
                    .take(20)
                    .map(|n| n.as_str().into()),
            ),
        }
    }

    fn detail_for(&self, report: &ApiContractReport, i: usize) -> SvcContractDetail {
        if let Some(c) = report.contracts.get(i) {
            return self.detail(c);
        }
        let Some(dc) = &report.data_contracts else {
            return SvcContractDetail::default();
        };
        let Some(c) = dc.contracts.get(i.saturating_sub(report.contracts.len())) else {
            return SvcContractDetail::default();
        };
        odcs_detail(c, dc, self.detail)
    }

    fn detail(&self, c: &ApiContract) -> SvcContractDetail {
        let changes = c.changes.iter().take(self.detail).map(|ch| SvcChange {
            title: format!("{} · {} · {}", ch.operation, ch.severity, ch.kind).into(),
            message: ch.message.as_str().into(),
            consumers: ch.consumers.join(", ").into(),
        });
        SvcContractDetail {
            operations: model(
                c.operations
                    .iter()
                    .take(self.detail)
                    .map(|op| operation(c, op)),
            ),
            changes: model(changes),
            more: c.operations.len().max(c.changes.len()) > self.detail,
            notes: model(c.diagnostics.iter().map(|d| d.as_str().into())),
        }
    }
}

fn odcs_row(c: &svelo_engine::core::DataContract, cmp: &str, open: bool) -> SvcContract {
    let status = if c.status.is_empty() {
        "active"
    } else {
        &c.status
    };
    let owner = c
        .team
        .as_ref()
        .and_then(|t| t.name.as_deref())
        .or(c.service.as_deref())
        .unwrap_or("unowned");
    SvcContract {
        provider: format!("ODCS: {} ({owner})", c.name).into(),
        source: format!("{}:{} · {status} · {cmp}", c.file, c.line).into(),
        operations: c.objects.len() as i32,
        callers: String::new().into(),
        usage_status: "static SQL table accesses".into(),
        mapped: c.service.is_some(),
        no_baseline: cmp == "no_baseline",
        open,
    }
}

fn odcs_detail(
    c: &svelo_engine::core::DataContract,
    dc: &svelo_engine::core::DataContractComparisonReport,
    limit: usize,
) -> SvcContractDetail {
    let ops = c.objects.iter().take(limit).map(|o| SvcOperation {
        title: o.name.as_str().into(),
        pointer: format!("{}:{}", c.file, o.line).into(),
        schemas: o
            .properties
            .iter()
            .map(|p| p.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
            .into(),
        consumers: o.consumers.join(", ").into(),
        unmapped: o.writers.join(", ").into(),
    });
    let changes = dc
        .changes
        .iter()
        .filter(|ch| ch.contract_id == c.id)
        .take(limit)
        .map(|ch| SvcChange {
            title: format!("{} · {} · {}", ch.object, ch.severity, ch.kind).into(),
            message: ch.message.as_str().into(),
            consumers: ch.consumers.join(", ").into(),
        });
    let notes = dc
        .findings
        .iter()
        .filter(|f| f.contract_id == c.id)
        .map(|f| format!("{}: {}", f.kind, f.message).into());
    SvcContractDetail {
        operations: model(ops),
        changes: model(changes),
        more: c.objects.len() > limit,
        notes: model(notes),
    }
}
