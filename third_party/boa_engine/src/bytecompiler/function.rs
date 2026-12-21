use crate::{
    JsString, SpannedSourceText,
    builtins::function::ThisMode,
    bytecompiler::ByteCompiler,
    js_string,
    vm::{CodeBlock, CodeBlockFlags, source_info::SourcePath},
};
use boa_ast::{
    Expression, Statement, StatementListItem,
    expression::operator::binary::{ArithmeticOp, BinaryOp},
    function::{FormalParameterList, FunctionBody},
    scope::{FunctionScopes, Scope},
};
use boa_gc::Gc;
use boa_interner::Interner;

/// `FunctionCompiler` is used to compile AST functions to bytecode.
#[derive(Debug, Clone)]
#[allow(clippy::struct_excessive_bools)]
pub(crate) struct FunctionCompiler {
    name: JsString,
    generator: bool,
    r#async: bool,
    strict: bool,
    arrow: bool,
    method: bool,
    in_with: bool,
    script_strict: bool,
    force_function_scope: bool,
    name_scope: Option<Scope>,
    spanned_source_text: SpannedSourceText,
    source_path: SourcePath,
}

/// HIWAVE PATCH (sort-diff): `Some(false)` for exactly `return a - b`, `Some(true)` for `return b - a`,
/// over the function's two plain parameters (`function (a, b) { return a - b; }`, `(a, b) => a - b`).
/// Nothing else is recognised: no defaults, rest, patterns, other statements or other operands.
fn numeric_difference_shape(parameters: &FormalParameterList, body: &FunctionBody) -> Option<bool> {
    use boa_ast::declaration::Binding;
    let params: &[boa_ast::function::FormalParameter] = parameters.as_ref();
    if params.len() != 2 || !parameters.is_simple() || parameters.has_rest_parameter() {
        return None;
    }
    let name = |i: usize| match params[i].variable().binding() {
        Binding::Identifier(id) if params[i].init().is_none() && !params[i].is_rest_param() => Some(id.sym()),
        _ => None,
    };
    let (a, b) = (name(0)?, name(1)?);
    if a == b {
        return None;
    }
    let [StatementListItem::Statement(stmt)] = body.statements() else { return None };
    let Statement::Return(ret) = &**stmt else { return None };
    let mut expr = ret.target()?;
    while let Expression::Parenthesized(p) = expr {
        expr = p.expression();
    }
    let Expression::Binary(bin) = expr else { return None };
    if !matches!(bin.op(), BinaryOp::Arithmetic(ArithmeticOp::Sub)) {
        return None;
    }
    let ident = |mut e: &Expression| {
        while let Expression::Parenthesized(p) = e {
            e = p.expression();
        }
        match e {
            Expression::Identifier(id) => Some(id.sym()),
            _ => None,
        }
    };
    let (l, r) = (ident(bin.lhs())?, ident(bin.rhs())?);
    if (l, r) == (a, b) {
        Some(false)
    } else if (l, r) == (b, a) {
        Some(true)
    } else {
        None
    }
}

impl FunctionCompiler {
    /// Create a new `FunctionCompiler`.
    pub(crate) fn new(spanned_source_text: SpannedSourceText) -> Self {
        Self {
            name: js_string!(),
            generator: false,
            r#async: false,
            strict: false,
            arrow: false,
            method: false,
            in_with: false,
            script_strict: false,
            force_function_scope: false,
            name_scope: None,
            spanned_source_text,
            source_path: SourcePath::None,
        }
    }

    /// Set the name of the function.
    pub(crate) fn name<N>(mut self, name: N) -> Self
    where
        N: Into<Option<JsString>>,
    {
        let name = name.into();
        if let Some(name) = name {
            self.name = name;
        }
        self
    }

    /// Indicate if the function is an arrow function.
    pub(crate) const fn arrow(mut self, arrow: bool) -> Self {
        self.arrow = arrow;
        self
    }
    /// Indicate if the function is a method function.
    pub(crate) const fn method(mut self, method: bool) -> Self {
        self.method = method;
        self
    }
    /// Indicate if the function is a generator function.
    pub(crate) const fn generator(mut self, generator: bool) -> Self {
        self.generator = generator;
        self
    }

    /// Indicate if the function is an async function.
    pub(crate) const fn r#async(mut self, r#async: bool) -> Self {
        self.r#async = r#async;
        self
    }

    /// Indicate if the function is in a strict context.
    pub(crate) const fn strict(mut self, strict: bool) -> Self {
        self.strict = strict;
        self
    }

    /// Provide the name scope of the function.
    pub(crate) fn name_scope(mut self, name_scope: Option<Scope>) -> Self {
        self.name_scope = name_scope;
        self
    }

    /// Indicate if the function is in a `with` statement.
    pub(crate) const fn in_with(mut self, in_with: bool) -> Self {
        self.in_with = in_with;
        self
    }

    /// Indicate if the function is in a `with` statement.
    pub(crate) const fn force_function_scope(mut self, force_function_scope: bool) -> Self {
        self.force_function_scope = force_function_scope;
        self
    }

    /// HIWAVE PATCH (lazy-reparse): the strictness the scope analysis of the script started with.
    pub(crate) const fn script_strict(mut self, script_strict: bool) -> Self {
        self.script_strict = script_strict;
        self
    }

    /// Set source map file path.
    pub(crate) fn source_path(mut self, source_path: SourcePath) -> Self {
        self.source_path = source_path;
        self
    }

    /// Compile a function statement list and it's parameters into bytecode.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn compile(
        mut self,
        parameters: &FormalParameterList,
        body: &FunctionBody,
        variable_environment: Scope,
        lexical_environment: Scope,
        scopes: &FunctionScopes,
        contains_direct_eval: bool,
        interner: &mut Interner,
    ) -> Gc<CodeBlock> {
        self.strict = self.strict || body.strict();
        let _eval_context = EvalContextGuard::enter(contains_direct_eval);

        let length = parameters.length();

        let mut compiler = ByteCompiler::new(
            self.name,
            self.strict,
            false,
            variable_environment,
            lexical_environment,
            self.r#async,
            self.generator,
            interner,
            self.in_with,
            self.spanned_source_text,
            self.source_path,
        );

        compiler.length = length;
        compiler.script_strict = self.script_strict;
        compiler.code_block_flags.set(
            CodeBlockFlags::HAS_PROTOTYPE_PROPERTY,
            !self.arrow && !self.method && !self.r#async && !self.generator,
        );

        if self.arrow {
            compiler.this_mode = ThisMode::Lexical;
        }

        if !self.r#async && !self.generator && !self.method
            && let Some(swapped) = numeric_difference_shape(parameters, body)
        {
            compiler.code_block_flags |= CodeBlockFlags::NUMERIC_DIFF;
            compiler.code_block_flags.set(CodeBlockFlags::NUMERIC_DIFF_SWAPPED, swapped);
        }

        if let Some(scope) = self.name_scope
            && !scope.all_bindings_local()
        {
            compiler.code_block_flags |= CodeBlockFlags::HAS_BINDING_IDENTIFIER;
            let _ = compiler.push_scope(&scope);
        }

        if contains_direct_eval || !scopes.function_scope().all_bindings_local() {
            compiler.code_block_flags |= CodeBlockFlags::HAS_FUNCTION_SCOPE;
        } else if !self.arrow {
            compiler.code_block_flags.set(
                CodeBlockFlags::HAS_FUNCTION_SCOPE,
                self.force_function_scope || scopes.requires_function_scope(),
            );
        }

        if compiler.code_block_flags.has_function_scope() {
            let _ = compiler.push_scope(scopes.function_scope());
        } else {
            compiler.variable_scope = scopes.function_scope().clone();
            compiler.lexical_scope = scopes.function_scope().clone();
        }

        // Taken from:
        //  - 15.9.3 Runtime Semantics: EvaluateAsyncConciseBody: <https://tc39.es/ecma262/#sec-runtime-semantics-evaluateasyncconcisebody>
        //  - 15.8.4 Runtime Semantics: EvaluateAsyncFunctionBody: <https://tc39.es/ecma262/#sec-runtime-semantics-evaluateasyncfunctionbody>
        //
        // Note: In `EvaluateAsyncGeneratorBody` unlike the async non-generator functions we don't handle exceptions thrown by
        // `FunctionDeclarationInstantiation` (so they are propagated).
        //
        // See: 15.6.2 Runtime Semantics: EvaluateAsyncGeneratorBody: https://tc39.es/ecma262/#sec-runtime-semantics-evaluateasyncgeneratorbody
        if compiler.is_async() && !compiler.is_generator() {
            // 1. Let promiseCapability be ! NewPromiseCapability(%Promise%).
            compiler.bytecode.emit_create_promise_capability();

            // 2. Let declResult be Completion(FunctionDeclarationInstantiation(functionObject, argumentsList)).
            //
            // Note: We push an exception handler so we catch exceptions that are thrown by the
            // `FunctionDeclarationInstantiation` abstract function.
            //
            // Patched in `ByteCompiler::finish()`.
            compiler.async_handler = Some(compiler.push_handler());
        }

        compiler.function_declaration_instantiation(
            body,
            parameters,
            self.arrow,
            self.strict,
            self.generator,
            scopes,
        );

        // Taken from:
        // - 27.6.3.2 AsyncGeneratorStart ( generator, generatorBody ): <https://tc39.es/ecma262/#sec-asyncgeneratorstart>
        //
        // Note: We do handle exceptions thrown by generator body in `AsyncGeneratorStart`.
        if compiler.is_generator() {
            assert!(compiler.async_handler.is_none());

            if compiler.is_async() {
                // Patched in `ByteCompiler::finish()`.
                compiler.async_handler = Some(compiler.push_handler());
            }
        }

        {
            let mut compiler = compiler.position_guard(body);
            // HIWAVE PATCH (using-runtime)
            let dispose = ByteCompiler::statement_list_has_sync_using(body.statement_list());
            if dispose {
                compiler.push_dispose_scope();
            }
            compiler.compile_statement_list(body.statement_list(), false, false);
            if dispose {
                compiler.pop_dispose_scope();
            }
        }

        compiler.params = parameters.clone();
        compiler.parameter_scope = scopes.parameter_scope();

        let code = compiler.finish();

        Gc::new(code)
    }
}

// ---- HIWAVE PATCH (lazy-reparse): function bodies compiled at their first call, from the source text -------

/// What `HIWAVE_LAZY_FN` asks for. Off unless set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LazyMode {
    /// Every function is compiled with its script, as ever.
    Off,
    /// Eligible functions get a stub that keeps a copy of the syntax tree. At the first call the function is
    /// compiled from the tree (what runs), and again from its source text, and the two are compared; a
    /// difference is counted and logged. Nothing but the check differs from `Off`.
    Verify,
    /// Eligible functions get a stub that keeps no tree: the first call parses the function's source text again,
    /// analyses its scopes against the scope it was compiled in, and compiles it.
    Reparse,
}

thread_local! {
    static MODE: std::cell::Cell<Option<LazyMode>> = const { std::cell::Cell::new(None) };
    static COUNTS: std::cell::Cell<LazyCounts> = const { std::cell::Cell::new(LazyCounts { stubs: 0, resolved: 0, matched: 0, mismatched: 0, failed: 0 }) };
}

/// What this thread's lazy compilation did so far (see [`lazy_counts`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LazyCounts {
    /// Functions given a stub.
    pub stubs: u64,
    /// Stubs compiled at their first call.
    pub resolved: u64,
    /// `Verify`: stubs whose two compilations were the same.
    pub matched: u64,
    /// `Verify`: stubs whose two compilations differed.
    pub mismatched: u64,
    /// Stubs whose source text could not be compiled again.
    pub failed: u64,
}

fn count(f: impl FnOnce(&mut LazyCounts)) {
    COUNTS.with(|c| {
        let mut v = c.get();
        f(&mut v);
        c.set(v);
    });
}

/// What this thread's lazy compilation did so far.
#[must_use]
pub fn lazy_counts() -> LazyCounts {
    COUNTS.with(std::cell::Cell::get)
}

/// Sets the lazy-compile mode of this thread (`"off"`, `"verify"`, `"reparse"`), in place of
/// `HIWAVE_LAZY_FN`, and clears its counts. For tests.
///
/// # Panics
/// On any other name.
pub fn set_lazy_mode(name: &str) {
    let mode = match name {
        "off" => LazyMode::Off,
        "verify" => LazyMode::Verify,
        "reparse" => LazyMode::Reparse,
        other => panic!("unknown lazy mode {other:?}"),
    };
    MODE.with(|m| m.set(Some(mode)));
    COUNTS.with(|c| c.set(LazyCounts::default()));
}

/// Whether any lazy mode is on.
pub(crate) fn lazy_enabled() -> bool {
    lazy_mode() != LazyMode::Off
}

pub(crate) fn lazy_mode() -> LazyMode {
    static ENV: std::sync::OnceLock<LazyMode> = std::sync::OnceLock::new();
    MODE.with(|m| m.get()).unwrap_or_else(|| {
        *ENV.get_or_init(|| match std::env::var("HIWAVE_LAZY_FN").as_deref() {
            Ok("verify") => LazyMode::Verify,
            Ok("reparse") => LazyMode::Reparse,
            _ => LazyMode::Off,
        })
    })
}

thread_local! {
    /// How many enclosing compilations contain a direct `eval` (or are eval code).
    static EVAL_DEPTH: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Held while a function that contains a direct `eval`, or eval code, or the code of the `Function`
/// constructor, is being compiled: functions nested in it can see bindings the `eval` adds, or have no source
/// text of their own to read again, so they are compiled with it.
pub(crate) struct EvalContextGuard(bool);

impl EvalContextGuard {
    pub(crate) fn enter(active: bool) -> Self {
        if active {
            EVAL_DEPTH.with(|d| d.set(d.get() + 1));
        }
        Self(active)
    }
    pub(crate) fn in_eval_context() -> bool {
        EVAL_DEPTH.with(|d| d.get() > 0)
    }
}

impl Drop for EvalContextGuard {
    fn drop(&mut self) {
        if self.0 {
            EVAL_DEPTH.with(|d| d.set(d.get() - 1));
        }
    }
}

/// What kind of node the function's source text is, to parse it again.
#[derive(Clone, Copy, Debug)]
pub(crate) enum LazyShape {
    /// `function f(..) {..}` (named: a named function expression, with its own name scope) or anonymous.
    Function { named: bool },
    Arrow,
    /// A method of an object literal.
    Method,
}

/// Whether the text of this function can be parsed again on its own, so that it can be a stub.
///
/// Not: a generator or async function (they are not stubs yet), a class method (it needs its class: `super`,
/// private names, fields), a function that holds a private name or `import.meta` (valid only around it), an
/// arrow that uses `new.target` or `super` (they are the enclosing function's), a function that contains a
/// direct `eval`. The caller adds the rest (inside `with` or eval code).
pub(crate) fn reparsable(parameters: &FormalParameterList, body: &FunctionBody, shape: LazyShape) -> bool {
    use boa_ast::operations::{ContainsSymbol, contains, contains_outer_only_syntax};
    if contains_outer_only_syntax(parameters) || contains_outer_only_syntax(body) {
        return false;
    }
    if matches!(shape, LazyShape::Arrow) {
        for symbol in [ContainsSymbol::NewTarget, ContainsSymbol::SuperProperty, ContainsSymbol::SuperCall] {
            if contains(parameters, symbol) || contains(body, symbol) {
                return false;
            }
        }
    }
    true
}

/// What a stub keeps to compile its function at the first call.
pub(crate) struct LazyParts {
    shape: LazyShape,
    analysis_strict: bool,
    compiler: FunctionCompiler,
    /// `Verify` only.
    tree: Option<(FormalParameterList, FunctionBody)>,
    variable_scope: Scope,
    lexical_scope: Scope,
    scopes: FunctionScopes,
    contains_direct_eval: bool,
}

/// Marks a code block as a stub, and holds the function once it is compiled.
#[derive(boa_gc::Trace, boa_gc::Finalize)]
pub(crate) struct LazyFunction {
    // Safety: nothing in the parts is a garbage-collected value (scopes, a syntax tree, source text).
    #[unsafe_ignore_trace]
    pub(crate) parts: LazyParts,
    /// The compiled function, once the stub has been called.
    pub(crate) resolved: boa_gc::GcRefCell<Option<Gc<CodeBlock>>>,
}

impl std::fmt::Debug for LazyFunction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LazyFunction")
    }
}

impl FunctionCompiler {
    /// Whether the source text knows where this function starts (the parser notes it for the functions that can
    /// be parsed again); a function without it is not a stub.
    pub(crate) fn has_start(&self) -> bool {
        self.spanned_source_text.start().is_some()
    }

    /// A code block with the metadata of the function and no body.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn compile_stub(
        self,
        parameters: &FormalParameterList,
        body: &FunctionBody,
        variable_environment: Scope,
        lexical_environment: Scope,
        scopes: &FunctionScopes,
        contains_direct_eval: bool,
        shape: LazyShape,
        interner: &mut Interner,
    ) -> Gc<CodeBlock> {
        let parts_compiler = self.clone();
        let strict = self.strict || body.strict();
        let mut compiler = ByteCompiler::new(
            self.name,
            strict,
            false,
            variable_environment.clone(),
            lexical_environment.clone(),
            self.r#async,
            self.generator,
            interner,
            self.in_with,
            self.spanned_source_text,
            self.source_path,
        );
        compiler.length = parameters.length();
        compiler.code_block_flags.set(
            CodeBlockFlags::HAS_PROTOTYPE_PROPERTY,
            !self.arrow && !self.method && !self.r#async && !self.generator,
        );
        if self.arrow {
            compiler.this_mode = ThisMode::Lexical;
        }
        // What other code reads off a function before it is called must be on the stub too: `sort` looks at its
        // comparator's flags to skip calling `a - b`.
        if !self.r#async && !self.generator && !self.method
            && let Some(swapped) = numeric_difference_shape(parameters, body)
        {
            compiler.code_block_flags |= CodeBlockFlags::NUMERIC_DIFF;
            compiler.code_block_flags.set(CodeBlockFlags::NUMERIC_DIFF_SWAPPED, swapped);
        }
        let mut code = compiler.finish();
        let analysis_strict = parts_compiler.script_strict;
        let tree = (lazy_mode() == LazyMode::Verify).then(|| (parameters.clone(), body.clone()));
        code.lazy = Some(Gc::new(LazyFunction {
            parts: LazyParts {
                shape,
                analysis_strict,
                compiler: parts_compiler,
                tree,
                variable_scope: variable_environment,
                lexical_scope: lexical_environment,
                scopes: scopes.clone(),
                contains_direct_eval,
            },
            resolved: boa_gc::GcRefCell::new(None),
        }));
        count(|c| c.stubs += 1);
        Gc::new(code)
    }
}

/// The byte index of the `(` that opens the parameter list of a `function` text: the first one outside a comment
/// (`function /* ( */ f(a) {}`, `function // (\n f(a) {}`). Between `function` and the parameter list there is
/// only a name and comments, so nothing else can hold a `(` or a comment opener.
fn parameter_list_start(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'(' => return Some(i),
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                let end = text[i + 2..].find("*/")?;
                i += 2 + end + 2;
            }
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                // a line comment ends at any line terminator
                let end = text[i..].find(['\n', '\r', '\u{2028}', '\u{2029}'])?;
                i += end;
            }
            _ => i += 1,
        }
    }
    None
}

/// Compiles the function of a stub from its source text: parses the text, analyses the scopes against the scope
/// the function was compiled in, compiles. `Err` says why that failed.
fn compile_from_text(
    parts: &LazyParts,
    context: &mut crate::Context,
) -> Result<Gc<CodeBlock>, String> {
    use boa_ast::{Expression, expression::literal::PropertyDefinition};
    let text = parts
        .compiler
        .spanned_source_text
        .to_code_points()
        .ok_or_else(|| "no source text".to_string())?;
    let text = String::from_utf16(text).map_err(|_| "text is not UTF-16".to_string())?;
    // A declaration or anonymous function is parsed without its name (blanked, so that columns stay), so that no
    // name scope is made.
    let (wrapped, prefix) = match parts.shape {
        LazyShape::Function { named: true } | LazyShape::Arrow => (format!("({text})"), 1),
        LazyShape::Function { named: false } => {
            let open = parameter_list_start(&text).ok_or_else(|| "no parameter list".to_string())?;
            let head = &text[..open];
            let keyword_end = head.find("function").map_or(0, |i| i + "function".len());
            // (a line terminator stays one, so the lines of the text keep their numbers)
            let mut blank = String::new();
            for c in head[keyword_end..].chars() {
                match c {
                    '\n' | '\r' | '\u{2028}' | '\u{2029}' => blank.push(c),
                    // one space for each UTF-16 unit, as the text has
                    c => blank.extend(std::iter::repeat_n(' ', c.len_utf16())),
                }
            }
            (format!("({}{}{})", &head[..keyword_end], blank, &text[open..]), 1)
        }
        LazyShape::Method => (format!("({{{text}}})"), 2),
    };
    let (linear_start, start) = parts
        .compiler
        .spanned_source_text
        .start()
        .ok_or_else(|| "no start position".to_string())?;
    let mut parser = boa_parser::Parser::new(boa_parser::Source::from_bytes(wrapped.as_bytes()));
    // The wrapper is not counted: the tree's positions are the original's (nested functions slice the original
    // source text with them).
    parser.start_at(start, linear_start, prefix);
    let (mut script, _source) = parser
        .parse_script_unanalyzed(context.interner_mut())
        .map_err(|e| format!("parse: {e}"))?;
    // As `Script::parse` does: analyse the scopes (here against the scope the function was compiled in),
    // then run the optimizer.
    boa_ast::scope_analyzer::analyze_script_in_scope(
        &mut script,
        parts.analysis_strict,
        &parts.lexical_scope,
        context.interner(),
    )
    .map_err(|e| format!("scope analysis: {e}"))?;
    if !context.optimizer_options().is_empty() {
        context.optimize_statement_list(script.statements_mut());
    }
    let statement = script
        .statements()
        .first()
        .ok_or_else(|| "empty".to_string())?;
    let StatementListItem::Statement(statement) = statement else {
        return Err("not a statement".to_string());
    };
    let Statement::Expression(expression) = &**statement else {
        return Err("not an expression statement".to_string());
    };
    let expression: &Expression = expression;
    fn spec(expression: &Expression) -> Option<crate::bytecompiler::FunctionSpec<'_>> {
        match expression {
            Expression::Parenthesized(p) => spec(p.expression()),
            Expression::FunctionExpression(f) => Some(crate::bytecompiler::FunctionSpec::from(f)),
            Expression::ArrowFunction(a) => Some(crate::bytecompiler::FunctionSpec::from(a)),
            Expression::ObjectLiteral(o) => match o.properties().first()? {
                PropertyDefinition::MethodDefinition(m) => Some(crate::bytecompiler::FunctionSpec::from(m)),
                _ => None,
            },
            _ => None,
        }
    }
    let spec = spec(expression).ok_or_else(|| "not a function node".to_string())?;
    Ok(parts
        .compiler
        .clone()
        .name_scope(spec.name_scope.cloned())
        .compile(
            spec.parameters,
            spec.body,
            parts.variable_scope.clone(),
            parts.lexical_scope.clone(),
            spec.scopes,
            spec.contains_direct_eval,
            context.interner_mut(),
        ))
}

/// What differs between two compiled functions, if anything. Constants, bindings and handlers are compared by
/// value; a nested function is compared as far as it is compiled (two stubs: their flags, length, name and text;
/// their bodies are checked when they are called and resolve themselves).
fn code_difference(a: &CodeBlock, b: &CodeBlock) -> Option<&'static str> {
    use crate::vm::Constant;
    if a.bytecode.bytes != b.bytecode.bytes {
        return Some("bytecode");
    }
    if a.source_info.map().entries() != b.source_info.map().entries() {
        return Some("source-map");
    }
    if a.register_count != b.register_count {
        return Some("registers");
    }
    if a.constants.len() != b.constants.len() {
        return Some("constants");
    }
    for (x, y) in a.constants.iter().zip(b.constants.iter()) {
        let same = match (x, y) {
            (Constant::String(x), Constant::String(y)) => x == y,
            (Constant::BigInt(x), Constant::BigInt(y)) => x == y,
            // (scopes made by two analyses are two objects: compared by what they hold)
            (Constant::Scope(x), Constant::Scope(y)) => format!("{x:?}") == format!("{y:?}"),
            (Constant::Function(x), Constant::Function(y)) => {
                if let Some(what) = code_difference(x, y) {
                    return Some(what);
                }
                x.name() == y.name() && x.is_stub() == y.is_stub() && x.stub_text() == y.stub_text()
            }
            _ => false,
        };
        if !same {
            return Some("constants");
        }
    }
    // (`unique_scope_id` counts the scopes made so far: two analyses give different ids to the same scope)
    let binding_key = |l: &boa_ast::scope::BindingLocator| (l.name().clone(), l.scope(), l.binding_index());
    if a.bindings.len() != b.bindings.len()
        || a.bindings.iter().map(binding_key).ne(b.bindings.iter().map(binding_key))
    {
        return Some("bindings");
    }
    if a.handlers.len() != b.handlers.len() || format!("{:?}", a.handlers) != format!("{:?}", b.handlers) {
        return Some("handlers");
    }
    if a.flags.get().bits() != b.flags.get().bits() {
        return Some("flags");
    }
    if a.length != b.length {
        return Some("length");
    }
    None
}

fn log_line(line: &str) {
    use std::io::Write;
    if let Some(path) = std::env::var_os("HIWAVE_LAZY_LOG")
        && let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path)
    {
        drop(writeln!(f, "{line}"));
    }
}

impl CodeBlock {
    /// Whether this is a stub (a function not yet compiled).
    fn is_stub(&self) -> bool {
        self.lazy.is_some()
    }

    /// The source text of a stub's function.
    fn stub_text(&self) -> Option<Vec<u16>> {
        let lazy = self.lazy.as_ref()?;
        lazy.parts.compiler.spanned_source_text.to_code_points().map(<[u16]>::to_vec)
    }

    /// The code to run for this block: itself, or for a stub the function compiled at its first call.
    pub(crate) fn resolved(
        this: Gc<CodeBlock>,
        context: &mut crate::Context,
    ) -> crate::JsResult<Gc<CodeBlock>> {
        // Not a stub (nearly always): the code block itself, moved.
        let Some(lazy) = this.lazy.clone() else {
            return Ok(this);
        };
        if let Some(code) = &*lazy.resolved.borrow() {
            return Ok(code.clone());
        }
        let p = &lazy.parts;
        let _detail = crate::vm::ErrorDetailScope::enter(this.error_detail());
        let code = if let Some((parameters, body)) = &p.tree {
            // `Verify`: what runs is the tree's compilation; the text's is compared with it.
            let code = p.compiler.clone().compile(
                parameters,
                body,
                p.variable_scope.clone(),
                p.lexical_scope.clone(),
                &p.scopes,
                p.contains_direct_eval,
                context.interner_mut(),
            );
            match compile_from_text(p, context) {
                Ok(other) => match code_difference(&code, &other) {
                    None => count(|c| c.matched += 1),
                    Some(what) => {
                        count(|c| c.mismatched += 1);
                        let text = p
                            .compiler
                            .spanned_source_text
                            .to_code_points()
                            .map(String::from_utf16_lossy)
                            .unwrap_or_default();
                        log_line(&format!(
                            "MISMATCH {what} {:?} bytes {} vs {}: {}",
                            p.shape,
                            code.bytecode.bytes.len(),
                            other.bytecode.bytes.len(),
                            text.chars().take(120).collect::<String>().replace('\n', " ")
                        ));
                    }
                },
                Err(why) => {
                    count(|c| c.failed += 1);
                    log_line(&format!("FAIL {:?} {why}", p.shape));
                }
            }
            code
        } else {
            match compile_from_text(p, context) {
                Ok(code) => code,
                Err(why) => {
                    count(|c| c.failed += 1);
                    log_line(&format!(
                        "FAIL {:?} {why}: {}",
                        p.shape,
                        p.compiler
                            .spanned_source_text
                            .to_code_points()
                            .map(String::from_utf16_lossy)
                            .unwrap_or_default()
                            .chars()
                            .take(120)
                            .collect::<String>()
                            .replace('\n', " ")
                    ));
                    return Err(crate::JsNativeError::syntax()
                        .with_message(format!("could not compile the function from its source text: {why}"))
                        .into());
                }
            }
        };
        count(|c| c.resolved += 1);
        *lazy.resolved.borrow_mut() = Some(code.clone());
        Ok(code)
    }
}
