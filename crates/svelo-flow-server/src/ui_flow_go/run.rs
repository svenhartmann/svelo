//! Top-level Go module orchestration and route access folding.
use super::model::*;
use super::text::Src;
use svelo_core::{AccessState, EndpointAccess, UiFlow};
use svelo_flow_common::extract_ctx::ExtractContext;

/// Whether `name(` is called somewhere in `all` (not its own declaration).
fn is_called(all: &str, name: &str) -> bool {
    all.match_indices(&format!("{name}(")).any(|(p, _)| {
        let before = &all[..p];
        let line = &before[before.rfind('\n').map_or(0, |x| x + 1)..];
        !before.ends_with(|c: char| c.is_alphanumeric() || c == '_')
            && !(line.trim_start().starts_with("func ") && !line.contains('{'))
    })
}

fn takes_router(params: &str) -> bool {
    const TYPES: [&str; 8] = [
        "Router",
        "RouterGroup",
        "Echo",
        "Group",
        "ServeMux",
        "Engine",
        "IRoutes",
        "IRouter",
    ];
    TYPES.iter().any(|t| params.contains(t))
}

impl<'a> Interp<'a> {
    pub(super) fn exec(
        ctx: &'a ExtractContext<'a>,
        srcs: &'a [Src],
        mine: &'a [usize],
        module: &'a Module,
        flow: &mut UiFlow,
    ) {
        let hooks = Hooks {
            eval: Self::eval,
            block: Self::block,
        };
        let mut it = Self::new(ctx, srcs, mine, module, hooks);
        it.run();
        it.sweep();
        it.finish_into(flow);
    }

    /// Functions never called by name are the roots (`main`, `init`).
    pub(super) fn run(&mut self) {
        let all: String = self
            .mine
            .iter()
            .map(|&i| format!("{}\n", self.srcs[i].code))
            .collect();
        for f in self.funcs.clone() {
            if is_called(&all, &f.name) && f.name != "main" && f.name != "init" {
                continue;
            }
            if takes_router(&self.srcs[f.src].code[f.params.0..f.params.1]) {
                let m = format!(
                    "Function {} takes a router but is not called; its routes are not read.",
                    f.name
                );
                self.gap(f.src, f.body.0, m);
                continue;
            }
            self.block(&mut Frame::default(), f.src, f.body);
        }
    }

    /// The access of a route: all layers must hold; a layer that skips the
    /// route's literal path is left out and, alone, makes it open.
    pub(super) fn route_state(&mut self, rt: &Route) -> AccessState {
        let (mut state, mut skipped) = (AccessState::Undeclared, false);
        for cx in self.layers(rt) {
            if cx.skip.contains(&rt.path) {
                skipped = true;
                continue;
            }
            let st = match cx.casbin {
                Some(e) => self.casbin_state(e, &rt.method, &rt.path),
                None => cx.state,
            };
            state = state.and(st);
        }
        if skipped && state == AccessState::Undeclared {
            return AccessState::Open;
        }
        state
    }

    pub(super) fn finish_into(mut self, flow: &mut UiFlow) {
        for rt in std::mem::take(&mut self.routes) {
            let access = self.route_state(&rt);
            let source = self.routers[rt.router].kind.label().into();
            flow.endpoints.push(EndpointAccess {
                method: rt.method,
                path: rt.path,
                access,
                application: Some(self.module.name.clone()),
                file: rt.file,
                line: rt.line,
                source,
                handler: rt.handler,
                sends: vec![],
            });
        }
        flow.diagnostics.append(&mut self.diags);
    }
}
