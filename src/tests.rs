use super::*;

fn analyse(src: &str) -> Report {
    let mut r = Report::new();
    r.add_source("test.rs", "", src);
    r.finish()
}

/// Lines and conversions are checked separately; shape tests compare the rest.
fn no_lines(nodes: &mut [Node]) {
    for n in nodes {
        match n {
            Node::Step {
                line, conversions, ..
            } => {
                *line = 0;
                conversions.clear();
            }
            Node::Fail { line, .. }
            | Node::Panic { line, .. }
            | Node::Swallow { line, .. }
            | Node::Recover { line, .. }
            | Node::Unrecorded { line, .. }
            | Node::Jump { line, .. } => *line = 0,
            Node::Convert {
                line, conversions, ..
            } => {
                *line = 0;
                conversions.clear();
            }
            Node::Branch { arms, .. } => arms.iter_mut().for_each(|a| no_lines(&mut a.body)),
            Node::Scope { body, .. } | Node::Block { body, .. } => no_lines(body),
            Node::Loop { head, body, .. } => {
                no_lines(head);
                no_lines(body);
            }
            Node::Succeed => {}
        }
    }
}

fn nodes(src: &str, id: &str) -> Vec<Node> {
    let mut n = analyse(src)
        .functions
        .into_iter()
        .find(|f| f.id == id)
        .unwrap()
        .nodes;
    no_lines(&mut n);
    n
}

#[test]
fn a_result_handled_without_anything_fallible_is_a_recovery() {
    let src = "fn f() { if let Err(e) = a() { log(e); } if let Ok(v) = b().await { use_it(v); } }
        fn g() -> Result<(), E> { if let Err(e) = a() { return Err(e); } Ok(()) }
        fn h() { match x() { Some(v) => v, None => 0 }; }";
    let recover = |name: &str, how: &str, arm: &str| Node::Recover {
        name: name.into(),
        how: how.into(),
        arms: vec![arm.into()],
        line: 0,
    };
    // `log` is a plain function, and `if let Ok` without `else` ignores the
    // error: neither records it.
    let unrecorded = |name: &str, how: &str| Node::Unrecorded {
        name: name.into(),
        how: how.into(),
        line: 0,
        confidence: Confidence::Certain,
        allowed: None,
    };
    assert_eq!(
        nodes(src, "f"),
        vec![
            recover("a", "if let Err", "Err(e)"),
            unrecorded("a", "if let Err"),
            recover("b", "if let Ok", "Ok(v)"),
            unrecorded("b", "if let Ok"),
        ]
    );
    // A handler that fails is drawn as the fork it is.
    assert!(matches!(nodes(src, "g")[0], Node::Branch { .. }));
    // `Option` carries no error to handle.
    assert!(nodes(src, "h").is_empty());
}

#[test]
fn a_match_that_hands_the_error_back_is_a_step() {
    let src = "fn a() -> Result<u32, E> { Ok(1) }
        fn f() -> Result<u32, E> { match a() { Ok(v) => Ok(v), err => err } }
        fn g() -> Result<u32, E> { log(); match a() { Ok(v) => Ok(v), err => { log(&err); err } } }
        fn h() -> Result<u32, E> { let r = match a() { Ok(v) => Ok(v), err if retry() => err, _ => Ok(0) }; Ok(1) }";
    assert_eq!(nodes(src, "f"), vec![step("a", "E")]);
    assert_eq!(nodes(src, "g"), vec![step("a", "E")]);
    // Bindings in inner scopes leave the returned error alone.
    for arm in [
        "{ { let err = 0; log(err); } err }",
        "{ run(|err| log(err)); err }",
        "{ for err in list() { log(err); } err }",
        "{ if let Some(err) = other() { log(err); } err }",
        "{ match other() { err => log(err) } err }",
    ] {
        let f = format!(
            "{src} fn s() -> Result<u32, E> {{ match a() {{ Ok(v) => Ok(v), err => {arm} }} }}"
        );
        assert_eq!(nodes(&f, "s"), vec![step("a", "E")], "{arm}");
    }
    // An inner scope that assigns the outer binding still changes it.
    let f = format!(
        "{src} fn t() -> Result<u32, E> {{ match a() {{ Ok(v) => Ok(v), mut err => {{ {{ err = Ok(0); }} err }} }} }}"
    );
    assert!(nodes(&f, "t").is_empty());
    // A success handed back carries no error: the `Err` arm handles it.
    let j = nodes(
        &format!(
            "{src} fn j() -> Result<u32, E> {{ match a() {{ ok @ Ok(_) => ok, Err(_) => Ok(0) }} }}"
        ),
        "j",
    );
    // `Ok(0)` stands in for the error, and nothing records it.
    assert!(
        matches!(j[..], [Node::Recover { .. }, Node::Unrecorded { .. }]),
        "{j:?}"
    );
    // Bindings on both sides: the error one goes back.
    let k = nodes(
        &format!(
            "{src} fn k() -> Result<u32, E> {{ match a() {{ ok @ Ok(_) => ok, e @ Err(_) => e }} }}"
        ),
        "k",
    );
    assert_eq!(k, vec![step("a", "E")]);
    // A guard decides which errors go back: a fork with the step on that arm.
    let i = nodes(
        &format!(
            "{src} fn i(r: bool) -> Result<u32, E> {{ match a() {{ Ok(v) => Ok(v), err if r => err, _ => Ok(0) }} }}"
        ),
        "i",
    );
    let Node::Branch { arms, .. } = &i[0] else {
        panic!("{i:?}")
    };
    assert_eq!(arms[1].label, "err if r");
    assert_eq!(arms[1].body, vec![step("a", "E")]);
    assert!(arms[2].body.is_empty());
    // Bound to a local, the error stays here.
    assert!(matches!(nodes(src, "h")[0], Node::Recover { .. }));
}

fn step(name: &str, error: &str) -> Node {
    Node::Step {
        name: name.into(),
        error: Some(error.into()),
        source: ErrorSource::Callee,
        conversions: vec![],
        line: 0,
    }
}

fn via_enclosing(name: &str, error: &str) -> Node {
    Node::Step {
        name: name.into(),
        error: Some(error.into()),
        source: ErrorSource::Enclosing,
        conversions: vec![],
        line: 0,
    }
}

fn arm(label: &str, body: Vec<Node>) -> Arm {
    Arm {
        label: label.into(),
        body,
    }
}

fn fail(error: &str) -> Node {
    Node::Fail {
        error: error.into(),
        line: 0,
    }
}

#[test]
fn linear_railway() {
    let n = nodes(include_str!("../examples/transfer.rs"), "transfer");
    assert_eq!(
        n,
        [
            step("validate", "ValidationError"),
            step("fetch_rate", "RateUnavailableError"),
            step("convert", "InsufficientFundsError"),
            step("provider.execute", "TransferError"),
        ]
    );
    let out = render("transfer", &n);
    assert!(out.contains("flowchart LR") && out.contains("Done((Success))"));
    assert_eq!(out.matches("-->|err|").count(), 4);
}

#[test]
fn branches_and_early_returns() {
    let n = nodes(include_str!("../examples/checkout.rs"), "checkout");
    assert_eq!(
        n,
        [
            step("price", "PriceError"),
            Node::Branch {
                label: "if total > user.limit".into(),
                arms: vec![
                    arm("yes", vec![fail("AppError::OverLimit")]),
                    arm("no", vec![])
                ],
            },
            Node::Branch {
                label: "match user.method".into(),
                arms: vec![
                    arm("Method::Card", vec![step("charge_card", "CardDeclined")]),
                    arm(
                        "Method::Wallet",
                        vec![
                            step("load_wallet", "WalletError"),
                            step("debit", "WalletError")
                        ]
                    ),
                    arm("Method::Invoice", vec![Node::Succeed]),
                ],
            },
            step("send_email", "EmailError"),
        ]
    );
    let out = render("checkout", &n);
    // Card and Wallet rejoin at send_email; Invoice short-circuits to Done.
    let into_send_email = out.lines().filter(|l| l.ends_with("-->|ok| S12")).count();
    assert_eq!(into_send_email, 2, "{out}");
    assert!(out.contains("|\"Method::Invoice\"| Done"), "{out}");
    assert!(out.contains("|\"no\"| D"), "{out}"); // empty else arm flows to next fork
}

#[test]
fn wrapper_closures_aliases_tail_err_and_option() {
    let src = include_str!("../examples/wrappers.rs");
    let save = nodes(src, "save");
    assert_eq!(
        save,
        [Node::Scope {
            label: "traced".into(),
            body: vec![
                step("load", "anyhow_like::Error"),
                Node::Branch {
                    label: "match commit(v)".into(),
                    arms: vec![arm("Ok(())", vec![]), arm("Err(e)", vec![fail("e")])],
                },
            ],
        }]
    );
    assert_eq!(nodes(src, "first"), [via_enclosing("xs.first", "None")]);
    // impl method; external callee falls back to what `?` converts into
    assert_eq!(
        nodes(src, "Server::start"),
        [
            step("Listener::bind", "io::Error"),
            via_enclosing("env::var", "io::Error")
        ]
    );
    let out = render("save", &save);
    assert!(
        out.contains("subgraph G1[\"traced\"]") && out.contains("  end\n"),
        "{out}"
    );
    let out = render("start", &nodes(src, "Server::start"));
    assert!(out.contains("\"→ io::Error\""), "{out}");
}

const COLLIDING: &str = r#"
struct A; struct B; struct C;
impl A { fn run(&self) -> Result<(), AErr> { Ok(()) } fn go(&self) -> Result<(), Top> { self.run()?; Ok(()) } }
impl B { fn run() -> Result<(), BErr> { Ok(()) } }
fn by_type() -> Result<(), Top> { B::run()?; Ok(()) }
fn ambiguous(x: X) -> Result<(), Top> { x.run()?; Ok(()) }
fn foreign() -> Result<(), Top> { Foreign::run()?; Ok(()) }
"#;

#[test]
fn same_named_methods_do_not_collide() {
    assert_eq!(nodes(COLLIDING, "A::go"), [step("self.run", "AErr")]);
    assert_eq!(nodes(COLLIDING, "by_type"), [step("B::run", "BErr")]);
    assert_eq!(
        nodes(COLLIDING, "ambiguous"),
        [via_enclosing("x.run", "Top")]
    );
    assert_eq!(
        nodes(COLLIDING, "foreign"),
        [via_enclosing("Foreign::run", "Top")]
    );
}

#[test]
fn finds_every_fn_with_a_stable_id() {
    let r = analyse(
        r#"
        mod net { pub struct T; impl T { fn a(&self) {} } fn free() {} }
        trait Tr { fn with_body(&self) {} fn no_body(&self); }
        impl From<A> for X { fn from(a: A) -> Self { X } }
        impl From<B> for X { fn from(b: B) -> Self { X } }
        fn outer() { fn inner() {} }
        #[cfg(unix)] fn twin() {}
        #[cfg(windows)] fn twin() {}
        #[test] fn a_test() {}
        #[cfg(test)] mod tests { fn helper() {} }
        #[cfg(all(test, feature = "any"))] mod stubs { fn helper() {} }
        #[cfg(any(test, feature = "test-utils"))] mod support { fn helper() {} }
        #[cfg(feature = "latest")] fn name_contains_test() {}
        #[cfg(feature = "test")] fn named_test() {}
        #[cfg(any(test, test_like))] fn not_only_tests() {}
        #[cfg(any(test, unix))] fn also_unix() {}
        #[cfg(any(test, feature = "default"))] fn also_a_feature() {}
        #[cfg(not(test))] fn real() {}
        #[cfg(not(all(test, unix)))] fn real2() {}
        "#,
    );
    let ids: Vec<_> = r.functions.iter().map(|f| f.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "net::T::a",
            "net::free",
            "Tr::with_body",
            "Tr::no_body",
            "<X as From<A>>::from",
            "<X as From<B>>::from",
            "outer",
            "outer::inner",
            "twin",
            "twin#2",
            "support::helper",
            "name_contains_test",
            "named_test",
            "not_only_tests",
            "also_unix",
            "also_a_feature",
            "real",
            "real2",
        ]
    );
}

#[test]
fn module_paths() {
    assert_eq!(module_of(Path::new("lib.rs")), "");
    assert_eq!(module_of(Path::new("src/main.rs")), "");
    assert_eq!(module_of(Path::new("net/mod.rs")), "net");
    assert_eq!(module_of(Path::new("src/net/tcp.rs")), "net::tcp");
    assert_eq!(
        module_of(Path::new("billing-api/src/client/pool.rs")),
        "billing-api::client::pool"
    );
    assert_eq!(module_of(Path::new("billing/src/lib.rs")), "billing");
}

#[test]
fn nested_fn_is_not_part_of_the_outer_railway() {
    let src = "fn a() -> Result<(), E> { fn b() -> Result<(), F> { c()?; Ok(()) } d()?; Ok(()) }";
    assert_eq!(nodes(src, "a"), [via_enclosing("d", "E")]);
    assert_eq!(nodes(src, "a::b"), [via_enclosing("c", "F")]);
}

#[test]
fn let_else_keeps_the_rest_of_the_function() {
    let src = "fn f(x: Option<u32>) -> Result<(), E> { let Some(y) = x else { return Err(E); }; g()?; Ok(()) }";
    let n = nodes(src, "f");
    assert_eq!(
        n,
        [
            Node::Branch {
                label: "let Some(y) = x else".into(),
                arms: vec![arm("else", vec![fail("E")]), arm("matched", vec![])]
            },
            via_enclosing("g", "E"),
        ]
    );
    let out = render("f", &n);
    assert!(out.contains("|\"matched\"| S"), "{out}");
}

#[test]
fn async_block_does_not_exit_the_enclosing_fn() {
    let src = "fn f() -> Result<(), E> { spawn(async move { g()?; Ok(()) }); let h = async { i()?; Ok(()) }; Ok(()) }";
    let unknown = |name: &str| Node::Step {
        name: name.into(),
        error: None,
        source: ErrorSource::Unknown,
        conversions: vec![],
        line: 0,
    };
    assert_eq!(
        nodes(src, "f"),
        [
            Node::Scope {
                label: "spawn".into(),
                body: vec![unknown("g")]
            },
            Node::Scope {
                label: "async block".into(),
                body: vec![unknown("i")]
            },
        ]
    );
}

#[test]
fn macro_try_is_counted_not_guessed() {
    let r = analyse("fn f() -> Result<(), E> { a()?; ready!(b()?, c()?); Ok(()) }");
    assert_eq!(r.functions[0].macro_try, 2);
    assert_eq!((r.coverage.steps, r.coverage.macro_try), (1, 2));
}

fn findings_in<'a>(r: &'a Report, id: &str) -> Vec<&'a Finding> {
    r.findings
        .iter()
        .filter(|f| f.function.as_deref() == Some(id))
        .collect()
}

fn no_trace(r: &Report, id: &str) -> usize {
    findings_in(r, id)
        .iter()
        .filter(|f| f.rule == NO_TRACE)
        .count()
}

#[test]
fn an_error_stored_for_the_caller_is_handed_on() {
    let src = r#"
        fn collected(out: &mut Vec<String>) { if let Err(e) = a() { out.push(e.to_string()); } }
        fn formatted(inv: &mut Inv) { match a() { Ok(_) => {}, Err(e) => inv.problems.push(format!("a: {e}")) } }
        fn wrapped(r: &mut Report) { if let Err(e) = a() { r.status = Failed; r.signals.push(Signal::new(High, e)); } }
        fn debug_capture(out: &mut Vec<String>) { if let Err(err) = a() { out.push(format!("{err:?}")); } }
        fn assigned(s: &mut S) { if let Err(e) = a() { s.last = Some(e); } }
        fn catch_all(out: &mut Vec<String>) { match a() { Ok(v) => use_it(v), other => out.push(format!("{other:?}")) } }
        fn nested(out: &mut Vec<E>) { match a() { Ok(_) => {}, Err(e) => match kind() { K::A => out.push(e), K::B => out.insert(0, e) } } }
        fn one_branch(out: &mut Vec<E>) { if let Err(e) = a() { if fatal() { out.push(e); } } }
        fn other_value(out: &mut Vec<u32>) { if let Err(e) = a() { out.push(0); } }
        fn local_assign() { if let Err(e) = a() { let mut x = None; x = Some(e); } }
        fn wrong_name(out: &mut Vec<String>) { if let Err(e) = a() { out.push(format!("{ee}")); } }
        fn ok_binding(out: &mut Vec<u32>) { match a() { Ok(v) => out.push(v), Err(_) => retry() } }
        fn deref_out(out: &mut Option<E>) { if let Err(e) = a() { *out = Some(e); } }
        fn local_push(e2: E) { if let Err(e) = a() { let mut seen = Vec::new(); seen.push(e); } }
        fn local_field() { match a() { Ok(_) => {}, Err(e) => { let mut r = R::default(); r.err = Some(e); } } }
        fn plain_literal(out: &mut Vec<String>) { if let Err(e) = a() { out.push("failed: {e}".to_string()); } }
    "#;
    let r = analyse(src);
    for id in [
        "collected",
        "formatted",
        "wrapped",
        "debug_capture",
        "assigned",
        "catch_all",
        "nested",
        "deref_out",
    ] {
        assert_eq!(
            no_trace(&r, id),
            0,
            "{id} stores the error where the caller sees it"
        );
    }
    for id in [
        "one_branch",
        "other_value",
        "local_assign",
        "wrong_name",
        "ok_binding",
        "plain_literal",
        "local_push",
        "local_field",
    ] {
        assert_eq!(
            no_trace(&r, id),
            1,
            "{id} still drops the error on some path"
        );
    }
}

#[test]
fn a_pattern_that_names_one_error_handles_it_on_purpose() {
    let src = r#"
        fn variant() -> Option<u32> { match load() { Ok(v) => Some(v), Err(LoadError::NotInitialised) => None, Err(e) => return Some(fail(e)) } }
        fn with_fields() -> u32 { match load() { Ok(v) => v, Err(Error::Io(_)) => 0, Err(e) => panic!("{e}") } }
        fn imported_unit() -> u32 { match load() { Ok(v) => v, Err(NotFound) => 0, Err(e) => panic!("{e}") } }
        fn bound() -> u32 { match load() { Ok(v) => v, e @ Err(Kind::Busy) => retry(e), Err(e) => panic!("{e}") } }
        fn either() -> u32 { match load() { Ok(v) => v, Err(Kind::Busy | Kind::Again) => 0, Err(e) => panic!("{e}") } }
        fn or_arms() -> u32 { match load() { Ok(v) => v, Err(Kind::Busy) | Err(Kind::Again) => 0, Err(e) => panic!("{e}") } }
        fn if_let_variant() -> Option<u32> { if let Err(LoadError::NotInitialised) = load() { return None; } Some(1) }
        fn literal() -> u32 { match code() { Ok(v) => v, Err(404) => 0, Err(e) => panic!("{e}") } }

        fn catch_all_binding() -> u32 { match load() { Ok(v) => v, Err(e) => 0 } }
        fn catch_all_wild() -> u32 { match load() { Ok(v) => v, Err(_) => 0 } }
        fn variant_then_drop() -> u32 { match load() { Ok(v) => v, Err(Kind::Busy) => 0, Err(_) => 1 } }
        fn mixed_or() -> u32 { match load() { Ok(v) => v, Err(Kind::Busy) | Err(_) => 0 } }
        fn if_let_any() { if let Err(e) = load() { retry(); } }
        fn rest() -> u32 { match load() { Ok(v) => v, Err(..) => 0 } }
        fn by_ref() -> u32 { match load() { Ok(v) => v, Err(&e) => 0 } }
        fn bound_wild() -> u32 { match load() { Ok(v) => v, Err(e @ _) => 0 } }
        fn nested_or() -> u32 { match load() { Ok(v) => v, Err(Kind::Busy | _) => 0 } }
        fn whole_struct() -> u32 { match load() { Ok(v) => v, Err(Error { .. }) => 0 } }
        fn whole_tuple() -> u32 { match load() { Ok(v) => v, Err(Error(_, _)) => 0 } }
        fn module_struct() -> u32 { match load() { Ok(v) => v, Err(io::Error { .. }) => 0 } }
        fn crate_tuple() -> u32 { match load() { Ok(v) => v, Err(crate::Error(e)) => 0 } }
        fn slice() -> u32 { match load() { Ok(v) => v, Err([..]) => 0 } }
        fn if_let_rest() { if let Err(..) = load() { retry(); } }
        fn if_let_struct() { if let Err(io::Error { .. }) = load() { retry(); } }
    "#;
    let r = analyse(src);
    let no_trace = |id: &str| {
        findings_in(&r, id)
            .iter()
            .filter(|f| f.rule == NO_TRACE)
            .count()
    };
    for id in [
        "variant",
        "with_fields",
        "imported_unit",
        "bound",
        "either",
        "or_arms",
        "if_let_variant",
        "literal",
    ] {
        assert_eq!(no_trace(id), 0, "{id} picks out one error");
    }
    for id in [
        "catch_all_binding",
        "catch_all_wild",
        "variant_then_drop",
        "mixed_or",
        "if_let_any",
        "rest",
        "by_ref",
        "bound_wild",
        "nested_or",
        "whole_struct",
        "whole_tuple",
        "module_struct",
        "crate_tuple",
        "slice",
        "if_let_rest",
        "if_let_struct",
    ] {
        assert_eq!(no_trace(id), 1, "{id} takes any error and drops it");
    }
}

#[test]
fn a_guard_that_picks_out_an_error_handles_it_on_purpose() {
    let src = r#"
        fn absent() -> Option<String> { match read() { Ok(s) => Some(s), Err(e) if e.kind() == NotFound => None, Err(e) => return Err(e) } }
        fn transient() { match a() { Ok(_) => {}, Err(e) if e.is_timeout() => retry(), Err(e) => panic!("{e}") } }
        fn unrelated_guard() { match a() { Ok(_) => {}, Err(e) if flag() => retry(), Err(e) => panic!("{e}") } }
    "#;
    let r = analyse(src);
    assert_eq!(no_trace(&r, "absent"), 0);
    assert_eq!(no_trace(&r, "transient"), 0);
    assert_eq!(
        no_trace(&r, "unrelated_guard"),
        1,
        "the guard doesn't look at the error"
    );
}

#[test]
fn an_error_turned_into_the_handlers_value_goes_on() {
    let src = r#"
        fn to_exit() -> ExitCode { match run() { Ok(c) => c, Err(e) => { eprintln!("{e}"); ExitCode::from(e.code()) } } }
        fn to_message() -> Option<Value> { match load() { Ok(_) => None, Err(e) => Some(json!({"message": e.to_string()})) } }
        fn converted() -> String { match a() { Ok(v) => v, Err(e) => e.to_string() } }
        fn notified() { match a() { Ok(_) => {}, Err(e) => notify(e) } }
        fn printed_value() { match a() { Ok(_) => {}, Err(e) => eprintln!("{e}") } }
        fn predicate() -> bool { match a() { Ok(_) => false, Err(e) => e.is_timeout() } }
        fn constant() -> u32 { match a() { Ok(v) => v, Err(e) => 0 } }
    "#;
    let r = analyse(src);
    for id in ["to_exit", "to_message", "converted"] {
        assert_eq!(no_trace(&r, id), 0, "{id}");
    }
    for id in ["notified", "printed_value", "predicate", "constant"] {
        assert_eq!(no_trace(&r, id), 1, "{id}");
    }
}

#[test]
fn an_error_handled_without_a_trace_is_a_finding() {
    let src = "use log::info;
        use tracing::{debug, warn as tw};
        fn plain() { if let Err(e) = a() { retry(); } }
        fn printed() { if let Err(e) = a() { eprintln!(\"{e}\"); } }
        fn matched() -> u32 { match a() { Ok(v) => v, Err(_) => 0 } }
        fn ignored() { if let Ok(v) = a() { use_it(v); } }
        fn ok_arm_logs() { match send() { Ok(()) => tracing::info!(\"sent\"), Err(_) => retry() } }
        fn deferred() { if let Err(e) = a() { let later = || tracing::error!(\"{e}\"); retry(); } }
        fn early_return() { if let Err(_) = send() { return; } done(); }
        fn in_a_loop() { for x in xs() { if let Err(_) = send(x) { continue; } } }
        fn log_crate() { if let Err(e) = a() { log::warn!(\"{e}\"); } }
        fn imported_log() { if let Err(e) = a() { info!(\"{e}\"); } }
        fn warned() { if let Err(e) = a() { tracing::warn!(error = %e, \"a failed\"); } }
        fn imported() { if let Err(e) = a() { debug!(\"{e}\"); } }
        fn renamed() { if let Err(e) = a() { tw!(\"{e}\"); } }
        fn else_records() { if let Ok(v) = a() { use_it(v); } else { tracing::warn!(\"a failed\"); } }
        fn on_span(ctx: &Ctx) { if let Err(e) = a() { ctx.record_error(&e); } }
        fn autotel_fn() { if let Err(e) = a() { autotel::warn(\"a failed\"); } }
        fn handed_back() -> Result<(), E> { if let Err(e) = a() { return Err(e.into()); } Ok(()) }
        fn match_handed_back() -> Result<u32, E> { let v = match a() { Ok(v) => v, Err(e) => return Err(e) }; Ok(v) }
        fn unresolved() { if let Err(e) = a() { error!(\"{e}\"); } }
        fn allowed() {
            // errpath: allow(no-trace) a miss here is retried on the next tick
            if let Err(e) = a() { retry(); }
        }";
    let r = analyse(src);
    let rules = |id: &str| -> Vec<(Confidence, Option<&str>)> {
        findings_in(&r, id)
            .iter()
            .filter(|f| f.rule == NO_TRACE)
            .map(|f| (f.confidence, f.allowed.as_deref()))
            .collect()
    };
    let flagged = [
        "plain",
        "printed",
        "matched",
        "ignored",
        "ok_arm_logs",
        "deferred",
        "early_return",
        "in_a_loop",
        "log_crate",
        "imported_log",
    ];
    for id in flagged {
        assert_eq!(rules(id), [(Confidence::Certain, None)], "{id}");
    }
    let recorded = [
        "warned",
        "imported",
        "renamed",
        "else_records",
        "on_span",
        "autotel_fn",
        "handed_back",
        "match_handed_back",
    ];
    for id in recorded {
        assert!(rules(id).is_empty(), "{id}: {:?}", rules(id));
    }
    // `error!` with no `use` could be `log`'s, so it's flagged as possible.
    assert_eq!(rules("unresolved"), [(Confidence::Possible, None)]);
    assert_eq!(
        rules("allowed"),
        [(
            Confidence::Certain,
            Some("a miss here is retried on the next tick")
        )]
    );
    let message = |id: &str| findings_in(&r, id)[0].message.clone();
    assert_eq!(
        message("plain"),
        "`if let Err` handles the error from `a` without recording it"
    );
    assert_eq!(
        message("ignored"),
        "`if let Ok` ignores the error from `a` without recording it"
    );
    assert!(message("unresolved").contains("may be the `log` crate's"));
}

#[test]
fn every_path_through_a_handler_must_record() {
    let src = "fn conditional_exit() -> Result<(), E> {
            if let Err(e) = send() { if should_fail() { return Err(e); } retry(); }
            Ok(())
        }
        fn both_paths_covered() -> Result<(), E> {
            if let Err(e) = send() { if should_fail() { return Err(e); } tracing::warn!(\"retrying\"); }
            Ok(())
        }
        fn record_then_return() { if let Err(e) = send() { tracing::warn!(\"gave up\"); return; } }
        fn return_before_record() { if let Err(e) = send() { if quiet() { return; } tracing::warn!(\"x\"); } }
        fn fallback() -> Result<u32, E> { match a() { Ok(v) => Ok(v), Err(_) => backup() } }
        fn fallback_try() -> Result<u32, E> { let v = match a() { Ok(v) => v, Err(_) => backup()? }; Ok(v) }
        fn panics() { if let Err(e) = send() { panic!(\"{e}\") } }
        fn match_inside() -> Result<(), E> {
            if let Err(e) = send() { match kind() { Fatal => return Err(e), _ => {} } }
            Ok(())
        }
        fn err_kept_local() {
            if let Err(e) = send() { let _saved: Result<(), E> = Err(e); retry(); }
        }
        fn err_statement() { if let Err(e) = send() { Err::<(), _>(e); } }
        fn short_circuit() { if let Err(e) = send() { enabled() && { tracing::warn!(\"{e}\"); true }; } }
        fn nested_short_circuit() { if let Err(e) = send() { note(enabled() || { tracing::warn!(\"{e}\"); true }); } }
        fn records_then_checks() { if let Err(e) = send() { tracing::warn!(\"{e}\") ; let _ = enabled() && other(); } }
        fn records_in_args() { if let Err(e) = send() { note(span().record_error(&e)); } }
        fn consumed_err() { if let Err(e) = send() { return discard(Err(e)); } }
        fn consumed_by_method() -> Result<(), E> { match send() { Ok(()) => Ok(()), Err(e) => sink.take(Err(e)) } }
        fn struct_field() {
            if let Err(e) = send() { let c = Config { flag: if enabled() { tracing::warn!(\"{e}\"); true } else { false } }; use_it(c); }
        }
        fn struct_field_always() { if let Err(e) = send() { let c = Config { flag: { tracing::warn!(\"{e}\"); true } }; use_it(c); } }
        fn struct_carrier() -> Out { match send() { Ok(()) => Out { r: Ok(()) }, Err(e) => Out { r: Err(e) } } }
        fn exit_in_err_arg() -> Result<(), E> {
            if let Err(e) = send() { return Err({ if skip() { return Ok(()); } e }); }
            Ok(())
        }
        fn exit_in_try_arg() -> Result<(), E> { if let Err(e) = send() { Err({ if skip() { return Ok(()); } e })?; } Ok(()) }
        fn loop_records() { if let Err(e) = send() { loop { tracing::warn!(\"{e}\"); break; } } }
        fn loop_breaks_first() { if let Err(e) = send() { loop { if done() { break; } tracing::warn!(\"{e}\"); } } }
        fn loop_returns() { if let Err(e) = send() { loop { if done() { return; } tracing::warn!(\"{e}\"); break; } } }
        fn loop_retries() { if let Err(e) = send() { loop { if again() { continue; } tracing::warn!(\"{e}\"); break; } } }
        fn while_may_skip() { if let Err(e) = send() { while more() { tracing::warn!(\"{e}\"); } } }
        fn while_cond_records() { if let Err(e) = send() { while { tracing::warn!(\"{e}\"); more() } { step(); } } }
        fn for_may_skip() { if let Err(e) = send() { for x in xs() { tracing::warn!(\"{x}\"); } } }
        fn generic_err() -> Result<(), E> { if let Err(e) = send() { return Err::<(), E>(e); } Ok(()) }
        fn qualified_err() -> Result<(), E> { if let Err(e) = send() { return std::result::Result::Err(e); } Ok(()) }
        fn result_err() -> Result<(), E> { match send() { Ok(()) => Ok(()), Err(e) => Result::Err(e) } }
        fn alias_err() -> R<()> { if let Err(e) = send() { return R::Err(e); } Ok(()) }
        fn io_result_err() -> io::Result<()> { match send() { Ok(()) => Ok(()), Err(e) => io::Result::Err(e) } }
        fn renamed_err() -> Result<(), E> { use std::result::Result::Err as Fail; if let Err(e) = send() { return Fail(e); } Ok(()) }
        fn renamed_other() -> Result<(), E> { use other::wrap as Fail; if let Err(e) = send() { return Fail(e); } Ok(()) }
        fn exit_in_macro_arg() { if let Err(e) = send() { println!(\"{}\", { if skip() { return; } 1 }); tracing::warn!(\"{e}\"); } }
        fn try_in_macro_arg() -> Result<(), E> { if let Err(e) = send() { println!(\"{}\", backup()?); tracing::warn!(\"{e}\"); } Ok(()) }
        fn short_circuit_in_macro() { if let Err(e) = send() { assert!(ok() || { tracing::warn!(\"{e}\"); true }); } }
        fn records_in_macro_arg() { if let Err(e) = send() { println!(\"{}\", span().record_error(&e)); } }
        fn records_in_debug_assert() { if let Err(e) = send() { debug_assert!(span().record_error(&e)); } }
        fn try_unwraps_ok() { if let Err(e) = send() { let _saved: Result<(), ()> = Ok::<_, ()>(Err::<(), _>(e))?; } }
        fn try_err() -> Result<(), E> { if let Err(e) = send() { Err::<(), _>(e)?; } Ok(()) }
        fn guard_exits() {
            if let Err(e) = send() {
                match 0 { _ if { if skip() { return; } true } => tracing::warn!(\"{e}\"), _ => tracing::warn!(\"{e}\") }
            }
        }
        fn guard_records() {
            if let Err(e) = send() { match 0 { _ if { tracing::warn!(\"{e}\"); true } => {}, _ => tracing::warn!(\"{e}\") } }
        }
        fn stringified() { if let Err(e) = send() { let _text = stringify!({ tracing::warn!(\"{e}\"); 1 }); } }
        fn unknown_macro_exit() { if let Err(e) = send() { my_macro!({ return; }); tracing::warn!(\"{e}\"); } }
        fn assert_message() { if let Err(e) = send() { assert!(true, \"{}\", { tracing::warn!(\"{e}\"); \"failed\" }); } }
        fn assert_eq_message() { if let Err(e) = send() { assert_eq!(1, 1, \"{}\", { tracing::warn!(\"{e}\"); \"x\" }); } }
        fn assert_condition() { if let Err(e) = send() { assert!({ tracing::warn!(\"{e}\"); true }, \"msg\"); } }
        fn guard_falls_through() { if let Err(e) = send() { match 0 { _ if { tracing::warn!(\"{e}\"); false } => {}, _ => {} } } }
        fn guard_may_not_run() { if let Err(e) = send() { match k() { Some(_) if { tracing::warn!(\"{e}\"); false } => {}, _ => {} } } }
        fn range_end() { if let Err(e) = send() { let _r = 0..if enabled() { tracing::warn!(\"{e}\"); 1 } else { 0 }; } }
        fn repeat_elem() { if let Err(e) = send() { let _a = [if enabled() { tracing::warn!(\"{e}\"); 1 } else { 0 }; 4]; } }
        fn range_records() { if let Err(e) = send() { let _r = { tracing::warn!(\"{e}\"); 0 }..1; } }
        fn autotel_call() { if let Err(e) = send() { autotel::warn(&e); } }
        fn direct_exit_in_log_arg() { if let Err(e) = send() { tracing::warn!(\"{}\", { if quit() { return; } e }); } }
        fn renamed_exit_in_log_arg() { use tracing::warn as tw; if let Err(e) = send() { tw!(\"{}\", { if quit() { return; } e }); } }
        fn renamed_log() { use tracing::warn as tw; if let Err(e) = send() { tw!(\"{}\", e); } }
        fn renamed_panic() { use std::panic as boom; if let Err(e) = send() { boom!(\"{e}\"); } }
        fn direct_guard_try() -> Result<(), E> {
            match send() { Err(e) if should_retry()? => tracing::warn!(\"{e}\"), Err(e) => tracing::warn!(\"{e}\"), Ok(()) => () }
            Ok(())
        }
        fn direct_guard_return() {
            match send() { Err(e) if { if quit() { return; } true } => tracing::warn!(\"{e}\"), Err(e) => tracing::warn!(\"{e}\"), Ok(()) => () }
        }
        fn direct_guard_fine() {
            match send() { Err(e) if transient(&e) => tracing::warn!(\"retry {e}\"), Err(e) => tracing::error!(\"{e}\"), Ok(()) => () }
        }
        fn direct_guard_records() {
            match send() { Err(e) if { tracing::warn!(\"{e}\"); false } => {}, Err(_) => {}, Ok(()) => () }
        }
        fn direct_guard_handed_back() -> Result<(), E> {
            match send() { Ok(()) => Ok(()), Err(e) if { if quit() { return Ok(()); } true } => Err(e), Err(e) => Err(e) }
        }
        fn direct_guard_kind_records() {
            match send() { Err(Kind::A) if { tracing::warn!(\"a\"); false } => {}, Err(_) => {}, Ok(()) => () }
        }
        fn wrapped_err() -> Poll<Result<(), E>> { match send() { Ok(()) => Poll::Ready(Ok(())), Err(e) => Poll::Ready(Err(e)) } }
        fn err_as_value() -> Result<(), E> { match send() { Ok(()) => Ok(()), Err(e) => { retry(); Err(e) } } }";
    let r = analyse(src);
    let flagged = |id: &str| findings_in(&r, id).iter().any(|f| f.rule == NO_TRACE);
    for id in [
        "conditional_exit",
        "return_before_record",
        "fallback",
        "fallback_try",
        "match_inside",
        "err_kept_local",
        "err_statement",
        "short_circuit",
        "nested_short_circuit",
        "consumed_err",
        "consumed_by_method",
        "struct_field",
        "exit_in_err_arg",
        "exit_in_try_arg",
        "loop_breaks_first",
        "loop_returns",
        "while_may_skip",
        "for_may_skip",
        "renamed_other",
        "exit_in_macro_arg",
        "try_in_macro_arg",
        "short_circuit_in_macro",
        "records_in_debug_assert",
        "try_unwraps_ok",
        "guard_exits",
        "stringified",
        "assert_message",
        "assert_eq_message",
        "guard_may_not_run",
        "range_end",
        "repeat_elem",
        "direct_exit_in_log_arg",
        "renamed_exit_in_log_arg",
        "direct_guard_try",
        "direct_guard_return",
        "direct_guard_handed_back",
        "direct_guard_kind_records",
    ] {
        assert!(flagged(id), "{id} should be flagged");
    }
    for id in [
        "both_paths_covered",
        "record_then_return",
        "panics",
        "records_then_checks",
        "records_in_args",
        "err_as_value",
        "wrapped_err",
        "struct_field_always",
        "struct_carrier",
        "loop_records",
        "loop_retries",
        "while_cond_records",
        "generic_err",
        "qualified_err",
        "result_err",
        "alias_err",
        "io_result_err",
        "renamed_err",
        "records_in_macro_arg",
        "try_err",
        "guard_records",
        "unknown_macro_exit",
        "assert_condition",
        "guard_falls_through",
        "range_records",
        "autotel_call",
        "renamed_log",
        "renamed_panic",
        "direct_guard_fine",
        "direct_guard_records",
    ] {
        assert!(r.functions.iter().any(|f| f.id == id), "{id} missing");
        assert!(!flagged(id), "{id}: {:?}", findings_in(&r, id));
    }
}

#[test]
fn imports_resolve_in_their_own_module() {
    let src = "mod uses_log {
            use log::warn;
            fn f() { if let Err(e) = a() { warn!(\"{e}\"); } }
        }
        mod uses_tracing {
            use tracing::warn;
            fn f() { if let Err(e) = a() { warn!(\"{e}\"); } }
            mod child {
                fn f() { if let Err(e) = a() { warn!(\"{e}\"); } }
            }
        }
        use tracing as t;
        fn aliased() { if let Err(e) = a() { t::warn!(\"{e}\"); } }
        fn fn_local() { use tracing::info; if let Err(e) = a() { info!(\"{e}\"); } }
        fn fn_local_log() { use log::info; if let Err(e) = a() { info!(\"{e}\"); } }
        impl S {
            fn method(&self) { if let Err(e) = a() { t::error!(\"{e}\"); } }
        }
        fn block_shadow() {
            use log::warn;
            { use tracing::warn; warn!(\"startup\"); }
            if let Err(e) = a() { warn!(\"{e}\"); }
        }
        fn block_local() {
            use log::warn;
            { use tracing::warn; if let Err(e) = a() { warn!(\"{e}\"); } }
        }
        fn handler_block_local() {
            if let Err(e) = a() { use tracing::warn; warn!(\"{e}\"); }
        }";
    let r = analyse(src);
    let confidence = |id: &str| {
        findings_in(&r, id)
            .iter()
            .find(|f| f.rule == NO_TRACE)
            .map(|f| f.confidence)
    };
    let ids: Vec<_> = r.functions.iter().map(|f| f.id.as_str()).collect();
    for id in ["uses_tracing::f", "aliased", "fn_local", "S::method"] {
        assert!(ids.contains(&id), "{id} not in {ids:?}");
    }
    // `log`'s warn, whatever another module imports.
    assert_eq!(confidence("uses_log::f"), Some(Confidence::Certain));
    assert_eq!(confidence("uses_tracing::f"), None);
    // A child module doesn't inherit its parent's `use` items.
    assert_eq!(
        confidence("uses_tracing::child::f"),
        Some(Confidence::Possible)
    );
    assert_eq!(confidence("aliased"), None);
    assert_eq!(confidence("fn_local"), None);
    assert_eq!(confidence("fn_local_log"), Some(Confidence::Certain));
    assert_eq!(confidence("S::method"), None);
    // A block's `use` items stay in the block.
    assert_eq!(confidence("block_shadow"), Some(Confidence::Certain));
    assert_eq!(confidence("block_local"), None);
    assert_eq!(confidence("handler_block_local"), None);
    for id in ["block_shadow", "block_local", "handler_block_local"] {
        assert!(ids.contains(&id), "{id} not in {ids:?}");
    }
}

#[test]
fn detects_the_five_silent_failures() {
    let r = analyse(include_str!("../examples/silent.rs"));
    let got: Vec<_> = findings_in(&r, "silent")
        .iter()
        .map(|f| (f.rule.as_str(), f.line, f.confidence, f.message.as_str()))
        .collect();
    assert_eq!(
        got,
        [
            (
                NO_SWALLOW,
                10,
                Confidence::Certain,
                "`let _ =` drops the error from `commit`"
            ),
            (
                NO_SWALLOW,
                11,
                Confidence::Certain,
                "`.ok()` drops the error from `commit`"
            ),
            (
                NO_PANIC,
                12,
                Confidence::Certain,
                "`commit.unwrap` can panic"
            ),
            (
                NO_PANIC,
                13,
                Confidence::Certain,
                "`commit.expect` can panic"
            ),
            (
                NO_SWALLOW,
                14,
                Confidence::Certain,
                "`unwrap_or_default` drops the error from `commit`"
            ),
        ]
    );
}

#[test]
fn no_finding_when_no_error_is_lost() {
    let r = analyse(include_str!("../examples/silent.rs"));
    assert_eq!(findings_in(&r, "fine"), Vec::<&Finding>::new());
}

#[test]
fn unknown_callee_is_only_possible() {
    let r = analyse(include_str!("../examples/silent.rs"));
    let f = findings_in(&r, "unknown_callee");
    assert_eq!((f.len(), f[0].confidence), (1, Confidence::Possible));
}

#[test]
fn allow_comments_need_a_known_rule_and_a_reason() {
    let r = analyse(include_str!("../examples/silent.rs"));
    let reasons: Vec<_> = findings_in(&r, "allowed")
        .iter()
        .map(|f| f.allowed.as_deref())
        .collect();
    assert_eq!(
        reasons,
        [
            Some("receiver hung up during shutdown"),
            Some("checked at startup")
        ]
    );

    assert!(
        findings_in(&r, "bad_allows")
            .iter()
            .all(|f| f.allowed.is_none())
    );
    let bad: Vec<_> = r
        .findings
        .iter()
        .filter(|f| f.rule == BAD_ALLOW)
        .map(|f| (f.line, f.message.as_str()))
        .collect();
    assert_eq!(
        bad,
        [
            (39, "allow(no-swallow) needs a reason, so it was ignored"),
            (41, "unknown rule `no-such-rule` in allow comment"),
        ]
    );
}

#[test]
fn allow_above_a_multi_line_chain_counts() {
    let src = "fn f() {\n    // errpath: allow(no-panic) fine here\n    let x = make()\n        .build()\n        .unwrap();\n}";
    let r = analyse(src);
    assert_eq!(r.findings[0].allowed.as_deref(), Some("fine here"));
    assert_eq!(r.findings[0].line, 5);
}

#[test]
fn panic_macro_ends_the_path_but_unwrap_does_not() {
    let n = nodes(include_str!("../examples/silent.rs"), "diverges");
    let out = render("diverges", &n);
    assert!(out.contains("{{\"panic!\"}}"), "{out}");
    assert!(!out.contains("P2 -->"), "{out}");

    let out = render(
        "silent",
        &nodes(include_str!("../examples/silent.rs"), "silent"),
    );
    assert_eq!(out.matches("[/\"panic\"/]").count(), 2, "{out}");
    assert_eq!(out.matches("dropped: commit").count(), 3, "{out}");
    assert!(
        out.lines()
            .any(|l| l.ends_with("-->|ok| Done") || l.ends_with("--> Done")),
        "{out}"
    );
}

#[test]
fn ir_json_has_a_versioned_shape() {
    let r = analyse("fn f() -> Result<(), E> { g()?; Ok(()) }");
    let v = serde_json::to_value(&r).unwrap();
    assert_eq!(v["schema_version"], SCHEMA_VERSION);
    let f = &v["functions"][0];
    assert_eq!(
        f["returns"],
        serde_json::json!({"kind": "result", "error": "E"})
    );
    assert_eq!(
        f["nodes"][0],
        serde_json::json!({"kind": "step", "name": "g", "error": "E", "source": "enclosing", "conversions": [], "line": 1})
    );
}

#[test]
fn a_file_that_will_not_parse_is_reported_not_fatal() {
    let mut r = Report::new();
    r.add_source("bad.rs", "", "fn (");
    r.add_source("good.rs", "", "fn ok() {}");
    let r = r.finish();
    assert_eq!((r.parse_failures.len(), r.functions.len()), (1, 1));
}

#[test]
fn out_of_line_test_modules_are_skipped() {
    let mut r = Report::new();
    r.add_source("src/lib.rs", "", "#[cfg(test)] mod tests; fn a() {}");
    r.add_source("src/net.rs", "net", "#[cfg(test)] mod checks; fn b() {}");
    r.add_source("src/tests.rs", "tests", "fn helper() { x().unwrap(); }");
    r.add_source("src/net/checks/mod.rs", "net::checks", "fn helper2() {}");
    let r = r.finish();
    let ids: Vec<_> = r.functions.iter().map(|f| f.id.as_str()).collect();
    assert_eq!(ids, ["a", "net::b"]);
    assert!(r.findings.is_empty());
}

#[test]
fn callee_errors_come_from_other_files_in_the_crate() {
    let mut r = Report::new();
    r.add_source(
        "src/db.rs",
        "db",
        "pub fn get_user() -> Result<User, NotFound> { todo!() }
         pub struct Pool;
         impl Pool { pub fn open() -> Result<Pool, PoolError> { todo!() } }
         impl Repo { fn load(&self) -> Result<u8, LoadError> { todo!() } }",
    );
    r.add_source(
        "src/tests.rs",
        "tests",
        "fn send() -> Result<(), FromTests> { todo!() }",
    );
    r.add_source(
        "src/lib.rs",
        "",
        "#[cfg(test)] mod tests;
         fn a() -> Result<(), Top> { get_user()?; db::get_user()?; Pool::open()?; x.load()?; send()?; Ok(()) }
         impl Repo { fn b(&self) -> Result<(), Top> { self.load()?; Ok(()) } }",
    );
    let r = r.finish();
    let errors = |id: &str| -> Vec<_> {
        let f = r.functions.iter().find(|f| f.id == id).unwrap();
        f.nodes
            .iter()
            .filter_map(|n| match n {
                Node::Step { error, source, .. } => Some((error.clone().unwrap(), *source)),
                _ => None,
            })
            .collect()
    };
    let callee = |e: &str| (e.to_string(), ErrorSource::Callee);
    let enclosing = ("Top".to_string(), ErrorSource::Enclosing);
    // A bare `x.load()` could be any type's, and test code isn't indexed.
    assert_eq!(
        errors("a"),
        [
            callee("NotFound"),
            callee("NotFound"),
            callee("PoolError"),
            enclosing.clone(),
            enclosing
        ]
    );
    assert_eq!(errors("Repo::b"), [callee("LoadError")]);
}

#[test]
fn callee_errors_stay_within_their_package() {
    let mut r = Report::new();
    r.add_source(
        "a/src/lib.rs",
        "a",
        "pub fn load() -> Result<(), AError> { todo!() }",
    );
    r.add_source(
        "b/src/util.rs",
        "b::util",
        "pub fn save() -> Result<(), BError> { todo!() }",
    );
    r.add_source(
        "b/src/lib.rs",
        "b",
        "fn f() -> Result<(), Top> { load()?; save()?; Ok(()) }",
    );
    let r = r.finish();
    let f = r.functions.iter().find(|f| f.id == "b::f").unwrap();
    let errors: Vec<_> = f
        .nodes
        .iter()
        .filter_map(|n| match n {
            Node::Step { error, .. } => error.as_deref(),
            _ => None,
        })
        .collect();
    assert_eq!(errors, ["Top", "BError"]);
}

#[test]
fn callee_errors_follow_the_module_tree_of_each_crate() {
    let mut r = Report::new();
    let files = [
        (
            "src/lib.rs",
            "mod shared; mod private; pub fn run() -> Result<(), LibError> { todo!() }
             fn in_lib() -> Result<(), Top> { parse()?; load()?; tool()?; Ok(()) }",
        ),
        (
            "src/shared.rs",
            "pub fn load() -> Result<(), SharedError> { todo!() }",
        ),
        (
            "src/private.rs",
            "pub fn hidden() -> Result<(), PrivateError> { todo!() }",
        ),
        (
            "src/main.rs",
            "mod cli; mod shared;
             fn in_bin() -> Result<(), Top> { run()?; parse()?; shared::load()?; hidden()?; Ok(()) }",
        ),
        (
            "src/cli.rs",
            "pub fn parse() -> Result<(), CliError> { todo!() }",
        ),
        (
            "src/bin/other.rs",
            "fn in_other() -> Result<(), Top> { parse()?; Ok(()) }",
        ),
        // `[lib] path = "lib.rs"`: a package without `src/`.
        (
            "tools/lib.rs",
            "mod y; pub fn tool() -> Result<(), ToolError> { todo!() }",
        ),
        (
            "tools/y.rs",
            "fn in_tools() -> Result<(), Top> { tool()?; Ok(()) }",
        ),
    ];
    for (file, src) in files {
        r.add_source(file, &module_of(Path::new(file)), src);
    }
    let r = r.finish();
    let errors = |name: &str| -> Vec<_> {
        let f = r.functions.iter().find(|f| f.name == name).unwrap();
        f.nodes
            .iter()
            .filter_map(|n| match n {
                Node::Step { error, .. } => error.clone(),
                _ => None,
            })
            .collect()
    };
    assert_eq!(errors("in_lib"), ["Top", "SharedError", "Top"]);
    // `shared` is compiled into both crates, `private` only into the lib.
    assert_eq!(errors("in_bin"), ["Top", "CliError", "SharedError", "Top"]);
    assert_eq!(errors("in_other"), ["Top"]);
    assert_eq!(errors("in_tools"), ["ToolError"]);
}

#[test]
fn a_file_in_two_crates_resolves_only_what_they_agree_on() {
    let mut r = Report::new();
    let files = [
        (
            "src/lib.rs",
            "mod shared; fn load() -> Result<(), LibError> { todo!() }
             fn same() -> Result<(), SameError> { todo!() }",
        ),
        (
            "src/main.rs",
            "mod shared; fn load() -> Result<(), BinError> { todo!() }
             fn same() -> Result<(), SameError> { todo!() }",
        ),
        (
            "src/shared.rs",
            "fn f() -> Result<(), Top> { super::load()?; super::same()?; Ok(()) }",
        ),
    ];
    for (file, src) in files {
        r.add_source(file, &module_of(Path::new(file)), src);
    }
    let r = r.finish();
    let f = r.functions.iter().find(|f| f.id == "shared::f").unwrap();
    let errors: Vec<_> = f
        .nodes
        .iter()
        .filter_map(|n| match n {
            Node::Step { error, source, .. } => Some((error.clone().unwrap(), *source)),
            _ => None,
        })
        .collect();
    assert_eq!(
        errors,
        [
            ("Top".to_string(), ErrorSource::Enclosing),
            ("SameError".to_string(), ErrorSource::Callee)
        ]
    );
}

#[test]
fn macros_wrapping_items_are_counted_once() {
    let r = analyse(
        "ffi_fn! { a => { b()?; c()?; } }
         macro_rules! m { ($($x:expr)?) => {} }
         fn d() -> Result<(), E> { ready!(e()?); Ok(()) }",
    );
    assert_eq!((r.coverage.item_macro_try, r.coverage.macro_try), (2, 1));
}

#[test]
fn unwrap_or_on_an_unknown_receiver_is_not_reported() {
    let r = analyse(
        "fn f(m: M) -> u32 { m.get(1).copied().unwrap_or(0) + m.len().unwrap_or_default() }",
    );
    assert!(r.findings.is_empty(), "{:?}", r.findings);
}

#[test]
fn every_result_method_that_panics_or_drops_the_error_is_reported() {
    let cases = [
        ("unwrap_err()", Some(NO_PANIC)),
        ("expect_err(\"e\")", Some(NO_PANIC)),
        ("map_or(0, |v| v)", Some(NO_SWALLOW)),
        ("unwrap_or_else(|_| 0)", Some(NO_SWALLOW)),
        ("unwrap_or_else(|_e: E| 0)", Some(NO_SWALLOW)),
        ("map_or_else(|_| 0, |v| v)", Some(NO_SWALLOW)),
        // The fallback takes the error, so it may handle it.
        ("unwrap_or_else(|e| log(e))", None),
        ("unwrap_or_else(|_e| log(_e))", None),
        (
            "unwrap_or_else(|_e| { eprintln!(\"failed: {_e}\"); 0 })",
            None,
        ),
        (
            "unwrap_or_else(|_e| { eprintln!(r#\"failed: {_e:?}\"#); 0 })",
            None,
        ),
        (
            "map_err(|_e| format!(r\"failed: {_e}\")).unwrap_or(0)",
            Some(NO_SWALLOW),
        ),
        ("map_or_else(|e| log(e), |v| v)", None),
        ("unwrap_or_else(fallback)", None),
    ];
    // Any chain in front leaves the verdict alone, and so does an Option.
    for (call, rule) in cases {
        for prefix in [
            "",
            ".await",
            ".map_err(E::from)",
            ".map(|v| v + 1).await",
            ".inspect_err(|e| dbg!(e)).map(|v| v)",
            ".map(|v| v + 1).map_err(E::from)",
            ".map_err(E::from).map(|v| v + 1).context(\"c\").inspect(|_| ())",
        ] {
            let src = format!(
                "fn c() -> Result<u32, E> {{ Ok(1) }}
                 fn o() -> Option<u32> {{ None }}
                 async fn f() {{ let _x = c(){prefix}.{call}; }}
                 fn g() {{ let _x = o().{call}; }}"
            );
            let r = analyse(&src);
            let got: Vec<_> = r
                .findings
                .iter()
                .map(|f| (f.rule.as_str(), f.function.as_deref()))
                .collect();
            let want: Vec<_> = rule.iter().map(|r| (*r, Some("f"))).collect();
            // `unwrap_err` and `expect_err` exist only on `Result`.
            let got: Vec<_> = got
                .into_iter()
                .filter(|g| g.0 != NO_PANIC || g.1 == Some("f"))
                .collect();
            assert_eq!(got, want, "{src}");
        }
    }
}

#[test]
fn map_before_map_err_reports_dropped_errors() {
    for fallback in ["unwrap_or(0)", "map_or(0, |v| v)", "unwrap_or_else(|_| 0)"] {
        let src = format!(
            "fn c() -> Result<u32, E> {{ Ok(1) }}
             fn f() {{ let value = c().map(|v| v + 1).map_err(E::from).{fallback}; }}"
        );
        let r = analyse(&src);
        assert!(
            r.findings
                .iter()
                .any(|f| f.rule == NO_SWALLOW && f.confidence == Confidence::Certain),
            "expected a certain dropped-error finding for {src}; got {:?}",
            r.findings
        );
    }
}

#[test]
fn discarding_a_mapped_option_converted_to_a_result_is_reported() {
    for conversion in ["ok_or(())", "ok_or_else(|| ())"] {
        let src = format!(
            "fn lookup() -> Option<u32> {{ None }}
             fn f() {{ let _ = lookup().map(|v| v + 1).{conversion}; }}"
        );
        let r = analyse(&src);
        assert!(
            r.findings.iter().any(|f| f.rule == NO_SWALLOW),
            "discarding the converted Result must be reported: {src}; got {:?}",
            r.findings
        );
    }
}

#[test]
fn discarding_a_result_made_from_an_option_is_reported() {
    let mut missed = Vec::new();
    for chain in [
        "map(|v| v + 1).context(\"missing\")",
        "map(|v| v + 1).with_context(|| \"missing\")",
        "ok_or(()).map(|v| v + 1)",
        "ok_or_else(|| ()).inspect(|_| ())",
    ] {
        let src = format!(
            "use anyhow::Context;
             fn lookup() -> Option<u32> {{ None }}
             fn f() {{ let _ = lookup().{chain}; }}"
        );
        let r = analyse(&src);
        if !r.findings.iter().any(|f| f.rule == NO_SWALLOW) {
            missed.push(chain);
        }
    }
    assert!(
        missed.is_empty(),
        "discarded Results not reported: {missed:?}"
    );
}

#[test]
fn a_fallback_that_logs_the_error_in_a_raw_string_is_handling_it() {
    let r = analyse(
        r##"fn c() -> Result<u32, String> { Err(String::new()) }
            fn f() {
                let value = c().unwrap_or_else(|_e| {
                    eprintln!(r#"request failed: {_e}"#);
                    0
                });
            }"##,
    );
    assert!(
        !r.findings.iter().any(|f| f.rule == NO_SWALLOW),
        "the fallback logs its error: {:?}",
        r.findings
    );
}

#[test]
fn dropped_errors_are_reported_through_map() {
    let r = analyse(
        "fn c() -> Result<u32, E> { Ok(1) }
         fn o() -> Option<u32> { None }
         fn f(m: M) {
             let _a = c().map(|v| v + 1).unwrap_or(0);
             let _ = c().map(|v| v + 1);
             let _b = o().map(|v| v + 1).unwrap_or(0);
             let _ = o().map(|v| v + 1);
             let _c = m.iter().map(|v| v + 1).unwrap_or_default();
             let _ = o().map(|v| v + 1).ok_or(());
             let _ = o().map(|v| v + 1).context(\"missing\");
             let _ = o().map(|v| v + 1).with_context(|| \"missing\");
             let _ = o().ok_or(()).map(|v| v + 1);
             let _ = o().ok_or_else(|| ()).inspect(|_| ());
             let _ = o().ok_or(());
             let _d = o().ok_or(()).unwrap_or(0);
         }",
    );
    let got: Vec<_> = r
        .findings
        .iter()
        .map(|f| (f.line, f.confidence, f.message.as_str()))
        .collect();
    assert_eq!(
        got[..2],
        [
            (
                4,
                Confidence::Certain,
                "`unwrap_or` drops the error from `c`"
            ),
            (5, Confidence::Certain, "`let _ =` drops the error from `c`"),
        ]
    );
    // A conversion makes a `Result`, whatever the `Option` came from. The
    // last line is quiet: its fallback stands in for a missing value.
    let made = &got[2..];
    let want: Vec<_> = (9..=14)
        .map(|l| {
            (
                l,
                Confidence::Possible,
                "`let _ =` drops the error from `o`",
            )
        })
        .collect();
    assert_eq!(made, want);
}

#[test]
fn allow_marker_inside_a_string_is_ignored() {
    let (allows, bad) = parse_allows("let s = \"// errpath: allow(nonsense\";");
    assert!(allows.is_empty() && bad.is_empty());
}

mod review {
    use super::*;
    use crate::canon;
    use crate::review::{ItemKind, Review, Risk, Status, compare, is_support_code, span};

    fn report(files: &[(&str, &str)]) -> Report {
        let mut r = Report::new();
        for (file, src) in files {
            r.add_source(file, &module_of(Path::new(file)), src);
        }
        r.finish()
    }

    fn diff(base: &str, head: &str) -> Review {
        compare(
            &report(&[("src/lib.rs", base)]),
            &report(&[("src/lib.rs", head)]),
            false,
        )
    }

    fn rules(r: &Review) -> Vec<(&str, usize)> {
        r.new_findings
            .iter()
            .map(|f| (f.finding.rule.as_str(), f.finding.line))
            .collect()
    }

    const UPLOAD: &str = "fn up(&self) -> Result<(), E> {
    self.busy.store(true, SeqCst);
    let r = put();
    self.busy.store(false, SeqCst);
    r
}";

    #[test]
    fn an_exit_between_setting_and_resetting_a_flag_is_a_finding() {
        let head = UPLOAD.replace("let r = put();", "check()?;\n    let r = put();");
        let r = diff(UPLOAD, &head);
        assert_eq!(rules(&r), [(NO_STUCK_FLAG, 3)]);
        let f = &r.new_findings[0].finding;
        assert_eq!(f.confidence, Confidence::Certain);
        assert!(f.message.contains("`self.busy`"), "{}", f.message);
        assert_eq!(r.risk, Risk::Moderate);
        // Already there on both sides: not new.
        assert!(rules(&diff(&head, &head)).is_empty());
    }

    #[test]
    fn exits_that_reset_first_or_leave_a_closure_or_fn_are_fine() {
        for edit in [
            "if bad() { self.busy.store(false, SeqCst); return Err(E); }",
            "let g = || -> Result<(), E> { check()?; Ok(()) };",
            "fn inner() -> Result<(), E> { check()?; Ok(()) }",
        ] {
            let head = UPLOAD.replace("let r = put();", &format!("{edit}\n    let r = put();"));
            let r = diff(UPLOAD, &head);
            let found = rules(&r);
            assert!(!found.contains(&(NO_STUCK_FLAG, 3)), "{edit}: {found:?}");
        }
        // Set in an `if` condition, as `swap` usually is, still pairs with the reset.
        let swap = "fn up(&self) -> Result<(), E> {
    if self.busy.swap(true, SeqCst) { return Err(E::Busy); }
    let r = put();
    self.busy.set(false);
    r
}";
        let head = swap.replace("let r = put();", "let n = name()?;\n    let r = put();");
        assert_eq!(rules(&diff(swap, &head)), [(NO_STUCK_FLAG, 3)]);
        let allowed = swap.replace(
            "let r = put();",
            "// errpath: allow(no-stuck-flag) a bad name poisons the uploader on purpose\n    let n = name()?;\n    let r = put();",
        );
        let r = diff(swap, &allowed);
        assert!(r.new_findings.is_empty());
        assert_eq!(r.new_allows[0].rule, NO_STUCK_FLAG);
    }

    /// `UPLOAD` with its set and reset replaced, and an exit added between them.
    fn stuck(set: &str, reset: &str) -> Vec<(&'static str, usize)> {
        let base = UPLOAD
            .replace("self.busy.store(true, SeqCst);", set)
            .replace("self.busy.store(false, SeqCst);", reset);
        let head = base.replace("let r = put();", "check()?;\n    let r = put();");
        let r = diff(&base, &head);
        r.new_findings
            .iter()
            .map(|f| {
                (
                    if f.finding.rule == NO_STUCK_FLAG {
                        NO_STUCK_FLAG
                    } else {
                        "other"
                    },
                    f.finding.line,
                )
            })
            .collect()
    }

    #[test]
    fn counters_locks_and_keys_left_behind_are_findings() {
        for (set, reset) in [
            (
                "self.in_flight.fetch_add(1, SeqCst);",
                "self.in_flight.fetch_sub(1, SeqCst);",
            ),
            ("self.pending += 1;", "self.pending -= 1;"),
            ("self.raw.lock();", "unsafe { self.raw.unlock() };"),
            ("self.sem.acquire();", "self.sem.release();"),
            ("self.active.insert(id);", "self.active.remove(&id);"),
            ("self.busy.set(true);", "self.busy.set(false);"),
        ] {
            assert_eq!(stuck(set, reset), [(NO_STUCK_FLAG, 3)], "{set}");
        }
        // A different key, or a local that dies with the exit, isn't left behind.
        assert!(stuck("self.active.insert(a);", "self.active.remove(&b);").is_empty());
        assert!(stuck("let mut n = 0; n += 1;", "n -= 1;").is_empty());
        // A local reference stands for the state it points at.
        assert_eq!(
            stuck("let busy = &self.busy; busy.set(true);", "busy.set(false);"),
            [(NO_STUCK_FLAG, 3)]
        );
        // A later, unrelated binding of the same name doesn't hide a parameter.
        let param = "fn up(busy: &Cell<bool>) -> Result<(), E> {
    { let busy = 0; }
    busy.set(true);
    let r = put();
    busy.set(false);
    r
}";
        let head = param.replace("let r = put();", "check()?;\n    let r = put();");
        assert_eq!(rules(&diff(param, &head)), [(NO_STUCK_FLAG, 4)]);
        // Shadowed by an owned local before the set, it is local.
        let shadow = param.replace("{ let busy = 0; }", "let busy = Cell::new(false);");
        let head = shadow.replace("let r = put();", "check()?;\n    let r = put();");
        assert!(rules(&diff(&shadow, &head)).is_empty());
        // A reference to a local is still local.
        assert!(stuck("let mut v = vec![]; let r = &mut v; r.push(1);", "r.pop();").is_empty());
        assert!(
            stuck(
                "let mut seen = HashSet::new(); seen.insert(id);",
                "seen.remove(&id);"
            )
            .is_empty()
        );
    }

    #[test]
    fn a_flag_set_or_reset_by_a_helper_method_counts() {
        let helpers = "struct U;
impl U {
    fn start(&self) { self.busy.store(true, SeqCst); }
    fn finish(&self) { self.busy.store(false, SeqCst); }
    fn up(&self) -> Result<(), E> {
        self.start();
        let r = put();
        self.finish();
        r
    }
}";
        let head = helpers.replace("let r = put();", "check()?;\n        let r = put();");
        let r = diff(helpers, &head);
        assert_eq!(rules(&r), [(NO_STUCK_FLAG, 7)]);
        assert!(
            r.new_findings[0]
                .finding
                .message
                .contains("`self.busy` still true")
        );
        // A helper that sets and then clears leaves nothing behind.
        let both = helpers.replace(
            "fn start(&self) { self.busy.store(true, SeqCst); }",
            "fn start(&self) { self.busy.store(true, SeqCst); self.busy.store(false, SeqCst); }",
        );
        let head = both.replace("let r = put();", "check()?;\n        let r = put();");
        assert!(rules(&diff(&both, &head)).is_empty());
    }

    /// Head is `base` with `check()?;` added before `let r = put();`.
    fn with_exit(base: &str) -> Review {
        diff(
            base,
            &base.replace("let r = put();", "check()?;\n    let r = put();"),
        )
    }

    #[test]
    fn closure_for_match_and_if_let_bindings_shadow_outer_locals() {
        for (bind, open, close) in [
            (
                "let f = |busy: &Cell<bool>| -> Result<(), E> {",
                "",
                "Ok(()) };",
            ),
            ("for busy in flags {", "", "}"),
            ("match pick() { Some(busy) => {", "", "} None => {} }"),
            ("if let Some(busy) = pick() {", "", "}"),
            ("while let Some(busy) = next() {", "", "}"),
        ] {
            let base = format!(
                "fn up(flags: &[Cell<bool>]) -> Result<(), E> {{
    let busy = Cell::new(false);
    {bind}{open}
    busy.set(true);
    let r = put();
    busy.set(false);
    {close}
    Ok(())
}}"
            );
            let r = with_exit(&base);
            assert_eq!(rules(&r), [(NO_STUCK_FLAG, 5)], "{bind}");
        }
    }

    #[test]
    fn a_clone_of_a_shared_handle_still_reaches_the_original() {
        let shared = "fn up(&self) -> Result<(), E> {
    let flag = self.flag.clone();
    flag.store(true, SeqCst);
    let r = put();
    flag.store(false, SeqCst);
    r
}";
        assert_eq!(rules(&with_exit(shared)), [(NO_STUCK_FLAG, 4)]);
        let arc = shared.replace("self.flag.clone()", "Arc::clone(&self.flag)");
        assert_eq!(rules(&with_exit(&arc)), [(NO_STUCK_FLAG, 4)]);
        // A cloned collection or Cell is a copy of its own.
        for (set, undo) in [
            ("v.push(1);", "v.pop();"),
            ("v.set(true);", "v.set(false);"),
        ] {
            let copy = format!(
                "fn up(&self) -> Result<(), E> {{
    let v = self.items.clone();
    {set}
    let r = put();
    {undo}
    r
}}"
            );
            assert!(rules(&with_exit(&copy)).is_empty(), "{set}");
        }
    }

    #[test]
    fn helpers_are_found_across_the_crate_and_through_each_other() {
        let lib = "mod u;
struct U;
impl U {
    fn mark(&self) { self.busy.store(true, SeqCst); }
    fn start(&self) { self.mark(); }
}";
        let up = "impl U {
    fn finish(&self) { self.busy.store(false, SeqCst); }
    fn up(&self) -> Result<(), E> {
        self.start();
        let r = put();
        self.finish();
        r
    }
}";
        let head = up.replace("let r = put();", "check()?;\n        let r = put();");
        let r = compare(
            &report(&[("src/lib.rs", lib), ("src/u.rs", up)]),
            &report(&[("src/lib.rs", lib), ("src/u.rs", &head)]),
            false,
        );
        assert_eq!(rules(&r), [(NO_STUCK_FLAG, 5)]);
    }

    #[test]
    fn an_undo_in_every_branch_counts() {
        let base = "fn up(&self) -> Result<(), E> {
    self.busy.store(true, SeqCst);
    let r = put();
    match r { Ok(_) => self.busy.store(false, SeqCst), Err(_) => { self.busy.store(false, SeqCst); } }
    r
}";
        assert_eq!(rules(&with_exit(base)), [(NO_STUCK_FLAG, 3)]);
        // An exit inside a branch, before that branch's undo, counts too.
        let inner = "fn up(&self) -> Result<(), E> {
    self.busy.store(true, SeqCst);
    let r = put();
    if ok() { self.busy.store(false, SeqCst); } else { self.busy.store(false, SeqCst); }
    r
}";
        let head = inner.replace("} else {", "} else { a()?;");
        assert_eq!(rules(&diff(inner, &head)), [(NO_STUCK_FLAG, 4)]);
        // A branch with no undo leaves nothing to pair with.
        let partial = inner.replace("} else { self.busy.store(false, SeqCst); }", "}");
        assert!(rules(&with_exit(&partial)).is_empty());
    }

    #[test]
    fn a_binary_and_its_library_keep_their_root_enums_apart() {
        let lib = |extra: &str| format!("pub enum ApiError {{ X, Y{extra} }}");
        let main = |extra: &str| {
            format!(
                "enum ApiError {{ X, Y{extra} }}
fn s(e: &ApiError) -> u8 {{ match e {{ ApiError::X => 1, _ => 2 }} }}
fn main() {{}}"
            )
        };
        let base = report(&[("src/lib.rs", &lib("")), ("src/main.rs", &main(""))]);
        // The library's grew; the binary's match is on its own enum.
        let head = report(&[("src/lib.rs", &lib(", Z")), ("src/main.rs", &main(""))]);
        assert!(rules(&compare(&base, &head, false)).is_empty());
        let head = report(&[("src/lib.rs", &lib("")), ("src/main.rs", &main(", Z"))]);
        assert_eq!(rules(&compare(&base, &head, false)), [(NO_CATCH_ALL, 2)]);
    }

    #[test]
    fn an_exit_in_the_undo_itself_counts() {
        let base = "fn up(&self) -> Result<(), E> {
    self.busy.store(true, SeqCst);
    let r = put();
    self.busy.store(false, SeqCst);
    r
}";
        let head = base.replace("store(false, SeqCst)", "store(false, ordering()?)");
        assert_eq!(rules(&diff(base, &head)), [(NO_STUCK_FLAG, 4)]);
        // An exit in an `if` body runs after the undo in its condition.
        let after = base.replace(
            "self.busy.store(false, SeqCst);",
            "if self.busy.swap(false, SeqCst) { return Err(E); }",
        );
        assert!(rules(&with_exit(&after)).iter().all(|(_, l)| *l == 3));
    }

    #[test]
    fn a_helper_that_can_return_before_its_write_is_not_cleanup() {
        let helpers = "struct U;
impl U {
    fn finish(&self) { self.busy.set(false); }
    fn up(&self) -> Result<(), E> {
        self.busy.set(true);
        let r = put();
        self.finish();
        r
    }
}";
        // With `finish` as cleanup, the early return before it is the finding.
        let head = helpers.replace("let r = put();", "check()?;\n        let r = put();");
        assert_eq!(rules(&diff(helpers, &head)), [(NO_STUCK_FLAG, 6)]);
        // `finish` that can skip its reset isn't cleanup, so there's nothing to
        // pair with and the caller's exits aren't measured against it.
        let skips = helpers.replace(
            "fn finish(&self) { self.busy.set(false); }",
            "fn finish(&self) { if skip() { return; } self.busy.set(false); }",
        );
        // `finish` may skip its reset, so a return after it can leave the flag set.
        let head = skips.replace("self.finish();", "self.finish();\n        return Err(E);");
        assert_eq!(rules(&diff(&skips, &head)), [(NO_STUCK_FLAG, 8)]);
        // And a `self.busy.set(false)` after such a `finish` still pairs.
        let then = skips.replace(
            "self.finish();",
            "self.finish();\n        self.busy.set(false);",
        );
        let head = then.replace("self.finish();", "self.finish();\n        check()?;");
        assert_eq!(rules(&diff(&then, &head)), [(NO_STUCK_FLAG, 8)]);
    }

    #[test]
    fn borrowing_a_shadowed_local_is_still_local() {
        let base = "fn up() -> Result<(), E> {
    let busy = Cell::new(false);
    let busy = &busy;
    busy.set(true);
    let r = put();
    busy.set(false);
    r
}";
        assert!(rules(&with_exit(base)).is_empty());
        // Borrowing a shadowed parameter still reaches the caller's state.
        let param = base
            .replace("fn up()", "fn up(busy: &Cell<bool>)")
            .replace("    let busy = Cell::new(false);\n", "");
        assert_eq!(rules(&with_exit(&param)), [(NO_STUCK_FLAG, 4)]);
    }

    #[test]
    fn impl_paths_compare_by_type_name() {
        for (indexed, bare) in [
            ("a::State<T>", "a::State"),
            ("a::State<Vec<T>, U>", "a::State"),
            ("a::<State<T> as Tr<u8>>", "a::State"),
            ("<State as std::fmt::Debug>", "State"),
            ("a::b", "a::b"),
        ] {
            assert_eq!(crate::bare_module(indexed), bare, "{indexed}");
        }
    }

    #[test]
    fn a_call_result_holds_what_its_declared_return_type_does() {
        // Decls ending in `impl S {` put `up` in that impl, for `self.f()`.
        let code = |decls: &str, init: &str| {
            let close = if decls.ends_with('{') { "\n}" } else { "" };
            format!(
                "{decls}
fn up(&self) -> Result<(), E> {{
    let busy = {init};
    busy.store(true, Ordering::SeqCst);
    let r = put();
    busy.store(false, Ordering::SeqCst);
    r
}}{close}"
            )
        };
        let found = |base: &str| {
            with_exit(base)
                .new_findings
                .iter()
                .map(|f| (f.finding.line, f.finding.confidence))
                .collect::<Vec<_>>()
        };
        let line = |decls: &str| 5 + decls.matches('\n').count();
        // Declared to return a reference or a handle: shared.
        for (decls, init) in [
            (
                "static FLAG: AtomicBool = AtomicBool::new(false);\nfn get_shared() -> &'static AtomicBool { &FLAG }",
                "get_shared()",
            ),
            (
                "impl S { fn flag(&self) -> &AtomicBool { &self.busy } }\nimpl S {",
                "self.flag()",
            ),
            (
                "impl S { fn handle(&self) -> Result<Arc<AtomicBool>, E> { todo!() } }\nimpl S {",
                "self.handle()?",
            ),
        ] {
            assert_eq!(
                found(&code(decls, init)),
                [(line(decls), Confidence::Certain)],
                "{init}"
            );
        }
        // The callee's own module: `a::flag`, not an unrelated `b::flag`.
        let modules = "static FLAG: AtomicBool = AtomicBool::new(false);
mod a { pub fn flag() -> &'static AtomicBool { &super::FLAG } }
mod b { pub fn flag() -> Cell<bool> { Cell::new(false) } }";
        assert_eq!(
            found(&code(modules, "a::flag()")),
            [(line(modules), Confidence::Certain)]
        );
        assert!(found(&code(modules, "b::flag()")).is_empty());
        // `crate::` and `super::` name the root here, not the caller's own module.
        let nested = |init: &str| {
            format!(
                "static FLAG: AtomicBool = AtomicBool::new(false);
fn flag() -> &'static AtomicBool {{ &FLAG }}
mod m {{
fn flag() -> Cell<bool> {{ Cell::new(false) }}
fn up(&self) -> Result<(), E> {{
    let busy = {init};
    busy.store(true, Ordering::SeqCst);
    let r = put();
    busy.store(false, Ordering::SeqCst);
    r
}}
}}"
            )
        };
        for init in ["crate::flag()", "super::flag()"] {
            assert_eq!(found(&nested(init)), [(8, Confidence::Certain)], "{init}");
        }
        for init in ["flag()", "self::flag()"] {
            assert!(found(&nested(init)).is_empty(), "{init}");
        }
        // `a::State::flag()` is `State` in `a`, not an unrelated `b::State`.
        let types = "static FLAG: AtomicBool = AtomicBool::new(false);
mod a { pub struct State; impl State { pub fn flag() -> &'static AtomicBool { &super::FLAG } } }
mod b { pub struct State; impl State { pub fn flag() -> Cell<bool> { Cell::new(false) } } }";
        for init in ["a::State::flag()", "crate::a::State::flag()"] {
            assert_eq!(
                found(&code(types, init)),
                [(line(types), Confidence::Certain)],
                "{init}"
            );
        }
        assert!(found(&code(types, "b::State::flag()")).is_empty());
        // A generic impl is matched by its type's name, its parameters aside.
        let generic = "static FLAG: AtomicBool = AtomicBool::new(false);
mod a { pub struct State<T>(T); impl<T> State<T> { pub fn flag() -> &'static AtomicBool { &super::FLAG } } }
mod b { pub struct State<T>(T); impl<T> State<T> { pub fn flag() -> Cell<bool> { Cell::new(false) } } }";
        for init in ["a::State::<bool>::flag()", "a::State::flag()"] {
            assert_eq!(
                found(&code(generic, init)),
                [(line(generic), Confidence::Certain)],
                "{init}"
            );
        }
        assert!(found(&code(generic, "b::State::<bool>::flag()")).is_empty());
        // An import names its target, under whatever name it brings it in as;
        // an unrelated fn of that name elsewhere says nothing.
        let mods = "static FLAG: AtomicBool = AtomicBool::new(false);
mod a { pub struct State; impl State { pub fn flag() -> &'static AtomicBool { &super::FLAG } }
pub fn flag() -> &'static AtomicBool { &super::FLAG } }
mod b { pub struct State; impl State { pub fn get_shared() -> Cell<bool> { Cell::new(false) } }
pub fn get_shared() -> Cell<bool> { Cell::new(false) } }";
        for (uses, init) in [
            ("use a::flag as get_shared;", "get_shared()"),
            ("use a::flag;", "flag()"),
            ("use a as x;", "x::flag()"),
            ("use a::State as S;", "S::flag()"),
            ("use a::*;", "flag()"),
            ("use a::*;", "State::flag()"),
        ] {
            let decls = format!("{mods}\n{uses}");
            assert_eq!(
                found(&code(&decls, init)),
                [(line(&decls), Confidence::Certain)],
                "{uses} {init}"
            );
        }
        let decls = format!("{mods}\nuse b::get_shared;");
        assert!(found(&code(&decls, "get_shared()")).is_empty());
        // Not declared here nor imported: an unrelated `b::get_shared` doesn't count.
        assert_eq!(
            found(&code(mods, "get_shared()")),
            [(line(mods), Confidence::Possible)]
        );
        // Inside `m`, its own `State` (and `a`) win over the root's.
        let shadow = |init: &str| {
            format!(
                "static FLAG: AtomicBool = AtomicBool::new(false);
struct State;
impl State {{ fn flag() -> Cell<bool> {{ Cell::new(false) }} }}
mod a {{ pub fn flag() -> Cell<bool> {{ Cell::new(false) }} }}
mod m {{
struct State;
impl State {{ fn flag() -> &'static AtomicBool {{ &crate::FLAG }} }}
mod a {{ pub fn flag() -> &'static AtomicBool {{ &crate::FLAG }} }}
fn up(&self) -> Result<(), E> {{
    let busy = {init};
    busy.store(true, Ordering::SeqCst);
    let r = put();
    busy.store(false, Ordering::SeqCst);
    r
}}
}}"
            )
        };
        for init in ["State::flag()", "a::flag()", "self::State::flag()"] {
            assert_eq!(found(&shadow(init)), [(12, Confidence::Certain)], "{init}");
        }
        for init in ["crate::State::flag()", "crate::a::flag()"] {
            assert!(found(&shadow(init)).is_empty(), "{init}");
        }
        // A bare `State::flag()` is the caller's module's `State` when it has one.
        let local = "static FLAG: AtomicBool = AtomicBool::new(false);
struct State;
impl State { fn flag() -> &'static AtomicBool { &FLAG } }
mod b { pub struct State; impl State { pub fn flag() -> Cell<bool> { Cell::new(false) } } }";
        assert_eq!(
            found(&code(local, "State::flag()")),
            [(line(local), Confidence::Certain)]
        );
        // A method on anything but `self` is some type's, which syntax can't tell:
        // not an unrelated fn or method of the same name.
        for decls in [
            "fn as_ref() -> Cell<bool> { Cell::new(false) }",
            "impl Other { fn as_ref(&self) -> Cell<bool> { Cell::new(false) } }",
        ] {
            assert_eq!(
                found(&code(decls, "self.shared.as_ref()")),
                [(line(decls), Confidence::Possible)],
                "{decls}"
            );
        }
        // Declared to return something syntax can't see into, or not declared here: may be either.
        for (decls, init) in [
            (
                "struct Guard;\nimpl Guard { fn open() -> Guard { Guard } }",
                "Guard::open()",
            ),
            ("", "get_shared()"),
            ("", "self.flags.first().unwrap()"),
            ("", "make(3)"),
        ] {
            assert_eq!(
                found(&code(decls, init)),
                [(line(decls), Confidence::Possible)],
                "{init}"
            );
        }
        // Declared to return an owned value, or a standard type's own: local.
        for (decls, init) in [
            (
                "fn fresh() -> AtomicBool { AtomicBool::new(false) }",
                "fresh()",
            ),
            ("", "AtomicBool::new(false)"),
            ("", "Box::new(AtomicBool::new(false))"),
        ] {
            assert!(found(&code(decls, init)).is_empty(), "{init}");
        }
    }

    #[test]
    fn a_value_passed_to_a_constructor_keeps_its_home() {
        let code = |init: &str, deref: &str| {
            format!(
                "fn up(&self, shared: Arc<AtomicBool>) -> Result<(), E> {{
    let busy = {init};
    busy{deref}.store(true, Ordering::SeqCst);
    let r = put();
    busy{deref}.store(false, Ordering::SeqCst);
    r
}}"
            )
        };
        let found = |base: &str| {
            with_exit(base)
                .new_findings
                .iter()
                .map(|f| (f.finding.line, f.finding.confidence))
                .collect::<Vec<_>>()
        };
        // A standard wrapper holds the very handle: other clones still reach it.
        for (init, deref) in [
            ("Box::new(shared)", ""),
            ("RefCell::new(shared)", ".borrow()"),
            ("std::sync::Mutex::new(shared)", ".lock().unwrap()"),
            ("Some(shared)", ".unwrap()"),
        ] {
            assert_eq!(
                found(&code(init, deref)),
                [(4, Confidence::Certain)],
                "{init}"
            );
        }
        // Any other call may keep what it's given, or not.
        for init in [
            "wrap(shared)",
            "Guard::new(&self.busy)",
            "make(&self.busy, 3)",
        ] {
            assert_eq!(
                found(&code(init, "")),
                [(4, Confidence::Possible)],
                "{init}"
            );
        }
        // A standard wrapper given only owned values builds something of its own.
        assert!(found(&code("Box::new(AtomicBool::new(false))", "")).is_empty());
        // Any other call isn't known by its arguments alone; see
        // `a_call_result_holds_what_its_declared_return_type_does`.
        for init in ["make(3)", "Guard::new(Cell::new(true))"] {
            assert_eq!(
                found(&code(init, "")),
                [(4, Confidence::Possible)],
                "{init}"
            );
        }
    }

    #[test]
    fn a_repeated_array_of_a_shared_reference_is_shared() {
        let src = "fn up(shared: &AtomicBool) -> Result<(), E> {
    let flags = [shared; 2];
    flags[0].store(true, Ordering::SeqCst);
    let r = put();
    flags[0].store(false, Ordering::SeqCst);
    r
}";
        let found: Vec<_> = with_exit(src)
            .new_findings
            .iter()
            .map(|f| (f.finding.line, f.finding.confidence))
            .collect();
        assert_eq!(found, [(4, Confidence::Certain)]);
    }

    #[test]
    fn wrapping_shared_state_in_a_local_aggregate_still_reaches_it() {
        let code = |init: &str, field: &str| {
            format!(
                "fn up(&self, flag: &Arc<AtomicBool>) -> Result<(), E> {{
    let local = Cell::new(false);
    let pair = {init};
    pair.{field}.set(true);
    let r = put();
    pair.{field}.set(false);
    r
}}"
            )
        };
        let found = |base: &str| {
            with_exit(base)
                .new_findings
                .iter()
                .map(|f| (f.finding.line, f.finding.confidence))
                .collect::<Vec<_>>()
        };
        // Every part reaches shared state: so does the whole.
        for (init, field) in [
            ("(&self.busy, 0)", "0"),
            ("Wrap { busy: &self.busy }", "busy"),
            ("Wrap(Arc::clone(flag))", "0"),
            ("[&self.busy, &self.idle]", "0"),
            ("[&self.busy; 2]", "0"),
        ] {
            assert_eq!(
                found(&code(init, field)),
                [(5, Confidence::Certain)],
                "{init}"
            );
        }
        // Some parts local, some shared: which one is touched isn't followed.
        for (init, field) in [
            ("(&local, &self.busy)", "0"),
            ("Wrap { busy: &self.busy, idle: Cell::new(false) }", "idle"),
        ] {
            assert_eq!(
                found(&code(init, field)),
                [(5, Confidence::Possible)],
                "{init}"
            );
        }
        // All local: dies with the fn.
        for init in [
            "(&local, 0)",
            "Wrap { busy: Cell::new(false) }",
            "(Cell::new(false),)",
        ] {
            assert!(found(&code(init, "0")).is_empty(), "{init}");
        }
    }

    #[test]
    fn reassigning_a_reference_moves_what_it_stands_for() {
        let code = |first: &str, then: &str| {
            format!(
                "fn up(&self) -> Result<(), E> {{
    let local = Cell::new(false);
    let mut busy = {first};
    {then}
    busy.set(true);
    let r = put();
    busy.set(false);
    r
}}"
            )
        };
        let found = |base: &str| {
            with_exit(base)
                .new_findings
                .iter()
                .map(|f| (f.finding.line, f.finding.confidence))
                .collect::<Vec<_>>()
        };
        // From a local cell to shared state: left behind.
        assert_eq!(
            found(&code("&local", "busy = &self.busy;")),
            [(6, Confidence::Certain)]
        );
        // From shared state to a local cell: dies with the fn.
        assert!(found(&code("&self.busy", "busy = &local;")).is_empty());
        // A plain copy of a reference is the same reference.
        let param = |then: &str| {
            format!(
                "fn up(shared: &Cell<bool>) -> Result<(), E> {{
    let local = Cell::new(false);
    let mut busy = &local;
    {then}
    busy.set(true);
    let r = put();
    busy.set(false);
    r
}}"
            )
        };
        for then in ["busy = shared;", "let busy = shared;"] {
            assert_eq!(found(&param(then)), [(6, Confidence::Certain)], "{then}");
        }
        // Copying a value into a binding and changing it there touches nothing else.
        let count = "fn up(&self) -> Result<(), E> {
    let mut n = self.count;
    let mut m = n;
    m += 1;
    let r = put();
    m -= 1;
    r
}";
        assert!(found(count).is_empty());
        let copy = |from: &str| {
            format!(
                "fn up(n: u32) -> Result<(), E> {{
    let mut m = {from};
    m += 1;
    let r = put();
    m -= 1;
    r
}}"
            )
        };
        assert!(found(&copy("n")).is_empty());
        let limit = format!("const LIMIT: u32 = 3;\n{}", copy("LIMIT"));
        assert!(found(&limit).is_empty());
        // An owned parameter, moved into a binding, still dies with the fn.
        let owned = param("let busy = cell;").replace("shared: &Cell<bool>", "cell: Cell<bool>");
        assert!(found(&owned).is_empty());
        let direct = owned.replace("let busy = cell;", "let busy = &cell;");
        assert!(found(&direct).is_empty());
        // A handle parameter reaches shared state; one whose type syntax can't see
        // into may or may not.
        let with_type = |ty: &str, decls: &str| {
            format!(
                "{decls}{}",
                owned
                    .replace("cell: Cell<bool>", &format!("cell: {ty}"))
                    .replace("fn up(", "fn up<T>(")
            )
        };
        let line = |decls: &str| 6 + decls.matches('\n').count();
        for (ty, decls, sure) in [
            ("Arc<AtomicBool>", "", Confidence::Certain),
            ("Vec<Arc<AtomicBool>>", "", Confidence::Certain),
            ("T", "", Confidence::Possible),
            ("impl Flag", "", Confidence::Possible),
            (
                "Handle",
                "struct Handle { busy: Arc<AtomicBool> }\n",
                Confidence::Possible,
            ),
            (
                "Shared",
                "type Shared = Arc<AtomicBool>;\n",
                Confidence::Possible,
            ),
            // Owned after all, but syntax can't tell: possible, not certain.
            (
                "State",
                "struct State { busy: Cell<bool> }\n",
                Confidence::Possible,
            ),
            // Not the standard `Cell`, whatever its name.
            (
                "Cell<bool>",
                "type Cell<T> = Arc<AtomicBool>;\n",
                Confidence::Possible,
            ),
        ] {
            assert_eq!(found(&with_type(ty, decls)), [(line(decls), sure)], "{ty}");
        }
        // A const holding a reference aliases what it points at; a static is shared.
        let konst = format!(
            "static FLAG: AtomicBool = AtomicBool::new(false);\nconst SHARED: &AtomicBool = &FLAG;\n{}",
            param("let busy = SHARED;")
        );
        assert_eq!(found(&konst), [(8, Confidence::Certain)]);
        let stat = format!(
            "static FLAG: Cell<bool> = Cell::new(false);\n{}",
            param("let busy = &FLAG;")
        );
        assert_eq!(found(&stat), [(7, Confidence::Certain)]);
        // On some paths only: it may be either.
        for (first, then) in [
            ("&local", "if c() { busy = &self.busy; }"),
            ("&self.busy", "if c() { busy = &local; }"),
            ("&self.busy", "match k { A => busy = &local, _ => {} }"),
            // A closure called on the spot that may return before it.
            (
                "&local",
                "(|| { if c() { return; } busy = &self.busy; })();",
            ),
            // A copy, or a reborrow, of a name that may be either may be either.
            (
                "&local",
                "if c() { busy = &self.busy; }\n    let busy = busy;",
            ),
            (
                "&self.busy",
                "if c() { busy = &local; }\n    let busy = busy;",
            ),
            (
                "&local",
                "if c() { busy = &self.busy; }\n    let busy = &*busy;",
            ),
            (
                "&self.busy",
                "if c() { busy = &local; }\n    let mut b = &local;\n    b = busy;\n    let busy = b;",
            ),
        ] {
            assert_eq!(
                found(&code(first, then)),
                [(6 + then.matches('\n').count(), Confidence::Possible)],
                "{then}"
            );
        }
        // A closure or async block that is never called changes nothing.
        for then in [
            "drop(|| { busy = &local; });",
            "let _f = async { busy = &local; };",
        ] {
            assert_eq!(
                found(&code("&self.busy", then)),
                [(6, Confidence::Certain)],
                "{then}"
            );
        }
        for then in [
            "drop(|| { busy = &self.busy; });",
            "let _f = || busy = &self.busy;",
        ] {
            assert!(found(&code("&local", then)).is_empty(), "{then}");
        }
        // A closure called on the spot runs its body, reassignments and all.
        assert_eq!(
            found(&code("&local", "(|| { busy = &self.busy; })();")),
            [(6, Confidence::Certain)]
        );
        assert!(found(&code("&self.busy", "(|| { busy = &local; })();")).is_empty());
        assert!(found(&code("&self.busy", "(|| busy = &local)();")).is_empty());
        // Its own `busy`, or one an inner block or arm binds, is another binding.
        for then in [
            "(|| { let mut busy = &self.busy; busy = &local; })();",
            "(|busy: &Cell<bool>| { busy = &local; })(&local);",
            "if c() { let mut busy = &self.busy; busy = &local; }",
            "match k { Some(mut busy) => busy = &local, None => {} }",
            "(|| { if c() { let mut busy = &self.busy; busy = &local; } })();",
        ] {
            assert_eq!(
                found(&code("&self.busy", then)),
                [(6, Confidence::Certain)],
                "{then}"
            );
        }
        assert!(
            found(&code(
                "&local",
                "(|| { let mut busy = &local; busy = &self.busy; })();"
            ))
            .is_empty()
        );
        // A `let` initialiser runs, and may reassign a captured name.
        for (first, then) in [
            ("&local", "(|| { let _p = { busy = &self.busy; 0 }; })();"),
            ("&self.busy", "(|| { let _p = { busy = &local; 0 }; })();"),
            ("&local", "let _p = { busy = &self.busy; 0 };"),
            ("&self.busy", "let busy2 = { busy = &local; 0 };"),
        ] {
            assert_eq!(
                found(&code(first, then)),
                [(6, Confidence::Possible)],
                "{then}"
            );
        }
        // A branchy initialiser points wherever its branches do.
        let pick = |init: &str| {
            format!(
                "fn up(a: &Cell<bool>, b: &Cell<bool>, choose: bool) -> Result<(), E> {{
    let local = Cell::new(false);
    let busy: &Cell<bool> = {init};
    busy.set(true);
    let r = put();
    busy.set(false);
    r
}}"
            )
        };
        for (init, want) in [
            ("if choose { a } else { b }", vec![(5, Confidence::Certain)]),
            (
                "match choose { true => a, false => b }",
                vec![(5, Confidence::Certain)],
            ),
            (
                "if choose { a } else { return Err(E) }",
                vec![(5, Confidence::Certain)],
            ),
            (
                "if choose { a } else { &local }",
                vec![(5, Confidence::Possible)],
            ),
            ("{ let x = a; x }", vec![(5, Confidence::Possible)]),
            ("pick(a, b)", vec![(5, Confidence::Possible)]),
            ("if choose { &local } else { &local }", vec![]),
            // An arm's own `local` shadows the outer one: it could be anything.
            (
                "match choose { Some(local) => local, None => &local }",
                vec![(5, Confidence::Possible)],
            ),
            (
                "if let Some(local) = choose { local } else { &local }",
                vec![(5, Confidence::Possible)],
            ),
            // Names bound in one arm don't reach another.
            (
                "match choose { Some(a) => &local, None => a }",
                vec![(5, Confidence::Possible)],
            ),
            (
                "match choose { Some(x) => a, None => b }",
                vec![(5, Confidence::Certain)],
            ),
        ] {
            assert_eq!(found(&pick(init)), want, "{init}");
        }
        // Inside the branch that reassigns it, it is the local cell for sure.
        let inner = "if c() { busy = &local; busy.set(true); check()?; busy.set(false); }";
        assert_eq!(
            found(&code("&self.busy", inner)),
            [(6, Confidence::Possible)]
        );
    }

    #[test]
    fn wrapped_and_let_bound_helper_writes_keep_their_uncertainty() {
        let code = |finish: &str| {
            format!(
                "struct U;
impl U {{
    fn maybe_finish(&self) {{ if skip() {{ return; }} self.busy.set(false); }}
    {finish}
    fn up(&self) -> Result<(), E> {{
        self.busy.set(true);
        let r = put();
        self.finish();
        return Err(E);
    }}
}}"
            )
        };
        // `finish` only wraps a maybe, so the return after it can leave the flag set.
        let wrapped = code("fn finish(&self) { self.maybe_finish(); }");
        let base = wrapped.replace("        return Err(E);\n", "        r\n");
        assert_eq!(rules(&diff(&base, &wrapped)), [(NO_STUCK_FLAG, 9)]);
        // `let old = swap(false, ordering()?)` can exit before it resets.
        let swap = code("fn finish(&self) { let old = self.busy.swap(false, ordering()?); }")
            .replace("self.busy.set(true)", "self.busy.store(true, SeqCst)");
        let base = swap.replace("        return Err(E);\n", "        r\n");
        assert_eq!(rules(&diff(&base, &swap)), [(NO_STUCK_FLAG, 9)]);
        // A sure `finish` is cleanup, so the return after it is fine.
        let sure = code("fn finish(&self) { self.busy.set(false); }");
        let base = sure.replace("        return Err(E);\n", "        r\n");
        assert!(rules(&diff(&base, &sure)).is_empty());
    }

    #[test]
    fn an_rc_clone_shares_its_cell() {
        let base = "fn up(&self) -> Result<(), E> {
    let busy = Rc::clone(&self.busy);
    busy.set(true);
    let r = put();
    busy.set(false);
    r
}";
        assert_eq!(rules(&with_exit(base)), [(NO_STUCK_FLAG, 4)]);
        let std_path = base.replace("Rc::clone", "std::rc::Rc::clone");
        assert_eq!(rules(&with_exit(&std_path)), [(NO_STUCK_FLAG, 4)]);
        // `.clone()` on a `Cell` copies it.
        let copy = base.replace("Rc::clone(&self.busy)", "self.busy.clone()");
        assert!(rules(&with_exit(&copy)).is_empty());
    }

    #[test]
    fn same_named_types_in_two_modules_keep_their_own_helpers() {
        let base = "mod a {
    struct U;
    impl U { fn start(&self) { self.busy.set(true); } fn stop(&self) { self.busy.set(false); } }
}
mod b {
    struct U;
    impl U {
        fn start(&self) {}
        fn stop(&self) {}
        fn up(&self) -> Result<(), E> {
            self.start();
            let r = put();
            self.stop();
            r
        }
    }
}";
        assert!(rules(&with_exit(base)).is_empty());
        // In a module whose own `U` has those helpers, the same calls pair up.
        let own = "mod a {
    struct U;
    impl U {
        fn start(&self) { self.busy.set(true); }
        fn stop(&self) { self.busy.set(false); }
        fn up(&self) -> Result<(), E> {
            self.start();
            let r = put();
            self.stop();
            r
        }
    }
}
mod b {
    struct U;
    impl U { fn start(&self) {} fn stop(&self) {} }
}";
        assert_eq!(rules(&with_exit(own)), [(NO_STUCK_FLAG, 8)]);
    }

    #[test]
    fn a_reset_of_a_shadowing_binding_is_not_the_undo() {
        let base = "fn up(busy: &Cell<bool>) -> Result<(), E> {
    busy.set(true);
    let r = put();
    busy.set(false);
    r
}";
        for branch in [
            "if bad() { let busy = Cell::new(true); busy.set(false); return Err(E); }",
            "match pick() { Some(busy) => { busy.set(false); return Err(E); } None => {} }",
            "if let Some(busy) = pick() { busy.set(false); return Err(E); }",
            "for busy in others() { busy.set(false); return Err(E); }",
        ] {
            let head = base.replace("let r = put();", &format!("let r = put();\n    {branch}"));
            assert_eq!(rules(&diff(base, &head)), [(NO_STUCK_FLAG, 4)], "{branch}");
        }
        // Resetting the real one first, then shadowing, is fine.
        let fine = "if bad() { busy.set(false); let busy = 1; return Err(E); }";
        let head = base.replace("let r = put();", &format!("let r = put();\n    {fine}"));
        assert!(rules(&diff(base, &head)).is_empty());
    }

    #[test]
    fn renaming_a_local_does_not_renew_its_body_finding() {
        let base = "fn up(busy: &Cell<bool>) -> Result<(), E> {
    busy.set(true);
    check()?;
    busy.set(false);
    g().map_err(|_| E::H)?;
    Ok(())
}";
        let head = base.replace("busy", "flag");
        let r = diff(base, &head);
        assert!(r.new_findings.is_empty(), "{:?}", rules(&r));
    }

    #[test]
    fn a_helper_that_may_set_the_flag_again_is_not_cleanup() {
        let code = |finish: &str| {
            format!(
                "struct U;
impl U {{
    {finish}
    fn up(&self) -> Result<(), E> {{
        self.busy.set(true);
        let r = put();
        self.finish();
        return Err(E);
    }}
}}"
            )
        };
        let again =
            code("fn finish(&self) { self.busy.set(false); if retry() { self.busy.set(true); } }");
        let base = again.replace("        return Err(E);\n", "        r\n");
        assert_eq!(rules(&diff(&base, &again)), [(NO_STUCK_FLAG, 8)]);
        // Setting something else afterwards doesn't matter.
        let other =
            code("fn finish(&self) { self.busy.set(false); if retry() { self.other.set(true); } }");
        let base = other.replace("        return Err(E);\n", "        r\n");
        assert!(rules(&diff(&base, &other)).is_empty());
    }

    #[test]
    fn a_return_whose_value_resets_first_is_fine() {
        let base = "fn up(&self) -> Result<(), E> {
    self.busy.set(true);
    let r = put();
    self.busy.set(false);
    r
}";
        let head = base.replace(
            "let r = put();",
            "if bad() { return { self.busy.set(false); Err(E) }; }\n    let r = put();",
        );
        assert!(rules(&diff(base, &head)).is_empty());
        // An exit in the value ahead of its reset still counts.
        let early = base.replace(
            "let r = put();",
            "if bad() { return { check()?; self.busy.set(false); Err(E) }; }\n    let r = put();",
        );
        assert_eq!(rules(&diff(base, &early)), [(NO_STUCK_FLAG, 3)]);
    }

    #[test]
    fn an_unpolled_async_block_does_not_set_the_flag_again() {
        let code = "struct U;
impl U {
    fn finish(&self) { self.busy.set(false); let _later = async { self.busy.set(true); }; }
    fn up(&self) -> Result<(), E> {
        self.busy.set(true);
        let r = put();
        self.finish();
        r
    }
}";
        let head = code.replace(
            "self.finish();\n        r",
            "self.finish();\n        return Err(E);",
        );
        assert!(rules(&diff(code, &head)).is_empty());
    }

    #[test]
    fn an_arm_that_matches_part_of_a_variant_does_not_cover_it() {
        let code = |extra: &str, arm: &str| {
            format!(
                "enum ApiError {{ A, B{extra} }}
fn status(e: &ApiError) -> u16 {{
    match e {{
        ApiError::A => 404,{arm}
        _ => 500,
    }}
}}"
            )
        };
        let base = code("", "");
        for (variant, arm) in [
            (", C(bool)", " ApiError::C(true) => 400,"),
            (
                ", C { strict: bool }",
                " ApiError::C { strict: true } => 400,",
            ),
        ] {
            assert_eq!(
                rules(&diff(&base, &code(variant, arm))),
                [(NO_CATCH_ALL, 5)],
                "{arm}"
            );
        }
        for (variant, arm) in [
            (", C(bool)", " ApiError::C(_) => 400,"),
            (", C(bool, u8)", " ApiError::C(..) => 400,"),
            (", C { strict: bool }", " ApiError::C { strict } => 400,"),
            (", C { strict: bool }", " ApiError::C { .. } => 400,"),
        ] {
            assert!(rules(&diff(&base, &code(variant, arm))).is_empty(), "{arm}");
        }
    }

    #[test]
    fn a_reset_inside_a_try_operand_is_fine() {
        let base = "fn up(&self) -> Result<(), E> {
    self.busy.set(true);
    let r = put();
    self.busy.set(false);
    r
}";
        let head = base.replace(
            "let r = put();",
            "if bad() { { self.busy.set(false); work() }?; }\n    let r = put();",
        );
        assert!(rules(&diff(base, &head)).is_empty());
        let early = base.replace(
            "let r = put();",
            "if bad() { { check()?; self.busy.set(false); work() }?; }\n    let r = put();",
        );
        assert_eq!(rules(&diff(base, &early)), [(NO_STUCK_FLAG, 3)]);
    }

    #[test]
    fn setting_the_flag_again_after_its_reset_is_not_cleanup() {
        let base = "fn up(&self) -> Result<(), E> {
    self.busy.set(true);
    let r = put();
    self.busy.set(false);
    r
}";
        let head = base.replace(
            "let r = put();",
            "if bad() { return { self.busy.set(false); self.busy.set(true); Err(E) }; }\n    let r = put();",
        );
        assert_eq!(rules(&diff(base, &head)), [(NO_STUCK_FLAG, 3)]);
        // Same inside a `?` operand.
        let op = base.replace(
            "let r = put();",
            "if bad() { { self.busy.set(false); self.busy.set(true); work() }?; }\n    let r = put();",
        );
        assert_eq!(rules(&diff(base, &op)), [(NO_STUCK_FLAG, 3)]);
    }

    #[test]
    fn only_the_returned_enum_counts_as_an_error_type() {
        let code = |extra: &str| {
            format!(
                "mod a {{ pub enum Status {{ X, Y }} fn f() -> Result<(), Status> {{ Ok(()) }} }}
mod b {{ pub enum Status {{ X, Y{extra} }} fn s(e: &Status) -> u8 {{ match e {{ Status::X => 1, _ => 2 }} }} }}"
            )
        };
        assert!(rules(&diff(&code(""), &code(", Z"))).is_empty());
        // Returned from `b` itself, it is the error type.
        let own = |extra: &str| {
            code(extra).replace(
                "fn s(e: &Status)",
                "fn g() -> Result<(), Status> { Ok(()) } fn s(e: &Status)",
            )
        };
        assert_eq!(rules(&diff(&own(""), &own(", Z"))), [(NO_CATCH_ALL, 2)]);
    }

    #[test]
    fn setting_the_flag_again_is_fine_when_a_reset_reliably_follows() {
        let base = "fn up(&self) -> Result<(), E> {
    self.busy.set(true);
    let r = put();
    self.busy.set(false);
    r
}";
        for value in [
            "{ self.busy.set(false); self.busy.set(true); self.busy.set(false); Err(E) }",
            "{ self.busy.set(false); if again() { self.busy.set(true); self.busy.set(false); } Err(E) }",
            "{ self.busy.set(false); match k() { A => { self.busy.set(true); self.busy.set(false); } _ => {} } Err(E) }",
        ] {
            let head = base.replace(
                "let r = put();",
                &format!("if bad() {{ return {value}; }}\n    let r = put();"),
            );
            assert!(rules(&diff(base, &head)).is_empty(), "{value}");
        }
        // Left set on one path, or by a loop body, it isn't cleanup.
        for value in [
            "{ self.busy.set(false); if again() { self.busy.set(true); } Err(E) }",
            "{ self.busy.set(false); for _ in 0..n { self.busy.set(true); } Err(E) }",
        ] {
            let head = base.replace(
                "let r = put();",
                &format!("if bad() {{ return {value}; }}\n    let r = put();"),
            );
            assert_eq!(rules(&diff(base, &head)), [(NO_STUCK_FLAG, 3)], "{value}");
        }
        // A helper whose branch sets and then resets is still cleanup.
        let helper = "struct U;
impl U {
    fn finish(&self) { self.busy.set(false); if retry() { self.busy.set(true); self.busy.set(false); } }
    fn up(&self) -> Result<(), E> {
        self.busy.set(true);
        let r = put();
        self.finish();
        r
    }
}";
        let head = helper.replace(
            "self.finish();\n        r",
            "self.finish();\n        return Err(E);",
        );
        assert!(rules(&diff(helper, &head)).is_empty());
    }

    #[test]
    fn a_helper_that_returns_with_the_flag_set_is_not_cleanup() {
        let code = |finish: &str| {
            format!(
                "struct U;
impl U {{
    {finish}
    fn up(&self) -> Result<(), E> {{
        self.busy.set(true);
        let r = put();
        self.finish();
        return Err(E);
    }}
}}"
            )
        };
        for finish in [
            "fn finish(&self) { self.busy.set(false); if retry() { self.busy.set(true); if failed() { return; } self.busy.set(false); } }",
            "fn finish(&self) { self.busy.set(false); self.busy.set(true); let Some(_) = next() else { return; }; self.busy.set(false); }",
        ] {
            let after = code(finish);
            let base = after.replace("        return Err(E);\n", "        r\n");
            assert_eq!(
                rules(&diff(&base, &after)),
                [(NO_STUCK_FLAG, 8)],
                "{finish}"
            );
        }
        // Returning only once it's reset again is fine.
        let fine = code(
            "fn finish(&self) { self.busy.set(false); if retry() { self.busy.set(true); if failed() { self.busy.set(false); return; } self.busy.set(false); } }",
        );
        let base = fine.replace("        return Err(E);\n", "        r\n");
        assert!(rules(&diff(&base, &fine)).is_empty());
    }

    #[test]
    fn a_loop_binding_that_shadows_the_flag_is_not_it() {
        let base = "fn up(busy: &Cell<bool>, locals: &[Cell<bool>]) -> Result<(), E> {
    busy.set(true);
    let r = put();
    busy.set(false);
    r
}";
        for value in [
            "{ busy.set(false); for busy in locals { busy.set(true); } Err(E) }",
            "{ busy.set(false); match pick() { Some(busy) => busy.set(true), None => {} } Err(E) }",
            "{ busy.set(false); if let Some(busy) = pick() { busy.set(true); } Err(E) }",
            "{ busy.set(false); while let Some(busy) = next() { busy.set(true); } Err(E) }",
        ] {
            let head = base.replace(
                "let r = put();",
                &format!("if bad() {{ return {value}; }}\n    let r = put();"),
            );
            assert!(rules(&diff(base, &head)).is_empty(), "{value}");
        }
    }

    #[test]
    fn a_break_past_the_reset_and_a_guard_that_sets_are_not_cleanup() {
        let code = |finish: &str| {
            format!(
                "struct U;
impl U {{
    {finish}
    fn up(&self) -> Result<(), E> {{
        self.busy.set(true);
        let r = put();
        self.finish();
        return Err(E);
    }}
}}"
            )
        };
        for finish in [
            "fn finish(&self) { self.busy.set(false); for _ in 0..n { self.busy.set(true); if failed() { break; } self.busy.set(false); } }",
            "fn finish(&self) { self.busy.set(false); 'out: { self.busy.set(true); if failed() { break 'out; } self.busy.set(false); } }",
            "fn finish(&self) { self.busy.set(false); match k() { _ if { self.busy.set(true); true } => {} _ => {} } }",
            "fn finish(&self) { self.busy.set(false); match k() { A if { self.busy.set(true); false } => {} _ => {} } }",
        ] {
            let after = code(finish);
            let base = after.replace("        return Err(E);\n", "        r\n");
            assert_eq!(
                rules(&diff(&base, &after)),
                [(NO_STUCK_FLAG, 8)],
                "{finish}"
            );
        }
        for finish in [
            // Reset before the break, or a `continue` back to a loop that resets.
            "fn finish(&self) { self.busy.set(false); for _ in 0..n { self.busy.set(true); if failed() { self.busy.set(false); break; } self.busy.set(false); } }",
            "fn finish(&self) { self.busy.set(false); loop { self.busy.set(true); self.busy.set(false); if done() { break; } } }",
            "fn finish(&self) { self.busy.set(false); match k() { _ if { self.busy.set(true); self.busy.set(false); true } => {} _ => {} } }",
        ] {
            let after = code(finish);
            let base = after.replace("        return Err(E);\n", "        r\n");
            assert!(rules(&diff(&base, &after)).is_empty(), "{finish}");
        }
    }

    #[test]
    fn guard_bindings_and_while_conditions_are_followed() {
        let code = |finish: &str| {
            format!(
                "struct U;
impl U {{
    {finish}
    fn up(&self) -> Result<(), E> {{
        self.busy.set(true);
        let r = put();
        self.finish();
        return Err(E);
    }}
}}"
            )
        };
        for finish in [
            // The guard's `busy` is the arm's binding, not the flag.
            "fn finish(&self) { self.busy.set(false); match &local() { busy if { busy.set(true); ready() } => (), _ => () } }",
            // The last, failing check of the condition resets it.
            "fn finish(&self) { self.busy.set(false); while { self.busy.set(false); retry() } { self.busy.set(true); } }",
        ] {
            let after = code(finish);
            let base = after.replace("        return Err(E);\n", "        r\n");
            assert!(rules(&diff(&base, &after)).is_empty(), "{finish}");
        }
        // A condition that sets it again, last check included, isn't cleanup.
        let sets = code(
            "fn finish(&self) { self.busy.set(false); while { self.busy.set(true); retry() } { self.busy.set(false); } }",
        );
        let base = sets.replace("        return Err(E);\n", "        r\n");
        assert_eq!(rules(&diff(&base, &sets)), [(NO_STUCK_FLAG, 8)]);
    }

    #[test]
    fn typed_and_ref_bindings_of_a_field_are_the_field() {
        for bind in [
            "let busy: &Cell<bool> = &self.busy;",
            "let ref busy = self.busy;",
        ] {
            let base = format!(
                "fn up(&self) -> Result<(), E> {{
    {bind}
    busy.set(true);
    let r = put();
    busy.set(false);
    r
}}"
            );
            assert_eq!(rules(&with_exit(&base)), [(NO_STUCK_FLAG, 4)], "{bind}");
        }
        // A typed owned local is still local.
        let owned = "fn up() -> Result<(), E> {
    let busy: Cell<bool> = Cell::new(false);
    busy.set(true);
    let r = put();
    busy.set(false);
    r
}";
        assert!(rules(&with_exit(owned)).is_empty());
    }

    #[test]
    fn a_closure_called_on_the_spot_runs_its_writes_now() {
        let base = "fn up(&self) -> Result<(), E> {
    (|| self.busy.set(true))();
    let r = put();
    (|| self.busy.set(false))();
    r
}";
        assert_eq!(rules(&with_exit(base)), [(NO_STUCK_FLAG, 3)]);
        // As cleanup in a helper: a return after it is fine.
        let helper = "struct U;
impl U {
    fn finish(&self) { (|| { self.busy.set(false); })() }
    fn up(&self) -> Result<(), E> {
        self.busy.set(true);
        let r = put();
        self.finish();
        r
    }
}";
        let head = helper.replace(
            "self.finish();\n        r",
            "self.finish();\n        return Err(E);",
        );
        assert!(rules(&diff(helper, &head)).is_empty());
        // A `return` inside it leaves the closure, not the helper.
        let inner = helper.replace(
            "(|| { self.busy.set(false); })()",
            "(|| { if skip() { return; } })(); self.busy.set(false);",
        );
        let head = inner.replace(
            "self.finish();\n        r",
            "self.finish();\n        return Err(E);",
        );
        assert!(rules(&diff(&inner, &head)).is_empty());
    }

    #[test]
    fn macro_arguments_are_followed() {
        let base = "fn up(&self) -> Result<(), E> {
    self.busy.set(true);
    let r = put();
    self.busy.set(false);
    r
}";
        // A `?` inside `println!` leaves before the reset.
        let head = base.replace(
            "let r = put();",
            "println!(\"{}\", name()?);\n    let r = put();",
        );
        assert_eq!(rules(&diff(base, &head)), [(NO_STUCK_FLAG, 3)]);
        // `debug_assert!` may not run, so a reset inside it isn't cleanup.
        let helper = |finish: &str| {
            format!(
                "struct U;
impl U {{
    {finish}
    fn up(&self) -> Result<(), E> {{
        self.busy.set(true);
        let r = put();
        self.finish();
        return Err(E);
    }}
}}"
            )
        };
        let debug = helper(
            "fn finish(&self) { self.busy.set(false); debug_assert!({ self.busy.set(true); true }); }",
        );
        let base = debug.replace("        return Err(E);\n", "        r\n");
        assert!(rules(&diff(&base, &debug)).is_empty());
        // `assert!` always runs, so the set inside it counts.
        let always = helper(
            "fn finish(&self) { self.busy.set(false); assert!({ self.busy.set(true); true }); }",
        );
        let base = always.replace("        return Err(E);\n", "        r\n");
        assert_eq!(rules(&diff(&base, &always)), [(NO_STUCK_FLAG, 8)]);
    }

    #[test]
    fn an_impl_for_a_path_files_helpers_under_the_type() {
        let base = "mod a {
    pub struct U;
    impl U {
        fn up(&self) -> Result<(), E> {
            self.start();
            let r = put();
            self.stop();
            r
        }
    }
}
mod a2 {
    impl super::a::U { fn start(&self) { self.busy.set(true); } fn stop(&self) { self.busy.set(false); } }
}
mod b {
    struct U;
    impl U { fn start(&self) {} fn stop(&self) {} }
}";
        assert_eq!(rules(&with_exit(base)), [(NO_STUCK_FLAG, 6)]);
    }

    #[test]
    fn macro_arguments_run_when_the_macro_runs_them() {
        let base = "fn up(&self) -> Result<(), E> {
    self.busy.set(true);
    let r = put();
    self.busy.set(false);
    r
}";
        // `matches!` evaluates its first argument; the pattern after isn't code.
        let head = base.replace(
            "let r = put();",
            "let _ = matches!(check()?, Some(_));\n    let r = put();",
        );
        assert_eq!(rules(&diff(base, &head)), [(NO_STUCK_FLAG, 3)]);
        // An `assert!` message runs only on failure, so it isn't cleanup.
        let msg = base.replace(
            "self.busy.set(false);\n    r",
            "assert!(ready(), \"{}\", { self.busy.set(false); 0 });\n    r",
        );
        let head = msg.replace("let r = put();", "check()?;\n    let r = put();");
        assert!(rules(&diff(&msg, &head)).is_empty(), "no undo to pair with");
        let helper = |finish: &str| {
            format!(
                "struct U;
impl U {{
    {finish}
    fn up(&self) -> Result<(), E> {{
        self.busy.set(true);
        let r = put();
        self.finish();
        return Err(E);
    }}
}}"
            )
        };
        let failing = base.replace(
            "let r = put();",
            "if bad() { return { self.busy.set(false); self.busy.set(true); assert!(ready(), \"{}\", { self.busy.set(false); 0 }); Err(E) }; }\n    let r = put();",
        );
        assert_eq!(rules(&diff(base, &failing)), [(NO_STUCK_FLAG, 3)]);
        // `assert_eq!`'s first two arguments always run.
        let eq = helper("fn finish(&self) { assert_eq!({ self.busy.set(false); 1 }, 1); }");
        let base3 = eq.replace("        return Err(E);\n", "        r\n");
        assert!(rules(&diff(&base3, &eq)).is_empty());
    }

    #[test]
    fn a_called_closure_that_can_skip_its_reset_is_a_maybe() {
        let base = "fn up(&self) -> Result<(), E> {
    self.busy.set(true);
    let r = put();
    (|| { if skip() { return; } self.busy.set(false); })();
    r
}";
        // Not sure cleanup: a `?` after it can leave the flag set.
        let head = base.replace("    r\n}", "    check()?;\n    r\n}");
        assert_eq!(rules(&diff(base, &head)), [(NO_STUCK_FLAG, 5)]);
        // One that resets on every path, its returns included, is cleanup.
        let sure = base.replace(
            "if skip() { return; }",
            "if skip() { self.busy.set(false); return; }",
        );
        let head = sure.replace("    r\n}", "    check()?;\n    r\n}");
        assert!(rules(&diff(&sure, &head)).is_empty());
    }

    #[test]
    fn an_unknown_macro_and_a_reset_condition_that_sets_again_are_not_cleanup() {
        let base = "fn up(&self) -> Result<(), E> {
    self.busy.set(true);
    let r = put();
    self.busy.set(false);
    r
}";
        // `ignore!` may never evaluate the reset it's given.
        let unknown = base.replace(
            "let r = put();",
            "if bad() { return { self.busy.set(false); self.busy.set(true); ignore!(self.busy.set(false)); Err(E) }; }\n    let r = put();",
        );
        assert_eq!(rules(&diff(base, &unknown)), [(NO_STUCK_FLAG, 3)]);
        // A known one, like `dbg!`, runs it.
        let known = unknown.replace("ignore!", "dbg!");
        assert!(rules(&diff(base, &known)).is_empty());
        // `if busy.swap(false) { busy.store(true) }` resets only sometimes.
        let atomics = "fn up(busy: &AtomicBool) -> Result<(), E> {
    busy.store(true, SeqCst);
    let r = put();
    if busy.swap(false, SeqCst) { busy.store(true, SeqCst); }
    r
}";
        let head = atomics.replace("    r\n}", "    check()?;\n    r\n}");
        assert_eq!(rules(&diff(atomics, &head)), [(NO_STUCK_FLAG, 5)]);
        // With nothing written back, the condition is the reset.
        let plain = atomics.replace("{ busy.store(true, SeqCst); }", "{ log(); }");
        let head = plain.replace("    r\n}", "    check()?;\n    r\n}");
        assert!(rules(&diff(&plain, &head)).is_empty());
    }

    #[test]
    fn standard_macro_syntax_and_unknown_macros() {
        let base = "fn up(&self) -> Result<(), E> {
    self.busy.set(true);
    let r = put();
    self.busy.set(false);
    r
}";
        for exit in [
            "let _v = vec![value()?; 4];",
            "let _m = matches!(value(), Some(_) if check()?);",
            "let _m = matches!(value(), Some(_) | None if check()?);",
        ] {
            let head = base.replace("let r = put();", &format!("{exit}\n    let r = put();"));
            assert_eq!(rules(&diff(base, &head)), [(NO_STUCK_FLAG, 3)], "{exit}");
        }
        // A `?` given to a macro that may never evaluate it isn't a certain exit.
        let head = base.replace("let r = put();", "ignore!(check()?);\n    let r = put();");
        assert!(rules(&diff(base, &head)).is_empty());
    }

    #[test]
    fn matches_guard_bindings_and_assert_failure_order() {
        let base = "fn up(&self) -> Result<(), E> {
    self.busy.set(true);
    let r = put();
    self.busy.set(false);
    r
}";
        let ret = |value: &str| {
            base.replace(
                "let r = put();",
                &format!("if bad() {{ return {value}; }}\n    let r = put();"),
            )
        };
        // The guard's `busy` is the pattern's binding, not the flag.
        let local = "fn up(busy: &Cell<bool>) -> Result<(), E> {
    busy.set(true);
    let r = put();
    busy.set(false);
    r
}";
        let head = local.replace(
            "let r = put();",
            "if bad() { return { busy.set(false); let _ = matches!(&cell(), busy if { busy.set(true); ready() }); Err(E) }; }\n    let r = put();",
        );
        assert!(rules(&diff(local, &head)).is_empty());
        // On failure the message arguments run in order: `check()?` leaves with it set.
        let failing = ret(
            "{ self.busy.set(false); assert!(ready(), \"{} {}\", { self.busy.set(true); 0 }, check()?); Err(E) }",
        );
        assert_eq!(rules(&diff(base, &failing)), [(NO_STUCK_FLAG, 3)]);
    }

    #[test]
    fn calling_an_async_closure_runs_nothing_yet() {
        let base = "fn up(&self) -> Result<(), E> {
    self.busy.set(true);
    let r = put();
    self.busy.set(false);
    r
}";
        // Not cleanup: a `?` after it, before the real reset, still leaves it set.
        let head = base.replace(
            "let r = put();",
            "let _f = (async || self.busy.set(false))();\n    check()?;\n    let r = put();",
        );
        assert_eq!(rules(&diff(base, &head)), [(NO_STUCK_FLAG, 4)]);
        // Nor does one that sets it spoil real cleanup in a return value.
        let head = base.replace(
            "let r = put();",
            "if bad() { return { self.busy.set(false); let _f = (async || self.busy.set(true))(); Err(E) }; }\n    let r = put();",
        );
        assert!(rules(&diff(base, &head)).is_empty());
    }

    #[test]
    fn arms_that_together_cover_a_variant_cover_it() {
        let code = |extra: &str, arms: &str| {
            format!(
                "enum ApiError {{ A, B{extra} }}
fn status(e: &ApiError) -> u16 {{
    match e {{
        ApiError::A => 404,{arms}
        _ => 500,
    }}
}}"
            )
        };
        let base = code("", "");
        for (variant, arms) in [
            (
                ", C(bool)",
                " ApiError::C(true) => 400, ApiError::C(false) => 401,",
            ),
            (", C(bool)", " ApiError::C(true | false) => 400,"),
            (
                ", C(bool)",
                " ApiError::C(true) | ApiError::C(false) => 400,",
            ),
            (
                ", C(Option<u8>)",
                " ApiError::C(Some(_)) => 400, ApiError::C(None) => 401,",
            ),
            (
                ", C(bool, bool)",
                " ApiError::C(true, _) => 400, ApiError::C(false, _) => 401,",
            ),
            (
                ", C { strict: bool }",
                " ApiError::C { strict: true } => 400, ApiError::C { strict: false } => 401,",
            ),
            (
                ", C(bool, bool, bool)",
                " ApiError::C(true, ..) => 400, ApiError::C(false, ..) => 401,",
            ),
            (
                ", C(std::option::Option<u8>)",
                " ApiError::C(Some(_)) => 400, ApiError::C(None) => 401,",
            ),
            // Another module's `Option`, not imported here, leaves the standard one.
            (
                ", C(Option<bool>) } mod custom { pub enum Option<T> { Some(T), None, Extra } ",
                " ApiError::C(Some(_)) | ApiError::C(None) => 400,",
            ),
        ] {
            assert!(
                rules(&diff(&base, &code(variant, arms))).is_empty(),
                "{arms}"
            );
        }
        for (variant, arms) in [
            (
                ", C(bool, bool)",
                " ApiError::C(true, true) => 400, ApiError::C(false, false) => 401,",
            ),
            (
                ", C(Option<bool>)",
                " ApiError::C(Some(true)) => 400, ApiError::C(None) => 401,",
            ),
            (", C(u8)", " ApiError::C(0) => 400, ApiError::C(1) => 401,"),
            (
                ", C(bool)",
                " ApiError::C(true) => 400, ApiError::C(false) if strict() => 401,",
            ),
            // The crate's own `Some` and `None`, not Option's: `Other` is left.
            (
                ", C(Payload) } enum Payload { Some(bool), None, Other",
                " ApiError::C(Some(_)) => 400, ApiError::C(None) => 401,",
            ),
            // Someone else's `Option`, by path or declared in the crate: `Extra` is left.
            (
                ", C(custom::Option<u8>) } mod custom { pub enum Option<T> { Some(T), None, Extra } ",
                " ApiError::C(Some(_)) => 400, ApiError::C(None) => 401,",
            ),
            (
                ", C(Option<u8>) } enum Option<T> { Some(T), None, Extra ",
                " ApiError::C(Some(_)) => 400, ApiError::C(None) => 401,",
            ),
            (
                ", C(Option<u8>) } use custom::Option; mod custom { pub enum Option<T> { Some(T), None, Extra } ",
                " ApiError::C(Some(_)) => 400, ApiError::C(None) => 401,",
            ),
            (
                ", C(Option<u8>) } use custom::*; mod custom { pub enum Option<T> { Some(T), None, Extra } ",
                " ApiError::C(Some(_)) => 400, ApiError::C(None) => 401,",
            ),
            (
                ", C(Option<u8>) } use self::custom::*; mod custom { pub enum Option<T> { Some(T), None, Extra } ",
                " ApiError::C(Some(_)) => 400, ApiError::C(None) => 401,",
            ),
            (
                ", C(Option<u8>) } use crate::custom::*; mod custom { pub enum Option<T> { Some(T), None, Extra } ",
                " ApiError::C(Some(_)) => 400, ApiError::C(None) => 401,",
            ),
            // `..` skips different fields: `C(false, _, true)` is left.
            (
                ", C(bool, bool, bool)",
                " ApiError::C(true, ..) => 400, ApiError::C(.., false) => 401,",
            ),
        ] {
            assert_eq!(
                rules(&diff(&base, &code(variant, arms))),
                [(NO_CATCH_ALL, 5)],
                "{arms}"
            );
        }
    }

    #[test]
    fn coverage_gives_up_on_patterns_too_big_to_check() {
        let code = |extra: &str, arms: &str| {
            format!(
                "enum ApiError {{ A{extra} }}
fn status(e: &ApiError) -> u16 {{
    match e {{
        ApiError::A => 404,{arms}
        _ => 500,
    }}
}}"
            )
        };
        let base = code("", "");
        let fields = vec!["bool"; 30].join(", ");
        // 2^30 rows if expanded.
        let all = vec!["true | false"; 30].join(", ");
        let head = code(
            &format!(", C({fields})"),
            &format!(" ApiError::C({all}) => 400,"),
        );
        assert_eq!(rules(&diff(&base, &head)), [(NO_CATCH_ALL, 5)]);
        // Few rows, but every column splits in two when checked.
        let arms: String = (0..30)
            .flat_map(|i| {
                ["true", "false"].map(|b| {
                    let mut row = vec!["_"; 30];
                    row[i] = b;
                    format!(" ApiError::C({}) => 400,", row.join(", "))
                })
            })
            .collect();
        let head = code(&format!(", C({fields})"), &arms);
        assert_eq!(rules(&diff(&base, &head)), [(NO_CATCH_ALL, 5)]);
    }

    #[test]
    fn closures_in_consts_get_the_body_rules() {
        let base = "const RUN: fn() -> Result<(), E> = || { g().map_err(E::G)?; Ok(()) };";
        let head = base.replace("E::G", "|_| E::H");
        assert_eq!(rules(&diff(base, &head)), [(NO_DISCARD, 1)]);
    }

    #[test]
    fn same_named_error_enums_in_two_modules_stay_apart() {
        let module = |extra: &str| {
            format!(
                "mod a {{ pub enum ApiError {{ X, Y{extra} }} fn s(e: &ApiError) -> u8 {{ match e {{ ApiError::X => 1, _ => 2 }} }} }}
mod b {{ pub enum ApiError {{ X, Y }} fn s(e: &ApiError) -> u8 {{ match e {{ ApiError::X => 1, _ => 2 }} }} }}"
            )
        };
        let r = diff(&module(""), &module(", Z"));
        let found: Vec<_> = r
            .new_findings
            .iter()
            .map(|f| f.finding.function.clone())
            .collect();
        assert_eq!(found, [Some("a::s".to_string())]);
        // Named by its full path from elsewhere, it resolves too.
        let outside = |extra: &str| {
            format!(
                "mod a {{ pub enum ApiError {{ X, Y{extra} }} }}
mod b {{ pub enum ApiError {{ X, Y }} }}
fn s(e: &a::ApiError) -> u8 {{ match e {{ crate::a::ApiError::X => 1, _ => 2 }} }}"
            )
        };
        assert_eq!(
            rules(&diff(&outside(""), &outside(", Z"))),
            [(NO_CATCH_ALL, 3)]
        );
    }

    #[test]
    fn crate_self_and_super_paths_pin_the_enum() {
        // `crate::ApiError` inside `m` is the root one, not `m::ApiError`.
        for prefix in ["crate::", "super::"] {
            let code = |extra: &str| {
                format!(
                    "pub enum ApiError {{ X, Y{extra} }}
mod m {{ pub enum ApiError {{ X, Y }} fn s(e: &{prefix}ApiError) -> u8 {{ match e {{ {prefix}ApiError::X => 1, _ => 2 }} }} }}"
                )
            };
            assert_eq!(
                rules(&diff(&code(""), &code(", Z"))),
                [(NO_CATCH_ALL, 2)],
                "{prefix}"
            );
        }
        // `self::ApiError` inside `m` is `m`'s, so growing the root one isn't news.
        let own = |extra: &str| {
            format!(
                "pub enum ApiError {{ X, Y{extra} }}
mod m {{ pub enum ApiError {{ X, Y }} fn s(e: &self::ApiError) -> u8 {{ match e {{ self::ApiError::X => 1, _ => 2 }} }} }}"
            )
        };
        assert!(rules(&diff(&own(""), &own(", Z"))).is_empty());
    }

    #[test]
    fn relative_glob_imports_of_a_custom_option_shadow_the_standard_one() {
        let code = |import: &str, extra: &str| {
            format!(
                "mod custom {{ pub enum Option<T> {{ Some(T), None, Extra }} }}
mod api {{ use {import}; mod inner {{ pub enum Option<T> {{ Some(T), None, Extra }} }}
pub enum ApiError {{ A{extra} }}
fn s(e: &ApiError) -> u8 {{ match e {{ ApiError::A => 1, ApiError::C(Some(_)) => 2, ApiError::C(None) => 3, _ => 4 }} }} }}"
            )
        };
        for import in ["super::custom::*", "crate::custom::*", "self::inner::*"] {
            assert_eq!(
                rules(&diff(&code(import, ""), &code(import, ", C(Option<u8>)"))),
                [(NO_CATCH_ALL, 4)],
                "{import}"
            );
        }
    }

    #[test]
    fn map_err_that_ignores_the_error_is_a_possible_finding() {
        let base = "fn f() -> Result<(), E> { g().map_err(E::G)?; Ok(()) }";
        for closure in ["|_| E::H", "|_e| E::H", "|_: GError| E::H"] {
            let head = base.replace("E::G", closure);
            let r = diff(base, &head);
            assert_eq!(rules(&r), [(NO_DISCARD, 1)], "{closure}");
            assert_eq!(r.new_findings[0].finding.confidence, Confidence::Possible);
        }
        // Renaming the fn doesn't make an existing discard new.
        let old = "fn f() -> Result<(), E> { g().map_err(|_| E::H)?; Ok(()) }";
        let renamed = old.replace("fn f(", "fn renamed(");
        assert!(rules(&diff(old, &renamed)).is_empty());
        for kept in [
            "|e| E::H(e)",
            "|_e| E::H(_e)",
            "|_e| E::H(format!(\"{_e}\"))",
        ] {
            let head = base.replace("E::G", kept);
            assert!(rules(&diff(base, &head)).is_empty(), "{kept}");
        }
    }

    const STATUS: &str = "enum ApiError { NotFound, Busy }
fn status(e: &ApiError) -> u16 {
    match e {
        ApiError::NotFound => 404,
        _ => 500,
    }
}";

    #[test]
    fn a_new_error_variant_caught_by_a_wildcard_is_a_possible_finding() {
        let head = STATUS.replace("Busy }", "Busy, Invalid }");
        let r = diff(STATUS, &head);
        assert_eq!(rules(&r), [(NO_CATCH_ALL, 5)]);
        assert!(r.new_findings[0].finding.message.contains("`Invalid`"));
        // Given its own arm, the wildcard no longer takes it.
        let handled = head.replace("_ => 500", "ApiError::Invalid => 400,\n        _ => 500");
        assert!(rules(&diff(STATUS, &handled)).is_empty());
        // A guarded arm handles it only sometimes: the rest still falls to `_`.
        let guarded = head.replace(
            "_ => 500",
            "ApiError::Invalid if strict() => 400,\n        _ => 500",
        );
        assert_eq!(rules(&diff(STATUS, &guarded)), [(NO_CATCH_ALL, 6)]);
        // Not an error type: an enum may grow a variant its catch-all is meant for.
        let colour = STATUS.replace("ApiError", "Colour");
        let more = colour.replace("Busy }", "Busy, Invalid }");
        assert!(rules(&diff(&colour, &more)).is_empty());
        // `Self::` inside the impl names the same enum.
        let in_impl = "enum ApiError { A, B }
impl ApiError { fn code(&self) -> u16 { match self { Self::A => 1, _ => 2 } } }";
        let grown = in_impl.replace("A, B }", "A, B, C }");
        assert_eq!(rules(&diff(in_impl, &grown)), [(NO_CATCH_ALL, 2)]);
    }

    #[test]
    fn a_new_try_inside_a_loop_raises_the_risk() {
        let base = "fn f(rows: &[R]) -> Result<(), E> { insert_all(rows)?; Ok(()) }";
        let head = "fn f(rows: &[R]) -> Result<(), E> { for r in rows { insert(r)?; } Ok(()) }";
        let r = diff(base, head);
        assert!(r.functions[0].fails_mid_loop);
        assert_eq!(r.risk, Risk::Moderate);
        assert!(r.markdown.contains("inside a loop"));
        // An existing `?` moved into a loop counts too.
        let moved =
            "fn f(rows: &[R]) -> Result<(), E> { for r in rows { insert_all(rows)?; } Ok(()) }";
        let r = diff(base, moved);
        assert!(r.functions[0].fails_mid_loop, "{r:?}");
        // A loop that already had one isn't news.
        let more = head.replace("insert(r)?;", "insert(r)?; index(r)?;");
        let r = diff(head, &more);
        assert!(!r.functions[0].fails_mid_loop);
        assert_eq!(r.risk, Risk::Low);
    }

    const BASE: &str = "fn a() -> Result<u32, E> { Ok(1) }
        fn b() -> Result<u32, E> { Ok(1) }
        fn f() -> Result<u32, Top> { let x = a()?; Ok(x) }";

    #[test]
    fn no_railway_change_means_no_comment() {
        let r = diff(BASE, BASE);
        assert!(!r.changed && r.markdown.is_empty() && r.functions.is_empty());
        assert_eq!(r.risk, Risk::Low);
    }

    #[test]
    fn edits_that_leave_the_railway_alone_are_silent() {
        let head = "// a new comment
            fn extra() -> u32 { 1 + 1 }

            fn a() -> Result<u32, E> { Ok(2) }
            fn b() -> Result<u32, E> { Ok(1) }
            fn f() -> Result<u32, Top> {
                let y = a()?;
                println!(\"{y}\");
                Ok(y + 1)
            }";
        assert!(!diff(BASE, head).changed);
    }

    #[test]
    fn renaming_a_local_is_not_a_change() {
        let base = "fn f(a: A) -> Result<u32, E> { let n = a.get().unwrap(); a.put()?; Ok(n) }";
        let head = "fn f(b: A) -> Result<u32, E> { let n = b.get().unwrap(); b.put()?; Ok(n) }";
        assert!(!diff(base, head).changed);
    }

    #[test]
    fn moved_code_is_not_new() {
        let code = "fn g() -> Result<u32, E> { let n = x().unwrap(); y()?; Ok(n) }";
        let base = report(&[("src/lib.rs", code), ("src/other.rs", "")]);
        let head = report(&[("src/lib.rs", ""), ("src/other.rs", code)]);
        let r = compare(&base, &head, false);
        assert!(!r.changed, "{r:?}");
        assert_eq!(r.moved, 1);
    }

    #[test]
    fn moved_and_edited_shows_only_the_edit() {
        let base = report(&[
            (
                "src/lib.rs",
                "fn g() -> Result<u32, E> { x().unwrap(); y()?; Ok(1) }",
            ),
            ("src/other.rs", ""),
        ]);
        let head = report(&[
            ("src/lib.rs", ""),
            (
                "src/other.rs",
                "fn g() -> Result<u32, E> { x().unwrap(); y()?; z()?; Ok(1) }",
            ),
        ]);
        let r = compare(&base, &head, false);
        assert_eq!(r.functions.len(), 1);
        let f = &r.functions[0];
        assert_eq!(
            (f.status, f.moved_from.as_deref(), f.added.len()),
            (Status::Changed, Some("g"), 1)
        );
        assert!(r.new_findings.is_empty());
    }

    #[test]
    fn a_new_step_is_low_risk_and_shown() {
        let head = BASE.replace("let x = a()?;", "let x = a()?; b()?;");
        let r = diff(BASE, &head);
        assert_eq!((r.changed, r.risk), (true, Risk::Low));
        assert_eq!(r.functions[0].added[0].kind, ItemKind::Step);
        assert!(
            r.markdown
                .starts_with("<!-- cargo-errpath-review -->\n## Error path review: low risk"),
            "{}",
            r.markdown
        );
        assert!(
            r.markdown.contains("- added step `b` → `E`"),
            "{}",
            r.markdown
        );
        assert!(
            r.markdown.contains("```mermaid\nflowchart LR"),
            "{}",
            r.markdown
        );
    }

    #[test]
    fn only_new_panics_are_reported() {
        let base = "fn f() -> u32 { x().unwrap() }";
        let head = "fn f() -> u32 { x().unwrap() + y().expect(\"y\") }";
        let r = diff(base, head);
        let got: Vec<_> = r
            .new_findings
            .iter()
            .map(|f| (f.severity.as_str(), f.finding.rule.as_str(), f.finding.line))
            .collect();
        assert_eq!(got, [("warning", NO_PANIC, 1)]);
        assert_eq!(r.risk, Risk::Moderate);
    }

    #[test]
    fn a_dropped_error_is_high_risk() {
        let head = BASE.replace("let x = a()?;", "let x = a().unwrap_or_default();");
        let r = diff(BASE, &head);
        assert_eq!(r.risk, Risk::High);
        assert_eq!(r.new_findings[0].severity, "error");
        assert_eq!(r.new_findings[0].finding.rule, NO_SWALLOW);
        assert_eq!(r.functions[0].removed[0].kind, ItemKind::Step);
    }

    #[test]
    fn handling_an_error_locally_is_a_recovery() {
        let head = BASE.replace(
            "let x = a()?;",
            "let x = match a() { Ok(v) => v, Err(e) => { log(e); 0 } };",
        );
        let r = diff(BASE, &head);
        assert_eq!(r.risk, Risk::Moderate);
        assert_eq!(r.functions[0].added[0].kind, ItemKind::Recover);
        // `log` is a plain function: nothing reaches a trace.
        assert_eq!(r.new_findings[0].finding.rule, NO_TRACE);
        assert_eq!(r.new_findings[0].severity, "warning");

        // Recording it clears the finding.
        let traced = head.replace("log(e);", "tracing::warn!(error = %e);");
        assert!(diff(BASE, &traced).new_findings.is_empty());
        // And dropping the record later is new.
        assert_eq!(diff(&traced, &head).new_findings[0].finding.rule, NO_TRACE);
        assert!(
            r.markdown.contains("handled error from `a`"),
            "{}",
            r.markdown
        );
        assert!(r.markdown.contains("handled: a (match)"), "{}", r.markdown);
    }

    #[test]
    fn handling_a_different_error_is_a_change() {
        let src = |pat: &str| {
            format!(
                "fn a() -> Result<u32, E> {{ Ok(1) }} fn f() {{ if let Err({pat}) = a() {{ log(); }} }}"
            )
        };
        let r = diff(&src("E::A"), &src("E::B"));
        assert_eq!(r.risk, Risk::Moderate);
        assert!(
            r.markdown.contains("arms `Err(E::A)` → `Err(E::B)`"),
            "{}",
            r.markdown
        );
    }

    #[test]
    fn a_guard_on_a_handed_back_error_is_a_change() {
        let src = |guard: &str| {
            format!("fn a() -> Result<u32, E> {{ Ok(1) }}
                fn f(retry: bool) -> Result<u32, E> {{ match a() {{ Ok(v) => Ok(v), err if {guard} => err, _ => Ok(0) }} }}")
        };
        let r = diff(&src("retry"), &src("!retry"));
        assert!(r.changed);
        assert_eq!(r.risk, Risk::Moderate);
    }

    #[test]
    fn a_rebound_error_is_neither_handed_back_nor_handled() {
        let src = |arm: &str| {
            format!(
                "fn a() -> Result<u32, E> {{ Ok(1) }}
                fn f() -> Result<u32, E> {{ match a() {{ Ok(v) => Ok(v), {arm} }} }}"
            )
        };
        for arm in [
            "err => { let err = Ok(0); err }",
            "err => { let err = Err(E::B); err }",
            "mut err => { err = Ok(0); err }",
            "mut err => { reset(&mut err); err }",
        ] {
            let r = diff(&src("err => err"), &src(arm));
            assert!(r.changed, "{arm}");
            let f = &r.functions[0];
            assert!(f.added.is_empty(), "{arm}: {:?}", f.added);
            assert_eq!(f.removed[0].kind, ItemKind::Step, "{arm}");
        }
    }

    #[test]
    fn a_possible_drop_is_a_warning() {
        let r = diff("fn f(t: T) {}", "fn f(t: T) { let _ = t.send(1); }");
        assert_eq!(
            (r.new_findings[0].severity.as_str(), r.risk),
            ("warning", Risk::Moderate)
        );
    }

    #[test]
    fn allowing_a_new_finding_still_shows_it() {
        let r = diff(
            "fn f() {}",
            "fn f() {\n// errpath: allow(no-panic) proven safe\nx().unwrap();\n}",
        );
        assert!(r.new_findings.is_empty());
        assert_eq!(r.new_allows.len(), 1);
        assert!(r.markdown.contains("proven safe"), "{}", r.markdown);
    }

    #[test]
    fn a_new_bad_allow_is_reported_once() {
        let bad = "// errpath: allow(no-panic)\nfn f() {}";
        let r = diff("fn f() {}", bad);
        assert_eq!(r.new_findings[0].finding.rule, BAD_ALLOW);
        assert_eq!(r.new_findings[0].severity, "warning");
        assert!(!diff(bad, bad).changed);
    }

    #[test]
    fn a_changed_error_type_is_moderate_and_policy_is_left_to_the_reader() {
        let r = diff(
            "fn f() -> Result<(), MyError> { Ok(()) }",
            "fn f() -> Result<(), Box<dyn std::error::Error>> { Ok(()) }",
        );
        assert_eq!(r.risk, Risk::Moderate);
        assert!(
            r.markdown
                .contains("returns `Result<_, MyError>` → `Result<_, Box<dyn std::error::Error>>`"),
            "{}",
            r.markdown
        );
    }

    #[test]
    fn changing_a_callee_error_is_a_change() {
        let head = BASE.replace("fn a() -> Result<u32, E>", "fn a() -> Result<u32, F>");
        let r = diff(BASE, &head);
        let f = r.functions.iter().find(|f| f.id == "f").unwrap();
        assert_eq!(
            (f.added[0].error.as_deref(), f.removed[0].error.as_deref()),
            (Some("F"), Some("E"))
        );
    }

    #[test]
    fn reordering_exits_is_flagged() {
        let base = "fn f() -> Result<(), E> { a()?; b()?; Ok(()) }";
        let head = "fn f() -> Result<(), E> { b()?; a()?; Ok(()) }";
        let r = diff(base, head);
        assert!(r.functions[0].reordered);
        assert_eq!(r.risk, Risk::Moderate);
    }

    #[test]
    fn new_and_removed_fns_alone_stay_silent() {
        let r = diff(
            "fn old() -> Result<(), E> { a()?; Ok(()) } fn pure_old() {}",
            "fn fresh() -> Result<(), F> { b()?; c()?; Ok(()) } fn pure_new() {}",
        );
        assert!(!r.changed && r.markdown.is_empty(), "{r:?}");
        assert_eq!((r.new_functions, r.removed_functions), (1, 1));
    }

    #[test]
    fn a_new_fn_with_a_finding_is_listed() {
        let r = diff("", "fn fresh() { x().unwrap(); }");
        assert_eq!(r.functions[0].status, Status::Added);
        assert_eq!(r.new_findings.len(), 1);
    }

    #[test]
    fn a_method_name_match_is_never_certain() {
        // `Local::send` is unrelated to `tx`, so this is at most a guess.
        let local = "struct Local; impl Local { fn send(&self) -> Result<(), E> { Ok(()) } }";
        let base = format!("{local} fn f(tx: T) {{}}");
        let r = diff(
            &base,
            &format!("{local} fn f(tx: T) {{ let _ = tx.send(); }}"),
        );
        assert_eq!(
            (r.new_findings[0].finding.confidence, r.risk),
            (Confidence::Possible, Risk::Moderate)
        );
        // ...and one returning nothing proves nothing about `tx` either.
        let local = "struct Local; impl Local { fn send(&self) {} }";
        let r = diff(
            &format!("{local} fn f(tx: T) {{}}"),
            &format!("{local} fn f(tx: T) {{ let _ = tx.send(); }}"),
        );
        assert_eq!(r.new_findings.len(), 1);
    }

    #[test]
    fn unseen_changes_are_said_out_loud() {
        let r = diff("fn f() {}", "fn f() { ready!(a()?); }");
        assert_eq!(r.functions[0].added[0].kind, ItemKind::MacroTry);
        let r = diff("fn f() {}", "fn f() {} wrap! { g => { a()?; } }");
        assert!(
            r.changed && r.notes[0].contains("from 0 to 1"),
            "{:?}",
            r.notes
        );
        let r = diff("fn f() {}", "fn (");
        assert!(r.notes[0].contains("could not be read"), "{:?}", r.notes);
        assert_eq!(r.risk, Risk::Moderate);
    }

    #[test]
    fn diagrams_collapse_on_request() {
        let head = BASE.replace("let x = a()?;", "let x = a()?; b()?;");
        let r = compare(
            &report(&[("src/lib.rs", BASE)]),
            &report(&[("src/lib.rs", &head)]),
            true,
        );
        assert!(
            r.markdown
                .contains("<details><summary>Error path diagram</summary>"),
            "{}",
            r.markdown
        );
    }

    #[test]
    fn moving_a_step_into_a_branch_is_a_change() {
        let base = "fn f(b: bool) -> Result<(), E> { a()?; if b { c()?; } Ok(()) }";
        let head = "fn f(b: bool) -> Result<(), E> { if b { a()?; c()?; } Ok(()) }";
        let r = diff(base, head);
        assert!(r.changed, "{r:?}");
        assert_eq!(r.risk, Risk::Moderate);
    }

    #[test]
    fn moving_a_step_into_a_loop_is_a_change() {
        let base = "fn f(xs: X) -> Result<(), E> { a()?; for x in xs { c()?; } Ok(()) }";
        let head = "fn f(xs: X) -> Result<(), E> { for x in xs { a()?; c()?; } Ok(()) }";
        assert!(diff(base, head).changed);
    }

    #[test]
    fn changing_when_a_branch_runs_is_a_change() {
        let base = "fn f(n: u32) -> Result<(), E> { if n > 1 { a()?; } Ok(()) }";
        let head = "fn f(n: u32) -> Result<(), E> { if n > 2 { a()?; } Ok(()) }";
        assert!(diff(base, head).changed);
    }

    #[test]
    fn a_new_early_return_is_a_change() {
        let base = "fn f(n: u32) -> Result<(), E> { a()?; Ok(()) }";
        let head = "fn f(n: u32) -> Result<(), E> { if n > 1 { return Ok(()); } a()?; Ok(()) }";
        assert!(diff(base, head).changed);
    }

    #[test]
    fn changing_an_error_conversion_is_a_change() {
        let base = "fn f() -> Result<(), Top> { a().map_err(Top::A)?; Ok(()) }";
        let head = "fn f() -> Result<(), Top> { a().map_err(Top::B)?; Ok(()) }";
        let r = diff(base, head);
        assert!(r.changed, "{r:?}");
        assert_eq!(r.risk, Risk::Moderate);
        assert!(
            r.markdown.contains("`map_err(Top::A)` → `map_err(Top::B)`"),
            "{}",
            r.markdown
        );
    }

    #[test]
    fn removing_an_allow_makes_the_finding_new() {
        let base = "fn f() {\n// errpath: allow(no-panic) proven safe\nx().unwrap();\n}";
        let head = "fn f() {\n\nx().unwrap();\n}";
        let r = diff(base, head);
        assert_eq!(r.new_findings.len(), 1, "{r:?}");
        assert_eq!(r.new_findings[0].finding.rule, NO_PANIC);
    }

    #[test]
    fn adding_an_allow_to_an_existing_finding_is_shown() {
        let base = "fn f() {\n\nx().unwrap();\n}";
        let head = "fn f() {\n// errpath: allow(no-panic) proven safe\nx().unwrap();\n}";
        let r = diff(base, head);
        assert_eq!(r.new_allows.len(), 1, "{r:?}");
        assert!(r.markdown.contains("proven safe"), "{}", r.markdown);
    }

    #[test]
    fn a_branch_move_says_where_from_and_to() {
        let base = "fn f(b: bool) -> Result<(), E> { a()?; if b { c()?; } Ok(()) }";
        let head = "fn f(b: bool) -> Result<(), E> { if b { a()?; c()?; } Ok(()) }";
        let r = diff(base, head);
        assert!(
            r.markdown
                .contains("step `a`: moved from `top level` to `if b → yes`"),
            "{}",
            r.markdown
        );
    }

    #[test]
    fn a_long_condition_differing_past_the_label_cap_is_a_change() {
        let cond = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let base = format!("fn f() -> Result<(), E> {{ if {cond}1 {{ a()?; }} Ok(()) }}");
        let head = format!("fn f() -> Result<(), E> {{ if {cond}2 {{ a()?; }} Ok(()) }}");
        assert!(diff(&base, &head).changed);
    }

    #[test]
    fn rewording_context_is_shown_but_stays_low_risk() {
        let base = "fn f() -> Result<(), E> { a().context(\"loading\")?; Ok(()) }";
        let head = "fn f() -> Result<(), E> { a().context(\"reading\")?; Ok(()) }";
        let r = diff(base, head);
        assert_eq!((r.changed, r.risk), (true, Risk::Low));
    }

    #[test]
    fn conversions_are_kept_in_the_ir_in_order() {
        let r = analyse("fn f() -> Result<(), E> { a().map_err(X).context(\"c\")?; Ok(()) }");
        let Node::Step { conversions, .. } = &r.functions[0].nodes[0] else {
            panic!()
        };
        assert_eq!(conversions, &["map_err(X)", "context(\"c\")"]);
    }

    #[test]
    fn a_loop_can_be_skipped_in_the_diagram() {
        let src = "fn f(xs: X) -> Result<(), E> { for x in xs { return Err(E); } a()?; Ok(()) }";
        let out = render("f", &analyse(src).functions[0].nodes);
        assert!(out.contains("subgraph G1[\"for x in xs\"]"), "{out}");
        assert!(out.contains("-->|\"done\"| S"), "{out}"); // zero iterations reach `a`
    }

    #[test]
    fn every_result_says_what_it_could_not_see() {
        let r = diff(
            "fn f() { ready!(a()?); }",
            "fn f() { ready!(a()?); } wrap! { g => { b()?; } }",
        );
        assert_eq!((r.coverage.macro_try, r.coverage.item_macro_try), (1, 1));
        assert!(
            r.markdown.contains("2 `?` inside macros weren't analysed"),
            "{}",
            r.markdown
        );
        let quiet = diff("fn f() { ready!(a()?); }", "fn f() { ready!(a()?); }");
        assert!(!quiet.changed);
        assert!(
            quiet.summary.contains("not analysed: 1 `?` in macros"),
            "{}",
            quiet.summary
        );
    }

    #[test]
    fn a_step_in_a_match_guard_is_seen() {
        let base = "fn f(n: u32) -> Result<(), E> { match n { 0 if a()? => {} _ => {} } Ok(()) }";
        let head = "fn f(n: u32) -> Result<(), E> { match n { 0 if b()? => {} _ => {} } Ok(()) }";
        let r = diff(base, head);
        assert!(r.changed, "{r:?}");
        assert_eq!(r.functions[0].added[0].label, "b");
    }

    #[test]
    fn a_panic_in_a_match_guard_is_a_finding() {
        let r = diff(
            "fn f(n: u32) { match n { 0 => {} _ => {} } }",
            "fn f(n: u32) { match n { 0 if a().unwrap() => {} _ => {} } }",
        );
        assert_eq!(r.new_findings.len(), 1, "{r:?}");
    }

    #[test]
    fn changing_a_guard_condition_is_a_change() {
        let base =
            "fn f(n: u32) -> Result<(), E> { match n { x if x > 1 => g()?, _ => {} } Ok(()) }";
        let head =
            "fn f(n: u32) -> Result<(), E> { match n { x if x > 2 => g()?, _ => {} } Ok(()) }";
        assert!(diff(base, head).changed);
    }

    #[test]
    fn swapping_and_for_or_is_a_change() {
        let base = "fn f(b: bool) -> Result<(), E> { if b && a()? { g(); } Ok(()) }";
        let head = "fn f(b: bool) -> Result<(), E> { if b || a()? { g(); } Ok(()) }";
        let r = diff(base, head);
        assert!(r.changed, "{r:?}");
        assert_eq!(r.risk, Risk::Moderate);
    }

    #[test]
    fn the_right_operand_of_a_short_circuit_is_conditional() {
        let r = diff(
            "fn f(b: bool) -> Result<(), E> { let x = a()?; let y = b && x; Ok(()) }",
            "fn f(b: bool) -> Result<(), E> { let y = b && a()?; Ok(()) }",
        );
        assert_eq!(r.risk, Risk::Moderate);
        assert!(r.markdown.contains("to `b && … → true`"), "{}", r.markdown);
    }

    #[test]
    fn a_reorder_survives_another_change() {
        let base = "fn f() -> Result<(), E> { a()?; b().context(\"old\")?; Ok(()) }";
        let head = "fn f() -> Result<(), E> { b().context(\"new\")?; a()?; Ok(()) }";
        let r = diff(base, head);
        assert!(r.functions[0].reordered, "{r:?}");
        assert_eq!(r.risk, Risk::Moderate);
    }

    #[test]
    fn a_reorder_survives_an_added_step() {
        let base = "fn f() -> Result<(), E> { a()?; b()?; Ok(()) }";
        let head = "fn f() -> Result<(), E> { c()?; b()?; a()?; Ok(()) }";
        assert!(diff(base, head).functions[0].reordered);
    }

    #[test]
    fn a_new_step_alone_is_not_a_reorder() {
        let base = "fn f() -> Result<(), E> { a()?; b()?; Ok(()) }";
        let head = "fn f() -> Result<(), E> { a()?; c()?; b()?; Ok(()) }";
        let r = diff(base, head);
        assert!(!r.functions[0].reordered);
        assert_eq!(r.risk, Risk::Low);
    }

    #[test]
    fn swapping_identical_calls_in_different_places_is_a_change() {
        let base = "fn f(x: bool) -> Result<(), E> { a()?; if x { a()?; } Ok(()) }";
        let head = "fn f(x: bool) -> Result<(), E> { if x { a()?; } a()?; Ok(()) }";
        assert!(diff(base, head).changed);
    }

    #[test]
    fn reviewed_code_cannot_inject_into_the_comment() {
        let head = "fn f() {\n// railway-free ![x](http://evil/a.png)\n// errpath: allow(no-panic) @org/team ![x](http://evil/a.png) `close\nx().unwrap();\n}";
        let r = diff(
            "fn f() {\n// errpath: allow(no-panic) ok then\nx().unwrap();\n}",
            head,
        );
        let line = r
            .markdown
            .lines()
            .find(|l| l.contains("allow comment"))
            .unwrap();
        assert!(
            line.contains("``@org/team ![x](http://evil/a.png) `close``"),
            "{line}"
        );
    }

    #[test]
    fn code_spans_hold_any_text() {
        assert_eq!(span("a"), "`a`");
        assert_eq!(span("a`b"), "``a`b``");
        assert_eq!(span("`a"), "`` `a ``");
        assert_eq!(span("a\nb\r# heading"), "`a b # heading`");
        assert_eq!(span(&"x".repeat(999)).len(), 202);
    }

    #[test]
    fn a_backtick_cannot_close_the_diagram_fence() {
        let src = "fn f() -> Result<(), E> { if s == \"```\" { a()?; } Ok(()) }";
        let out = render("f", &analyse(src).functions[0].nodes);
        assert!(!out.contains('`'), "{out}");
    }

    #[test]
    fn only_a_packages_own_support_dirs_are_skipped() {
        for path in [
            "tests/it.rs",
            "benches/b.rs",
            "examples/e.rs",
            "crates/a/tests/it.rs",
            "tests/src/x.rs",
        ] {
            assert!(is_support_code(path), "{path}");
        }
        for path in [
            "src/lib.rs",
            "src/tests/pay.rs",
            "crates/a/src/examples/x.rs",
            "src/benches.rs",
        ] {
            assert!(!is_support_code(path), "{path}");
        }
    }

    #[test]
    fn an_unwrap_behind_a_production_feature_is_a_finding() {
        let r = diff(
            "#[cfg(feature = \"latest\")] fn f() {}",
            "#[cfg(feature = \"latest\")] fn f() { x().unwrap(); }",
        );
        assert_eq!(r.new_findings.len(), 1, "{r:?}");
    }

    #[test]
    fn changing_a_let_else_pattern_is_a_change() {
        let base = "fn f(x: Option<u32>) -> Result<(), E> { let Some(0) = x else { return Err(E); }; Ok(()) }";
        let head = "fn f(x: Option<u32>) -> Result<(), E> { let Some(1) = x else { return Err(E); }; Ok(()) }";
        let r = diff(base, head);
        assert!(r.changed, "{r:?}");
        assert_eq!(r.risk, Risk::Moderate);
    }

    #[test]
    fn changing_a_let_else_initializer_is_a_change() {
        let base =
            "fn f() -> Result<(), E> { let Some(v) = first() else { return Err(E); }; Ok(()) }";
        let head =
            "fn f() -> Result<(), E> { let Some(v) = last() else { return Err(E); }; Ok(()) }";
        assert!(diff(base, head).changed);
    }

    #[test]
    fn inverting_a_break_before_a_step_is_a_change() {
        let base = "fn f(b: bool) -> Result<(), E> { loop { if b { break; } a()?; } Ok(()) }";
        let head = "fn f(b: bool) -> Result<(), E> { loop { if !b { break; } a()?; } Ok(()) }";
        let r = diff(base, head);
        assert!(r.changed, "{r:?}");
        assert_eq!(r.risk, Risk::Moderate);
    }

    #[test]
    fn a_continue_and_its_target_are_seen() {
        let base = "fn f(b: bool) -> Result<(), E> { 'o: for x in y { for z in w { if b { continue; } a()?; } } Ok(()) }";
        let head = "fn f(b: bool) -> Result<(), E> { 'o: for x in y { for z in w { if b { continue 'o; } a()?; } } Ok(()) }";
        assert!(diff(base, head).changed);
    }

    #[test]
    fn a_loop_with_nothing_fallible_stays_quiet() {
        let base = "fn f(xs: X) { for x in xs { if x > 1 { break; } println!(\"a\"); } }";
        let head = "fn f(xs: X) { for x in xs { if x > 2 { continue; } println!(\"b\"); } }";
        assert!(!diff(base, head).changed);
    }

    #[test]
    fn a_break_leaves_the_loop_in_the_diagram() {
        let src = "fn f(b: bool) -> Result<(), E> { loop { if b { break; } a()?; } c()?; Ok(()) }";
        let out = render("f", &analyse(src).functions[0].nodes);
        assert!(out.contains("([\"break\"])"), "{out}");
        let id = out
            .lines()
            .find(|l| l.contains("break"))
            .unwrap()
            .trim()
            .split('(')
            .next()
            .unwrap();
        assert!(
            out.lines()
                .any(|l| l.trim().starts_with(&format!("{id} --> S"))),
            "{out}"
        );
    }

    #[test]
    fn a_trait_contract_change_is_seen() {
        let r = diff(
            "trait T { fn f(&self) -> Result<(), A>; }",
            "trait T { fn f(&self) -> Result<(), B>; }",
        );
        assert_eq!((r.changed, r.risk), (true, Risk::Moderate));
    }

    #[test]
    fn a_conversion_away_from_an_exit_is_seen() {
        let base = "fn f() -> Result<(), E> { let r = a().map_err(X); g(r); Ok(()) }";
        let head = "fn f() -> Result<(), E> { let r = a().map_err(Y); g(r); Ok(()) }";
        let r = diff(base, head);
        assert_eq!((r.changed, r.risk), (true, Risk::Moderate));
    }

    #[test]
    fn a_conversion_at_a_step_is_recorded_once() {
        let r = analyse("fn f() -> Result<(), E> { a().map_err(X).map_err(Y)?; Ok(()) }");
        assert_eq!(r.functions[0].nodes.len(), 1, "{:?}", r.functions[0].nodes);
    }

    #[test]
    fn a_conversion_in_an_argument_is_its_own() {
        let n = nodes(
            "fn f() -> Result<(), E> { a(b().map_err(X))?; Ok(()) }",
            "f",
        );
        assert!(matches!(n[0], Node::Convert { .. }), "{n:?}");
    }

    #[test]
    fn swapping_which_call_panics_is_a_change() {
        let r = diff("fn f() { a().unwrap(); }", "fn f() { b().unwrap(); }");
        assert_eq!(r.new_findings.len(), 1, "{r:?}");
    }

    #[test]
    fn a_jump_out_of_an_inner_loop_keeps_that_loop() {
        let src = |c: &str| {
            format!(
                "fn f(xs: X) -> Result<(), E> {{ 'o: for x in xs {{ for y in x {{ if {c} {{ break 'o; }} }} a()?; }} Ok(()) }}"
            )
        };
        let r = diff(&src("y > 1"), &src("y < 1"));
        assert!(r.changed, "{r:?}");
        assert_eq!(r.risk, Risk::Moderate);
    }

    #[test]
    fn jumps_that_stay_inside_nested_loops_stay_quiet() {
        let src = |c: &str| {
            format!(
                "fn f(xs: X) {{ 'o: for x in xs {{ for y in x {{ if {c} {{ break 'o; }} }} }} }}"
            )
        };
        assert!(!diff(&src("y > 1"), &src("y < 1")).changed);
    }

    #[test]
    fn continue_goes_back_to_the_head_of_its_loop() {
        let out = render(
            "f",
            &analyse("fn f() -> Result<(), E> { loop { a()?; continue; } b()?; Ok(()) }").functions
                [0]
            .nodes,
        );
        let head = out
            .lines()
            .find(|l| l.contains("((\"repeat\"))"))
            .unwrap()
            .trim()
            .split('(')
            .next()
            .unwrap();
        let jump = out
            .lines()
            .find(|l| l.contains("[\"continue\"]"))
            .unwrap()
            .trim()
            .split('(')
            .next()
            .unwrap();
        assert!(out.contains(&format!("{jump} --> {head}")), "{out}");
        // `loop` always runs and only `break` leaves it, so nothing reaches `b`.
        let b = out
            .lines()
            .find(|l| l.contains("[\"b\"]"))
            .unwrap()
            .trim()
            .split('[')
            .next()
            .unwrap();
        assert!(
            !out.lines()
                .any(|l| l.trim_end().ends_with(&format!(" {b}"))),
            "{out}"
        );
    }

    #[test]
    fn break_leaves_a_loop_and_a_for_loop_can_finish() {
        let out = render("f", &analyse("fn f(xs: X, c: bool) -> Result<(), E> { for x in xs { if c { break; } a()?; } b()?; Ok(()) }").functions[0].nodes);
        let head = out
            .lines()
            .find(|l| l.contains("((\"repeat\"))"))
            .unwrap()
            .trim()
            .split('(')
            .next()
            .unwrap();
        assert!(
            out.lines()
                .any(|l| l.trim().starts_with(&format!("{head} -->|\"done\"| S"))),
            "{out}"
        );
        assert!(
            out.lines().any(|l| l.trim().starts_with("S")
                && l.contains("-->|ok|")
                && l.trim_end().ends_with(head)),
            "{out}"
        );
    }

    #[test]
    fn a_labelled_jump_finds_its_own_loop() {
        let out = render("f", &analyse("fn f(xs: X, c: bool) -> Result<(), E> { 'o: for x in xs { for y in x { if c { continue 'o; } a()?; } b()?; } Ok(()) }").functions[0].nodes);
        let outer = out
            .lines()
            .find(|l| l.contains("((\"repeat\"))"))
            .unwrap()
            .trim()
            .split('(')
            .next()
            .unwrap();
        let jump = out
            .lines()
            .find(|l| l.contains("continue 'o"))
            .unwrap()
            .trim()
            .split('(')
            .next()
            .unwrap();
        assert!(out.contains(&format!("{jump} --> {outer}")), "{out}");
    }

    #[test]
    fn a_comment_inside_a_closure_is_not_a_change() {
        let src = |c: &str| {
            format!(
                "fn f() -> Result<(), E> {{\n a().ok_or_else(|| {{\n // {c}\n Err(E)\n }})?;\n Ok(())\n}}"
            )
        };
        assert!(!diff(&src("old note"), &src("new note")).changed);
    }

    #[test]
    fn a_rename_does_not_hide_a_changed_method() {
        let base = "fn f() -> Result<(), E> { let fetch = client(); fetch.fetch()?; Ok(()) }";
        let head = "fn f() -> Result<(), E> { let load = client(); load.load()?; Ok(()) }";
        assert!(diff(base, head).changed);
    }

    #[test]
    fn a_rename_does_not_hide_a_changed_string() {
        let base =
            "fn f() -> Result<(), E> { let fetch = c(); a(fetch).context(\"fetch\")?; Ok(()) }";
        let head = "fn f() -> Result<(), E> { let load = c(); a(load).context(\"load\")?; Ok(()) }";
        assert!(diff(base, head).changed);
    }

    #[test]
    fn a_rename_still_reaches_every_real_reference() {
        let src = |v: &str| {
            format!(
                "fn f() -> Result<(), E> {{ let {v} = c(); if {v} > 1 {{ {v}.run().map_err(|e| Wrap({v}, e))?; }} Ok(()) }}"
            )
        };
        assert!(!diff(&src("fetch"), &src("load")).changed);
    }

    #[test]
    fn swapping_which_loop_a_label_names_is_a_change() {
        let src = |o: &str, i: &str| {
            format!(
                "fn f(c: bool, xs: X) -> Result<(), E> {{ {o}: for x in xs {{ {i}: for y in x {{ if c {{ break 'outer; }} a()?; }} b()?; }} Ok(()) }}"
            )
        };
        let r = diff(&src("'outer", "'inner"), &src("'inner", "'outer"));
        assert!(r.changed, "{r:?}");
        assert_eq!(r.risk, Risk::Moderate);
    }

    #[test]
    fn renaming_a_label_everywhere_is_not_a_change() {
        let src = |l: &str| {
            format!(
                "fn f(c: bool, xs: X) -> Result<(), E> {{ {l}: for x in xs {{ for y in x {{ if c {{ break {l}; }} a()?; }} }} Ok(()) }}"
            )
        };
        assert!(!diff(&src("'outer"), &src("'rows")).changed);
    }

    #[test]
    fn a_while_condition_runs_on_every_iteration() {
        let out = render(
            "f",
            &analyse("fn f() -> Result<(), E> { while ready()? { work()?; } done()?; Ok(()) }")
                .functions[0]
                .nodes,
        );
        let id = |needle: &str| {
            out.lines()
                .find(|l| l.contains(needle))
                .unwrap()
                .trim()
                .split(['(', '['])
                .next()
                .unwrap()
                .to_string()
        };
        let (head, ready, work, done) = (
            id("((\"repeat\"))"),
            id("[\"ready\"]"),
            id("[\"work\"]"),
            id("[\"done\"]"),
        );
        assert!(out.contains(&format!("{head} --> {ready}")), "{out}");
        assert!(out.contains(&format!("{ready} -->|ok| {work}")), "{out}");
        assert!(out.contains(&format!("{work} -->|ok| {head}")), "{out}");
        assert!(
            out.contains(&format!("{ready} -->|\"done\"| {done}")),
            "{out}"
        );
    }

    #[test]
    fn moving_a_step_into_a_while_condition_is_a_change() {
        let base = "fn f() -> Result<(), E> { let r = ready()?; while r { work()?; } Ok(()) }";
        let head = "fn f() -> Result<(), E> { while ready()? { work()?; } Ok(()) }";
        assert!(diff(base, head).changed);
    }

    #[test]
    fn a_fallible_condition_keeps_an_otherwise_empty_loop() {
        let r = analyse("fn f() -> Result<(), E> { while ready()? { } Ok(()) }");
        assert_eq!(r.coverage.steps, 1);
    }

    #[test]
    fn literals_keep_their_exact_text() {
        let src = |s: &str| format!("fn f() -> Result<(), E> {{ a().context(\"{s}\")?; Ok(()) }}");
        assert!(diff(&src("a . b"), &src("a.b")).changed);
        assert!(diff(&src("a ( b"), &src("a(b")).changed);
        let cond = |s: &str| {
            format!("fn f(x: &str) -> Result<(), E> {{ if x == \"{s}\" {{ a()?; }} Ok(()) }}")
        };
        assert!(diff(&cond("a , b"), &cond("a, b")).changed);
    }

    #[test]
    fn a_trailing_literal_keeps_its_text() {
        let r = analyse("fn f() -> Result<(), E> { a().context(\"x ,\")?; Ok(()) }");
        let Node::Step { conversions, .. } = &r.functions[0].nodes[0] else {
            panic!()
        };
        assert_eq!(conversions, &["context(\"x ,\")"]);
    }

    #[test]
    fn retargeting_a_jump_between_labelled_blocks_is_a_change() {
        let src = |t: &str| {
            format!(
                "fn f() -> Result<(), E> {{ 'outer: {{ 'inner: {{ break {t}; }} a()?; }} Ok(()) }}"
            )
        };
        let r = diff(&src("'outer"), &src("'inner"));
        assert_eq!((r.changed, r.risk), (true, Risk::Moderate));
    }

    #[test]
    fn swapping_block_labels_is_a_change() {
        let src = |o: &str, i: &str| {
            format!(
                "fn f(c: bool) -> Result<(), E> {{ {o}: {{ {i}: {{ if c {{ break 'outer; }} a()?; }} b()?; }} Ok(()) }}"
            )
        };
        assert!(diff(&src("'outer", "'inner"), &src("'inner", "'outer")).changed);
    }

    #[test]
    fn a_plain_break_in_a_block_still_targets_the_loop() {
        let src = |c: &str| {
            format!(
                "fn f(xs: X) -> Result<(), E> {{ for x in xs {{ 'b: {{ if {c} {{ break; }} }} a()?; }} Ok(()) }}"
            )
        };
        assert!(diff(&src("x > 1"), &src("x < 1")).changed);
    }

    #[test]
    fn a_block_with_only_local_jumps_stays_quiet() {
        let src =
            |c: &str| format!("fn f() {{ 'b: {{ if {c} {{ break 'b; }} println!(\"x\"); }} }}");
        assert!(!diff(&src("x > 1"), &src("x < 1")).changed);
    }

    #[test]
    fn renaming_a_block_label_is_not_a_change() {
        let src = |l: &str| {
            format!(
                "fn f(c: bool) -> Result<(), E> {{ {l}: {{ if c {{ break {l}; }} a()?; }} b()?; Ok(()) }}"
            )
        };
        assert!(!diff(&src("'x"), &src("'y")).changed);
    }

    #[test]
    fn a_block_jump_lands_after_the_block_in_the_diagram() {
        let out = render(
            "f",
            &analyse(
                "fn f(c: bool) -> Result<(), E> { 'b: { if c { break 'b; } a()?; } z()?; Ok(()) }",
            )
            .functions[0]
                .nodes,
        );
        let id = |needle: &str| {
            out.lines()
                .find(|l| l.contains(needle))
                .unwrap()
                .trim()
                .split(['(', '['])
                .next()
                .unwrap()
                .to_string()
        };
        let (jump, a, z) = (id("break 'b"), id("[\"a\"]"), id("[\"z\"]"));
        assert!(out.contains(&format!("{jump} --> {z}")), "{out}");
        assert!(out.contains(&format!("{a} -->|ok| {z}")), "{out}");
    }

    #[test]
    fn a_rename_does_not_touch_any_literal() {
        let src = |v: &str, lit: &str| {
            format!(
                "fn f(c: X) -> Result<(), E> {{ let {v} = client(); if c == {lit} {{ {v}.run()?; }} Ok(()) }}"
            )
        };
        for (old, new) in [
            ("'a'", "'b'"),
            ("b'a'", "b'b'"),
            ("\"a\"", "\"b\""),
            ("b\"a\"", "b\"b\""),
            ("r\"a\"", "r\"b\""),
            ("r#\"a\"#", "r#\"b\"#"),
            ("br#\"a\"#", "br#\"b\"#"),
            ("c\"a\"", "c\"b\""),
        ] {
            assert!(
                diff(&src("a", old), &src("b", new)).changed,
                "{old} -> {new}"
            );
        }
    }

    #[test]
    fn a_rename_reaches_past_a_literal() {
        let src = |v: &str| {
            format!(
                "fn f(c: X) -> Result<(), E> {{ let {v} = client(); if c == '\\'' && {v} > r#\"x\"y\"# {{ {v}.run()?; }} Ok(()) }}"
            )
        };
        assert!(!diff(&src("a"), &src("b")).changed);
    }

    #[test]
    fn a_binding_named_like_a_literal_prefix_is_still_renamed() {
        let src = |v: &str| {
            format!("fn f() -> Result<(), E> {{ let {v} = c(); if {v} > 1 {{ a()?; }} Ok(()) }}")
        };
        assert!(!diff(&src("b"), &src("r")).changed);
    }

    #[test]
    fn an_endless_loop_before_a_step_is_a_change() {
        let base = "fn f() -> Result<(), E> { a()?; Ok(()) }";
        let head = "fn f() -> Result<(), E> { loop {} a()?; Ok(()) }";
        let r = diff(base, head);
        assert_eq!((r.changed, r.risk), (true, Risk::Moderate));
    }

    #[test]
    fn an_endless_loop_stops_the_diagram() {
        let out = render(
            "f",
            &analyse("fn f() -> Result<(), E> { loop {} a()?; Ok(()) }").functions[0].nodes,
        );
        let a = out
            .lines()
            .find(|l| l.contains("[\"a\"]"))
            .unwrap()
            .trim()
            .split('[')
            .next()
            .unwrap();
        assert!(
            !out.lines()
                .any(|l| l.trim_end().ends_with(&format!(" {a}"))),
            "{out}"
        );
    }

    #[test]
    fn removing_a_loops_only_break_is_a_change() {
        let base = "fn f(c: bool) -> Result<(), E> { loop { if c { break; } } a()?; Ok(()) }";
        let head = "fn f(c: bool) -> Result<(), E> { loop { if c { continue; } } a()?; Ok(()) }";
        assert!(diff(base, head).changed);
    }

    #[test]
    fn an_endless_loop_nested_in_a_pruned_loop_is_kept() {
        let base = "fn f(xs: X) -> Result<(), E> { for x in xs { } a()?; Ok(()) }";
        let head = "fn f(xs: X) -> Result<(), E> { for x in xs { loop {} } a()?; Ok(()) }";
        assert!(diff(base, head).changed);
    }

    #[test]
    fn a_loop_that_can_break_stays_quiet() {
        let src = |c: &str| format!("fn f() {{ loop {{ if {c} {{ break; }} }} }}");
        assert!(!diff(&src("x > 1"), &src("x < 1")).changed);
    }

    #[test]
    fn a_rename_handles_awkward_labels_without_panicking() {
        let src = |v: &str, lit: &str| {
            format!(
                "fn f(c: X) -> Result<(), E> {{ let {v} = k(); if c == {lit} && {v} > 1 {{ a()?; }} Ok(()) }}"
            )
        };
        for lit in [
            "'\\u{1F600}'",
            "'é'",
            "\"é → x\"",
            "'\\''",
            "b'\\n'",
            "\"\\\"\"",
        ] {
            assert!(!diff(&src("v", lit), &src("w", lit)).changed, "{lit}");
        }
    }

    #[test]
    fn an_identifier_cannot_pose_as_a_literal() {
        let src = |left: &str| {
            format!("fn f() -> Result<(), E> {{ if {left} == \"denied\" {{ a()?; }} Ok(()) }}")
        };
        assert!(diff(&src("__literal_0__"), &src("\"denied\"")).changed);
        assert!(diff(&src("__literal_1__"), &src("__literal_0__")).changed);
    }

    #[test]
    fn labels_are_written_from_tokens() {
        let cases = [
            ("x.y", "x.y"),
            ("f(a, b,)", "f(a, b)"),
            ("Foo { a, b: 1, }", "Foo { a, b: 1 }"),
            ("x == \"a , b ,\"", "x == \"a , b ,\""),
            ("v[0] >= 'a'", "v[0] >= 'a'"),
            ("a::b::<C>(d)", "a::b::< C >(d)"),
            ("x.map(|e| e + 1)", "x.map(|e| e + 1)"),
            ("x.map(move |a, b| a)", "x.map(move |a, b| a)"),
            ("a | b", "a | b"),
            ("f(a | b, |c| c)", "f(a | b, |c| c)"),
        ];
        for (expr, want) in cases {
            assert_eq!(
                canon(&syn::parse_str::<syn::Expr>(expr).unwrap()),
                want,
                "{expr}"
            );
        }
    }

    #[test]
    fn a_literal_ending_in_a_comma_keeps_it() {
        let r = analyse("fn f() -> Result<(), E> { a().context(\"x,\")?; Ok(()) }");
        let Node::Step { conversions, .. } = &r.functions[0].nodes[0] else {
            panic!()
        };
        assert_eq!(conversions, &["context(\"x,\")"]);
    }

    #[test]
    fn a_one_element_tuple_is_not_its_value() {
        let src = |e: &str| format!("fn f(x: X) -> Result<(), E> {{ if {e} {{ a()?; }} Ok(()) }}");
        for (tuple, value) in [
            ("check((x,))", "check((x))"),
            ("(x,) == y", "(x) == y"),
            ("y > (x,)", "y > (x)"),
            ("match (x,) { _ => true }", "match (x) { _ => true }"),
        ] {
            assert!(diff(&src(tuple), &src(value)).changed, "{tuple}");
        }
    }

    #[test]
    fn optional_commas_are_still_formatting() {
        let src = |e: &str| format!("fn f(x: X) -> Result<(), E> {{ if {e} {{ a()?; }} Ok(()) }}");
        for (with, without) in [
            ("check(x,)", "check(x)"),
            ("o.check(x,)", "o.check(x)"),
            ("(x, y,) == z", "(x, y) == z"),
            ("[x,] == z", "[x] == z"),
            ("g(x)(y,)", "g(x)(y)"),
            ("v[0](y,)", "v[0](y)"),
        ] {
            assert!(!diff(&src(with), &src(without)).changed, "{with}");
        }
    }

    #[test]
    fn a_one_element_tuple_pattern_keeps_its_comma() {
        let src = |p: &str| {
            format!(
                "fn f(x: X) -> Result<(), E> {{ let {p} = x else {{ return Err(E); }}; Ok(()) }}"
            )
        };
        assert!(diff(&src("(Some(y),)"), &src("(Some(y))")).changed);
    }

    #[test]
    fn renaming_a_closure_parameter_is_not_a_change() {
        let src = |p: &str| {
            format!(
                "fn f() -> Result<(), E> {{ let error = 1; a().map_err(|{p}| Wrap({p}, 1))?; b().map_err(|e| Other(e))?; Ok(()) }}"
            )
        };
        let r = diff(&src("e"), &src("error"));
        assert!(!r.changed, "{}", r.markdown);
    }

    #[test]
    fn changing_a_closure_body_is_still_a_change() {
        let src =
            |body: &str| format!("fn f() -> Result<(), E> {{ a().map_err(|e| {body})?; Ok(()) }}");
        assert!(diff(&src("A(e)"), &src("B(e)")).changed);
        assert!(diff(&src("A(e)"), &src("A(outer)")).changed);
    }

    #[test]
    fn closure_parameters_keep_their_order() {
        let src = |body: &str| {
            format!("fn f() -> Result<(), E> {{ a().map_err(|x, y| {body})?; Ok(()) }}")
        };
        assert!(diff(&src("A(x, y)"), &src("A(y, x)")).changed);
    }

    #[test]
    fn a_comment_shows_the_closure_as_written() {
        let r = diff(
            "fn f() -> Result<(), E> { a().map_err(|e| A(e))?; Ok(()) }",
            "fn f() -> Result<(), E> { a().map_err(|e| B(e))?; Ok(()) }",
        );
        assert!(
            r.markdown
                .contains("`map_err(|e| A(e))` → `map_err(|e| B(e))`"),
            "{}",
            r.markdown
        );
    }

    #[test]
    fn a_huge_change_still_fits_in_a_comment() {
        let body: String = (0..4000)
            .map(|i| format!("fn f{i}() {{ long_call_name_{i}().unwrap(); }}\n"))
            .collect();
        let base: String = (0..4000).map(|i| format!("fn f{i}() {{}}\n")).collect();
        let r = diff(&base, &body);
        assert!(r.markdown.len() <= 60_000, "{}", r.markdown.len());
        assert!(
            r.markdown.contains("too long"),
            "{}",
            &r.markdown[r.markdown.len() - 300..]
        );
        assert_eq!(r.new_findings.len(), 4000);
    }

    #[test]
    fn a_long_change_drops_diagrams_before_anything_else() {
        let many = |extra: &str| -> String {
            (0..5)
                .map(|i| format!("fn f{i}() -> Result<(), E> {{ {extra} Ok(()) }}\n"))
                .collect()
        };
        let steps: String = (0..300)
            .map(|i| format!("a_rather_long_step_name_number_{i}()?; "))
            .collect();
        let r = diff(&many(""), &many(&steps));
        assert!(r.markdown.len() <= 60_000);
        assert!(
            !r.markdown.contains("```mermaid"),
            "diagrams should go first"
        );
    }

    #[test]
    fn json_has_the_fields_the_action_reads() {
        let v = serde_json::to_value(diff("fn f() {}", "fn f() { x().unwrap(); }")).unwrap();
        assert_eq!(v["risk"], "moderate");
        assert!(v["markdown"].is_string());
        let f = &v["newFindings"][0];
        for field in ["severity", "file", "rule", "message"] {
            assert!(f[field].is_string(), "{field}: {f}");
        }
        assert_eq!(f["line"], 1);
    }
}

#[test]
fn renamed_panic_macros_still_panic() {
    let src = "fn direct() { if let Err(e) = send() { panic!(\"{e:?}\"); } }
        fn renamed() { use std::panic as boom; if let Err(e) = send() { boom!(\"{e:?}\"); } }
        mod m {
            use std::panic as boom;
            fn in_block() { { if let Err(e) = send() { boom!(\"{e:?}\"); } } }
        }
        fn block_rename() { { use std::unreachable as never; never!(); } }
        fn not_a_panic() { boom!(); }";
    let r = analyse(src);
    let rules = |id: &str| -> Vec<String> {
        assert!(r.functions.iter().any(|f| f.id == id), "{id} missing");
        findings_in(&r, id).iter().map(|f| f.rule.clone()).collect()
    };
    for id in ["direct", "renamed", "m::in_block", "block_rename"] {
        assert_eq!(rules(id), [NO_PANIC], "{id}");
    }
    // Unresolved, `boom!` is some other macro.
    assert!(rules("not_a_panic").is_empty());
}

#[test]
fn reading_an_error_that_goes_on_to_the_caller_is_not_handling_it() {
    let r = analyse(
        "fn returned() -> Result<u8, E> {
             let result = save();
             let outcome = match &result { Ok(_) => \"ok\", Err(e) => e.kind() };
             count(outcome);
             result
         }
         fn in_closure() -> Result<u8, E> {
             traced(|| { let r = save(); if let Err(e) = &r { note(e); } r })
         }
         fn tried() -> Result<u8, E> {
             let r = save();
             match &r { Ok(_) => {}, Err(_) => {} }
             let v = r?;
             Ok(v)
         }
         fn dropped() {
             let r = save();
             match &r { Ok(_) => {}, Err(_) => {} }
         }",
    );
    let flagged: Vec<_> = r
        .findings
        .iter()
        .filter(|f| f.rule == NO_TRACE)
        .map(|f| f.function.as_deref().unwrap_or(""))
        .collect();
    assert_eq!(flagged, ["dropped"], "{:?}", r.findings);
}

#[test]
fn a_local_shadowed_in_the_same_body_is_a_different_binding() {
    let r = analyse(
        "fn f() -> u8 {
             let r = save();
             match &r { Ok(_) => {}, Err(_) => {} }
             let r = 1;
             r
         }
         fn g() -> Result<(), E> {
             let r = save();
             match &r { Ok(_) => {}, Err(_) => {} }
             let n = 1;
             r
         }",
    );
    let flagged: Vec<_> = r
        .findings
        .iter()
        .filter(|f| f.rule == NO_TRACE)
        .map(|f| f.function.as_deref().unwrap_or(""))
        .collect();
    assert_eq!(flagged, ["f"], "{:?}", r.findings);
}

#[test]
fn struct_paths_resolve_from_the_module_they_are_written_in() {
    let r = analyse(
        "pub struct Job { pub run: fn() -> Result<(), Root> }
         mod a {
             pub struct Job { pub run: fn() -> Result<(), A> }
             const HERE: Job = Job { run: || { f()?; Ok(()) } };
             const UP: super::Job = super::Job { run: || { f()?; Ok(()) } };
             const SELF: self::Job = self::Job { run: || { f()?; Ok(()) } };
         }",
    );
    let err = |id: &str| match &r.functions.iter().find(|f| f.id == id).unwrap().nodes[0] {
        Node::Step { error, .. } => error.clone(),
        other => panic!("{id}: {other:?}"),
    };
    assert_eq!(err("a::HERE::run"), Some("A".into()));
    assert_eq!(err("a::UP::run"), Some("Root".into()));
    assert_eq!(err("a::SELF::run"), Some("A".into()));
}

#[test]
fn macros_and_assignments_are_read_for_handed_on_errors() {
    let r = analyse(
        "fn in_macro() -> Result<Vec<u8>, E> {
             let r = save();
             match &r { Ok(_) => {}, Err(_) => {} }
             Ok(vec![r?])
         }
         fn maybe_reset(flag: bool) -> Result<u8, E> {
             let mut r = save();
             match &r { Ok(_) => {}, Err(_) => {} }
             if flag { r = Ok(1); }
             r
         }
         fn called() -> Result<u8, E> {
             let r = save();
             match &r { Ok(_) => {}, Err(_) => {} }
             let run = || r;
             run()
         }
         fn stored() -> Result<u8, E> {
             let r = save();
             match &r { Ok(_) => {}, Err(_) => {} }
             let run = || { r?; Ok(1) };
             drop(run);
             Ok(1)
         }
         fn reset() -> Result<u8, E> {
             let mut r = save();
             match &r { Ok(_) => {}, Err(_) => {} }
             { r = Ok(1); }
             r
         }",
    );
    let flagged: Vec<_> = r
        .findings
        .iter()
        .filter(|f| f.rule == NO_TRACE)
        .map(|f| f.function.as_deref().unwrap_or(""))
        .collect();
    // A stored closure hands on only when it's called where its value goes on.
    assert_eq!(flagged, ["stored", "reset"], "{:?}", r.findings);
}

#[test]
fn struct_names_follow_use_items_and_globs() {
    let r = analyse(
        "mod a { pub struct Job { pub run: fn() -> Result<(), A> } }
         mod b { pub struct Job { pub run: fn() -> Result<(), B> } }
         mod c { pub struct Task { pub run: fn() -> Result<(), C> } }
         mod d { pub struct Task { pub run: fn() -> Result<(), D> } }
         mod user {
             use crate::b::Job;
             use super::d::*;
             const J: Job = Job { run: || { f()?; Ok(()) } };
             const T: Task = Task { run: || { f()?; Ok(()) } };
         }",
    );
    let err = |id: &str| match &r.functions.iter().find(|f| f.id == id).unwrap().nodes[0] {
        Node::Step { error, .. } => error.clone(),
        other => panic!("{id}: {other:?}"),
    };
    assert_eq!(err("user::J::run"), Some("B".into()));
    assert_eq!(err("user::T::run"), Some("D".into()));
}

#[test]
fn struct_names_follow_re_exports() {
    let mut r = Report::new();
    r.add_source(
        "src/lib.rs",
        "",
        "mod jobs;
         mod other { pub struct Job { pub run: fn() -> Result<(), Other> } }
         pub use jobs::Job as Task;
         pub use jobs::*;",
    );
    r.add_source(
        "src/jobs.rs",
        "jobs",
        "pub struct Job { pub run: fn() -> Result<(), Jobs> }",
    );
    r.add_source(
        "src/user.rs",
        "user",
        "const T: crate::Task = crate::Task { run: || { f()?; Ok(()) } };
         const J: crate::Job = crate::Job { run: || { f()?; Ok(()) } };",
    );
    let r = r.finish();
    let err = |id: &str| match &r.functions.iter().find(|f| f.id == id).unwrap().nodes[0] {
        Node::Step { error, .. } => error.clone(),
        other => panic!("{id}: {other:?}"),
    };
    assert_eq!(err("user::T::run"), Some("Jobs".into()));
    assert_eq!(err("user::J::run"), Some("Jobs".into()));
}

#[test]
fn errors_go_on_through_locals_and_built_values() {
    let r = analyse(
        "fn through_local() -> Result<u8, E> {
             let r = save();
             match &r { Ok(_) => {}, Err(_) => {} }
             let out = traced(|| r);
             out
         }
         fn reassigned(flag: bool) -> Result<u8, E> {
             let r = save();
             match &r { Ok(_) => {}, Err(_) => {} }
             let mut out = Ok(0);
             if flag { out = r; }
             out
         }
         fn in_struct() -> Job {
             let r = save();
             match &r { Ok(_) => {}, Err(_) => {} }
             Job { run: Box::new(move || r) }
         }
         fn returned_closure() -> impl FnOnce() -> Result<u8, E> {
             let r = save();
             match &r { Ok(_) => {}, Err(_) => {} }
             let f = move || r;
             f
         }
         fn statement() -> Result<u8, E> {
             let r = save();
             match &r { Ok(_) => {}, Err(_) => {} }
             traced(|| r);
             Ok(1)
         }",
    );
    let flagged: Vec<_> = r
        .findings
        .iter()
        .filter(|f| f.rule == NO_TRACE)
        .map(|f| f.function.as_deref().unwrap_or(""))
        .collect();
    // A call made as a statement drops its closure's value.
    assert_eq!(flagged, ["statement"], "{:?}", r.findings);
}

#[test]
fn futures_hand_on_only_when_polled_or_returned() {
    let r = analyse(
        "async fn awaited() -> Result<(), E> {
             let r = save();
             match &r { Ok(_) => {}, Err(_) => {} }
             let fut = async move { r?; Ok(()) };
             fut.await
         }
         fn returned() -> impl Future<Output = Result<(), E>> {
             let r = save();
             match &r { Ok(_) => {}, Err(_) => {} }
             async move { r }
         }
         fn dropped() -> Result<(), E> {
             let r = save();
             match &r { Ok(_) => {}, Err(_) => {} }
             let _fut = async move { r };
             Ok(())
         }",
    );
    let flagged: Vec<_> = r
        .findings
        .iter()
        .filter(|f| f.rule == NO_TRACE)
        .map(|f| f.function.as_deref().unwrap_or(""))
        .collect();
    assert_eq!(flagged, ["dropped"], "{:?}", r.findings);
}

#[test]
fn generic_field_errors_take_the_item_types_arguments() {
    let r = analyse(
        "struct Job<'a, E> { run: fn(&'a str) -> Result<(), Box<E>> }
         const JOBS: [Job<'static, Io>; 1] = [Job { run: |_| { save()?; Ok(()) } }];",
    );
    let job = r.functions.iter().find(|f| f.id == "JOBS::run").unwrap();
    assert_eq!(
        job.returns,
        Returns::Result {
            error: "Box<Io>".into()
        }
    );
    let params = ["E".to_string(), "T".to_string()];
    let sub = |error: &str| match substitute(
        Returns::Result {
            error: error.into(),
        },
        &params,
        &["A".into()],
    ) {
        Returns::Result { error } => error,
        other => panic!("{other:?}"),
    };
    assert_eq!(sub("Wrap<E, Ex>"), "Wrap<A, Ex>");
    assert_eq!(
        sub("Wrap<errors::E, E::Error, T>"),
        "Wrap<errors::E, A::Error, T>"
    );
    assert_eq!(sub("not a type <"), "not a type <");
}

#[test]
fn drop_discards_a_closure_even_in_a_returned_one() {
    let r = analyse(
        "fn f() -> Result<(), E> {
             let r = save();
             match &r { Ok(_) => {}, Err(_) => {} }
             traced(|| { drop(move || r); Ok(()) })
         }",
    );
    assert!(
        r.findings.iter().any(|f| f.rule == NO_TRACE),
        "{:?}",
        r.findings
    );
}

#[test]
fn closures_in_const_and_static_items_are_walked() {
    let r = analyse(
        "pub struct S { pub build: fn(u8) -> Result<u8, String> }
pub const ALL: [S; 2] = [
    S { build: |x| { let y = f(x)?; Ok(vec![g(y)?][0]) } },
    S { build: |x| Ok(h(x)?) },
];
static ONE: fn(u8) -> Result<u8, String> = |x| Ok(f(x).unwrap());
static LAZY: std::sync::LazyLock<u8> = std::sync::LazyLock::new(|| h(1).unwrap());
const PLAIN: u8 = 1;
impl S { const NEW: fn(u8) -> Option<u8> = |x| Some(h(x)?); }
fn f(x: u8) -> Result<u8, String> { Ok(x) }",
    );
    let ids: Vec<_> = r.functions.iter().map(|f| f.id.as_str()).collect();
    assert_eq!(
        ids,
        ["f", "ALL::build", "ALL::build#2", "ONE", "LAZY", "S::NEW"]
    );
    let by_id = |id: &str| r.functions.iter().find(|f| f.id == id).unwrap();
    // Each closure is its own function, not a box inside the item.
    let first = by_id("ALL::build");
    assert_eq!(
        (first.name.as_str(), first.line, first.macro_try),
        ("build", 3, 1)
    );
    let step = |id: &str| match &by_id(id).nodes[0] {
        Node::Step {
            name,
            error,
            source,
            ..
        } => (name.clone(), error.clone(), *source),
        other => panic!("{id}: {other:?}"),
    };
    // The field's type says what `?` on an unknown callee converts into.
    assert_eq!(
        step("ALL::build"),
        ("f".into(), Some("String".into()), ErrorSource::Callee)
    );
    assert_eq!(
        step("ALL::build#2"),
        ("h".into(), Some("String".into()), ErrorSource::Enclosing)
    );
    assert_eq!(
        step("S::NEW"),
        ("h".into(), Some("None".into()), ErrorSource::Enclosing)
    );
    assert_eq!(by_id("LAZY").returns, Returns::Other);
    let panics: Vec<_> = r
        .findings
        .iter()
        .filter(|f| f.rule == NO_PANIC)
        .filter_map(|f| f.function.as_deref())
        .collect();
    assert_eq!(panics, ["ONE", "LAZY"]);
    assert_eq!(r.coverage.item_macro_try, 0);
}

#[test]
fn closure_return_types_come_from_wrappers_explicit_types_and_other_files() {
    let mut r = Report::new();
    r.add_source(
        "src/lib.rs",
        "",
        "mod table;
         pub struct Job { pub run: Box<dyn Fn() -> Option<u8> + Sync>, pub label: &'static str }
         pub struct Other;
         impl Other { fn run(&self) -> Result<u8, Bad> { Ok(1) } }
         fn caller(o: Other) -> Result<u8, Bad> { o.run()?; Ok(1) }",
    );
    r.add_source(
        "src/table.rs",
        "table",
        "pub const JOBS: &[Job] = &[Job { run: Box::new(|| Some(n()?)), label: \"a\" }];
         pub fn wrapped() -> u8 { traced(|| -> Result<u8, Io> { Ok(n()?) }); 1 }",
    );
    let r = r.finish();
    fn first(nodes: &[Node]) -> Option<&Node> {
        match nodes.first()? {
            Node::Scope { body, .. } => first(body),
            n => Some(n),
        }
    }
    let err_of = |id: &str| {
        let f = r.functions.iter().find(|f| f.id == id).unwrap();
        match first(&f.nodes) {
            Some(Node::Step { error, .. }) => error.clone(),
            other => panic!("{id}: {other:?}"),
        }
    };
    // Through `Box::new` and `Box<dyn Fn() -> R>`, from a struct in another file.
    assert_eq!(err_of("table::JOBS::run"), Some("None".into()));
    // An explicit `-> T` on a closure inside a fn names its error.
    assert_eq!(err_of("table::wrapped"), Some("Io".into()));
    // A field named like a method doesn't make the method ambiguous.
    assert_eq!(err_of("caller"), Some("Bad".into()));
}

#[test]
fn review_regression_const_initializer_keeps_nested_functions() {
    let r = analyse(
        "const CALLBACK: fn() = {
             fn callback() { panic!(\"failure\"); }
             callback
         };",
    );
    assert!(
        r.findings.iter().any(|f| f.rule == NO_PANIC),
        "{:?}",
        r.functions
    );
}

#[test]
fn review_regression_item_macro_inside_impl_is_analysed() {
    let r =
        analyse("struct S; impl S { cfg_rt! { pub fn f() -> Result<(), E> { work()?; Ok(()) } } }");
    assert_eq!(r.functions.len(), 1, "{:?}", r.functions);
    assert_eq!(r.functions[0].name, "f");
    assert_eq!(r.coverage.item_macro_try, 0);
}

#[test]
fn review_regression_item_macro_inside_fn_is_analysed() {
    let r = analyse("fn outer() { cfg_rt! { fn inner() -> Result<(), E> { work()?; Ok(()) } } }");
    let ids: Vec<_> = r.functions.iter().map(|f| f.id.as_str()).collect();
    assert_eq!(ids, ["outer", "outer::inner"]);
}

#[test]
fn review_regression_item_wrapper_with_macro_definition_keeps_functions() {
    let r = analyse(
        "cfg_rt! { macro_rules! helper { () => { 1 } } fn f() -> Result<(), E> { work()?; Ok(()) } }",
    );
    let ids: Vec<_> = r.functions.iter().map(|f| f.id.as_str()).collect();
    assert_eq!(ids, ["f"]);
    assert_eq!(r.coverage.item_macro_try, 0);
}

#[test]
fn fns_inside_item_macros_are_analysed() {
    let r = analyse(
        "cfg_rt! { pub fn a() -> Result<(), E> { b()?; Ok(()) } mod m { inner! { fn c() { d().unwrap(); } } } }",
    );
    let ids: Vec<_> = r.functions.iter().map(|f| f.id.as_str()).collect();
    assert_eq!(ids, ["a", "m::c"]);
    assert_eq!(r.functions[0].line, 1);
    assert_eq!(r.coverage.item_macro_try, 0);
}

#[test]
fn review_regression_macro_in_const_initializer_counts_unanalysed_try() {
    let r = analyse("const CALLBACK: fn() -> Result<(), E> = wrap!(|| { save()?; Ok(()) });");
    assert_eq!(r.coverage.item_macro_try, 1);
    assert_eq!(r.unanalysed_try, ["test.rs:1"]);
}

#[test]
fn review_regression_borrowed_error_returned_through_branch_is_not_handled() {
    let r = analyse(
        "fn f(flag: bool) -> Result<(), E> {
             let r = save();
             if let Err(e) = &r { inspect(e); }
             if flag { r } else { r }
         }",
    );
    assert!(
        !r.findings.iter().any(|f| f.rule == NO_TRACE),
        "{:?}",
        r.findings
    );
}

#[test]
fn review_regression_const_block_preserves_callable_return_type() {
    let r = analyse(
        "const CALLBACK: fn() -> Result<(), E> = {
             || { save()?; Ok(()) }
         };",
    );
    assert_eq!(
        r.functions[0].returns,
        Returns::Result { error: "E".into() }
    );
}

#[test]
fn review_regression_qualified_struct_fields_keep_their_return_types() {
    let r = analyse(
        "mod a { pub struct Job { pub run: fn() -> Option<()> } }
         mod b { pub struct Job { pub run: fn() -> Result<(), E> } }
         const A: a::Job = a::Job { run: || Some(load()?) };
         const B: b::Job = b::Job { run: || { save()?; Ok(()) } };",
    );
    let a = r.functions.iter().find(|f| f.id == "A::run").unwrap();
    let b = r.functions.iter().find(|f| f.id == "B::run").unwrap();
    assert_eq!(a.returns, Returns::Option);
    assert_eq!(b.returns, Returns::Result { error: "E".into() });
}

#[test]
fn review_regression_unrelated_closure_local_does_not_hide_error_handling() {
    let r = analyse(
        "fn f() {
             let r = save();
             if let Err(e) = &r { inspect(e); }
             let callback = || { let r = 1; r };
             callback();
         }",
    );
    assert!(
        r.findings.iter().any(|f| f.rule == NO_TRACE),
        "{:?}",
        r.findings
    );
}

#[test]
fn review_regression_shadowed_block_local_does_not_hide_error_handling() {
    let r = analyse(
        "fn f() -> Result<(), E> {
             let r = save();
             if let Err(e) = &r { inspect(e); }
             { let r: Result<(), E> = Ok(()); r?; }
             Ok(())
         }",
    );
    assert!(
        r.findings.iter().any(|f| f.rule == NO_TRACE),
        "{:?}",
        r.findings
    );
}

#[test]
fn review_regression_closure_borrows_error_returned_by_outer_function() {
    let r = analyse(
        "fn f() -> Result<(), E> {
             let r = save();
             traced(|| { if let Err(e) = &r { inspect(e); } });
             r
         }",
    );
    assert!(
        !r.findings.iter().any(|f| f.rule == NO_TRACE),
        "{:?}",
        r.findings
    );
}

#[test]
fn review_regression_crate_qualified_struct_excludes_nested_namesakes() {
    let r = analyse(
        "pub struct Job { pub run: fn() -> Result<(), E> }
         mod nested { pub struct Job { pub run: fn() -> Option<()> } }
         const JOB: crate::Job = crate::Job { run: || { save()?; Ok(()) } };",
    );
    let job = r.functions.iter().find(|f| f.id == "JOB::run").unwrap();
    assert_eq!(job.returns, Returns::Result { error: "E".into() });
}

#[test]
fn review_regression_overwriting_result_does_not_count_as_propagation() {
    let r = analyse(
        "fn f() -> Result<(), E> {
             let mut r = save();
             if let Err(e) = &r { inspect(e); }
             r = Ok(());
             r
         }",
    );
    assert!(
        r.findings.iter().any(|f| f.rule == NO_TRACE),
        "{:?}",
        r.findings
    );
}

#[test]
fn review_regression_dropped_closure_does_not_propagate_captured_result() {
    let r = analyse(
        "fn f() {
             let r = save();
             if let Err(e) = &r { inspect(e); }
             let callback = || r;
             drop(callback);
         }",
    );
    assert!(
        r.findings.iter().any(|f| f.rule == NO_TRACE),
        "{:?}",
        r.findings
    );
}

#[test]
fn review_regression_unconditional_nested_assignment_replaces_result() {
    let r = analyse(
        "fn f() -> Result<(), E> {
             let mut r = save();
             if let Err(e) = &r { inspect(e); }
             { r = Ok(()); }
             r
         }",
    );
    assert!(
        r.findings.iter().any(|f| f.rule == NO_TRACE),
        "{:?}",
        r.findings
    );
}

#[test]
fn review_regression_dropped_closure_explicit_return_and_try_do_not_propagate() {
    let mut missed = vec![];
    for body in ["return r;", "r?; Ok(())"] {
        let r = analyse(&format!(
            "fn f() {{
                 let r = save();
                 if let Err(e) = &r {{ inspect(e); }}
                 let callback = || -> Result<(), E> {{ {body} }};
                 drop(callback);
             }}",
        ));
        if !r.findings.iter().any(|f| f.rule == NO_TRACE) {
            missed.push(body);
        }
    }
    assert!(missed.is_empty(), "missing no-trace for {missed:?}");
}

#[test]
fn review_regression_trait_default_const_closure_is_analysed() {
    let r = analyse(
        "trait Callbacks {
             const CALLBACK: fn() = || { panic!(\"failure\"); };
         }",
    );
    assert!(
        r.findings.iter().any(|f| f.rule == NO_PANIC),
        "{:?}",
        r.functions
    );
}

#[test]
fn review_regression_unpolled_async_block_does_not_propagate_captured_error() {
    let r = analyse(
        "fn f() {
             let r = save();
             if let Err(e) = &r { inspect(e); }
             let future = async move { r?; Ok::<(), E>(()) };
             drop(future);
         }",
    );
    assert!(
        r.findings.iter().any(|f| f.rule == NO_TRACE),
        "{:?}",
        r.findings
    );
}

#[test]
fn review_regression_drop_does_not_run_its_closure_argument() {
    let r = analyse(
        "fn f() {
             let r = save();
             if let Err(e) = &r { inspect(e); }
             std::mem::drop(move || r)
         }",
    );
    assert!(
        r.findings.iter().any(|f| f.rule == NO_TRACE),
        "{:?}",
        r.findings
    );
}

#[test]
fn review_regression_generic_callback_field_uses_concrete_error_type() {
    let r = analyse(
        "struct Job<E> { run: fn() -> Result<(), E> }
         const JOB: Job<String> = Job::<String> { run: || { save()?; Ok(()) } };",
    );
    let job = r.functions.iter().find(|f| f.id == "JOB::run").unwrap();
    assert_eq!(
        job.returns,
        Returns::Result {
            error: "String".into()
        }
    );
}

#[test]
fn review_regression_generic_substitution_preserves_qualified_type_names() {
    let r = analyse(
        "mod errors { pub struct E; }
         struct Job<E> { run: fn() -> Result<E, errors::E> }
         const JOB: Job<u8> = Job::<u8> { run: || { save()?; Ok(1) } };
         fn save() -> Result<(), errors::E> { Ok(()) }",
    );
    let job = r.functions.iter().find(|f| f.id == "JOB::run").unwrap();
    assert_eq!(
        job.returns,
        Returns::Result {
            error: "errors::E".into()
        }
    );
}
