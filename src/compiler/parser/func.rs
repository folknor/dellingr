use std::sync::Arc;

use super::super::ast::{Expr, ExprKind, Place, PlaceKind, Stmt, Suffix, Suffixed};
use super::Names;
use super::Origin;
use super::Parser;
use super::Result;
use super::SyntaxError;
use super::TokenKind;
use super::expr::variable_read;
use crate::limits::{MAX_CHUNK_NESTING, MAX_NESTED};

impl<'a> Parser<'a> {
    /// Parses a function declaration, which is any statement that starts with
    /// the keyword `function`.
    pub(super) fn parse_fndecl(&mut self) -> Result<Stmt> {
        let origin = self.input.next()?.origin(); // 'function' keyword
        let (target, full_name, method) = self.parse_fndecl_target()?;
        let nested = self.parse_fndef(Some(full_name), method, origin)?;
        Ok(Stmt::Function {
            target,
            nested,
            origin,
        })
    }

    /// Resolve and stamp the target before parsing the body. Only a bare
    /// name is a variable write. In a dotted or method declaration the
    /// base is read and the final field is written.
    fn parse_fndecl_target(&mut self) -> Result<(Place, String, bool)> {
        let start = self.input.peek()?.start;
        let name = self.expect_variable_identifier()?;
        let mut separator = self.input.peek_type()?;
        let (variable, global) = self.resolve_identifier(name, start)?;
        let origin = self.input.last_origin();
        if !matches!(separator, TokenKind::Dot | TokenKind::Colon) {
            self.mark_global_write(global)?;
            let target = variable.into_place(origin);
            self.mark_written(&target);
            return Ok((target, name.to_string(), false));
        }

        let base = variable_read(variable, origin);
        let mut suffixes = Vec::new();
        let mut full_name = name.to_string();
        let (name, method) = loop {
            self.input.next()?;
            let method = separator == TokenKind::Colon;
            let field = self.expect_identifier()?;
            full_name.push(if method { ':' } else { '.' });
            full_name.push_str(field);
            let name = self.find_or_add_string(field)?;
            if method {
                break (name, true);
            }
            separator = self.input.peek_type()?;
            if !matches!(separator, TokenKind::Dot | TokenKind::Colon) {
                break (name, false);
            }
            // Preserve the declaration's intermediate read at the separator
            // that makes this field part of the receiver.
            suffixes.push(Suffix::Field {
                name,
                origin: self.input.peek()?.origin(),
            });
        };
        let object = if suffixes.is_empty() {
            base
        } else {
            Expr::new(
                base.origin,
                ExprKind::Suffixed(Box::new(Suffixed { base, suffixes })),
            )
        };
        let target = Place {
            kind: PlaceKind::Field { object, name },
            origin: self.input.last_origin(),
        };
        Ok((target, full_name, method))
    }

    /// Parses the parameters in a function definition.
    /// Returns (params, is_vararg).
    fn parse_params(&mut self, method: bool) -> Result<(Names<'a>, bool)> {
        let lparen_tok = self.input.next()?;
        match lparen_tok.typ {
            TokenKind::LParen => (),
            _ => return Err(self.err_unexpected(lparen_tok, TokenKind::LParen)),
        }
        let mut args = Names::new();
        if method {
            args.push("self");
        }
        let mut is_vararg = false;

        if self.input.try_pop(TokenKind::RParen)?.is_some() {
            return Ok((args, is_vararg));
        }

        // Check for vararg-only function: function(...)
        if self.input.try_pop(TokenKind::DotDotDot)?.is_some() {
            is_vararg = true;
            self.expect(TokenKind::RParen)?;
            return Ok((args, is_vararg));
        }

        args.push(self.expect_variable_identifier()?);
        while self.input.try_pop(TokenKind::Comma)?.is_some() {
            // Check for vararg after comma: function(a, b, ...)
            if self.input.try_pop(TokenKind::DotDotDot)?.is_some() {
                is_vararg = true;
                break;
            }
            args.push(self.expect_variable_identifier()?);
        }
        self.expect(TokenKind::RParen)?;
        Ok((args, is_vararg))
    }

    /// Parses the parameters and body of a function definition with an
    /// optional diagnostic name. A `method` (`function t:m()`) gets the
    /// implicit leading `self` parameter. Returns the new function's
    /// nested-chunk index. `origin` identifies the `function`
    /// keyword.
    pub(super) fn parse_fndef(
        &mut self,
        name: Option<String>,
        method: bool,
        origin: Origin,
    ) -> Result<u8> {
        let (params, is_vararg) = self.parse_params(method)?;
        if self.funcs.chunk.nested.len() >= MAX_NESTED {
            return Err(self.error_here(SyntaxError::TooManyNestedFunctions));
        }
        if self.funcs.depth() >= MAX_CHUNK_NESTING {
            return Err(self.error_here(SyntaxError::TooManySyntaxLevels));
        }

        let mut new_chunk = self.parse_chunk(&params, is_vararg)?;
        new_chunk.name = name.map(Arc::from);
        new_chunk.defined_line = origin.line;

        let index = self.bounded_u8(
            self.funcs.chunk.nested.len(),
            MAX_NESTED - 1,
            SyntaxError::TooManyNestedFunctions,
        )?;
        self.funcs.chunk.nested.push(Arc::new(new_chunk));
        // Chunk generation has already succeeded here. A body limit error may
        // therefore precede a missing `end`; no partial program is returned.
        self.expect(TokenKind::End)?;
        Ok(index)
    }
}
