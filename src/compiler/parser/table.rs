use super::super::ast::{Expr, ExprKind, TableAlloc, TableExpr, TableItem};
use super::Origin;
use super::Parser;
use super::Result;
use super::SyntaxError;
use super::TokenKind;
use crate::limits::tuning::{INLINE_TEMPLATE_FIELDS, TABLE_INLINE_CAPACITY};
use crate::limits::{MAX_TABLE_BATCH_SIZE, MAX_TABLE_TEMPLATE_FIELDS, MAX_TABLE_TEMPLATES};

/// One parsed constructor entry.
enum Entry {
    Positional(Expr),
    Named {
        name: u16,
        value: Expr,
        origin: Origin,
    },
    Keyed {
        key: Expr,
        value: Expr,
        origin: Origin,
    },
}

impl Parser<'_> {
    /// Parses a table constructor after its opening brace, which was read on
    /// `open_origin`.
    pub(super) fn parse_table(&mut self, open_origin: Origin) -> Result<Expr> {
        let mut table = TableExpr {
            alloc: TableAlloc::Plain,
            items: Vec::new(),
        };
        // Skip any leading separators (handles {;} and {,}). This is an
        // intentional divergence from Lua 5.2/5.4, which reject a leading or
        // lone separator; docs/compatibility.md documents it.
        while let TokenKind::Comma | TokenKind::Semi = self.input.peek_type()? {
            self.input.next()?;
        }
        if self.input.try_pop(TokenKind::RCurly)?.is_none() {
            // i is the number of pending array-style entries.
            let mut i = 0u8;
            let mut batch = 0u16;
            // Named and computed-key fields: the hash-capacity hint. The
            // positional part needs no hint, because each SET_LIST batch
            // reserves the array for itself. A whole-constructor positional
            // total was declined: the reason is at `Table::set_list_tracked`.
            let mut keyed_count = 0u8;
            let mut pure_named = true;
            let last_positional_multi = loop {
                // Keep the encoded batch size: constructor assignment order is
                // unspecified, and changing flush timing changes replayed values
                // when positional and keyed fields overlap.
                if i == MAX_TABLE_BATCH_SIZE {
                    table.items.push(TableItem::Flush {
                        count: Some(i),
                        batch,
                        origin: self.input.last_origin(),
                    });
                    i = 0;
                    // Overflow needs more full batches than a u16 counts.
                    // Even one-byte entries plus separators exceed the source
                    // cap (`MAX_SOURCE_BYTES`) first, so this only guards the
                    // batch-index invariant.
                    batch = batch
                        .checked_add(1)
                        .ok_or_else(|| self.error_here(SyntaxError::TooManyTableFields))?;
                }
                let entry = self.parse_table_entry()?;
                let mut tail_multi = false;
                let item = match entry {
                    Entry::Positional(value) => {
                        pure_named = false;
                        i += 1;
                        tail_multi = value.is_multi();
                        TableItem::Positional(value)
                    }
                    Entry::Named {
                        name,
                        value,
                        origin,
                    } => {
                        keyed_count = keyed_count.saturating_add(1);
                        TableItem::Named {
                            name,
                            value,
                            origin,
                            pinned: None,
                        }
                    }
                    Entry::Keyed { key, value, origin } => {
                        pure_named = false;
                        keyed_count = keyed_count.saturating_add(1);
                        TableItem::Keyed { key, value, origin }
                    }
                };
                table.items.push(item);

                if !matches!(self.input.peek_type()?, TokenKind::Comma | TokenKind::Semi) {
                    break tail_multi;
                }
                self.input.next()?;
                if self.input.check_type(TokenKind::RCurly)? {
                    break tail_multi;
                }
            };
            self.expect(TokenKind::RCurly)?;

            if last_positional_multi {
                // The open final batch takes every pending value up to the
                // top, the expandable tail's values included.
                table.alloc = TableAlloc::Presized(keyed_count);
                table.items.push(TableItem::Flush {
                    count: None,
                    batch,
                    origin: self.input.last_origin(),
                });
            } else {
                if table.items.len() > INLINE_TEMPLATE_FIELDS {
                    let templated = pure_named && self.try_use_table_template(&mut table);
                    if !templated && usize::from(keyed_count) > TABLE_INLINE_CAPACITY {
                        table.alloc = TableAlloc::Presized(keyed_count);
                    }
                }
                if i > 0 {
                    table.items.push(TableItem::Flush {
                        count: Some(i),
                        batch,
                        origin: self.input.last_origin(),
                    });
                }
            }
        }
        Ok(Expr::new(open_origin, ExprKind::Table(Box::new(table))))
    }

    /// Parses a table entry.
    fn parse_table_entry(&mut self) -> Result<Entry> {
        match self.input.peek_type()? {
            TokenKind::Identifier if self.input.peek2_type()? == TokenKind::Assign => {
                let name = self.expect_identifier_id()?;
                self.expect(TokenKind::Assign)?;
                let value = self.parse_expr()?;
                Ok(Entry::Named {
                    name,
                    value,
                    origin: self.input.last_origin(),
                })
            }
            TokenKind::LSquare => {
                self.input.next()?;
                let key = self.parse_expr()?;
                self.expect(TokenKind::RSquare)?;
                self.expect(TokenKind::Assign)?;
                let value = self.parse_expr()?;
                Ok(Entry::Keyed {
                    key,
                    value,
                    origin: self.input.last_origin(),
                })
            }
            _ => Ok(Entry::Positional(self.parse_expr()?)),
        }
    }

    /// Choose at close so nested constructors get first claim on template IDs.
    /// A pure named constructor has exactly one item per field, in slot order.
    fn try_use_table_template(&mut self, table: &mut TableExpr) -> bool {
        let index = self.funcs.chunk.table_templates.len();
        // The presizing hint saturates, so check the actual item count.
        if index >= MAX_TABLE_TEMPLATES || table.items.len() > MAX_TABLE_TEMPLATE_FIELDS {
            return false;
        }
        let Ok(template_idx) = u8::try_from(index) else {
            return false;
        };

        let mut template = Vec::with_capacity(table.items.len());
        for item in &table.items {
            let TableItem::Named { name, .. } = item else {
                return false;
            };
            if template.contains(name) {
                return false;
            }
            template.push(*name);
        }

        // Only pin once the whole template is known to be usable.
        self.funcs.chunk.table_templates.push(template);
        table.alloc = TableAlloc::Template(template_idx);
        const _: () = assert!(MAX_TABLE_TEMPLATE_FIELDS <= u8::MAX as usize);
        for (index, item) in (0..u8::MAX).zip(&mut table.items) {
            if let TableItem::Named { pinned, .. } = item {
                *pinned = Some(index);
            }
        }
        true
    }
}
