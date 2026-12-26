use super::super::ast::{Place, PlaceKind};
use super::Parser;
use super::Result;
use super::SyntaxError;
use super::UpvalueDesc;
use super::find_last_local;
use crate::limits::{MAX_LOCALS, MAX_UPVALUES};

impl<'a> Parser<'a> {
    /// Resolve a lexical name to a local or upvalue slot in the given frame.
    /// Locals win over existing upvalues; a miss recurses outward, then installs
    /// captures from outermost to innermost so descriptor indices keep their
    /// first-reference order.
    pub(super) fn resolve_in(
        &mut self,
        level: usize,
        name: &'a str,
    ) -> Result<Option<UpvalueDesc>> {
        let frame = self.funcs.frame(level);
        if let Some(index) = find_last_local(&frame.locals, name) {
            let slot = self.bounded_u8(index, MAX_LOCALS - 1, SyntaxError::TooManyLocals)?;
            return Ok(Some(UpvalueDesc::Local(slot)));
        }
        if let Some(index) = frame.upvalues.iter().position(|(n, _)| *n == name) {
            let slot = self.bounded_u8(index, MAX_UPVALUES - 1, SyntaxError::TooManyUpvalues)?;
            return Ok(Some(UpvalueDesc::Upvalue(slot)));
        }
        if level == 0 {
            return Ok(None);
        }
        let Some(desc) = self.resolve_in(level - 1, name)? else {
            return Ok(None);
        };
        let len = self.funcs.frame(level).upvalues.len();
        if len >= MAX_UPVALUES {
            return Err(self.error_here(SyntaxError::TooManyUpvalues));
        }
        if let UpvalueDesc::Local(slot) = desc {
            // Recorded in the frame that owns the local, so its scopes keep
            // the close that gives this capture its own lifetime, and its
            // code generation assumes a callback can write the local. The
            // record names the capturing child by the index it will take in
            // the owner's nested list: the owner's list grows only when the
            // child being parsed now finishes.
            let owner = self.funcs.frame_mut(level - 1);
            owner.captures.push(slot);
            if let Some(&id) = owner.local_ids.get(usize::from(slot))
                && let Some(decl) = owner.decls.get_mut(id as usize)
            {
                decl.captured = true;
                let nested = owner.chunk.nested.len();
                owner.capture_records.push(super::state::CaptureRecord {
                    nested,
                    upvalue: len,
                    decl: id,
                });
            }
        }
        let slot = self.bounded_u8(len, MAX_UPVALUES - 1, SyntaxError::TooManyUpvalues)?;
        self.funcs.frame_mut(level).upvalues.push((name, desc));
        Ok(Some(UpvalueDesc::Upvalue(slot)))
    }

    /// Record that a statement writes the bare target `place`, just resolved
    /// in the current function: a local's or upvalue's owning declaration,
    /// found by following upvalue descriptors outward, is then captured by
    /// reference.
    pub(super) fn mark_written(&mut self, place: &Place) {
        let (mut level, mut desc) = match place.kind {
            PlaceKind::Local(reg) => (self.funcs.current_level(), UpvalueDesc::Local(reg)),
            PlaceKind::Upval(index) => (self.funcs.current_level(), UpvalueDesc::Upvalue(index)),
            PlaceKind::Global(_)
            | PlaceKind::Builtin(_)
            | PlaceKind::Field { .. }
            | PlaceKind::Index { .. } => {
                return;
            }
        };
        // bounded: one step per enclosing function
        loop {
            match desc {
                UpvalueDesc::Upvalue(index) => {
                    let Some(&(_, next)) = self.funcs.frame(level).upvalues.get(usize::from(index))
                    else {
                        return;
                    };
                    if level == 0 {
                        return;
                    }
                    level -= 1;
                    desc = next;
                }
                UpvalueDesc::Local(slot) | UpvalueDesc::Value(slot) => {
                    let owner = self.funcs.frame_mut(level);
                    if let Some(&id) = owner.local_ids.get(usize::from(slot))
                        && let Some(decl) = owner.decls.get_mut(id as usize)
                    {
                        decl.assigned = true;
                    }
                    return;
                }
            }
        }
    }
}
