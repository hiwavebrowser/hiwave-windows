//! For statement parsing.
//!
//! More information:
//!  - [MDN documentation][mdn]
//!  - [ECMAScript specification][spec]
//!
//! [mdn]: https://developer.mozilla.org/en-US/docs/Web/JavaScript/Reference/Statements/for
//! [spec]: https://tc39.es/ecma262/#sec-for-statement

use crate::{
    Error,
    lexer::{Error as LexError, TokenKind},
    parser::{
        AllowAwait, AllowReturn, AllowYield, Cursor, OrAbrupt, ParseResult, TokenParser,
        expression::{AssignmentExpression, Expression},
        statement::{
            Statement,
            declaration::{LexicalDeclaration, allowed_token_after_let, using_starts_declaration},
            variable::VariableDeclarationList,
        },
    },
    source::ReadChar,
};
use ast::{
    declaration::Binding,
    operations::{bound_names, var_declared_names},
};
use boa_ast::{
    self as ast, Keyword, Position, Punctuator, Spanned,
    statement::{
        ForInLoop, ForLoop, ForOfLoop,
        iteration::{ForLoopInitializer, IterableLoopInitializer},
    },
};
use boa_interner::{Interner, Sym};
use rustc_hash::FxHashSet;

/// For statement parsing
///
/// More information:
///  - [MDN documentation][mdn]
///  - [ECMAScript specification][spec]
///
/// [mdn]: https://developer.mozilla.org/en-US/docs/Web/JavaScript/Reference/Statements/for
/// [spec]: https://tc39.es/ecma262/#sec-for-statement
#[derive(Debug, Clone, Copy)]
pub(in crate::parser::statement) struct ForStatement {
    allow_yield: AllowYield,
    allow_await: AllowAwait,
    allow_return: AllowReturn,
}

impl ForStatement {
    /// Creates a new `ForStatement` parser.
    pub(in crate::parser::statement) fn new<Y, A, R>(
        allow_yield: Y,
        allow_await: A,
        allow_return: R,
    ) -> Self
    where
        Y: Into<AllowYield>,
        A: Into<AllowAwait>,
        R: Into<AllowReturn>,
    {
        Self {
            allow_yield: allow_yield.into(),
            allow_await: allow_await.into(),
            allow_return: allow_return.into(),
        }
    }
}

impl<R> TokenParser<R> for ForStatement
where
    R: ReadChar,
{
    type Output = ast::Statement;

    fn parse(self, cursor: &mut Cursor<R>, interner: &mut Interner) -> ParseResult<Self::Output> {
        cursor.expect((Keyword::For, false), "for statement", interner)?;

        let mut r#await = false;

        let next = cursor.next(interner).or_abrupt()?;
        let init_position = match next.kind() {
            TokenKind::Punctuator(Punctuator::OpenParen) => next.span().end(),
            TokenKind::Keyword((Keyword::Await, _)) if !self.allow_await.0 => {
                return Err(Error::unexpected(
                    next.to_string(interner),
                    next.span(),
                    "for await...of is only valid in async functions or async generators",
                ));
            }
            TokenKind::Keyword((Keyword::Await, _)) => {
                r#await = true;
                cursor
                    .expect(Punctuator::OpenParen, "for await...of", interner)?
                    .span()
                    .end()
            }
            _ => {
                return Err(Error::unexpected(
                    next.to_string(interner),
                    next.span(),
                    "for statement",
                ));
            }
        };

        let mut init_is_async_of = false;
        let init = match cursor.peek(0, interner).or_abrupt()?.kind().clone() {
            TokenKind::Keyword((Keyword::Var, _)) => {
                cursor.advance(interner);
                Some(
                    VariableDeclarationList::new(false, self.allow_yield, self.allow_await)
                        .parse(cursor, interner)?
                        .into(),
                )
            }
            TokenKind::Keyword((Keyword::Let, false))
                if allowed_token_after_let(cursor.peek(1, interner)?) =>
            {
                Some(
                    LexicalDeclaration::new(false, self.allow_yield, self.allow_await, true)
                        .parse(cursor, interner)?
                        .into(),
                )
            }
            TokenKind::Keyword((Keyword::Const, _)) => Some(
                LexicalDeclaration::new(false, self.allow_yield, self.allow_await, true)
                    .parse(cursor, interner)?
                    .into(),
            ),
            // HIWAVE PATCH (using-runtime): `for (using x = ...)` is a declaration only
            // when the next token is a BindingIdentifier on the same line. `for (using of`
            // stays an identifier unless `of` is the binding name of a classic for head.
            // `await using` in a for head stays a SyntaxError until async disposal exists.
            TokenKind::Keyword((Keyword::Using, false))
                if using_for_head_is_declaration(cursor, interner)? =>
            {
                Some(
                    LexicalDeclaration::new(false, self.allow_yield, self.allow_await, true)
                        .parse(cursor, interner)?
                        .into(),
                )
            }
            TokenKind::Keyword((Keyword::Await, false))
                if self.allow_await.0
                    && await_using_for_head_is_declaration(cursor, interner)? =>
            {
                return Err(Error::lex(LexError::Syntax(
                    "await using declarations are not allowed in a for-loop head".into(),
                    cursor.peek(0, interner).or_abrupt()?.span().start(),
                )));
            }
            TokenKind::Keyword((Keyword::Async, false)) if !r#await => {
                if matches!(
                    cursor.peek(1, interner).or_abrupt()?.kind(),
                    TokenKind::Keyword((Keyword::Of, false))
                ) {
                    init_is_async_of = true;
                }

                Some(
                    Expression::new(false, self.allow_yield, self.allow_await)
                        .parse(cursor, interner)?
                        .into(),
                )
            }
            TokenKind::Punctuator(Punctuator::Semicolon) => None,
            _ => Some(
                Expression::new(false, self.allow_yield, self.allow_await)
                    .parse(cursor, interner)?
                    .into(),
            ),
        };

        let token = cursor.peek(0, interner).or_abrupt()?;
        let position = token.span().start();
        let init = match (init, token.kind()) {
            (Some(_), TokenKind::Keyword((Keyword::In | Keyword::Of, true))) => {
                return Err(Error::general(
                    "Keyword must not contain escaped characters",
                    position,
                ));
            }
            (Some(_), TokenKind::Keyword((Keyword::In, false))) if r#await => {
                return Err(Error::general(
                    "`await` can only be used in a `for await .. of` loop",
                    position,
                ));
            }
            (Some(init), TokenKind::Keyword((kw @ (Keyword::In | Keyword::Of), false))) => {
                if kw == &Keyword::Of
                    && let ForLoopInitializer::Expression(ast::Expression::Identifier(ident)) = init
                    && ident.sym() == Sym::LET
                {
                    return Err(Error::general(
                        "'let' cannot be used as the iterable in a for-of loop",
                        position,
                    ));
                }

                if init_is_async_of
                    && let ForLoopInitializer::Expression(ast::Expression::Identifier(ident)) = init
                    && ident.sym() == Sym::ASYNC
                {
                    return Err(Error::lex(LexError::Syntax(
                        "invalid left-hand side expression 'async' of a for-of loop".into(),
                        init_position,
                    )));
                }

                let in_loop = kw == &Keyword::In;
                let init = initializer_to_iterable_loop_initializer(
                    init,
                    position,
                    cursor.strict(),
                    in_loop,
                )?;

                cursor.advance(interner);
                let expr = if in_loop {
                    Expression::new(true, self.allow_yield, self.allow_await)
                        .parse(cursor, interner)?
                } else {
                    AssignmentExpression::new(true, self.allow_yield, self.allow_await)
                        .parse(cursor, interner)?
                };

                cursor.expect(Punctuator::CloseParen, "for in/of statement", interner)?;

                let position = cursor.peek(0, interner).or_abrupt()?.span().start();

                let body = Statement::new(self.allow_yield, self.allow_await, self.allow_return)
                    .parse(cursor, interner)?;

                // Early Error: It is a Syntax Error if IsLabelledFunction(Statement) is true.
                if body.is_labelled_function() {
                    return Err(Error::wrong_labelled_function_declaration(position));
                }

                // Checks are only applicable to lexical bindings.
                if matches!(
                    &init,
                    IterableLoopInitializer::Const(_)
                        | IterableLoopInitializer::Let(_)
                        | IterableLoopInitializer::Using(_)
                        | IterableLoopInitializer::AwaitUsing(_)
                ) {
                    // It is a Syntax Error if the BoundNames of ForDeclaration contains "let".
                    // It is a Syntax Error if any element of the BoundNames of ForDeclaration also occurs in the VarDeclaredNames of Statement.
                    // It is a Syntax Error if the BoundNames of ForDeclaration contains any duplicate entries.
                    let vars = var_declared_names(&body);
                    let mut names = FxHashSet::default();
                    for name in bound_names(&init) {
                        if name == Sym::LET {
                            return Err(Error::general(
                                "Cannot use 'let' as a lexically bound name",
                                position,
                            ));
                        }
                        if vars.contains(&name) {
                            return Err(Error::general(
                                "For loop initializer declared in loop body",
                                position,
                            ));
                        }
                        if !names.insert(name) {
                            return Err(Error::general(
                                "For loop initializer cannot contain duplicate identifiers",
                                position,
                            ));
                        }
                    }
                }
                return Ok(if in_loop {
                    ForInLoop::new(init, expr, body).into()
                } else {
                    ForOfLoop::new(init, expr, body, r#await).into()
                });
            }
            (init, _) => init,
        };

        // HIWAVE PATCH (using-runtime): IsConstantDeclaration is true for const, using,
        // and await using, so a classic for head requires an initializer on each binding.
        if let Some(ForLoopInitializer::Lexical(initializer)) = &init {
            let declaration = initializer.declaration();
            let needs_initializer = matches!(
                declaration,
                ast::declaration::LexicalDeclaration::Const(_)
                    | ast::declaration::LexicalDeclaration::Using(_)
                    | ast::declaration::LexicalDeclaration::AwaitUsing(_)
            );
            if needs_initializer {
                for decl in declaration.variable_list().as_ref() {
                    if decl.init().is_none() {
                        let message = match declaration {
                            ast::declaration::LexicalDeclaration::Const(_) => {
                                "Expected initializer for const declaration"
                            }
                            _ => "Expected initializer for using declaration",
                        };
                        return Err(Error::general(message, position));
                    }
                }
            }
        }

        // HIWAVE PATCH (using-runtime): reject `await using` in a classic for head.
        if let Some(ForLoopInitializer::Lexical(initializer)) = &init
            && matches!(
                initializer.declaration(),
                ast::declaration::LexicalDeclaration::AwaitUsing(_)
            )
        {
            return Err(Error::lex(LexError::Syntax(
                "await using declarations are not allowed in a for-loop head".into(),
                position,
            )));
        }

        cursor.expect(Punctuator::Semicolon, "for statement", interner)?;

        let cond = if cursor.next_if(Punctuator::Semicolon, interner)?.is_some() {
            None
        } else {
            let step = Expression::new(true, self.allow_yield, self.allow_await)
                .parse(cursor, interner)?;
            cursor.expect(Punctuator::Semicolon, "for statement", interner)?;
            Some(step)
        };

        let step = if cursor.next_if(Punctuator::CloseParen, interner)?.is_some() {
            None
        } else {
            let step = Expression::new(true, self.allow_yield, self.allow_await)
                .parse(cursor, interner)?;
            cursor.expect(
                TokenKind::Punctuator(Punctuator::CloseParen),
                "for statement",
                interner,
            )?;
            Some(step)
        };

        let position = cursor.peek(0, interner).or_abrupt()?.span().start();

        let body = Statement::new(self.allow_yield, self.allow_await, self.allow_return)
            .parse(cursor, interner)?;

        // Early Error: It is a Syntax Error if IsLabelledFunction(Statement) is true.
        if body.is_labelled_function() {
            return Err(Error::wrong_labelled_function_declaration(position));
        }

        // Early Error: It is a Syntax Error if any element of the BoundNames of
        // LexicalDeclaration also occurs in the VarDeclaredNames of Statement.
        // Note: only applies to lexical bindings.
        if let Some(ForLoopInitializer::Lexical(initializer)) = &init {
            let vars = var_declared_names(&body);
            for name in bound_names(initializer.declaration()) {
                if vars.contains(&name) {
                    return Err(Error::general(
                        "For loop initializer declared in loop body",
                        position,
                    ));
                }
            }
        }

        Ok(ForLoop::new(init, cond, step, body).into())
    }
}

fn initializer_to_iterable_loop_initializer(
    initializer: ForLoopInitializer,
    position: Position,
    strict: bool,
    in_loop: bool,
) -> ParseResult<IterableLoopInitializer> {
    let loop_type = if in_loop { "for-in" } else { "for-of" };
    match initializer {
        ForLoopInitializer::Expression(mut expr) => {
            while let ast::Expression::Parenthesized(p) = expr {
                expr = p.expression().clone();
            }
            match expr {
                ast::Expression::Identifier(ident)
                    if strict && [Sym::EVAL, Sym::ARGUMENTS].contains(&ident.sym()) =>
                {
                    Err(Error::lex(LexError::Syntax(
                        "cannot use `eval` or `arguments` as iterable loop variable in strict code"
                            .into(),
                        position,
                    )))
                }
                ast::Expression::Identifier(ident) => {
                    Ok(IterableLoopInitializer::Identifier(ident))
                }
                ast::Expression::ArrayLiteral(array) => array
                    .to_pattern(strict)
                    .ok_or_else(|| {
                        Error::general(
                            "invalid array destructuring pattern in iterable loop initializer",
                            position,
                        )
                    })
                    .map(|arr| IterableLoopInitializer::Pattern(arr.into())),
                ast::Expression::ObjectLiteral(object) => object
                    .to_pattern(strict)
                    .ok_or_else(|| {
                        Error::general(
                            "invalid object destructuring pattern in iterable loop initializer",
                            position,
                        )
                    })
                    .map(|obj| IterableLoopInitializer::Pattern(obj.into())),
                ast::Expression::PropertyAccess(access) => {
                    Ok(IterableLoopInitializer::Access(access))
                }
                _ => Err(Error::lex(LexError::Syntax(
                    "invalid variable for iterable loop".into(),
                    position,
                ))),
            }
        }
        ForLoopInitializer::Lexical(initializer) => {
            match initializer.declaration().variable_list().as_ref() {
                [decl] => {
                    if decl.init().is_some() {
                        return Err(Error::lex(LexError::Syntax(
                        format!("a lexical declaration in the head of a {loop_type} loop can't have an initializer")
                            .into(),
                        position,
                    )));
                    }
                    // HIWAVE PATCH (using-runtime): `using` is a for-of head, not a for-in head.
                    // `await using` stays rejected in every for head until async disposal exists.
                    if matches!(
                        initializer.declaration(),
                        ast::declaration::LexicalDeclaration::AwaitUsing(_)
                    ) {
                        return Err(Error::lex(LexError::Syntax(
                            "await using declarations are not allowed in a for-loop head".into(),
                            position,
                        )));
                    }
                    if in_loop
                        && matches!(
                            initializer.declaration(),
                            ast::declaration::LexicalDeclaration::Using(_)
                        )
                    {
                        return Err(Error::lex(LexError::Syntax(
                            "using declarations are not allowed in a for-in loop".into(),
                            position,
                        )));
                    }
                    Ok(match initializer.declaration() {
                        ast::declaration::LexicalDeclaration::Const(_) => {
                            IterableLoopInitializer::Const(decl.binding().clone())
                        }
                        ast::declaration::LexicalDeclaration::Let(_) => {
                            IterableLoopInitializer::Let(decl.binding().clone())
                        }
                        ast::declaration::LexicalDeclaration::Using(_) => {
                            IterableLoopInitializer::Using(decl.binding().clone())
                        }
                        ast::declaration::LexicalDeclaration::AwaitUsing(_) => {
                            IterableLoopInitializer::AwaitUsing(decl.binding().clone())
                        }
                    })
                }
                _ => Err(Error::lex(LexError::Syntax(
                    format!("only one variable can be declared in the head of a {loop_type} loop")
                        .into(),
                    position,
                ))),
            }
        }
        ForLoopInitializer::Var(decl) => match decl.0.as_ref() {
            [declaration] => {
                // https://tc39.es/ecma262/#sec-initializers-in-forin-statement-heads
                let is_pattern = matches!(declaration.binding(), Binding::Pattern(_));
                if declaration.init().is_some()
                    && (cfg!(not(feature = "annex-b")) || strict || !in_loop || is_pattern)
                {
                    return Err(Error::lex(LexError::Syntax(
                        format!(
                            "{}a {} declaration in the head of a {loop_type} loop \
                            cannot have an initializer",
                            if strict { "in strict mode, " } else { "" },
                            if is_pattern {
                                "binding pattern"
                            } else {
                                "binding declaration"
                            }
                        )
                        .into(),
                        position,
                    )));
                }
                Ok(IterableLoopInitializer::Var(declaration.clone()))
            }
            _ => Err(Error::lex(LexError::Syntax(
                format!("only one variable can be declared in the head of a {loop_type} loop")
                    .into(),
                position,
            ))),
        },
    }
}

/// Whether `using` in a for head starts a declaration.
///
/// HIWAVE PATCH (using-runtime): `for (using of iterable)` keeps `using`
/// as an identifier. `for (using of = value; ; )` is a classic for loop whose
/// binding name is `of`.
fn using_for_head_is_declaration<R>(
    cursor: &mut Cursor<R>,
    interner: &mut Interner,
) -> ParseResult<bool>
where
    R: ReadChar,
{
    if !using_starts_declaration(cursor, interner)? {
        return Ok(false);
    }
    // `cursor.peek` skips line terminators, and `using_starts_declaration`
    // has already ruled out a line terminator after `using`. The token after
    // `using` is therefore peek(1), and the token after that is peek(2).
    if !matches!(
        cursor.peek(1, interner)?.map(|token| token.kind()),
        Some(TokenKind::Keyword((Keyword::Of, false)))
    ) {
        return Ok(true);
    }
    Ok(matches!(
        cursor.peek(2, interner)?.map(|token| token.kind()),
        Some(TokenKind::Punctuator(
            Punctuator::Assign | Punctuator::Comma
        ))
    ))
}

/// Whether `await using` in a for head starts an await-using declaration.
///
/// HIWAVE PATCH (using-runtime): `[no LineTerminator here]` between `await`
/// and `using`, then the same binding lookahead as `using`. Expression forms
/// such as `for (await using; false; )` stay identifiers.
fn await_using_for_head_is_declaration<R>(
    cursor: &mut Cursor<R>,
    interner: &mut Interner,
) -> ParseResult<bool>
where
    R: ReadChar,
{
    let skip_using = if cursor
        .peek_is_line_terminator(0, interner)?
        .unwrap_or(false)
    {
        2
    } else {
        1
    };
    if cursor
        .peek_is_line_terminator(skip_using, interner)?
        .unwrap_or(true)
    {
        return Ok(false);
    }
    if !matches!(
        cursor
            .peek_no_skip_line_term(skip_using, interner)?
            .map(|token| token.kind()),
        Some(TokenKind::Keyword((Keyword::Using, false)))
    ) {
        return Ok(false);
    }
    let skip_after_using = skip_using + 1;
    if cursor
        .peek_is_line_terminator(skip_after_using, interner)?
        .unwrap_or(true)
    {
        return Ok(false);
    }
    let after_using = cursor.peek_no_skip_line_term(skip_after_using, interner)?;
    let starts_binding = match after_using.map(|token| token.kind()) {
        Some(TokenKind::IdentifierName(_)) => true,
        Some(TokenKind::Keyword((kw, _))) => !kw.to_sym().is_reserved_identifier(),
        _ => false,
    };
    if !starts_binding {
        return Ok(false);
    }
    if !matches!(
        after_using.map(|token| token.kind()),
        Some(TokenKind::Keyword((Keyword::Of, false)))
    ) {
        return Ok(true);
    }
    Ok(matches!(
        cursor
            .peek_no_skip_line_term(skip_after_using + 1, interner)?
            .map(|token| token.kind()),
        Some(TokenKind::Punctuator(
            Punctuator::Assign | Punctuator::Comma
        ))
    ))
}
