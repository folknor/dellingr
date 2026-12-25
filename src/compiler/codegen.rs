//! Register code generation from one function's syntax tree.
//!
//! Locals occupy the low registers in declaration order. Temporaries are
//! allocated last-in-first-out at `freereg`, and every call, concatenation
//! and constructor batch works on a fresh consecutive block at `freereg`, so
//! everything above such a block is dead while it runs; the VM relies on that
//! when it truncates the stack for a call.
//!
//! An expression is generated into a [`Val`] descriptor that may still be a
//! constant, a local's own register, or an instruction whose destination is
//! patched once its use is known. A local operand stays in its own register
//! only when nothing evaluated before its use can write the local: a local
//! that some closure captures is copied before a later sibling that may run
//! code, and the place operands of a multiple assignment are always copied.
//! Calls, concatenations and constructors copy their operands in order.
//!
//! Storage is committed in one walk, with no dataflow, SSA or register
//! allocation pass, on purpose. What such an optimizer would remove is either
//! a charged operation, which keeps its charge and failure point, or a
//! register write, and a running function's registers are GC roots
//! (docs/limits.md): a removed or relocated write can leave a dead value
//! rooted at a later collection, moving `object_count` and `%p` ids. The
//! call-site comment on `Generator::call` refuses a result destination
//! operand for that reason. Caching a never-reassigned capture in a register
//! was refused the same way: the capture's value is stable (a local written
//! only by its declaration holds one value per binding), but each `GET_UPVAL`
//! it replaces also overwrote a scratch register, and in
//! `do local dead = {} end sink = obj.flag; local t = {}` that overwrite is
//! what frees `dead` at the constructor. Those dispatches go instead through
//! execution-side fusion that reads the cell and stores the scratch register
//! at each site. A compile-time rewrite is open when it leaves every
//! register's value at every collection point unchanged: `load_nil` widens
//! an adjacent `LOAD_NIL`, and loops emit no exit `CLOSE` (`Stmt::While`
//! says why none is needed).

use super::Bytecode;
use super::ast::{
    Block, CallSuffix, Expr, ExprKind, FunctionBody, LocalDecl, LocalId, MethodSuffix, Place, Stmt,
    Suffix, TableAlloc, TableExpr, TableItem,
};
use super::token::Origin;
use crate::error::ParserFault;
use crate::instr::{
    ArgCount, ArithOp, ArithOperands, CompareOp, Instr, MAX_JUMP_OFFSET, OPEN_COUNT, RetCount,
};

/// Why code generation failed.
#[derive(Debug)]
pub(super) enum CodegenError {
    /// A jump spans `2^23` instructions or more.
    JumpTooFar,
    /// A function needs `count` registers, more than an operand can name.
    TooManyRegisters { count: usize, origin: Origin },
    /// Boxed so the variants stay within `variant_size_differences`.
    Internal(Box<ParserFault>),
}

type Result<T> = std::result::Result<T, CodegenError>;

// `reserve` admits frame tops below `OPEN_COUNT`; the published limit that
// `TooManyRegisters` reports must name the same bound.
const _: () = assert!(crate::limits::MAX_REGISTERS == OPEN_COUNT as usize - 1);

/// Generate `body`'s code into `chunk`.
pub(super) fn generate(chunk: &mut Bytecode, body: &FunctionBody) -> Result<()> {
    let mut generator = Generator {
        code: Vec::new(),
        lines: Vec::new(),
        freereg: u16::from(body.num_params),
        nactive: u16::from(body.num_params),
        max_stack: u16::from(body.num_params),
        locals: &body.locals,
        loops: Vec::new(),
        label: 0,
    };
    generator.stmts(&body.body)?;
    generator.emit_at(Instr::ret(0, RetCount::Fixed(0)), body.end_origin);
    chunk.code = generator.code;
    chunk.line_info = generator.lines;
    chunk.max_stack = generator.max_stack;
    Ok(())
}

/// An expression descriptor. A literal or local may not be materialized
/// until after its sibling, so its source travels with it until discharge.
#[derive(Clone, Copy, Debug)]
struct Val {
    kind: ValKind,
    origin: Origin,
}

impl Val {
    fn new(kind: ValKind, origin: Origin) -> Self {
        Self { kind, origin }
    }

    fn in_reg(self, reg: u16) -> Self {
        Self::new(ValKind::Reg(reg), self.origin)
    }
}

#[derive(Clone, Copy, Debug)]
enum ValKind {
    Nil,
    True,
    False,
    Num(u16),
    Str(u16),
    /// A local, read in its own register.
    Local {
        reg: u16,
        id: LocalId,
    },
    /// A value in a temporary register.
    Reg(u16),
    /// The instruction at this index produces the value into its A operand,
    /// not yet set.
    Reloc(usize),
    /// The call at this index; its results start at its base register.
    Call(usize),
    /// The vararg at this index; its values start at its A register.
    Vararg(usize),
}

struct LoopGen {
    breaks: Vec<usize>,
    break_close: Option<u8>,
}

struct Generator<'f> {
    code: Vec<Instr>,
    lines: Vec<u32>,
    freereg: u16,
    nactive: u16,
    max_stack: u16,
    locals: &'f [LocalDecl],
    loops: Vec<LoopGen>,
    /// The highest address known to be a jump target, so `load_nil` never
    /// widens an instruction that a jump enters after.
    label: usize,
}

impl Generator<'_> {
    fn emit_at(&mut self, instr: Instr, origin: Origin) -> usize {
        self.code.push(instr);
        self.lines.push(origin.line);
        self.code.len() - 1
    }

    fn reloc(&mut self, instr: Instr, origin: Origin) -> Val {
        Val::new(ValKind::Reloc(self.emit_at(instr, origin)), origin)
    }

    /// Nil `count` registers from `first`, widening the previous instruction
    /// when it is a `LOAD_NIL` ending at `first` and no jump enters here.
    /// A merged load keeps the first range's source location.
    /// Every register holds the same value at every collection point either
    /// way: `LOAD_NIL` neither allocates nor polls, so nothing observes the
    /// state between the two writes.
    fn load_nil(&mut self, first: u16, count: u16, origin: Origin) {
        if self.label < self.code.len()
            && let Some(prev) = self.code.last_mut()
            && prev.opcode() == Instr::OP_LOAD_NIL
            && u32::from(prev.a()) + u32::from(prev.b()) == u32::from(first)
        {
            // Both ranges lie inside the frame, so their union does too.
            *prev = Instr::load_nil(prev.a(), prev.b() + count);
            return;
        }
        self.emit_at(Instr::load_nil(first, count), origin);
    }

    fn internal(fault: ParserFault) -> CodegenError {
        CodegenError::Internal(Box::new(fault))
    }

    // Registers

    fn reserve(&mut self, n: u16, origin: Origin) -> Result<u16> {
        let first = self.freereg;
        let count = usize::from(first) + usize::from(n);
        self.freereg = match u16::try_from(count) {
            Ok(top) if top < OPEN_COUNT => top,
            _ => {
                return Err(CodegenError::TooManyRegisters { count, origin });
            }
        };
        self.max_stack = self.max_stack.max(self.freereg);
        Ok(first)
    }

    fn free_reg(&mut self, reg: u16) {
        if reg >= self.nactive {
            debug_assert_eq!(reg + 1, self.freereg, "temporaries are freed in order");
            self.freereg = reg;
        }
    }

    fn free_val(&mut self, val: Val) {
        if let ValKind::Reg(reg) = val.kind {
            self.free_reg(reg);
        }
    }

    /// Free two operand registers, the higher first.
    fn free_two(&mut self, a: ValKind, b: ValKind) {
        let ra = if let ValKind::Reg(r) = a {
            Some(r)
        } else {
            None
        };
        let rb = if let ValKind::Reg(r) = b {
            Some(r)
        } else {
            None
        };
        match (ra, rb) {
            (Some(x), Some(y)) if x > y => {
                self.free_reg(x);
                self.free_reg(y);
            }
            (Some(x), Some(y)) => {
                self.free_reg(y);
                self.free_reg(x);
            }
            (Some(x), None) => self.free_reg(x),
            (None, Some(y)) => self.free_reg(y),
            (None, None) => {}
        }
    }

    fn captured(&self, id: LocalId) -> bool {
        self.locals
            .get(id as usize)
            .is_some_and(|decl| decl.captured)
    }

    // Descriptors

    /// Settle a call or vararg to its single value.
    fn discharge(&mut self, val: Val) -> Val {
        match val.kind {
            ValKind::Call(pc) => {
                self.code[pc] = self.code[pc].with_c(RetCount::Fixed(1).to_operand());
                val.in_reg(self.code[pc].a())
            }
            ValKind::Vararg(pc) => {
                self.code[pc] = self.code[pc].with_b(RetCount::Fixed(1).to_operand());
                val.in_reg(self.code[pc].a())
            }
            _ => val,
        }
    }

    /// Put a discharged value into register `dst`.
    fn discharge_into(&mut self, val: Val, dst: u16) {
        match val.kind {
            ValKind::Nil => {
                self.load_nil(dst, 1, val.origin);
            }
            ValKind::True => {
                self.emit_at(Instr::load_bool(dst, true), val.origin);
            }
            ValKind::False => {
                self.emit_at(Instr::load_bool(dst, false), val.origin);
            }
            ValKind::Num(idx) => {
                self.emit_at(Instr::load_num(dst, idx), val.origin);
            }
            ValKind::Str(idx) => {
                self.emit_at(Instr::load_str(dst, idx), val.origin);
            }
            ValKind::Local { reg, .. } | ValKind::Reg(reg) => {
                if reg != dst {
                    self.emit_at(Instr::mov(dst, reg), val.origin);
                }
            }
            ValKind::Reloc(pc) => self.code[pc] = self.code[pc].with_a(dst),
            ValKind::Call(_) | ValKind::Vararg(_) => {
                let settled = self.discharge(val);
                self.discharge_into(settled, dst);
            }
        }
    }

    /// Put a value into a fresh register at the top.
    fn next_reg(&mut self, val: Val) -> Result<u16> {
        let val = self.discharge(val);
        self.free_val(val);
        let reg = self.reserve(1, val.origin)?;
        self.discharge_into(val, reg);
        Ok(reg)
    }

    /// A register holding the value: a local's own register, or a temporary.
    fn any_reg(&mut self, val: Val) -> Result<u16> {
        let val = self.discharge(val);
        match val.kind {
            ValKind::Local { reg, .. } | ValKind::Reg(reg) => Ok(reg),
            _ => self.next_reg(val),
        }
    }

    /// An operand that is read only after code that `later_may_execute`
    /// says may run script or host code: a captured local is copied first,
    /// since that code may write it. Other locals stay in place; anything
    /// else settles into a register before the later code.
    fn operand_before(&mut self, val: Val, later_may_execute: bool) -> Result<Val> {
        match val.kind {
            ValKind::Local { id, .. } if later_may_execute && self.captured(id) => {
                Ok(val.in_reg(self.next_reg(val)?))
            }
            ValKind::Local { .. }
            | ValKind::Nil
            | ValKind::True
            | ValKind::False
            | ValKind::Num(_)
            | ValKind::Str(_) => Ok(val),
            _ => Ok(val.in_reg(self.any_reg(val)?)),
        }
    }

    /// The register of a prepared operand.
    fn operand_reg(&mut self, val: Val) -> Result<(u16, Val)> {
        match val.kind {
            ValKind::Local { reg, .. } | ValKind::Reg(reg) => Ok((reg, val)),
            _ => {
                let reg = self.next_reg(val)?;
                Ok((reg, val.in_reg(reg)))
            }
        }
    }

    /// Ask a call or vararg for `want` results starting at its base.
    fn set_returns(&mut self, val: Val, want: RetCount) -> Result<()> {
        let base = match val.kind {
            ValKind::Call(pc) => {
                self.code[pc] = self.code[pc].with_c(want.to_operand());
                self.code[pc].a()
            }
            ValKind::Vararg(pc) => {
                self.code[pc] = self.code[pc].with_b(want.to_operand());
                self.code[pc].a()
            }
            _ => {
                return Err(Self::internal(
                    ParserFault::MultiValueTailMissingInstruction,
                ));
            }
        };
        self.freereg = base;
        if let RetCount::Fixed(n) = want {
            self.reserve(u16::from(n), val.origin)?;
        }
        Ok(())
    }

    // Jumps

    fn jump(&mut self, origin: Origin) -> usize {
        self.emit_at(Instr::jump(0), origin)
    }

    fn test_jump(&mut self, reg: u16, jump_if: bool, origin: Origin) -> usize {
        let test = if jump_if {
            Instr::test_true(reg, 0)
        } else {
            Instr::test_false(reg, 0)
        };
        self.emit_at(test, origin)
    }

    /// Mark the next instruction's address as a jump target and return it.
    /// A backward target is marked here, when its address is captured,
    /// because the jump to it is patched only after the loop body has been
    /// emitted, too late to stop `load_nil` widening across it.
    fn label(&mut self) -> usize {
        self.label = self.code.len();
        self.label
    }

    fn patch(&mut self, pc: usize, target: usize) -> Result<()> {
        // Every target is at or below the next address when it is patched.
        self.label = self.label.max(target);
        let offset = Self::checked_jump_offset(pc, target)?;
        self.code[pc] = self.code[pc].with_offset(offset);
        Ok(())
    }

    fn patch_here(&mut self, pcs: &[usize]) -> Result<()> {
        let here = self.code.len();
        for &pc in pcs {
            self.patch(pc, here)?;
        }
        Ok(())
    }

    fn checked_jump_offset(pc: usize, target: usize) -> Result<i32> {
        let offset = target as i64 - (pc as i64 + 1);
        // The compiler contract is symmetric, even though signed 24-bit
        // encoding has one additional negative value.
        if offset > i64::from(MAX_JUMP_OFFSET) || offset < -i64::from(MAX_JUMP_OFFSET) {
            return Err(CodegenError::JumpTooFar);
        }
        Ok(offset as i32)
    }

    // Statements

    fn stmts(&mut self, stmts: &[Stmt]) -> Result<()> {
        for stmt in stmts {
            self.stmt(stmt)?;
            debug_assert_eq!(
                self.freereg, self.nactive,
                "a statement frees its temporaries"
            );
        }
        Ok(())
    }

    /// A block in its own scope.
    fn block(&mut self, block: &Block) -> Result<()> {
        let saved = self.nactive;
        self.stmts(&block.stmts)?;
        if let Some(slot) = block.close {
            self.emit_at(Instr::close(u16::from(slot)), block.end);
        }
        self.drop_locals(saved);
        Ok(())
    }

    fn drop_locals(&mut self, saved: u16) {
        self.nactive = saved;
        self.freereg = saved;
    }

    fn stmt(&mut self, stmt: &Stmt) -> Result<()> {
        match stmt {
            Stmt::Local {
                first,
                count,
                values,
                origin,
            } => {
                debug_assert_eq!(self.freereg, u16::from(*first));
                self.explist_to_regs(values, *count, *origin)?;
                self.nactive = self.freereg;
            }
            Stmt::LocalFunction {
                reg,
                nested,
                origin,
            } => {
                let reg = u16::from(*reg);
                debug_assert_eq!(self.freereg, reg);
                self.reserve(1, *origin)?;
                self.nactive = self.freereg;
                self.emit_at(Instr::closure(reg, u16::from(*nested)), *origin);
            }
            Stmt::Assign {
                targets,
                values,
                origin,
            } => {
                if let ([target], [value]) = (targets.as_slice(), values.as_slice()) {
                    self.single_assign(target, value, *origin)?;
                } else {
                    self.multi_assign(targets, values, *origin)?;
                }
            }
            Stmt::Call(expr) => {
                let val = self.expr(expr)?;
                let ValKind::Call(pc) = val.kind else {
                    return Err(Self::internal(
                        ParserFault::MultiValueTailMissingInstruction,
                    ));
                };
                self.code[pc] = self.code[pc].with_c(RetCount::Fixed(0).to_operand());
                self.freereg = self.code[pc].a();
            }
            Stmt::Do(block) => self.block(block)?,
            Stmt::While {
                latch,
                cond,
                body,
                body_close,
                break_close,
            } => {
                let saved = self.nactive;
                let start = self.label();
                let exits = self.cond_false(cond)?;
                self.loops.push(LoopGen {
                    breaks: Vec::new(),
                    break_close: *break_close,
                });
                self.stmts(body)?;
                if let Some(slot) = body_close {
                    self.emit_at(Instr::close(u16::from(*slot)), *latch);
                }
                let back = self.jump(*latch);
                self.patch(back, start)?;
                self.patch_here(&exits)?;
                self.finish_loop()?;
                self.drop_locals(saved);
            }
            Stmt::Repeat {
                body,
                cond,
                body_close,
                break_close,
            } => {
                let saved = self.nactive;
                let start = self.label();
                self.loops.push(LoopGen {
                    breaks: Vec::new(),
                    break_close: *break_close,
                });
                self.stmts(body)?;
                let back = if let Some(slot) = body_close {
                    // The body's locals close after the condition reads
                    // them and before the jump back.
                    let val = self.expr(cond)?;
                    let reg = self.any_reg(val)?;
                    self.free_reg(reg);
                    self.emit_at(Instr::close(u16::from(*slot)), val.origin);
                    vec![self.test_jump(reg, false, val.origin)]
                } else {
                    self.cond_false(cond)?
                };
                for pc in back {
                    self.patch(pc, start)?;
                }
                self.finish_loop()?;
                self.drop_locals(saved);
            }
            Stmt::If { arms, else_block } => self.if_stmt(arms, else_block.as_ref())?,
            Stmt::NumericFor {
                base,
                start,
                limit,
                step,
                body,
                prep_origin,
                loop_origin,
                body_close,
                break_close,
                ..
            } => {
                let saved = self.nactive;
                let base = u16::from(*base);
                debug_assert_eq!(self.freereg, base);
                for control in [start, limit, step] {
                    let val = self.expr(control)?;
                    self.next_reg(val)?;
                }
                self.reserve(1, *prep_origin)?;
                self.nactive = self.freereg;
                let prep = self.emit_at(Instr::for_prep(base, 0), *prep_origin);
                self.label();
                self.loops.push(LoopGen {
                    breaks: Vec::new(),
                    break_close: *break_close,
                });
                self.stmts(body)?;
                if *body_close {
                    self.emit_at(Instr::close(base + 3), *loop_origin);
                }
                let lp = self.emit_at(Instr::for_loop(base, 0), *loop_origin);
                self.patch(lp, prep + 1)?;
                self.patch(prep, lp + 1)?;
                self.finish_loop()?;
                self.drop_locals(saved);
            }
            Stmt::GenericFor {
                base,
                vars,
                exprs,
                body,
                call_origin,
                body_close,
                break_close,
            } => {
                let saved = self.nactive;
                let base = u16::from(*base);
                debug_assert_eq!(self.freereg, base);
                self.explist_to_regs(exprs, 3, *call_origin)?;
                self.reserve(u16::from(*vars), *call_origin)?;
                self.nactive = self.freereg;
                // The iterator step sits below the body, as in Lua 5.4: an
                // entry jump reaches it, and TFOR_LOOP is the back edge, so
                // a continuing iteration runs two instructions of loop
                // structure rather than three. TFOR_LOOP is emitted right after
                // TFOR_CALL so the dispatch loop can run it from the TFOR_CALL
                // arm as the next instruction. The body's CLOSE runs before
                // the next call overwrites the visible variables.
                let entry = self.jump(*call_origin);
                let body_start = self.label();
                self.loops.push(LoopGen {
                    breaks: Vec::new(),
                    break_close: *break_close,
                });
                self.stmts(body)?;
                if *body_close {
                    self.emit_at(Instr::close(base + 3), *call_origin);
                }
                self.patch_here(&[entry])?;
                self.emit_at(Instr::tfor_call(base, *vars, None), *call_origin);
                let back = self.emit_at(Instr::tfor_loop(base, 0), *call_origin);
                self.patch(back, body_start)?;
                self.finish_loop()?;
                self.drop_locals(saved);
            }
            Stmt::Function {
                target,
                nested,
                origin,
            } => self.function_stmt(target, *nested, *origin)?,
            Stmt::Return { values, origin } => self.return_stmt(values, *origin)?,
            Stmt::Break(origin) => {
                let Some(close) = self.loops.last().map(|lp| lp.break_close) else {
                    return Err(Self::internal(ParserFault::BreakEmissionLostLoopContext));
                };
                if let Some(slot) = close {
                    self.emit_at(Instr::close(u16::from(slot)), *origin);
                }
                let pc = self.jump(*origin);
                if let Some(lp) = self.loops.last_mut() {
                    lp.breaks.push(pc);
                }
            }
        }
        Ok(())
    }

    /// Patch the innermost loop's breaks to here and leave it.
    fn finish_loop(&mut self) -> Result<()> {
        let lp = self
            .loops
            .pop()
            .ok_or_else(|| Self::internal(ParserFault::LoopExitWithoutEntry))?;
        self.patch_here(&lp.breaks)
    }

    fn if_stmt(&mut self, arms: &[super::ast::IfArm], else_block: Option<&Block>) -> Result<()> {
        let mut end_jumps = Vec::new();
        for (index, arm) in arms.iter().enumerate() {
            let exits = self.cond_false(&arm.cond)?;
            self.block(&arm.block)?;
            let followed = index + 1 < arms.len() || else_block.is_some();
            // An arm whose own last statement is `return` cannot fall off
            // its end, so its jump to the end of the statement is dead.
            let returns = matches!(arm.block.stmts.last(), Some(Stmt::Return { .. }));
            if followed && !returns {
                end_jumps.push(self.jump(arm.block.end));
            }
            self.patch_here(&exits)?;
        }
        if let Some(block) = else_block {
            self.block(block)?;
        }
        self.patch_here(&end_jumps)
    }

    /// Evaluate `values` into fresh consecutive registers, adjusted to
    /// exactly `want` values: an expandable final call or vararg supplies
    /// what the fixed values leave, missing values are nil, extra values are
    /// evaluated and dropped.
    fn explist_to_regs(&mut self, values: &[Expr], want: usize, origin: Origin) -> Result<()> {
        let base = self.freereg;
        let count = usize::from(base).saturating_add(want);
        let want =
            u16::try_from(want).map_err(|_| CodegenError::TooManyRegisters { count, origin })?;
        for (index, value) in values.iter().enumerate() {
            let val = self.expr(value)?;
            let last = index + 1 == values.len();
            if last && value.is_multi() && usize::from(want) > index {
                // The parser's multi-assignment check bounds this tail by
                // MAX_FIXED_RESULTS. This conversion cannot fail for a parsed
                // tree; the shared internal fault below is a defensive fallback,
                // not evidence that an emitted instruction is missing.
                let needed = u8::try_from(usize::from(want) - index)
                    .map_err(|_| Self::internal(ParserFault::MultiValueTailMissingInstruction))?;
                self.set_returns(val, RetCount::Fixed(needed))?;
            } else {
                self.next_reg(val)?;
            }
        }
        let have = self.freereg - base;
        if have < want {
            let missing = want - have;
            let reg = self.reserve(missing, origin)?;
            self.load_nil(reg, missing, origin);
        } else if have > want {
            self.freereg = base + want;
        }
        Ok(())
    }

    fn single_assign(&mut self, target: &Place, value: &Expr, origin: Origin) -> Result<()> {
        match target {
            Place::Local(reg) => {
                let val = self.expr(value)?;
                let val = self.discharge(val);
                self.free_val(val);
                self.discharge_into(val, u16::from(*reg));
            }
            Place::Upval(index) => {
                let val = self.expr(value)?;
                let reg = self.any_reg(val)?;
                self.emit_at(Instr::set_upval(reg, u16::from(*index)), origin);
                self.free_reg(reg);
            }
            Place::Global(name) => {
                let val = self.expr(value)?;
                let reg = self.any_reg(val)?;
                self.emit_at(Instr::set_global(reg, *name, None), origin);
                self.free_reg(reg);
            }
            Place::Builtin(builtin) => {
                let val = self.expr(value)?;
                let reg = self.any_reg(val)?;
                self.emit_at(Instr::set_builtin(reg, *builtin), origin);
                self.free_reg(reg);
            }
            Place::Field { object, name } => {
                // `t.k = t.k + n` is not fused into one field-update opcode
                // (weighed and refused 2026-11-25). Only adjacent
                // `GET_FIELD; ARITH; SET_FIELD` on one receiver and key would
                // match (`self.x = self.x + self.vx * dt` puts a read and a
                // `MUL` between), the hot ones already run as field leaves,
                // and the opcode would owe two ordered charges (`Add`, then
                // `TableWrite`) where the opcode table declares one, the add
                // register written and the store absent when `TableWrite` is
                // refused, and its own cache-slot family: a read resolved
                // through `__index` and the store do not share a slot. The
                // reopen condition is at the `GET_FIELD` arm in `run_frame`.
                let obj = self.expr(object)?;
                let obj = self.operand_before(obj, value.may_execute)?;
                let (obj_reg, obj) = self.operand_reg(obj)?;
                let val = self.expr(value)?;
                let src = self.any_reg(val)?;
                self.emit_at(Instr::set_field(obj_reg, *name, src, None), origin);
                self.free_reg(src);
                self.free_val(obj);
            }
            Place::Index { object, key } => {
                let obj = self.expr(object)?;
                let obj = self.operand_before(obj, key.may_execute || value.may_execute)?;
                let (obj_reg, obj) = self.operand_reg(obj)?;
                let k = self.expr(key)?;
                let k = self.operand_before(k, value.may_execute)?;
                let (key_reg, k) = self.operand_reg(k)?;
                let val = self.expr(value)?;
                let src = self.any_reg(val)?;
                self.emit_at(Instr::set_table(obj_reg, key_reg, src), origin);
                self.free_reg(src);
                self.free_two(obj.kind, k.kind);
            }
        }
        Ok(())
    }

    /// `targets = values` with several targets or values. Every place operand
    /// is copied before the right-hand side runs and every value lands in a
    /// fresh register, so the stores, last target first, see the operands
    /// and values as they were evaluated.
    ///
    /// Writing local targets directly instead of staging and moving back is
    /// refused: staging overwrites the scratch registers, and they are GC
    /// roots. In `local a, b; do local dead = {} end; a, b = 1, 2; local t,
    /// pad = {}` the staged value is what frees `dead` at the constructor;
    /// direct writes leave it rooted there. Equal roots would need proof that
    /// the scratch slots are overwritten identically before any collection
    /// point on every path, which is the dataflow this generator does not do.
    /// Fusing the trailing moves while doing the same writes in order is the
    /// shape that keeps roots unchanged.
    fn multi_assign(&mut self, targets: &[Place], values: &[Expr], origin: Origin) -> Result<()> {
        let operands_base = self.freereg;
        let mut place_regs = Vec::with_capacity(targets.len());
        for target in targets {
            place_regs.push(match target {
                Place::Field { object, .. } => {
                    let obj = self.expr(object)?;
                    (Some(self.next_reg(obj)?), None)
                }
                Place::Index { object, key } => {
                    let obj = self.expr(object)?;
                    let obj = self.next_reg(obj)?;
                    let k = self.expr(key)?;
                    (Some(obj), Some(self.next_reg(k)?))
                }
                _ => (None, None),
            });
        }
        let values_base = self.freereg;
        self.explist_to_regs(values, targets.len(), origin)?;
        for (index, (target, (obj, key))) in targets.iter().zip(&place_regs).enumerate().rev() {
            let count = usize::from(values_base).saturating_add(index);
            let src = u16::try_from(count)
                .map_err(|_| CodegenError::TooManyRegisters { count, origin })?;
            match target {
                Place::Local(reg) => {
                    if u16::from(*reg) != src {
                        self.emit_at(Instr::mov(u16::from(*reg), src), origin);
                    }
                }
                Place::Upval(upvalue) => {
                    self.emit_at(Instr::set_upval(src, u16::from(*upvalue)), origin);
                }
                Place::Global(name) => {
                    self.emit_at(Instr::set_global(src, *name, None), origin);
                }
                Place::Builtin(builtin) => {
                    self.emit_at(Instr::set_builtin(src, *builtin), origin);
                }
                Place::Field { name, .. } => {
                    let obj = obj.ok_or_else(|| {
                        Self::internal(ParserFault::AssignmentPlaceRegistersMissing)
                    })?;
                    self.emit_at(Instr::set_field(obj, *name, src, None), origin);
                }
                Place::Index { .. } => {
                    let (Some(obj), Some(key)) = (*obj, *key) else {
                        return Err(Self::internal(ParserFault::AssignmentPlaceRegistersMissing));
                    };
                    self.emit_at(Instr::set_table(obj, key, src), origin);
                }
            }
        }
        self.freereg = operands_base;
        Ok(())
    }

    fn function_stmt(&mut self, target: &Place, nested: u8, origin: Origin) -> Result<()> {
        match target {
            Place::Local(reg) => {
                self.emit_at(Instr::closure(u16::from(*reg), u16::from(nested)), origin);
            }
            Place::Field { object, name } => {
                let obj = self.expr(object)?;
                let obj = self.any_reg(obj)?;
                let closure = self.reserve(1, origin)?;
                self.emit_at(Instr::closure(closure, u16::from(nested)), origin);
                self.emit_at(Instr::set_field(obj, *name, closure, None), origin);
                self.free_reg(closure);
                self.free_reg(obj);
            }
            Place::Upval(_) | Place::Global(_) | Place::Builtin(_) => {
                let closure = self.reserve(1, origin)?;
                self.emit_at(Instr::closure(closure, u16::from(nested)), origin);
                match target {
                    Place::Upval(index) => {
                        self.emit_at(Instr::set_upval(closure, u16::from(*index)), origin);
                    }
                    Place::Global(name) => {
                        self.emit_at(Instr::set_global(closure, *name, None), origin);
                    }
                    Place::Builtin(builtin) => {
                        self.emit_at(Instr::set_builtin(closure, *builtin), origin);
                    }
                    _ => {}
                }
                self.free_reg(closure);
            }
            Place::Index { .. } => {
                return Err(Self::internal(ParserFault::NamedFunctionTargetNotVariable));
            }
        }
        Ok(())
    }

    fn return_stmt(&mut self, values: &[Expr], origin: Origin) -> Result<()> {
        match values {
            [] => {
                self.emit_at(Instr::ret(0, RetCount::Fixed(0)), origin);
            }
            [value] if !value.is_multi() => {
                let val = self.expr(value)?;
                let reg = self.any_reg(val)?;
                self.emit_at(Instr::ret(reg, RetCount::Fixed(1)), origin);
                self.free_reg(reg);
            }
            // `return f(...)` and `return o:m(...)`, a lone unparenthesised
            // call: a proper tail call, as Lua 5.2 and 5.4 guarantee. The
            // call instruction becomes the function's exit, so tail
            // recursion runs at constant call depth.
            [value] if value.is_multi() && !matches!(value.kind, ExprKind::Vararg) => {
                let base = self.freereg;
                let ValKind::Call(pc) = self.expr(value)?.kind else {
                    return Err(Self::internal(
                        ParserFault::MultiValueTailMissingInstruction,
                    ));
                };
                self.code[pc] = self.code[pc].into_tail_call();
                self.freereg = base;
            }
            _ => {
                let base = self.freereg;
                let (last, fixed) = values
                    .split_last()
                    .ok_or_else(|| Self::internal(ParserFault::EmptyReturnList))?;
                for value in fixed {
                    let val = self.expr(value)?;
                    self.next_reg(val)?;
                }
                let val = self.expr(last)?;
                let count = if last.is_multi() {
                    self.set_returns(val, RetCount::All)?;
                    RetCount::All
                } else {
                    self.next_reg(val)?;
                    let n = u8::try_from(values.len())
                        .map_err(|_| Self::internal(ParserFault::ReturnCountOutOfRange))?;
                    RetCount::Fixed(n)
                };
                self.emit_at(Instr::ret(base, count), origin);
                self.freereg = base;
            }
        }
        Ok(())
    }

    // Conditions

    /// Generate a condition and return the jumps taken when it is false.
    fn cond_false(&mut self, cond: &Expr) -> Result<Vec<usize>> {
        self.cond_jump(cond, false)
    }

    /// Generate a condition that is evaluated once and returns the jumps
    /// taken when its truth value is `jump_if`; otherwise control falls
    /// through. No result register is produced: `and`, `or` and `not` are
    /// lowered to jumps, so the operands are tested where they are, and a
    /// `not` swaps which outcome jumps, never the comparison it wraps
    /// (`not (a < b)` is not `a >= b` when either side is NaN).
    fn cond_jump(&mut self, cond: &Expr, jump_if: bool) -> Result<Vec<usize>> {
        match &cond.kind {
            ExprKind::True | ExprKind::Num(_) | ExprKind::Str(_) => Ok(if jump_if {
                vec![self.jump(cond.origin)]
            } else {
                Vec::new()
            }),
            ExprKind::Nil | ExprKind::False => Ok(if jump_if {
                Vec::new()
            } else {
                vec![self.jump(cond.origin)]
            }),
            ExprKind::Paren(inner) => self.cond_jump(inner, jump_if),
            ExprKind::Not { operand } => self.cond_jump(operand, !jump_if),
            // `and` jumps out false from any operand; `or` jumps out true.
            // For the other outcome only the last operand decides, and an
            // earlier operand's short circuit lands after the whole test.
            ExprKind::And(operands) => self.cond_logical(operands, false, jump_if),
            ExprKind::Or(operands) => self.cond_logical(operands, true, jump_if),
            ExprKind::Compare(chain) => {
                let (last, init) = chain
                    .rest
                    .split_last()
                    .ok_or_else(|| Self::internal(ParserFault::EmptyComparisonChain))?;
                // Every link but the last is a value: `a < b < c` compares
                // the boolean `a < b` with `c`.
                let mut acc = self.expr(&chain.first)?;
                for link in init {
                    acc = self.compare_value(link.op, acc, &link.rhs, link.origin)?;
                }
                // A literal on the left (`2 < n`) is loaded into a scratch
                // register here. A literal-left form need not swap the
                // operands (it can compare `k < R` in source order, so the
                // type error is unaffected); what stops it is that the
                // scratch keeps the literal afterwards, a GC-root write a
                // fused form must still perform, and `Abj` has no room for
                // scratch, register, literal and jump. Fusing a literal load
                // into its consumer was measured flat besides (`Suffix::Index`).
                let lhs = self.operand_before(acc, last.rhs.may_execute)?;
                let (lhs_reg, lhs) = self.operand_reg(lhs)?;
                // The branch jumps when the comparison is false; jumping on
                // true takes the complementary equality, or for an ordering
                // a branch over an unconditional jump. A branch-if-true
                // family for the orderings (eight opcodes, register and
                // number literal) was built and measured on bygg against
                // dd7f2a2 on the `cull` workload, whose `or` chains reject
                // 1930 of 2016 pairs on an early ordering: the dump lost
                // about one dispatch in eight, and interleaved warm walls
                // went 24531 to 24363 and 24459 to 24431 us, inside the
                // noise. The perfectly predicted `JMP` overlaps with its
                // neighbours; a hit and a layout loss cancelling was not
                // ruled out. It is not worth eight persisted opcodes.
                let (op, over) = match (jump_if, last.op.complement()) {
                    (false, _) => (last.op, false),
                    (true, Some(complement)) => (complement, false),
                    (true, None) => (last.op, true),
                };
                let branch = match (&last.rhs.kind, op) {
                    (ExprKind::Num(idx), _) => {
                        self.free_val(lhs);
                        Instr::branch_compare_number(op, lhs_reg, *idx, 0)
                    }
                    (ExprKind::Str(idx), CompareOp::Eq | CompareOp::Ne) => {
                        self.free_val(lhs);
                        Instr::branch_equal_string(op == CompareOp::Eq, lhs_reg, *idx, 0)
                    }
                    (ExprKind::Nil, CompareOp::Eq | CompareOp::Ne) => {
                        self.free_val(lhs);
                        Instr::branch_equal_nil(op == CompareOp::Eq, lhs_reg, 0)
                    }
                    _ => {
                        let rhs = self.expr(&last.rhs)?;
                        let rhs_reg = self.any_reg(rhs)?;
                        self.free_two(lhs.kind, ValKind::Reg(rhs_reg));
                        Instr::branch_compare(op, lhs_reg, rhs_reg, 0)
                    }
                };
                let pc = self.emit_at(branch, last.origin);
                if over {
                    let jump = self.jump(last.origin);
                    self.patch(pc, jump + 1)?;
                    Ok(vec![jump])
                } else {
                    Ok(vec![pc])
                }
            }
            _ => {
                let val = self.expr(cond)?;
                let reg = self.any_reg(val)?;
                self.free_reg(reg);
                Ok(vec![self.test_jump(reg, jump_if, val.origin)])
            }
        }
    }

    /// `a and b and ...` (`or` when `or` is set) as a condition jumping
    /// when its truth value is `jump_if`.
    fn cond_logical(&mut self, operands: &[Expr], or: bool, jump_if: bool) -> Result<Vec<usize>> {
        // The outcome any operand decides alone: false for `and`, true for
        // `or`. The last operand decides the other one.
        let short = or;
        let mut out = Vec::new();
        let mut join = Vec::new();
        for (index, operand) in operands.iter().enumerate() {
            if index + 1 == operands.len() {
                out.extend(self.cond_jump(operand, jump_if)?);
                break;
            }
            let jumps = self.cond_jump(operand, short)?;
            if jump_if == short {
                out.extend(jumps);
            } else {
                join.extend(jumps);
            }
        }
        self.patch_here(&join)?;
        Ok(out)
    }

    // Expressions

    fn expr(&mut self, expr: &Expr) -> Result<Val> {
        let origin = expr.origin;
        let kind = match &expr.kind {
            ExprKind::Nil => ValKind::Nil,
            ExprKind::True => ValKind::True,
            ExprKind::False => ValKind::False,
            ExprKind::Num(idx) => ValKind::Num(*idx),
            ExprKind::Str(idx) => ValKind::Str(*idx),
            ExprKind::Vararg => {
                let reg = self.reserve(1, origin)?;
                ValKind::Vararg(self.emit_at(Instr::vararg(reg, RetCount::Fixed(1)), origin))
            }
            ExprKind::Local { reg, id } => ValKind::Local {
                reg: u16::from(*reg),
                id: *id,
            },
            ExprKind::Upval(index) => {
                ValKind::Reloc(self.emit_at(Instr::get_upval(0, u16::from(*index)), origin))
            }
            ExprKind::Global { name } => {
                ValKind::Reloc(self.emit_at(Instr::get_global(0, *name, None), origin))
            }
            ExprKind::Builtin(builtin) => {
                ValKind::Reloc(self.emit_at(Instr::get_builtin(0, *builtin), origin))
            }
            ExprKind::Function { nested } => {
                ValKind::Reloc(self.emit_at(Instr::closure(0, u16::from(*nested)), origin))
            }
            ExprKind::Table(table) => return self.table(table, origin),
            ExprKind::Suffixed(suffixed) => {
                let mut val = self.expr(&suffixed.base)?;
                for suffix in &suffixed.suffixes {
                    val = self.suffix(val, suffix)?;
                }
                return Ok(val);
            }
            ExprKind::Paren(inner) => {
                let val = self.expr(inner)?;
                return Ok(self.discharge(val));
            }
            ExprKind::Arith(chain) => {
                let mut acc = self.expr(&chain.first)?;
                for link in &chain.rest {
                    acc = self.arith(link.op, acc, &link.rhs, link.origin)?;
                }
                return Ok(acc);
            }
            ExprKind::Pow { base, exponent } => {
                let acc = self.expr(base)?;
                return self.arith(ArithOp::Pow, acc, exponent, origin);
            }
            ExprKind::Concat { operands } => {
                let first = self.freereg;
                for operand in operands {
                    let val = self.expr(operand)?;
                    self.next_reg(val)?;
                }
                self.freereg = first;
                ValKind::Reloc(self.emit_at(Instr::concat(0, first, operands.len() as u16), origin))
            }
            ExprKind::Compare(chain) => {
                let mut acc = self.expr(&chain.first)?;
                for link in &chain.rest {
                    acc = self.compare_value(link.op, acc, &link.rhs, link.origin)?;
                }
                return Ok(acc);
            }
            ExprKind::And(operands) => return self.logical(operands, false, origin),
            ExprKind::Or(operands) => return self.logical(operands, true, origin),
            ExprKind::Not { operand } => {
                let val = self.expr(operand)?;
                let reg = self.any_reg(val)?;
                self.free_reg(reg);
                ValKind::Reloc(self.emit_at(Instr::not(0, reg), origin))
            }
            ExprKind::Len { operand } => {
                let val = self.expr(operand)?;
                let reg = self.any_reg(val)?;
                self.free_reg(reg);
                ValKind::Reloc(self.emit_at(Instr::len(0, reg), origin))
            }
            ExprKind::Neg { operand } => {
                let val = self.expr(operand)?;
                let reg = self.any_reg(val)?;
                self.free_reg(reg);
                ValKind::Reloc(self.emit_at(Instr::unm(0, reg), origin))
            }
        };
        Ok(Val::new(kind, origin))
    }

    /// `left op right` for an arithmetic operator.
    fn arith(&mut self, op: ArithOp, left: Val, right: &Expr, origin: Origin) -> Result<Val> {
        let left = self.operand_before(left, right.may_execute)?;
        let rhs = self.expr(right)?;
        // The right operand as an instruction can take it: a pool literal or
        // a register, so every pairing below is total.
        enum Rhs {
            Num(u16),
            Reg(u16),
        }
        let rhs = self.discharge(rhs);
        let rhs = match rhs.kind {
            ValKind::Num(idx) => Rhs::Num(idx),
            _ => Rhs::Reg(self.any_reg(rhs)?),
        };
        let (operands, b, c, left) = match (left.kind, rhs) {
            (ValKind::Num(_), Rhs::Num(rhs_idx)) => {
                // Two literal operands: the parser never folds, so the
                // operation runs, and is charged, at runtime. A
                // constant-constant opcode (or `-k`) was weighed and not
                // built: it saves only the free `LOAD_NUM` dispatch, which
                // overlaps its consumer (the fused literal load measured
                // flat, at `Suffix::Index` below), and it would drop the
                // scratch register's write before the charge that can
                // refuse. A charge bundle in one instruction breaks the one
                // charge per instruction static analysis and the cost trace
                // read. If a workload ever spends time on literal chains
                // outside typed regions, the shape is a sparse plan keyed
                // by the chain's first pc, entered only when its whole
                // charge sequence fits, restoring every register write
                // (scratch included), with canonical dispatch as the
                // fallback. Typed regions already compute literal values
                // once per entry (`FastPass` in `vm/numeric_loop.rs`).
                let reg = self.next_reg(left)?;
                (ArithOperands::RegConst, reg, rhs_idx, ValKind::Reg(reg))
            }
            (ValKind::Num(lhs), Rhs::Reg(reg)) => (ArithOperands::ConstReg, lhs, reg, left.kind),
            (_, Rhs::Num(rhs_idx)) => {
                let (reg, left) = self.operand_reg(left)?;
                (ArithOperands::RegConst, reg, rhs_idx, left.kind)
            }
            (_, Rhs::Reg(rhs_reg)) => {
                let (lhs_reg, left) = self.operand_reg(left)?;
                (ArithOperands::RegReg, lhs_reg, rhs_reg, left.kind)
            }
        };
        let rhs_val = match operands {
            ArithOperands::RegConst => ValKind::Num(c),
            _ => ValKind::Reg(c),
        };
        self.free_two(left, rhs_val);
        Ok(self.reloc(Instr::arith(op, operands, 0, b, c), origin))
    }

    /// `left op right` for a comparison producing a boolean.
    fn compare_value(
        &mut self,
        op: CompareOp,
        left: Val,
        right: &Expr,
        origin: Origin,
    ) -> Result<Val> {
        let left = self.operand_before(left, right.may_execute)?;
        let (lhs_reg, left) = self.operand_reg(left)?;
        let rhs = self.expr(right)?;
        let rhs_reg = self.any_reg(rhs)?;
        self.free_two(left.kind, ValKind::Reg(rhs_reg));
        Ok(self.reloc(Instr::compare(op, 0, lhs_reg, rhs_reg), origin))
    }

    /// `a and b and ...` (or `or` when `or` is set): each operand lands in
    /// one fresh register, and a falsy (truthy) one skips the rest.
    fn logical(&mut self, operands: &[Expr], or: bool, origin: Origin) -> Result<Val> {
        let dst = self.reserve(1, origin)?;
        let mut exits = Vec::new();
        for (index, operand) in operands.iter().enumerate() {
            let val = self.expr(operand)?;
            let val = self.discharge(val);
            self.free_val(val);
            self.discharge_into(val, dst);
            if index + 1 < operands.len() {
                exits.push(self.test_jump(dst, or, val.origin));
            }
        }
        self.patch_here(&exits)?;
        Ok(Val::new(ValKind::Reg(dst), origin))
    }

    fn suffix(&mut self, object: Val, suffix: &Suffix) -> Result<Val> {
        match suffix {
            Suffix::Field { name, origin } => {
                let reg = self.any_reg(object)?;
                self.free_reg(reg);
                Ok(self.reloc(Instr::get_field(0, reg, *name, None), *origin))
            }
            Suffix::Index { key, origin } => {
                let obj = self.operand_before(object, key.may_execute)?;
                let (obj_reg, obj) = self.operand_reg(obj)?;
                let k = self.expr(key)?;
                // A number literal key (`t[1]`) stays `LOAD_NUM` plus
                // `GET_TABLE`. Dropping the load is refused: the scratch
                // write is a GC root change. A fused opcode that kept the
                // write (`R[D] = K[C]; R[A] = R[B][R[D]]`, D the scratch)
                // was built and measured on 2026-11-18 (bygg, against
                // 649d3e5): on a probe of three literal reads of a local
                // tuple per loop step, 7 instructions per iteration instead
                // of 10, walls were 4563 and 4561 ms against 4588 and
                // 4583 ms, flat; on `list_literals` its own arm was 3.4%
                // faster but grew every dev `Frame::run` cycle by 96 bytes
                // and some release ones by 16, while an arm shared with
                // `GET_TABLE` (release-neutral, dev +32) was flat there too.
                // A literal load overlaps with its consumer, so the dispatch
                // it costs is close to free. Literal values in field stores
                // and value-form comparisons with a literal are the same
                // fusion and were not built for that reason.
                let key_reg = self.any_reg(k)?;
                self.free_two(obj.kind, ValKind::Reg(key_reg));
                Ok(self.reloc(Instr::get_table(0, obj_reg, key_reg), *origin))
            }
            Suffix::Call(call) => self.call(object, call),
            Suffix::Method(method) => self.method_call(object, method),
        }
    }

    /// Evaluate call arguments into the registers after the callee and
    /// return the argument count.
    fn call_args(&mut self, args: &[Expr], implicit: u8) -> Result<ArgCount> {
        let Some((last, fixed)) = args.split_last() else {
            return Ok(ArgCount::Fixed(implicit));
        };
        for arg in fixed {
            let val = self.expr(arg)?;
            self.next_reg(val)?;
        }
        let val = self.expr(last)?;
        if last.is_multi() {
            self.set_returns(val, RetCount::All)?;
            Ok(ArgCount::Dynamic)
        } else {
            self.next_reg(val)?;
            // The parser bounds explicit plus implicit arguments together by
            // MAX_FIXED_ARGS, including a method's receiver. Keep the fallible
            // conversion as a defensive check on that contract; its shared
            // internal fault does not describe a reachable source error.
            let count = u8::try_from(args.len() + usize::from(implicit))
                .map_err(|_| Self::internal(ParserFault::MultiValueTailMissingInstruction))?;
            Ok(ArgCount::Fixed(count))
        }
    }

    // The fresh consecutive block is the calling convention, kept on purpose.
    // Its argument slots already are the callee's parameter slots, so an
    // encoding naming independent argument locations only moves the same
    // copies from MOVE dispatches into admission. A result destination
    // operand would drop the store at `base`, which is a GC root until
    // overwritten: `x = make(); x = nil; local t = {}` can collect the made
    // table at the constructor only if that store is gone. Splicing a proven
    // local helper's body in here was weighed and refused as well: keeping
    // its own literal pool and runtime (interned at closure creation),
    // bytecode identity and cursor for errors raised inside handlers it
    // re-enters, its frame top for nested calls, and the admission order of
    // depth, interrupt, collection and stack-cap checks rebuilds a Lua
    // activation, so the savings are the per-activation overhead every Lua
    // call pays, not something only inlining gets.
    fn call(&mut self, callee: Val, call: &CallSuffix) -> Result<Val> {
        let base = self.next_reg(callee)?;
        let args = self.call_args(&call.args, 0)?;
        let pc = self.emit_at(
            Instr::call(base, args, RetCount::Fixed(1), false),
            call.origin,
        );
        self.freereg = base;
        self.reserve(1, call.origin)?;
        Ok(Val::new(ValKind::Call(pc), call.origin))
    }

    fn method_call(&mut self, object: Val, method: &MethodSuffix) -> Result<Val> {
        let obj = self.any_reg(object)?;
        self.free_reg(obj);
        let base = self.reserve(2, method.lookup_origin)?;
        self.emit_at(
            Instr::self_(base, obj, method.name, None),
            method.lookup_origin,
        );
        let args = self.call_args(&method.args, 1)?;
        let pc = self.emit_at(
            Instr::call(base, args, RetCount::Fixed(1), true),
            method.origin,
        );
        self.freereg = base;
        self.reserve(1, method.origin)?;
        Ok(Val::new(ValKind::Call(pc), method.origin))
    }

    fn table(&mut self, table: &TableExpr, origin: Origin) -> Result<Val> {
        let reg = self.reserve(1, origin)?;
        let alloc = match table.alloc {
            TableAlloc::Plain => Instr::new_table(reg),
            TableAlloc::Presized(capacity) => Instr::new_table_presized(reg, capacity),
            TableAlloc::Template(template) => Instr::new_table_template(reg, template),
        };
        self.emit_at(alloc, origin);
        // The parser selects templates only for unique, all-named fields, so
        // this walk cannot put a positional batch or computed-key insert
        // before a pinned write. Keep source order because value expressions
        // can have visible side effects.
        for (index, item) in table.items.iter().enumerate() {
            match item {
                TableItem::Positional(value) => {
                    let val = self.expr(value)?;
                    let open = matches!(
                        table.items.get(index + 1),
                        Some(TableItem::Flush { count: None, .. })
                    ) && value.is_multi();
                    if open {
                        self.set_returns(val, RetCount::All)?;
                    } else {
                        self.next_reg(val)?;
                    }
                }
                TableItem::Named {
                    name,
                    value,
                    origin,
                    pinned,
                } => {
                    let val = self.expr(value)?;
                    let src = self.any_reg(val)?;
                    let instr = match pinned {
                        Some(entry) => Instr::init_field_pinned(reg, *name, src, *entry),
                        None => Instr::init_field(reg, *name, src),
                    };
                    self.emit_at(instr, *origin);
                    self.free_reg(src);
                }
                TableItem::Keyed { key, value, origin } => {
                    let k = self.expr(key)?;
                    let k = self.operand_before(k, value.may_execute)?;
                    let (key_reg, k) = self.operand_reg(k)?;
                    let val = self.expr(value)?;
                    let src = self.any_reg(val)?;
                    self.emit_at(Instr::init_index(reg, key_reg, src), *origin);
                    self.free_two(k.kind, ValKind::Reg(src));
                }
                TableItem::Flush {
                    count,
                    batch,
                    origin,
                } => {
                    self.emit_at(Instr::set_list(reg, *count, *batch), *origin);
                    self.freereg = reg + 1;
                }
            }
        }
        Ok(Val::new(ValKind::Reg(reg), origin))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CodegenError, Generator, MAX_JUMP_OFFSET, OPEN_COUNT, Origin, Result, Val, ValKind,
    };
    use crate::compiler::ast::{
        CallSuffix, CompareChain, CompareLink, Expr, ExprKind, MethodSuffix, Stmt, Suffix,
        TableAlloc, TableExpr, TableItem,
    };
    use crate::instr::{CompareOp, Instr};

    fn generator(freereg: u16) -> Generator<'static> {
        Generator {
            code: Vec::new(),
            lines: Vec::new(),
            freereg,
            nactive: 0,
            max_stack: freereg,
            locals: &[],
            loops: Vec::new(),
            label: 0,
        }
    }

    fn at(line: u32) -> Origin {
        Origin {
            line,
            start: line * 10,
        }
    }

    fn literal(line: u32) -> Val {
        Val::new(ValKind::Num(0), at(line))
    }

    fn expression(kind: ExprKind, line: u32) -> Expr {
        Expr::new(at(line), kind)
    }

    fn number(line: u32) -> Expr {
        expression(ExprKind::Num(0), line)
    }

    fn register_error<T>(result: Result<T>) -> (usize, u32) {
        match result {
            Err(CodegenError::TooManyRegisters { count, origin }) => {
                assert_eq!(origin.start, origin.line * 10);
                (count, origin.line)
            }
            Err(error) => panic!("expected a register-limit error, got {error:?}"),
            Ok(_) => panic!("expected a register-limit error"),
        }
    }

    fn register_count() -> usize {
        usize::from(OPEN_COUNT)
    }

    #[test]
    fn register_exhaustion_is_a_limit_and_preserves_the_allocator() {
        let mut generator = generator(0);
        generator
            .reserve(u16::MAX - 1, at(1))
            .expect("largest frame fits");
        for extra in [1, 2] {
            assert!(matches!(
                generator.reserve(extra, at(2)),
                Err(CodegenError::TooManyRegisters { count, origin })
                    if origin.line == 2 && count == usize::from(u16::MAX - 1) + usize::from(extra)
            ));
            assert_eq!(generator.freereg, u16::MAX - 1);
        }
    }

    #[test]
    fn local_expression_list_reports_the_failing_value_line() {
        let mut values = std::iter::repeat_with(|| number(7))
            .take(register_count() - 1)
            .collect::<Vec<_>>();
        values.push(number(13));
        let mut generator = generator(0);

        let (count, line) = register_error(generator.stmt(&Stmt::Local {
            first: 0,
            count: 1,
            values,
            origin: at(5),
        }));

        assert_eq!(count, register_count());
        assert_eq!(line, 13);
    }

    #[test]
    fn local_nil_reservation_reports_the_declaration_line() {
        let mut generator = generator(0);
        let (count, line) = register_error(generator.stmt(&Stmt::Local {
            first: 0,
            count: register_count(),
            values: Vec::new(),
            origin: at(17),
        }));

        assert_eq!(count, register_count());
        assert_eq!(line, 17);
    }

    #[test]
    fn concat_register_exhaustion_reports_the_operand_line() {
        let concat = expression(
            ExprKind::Concat {
                operands: vec![number(22), number(24)],
            },
            23,
        );
        let mut generator = generator(OPEN_COUNT - 2);

        let (count, line) = register_error(generator.expr(&concat));

        assert_eq!(count, register_count());
        assert_eq!(line, 24);
    }

    #[test]
    fn logical_register_exhaustion_reports_the_expression_line() {
        for kind in [
            ExprKind::And(vec![number(22), number(24)]),
            ExprKind::Or(vec![number(22), number(24)]),
        ] {
            let logical = expression(kind, 29);
            let mut generator = generator(OPEN_COUNT - 1);

            let (count, line) = register_error(generator.expr(&logical));

            assert_eq!(count, register_count());
            assert_eq!(line, 29);
        }
    }

    #[test]
    fn call_argument_register_exhaustion_reports_the_argument_line() {
        let call = CallSuffix {
            args: vec![number(31), number(32)],
            origin: at(19),
        };
        let mut generator = generator(OPEN_COUNT - 2);

        let (count, line) = register_error(generator.call(literal(1), &call));

        assert_eq!(count, register_count());
        assert_eq!(line, 31);
    }

    #[test]
    fn method_argument_register_exhaustion_reports_the_argument_line() {
        let method = MethodSuffix {
            name: 0,
            lookup_origin: at(19),
            args: vec![number(31), number(37)],
            origin: at(20),
        };
        let mut generator = generator(OPEN_COUNT - 4);

        let (count, line) = register_error(generator.method_call(literal(1), &method));

        assert_eq!(count, register_count());
        assert_eq!(line, 37);
        assert_eq!(generator.lines, vec![1, 19, 31]);
    }

    #[test]
    fn return_value_register_exhaustion_reports_the_value_line() {
        let values = [number(41), number(43)];
        let mut generator = generator(OPEN_COUNT - 1);

        let (count, line) = register_error(generator.return_stmt(&values, at(19)));

        assert_eq!(count, register_count());
        assert_eq!(line, 41);
    }

    #[test]
    fn constructor_register_exhaustion_keeps_its_instruction_line() {
        let table = expression(
            ExprKind::Table(Box::new(TableExpr {
                alloc: TableAlloc::Plain,
                items: vec![TableItem::Positional(number(48))],
            })),
            47,
        );
        let mut generator = generator(OPEN_COUNT - 2);

        let (count, line) = register_error(generator.expr(&table));

        assert_eq!(count, register_count());
        assert_eq!(line, 48);
        assert_eq!(generator.lines, vec![47]);
    }

    #[test]
    fn suffix_register_exhaustion_reports_the_receiver_line() {
        let mut index_generator = generator(OPEN_COUNT - 1);
        let index = Suffix::Index {
            key: number(54),
            origin: at(53),
        };
        let (count, line) = register_error(index_generator.suffix(literal(52), &index));
        assert_eq!(count, register_count());
        assert_eq!(line, 52);

        let mut field_generator = generator(OPEN_COUNT - 1);
        let field = Suffix::Field {
            name: 0,
            origin: at(59),
        };
        let (count, line) = register_error(field_generator.suffix(literal(58), &field));
        assert_eq!(count, register_count());
        assert_eq!(line, 58);
    }

    #[test]
    fn condition_comparison_register_exhaustion_reports_the_operand_line() {
        let condition = expression(
            ExprKind::Compare(Box::new(CompareChain {
                first: number(60),
                rest: vec![CompareLink {
                    op: CompareOp::Eq,
                    // A literal right operand takes no register, so the
                    // second register comes from an upvalue read.
                    rhs: expression(ExprKind::Upval(0), 62),
                    origin: at(61),
                }],
            })),
            4,
        );
        let mut generator = generator(OPEN_COUNT - 2);

        let (count, line) = register_error(generator.cond_false(&condition));

        assert_eq!(count, register_count());
        assert_eq!(line, 62);
    }

    #[test]
    fn condition_value_register_exhaustion_reports_the_expression_line() {
        let condition = expression(ExprKind::Upval(0), 63);
        let mut generator = generator(OPEN_COUNT - 1);

        let (count, line) = register_error(generator.cond_false(&condition));

        assert_eq!(count, register_count());
        assert_eq!(line, 63);
    }

    #[test]
    fn failed_reservation_preserves_emitted_lines() {
        let mut generator = generator(OPEN_COUNT - 1);
        generator.emit_at(Instr::load_bool(0, true), at(3));
        let value = generator
            .expr(&number(67))
            .expect("a literal itself needs no temporary register");

        let (count, line) = register_error(generator.next_reg(value));

        assert_eq!(count, register_count());
        assert_eq!(line, 67);
        assert_eq!(generator.lines, vec![3]);
    }

    /// A jump reaches exactly `MAX_JUMP_OFFSET` instructions forward; one
    /// further fails compilation rather than wrapping. No source this test
    /// could compile reaches that far without gigabytes of tree, so the
    /// patch is driven directly.
    #[test]
    fn jump_patching_rejects_offsets_past_the_encoding() {
        let mut generator = generator(0);
        let pc = generator.jump(at(1));
        let farthest = usize::try_from(MAX_JUMP_OFFSET).expect("the offset is positive") + 1;
        generator
            .patch(pc, farthest)
            .expect("the farthest encodable target patches");
        assert_eq!(generator.code[pc].sj(), MAX_JUMP_OFFSET);
        assert!(matches!(
            generator.patch(pc, farthest + 1),
            Err(CodegenError::JumpTooFar)
        ));
    }

    #[test]
    fn jump_offset_limit_is_symmetric() {
        let max = usize::try_from(MAX_JUMP_OFFSET).expect("the offset is positive");

        assert!(matches!(
            Generator::checked_jump_offset(0, max + 1),
            Ok(offset) if offset == MAX_JUMP_OFFSET
        ));
        assert!(matches!(
            Generator::checked_jump_offset(max - 1, 0),
            Ok(offset) if offset == -MAX_JUMP_OFFSET
        ));
        assert!(matches!(
            Generator::checked_jump_offset(0, max + 2),
            Err(CodegenError::JumpTooFar)
        ));
        assert!(matches!(
            Generator::checked_jump_offset(max, 0),
            Err(CodegenError::JumpTooFar)
        ));
    }
}
