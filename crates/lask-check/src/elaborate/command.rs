//! Commands (spec 6.6): the command declarations of a module, and the
//! dispatch that gives a command string its environment (ch. 5, 10.9).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use lask_syntax::ast::{DeclKind, Expr, TextPart};
use lask_syntax::code::{AdvisoryCode, ErrorCode};
use lask_syntax::command_words::{CommandWord, Unanalysable, command_words, valid_command_name};
use lask_syntax::diagnostic::{Diagnostic, did_you_mean};
use lask_syntax::number::Number;
use lask_syntax::shell::{ShellReading, read_shell};
use lask_syntax::span::{Span, Spanned};
use lask_syntax::token::{CmdStream, Name};
use lask_syntax::types::Type;

use super::state::{CommandTable, Elab, Failure, Res, Scope, diag, fail, names_of, render_env};
use super::{CommandEntry, CommandUse, EnvSource, SchemaUse};
use crate::builtins;
use crate::command_schema::{Schema, Static, StaticValue};
use crate::core::{BinaryOp, Core, CoreKind, CorePart, CoreStmt, VarRef};
use crate::loader::ModulePath;
use crate::resolve::Key;
use crate::shell::escape_command;

/// Where command words of a module come from.
enum Site<'a> {
    Declared {
        /// The position of the declaration in its module.
        index: usize,
        words: &'a [Spanned<Name>],
        env: &'a Expr,
        schemas: Option<&'a Expr>,
    },
    /// Imported or re-exported, from the module given.
    Imported(&'a [Spanned<Name>], ModulePath),
}

impl Site<'_> {
    fn words(&self) -> &[Spanned<Name>] {
        match self {
            Site::Declared { words, .. } | Site::Imported(words, _) => words,
        }
    }
}

/// The span of a part, or of the whole where the part has none.
fn at<'s>(part: &'s Span, whole: &'s Span) -> &'s Span {
    if part.is_none() { whole } else { part }
}

fn duplicate(word: &Spanned<Name>) -> Failure {
    let message = format!(
        "command '{}' is declared or imported more than once",
        word.value
    );
    diag(ErrorCode::TypeCommandDuplicate, &word.span, message).into()
}

/// A literal environment in a canonical form, for the equality that
/// selection compares (spec 10.9). Arguments and the entries of a map are
/// in the order of their names, as two declarations that give the same
/// options in another order name one environment. One with run options is
/// written as the environment with the options among its own.
fn env_key(c: &Core) -> String {
    fn arguments(c: &Core) -> Vec<(&Name, &Core)> {
        match &*c.kind {
            CoreKind::Env(_, args) => args.iter().map(|(n, c)| (n, c)).collect(),
            CoreKind::Runnable(base, options) => {
                let mut all = arguments(base);
                all.extend(options.iter().map(|(n, c)| (n, c)));
                all
            }
            _ => vec![],
        }
    }
    fn kind(c: &Core) -> &'static str {
        match &*c.kind {
            CoreKind::Env(kind, _) => kind.text(),
            CoreKind::Runnable(base, _) => kind(base),
            _ => "",
        }
    }
    let entries = |mut entries: Vec<(&Name, &Core)>| {
        entries.sort_by_key(|(n, _)| *n);
        let entry = |(n, c): &(&Name, &Core)| format!("{n:?}={}", env_key(c));
        entries.iter().map(entry).collect::<Vec<_>>().join(",")
    };
    match &*c.kind {
        CoreKind::Env(..) | CoreKind::Runnable(..) => {
            format!("{}({})", kind(c), entries(arguments(c)))
        }
        CoreKind::Text(t) => format!("{t:?}"),
        CoreKind::Number(n) => n.generic(),
        CoreKind::Bool(b) => b.to_string(),
        CoreKind::Array(items) => {
            let items: Vec<String> = items.iter().map(env_key).collect();
            format!("[{}]", items.join(","))
        }
        CoreKind::Map(fields) => {
            format!(
                "{{{}}}",
                entries(fields.iter().map(|(n, c)| (n, c)).collect())
            )
        }
        _ => "null".into(),
    }
}

fn is_literal_env(c: &Core) -> bool {
    fn is_literal(c: &Core) -> bool {
        match &*c.kind {
            CoreKind::Text(_) | CoreKind::Number(_) | CoreKind::Bool(_) | CoreKind::Null => true,
            CoreKind::Array(items) => items.iter().all(is_literal),
            CoreKind::Map(fields) => fields.iter().all(|(_, c)| is_literal(c)),
            _ => false,
        }
    }
    match &*c.kind {
        CoreKind::Env(_, args) => args.iter().all(|(_, c)| is_literal(c)),
        CoreKind::Runnable(base, options) => {
            is_literal_env(base) && options.iter().all(|(_, c)| is_literal(c))
        }
        _ => false,
    }
}

/// `$"..."` gives the output of a command that succeeds:
/// `{ r = run(...); if (r.code == 0) { r.stdout } else { fail(...) } }`.
fn select_stream(call: Core, stream: &str) -> Core {
    let span = call.span.clone();
    let core = |kind| Core::new(span.clone(), kind);
    let name = "%r";
    let field = |f: &str| core(CoreKind::Dot(Core::local(&span, name), f.into()));
    let zero = core(CoreKind::Number(Number::zero()));
    let succeeded = core(CoreKind::Binary(BinaryOp::Eq, field("code"), zero));
    let error = core(CoreKind::Record(vec![
        ("code".into(), field("code")),
        ("message".into(), field("stderr")),
    ]));
    // Like fail, but tagged E-RUNTIME-COMMAND-NONZERO (spec 14.5).
    let failure = Core::call_builtin(&span, "%commandFail", vec![error]);
    core(CoreKind::Do(vec![
        CoreStmt::Bind(name.into(), call),
        CoreStmt::Expr(core(CoreKind::If(succeeded, field(stream), failure))),
    ]))
}

impl<'a> Elab<'a> {
    pub fn command(
        &mut self,
        scope: &Scope,
        span: &Span,
        stream: CmdStream,
        env: Option<&Expr>,
        parts: &[TextPart],
    ) -> Res<(Core, Type)> {
        let (command, refused) = escape_command(&self.text(scope, span, parts)?);
        // The shell syntax is checked before dispatch, whose own reading
        // cannot segment a string with an open region.
        let reading = read_shell(parts);
        if let Some((problem, why)) = &reading.problem {
            let message = format!("this command is not valid shell syntax: {why}");
            return fail(ErrorCode::TypeCommandSyntax, at(problem, span), message);
        }
        // A hole stands where its value can be escaped to reach the
        // command as text.
        if let Some((hole, why)) = refused.first() {
            let message = format!("a value cannot be written {why}");
            return fail(ErrorCode::TypeCommandSyntax, at(hole, span), message);
        }
        let module = &scope.module;
        let (env, shown, words) = match env {
            Some(e) => {
                let (core, t) = self.infer(scope, e)?;
                if !self.conforms(scope, &e.span, &t, &Type::Runnable) {
                    let message = "command environment must be an Environment or a Runnable";
                    return Err(diag(ErrorCode::TypeCommandEnv, &e.span, message)
                        .expected_actual("Runnable", t.to_string())
                        .into());
                }
                (core, None, vec![])
            }
            None => {
                let (env, source, words) = self.dispatch(module, span, parts)?;
                self.check_schemas(module, span, &reading, &source)?;
                self.record_dispatched(module, &words);
                let shown = render_env(&env);
                (env, Some(shown), words)
            }
        };
        self.record_command_use(CommandUse {
            span: span.clone(),
            env: shown,
            words,
            parts: parts.to_vec(),
        });
        let call = Core::call_builtin(span, "run", vec![env, command]);
        Ok(match stream {
            CmdStream::All => (call, Type::command_result()),
            CmdStream::Out => (select_stream(call, "stdout"), Type::String),
            CmdStream::Err => (select_stream(call, "stderr"), Type::String),
        })
    }

    /// Record the words a command string of the declaration being
    /// elaborated dispatches through, for the check before a run.
    fn record_dispatched(&mut self, module: &ModulePath, words: &[Spanned<Name>]) {
        if let Some(key) = self.st.current.last().cloned() {
            let words = names_of(words).map(|w| (module.clone(), w.clone()));
            Arc::make_mut(&mut self.st.dispatched)
                .entry(key)
                .or_default()
                .extend(words);
        }
    }

    /// Check the simple commands of a command string against the schemas
    /// of the declarations that selected its environment. A command word
    /// declared elsewhere, or not plainly written, is not checked.
    fn check_schemas(
        &mut self,
        module: &ModulePath,
        span: &Span,
        reading: &ShellReading,
        source: &EnvSource,
    ) -> Res<()> {
        let table = self.command_table(module)?;
        for command in &reading.commands {
            let name = &command.name;
            let word = &*name.prefix;
            let Some((word, schema)) = table
                .get_key_value(word)
                .filter(|(_, e)| {
                    name.literal && name.plain && !word.contains('/') && e.source == *source
                })
                .and_then(|(w, e)| Some((w, e.schema.as_ref()?)))
            else {
                continue;
            };
            if !self.st.quiet {
                self.st.notes.schema_uses.push(SchemaUse {
                    word: word.clone(),
                    schema: schema.clone(),
                    command: command.clone(),
                });
            }
            if let Some(f) = schema.check(word, command) {
                let at = at(&f.span, span);
                if f.sure {
                    return fail(ErrorCode::TypeCommandOption, at, f.message);
                }
                self.advise(AdvisoryCode::CommandOption, at, f.message);
            }
        }
        Ok(())
    }

    // Command declarations

    fn command_sites(&self, module: &ModulePath) -> Vec<Site<'a>> {
        let Some(loaded) = self.program.modules.get(module) else {
            return vec![];
        };
        let site = |(index, kind): (usize, &'a DeclKind)| match kind {
            DeclKind::Command { words, on, schema } => Some(Site::Declared {
                index,
                words,
                env: on,
                schemas: schema.as_ref(),
            }),
            DeclKind::ImportCommands(words, path) | DeclKind::ExportCommandsFrom(words, path) => {
                Some(Site::Imported(words, loaded.imported(path)))
            }
            _ => None,
        };
        let decls = loaded.module.decls.iter().map(|d| &d.kind);
        decls.enumerate().filter_map(site).collect()
    }

    /// The command words of a module and the environments they name, read
    /// once. Each declaration and import is a unit of its own (spec
    /// 14.3): one that fails leaves its words out, and marks them failed
    /// so that a command string that uses one reports nothing more.
    pub fn command_table(&mut self, module: &ModulePath) -> Res<Arc<CommandTable>> {
        if let Some(table) = self.st.commands.get(module) {
            return Ok(table.clone());
        }
        Arc::make_mut(&mut self.st.commands_building).insert(module.clone());
        let table = self.with_quiet(false, |e| {
            let mut table = CommandTable::new();
            for site in e.command_sites(module) {
                let words = || names_of(site.words());
                let of_module = |w: &Name| (module.clone(), w.clone());
                if words().any(|w| e.st.failures.words.contains(&of_module(w))) {
                    continue;
                }
                match e.recover(|e| e.with_site(module, &table, &site)) {
                    Ok(more) => table = more,
                    Err(failure) => {
                        e.record_failure(failure);
                        // A word the table has already keeps its entry:
                        // the earlier of two declarations is not at
                        // fault.
                        let lost = words().filter(|w| !table.contains_key(*w)).map(of_module);
                        let lost: Vec<_> = lost.collect();
                        e.st.failures.words.extend(lost);
                    }
                }
            }
            Ok(Arc::new(table))
        })?;
        Arc::make_mut(&mut self.st.commands).insert(module.clone(), table.clone());
        Arc::make_mut(&mut self.st.commands_building).remove(module);
        Ok(table)
    }

    /// A table with the words of a site added.
    fn with_site(
        &mut self,
        module: &ModulePath,
        table: &CommandTable,
        site: &Site,
    ) -> Res<CommandTable> {
        let mut table = table.clone();
        match site {
            Site::Declared {
                index,
                words,
                env,
                schemas,
            } => {
                let core = self.declared_env(module, env)?;
                let source = self.env_source(module, *index, &core)?;
                let mut schemas = match schemas {
                    Some(e) => self.declared_schemas(module, words, e)?,
                    None => BTreeMap::new(),
                };
                for word in *words {
                    let n = &word.value;
                    if !valid_command_name(n) {
                        let message = format!(
                            "'{n}' could never be recognized as a command word in a command string"
                        );
                        return fail(ErrorCode::TypeCommandName, &word.span, message);
                    }
                    let entry = CommandEntry {
                        span: word.span.clone(),
                        env: core.clone(),
                        source: source.clone(),
                        origin: (module.clone(), *index),
                        schema: schemas.remove(n),
                    };
                    if table.insert(n.clone(), entry).is_some() {
                        return Err(duplicate(word));
                    }
                }
            }
            Site::Imported(words, from) => {
                let target = self.command_table(from)?;
                for word in *words {
                    let n = &word.value;
                    let Some(entry) = target.get(n) else {
                        // One whose declaration failed has been reported
                        // in the module it comes from.
                        if self.st.failures.words.contains(&(from.clone(), n.clone())) {
                            return Err(Failure::Dependency);
                        }
                        let message = format!("module exports no command '{n}'");
                        return Err(diag(ErrorCode::NameUndefined, &word.span, message)
                            .suggesting(n, target.keys())
                            .into());
                    };
                    // One declaration reached along two imports is one
                    // entry.
                    if let Some(before) = table.insert(n.clone(), entry.clone())
                        && before.origin != entry.origin
                    {
                        return Err(duplicate(word));
                    }
                }
            }
        }
        Ok(table)
    }

    /// The environment of a command declaration: any expression of type
    /// Environment that can reach no effect. That is what lets `lask cmd`
    /// evaluate it without running anything, and keeps it meaning the
    /// same wherever it is used.
    fn declared_env(&mut self, module: &ModulePath, e: &Expr) -> Res<Core> {
        let scope = Scope::of(module);
        let (core, t) = self.infer(&scope, e)?;
        if !scope.conforms(&t, &Type::Runnable) {
            let message =
                "the environment of a command declaration must be an Environment or a Runnable";
            return Err(diag(ErrorCode::TypeCommandEnv, &e.span, message)
                .expected_actual("Runnable", t.to_string())
                .into());
        }
        let Some((through, effect)) = self.reachable_effect(&core)? else {
            return Ok(core);
        };
        let what = through.map_or("it".into(), |n| format!("'{n}'"));
        fail(
            ErrorCode::TypeCommandEffect,
            &e.span,
            format!(
                "the environment of a command declaration must not have effects, but {what} can reach '{effect}'; compute the environment from values alone, or give it at the command with $[...]"
            ),
        )
    }

    /// The first built-in with an effect that an expression can reach,
    /// with the first declaration on the way. A reference counts whether
    /// or not it is ever called.
    fn reachable_effect(&mut self, root: &Core) -> Res<Option<(Option<Name>, Name)>> {
        let mut seen = BTreeSet::new();
        let mut left = vec![(None, root.clone())];
        while let Some((through, core)) = left.pop() {
            match &*core.kind {
                CoreKind::Var(VarRef::Builtin(n)) if builtins::is_effectful(n) => {
                    return Ok(Some((through, n.clone())));
                }
                CoreKind::Var(VarRef::Top(key)) => {
                    if seen.insert(key.clone()) {
                        let d = self.demand(key)?;
                        let through = through.or_else(|| Some(key.1.clone()));
                        left.push((through, d.core.clone()));
                    }
                }
                _ => {
                    let children = core.children();
                    left.extend(
                        children
                            .into_iter()
                            .rev()
                            .map(|c| (through.clone(), c.clone())),
                    );
                }
            }
        }
        Ok(None)
    }

    /// What selection compares for the environment of a declaration: a
    /// literal one, reached directly or through bindings, by its value;
    /// otherwise the last binding on the way, or the declaration itself.
    fn env_source(&mut self, module: &ModulePath, index: usize, env: &Core) -> Res<EnvSource> {
        let mut seen: Vec<Key> = Vec::new();
        let mut core = env.clone();
        loop {
            if is_literal_env(&core) {
                return Ok(EnvSource::Literal(env_key(&core)));
            }
            match &*core.kind {
                CoreKind::Var(VarRef::Top(key)) if !seen.contains(key) => {
                    seen.push(key.clone());
                    core = self.demand(key)?.core.clone();
                }
                _ => break,
            }
        }
        Ok(match seen.pop() {
            Some(key) => EnvSource::Binding(key),
            None => EnvSource::Decl(module.clone(), index),
        })
    }

    /// The command schemas of a declaration (spec appendix A): a map
    /// keyed by its words, known without evaluating anything.
    fn declared_schemas(
        &mut self,
        module: &ModulePath,
        words: &[Spanned<Name>],
        e: &Expr,
    ) -> Res<BTreeMap<Name, Schema>> {
        let t = Type::map(Type::String, Type::command_schema());
        let core = self.check(&Scope::of(module), e, &t)?;
        let map = self.static_value(&core, &mut vec![])?;
        let StaticValue::Object(entries) = &map.value else {
            let message =
                "the schemas of a command declaration must be a map keyed by its command words";
            return fail(ErrorCode::TypeCommandSchema, &map.span, message);
        };
        // A map written here names words of this declaration; one that a
        // top-level value holds may give other words too.
        let written = matches!(&*core.kind, CoreKind::Map(_));
        let mut schemas = BTreeMap::new();
        for (word, schema) in entries {
            let here = at(&schema.span, &e.span);
            if !names_of(words).any(|w| w == word) {
                if !written {
                    continue;
                }
                let message = format!("'{word}' is not a command word of this declaration");
                return Err(diag(ErrorCode::TypeCommandSchema, here, message)
                    .suggesting(word, names_of(words))
                    .into());
            }
            let schema = Schema::from_static(schema).map_err(|(span, why)| -> Failure {
                let message = format!("invalid command schema for '{word}': {why}");
                diag(ErrorCode::TypeCommandSchema, at(&span, here), message).into()
            })?;
            schemas.insert(word.clone(), schema);
        }
        Ok(schemas)
    }

    /// A value written with literals and references to top-level values
    /// alone, read without evaluating anything.
    fn static_value(&mut self, c: &Core, through: &mut Vec<Key>) -> Res<Static> {
        let value = match &*c.kind {
            CoreKind::Null => StaticValue::Null,
            CoreKind::Bool(b) => StaticValue::Bool(*b),
            CoreKind::Number(n) => StaticValue::Number(n.clone()),
            CoreKind::Text(t) => StaticValue::Text(t.clone()),
            CoreKind::Concat(parts) if let Some(t) = plain_text(parts) => {
                StaticValue::Text(t.into())
            }
            CoreKind::Array(items) => {
                let mut values = Vec::new();
                for c in items {
                    values.push(self.static_value(c, through)?);
                }
                StaticValue::Array(values)
            }
            CoreKind::Map(fields) | CoreKind::Record(fields) => {
                let mut values = Vec::new();
                for (n, c) in fields {
                    values.push((n.clone(), self.static_value(c, through)?));
                }
                StaticValue::Object(values)
            }
            CoreKind::Var(VarRef::Top(key)) if !through.contains(key) => {
                let d = self.demand(key)?;
                through.push(key.clone());
                let value = self.static_value(&d.core, through);
                through.pop();
                return value;
            }
            _ => {
                return fail(
                    ErrorCode::TypeCommandSchema,
                    &c.span,
                    "a command schema must be written with literals and references to top-level values, and this part is computed",
                );
            }
        };
        Ok(Static {
            span: c.span.clone(),
            value,
        })
    }

    // Dispatch

    /// The environment of a command without one of its own, with the
    /// words that selected it (spec 10.9).
    fn dispatch(
        &mut self,
        module: &ModulePath,
        span: &Span,
        parts: &[TextPart],
    ) -> Res<(Core, EnvSource, Vec<Spanned<Name>>)> {
        if self.st.commands_building.contains(module) {
            return fail(
                ErrorCode::TypeCommandEffect,
                span,
                "this command is reached from the environment of a command declaration, which must not run commands",
            );
        }
        let table = self.command_table(module)?;
        let words = command_words(parts).map_err(|Unanalysable { reason, .. }| -> Failure {
            diag(
                ErrorCode::TypeCommandNoEnv,
                span,
                format!(
                    "the command string could not be segmented ({reason}), so no command word could be read; give the environment explicitly with $[...]"
                ),
            )
            .into()
        })?;
        let words: Vec<&CommandWord> = words.iter().filter(|w| w.candidate).collect();
        // One whose declaration failed could have selected the
        // environment: what else is wrong here follows from that.
        let failed = |w: &&CommandWord| {
            let key = (module.clone(), w.text.as_str().into());
            self.st.failures.words.contains(&key)
        };
        if words.iter().any(failed) {
            return Err(Failure::Dependency);
        }
        let selecting: Vec<(&CommandWord, &CommandEntry)> = words
            .iter()
            .filter_map(|w| Some((*w, table.get(&*w.text)?)))
            .collect();
        let Some(&(w, first)) = selecting.first() else {
            return Err(none_declared(span, &words, &table).into());
        };
        if let Some((other, entry)) = selecting.iter().find(|(_, e)| e.source != first.source) {
            return fail(
                ErrorCode::TypeCommandConflict,
                span,
                format!(
                    "this command runs both {} and {}, which are not known to be one environment; a command string is one process in one environment, so split the command, declare both words on one environment, or give the environment explicitly with $[...]",
                    describe(w, first),
                    describe(other, entry)
                ),
            );
        }
        // A word that selects nothing beside one that does runs in the
        // environment that one selects, so a misspelling would go
        // unnoticed until the program is not found there.
        for w in words.iter().filter(|w| !table.contains_key(&*w.text)) {
            let close = lask_syntax::suggest::suggest(&w.text, table.keys());
            if let Some(hint) = did_you_mean(&close) {
                let message = format!(
                    "'{}' is not a declared command, so it runs in the environment the command's other words select; {hint}",
                    w.text
                );
                self.advise(AdvisoryCode::CommandMisspelt, at(&w.span, span), message);
            }
        }
        let used = selecting
            .iter()
            .map(|(w, _)| Spanned::new(w.span.clone(), w.text.as_str().into()))
            .collect();
        Ok((first.env.clone(), first.source.clone(), used))
    }
}

fn plain_text(parts: &[CorePart]) -> Option<String> {
    let text = |p: &CorePart| match p {
        CorePart::Text(t) => Some(t.to_string()),
        CorePart::Expr(_) => None,
    };
    parts.iter().map(text).collect()
}

fn describe(word: &CommandWord, entry: &CommandEntry) -> String {
    let source = match &entry.source {
        EnvSource::Literal(_) => render_env(&entry.env),
        EnvSource::Binding((_, n)) => n.to_string(),
        EnvSource::Decl(..) => match (entry.span.file(), entry.span.start()) {
            (Some(file), Some(at)) => format!("declared at {file}:{}", at.line),
            _ => "declared at its declaration".into(),
        },
    };
    format!("'{}' ({source})", word.text)
}

fn none_declared(span: &Span, words: &[&CommandWord], table: &CommandTable) -> Diagnostic {
    let texts: Vec<&str> = words.iter().map(|w| &*w.text).collect();
    let named = match &texts[..] {
        [] => "no command word could be read".into(),
        [n] => format!("'{n}' is not a declared command"),
        _ => format!("none of '{}' is a declared command", texts.join("', '")),
    };
    let message = format!(
        "{named}; declare it with `command {{ \"<name>\" }} on <environment>`, import it with `import command {{ \"<name>\" }} from \"<module>\"`, or give the environment explicitly with $[...]"
    );
    diag(ErrorCode::TypeCommandNoEnv, span, message).suggesting_any(&texts, table.keys())
}
