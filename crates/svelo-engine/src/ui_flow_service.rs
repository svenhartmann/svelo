//! Checks below the endpoint (LOGIC.md section 7, items 7-10; `service-level.md`):
//! what the code an endpoint's handler calls declares, as [`ServiceLayer`]s on
//! the flow. Java and Kotlin only; the call graph is the compiler-backed one
//! of `semantic_model` (`semantic_calls::analyze_calls`), the annotations are
//! read with the Spring reader of `ui_flow_backend` (method-security switches,
//! meta-annotations, interfaces) and, for EJB and Quarkus CDI beans, here.
//!
//! A check is `Enforced` (ANDed into `UiFlow::effective_access`) only when the
//! handler calls the checked method directly and unconditionally (not inside
//! an `if`, loop, `try`, lambda, ternary or `&&`/`||`) on another bean: the
//! target is resolved by the compiler (an interface to its project
//! implementations, which must agree). Everything else is `PathOnly` (indirect,
//! conditional, implementations differ) or `Hint` (self-invocation, a `private`
//! or `final` method, a family that is not switched on, `@PostAuthorize`,
//! `@HandleAuthorizationDenied`, `@RolesAllowed` on a plain CDI bean outside
//! Quarkus, EJB annotations while an `ejb-jar.xml` entry is unreadable,
//! imperative checks). Row filters are `DataFilter`. A Spring check under
//! `@EnableMethodSecurity(mode = AdviceMode.ASPECTJ)` stays `Enforced` for
//! self-invocation and `private`/`final` methods when the aspect weaves the
//! annotation (spring-security-aspects: a method-level `@PreAuthorize` or
//! `@Secured` of the implementing class, a class-level `@Secured` on a public
//! method; everything else, e.g. a class-level `@PreAuthorize` or an interface
//! annotation, is `Hint`; the weaving setup itself is not read);
//! an unreadable `mode` keeps the `Hint` and leaves a gap. The `method-permission`
//! and `exclude-list` entries of an `ejb-jar.xml` give an EJB method its state
//! like the annotations do (Jakarta Enterprise Beans 4.0, section 11.3.2.2: the
//! descriptor overrides the annotations, `*` names every method, all matching
//! permissions are united and an `unchecked` one permits every role,
//! `exclude-list` denies; a bean only takes the descriptor of its own module). A reached project
//! class whose source cannot be resolved leaves a gap. Not read: Micronaut. C# services
//! are `ui_flow_service_cs`. An earlier `return` in the handler makes the call
//! `PathOnly`; an earlier `throw` does not.
use std::collections::BTreeMap;

use svelo_core::{CallAnalysis, DiagnosticSeverity, EndpointAccess, UiFlow, UiFlowDiagnostic};
use svelo_extract::Lang;
use svelo_flow_backend::ui_flow_backend::{Out, Project, read_projects};
use svelo_flow_common::extract_ctx::{ExtractContext, walk as walk_files};

mod apps;
mod bean;
mod body;
mod ejb;
mod walk;

#[cfg(test)]
pub(crate) use apps::failed_scopes;

const MAX_LAYERS: usize = 40;

fn handled(e: &EndpointAccess) -> bool {
    e.handler.is_some() && (e.file.ends_with(".java") || e.file.ends_with(".kt"))
}

fn has_signs(projects: &BTreeMap<String, Project>) -> bool {
    (projects.values().flat_map(|p| &p.1))
        .filter(|s| !s.rel.ends_with(".cs"))
        .any(|s| bean::SIGNS.iter().any(|w| s.text.contains(w)))
}

fn not_read(analysis: &CallAnalysis) -> UiFlowDiagnostic {
    let detail = (analysis.diagnostics.first()).map_or("no detail", String::as_str);
    UiFlowDiagnostic {
        file: ".".into(),
        line: 0,
        message: format!(
            "Checks below the endpoints were not read: the Java/Kotlin call analysis is {} ({detail}).",
            analysis.status
        ),
        severity: DiagnosticSeverity::Note,
    }
}

/// Adds the service layers of every Java/Kotlin endpoint of `flow`.
pub(crate) fn apply(ctx: &ExtractContext, flow: &mut UiFlow) {
    if !flow.endpoints.iter().any(handled) {
        return;
    }
    let mut scratch = Out::scratch();
    let projects = read_projects(ctx.root, &mut scratch);
    // One walk for the descriptor and the jars. A failed walk is a note, not a gap: the
    // reader that built the flow walked the same root and already set its gap; what is
    // missing is why the service layer was read weakly or not at all.
    //
    // The note is pushed here, before the `!has_signs && !descriptor` return below, and
    // must stay there: a failed walk leaves `files` empty, so `descriptor` is false and
    // that return fires *because* of the failure. A project whose only EJB sign is its
    // ejb-jar.xml would otherwise be skipped in silence. The message therefore names
    // what stays unknown instead of a reading that only happens on one of the paths.
    let files = walk_files(ctx.root).map(|w| w.files).unwrap_or_else(|e| {
        flow.diagnostics.push(UiFlowDiagnostic {
            file: ".".into(),
            line: 0,
            message: format!(
                "ejb-jar.xml and the EJB jars were not looked for: the file walk failed ({e}); whether this service layer declares EJB roles is unknown."
            ),
            severity: DiagnosticSeverity::Note,
        });
        vec![]
    });
    let descriptor = files.iter().any(|f| f.ends_with("ejb-jar.xml"));
    if !has_signs(&projects) && !descriptor {
        return;
    }
    #[allow(unused_mut)] // tests drop classes from it
    let mut analysis = jvm_calls(ctx, &projects);
    #[cfg(test)]
    analysis
        .classes
        .retain(|c| !DROPPED.with(|d| d.borrow().contains(&c.name)));
    if analysis.methods.is_empty() {
        flow.diagnostics.push(not_read(&analysis));
        return;
    }
    let mut world = walk::World::new(ctx, &projects, &analysis, (&files, &mut scratch));
    world.gaps.extend(apps::failed_scopes(&analysis));
    let mut layers = Vec::new();
    for e in flow.endpoints.iter().filter(|e| handled(e)) {
        let site = flow.handler_site(e).map(|s| (s.file.as_str(), s.line));
        let mut found = world.endpoint(e, site);
        found.sort();
        found.dedup();
        found.truncate(MAX_LAYERS);
        layers.extend(found);
    }
    for (file, line, message) in world.gaps {
        flow.complete = false;
        flow.diagnostics.push(UiFlowDiagnostic {
            file,
            line,
            message,
            severity: DiagnosticSeverity::Gap,
        });
    }
    flow.service_layers.extend(layers);
    flow.service_layers.sort();
    flow.service_layers.dedup();
    flow.diagnostics.sort();
    flow.diagnostics.dedup();
}

#[cfg(test)]
thread_local! {
    /// Class names the tests take out of the call model (a library class).
    pub(crate) static DROPPED: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The Java call model, plus Kotlin's when the project has Kotlin sources. Not
/// `analyze_calls`: one unavailable provider (e.g. TypeScript) would empty it.
fn jvm_calls(ctx: &ExtractContext, projects: &BTreeMap<String, Project>) -> CallAnalysis {
    let mut analysis = svelo_semantic::analyze_java_calls(ctx.root, ctx.config);
    let kotlin = (projects.values().flat_map(|p| &p.1)).any(|s| s.rel.ends_with(".kt"));
    if kotlin {
        let k = svelo_semantic::backend_report(Lang::Kotlin, ctx.root, ctx.config);
        analysis.classes.extend(k.classes);
        analysis.methods.extend(k.methods);
        analysis.calls.extend(k.calls);
    }
    analysis
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet, VecDeque};
    use std::path::Path;

    use svelo_core::{
        AccessState, CallAnalysis, CallClass, CallMethod, Condition, Config, EndpointAccess,
        MethodCall, ServiceHow,
    };
    use svelo_flow_backend::ui_flow_backend::{Index, Out, Project};
    use svelo_flow_clike::source::Source;
    use svelo_flow_common::extract_ctx::ExtractContext;

    use super::{bean, body, ejb, walk};

    fn call_class(id: &str, name: &str, file: &str, line: u32) -> CallClass {
        CallClass {
            language: Some("java".into()),
            id: id.into(),
            name: name.into(),
            package: "app".into(),
            file: file.into(),
            graph_node: file.into(),
            line,
            kind: "class".into(),
            is_abstract: Some(false),
            visibility: Some("public".into()),
            supertypes: vec![],
            supertype_sites: None,
            declaration_files: None,
        }
    }

    fn call_method(id: &str, cls: &str, name: &str, file: &str, lines: (u32, u32)) -> CallMethod {
        CallMethod {
            id: id.into(),
            class_id: cls.into(),
            name: name.into(),
            signature: format!("{name}()"),
            file: file.into(),
            line: lines.0,
            end_line: Some(lines.1),
            is_static: false,
            complexity: None,
        }
    }

    fn project_call(from_m: Option<&str>, file: &str, line: u32) -> MethodCall {
        MethodCall {
            from_class: "Ctl".into(),
            from_method: from_m.map(str::to_string),
            to_class: Some("Svc".into()),
            to_method: Some("Svc#run".into()),
            target_label: "svc.run".into(),
            dispatch: "instance".into(),
            resolution: "project".into(),
            file: file.into(),
            line,
            column: 1,
            code: "svc.run()".into(),
        }
    }

    #[test]
    fn bean_submodule_classifies_beans_plain_and_advisability() {
        let spring_src = Source::new(
            "Svc.java".into(),
            "import org.springframework.stereotype.Service;\n@Service\nclass Svc {\n  private void secret() {}\n}\n",
        );
        let ejb_src = Source::new(
            "EjbSvc.java".into(),
            "import jakarta.ejb.Stateless;\nimport jakarta.annotation.security.*;\n@Stateless\n@RolesAllowed(\"USER\")\nclass EjbSvc {\n  @DenyAll\n  public void stop() {}\n}\n",
        );
        let cdi_src = Source::new(
            "CdiSvc.java".into(),
            "import jakarta.enterprise.context.ApplicationScoped;\n@ApplicationScoped\nclass CdiSvc {}\n",
        );
        let plain_src = Source::new("Plain.java".into(), "class Plain {}\n");
        let index = Index::new(
            [&spring_src, &ejb_src, &cdi_src, &plain_src].into_iter(),
            Default::default(),
        );

        let svc_decl = index.type_in(&spring_src, "Svc").unwrap();
        let ejb_decl = index.type_in(&ejb_src, "EjbSvc").unwrap();
        assert!(bean::bean_of(&spring_src, svc_decl, &index) == bean::Bean::Spring);
        assert!(bean::bean_of(&ejb_src, ejb_decl, &index) == bean::Bean::Ejb);
        assert!(
            bean::bean_of(&cdi_src, index.type_in(&cdi_src, "CdiSvc").unwrap(), &index)
                == bean::Bean::Cdi
        );
        assert!(
            bean::bean_of(
                &plain_src,
                index.type_in(&plain_src, "Plain").unwrap(),
                &index
            ) == bean::Bean::None
        );

        let stop_decl = index.methods_in(&ejb_src, "EjbSvc")[0];
        let mut gaps = vec![];
        assert_eq!(
            bean::plain(&mut gaps, &ejb_src, ejb_decl, stop_decl),
            Some(AccessState::Protected(Condition::Never))
        );
        assert!(gaps.is_empty());

        let secret = call_method("Svc#secret", "Svc", "secret", "Svc.java", (4, 4));
        assert!(
            bean::unadvisable(&spring_src, svc_decl, &secret)
                .is_some_and(|w| w.contains("private"))
        );
        assert_eq!(bean::simple("proj::pkg.Outer$Inner"), "Inner");
        assert_eq!(bean::arity_of("run(int,String)"), 2);
    }

    #[test]
    fn body_submodule_distinguishes_unconditional_and_guarded_calls() {
        let code = "class Ctl {\n  String ok() {\n    return svc.run();\n  }\n  String cond(boolean f) {\n    if (f) { return svc.run(); }\n    return \"\";\n  }\n  String afterReturn(boolean f) {\n    if (f) return \"\";\n    return svc.run();\n  }\n}\n";
        let src = Source::new("Ctl.java".into(), code);
        let mk = |n: &str, l: (u32, u32)| call_method(n, "Ctl", n, "Ctl.java", l);
        assert!(body::unconditional(
            &src,
            &mk("ok", (2, 4)),
            &project_call(None, "Ctl.java", 3)
        ));
        assert!(!body::unconditional(
            &src,
            &mk("cond", (5, 8)),
            &project_call(None, "Ctl.java", 6)
        ));
        assert!(!body::unconditional(
            &src,
            &mk("afterReturn", (9, 12)),
            &project_call(None, "Ctl.java", 11)
        ));
    }

    #[test]
    fn ejb_submodule_reads_descriptor_permissions_and_exclusions() {
        let tmp = tempfile::tempdir().unwrap();
        let xml = "<ejb-jar><assembly-descriptor><method-permission><role-name>ADMIN</role-name><method><ejb-name>OrdersBean</ejb-name><method-name>*</method-name></method></method-permission><exclude-list><method><ejb-name>OrdersBean</ejb-name><method-name>purge</method-name></method></exclude-list></assembly-descriptor></ejb-jar>";
        let rel = "mod-a/META-INF/ejb-jar.xml".to_string();
        let path = tmp.path().join(&rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, xml).unwrap();

        let jars = ejb::Jars::read(tmp.path(), &[rel], &["mod-a"]);
        assert!(jars.has("mod-a") && !jars.has("mod-b"));
        let names = vec!["OrdersBean".to_string()];
        assert!(matches!(
            jars.decide("mod-a", &names, "list"),
            ejb::Decision::State(AccessState::Protected(Condition::Role(ref r))) if r == "ADMIN"
        ));
        assert!(matches!(
            jars.decide("mod-a", &names, "purge"),
            ejb::Decision::State(AccessState::Protected(Condition::Never))
        ));
        assert!(matches!(
            jars.decide("mod-a", &["Other".into()], "list"),
            ejb::Decision::NoEntry
        ));
    }

    #[test]
    fn walk_submodule_resolves_enforced_and_conditional_service_layers() {
        let tmp = tempfile::tempdir().unwrap();
        let conf = Source::new(
            "Conf.java".into(),
            "import org.springframework.security.config.annotation.method.configuration.EnableMethodSecurity;\n@EnableMethodSecurity\nclass Conf {}\n",
        );
        let ctl = Source::new(
            "Ctl.java".into(),
            "import org.springframework.web.bind.annotation.RestController;\n@RestController\nclass Ctl {\n  String direct() {\n    return svc.run();\n  }\n  String guarded(boolean f) {\n    if (f) { return svc.run(); }\n    return \"\";\n  }\n}\n",
        );
        let svc = Source::new(
            "Svc.java".into(),
            "import org.springframework.stereotype.Service;\nimport org.springframework.security.access.prepost.PreAuthorize;\n@Service\nclass Svc {\n  @PreAuthorize(\"hasRole('ADMIN')\")\n  public String run() { return \"\"; }\n}\n",
        );
        let projects: BTreeMap<String, Project> =
            BTreeMap::from([(String::new(), (None, vec![conf, ctl, svc], false))]);
        let analysis = CallAnalysis {
            status: "ready".into(),
            classes: vec![
                call_class("Ctl", "app.Ctl", "Ctl.java", 3),
                call_class("Svc", "app.Svc", "Svc.java", 4),
            ],
            methods: vec![
                call_method("Ctl#direct", "Ctl", "direct", "Ctl.java", (4, 6)),
                call_method("Ctl#guarded", "Ctl", "guarded", "Ctl.java", (7, 10)),
                call_method("Svc#run", "Svc", "run", "Svc.java", (6, 6)),
            ],
            calls: vec![
                project_call(Some("Ctl#direct"), "Ctl.java", 5),
                project_call(Some("Ctl#guarded"), "Ctl.java", 8),
            ],
            ..Default::default()
        };
        let cfg = Config::default();
        let ctx = ExtractContext::new(tmp.path(), &cfg);
        let mut scratch = Out::scratch();
        let mut world = walk::World::new(&ctx, &projects, &analysis, (&[], &mut scratch));
        let ep = |handler: &str, line: u32| EndpointAccess {
            method: "GET".into(),
            path: "/orders".into(),
            access: AccessState::Open,
            application: None,
            file: "Ctl.java".into(),
            line,
            source: "spring".into(),
            handler: Some(handler.into()),
            sends: vec![],
        };
        let direct = world.endpoint(&ep("Ctl.direct", 4), None);
        assert_eq!(direct.len(), 1, "{direct:?}");
        assert_eq!(direct[0].how, ServiceHow::Enforced);
        assert_eq!(
            direct[0].state,
            AccessState::Protected(Condition::Role("ROLE_ADMIN".into()))
        );
        let guarded = world.endpoint(&ep("Ctl.guarded", 7), None);
        assert_eq!(guarded.len(), 1, "{guarded:?}");
        assert_eq!(guarded[0].how, ServiceHow::PathOnly);
    }

    fn submodule_edges(files: &BTreeMap<String, String>) -> BTreeMap<String, BTreeSet<String>> {
        let mut edges: BTreeMap<String, BTreeSet<String>> =
            files.keys().map(|f| (f.clone(), BTreeSet::new())).collect();
        for (file, text) in files {
            for raw in text.lines() {
                let line = raw.split("//").next().unwrap_or("").trim();
                let Some(rest) = line.strip_prefix("use super::") else {
                    continue;
                };
                let target = format!(
                    "{}.rs",
                    rest.split([':', ';', '{', ' ']).next().unwrap_or("").trim()
                );
                assert!(
                    files.contains_key(&target),
                    "{file} imports parent via `{line}`"
                );
                if target != *file {
                    edges.get_mut(file).unwrap().insert(target);
                }
            }
        }
        edges
    }

    #[test]
    fn submodules_are_extracted_and_acyclic() {
        let src_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let facade = std::fs::read_to_string(src_dir.join("ui_flow_service.rs")).unwrap();
        assert!(
            facade.lines().count() < 500,
            "ui_flow_service.rs has {} LOC",
            facade.lines().count()
        );

        let sub_dir = src_dir.join("ui_flow_service");
        let mut files = BTreeMap::new();
        for name in ["apps.rs", "bean.rs", "body.rs", "ejb.rs", "walk.rs"] {
            let path = sub_dir.join(name);
            assert!(path.is_file(), "missing submodule {}", path.display());
            files.insert(name.to_string(), std::fs::read_to_string(&path).unwrap());
        }
        let edges = submodule_edges(&files);
        let mut indeg: BTreeMap<String, usize> = files.keys().map(|f| (f.clone(), 0)).collect();
        for to in edges.values().flatten() {
            *indeg.get_mut(to).unwrap() += 1;
        }
        let mut q: VecDeque<String> = indeg
            .iter()
            .filter(|(_, d)| **d == 0)
            .map(|(f, _)| f.clone())
            .collect();
        let mut visited = 0;
        while let Some(u) = q.pop_front() {
            visited += 1;
            for v in &edges[&u] {
                let d = indeg.get_mut(v).unwrap();
                *d -= 1;
                if *d == 0 {
                    q.push_back(v.clone());
                }
            }
        }
        assert_eq!(
            visited,
            files.len(),
            "cycle in ui_flow_service/: {edges:#?}"
        );
    }
}
