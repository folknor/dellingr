use super::super::ast::{
    ArithChain, ArithLink, CallSuffix, CompareChain, CompareLink, Expr, ExprKind, MethodSuffix,
    Place, PlaceKind, Suffix, Suffixed,
};
use super::GlobalRef;
use super::Literal;
use super::Origin;
use super::ParsedList;
use super::Parser;
use super::Result;
use super::SyntaxError;
use super::TokenKind;
use super::Variable;
use crate::instr::{ArithOp, CompareOp};
use crate::limits::{MAX_EXPRESSIONS, SYNTAX_SUFFIX_COST};

/// A parsed prefix expression: a variable or parenthesized expression and
/// the field, index, call and method suffixes applied to it.
pub(super) struct Prefix {
    base: PrefixBase,
    suffixes: Vec<Suffix>,
}

enum PrefixBase {
    /// A name, resolved and stamped where it was read, with its occurrence
    /// record when it names a global.
    Var(Variable, Origin, Option<GlobalRef>),
    /// A parenthesized expression.
    Paren(Expr),
}

impl Prefix {
    /// Whether the prefix ends in a call or method call.
    pub(super) fn is_call(&self) -> bool {
        matches!(
            self.suffixes.last(),
            Some(Suffix::Call(_) | Suffix::Method(_))
        )
    }

    /// The prefix's value.
    pub(super) fn into_expr(self) -> Expr {
        let base = match self.base {
            PrefixBase::Var(variable, origin, _) => variable_read(variable, origin),
            PrefixBase::Paren(expr) => expr,
        };
        if self.suffixes.is_empty() {
            base
        } else {
            let origin = base.origin;
            let suffixed = Suffixed {
                base,
                suffixes: self.suffixes,
            };
            Expr::new(origin, ExprKind::Suffixed(Box::new(suffixed)))
        }
    }

    /// The prefix as an assignment target, or `None` when it names no
    /// variable or field (a call or a parenthesized expression). The second
    /// value is the occurrence record of a bare global target, which the
    /// caller marks as a write; a field or index target's root stays a read.
    pub(super) fn into_place(mut self) -> Option<(Place, Option<GlobalRef>)> {
        match self.suffixes.pop() {
            None => match self.base {
                PrefixBase::Var(variable, origin, global) => {
                    Some((variable.into_place(origin), global))
                }
                PrefixBase::Paren(_) => None,
            },
            Some(Suffix::Field { name, origin }) => Some((
                Place {
                    kind: PlaceKind::Field {
                        object: self.into_expr(),
                        name,
                    },
                    origin,
                },
                None,
            )),
            Some(Suffix::Index { key, origin }) => Some((
                Place {
                    kind: PlaceKind::Index {
                        object: self.into_expr(),
                        key,
                    },
                    origin,
                },
                None,
            )),
            Some(Suffix::Call(_) | Suffix::Method(_)) => None,
        }
    }
}

impl Variable {
    pub(super) fn into_place(self, origin: Origin) -> Place {
        let kind = match self {
            Self::Local { reg, .. } => PlaceKind::Local(reg),
            Self::Upval(index) => PlaceKind::Upval(index),
            Self::Global(name) => PlaceKind::Global(name),
            Self::Builtin(builtin) => PlaceKind::Builtin(builtin),
        };
        Place { kind, origin }
    }
}

/// The read of a resolved variable stamped with `origin`.
pub(super) fn variable_read(variable: Variable, origin: Origin) -> Expr {
    let kind = match variable {
        Variable::Local { reg, id } => ExprKind::Local { reg, id },
        Variable::Upval(index) => ExprKind::Upval(index),
        Variable::Global(name) => ExprKind::Global { name },
        Variable::Builtin(builtin) => ExprKind::Builtin(builtin),
    };
    Expr::new(origin, kind)
}

impl Parser<'_> {
    /// Parses a comma-separated list of expressions. Trailing and leading
    /// commas are not allowed.
    pub(super) fn parse_explist(&mut self) -> Result<Vec<Expr>> {
        // An explist has to have at least one expression.
        let mut exprs = vec![self.parse_expr()?];
        while let Some(token) = self.input.try_pop(TokenKind::Comma)? {
            if exprs.len() == usize::from(MAX_EXPRESSIONS) {
                return Err(self.error_at(SyntaxError::TooManyExpressions, token.start));
            }
            exprs.push(self.parse_expr()?);
        }
        Ok(exprs)
    }

    /// Parses a single expression.
    pub(super) fn parse_expr(&mut self) -> Result<Expr> {
        self.with_syntax_level(1, Self::parse_or)
    }

    /// Parses an `or` expression. Precedence 8.
    fn parse_or(&mut self) -> Result<Expr> {
        let first = self.parse_and()?;
        if !self.input.check_type(TokenKind::Or)? {
            return Ok(first);
        }
        let origin = first.origin;
        let mut operands = vec![first];
        while self.input.try_pop(TokenKind::Or)?.is_some() {
            operands.push(self.parse_and()?);
        }
        Ok(Expr::new(origin, ExprKind::Or(operands)))
    }

    /// Parses `and` expression. Precedence 7.
    fn parse_and(&mut self) -> Result<Expr> {
        let first = self.parse_comparison()?;
        if !self.input.check_type(TokenKind::And)? {
            return Ok(first);
        }
        let origin = first.origin;
        let mut operands = vec![first];
        while self.input.try_pop(TokenKind::And)?.is_some() {
            operands.push(self.parse_comparison()?);
        }
        Ok(Expr::new(origin, ExprKind::And(operands)))
    }

    /// Parses a comparison expression. Precedence 6.
    ///
    /// `==`, `~=`, `<`, `<=`, `>`, `>=`
    fn parse_comparison(&mut self) -> Result<Expr> {
        let first = self.parse_concat()?;
        let mut rest = Vec::new();
        loop {
            let op = match self.input.peek_type()? {
                TokenKind::Less => CompareOp::Lt,
                TokenKind::LessEqual => CompareOp::Le,
                TokenKind::Greater => CompareOp::Gt,
                TokenKind::GreaterEqual => CompareOp::Ge,
                TokenKind::Equal => CompareOp::Eq,
                TokenKind::NotEqual => CompareOp::Ne,
                _ => break,
            };
            let origin = self.input.next()?.origin();
            let rhs = self.parse_concat()?;
            rest.push(CompareLink { op, rhs, origin });
        }
        if rest.is_empty() {
            Ok(first)
        } else {
            let origin = first.origin;
            let chain = CompareChain { first, rest };
            Ok(Expr::new(origin, ExprKind::Compare(Box::new(chain))))
        }
    }

    /// Parses a string concatenation expression (`..`). Precedence 5.
    /// A chained `..` is one concatenation of all its operands rather than
    /// two-operand concatenations with intermediate strings between them.
    fn parse_concat(&mut self) -> Result<Expr> {
        let first = self.parse_addition()?;
        let Some(token) = self.input.try_pop(TokenKind::DotDot)? else {
            return Ok(first);
        };
        // A flattened chain reports its first operator, as Lua does when it
        // merges the right-associative concatenation instructions.
        let origin = token.origin();
        let mut operands = ParsedList::<_, { MAX_EXPRESSIONS as usize }>::new();
        operands.push(first);
        operands.push(self.parse_addition()?);
        while self.input.try_pop(TokenKind::DotDot)?.is_some() {
            operands.push(self.parse_addition()?);
        }
        if operands.count > usize::from(MAX_EXPRESSIONS) {
            return Err(self.error_here(SyntaxError::TooManyExpressions));
        }
        Ok(Expr::new(
            origin,
            ExprKind::Concat {
                operands: operands.items,
            },
        ))
    }

    /// Parses an addition expression (`+`, `-`). Precedence 4.
    fn parse_addition(&mut self) -> Result<Expr> {
        let mut chain = ChainBuilder::new(self.parse_multiplication()?);
        loop {
            let op = match self.input.peek_type()? {
                TokenKind::Plus => ArithOp::Add,
                TokenKind::Minus => ArithOp::Sub,
                _ => break,
            };
            let origin = self.input.next()?.origin();
            let rhs = self.parse_multiplication()?;
            chain.push(op, rhs, origin);
        }
        Ok(chain.finish())
    }

    /// Parses a multiplication expression (`*`, `/`, `%`). Precedence 3.
    fn parse_multiplication(&mut self) -> Result<Expr> {
        let mut chain = ChainBuilder::new(self.parse_unary()?);
        loop {
            let op = match self.input.peek_type()? {
                TokenKind::Star => ArithOp::Mul,
                TokenKind::Slash => ArithOp::Div,
                TokenKind::Mod => ArithOp::Mod,
                _ => break,
            };
            let origin = self.input.next()?.origin();
            let rhs = self.parse_unary()?;
            chain.push(op, rhs, origin);
        }
        Ok(chain.finish())
    }

    /// Parses a unary expression (`not`, `#`, `-`). Precedence 2.
    fn parse_unary(&mut self) -> Result<Expr> {
        self.with_syntax_level(1, Self::parse_unary_inner)
    }

    fn parse_unary_inner(&mut self) -> Result<Expr> {
        let token_type = self.input.peek_type()?;
        if !matches!(
            token_type,
            TokenKind::Not | TokenKind::Hash | TokenKind::Minus
        ) {
            return self.parse_pow();
        }
        let origin = self.input.next()?.origin();
        let operand = Box::new(self.parse_unary()?);
        let kind = match token_type {
            TokenKind::Not => ExprKind::Not { operand },
            TokenKind::Hash => ExprKind::Len { operand },
            // Never constant-folded, a literal operand included: `-5` is a
            // negation of `5` and charges `Negate` like `-k` does, since the
            // same operation costs the same however it is spelled
            // (docs/budget.md, "The event schedule").
            _ => ExprKind::Neg { operand },
        };
        Ok(Expr::new(origin, kind))
    }

    /// Parse an exponentiation expression (`^`). Right-associative, Precedence 1.
    fn parse_pow(&mut self) -> Result<Expr> {
        let base = self.parse_primary()?;
        if let Some(token) = self.input.try_pop(TokenKind::Caret)? {
            let exponent = self.parse_unary()?;
            // No operator is constant-folded (see `parse_unary`).
            let kind = ExprKind::Pow {
                base: Box::new(base),
                exponent: Box::new(exponent),
            };
            return Ok(Expr::new(token.origin(), kind));
        }
        Ok(base)
    }

    /// Parses a 'primary' expression. See `parse_prefix_exp` and `parse_expr_base` for details.
    fn parse_primary(&mut self) -> Result<Expr> {
        match self.input.peek_type()? {
            TokenKind::Identifier | TokenKind::LParen => Ok(self.parse_prefix_exp()?.into_expr()),
            _ => self.parse_expr_base(),
        }
    }

    /// Parses a `prefix expression`. Prefix expressions are the expressions
    /// which can appear on the left side of a function call, table index, or
    /// field access.
    pub(super) fn parse_prefix_exp(&mut self) -> Result<Prefix> {
        let tok = self.input.next()?;
        let base = match tok.typ {
            TokenKind::Identifier => {
                let text = self.get_text(tok)?;
                self.reject_environment_name(text, tok.start)?;
                let (variable, global) = self.resolve_identifier(text, tok.start)?;
                PrefixBase::Var(variable, self.input.last_origin(), global)
            }
            TokenKind::LParen => {
                let inner = self.parse_expr()?;
                self.expect(TokenKind::RParen)?;
                if inner.is_multi() {
                    PrefixBase::Paren(Expr::new(tok.origin(), ExprKind::Paren(Box::new(inner))))
                } else {
                    PrefixBase::Paren(inner)
                }
            }
            _ => {
                return Err(self.err_near(tok, |found| SyntaxError::UnexpectedSymbol { found }));
            }
        };
        let mut prefix = Prefix {
            base,
            suffixes: Vec::new(),
        };
        self.parse_prefix_extension(&mut prefix)?;
        Ok(prefix)
    }

    /// Parses every extension of a prefix expression: field accesses, table
    /// indexes, and function/method calls, in a loop like reference Lua's
    /// `suffixedexp`. A suffix chain is flat, so its length adds no syntax
    /// depth. Parsing the contents of an index or call charges a level while
    /// those contents are active, in addition to their expression levels.
    fn parse_prefix_extension(&mut self, prefix: &mut Prefix) -> Result<()> {
        loop {
            // These suffixes retain this loop and the suffix parser while
            // descending into expressions. Keep their previous depth charge:
            // without it, nested calls and indexes allow more native frames
            // per syntax-budget tick than parenthesized expressions do. The
            // charge size and its reason live on SYNTAX_SUFFIX_COST.
            let nested = matches!(
                self.input.peek_type()?,
                TokenKind::LSquare | TokenKind::LParen | TokenKind::LCurly | TokenKind::Colon
            );
            let result = if nested {
                self.with_syntax_level(SYNTAX_SUFFIX_COST, Self::parse_prefix_suffix)
            } else {
                self.parse_prefix_suffix()
            };
            match result? {
                Some(suffix) => prefix.suffixes.push(suffix),
                None => break,
            }
        }
        Ok(())
    }

    /// Parses one suffix, or returns `None` (consuming nothing) when the next
    /// token does not start a suffix. Each suffix is stamped where the
    /// emitting parser read it: a field or index at its last token, a call
    /// at the line its arguments open on, a method lookup at its name.
    fn parse_prefix_suffix(&mut self) -> Result<Option<Suffix>> {
        let suffix = match self.input.peek_type()? {
            TokenKind::Dot => {
                self.input.next()?;
                let field_name = self.expect_identifier()?;
                let name = self.find_or_add_string(field_name)?;
                Suffix::Field {
                    name,
                    origin: self.input.last_origin(),
                }
            }
            TokenKind::LSquare => {
                self.input.next()?;
                let key = self.parse_expr()?;
                self.expect(TokenKind::RSquare)?;
                let origin = self.input.last_origin();
                // `t["k"]` is `t.k`: a string literal key takes the field
                // path and its lookup cache. Both spellings resolve through
                // the same route (docs/limits.md), so only speed differs.
                match key.kind {
                    ExprKind::Str(name) => Suffix::Field { name, origin },
                    _ => Suffix::Index { key, origin },
                }
            }
            TokenKind::LParen | TokenKind::LiteralString | TokenKind::LCurly => {
                let origin = self.input.peek()?.origin();
                let args = self.parse_call_args()?;
                self.check_call_width(&args, 0)?;
                Suffix::Call(CallSuffix { args, origin })
            }
            TokenKind::Colon => {
                let origin = self.input.peek()?.origin();
                self.input.next()?; // consume ':'
                let method_name = self.expect_identifier()?;
                let name = self.find_or_add_string(method_name)?;
                let lookup_origin = self.input.last_origin();
                let args = self.parse_call_args()?;
                // The receiver is an implicit first argument.
                self.check_call_width(&args, 1)?;
                Suffix::Method(MethodSuffix {
                    name,
                    lookup_origin,
                    args,
                    origin,
                })
            }
            _ => return Ok(None),
        };
        Ok(Some(suffix))
    }

    /// A call's fixed argument count is checked when its argument list
    /// closes; an expandable final argument has no fixed width.
    fn check_call_width(&self, args: &[Expr], implicit: usize) -> Result<()> {
        if args.last().is_some_and(Expr::is_multi) {
            return Ok(());
        }
        self.checked_fixed_arg_count(args.len(), implicit)?;
        Ok(())
    }

    /// Parses a 'base' expression, after eliminating any operators. This can be:
    /// * A literal number
    /// * A literal string
    /// * A function definition
    /// * One of the keywords `nil`, `false` or `true
    /// * A table constructor
    fn parse_expr_base(&mut self) -> Result<Expr> {
        let (tok, literal) = self.input.next_with_literal()?;
        match literal {
            // The value comes from the lexer's one validating conversion.
            Some(Literal::Number(number)) => {
                let index = self.find_or_add_number(number)?;
                return Ok(Expr::new(tok.origin(), ExprKind::Num(index)));
            }
            Some(Literal::String(contents)) => return self.literal_string(contents),
            None => {}
        }
        Ok(match tok.typ {
            TokenKind::LiteralNumber | TokenKind::LiteralString => {
                return Err(self.literal_without_value(tok));
            }
            TokenKind::LCurly => self.parse_table(tok.origin())?,
            TokenKind::Function => {
                let nested = self.parse_fndef(None, false, tok.origin())?;
                Expr::new(tok.origin(), ExprKind::Function { nested })
            }
            TokenKind::Nil => Expr::new(tok.origin(), ExprKind::Nil),
            TokenKind::False => Expr::new(tok.origin(), ExprKind::False),
            TokenKind::True => Expr::new(tok.origin(), ExprKind::True),
            // A single dot can always become a fraction. Two dots can
            // only become an expression where `...` is legal.
            TokenKind::Dot | TokenKind::DotDot
                if (tok.typ == TokenKind::Dot || self.funcs.chunk.is_vararg)
                    && self.input.ends_source(tok) =>
            {
                return Err(self.err_near(tok, |found| SyntaxError::UnfinishedDots { found }));
            }
            TokenKind::DotDotDot => {
                if !self.funcs.chunk.is_vararg {
                    return Err(self.error_at(SyntaxError::VarargOutsideVarargFunction, tok.start));
                }
                Expr::new(tok.origin(), ExprKind::Vararg)
            }
            _ => {
                return Err(self.err_near(tok, |found| SyntaxError::UnexpectedSymbol { found }));
            }
        })
    }
}

/// A same-precedence arithmetic chain under construction. Nothing folds:
/// literal operands stay runtime operations, charged like any other.
struct ChainBuilder {
    first: Expr,
    rest: Vec<ArithLink>,
}

impl ChainBuilder {
    fn new(first: Expr) -> Self {
        Self {
            first,
            rest: Vec::new(),
        }
    }

    fn push(&mut self, op: ArithOp, rhs: Expr, origin: Origin) {
        self.rest.push(ArithLink { op, rhs, origin });
    }

    fn finish(self) -> Expr {
        if self.rest.is_empty() {
            self.first
        } else {
            let origin = self.first.origin;
            let chain = ArithChain {
                first: self.first,
                rest: self.rest,
            };
            Expr::new(origin, ExprKind::Arith(Box::new(chain)))
        }
    }
}
