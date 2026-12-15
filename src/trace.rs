//! `no-trace`: follows every path through an error handler to see whether
//! it records or hands on the error it stops.

use super::*;

/// How sure we are that an error handler records what it stops.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Clone, Copy)]
pub(crate) enum Recorded {
    No,
    /// Only through a logging macro whose crate can't be resolved.
    Maybe,
    Yes,
}

/// One scope's `use` items: a module, or a fn body.
#[derive(Default)]
pub(crate) struct Imports {
    /// Name in scope → (root crate, original name).
    pub(crate) names: HashMap<String, (String, String)>,
    /// Roots of `use x::*`.
    globs: Vec<String>,
    /// Name in scope → the whole path it was brought in by.
    pub(crate) paths: HashMap<String, Vec<String>>,
    /// Whole paths of `use x::*`.
    pub(crate) glob_paths: Vec<Vec<String>>,
}

impl Imports {
    /// `use a::b::{self as c}` brings in `a::b` as `c`.
    fn add_path(&mut self, prefix: &[String], ident: &syn::Ident, name: &syn::Ident) {
        let mut path = prefix.to_vec();
        if ident != "self" {
            path.push(ident.to_string());
        }
        let name = match (name == "self", path.last()) {
            (true, Some(last)) => last.clone(),
            _ => name.to_string(),
        };
        self.paths.insert(name, path);
    }

    pub(crate) fn add(&mut self, tree: &syn::UseTree, prefix: &mut Vec<String>) {
        let root = |prefix: &[String], own: &syn::Ident| {
            prefix.first().cloned().unwrap_or_else(|| own.to_string())
        };
        match tree {
            syn::UseTree::Path(p) => {
                prefix.push(p.ident.to_string());
                self.add(&p.tree, prefix);
                prefix.pop();
            }
            syn::UseTree::Name(n) => {
                let entry = (root(prefix, &n.ident), n.ident.to_string());
                self.names.insert(n.ident.to_string(), entry);
                self.add_path(prefix, &n.ident, &n.ident);
            }
            syn::UseTree::Rename(r) => {
                let entry = (root(prefix, &r.ident), r.ident.to_string());
                self.names.insert(r.rename.to_string(), entry);
                self.add_path(prefix, &r.ident, &r.rename);
            }
            syn::UseTree::Glob(_) => {
                self.globs.extend(prefix.first().cloned());
                self.glob_paths.push(prefix.clone());
            }
            syn::UseTree::Group(g) => g.items.iter().for_each(|t| self.add(t, prefix)),
        }
    }
}

/// A file's `use` items by scope. Keys are collector paths: modules, impl
/// types and fns. Only modules are marked, since only they stop a lookup.
#[derive(Default)]
pub(crate) struct Scopes {
    pub(crate) names: HashMap<Vec<String>, Imports>,
    pub(crate) modules: HashSet<Vec<String>>,
}

impl Scopes {
    /// What a fn at `path` named `name` can see, innermost first: its own
    /// body, any fns around it, then its module. As in rustc, a module's
    /// `use` items stop at the module: a child module doesn't inherit them.
    pub(crate) fn chain(&self, path: &[String], name: &str) -> Vec<&Imports> {
        let mut own = path.to_vec();
        own.push(name.to_string());
        let mut chain: Vec<&Imports> = self.names.get(&own).into_iter().collect();
        let mut at = path.to_vec();
        loop {
            chain.extend(self.names.get(&at));
            if at.is_empty() || self.modules.contains(&at) {
                return chain;
            }
            at.pop();
        }
    }
}

/// A nested block's own `use` items, in scope only inside it.
pub(crate) fn block_uses(b: &Block) -> Imports {
    let mut imports = Imports::default();
    for s in &b.stmts {
        if let Stmt::Item(syn::Item::Use(u)) = s {
            imports.add(&u.tree, &mut vec![]);
        }
    }
    imports
}

/// The crate a macro comes from, and its original name, through the `use`
/// items in scope: `warn!` after `use tracing::warn`, or `t::warn!` after
/// `use tracing as t`.
pub(crate) fn resolve(chain: &[&Imports], path: &syn::Path) -> (Option<String>, String) {
    let segments: Vec<String> = path.segments.iter().map(|s| s.ident.to_string()).collect();
    let lookup = |name: &str| chain.iter().find_map(|i| i.names.get(name));
    match &segments[..] {
        [name] => match lookup(name) {
            Some((root, original)) => (Some(root.clone()), original.clone()),
            None => {
                // Only an unambiguous glob decides.
                let globs: HashSet<&str> = chain
                    .iter()
                    .flat_map(|i| &i.globs)
                    .map(String::as_str)
                    .filter(|g| ["tracing", "log"].contains(g))
                    .collect();
                let root = (globs.len() == 1)
                    .then(|| globs.iter().next().map(|g| g.to_string()))
                    .flatten();
                (root, name.clone())
            }
        },
        [first, .., name] => {
            let root = lookup(first).map_or_else(|| first.clone(), |(root, _)| root.clone());
            (Some(root), name.clone())
        }
        [] => (None, String::new()),
    }
}

/// Standard macros that evaluate each argument as an expression.
const RUNS_ARGUMENTS: [&str; 13] = [
    "print",
    "println",
    "eprint",
    "eprintln",
    "format",
    "format_args",
    "write",
    "writeln",
    "assert",
    "assert_eq",
    "assert_ne",
    "dbg",
    "vec",
];

/// A value that can carry an error onward: the error itself, a constructor
/// (`Some(..)`, `Type::from(..)`, a struct or tuple) or `format!`, `vec!` or
/// `json!`. A plain call such as `notify(e)`, a method on something else such
/// as `sink.take(e)`, or a print macro gives nothing back that holds it.
fn carries(e: &Expr) -> bool {
    match e {
        Expr::Path(_) | Expr::Struct(_) | Expr::Tuple(_) | Expr::Array(_) | Expr::Field(_) => true,
        Expr::Paren(p) => carries(&p.expr),
        Expr::Reference(r) => carries(&r.expr),
        // `Some(..)` or `Type::fn(..)`; a bare `Name(..)` may be a renamed function.
        Expr::Call(c) => matches!(&*c.func, Expr::Path(p) if {
            let segs: Vec<_> = p.path.segments.iter().collect();
            (segs.len() == 1 && segs[0].ident == "Some")
                || segs[..segs.len().saturating_sub(1)]
                    .iter()
                    .any(|s| s.ident.to_string().starts_with(char::is_uppercase))
        }),
        Expr::Macro(m) => m
            .mac
            .path
            .segments
            .last()
            .is_some_and(|s| ["format", "vec", "json"].contains(&s.ident.to_string().as_str())),
        _ => false,
    }
}

/// Methods that store a value into a collection the caller can see.
const STORING_METHODS: [&str; 7] = [
    "push",
    "push_back",
    "push_front",
    "push_str",
    "insert",
    "extend",
    "append",
];

/// The names a pattern binds, outside any `Ok(..)`: `e` in `Err(e)`, `other`
/// in a catch-all arm.
pub(crate) fn error_names(p: &syn::Pat) -> Vec<String> {
    struct Names(Vec<String>);
    impl<'ast> Visit<'ast> for Names {
        fn visit_pat_ident(&mut self, i: &'ast syn::PatIdent) {
            self.0.push(i.ident.to_string());
            visit::visit_pat_ident(self, i);
        }
        fn visit_pat_tuple_struct(&mut self, t: &'ast syn::PatTupleStruct) {
            if t.path.segments.last().is_none_or(|s| s.ident != "Ok") {
                visit::visit_pat_tuple_struct(self, t);
            }
        }
    }
    let mut n = Names(Vec::new());
    n.visit_pat(p);
    n.0
}

/// Whether `tokens` use one of `names`, as an identifier or captured in a
/// macro's format string (`"{e}"`, `"{e:?}"`). `in_macro`: a plain
/// `"{e}"` literal outside a macro captures nothing.
fn tokens_mention(tokens: TokenStream, names: &[String], in_macro: bool) -> bool {
    let mut after_bang = false;
    tokens.into_iter().any(|t| {
        let bang = std::mem::replace(
            &mut after_bang,
            matches!(&t, TokenTree::Punct(p) if p.as_char() == '!'),
        );
        match t {
            TokenTree::Ident(i) => names.iter().any(|n| i == n),
            TokenTree::Group(g) => tokens_mention(g.stream(), names, in_macro || bang),
            TokenTree::Literal(l) => {
                let s = l.to_string();
                in_macro
                    && s.starts_with('"')
                    && names
                        .iter()
                        .any(|n| s.contains(&format!("{{{n}}}")) || s.contains(&format!("{{{n}:")))
            }
            TokenTree::Punct(_) => false,
        }
    })
}

/// Span methods that record onto the current trace.
const RECORDING_METHODS: [&str; 5] = [
    "record_error",
    "record_exception",
    "add_event",
    "set_status",
    "record",
];

/// How well a logging macro records: `tracing`'s do, `log`'s don't, and an
/// unresolved bare name may be either. Anything else records nothing.
fn macro_records(imports: &[&Imports], path: &syn::Path) -> Recorded {
    let (root, name) = resolve(imports, path);
    if !["error", "warn", "info", "debug", "trace", "event"].contains(&name.as_str()) {
        return Recorded::No;
    }
    match root.as_deref() {
        Some("tracing") => Recorded::Yes,
        Some("log") => Recorded::No,
        _ => Recorded::Maybe,
    }
}

/// `Err`, `Err::<T, E>`, `Result::Err`, `std::result::Result::Err`, or
/// through an alias of `Result` (`io::Result::Err`, `type R = ..; R::Err`)
/// or a rename (`use Result::Err as Fail; Fail(e)`).
fn is_err_ctor(imports: &[&Imports], path: &syn::Path) -> bool {
    match path.segments.iter().collect::<Vec<_>>()[..] {
        [one] => {
            let name = one.ident.to_string();
            match imports.iter().find_map(|i| i.names.get(&name)) {
                Some((_, original)) => original == "Err",
                None => name == "Err",
            }
        }
        [.., last] => last.ident == "Err",
        [] => false,
    }
}

/// `Err(NotInitialised)`, `Err(Error::Io(_))`, `e @ Err(Kind::Busy)`, or an `|`
/// of them: a pattern that names one error rather than taking every error.
/// Like a guard that reads the error, it picks out an error the author expects.
pub(crate) fn picks_out(p: &syn::Pat) -> bool {
    let p = unguarded(p);
    if let Some(inner) = err_inner(p) {
        return !takes_any(inner);
    }
    match p {
        syn::Pat::Ident(i) => i.subpat.as_ref().is_some_and(|(_, s)| picks_out(s)),
        syn::Pat::Paren(p) => picks_out(&p.pat),
        syn::Pat::Or(o) => {
            o.cases.iter().any(picks_out)
                && o.cases
                    .iter()
                    .all(|c| picks_out(c) || result_pat(c).as_deref() == Some("Ok"))
        }
        _ => false,
    }
}

/// What `Err(..)` holds that still takes every error: `_`, `e`, `..`, `&e`,
/// `e @ _`, `Busy | _`, `[..]`, or a whole struct like `Error { .. }` or
/// `io::Error(_)` (a glob-imported variant needs its path to count).
fn takes_any(p: &syn::Pat) -> bool {
    match p {
        syn::Pat::Rest(_) => true,
        syn::Pat::Reference(r) => takes_any(&r.pat),
        syn::Pat::Paren(p) => takes_any(&p.pat),
        syn::Pat::Ident(i) => i
            .subpat
            .as_ref()
            .map_or(always_matches(p), |(_, s)| takes_any(s)),
        syn::Pat::Or(o) => o.cases.iter().any(takes_any),
        syn::Pat::Struct(s) => names_type(&s.path) && s.fields.iter().all(|f| takes_any(&f.pat)),
        syn::Pat::TupleStruct(t) => names_type(&t.path) && t.elems.iter().all(takes_any),
        syn::Pat::Slice(s) => s.elems.iter().all(takes_any),
        _ => always_matches(p),
    }
}

/// `Error`, `io::Error`, `crate::Error`: a type, where `Error::Io` is a variant.
fn names_type(p: &syn::Path) -> bool {
    p.segments
        .iter()
        .rev()
        .nth(1)
        .is_none_or(|s| s.ident.to_string().starts_with(char::is_lowercase))
}

/// `_`, a lowercase binding, or a tuple of them: a pattern that can't fail.
pub(crate) fn always_matches(p: &syn::Pat) -> bool {
    match p {
        syn::Pat::Wild(_) => true,
        syn::Pat::Ident(i) => {
            i.subpat.is_none()
                && i.ident
                    .to_string()
                    .starts_with(|c: char| c.is_lowercase() || c == '_')
        }
        syn::Pat::Paren(p) => always_matches(&p.pat),
        syn::Pat::Tuple(t) => t.elems.iter().all(always_matches),
        _ => false,
    }
}

/// `x` in `Err(x)`.
fn err_inner(p: &syn::Pat) -> Option<&syn::Pat> {
    match p {
        syn::Pat::TupleStruct(t)
            if t.path.segments.last().is_some_and(|s| s.ident == "Err") && t.elems.len() == 1 =>
        {
            t.elems.first()
        }
        _ => None,
    }
}

/// `Err(e)`, `Err(_)`, `Err(..)`: every error.
fn any_err(p: &syn::Pat) -> bool {
    err_inner(p).is_some_and(takes_any)
}

/// `Err(..)` itself, not wrapped.
fn is_err_call(imports: &[&Imports], e: &Expr) -> bool {
    match e {
        Expr::Paren(p) => is_err_call(imports, &p.expr),
        Expr::Group(g) => is_err_call(imports, &g.expr),
        Expr::Call(c) => matches!(&*c.func, Expr::Path(p) if is_err_ctor(imports, &p.path)),
        _ => false,
    }
}

/// `Err(..)`, alone or wrapped in a constructor, tuple, array or struct
/// (`Poll::Ready(Err(e))`, `(Err(e), buf)`): the error carried on as a value.
/// A plain function call (`discard(Err(e))`) may consume it, so it doesn't count.
fn is_err_value(imports: &[&Imports], e: &Expr) -> bool {
    let err = |e: &Expr| is_err_value(imports, e);
    match e {
        Expr::Paren(p) => err(&p.expr),
        Expr::Group(g) => err(&g.expr),
        Expr::Call(c) => match &*c.func {
            Expr::Path(p) if is_err_ctor(imports, &p.path) => true,
            // An enum variant or tuple struct: by convention, capitalised.
            Expr::Path(p) => {
                p.path.segments.last().is_some_and(|s| {
                    s.ident
                        .to_string()
                        .starts_with(|ch: char| ch.is_ascii_uppercase())
                }) && c.args.iter().any(err)
            }
            _ => false,
        },
        Expr::Tuple(t) => t.elems.iter().any(err),
        Expr::Array(a) => a.elems.iter().any(err),
        Expr::Struct(s) => s.fields.iter().any(|f| err(&f.expr)),
        _ => false,
    }
}

/// Where the paths through some code go, and how well each records the error.
#[derive(Clone, Copy, Default)]
struct Paths {
    /// The worst-recorded path that leaves the handler early: `return`, `?`,
    /// or a `break` or `continue` out of it.
    left: Option<Recorded>,
    /// The worst-recorded `break` out of the innermost loop in the handler.
    broke: Option<Recorded>,
    /// The worst-recorded path that reaches the end, or `None` if none does.
    falls: Option<Recorded>,
}

impl Paths {
    fn falls(at: Recorded) -> Self {
        Paths {
            falls: Some(at),
            ..Self::default()
        }
    }

    fn leaves(at: Recorded) -> Self {
        Paths {
            left: Some(at),
            ..Self::default()
        }
    }

    /// Adds another piece of code's early exits to these.
    fn exits(&mut self, other: Paths) {
        self.left = worst(self.left, other.left);
        self.broke = worst(self.broke, other.broke);
    }
}

fn worst(a: Option<Recorded>, b: Option<Recorded>) -> Option<Recorded> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, None) | (None, a) => a,
    }
}

/// Follows every path through an error handler, so one exit that hands the
/// error on doesn't excuse another that drops it.
#[derive(Clone, Copy)]
pub(crate) struct Flow<'a> {
    pub(crate) imports: &'a [&'a Imports],
    /// Inside a loop that's inside the handler, so `break` stays in the handler.
    pub(crate) looping: bool,
    /// The names the handler bound the error to (`e` in `Err(e)`). Storing
    /// one where the caller can see it hands the error on.
    pub(crate) errors: &'a [String],
    /// The names bound inside the handler. Storing the error in one of them
    /// keeps it in the handler.
    pub(crate) locals: &'a [String],
}

impl Flow<'_> {
    /// Whether the value is the error converted: `e.to_string()`, not `sink.take(e)`.
    fn converts_error(&self, e: &Expr) -> bool {
        match e {
            // `e.is_timeout()` keeps only a yes or no, not the error.
            Expr::MethodCall(m) => {
                let name = m.method.to_string();
                !name.starts_with("is_")
                    && !name.starts_with("has_")
                    && self.converts_error(&m.receiver)
            }
            Expr::Field(f) => self.converts_error(&f.base),
            Expr::Path(_) => self.mentions_error(e),
            _ => false,
        }
    }

    /// Whether storing into `target` keeps the value past the handler: its
    /// root wasn't bound inside the handler, as `let mut v = vec![]` is.
    fn outlives(&self, target: &Expr) -> bool {
        !self.locals.contains(&root_name(target))
    }

    /// Whether `e` uses the error this handler bound, directly or in a macro.
    fn mentions_error(&self, e: &Expr) -> bool {
        !self.errors.is_empty() && tokens_mention(e.to_token_stream(), self.errors, false)
    }

    pub(crate) fn handler(&self, e: &Expr) -> Recorded {
        let p = self.expr(e, Recorded::No, true);
        worst(p.left, p.falls).unwrap_or(Recorded::Yes) // never ends: nothing dropped
    }

    pub(crate) fn handler_block(&self, b: &Block) -> Recorded {
        let p = self.block(b, Recorded::No, true);
        worst(p.left, p.falls).unwrap_or(Recorded::Yes)
    }

    /// `value`: whether the code's value leaves the handler, so an `Err(..)`
    /// there hands the error on rather than holding it in a local.
    fn block(&self, b: &Block, level: Recorded, value: bool) -> Paths {
        let local = block_uses(b);
        if local.names.is_empty() && local.globs.is_empty() {
            return self.stmts(b, level, value);
        }
        let chain: Vec<&Imports> = std::iter::once(&local)
            .chain(self.imports.iter().copied())
            .collect();
        Flow {
            imports: &chain,
            ..*self
        }
        .stmts(b, level, value)
    }

    fn stmts(&self, b: &Block, mut level: Recorded, value: bool) -> Paths {
        let mut out = Paths::default();
        let n = b.stmts.len();
        for (i, stmt) in b.stmts.iter().enumerate() {
            let p = match stmt {
                Stmt::Expr(e, None) if i + 1 == n => self.expr(e, level, value),
                Stmt::Expr(e, _) => self.expr(e, level, false),
                Stmt::Macro(m) => self.mac(&m.mac, level),
                Stmt::Local(l) => {
                    let Some(init) = &l.init else { continue };
                    let mut p = self.expr(&init.expr, level, false);
                    if let (Some((_, other)), Some(at)) = (&init.diverge, p.falls) {
                        let e = self.expr(other, at, false);
                        p.exits(e);
                        p.left = worst(p.left, e.falls);
                    }
                    p
                }
                Stmt::Item(_) => continue,
            };
            out.exits(p);
            match p.falls {
                Some(at) => level = at,
                None => return out,
            }
        }
        out.falls = Some(level);
        out
    }

    /// The arguments of a macro known to run them (`println!`, `assert!`,
    /// `format!` ..) run first, when they parse as expressions. Any other
    /// macro's tokens may not run at all (`stringify!`), so they're skipped.
    /// A logging or `debug_` macro's may not run, so they can't record, only leave.
    fn mac(&self, m: &syn::Macro, level: Recorded) -> Paths {
        // The original name, through any rename: `use tracing::warn as tw`.
        let name = resolve(self.imports, &m.path).1;
        let panics = PANIC_MACROS.contains(&name.as_str());
        let logs = ["error", "warn", "info", "debug", "trace", "event"].contains(&name.as_str());
        let maybe = logs || name.starts_with("debug_assert");
        let runs = maybe || RUNS_ARGUMENTS.contains(&name.as_str()) || panics;
        let parsed = runs
            .then(|| m.parse_body_with(Punctuated::<Expr, syn::Token![,]>::parse_terminated))
            .and_then(Result::ok);
        // An assertion's message runs only when it fails.
        let always = match name.as_str() {
            "assert" => 1,
            "assert_eq" | "assert_ne" => 2,
            _ => usize::MAX,
        };
        let mut p = match parsed {
            Some(args) => {
                let mut p = self.seq(args.iter().take(always), level);
                if let Some(at) = p.falls {
                    let message = self.seq(args.iter().skip(always), at);
                    p.exits(message);
                    p.falls = worst(Some(at), message.falls);
                }
                p
            }
            None => Paths::falls(level),
        };
        if maybe {
            p.falls = worst(Some(level), p.falls);
        }
        if panics {
            p.left = worst(p.left, p.falls.map(|_| Recorded::Yes));
            p.falls = None;
            return p;
        }
        p.falls = p
            .falls
            .map(|at| at.max(macro_records(self.imports, &m.path)));
        p
    }

    /// Expressions in the order they run, each starting where the last ended.
    fn seq<'e>(&self, es: impl IntoIterator<Item = &'e Expr>, mut level: Recorded) -> Paths {
        let mut out = Paths::default();
        for e in es {
            let p = self.expr(e, level, false);
            out.exits(p);
            match p.falls {
                Some(at) => level = at,
                None => return out,
            }
        }
        out.falls = Some(level);
        out
    }

    /// A loop body. A path that reaches its end runs it again from a level
    /// no lower, so the first pass's exits are the worst there are.
    fn body(&self, b: &Block, level: Recorded) -> Paths {
        Flow {
            looping: true,
            ..*self
        }
        .block(b, level, false)
    }

    fn expr(&self, e: &Expr, level: Recorded, value: bool) -> Paths {
        match e {
            // Its parts run first, and may leave without it.
            _ if value && is_err_value(self.imports, e) => {
                let mut p = self.expr(e, level, false);
                p.falls = p.falls.map(|_| Recorded::Yes);
                p
            }
            // `Err(e) => ExitCode::from(e.code())`: the error becomes the value
            // the handler gives back, so it goes on in another form.
            _ if value && ((carries(e) && self.mentions_error(e)) || self.converts_error(e)) => {
                let mut p = self.expr(e, level, false);
                p.falls = p.falls.map(|_| Recorded::Yes);
                p
            }
            Expr::Return(r) => match &r.expr {
                Some(v) => {
                    let p = self.expr(v, level, true);
                    Paths {
                        left: worst(p.left, p.falls),
                        broke: p.broke,
                        falls: None,
                    }
                }
                None => Paths::leaves(level),
            },
            // A labelled one may leave the handler: count it as leaving.
            Expr::Break(b) if self.looping && b.label.is_none() => {
                let mut p = match &b.expr {
                    Some(v) => self.expr(v, level, false),
                    None => Paths::falls(level),
                };
                p.broke = worst(p.broke, p.falls);
                p.falls = None;
                p
            }
            // Back to the top of the loop, at a level no lower.
            Expr::Continue(c) if self.looping && c.label.is_none() => Paths::default(),
            Expr::Break(_) | Expr::Continue(_) => Paths::leaves(level),
            Expr::Macro(m) => self.mac(&m.mac, level),
            // `Err(e)?` hands `e` on; `Ok(Err(e))?` unwraps the `Ok` and keeps it.
            Expr::Try(t) if is_err_call(self.imports, &t.expr) => {
                let p = self.expr(&t.expr, level, false);
                Paths {
                    left: worst(p.left, p.falls.map(|_| Recorded::Yes)),
                    broke: p.broke,
                    falls: None,
                }
            }
            // `fallback()?` leaves with another error: this one is dropped.
            Expr::Try(t) => {
                let mut p = self.expr(&t.expr, level, false);
                p.left = worst(p.left, p.falls);
                p
            }
            Expr::If(i) => {
                let mut out = self.expr(&i.cond, level, false);
                let Some(at) = out.falls else { return out };
                let then = self.block(&i.then_branch, at, value);
                let other = match &i.else_branch {
                    Some((_, e)) => self.expr(e, at, value),
                    None => Paths::falls(at),
                };
                out.exits(then);
                out.exits(other);
                out.falls = worst(then.falls, other.falls);
                out
            }
            Expr::Match(m) => {
                let mut out = self.expr(&m.expr, level, false);
                let Some(at) = out.falls.take() else {
                    return out;
                };
                let arms = self.match_arms(m.arms.iter().map(|a| (a, false)), at, value, false);
                out.exits(arms);
                out.falls = arms.falls;
                out
            }
            Expr::Block(b) => self.block(&b.block, level, value),
            Expr::Unsafe(u) => self.block(&u.block, level, value),
            Expr::Paren(p) => self.expr(&p.expr, level, value),
            Expr::Group(g) => self.expr(&g.expr, level, value),
            // `a && b`, `a || b`: `b` may not run.
            Expr::Binary(b) if matches!(b.op, syn::BinOp::And(_) | syn::BinOp::Or(_)) => {
                let mut out = self.expr(&b.left, level, false);
                let Some(at) = out.falls else { return out };
                let r = self.expr(&b.right, at, false);
                out.exits(r);
                out.falls = worst(Some(at), r.falls);
                out
            }
            Expr::Binary(b) => self.seq([&*b.left, &*b.right], level),
            // `self.last_error = Some(e)` or `*out = Some(e)`: the error outlives the handler.
            Expr::Assign(a) => {
                let mut p = self.seq([&*a.right, &*a.left], level);
                let deref =
                    matches!(&*a.left, Expr::Unary(u) if matches!(u.op, syn::UnOp::Deref(_)));
                if (deref || matches!(&*a.left, Expr::Field(_) | Expr::Index(_)))
                    && self.mentions_error(&a.right)
                    && self.outlives(&a.left)
                {
                    p.falls = p.falls.map(|_| Recorded::Yes);
                }
                p
            }
            Expr::Call(c) => self.seq(std::iter::once(&*c.func).chain(&c.args), level),
            Expr::MethodCall(m) => {
                let mut p = self.seq(std::iter::once(&*m.receiver).chain(&m.args), level);
                let method = m.method.to_string();
                // `problems.push(format!("{e}"))`: collected for the caller, as
                // a CLI or a batch job reports errors, so not dropped.
                let stores = STORING_METHODS.contains(&method.as_str())
                    && m.args.iter().any(|a| self.mentions_error(a))
                    && self.outlives(&m.receiver);
                if stores || RECORDING_METHODS.contains(&method.as_str()) {
                    p.falls = p.falls.map(|_| Recorded::Yes);
                }
                p
            }
            Expr::Unary(u) => self.expr(&u.expr, level, false),
            Expr::Reference(r) => self.expr(&r.expr, level, false),
            Expr::Field(f) => self.expr(&f.base, level, false),
            Expr::Cast(c) => self.expr(&c.expr, level, false),
            Expr::Await(a) => self.expr(&a.base, level, false),
            Expr::Let(l) => self.expr(&l.expr, level, false),
            Expr::Index(i) => self.seq([&*i.expr, &*i.index], level),
            Expr::Tuple(t) => self.seq(&t.elems, level),
            Expr::Array(a) => self.seq(&a.elems, level),
            Expr::Struct(s) => self.seq(
                s.fields.iter().map(|f| &f.expr).chain(s.rest.as_deref()),
                level,
            ),
            // `loop` runs its body at least once and ends only by `break`.
            Expr::Loop(l) => {
                let b = self.body(&l.body, level);
                Paths {
                    left: b.left,
                    broke: None,
                    falls: b.broke,
                }
            }
            // `while` and `for` may run their body no times.
            Expr::While(w) => self.maybe_looped(&w.cond, &w.body, level),
            Expr::ForLoop(f) => self.maybe_looped(&f.expr, &f.body, level),
            Expr::Range(r) => self.seq(r.start.iter().chain(&r.end).map(|e| &**e), level),
            // The length is a constant, worked out at compile time.
            Expr::Repeat(r) => self.expr(&r.expr, level, false),
            Expr::RawAddr(r) => self.expr(&r.expr, level, false),
            Expr::Yield(y) => self.seq(y.expr.as_deref(), level),
            // A `?` inside `try { .. }` counts as leaving the handler.
            Expr::TryBlock(t) => self.block(&t.block, level, false),
            // Any call through `autotel` records.
            Expr::Path(p) if p.path.segments.iter().any(|s| s.ident == "autotel") => {
                Paths::falls(Recorded::Yes)
            }
            // Closures and async blocks may never run; a `const` block runs at
            // compile time; the rest (paths, literals ..) run nothing.
            _ => Paths::falls(level),
        }
    }

    /// A match's arms, in order, from `at`. An arm marked as handing the
    /// error back records whatever its body does. `on_err`: only the error
    /// path is followed, so `Err(e)` always matches. The level the next arm is
    /// tried at: a guard that ran and failed passes its level on, at worst the
    /// level before it, unless its pattern always matches and so it always ran.
    fn match_arms<'m>(
        &self,
        arms: impl IntoIterator<Item = (&'m syn::Arm, bool)>,
        at: Recorded,
        value: bool,
        on_err: bool,
    ) -> Paths {
        let mut out = Paths::default();
        let mut reached = Some(at);
        for (arm, handed_back) in arms {
            let Some(tried) = reached else { break };
            // An error arm binds the error afresh; a nested match keeps the outer names.
            let names = if on_err {
                error_names(&arm.pat)
            } else {
                Vec::new()
            };
            let mut locals = Locals::default();
            if on_err {
                locals.visit_expr(&arm.body);
            }
            let flow = Flow {
                errors: if on_err { &names } else { self.errors },
                locals: if on_err { &locals.0 } else { self.locals },
                ..*self
            };
            let this = &flow;
            // `Err(e) if e.kind() == NotFound => None` or `Err(Error::NotFound) => None`:
            // the guard or the pattern picks out an error the author expects, so
            // the arm handles it on purpose.
            let selects = on_err
                && (picks_out(&arm.pat)
                    || matches!(&arm.pat, syn::Pat::Guard(g) if tokens_mention(g.guard.to_token_stream(), &names, false)));
            let start = match &arm.pat {
                syn::Pat::Guard(g) => {
                    let p = this.expr(&g.guard, tried, false);
                    out.exits(p);
                    reached = if always_matches(&g.pat) || (on_err && any_err(&g.pat)) {
                        p.falls
                    } else {
                        worst(Some(tried), p.falls)
                    };
                    let Some(start) = p.falls else { continue };
                    start
                }
                _ => tried,
            };
            let p = if handed_back {
                Paths::falls(Recorded::Yes)
            } else {
                this.expr(
                    &arm.body,
                    if selects { Recorded::Yes } else { start },
                    value,
                )
            };
            out.exits(p);
            out.falls = worst(out.falls, p.falls);
        }
        out
    }

    /// A direct handler's error arms.
    pub(crate) fn arms<'m>(
        &self,
        arms: impl IntoIterator<Item = (&'m syn::Arm, bool)>,
    ) -> Recorded {
        let p = self.match_arms(arms, Recorded::No, true, true);
        worst(p.left, p.falls).unwrap_or(Recorded::Yes)
    }

    /// The condition or iterator runs first, outside the loop's own `break`.
    fn maybe_looped(&self, head: &Expr, body: &Block, level: Recorded) -> Paths {
        let mut out = self.expr(head, level, false);
        let Some(at) = out.falls else { return out };
        let b = self.body(body, at);
        out.left = worst(out.left, b.left);
        out.falls = worst(Some(at), b.broke);
        out
    }
}
