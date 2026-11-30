//! Lua's Table Library

use super::{BytesCopy, arg_integer, check_optional_type_named, check_type_named, opt_integer};
use crate::LuaType;
use crate::Result;
use crate::State;
use crate::cost_model::Charge;
use crate::error::{ArgDetail, LibraryError, LibraryFunction};
use crate::instr::{ArgCount, RetCount};
use crate::numeral::{MAX_EXACT_INTEGER, exact_i64, parse_lua_numeral};
use crate::vm::ConcatRead;

// `table.unpack` and global `unpack` are separate catalog entries, so they are
// distinct values with their own save ids whatever this wrapper compiles to
// (an optimizing build may merge it with the global's identical wrapper); the
// wrapper only gives the native-call inventory its own edge.
fn table_unpack_values(state: &mut State) -> crate::Result<u8> {
    crate::native_call!(
        "table_unpack_values->unpack_values",
        super::unpack_values(state)
    )
}

#[cfg(test)]
std::thread_local! {
    static RAW_MOVE_INTERRUPT_AFTER_COPIES: std::cell::Cell<Option<usize>> = const {
        std::cell::Cell::new(None)
    };
}

#[cfg(test)]
fn trigger_raw_move_interrupt_after_copies(copies: usize) {
    assert!(copies > 0, "the test hook requires at least one copy");
    RAW_MOVE_INTERRUPT_AFTER_COPIES.with(|remaining| remaining.set(Some(copies)));
}

// Trigger after a successful write so the next iteration's real safepoint
// observes the request.
#[cfg(test)]
fn trigger_raw_move_interrupt_after_copy(state: &State) {
    let should_trigger = RAW_MOVE_INTERRUPT_AFTER_COPIES.with(|remaining| match remaining.get() {
        Some(1) => {
            remaining.set(None);
            true
        }
        Some(copies) => {
            remaining.set(Some(copies - 1));
            false
        }
        None => false,
    });
    if should_trigger {
        state.interrupt().trigger();
    }
}

#[cfg(test)]
fn clear_raw_move_interrupt_test_hook() {
    RAW_MOVE_INTERRUPT_AFTER_COPIES.with(|remaining| remaining.set(None));
}

// Keep registration order: it determines table iteration and snapshot baselines.
// Each entry is named by its full catalog id; the `table` table key is the part
// after `table.` (`lua_std::CatalogSegment`).
pub(super) const TABLE_FUNCTIONS: &[(&str, crate::RustFunc)] = &[
    // table.insert(t, [pos,] value)
    // Inserts value at position pos in t, shifting elements up.
    // If pos is omitted, inserts at the end.
    //
    // Charges the events the call performs (docs/budget.md, "Native
    // charges"): an append is a length read, an `Add` and a `TableWrite`,
    // as `t[#t + 1] = v` is; an insert at a position is one `TableWrite` per
    // shifted element plus the value's. Each write is admitted one unit at a
    // time in shift order, so a budget crossed partway leaves the writes it
    // paid for, as the hand-written shift would.
    //
    // Both follow Lua 5.4: the length comes from `__len` and every read and
    // write goes through `__index`/`__newindex` (5.4's lua_geti/lua_seti). A
    // table whose metatable defines none of the three takes the in-place
    // storage shift instead; the two paths are observably identical there and
    // charge the same.
    ("table.insert", |state| {
        check_type_named(state, 1, LuaType::Table, "insert")?;
        let num_args = state.get_top();

        if state.has_sequence_metamethods(1)? {
            return crate::native_call!(
                "lib:table.insert->insert_through_metamethods",
                insert_through_metamethods(state, num_args)
            );
        }

        // The border is computed once here and handed to the storage shift.
        if num_args == 2 {
            // table.insert(t, value) - append at end
            let len = state.table_len(1)?;
            state.charge(Charge::Add, 1)?;
            state.charge(Charge::TableWrite, 1)?;
            state.sequence_insert(1, len + 1, len)?;
        } else if num_args == 3 {
            // table.insert(t, pos, value)
            let pos = arg_integer(state, 2, "insert")?;
            let len = state.table_len(1)?;
            let len_i = i64::try_from(len).expect("table length fits in i64");
            if !(1..=len_i + 1).contains(&pos) {
                return Err(position_out_of_bounds(state, "insert"));
            }
            let pos = usize::try_from(pos).expect("validated insertion position is positive");
            let writes = (len + 1 - pos) as u64 + 1;
            let paid = state.charge_units_admitted(Charge::TableWrite, writes)?;
            if paid < writes {
                // The shift's first `paid` writes, top down, then the
                // refusal: what the hand-written shift leaves.
                // bounded: fewer writes than the shift, itself bounded by
                // the table's array part.
                for step in 0..usize::try_from(paid).expect("fewer writes than the shift") {
                    state.raw_sequence_move(1, len - step, len + 1 - step)?;
                }
                return Err(state.budget_exceeded_error());
            }
            state.sequence_insert(1, pos, len)?;
        } else {
            return Err(state.library_error(LibraryError::WrongNumberOfArguments {
                function: LibraryFunction::Insert,
            }));
        }

        state.set_top(0)?;
        Ok(0)
    }),
    // table.remove(t [, pos])
    // Removes and returns the element at position pos.
    // If pos is omitted, removes the last element.
    //
    // Charges one `TableWrite` per shifted element plus the final clear,
    // which Lua makes even on an empty sequence (`t[0] = nil`), admitted as
    // table.insert's are.
    ("table.remove", |state| {
        check_type_named(state, 1, LuaType::Table, "remove")?;
        if state.has_sequence_metamethods(1)? {
            return crate::native_call!(
                "lib:table.remove->remove_through_metamethods",
                remove_through_metamethods(state)
            );
        }
        let len = state.table_len(1)?;
        let len_i = i64::try_from(len).expect("table length fits in i64");
        let pos = if let Some(pos) = opt_integer(state, 2, "remove")? {
            let valid = if len == 0 {
                pos == 0 || pos == 1
            } else {
                (1..=len_i + 1).contains(&pos)
            };
            if !valid {
                return Err(position_out_of_bounds(state, "remove"));
            }
            usize::try_from(pos).expect("validated removal position is nonnegative")
        } else {
            len
        };

        state.set_top(1)?;
        // Stack: [t]
        let shifted = if (1..=len).contains(&pos) {
            len - pos
        } else {
            0
        };
        let writes = shifted as u64 + 1;
        let paid = state.charge_units_admitted(Charge::TableWrite, writes)?;
        if paid < writes {
            // The shift's first `paid` writes, bottom up, then the refusal.
            // bounded: fewer writes than the shift, itself bounded by the
            // table's array part.
            for step in 0..usize::try_from(paid).expect("fewer writes than the shift") {
                state.raw_sequence_move(1, pos + step + 1, pos + step)?;
            }
            return Err(state.budget_exceeded_error());
        }
        state.sequence_remove(1, pos, len)?;
        // Stack: [t, removed_value]
        state.remove(1)?; // Remove table, leave value
        Ok(1)
    }),
    // table.sort(t [, comp]) - costs n (array length)
    // Sorts the array portion of t in place.
    // comp is an optional comparison function.
    // Follows Lua 5.4: a table whose metatable defines `__len`, `__index` or
    // `__newindex` is sorted through them (length, reads, then writes); any
    // other table takes the raw in-place sort. Both paths charge the length
    // of the original range (at least 1) before any comparator runs.
    ("table.sort", |state| {
        check_type_named(state, 1, LuaType::Table, "sort")?;
        // A non-function comparator is a script bug, so report it for short
        // tables too instead of letting it surface only after the table grows.
        // This matches Lua 5.2; Lua 5.4 accepts the call with fewer than two
        // elements. This choice is deliberate; see docs/compatibility.md.
        let has_comp = check_optional_type_named(state, 2, LuaType::Function, "sort")?;

        if state.has_sequence_metamethods(1)? {
            return crate::native_call!(
                "lib:table.sort->sort_through_metamethods",
                sort_through_metamethods(state, has_comp)
            );
        }

        // Cost is charged inside table_sort BEFORE the comparator runs / the
        // table is mutated, so an exhausted budget blocks the sort.
        // The raw path writes the sorted snapshot back as a whole. Comparator
        // writes to array entries may be overwritten, and a metatable attached
        // during comparison is not used for that writeback. Lua leaves these
        // re-entrant mutations unspecified, so they are not a compatibility
        // guarantee.
        crate::native_call!("lib:table.sort->table_sort", state.table_sort(1, has_comp))?;
        state.set_top(0)?;
        Ok(0)
    }),
    // table.unpack(list [, i [, j]])
    // Returns list[i], list[i+1], ..., list[j].
    // Default: i=1, j=#list
    ("table.unpack", table_unpack_values),
    // table.pack(...)
    // Returns a new table with all arguments stored into keys 1, 2, etc.
    // and with a field "n" with the total number of arguments.
    //
    // Charges what `{n = select("#", ...), ...}` does, in its order: a
    // `NewTable`, the `n` field's `TableWrite`, then one `ArrayElement` per
    // value, those at once as a constructor's array batch is.
    ("table.pack", |state| {
        let num_args = state.top_isize();
        state.charge_pack(num_args.unsigned_abs() as u64)?;
        state.pack_arguments()?;

        // Move the table into slot 1 and drop the arguments in one truncate,
        // instead of O(n^2) remove-from-bottom shuffling.
        if num_args > 0 {
            state.replace(1)?;
            state.set_top(1)?;
        }

        Ok(1)
    }),
    // table.concat(list [, sep [, i [, j]]])
    // Returns list[i]..sep..list[i+1]..sep..list[j].
    // Default: sep="", i=1, j=#list
    // Follows Lua 5.4: `#list` honours `__len` (evaluated even when j is
    // given, as 5.4 does) and elements are read through `__index`. Lua 5.2
    // reads raw.
    ("table.concat", |state| {
        check_type_named(state, 1, LuaType::Table, "concat")?;
        let len = crate::native_call!(
            "lib:table.concat->sequence_len",
            sequence_len(state, 1, LibraryFunction::Concat)
        )?;

        // An owned copy, so the separator's slot is dropped (and it can be
        // collected) during `__index` as before; a short one, the usual
        // case, is copied into a stack array without an allocation.
        // A given separator is a piece between every two elements, an
        // explicit "" included, as `a .. "" .. b` joins it; an omitted or
        // nil one joins the elements directly.
        let separated = !state.is_none_or_nil(2)?;
        let sep = if separated {
            if state.typ(2) != LuaType::Number {
                check_type_named(state, 2, LuaType::String, "concat")?;
            }
            let sep = BytesCopy::of_string_or_number(state, 2)?;
            if state.typ(2) == LuaType::Number {
                // Rendered once, here.
                state.charge(Charge::NumberToText, 1)?;
            }
            sep
        } else {
            BytesCopy::new(b"")
        };
        let sep = sep.as_slice();

        let i = opt_integer(state, 3, "concat")?.unwrap_or(1);
        let j = opt_integer(state, 4, "concat")?.unwrap_or(len);

        state.set_top(1)?;

        // Charges (docs/budget.md, "String costs"): one `NumberToText` per
        // number element as it is read and rendered, then, once the result
        // is built, one `Join` per boundary between its pieces, one unit at
        // a time, as the single chain `t[i] .. sep .. t[i + 1]` charges.
        // Bytes read and joined are free.
        if i > j {
            state.set_top(0)?;
            state.push_bytes(b"")?;
            return Ok(1);
        }

        // Keys past +-2^53 would round onto each other as f64 keys; refuse
        // such ranges as table.move, insert and remove do.
        check_sequence_keys(state, i, j, LibraryFunction::Concat)?;
        let elements = (j - i).unsigned_abs() + 1;
        let joins = if separated {
            2 * (elements - 1)
        } else {
            elements - 1
        };

        let mut result = state.take_result_buffer();
        for idx in i..=j {
            // The range is the script's number, not storage it allocated.
            state.poll_interrupt()?;
            if idx > i {
                let next = crate::limits::checked_string_growth(result.len(), sep.len())?;
                result.reserve(next - result.len());
                result.extend_from_slice(sep);
            }
            // A raw hit, or a miss with no `__index`, appends straight from
            // the table; only a miss that needs the handler goes through the
            // stack, its result rooted there while its bytes are appended.
            let mut read = state.concat_append_raw(1, idx, &mut result)?;
            if matches!(read, ConcatRead::NeedsIndex) {
                state.push_number(idx as f64)?;
                crate::native_call!(
                    "lib:table.concat->get_table_unguarded",
                    state.get_table_unguarded(1)
                )?;
                read = state.concat_append_top(&mut result)?;
                state.pop(1)?;
            }
            // Reference wording (5.4.7, and the installed 5.2 agrees): the
            // element's type and its index, not the generic concatenation
            // TypeError, which loses the index.
            match read {
                ConcatRead::Invalid(value_type) => {
                    return Err(state.library_error(LibraryError::InvalidConcatValue {
                        value_type,
                        index: idx,
                    }));
                }
                ConcatRead::Appended { number: true } => {
                    state.charge(Charge::NumberToText, 1)?;
                }
                ConcatRead::Appended { number: false } | ConcatRead::NeedsIndex => {}
            }
        }

        state.charge_units(Charge::Join, joins)?;
        state.set_top(0)?;
        state.push_result_buffer(result)?;
        Ok(1)
    }),
    // table.move(a1, f, e, t [, a2]) - one `TableWrite` per copied element
    // Moves elements from table a1 to table a2 (or a1 if not given).
    // Copies a1[f..e] to a2[t..t+(e-f)]. Returns a2.
    // Follows Lua 5.4 (the function is absent in 5.2): reads go through
    // `__index` and writes through `__newindex`. When neither table's
    // metatable defines `__len`, `__index` or `__newindex`, both sides are
    // accessed raw, which is observably the same.
    ("table.move", |state| {
        check_type_named(state, 1, LuaType::Table, "move")?;
        let f = arg_integer(state, 2, "move")?;
        let e = arg_integer(state, 3, "move")?;
        let t = arg_integer(state, 4, "move")?;

        // Determine destination table (a2 or a1)
        let has_a2 = check_optional_type_named(state, 5, LuaType::Table, "move")?;
        let dest_idx: isize = if has_a2 { 5 } else { 1 };

        let count = if f <= e {
            // These are Lua's reference guards. Besides matching its error
            // behavior, they prove the count and destination key arithmetic
            // below cannot overflow.
            if !(f > 0 || e < i64::MAX + f) {
                return Err(super::argument_error(
                    state,
                    3,
                    "move",
                    ArgDetail::TooManyElementsToMove,
                ));
            }
            let count = e - f + 1;
            if t > i64::MAX - count + 1 {
                return Err(super::argument_error(
                    state,
                    4,
                    "move",
                    ArgDetail::DestinationWrapAround,
                ));
            }
            count
        } else {
            0
        };

        // dellingr numbers are f64, so a range is representable only if every
        // key in it stays distinct. A singleton can still be exact above 2^53.
        if count > 0 {
            let dest_last = t + (count - 1);
            if !(check_integer_key_range(f, e) && check_integer_key_range(t, dest_last)) {
                return Err(state.library_error(LibraryError::IntegerKeyRangeExceeded {
                    function: LibraryFunction::Move,
                }));
            }
        }

        let honour_meta = count > 0
            && (state.has_sequence_metamethods(1)?
                || (has_a2 && state.has_sequence_metamethods(dest_idx)?));

        // Copy elements (if any). Same-table moves that shift the range right
        // must copy backwards so earlier writes do not clobber later reads.
        let same_table = count > 0 && state.raw_equal(1, dest_idx);
        let backwards = same_table && t > f && t <= e;
        if count == 0 {
            // No copy, no write: an empty range charges nothing, as an empty
            // hand-written copy loop does.
        } else if honour_meta {
            // A handler can fail during a read or write, so each copy's
            // `TableWrite` is admitted between its read and its store
            // (`move_element`).
            for step in 0..count {
                let i = if backwards { count - 1 - step } else { step };
                // Before the charge, so an interruption has paid only for
                // the copies attempted.
                state.poll_gc_checkpoint()?;
                crate::native_call!(
                    "lib:table.move->move_element:metamethods",
                    move_element(state, f + i, t + i, dest_idx, honour_meta)
                )?;
            }
        } else {
            // Charge raw copies in one batch for both finite and unlimited
            // budgets, with the outcome of charging one unit per copy: a
            // budget that runs out mid-range still copies the elements it
            // paid for (in copy order) before failing, exactly as the
            // per-element loop would. cost_used and the partial mutation
            // therefore do not depend on whether a budget is configured, and
            // the hot copy loop carries no budget checks.
            let admitted = state
                .charge_meter(Charge::TableWrite)
                .consume_units_admitted(
                    u64::try_from(count).expect("a nonempty move count is positive"),
                );
            let paid = i64::try_from(admitted).expect("admitted units never exceed the move count");
            let paid_all = paid == count;
            // The range is the script's number, so each copy is a safepoint.
            // The whole range stays prepaid, keeping every uninterrupted
            // outcome as before; an interruption leaves `cost_used` counting
            // copies it paid for but never made.
            if backwards {
                for step in 0..paid {
                    let i = count - 1 - step;
                    state.poll_gc_checkpoint()?;
                    crate::native_call!(
                        "lib:table.move->move_element:raw-backward",
                        move_element(state, f + i, t + i, dest_idx, false)
                    )?;
                    #[cfg(test)]
                    trigger_raw_move_interrupt_after_copy(state);
                }
            } else {
                for i in 0..paid {
                    state.poll_gc_checkpoint()?;
                    crate::native_call!(
                        "lib:table.move->move_element:raw-forward",
                        move_element(state, f + i, t + i, dest_idx, false)
                    )?;
                    #[cfg(test)]
                    trigger_raw_move_interrupt_after_copy(state);
                }
            }
            if !paid_all {
                return Err(state.budget_exceeded_error());
            }
        }

        // Return destination table - push it first, then clear below it
        state.push_value(dest_idx)?;
        // Now move it to position 1 and clear rest
        state.replace(1)?;
        state.set_top(1)?;
        Ok(1)
    }),
];

pub(crate) fn open_table(state: &mut State) -> Result<()> {
    state.new_table_with_capacity(super::TABLE_LIBRARY_CAPACITY)?;
    super::install_library_functions(state, super::TABLE_SEGMENT)?;

    // Set the table table as a global
    state.pop_to_global("table")?;
    Ok(())
}

/// Check a sequence of integer keys that will be converted to f64. A single
/// key can be exact above 2^53, while a longer range must stay within the
/// largest interval where every integer is exactly representable.
fn check_integer_key_range(first: i64, last: i64) -> bool {
    if first == last {
        exact_i64(first as f64) == Some(first)
    } else {
        (-MAX_EXACT_INTEGER..=MAX_EXACT_INTEGER).contains(&first)
            && (-MAX_EXACT_INTEGER..=MAX_EXACT_INTEGER).contains(&last)
    }
}

/// Reject positions that would round when converted to numeric keys. A
/// singleton may lie outside +-2^53 if that particular integer is exact;
/// a range needs every intervening integer to be exact as well.
pub(super) fn check_sequence_keys(
    state: &State,
    first: i64,
    last: i64,
    function: LibraryFunction,
) -> Result<()> {
    if !check_integer_key_range(first, last) {
        return Err(state.library_error(LibraryError::IntegerKeyRangeExceeded { function }));
    }
    Ok(())
}

/// Copies `src[src_key]` into `dest[dest_key]`, where the source table is at
/// stack index 1 and the destination at `dest_idx`. With `honour_meta` the read
/// goes through `__index` and the write through `__newindex`; without it both
/// are raw. Leaves the stack as it found it.
fn move_element(
    state: &mut State,
    src_key: i64,
    dest_key: i64,
    dest_idx: isize,
    honour_meta: bool,
) -> Result<()> {
    // Both keys were checked for exact f64 representation before this call.
    state.push_number(dest_key as f64)?;
    state.push_number(src_key as f64)?;
    if honour_meta {
        crate::native_call!(
            "move_element->get_table_unguarded",
            state.get_table_unguarded(1)
        )?;
        // The copy's write, admitted after its source read and before its
        // store, as `a2[t] = a1[f]` admits it.
        state.charge(Charge::TableWrite, 1)?;
        crate::native_call!("move_element->set_index", set_index(state, dest_idx))
    } else {
        state.get_table_raw(1)?;
        state.set_table_raw(dest_idx)
    }
}

/// Lua 5.4's `luaL_len` for the table at stack index `idx`: calls `__len`
/// when the metatable defines it, else returns the raw border. The
/// metamethod's result must be a number or numeral string with an exact
/// integer value; `function` names the caller in the error raised otherwise.
///
/// The handler lookup and its call window are `State::length_or_push_len_call`,
/// which shares the window routine with the VM's `#`; only the call and the
/// result conversion live here. The border is computed only when no handler
/// replaces it.
pub(super) fn sequence_len(
    state: &mut State,
    idx: isize,
    function: LibraryFunction,
) -> Result<i64> {
    if let Some(border) = state.length_or_push_len_call(idx)? {
        return Ok(crate::saturate::saturating_cast(border));
    }
    crate::native_call!(
        "sequence_len->call_unguarded",
        state.call_unguarded(ArgCount::Fixed(2), RetCount::Fixed(1))
    )?;
    // Lua's length dispatch passes the operand twice, and luaL_len converts
    // the result with lua_tointegerx, including numeral strings.
    let len = match state.typ(-1) {
        LuaType::Number => exact_i64(state.to_number(-1)?),
        LuaType::String => {
            // The parse `tonumber` would make of the handler's result.
            state.charge(Charge::TextToNumber, 1)?;
            parse_lua_numeral(state.to_bytes(-1)?).and_then(exact_i64)
        }
        _ => None,
    };
    state.pop(1)?;
    len.ok_or_else(|| state.library_error(LibraryError::ObjectLengthNotInteger { function }))
}

/// Lua 5.4's `lua_seti`/`lua_settable` for library code: does `t[k] = v`
/// with `t` at the positive stack index `table_idx` and `k`, `v` on top of the
/// stack, honouring `__newindex` (function or table chain). Pops `k` and `v`.
///
/// Uses the VM's assignment dispatch so nested library and bytecode handlers
/// share the same depth limit. Both operands stay rooted until dispatch ends.
fn set_index(state: &mut State, table_idx: isize) -> Result<()> {
    crate::native_call!(
        "set_index->set_table_unguarded",
        state.set_table_unguarded(table_idx)
    )
}

/// `table.insert` for a table with sequence metamethods, following Lua 5.4's
/// `tinsert`: length via `__len`, shifts through `__index`/`__newindex`.
/// Charges the raw path's events, each write admitted after its source
/// read and before its store, as the hand-written `t[i] = t[i - 1]` is.
fn insert_through_metamethods(state: &mut State, num_args: usize) -> Result<u8> {
    let first_empty = crate::native_call!(
        "insert_through_metamethods->sequence_len",
        sequence_len(state, 1, LibraryFunction::Insert)
    )?
    .wrapping_add(1);
    // Lua evaluates the length even when the argument count is invalid.
    if num_args != 2 && num_args != 3 {
        return Err(state.library_error(LibraryError::WrongNumberOfArguments {
            function: LibraryFunction::Insert,
        }));
    }
    let pos = if num_args == 3 {
        let pos = arg_integer(state, 2, "insert")?;
        // 5.4's unsigned check: for nonnegative lengths,
        // 1 <= pos <= first_empty.
        if pos.wrapping_sub(1).cast_unsigned() >= first_empty.cast_unsigned() {
            return Err(position_out_of_bounds(state, "insert"));
        }
        pos
    } else {
        // The append's `#t + 1`, made before its key is checked.
        state.charge(Charge::Add, 1)?;
        first_empty
    };
    // A negative length can admit pos > first_empty, where only pos is written.
    check_sequence_keys(state, pos, first_empty.max(pos), LibraryFunction::Insert)?;
    check_shift_distance(
        state,
        first_empty.saturating_sub(pos),
        LibraryFunction::Insert,
    )?;
    let mut i = first_empty;
    while i > pos {
        // `__len` chose the distance, and table handlers call no Lua.
        state.poll_interrupt()?;
        state.push_number(i as f64)?;
        state.push_number((i - 1) as f64)?;
        crate::native_call!(
            "insert_through_metamethods->get_table_unguarded",
            state.get_table_unguarded(1)
        )?;
        state.charge(Charge::TableWrite, 1)?;
        crate::native_call!(
            "insert_through_metamethods->set_index:shift",
            set_index(state, 1)
        )?;
        i -= 1;
    }
    state.push_number(pos as f64)?;
    // The value is the last argument: index 3 with a position, else 2.
    state.push_value(if num_args == 3 { 3 } else { 2 })?;
    state.charge(Charge::TableWrite, 1)?;
    crate::native_call!(
        "insert_through_metamethods->set_index:value",
        set_index(state, 1)
    )?;
    state.set_top(0)?;
    Ok(0)
}

/// `table.remove` for a table with sequence metamethods, following Lua 5.4's
/// `tremove`. Charges the raw path's events, each write admitted after its
/// source read and before its store.
fn remove_through_metamethods(state: &mut State) -> Result<u8> {
    let size = crate::native_call!(
        "remove_through_metamethods->sequence_len",
        sequence_len(state, 1, LibraryFunction::Remove)
    )?;
    let mut pos = opt_integer(state, 2, "remove")?.unwrap_or(size);
    // 5.4's unsigned check: for nonnegative lengths, pos == size or
    // 1 <= pos <= size + 1. A negative length also admits negative positions.
    if pos != size && pos.wrapping_sub(1).cast_unsigned() > size.cast_unsigned() {
        return Err(position_out_of_bounds(state, "remove"));
    }
    check_sequence_keys(state, pos, size.max(pos), LibraryFunction::Remove)?;
    // Before reading the removed value or invoking any shift handler.
    check_shift_distance(state, size.saturating_sub(pos), LibraryFunction::Remove)?;
    state.set_top(1)?;
    state.push_number(pos as f64)?;
    crate::native_call!(
        "remove_through_metamethods->get_table_unguarded:removed",
        state.get_table_unguarded(1)
    )?; // Stack: [t, removed]
    while pos < size {
        // `__len` chose the distance, and table handlers call no Lua.
        state.poll_interrupt()?;
        state.push_number(pos as f64)?;
        state.push_number((pos + 1) as f64)?;
        crate::native_call!(
            "remove_through_metamethods->get_table_unguarded:shift",
            state.get_table_unguarded(1)
        )?;
        state.charge(Charge::TableWrite, 1)?;
        crate::native_call!(
            "remove_through_metamethods->set_index:shift",
            set_index(state, 1)
        )?;
        pos += 1;
    }
    state.push_number(pos as f64)?;
    state.push_nil()?;
    state.charge(Charge::TableWrite, 1)?;
    crate::native_call!(
        "remove_through_metamethods->set_index:clear",
        set_index(state, 1)
    )?;
    state.remove(1)?;
    Ok(1)
}

/// `table.sort` for a table with sequence metamethods, following Lua 5.4's
/// `sort`: length via `__len`, elements read through `__index` and written
/// back through `__newindex`. The elements are sorted in a segment of the
/// State's rooted buffer (`State::with_sort_segment`), which stays rooted as
/// a whole through the reads, the sort and the writeback, so handlers and a
/// comparator can force a collection. Both paths use the same heap sort and
/// comparison routine, so equal inputs have the same order and comparator
/// call sequence. The charge is the original length, at least 1, paid before
/// any read beyond `__len` or comparator call.
///
/// While `__index` runs, the stack holds the arguments and the key; while
/// `__newindex` runs, the arguments, the key and the value.
fn sort_through_metamethods(state: &mut State, has_comp: bool) -> Result<u8> {
    let len = crate::native_call!(
        "sort_through_metamethods->sequence_len",
        sequence_len(state, 1, LibraryFunction::Sort)
    )?;
    let n = state.checked_table_sort_len(len)?;
    state.charge(Charge::TableSort, len.max(1).cast_unsigned())?;
    if len < 2 {
        state.set_top(0)?;
        return Ok(0);
    }
    state.set_top(if has_comp { 2 } else { 1 })?;
    state.with_sort_segment(|state, base| {
        for i in 1..=len {
            // `__len` chose the count, and table handlers call no Lua.
            state.poll_interrupt()?;
            state.push_number(i as f64)?;
            crate::native_call!(
                "sort_through_metamethods->get_table_unguarded",
                state.get_table_unguarded(1)
            )?;
            state.pop_into_sort_segment()?;
        }
        crate::native_call!(
            "sort_through_metamethods->table_sort_rooted",
            state.table_sort_rooted(base, n, has_comp)
        )?;

        for index in 0..n {
            state.poll_interrupt()?;
            state.push_number((index + 1) as f64)?;
            state.push_sort_segment_value(base, index)?;
            crate::native_call!(
                "sort_through_metamethods->set_table_unguarded",
                state.set_table_unguarded(1)
            )?;
        }
        Ok(())
    })?;
    state.set_top(0)?;
    Ok(0)
}

/// Bound the shifts of a metamethod-path `table.insert` or `table.remove`
/// independently of their per-write charges, before any shift handler runs. The
/// exclusive limit is the one `table.sort` uses; the error names `function`.
/// A distance of zero or less (an append, or a negative `__len`) always passes.
fn check_shift_distance(state: &State, distance: i64, function: LibraryFunction) -> Result<()> {
    if distance >= crate::limits::TABLE_SORT_MAX_LEN {
        return Err(state.library_error(LibraryError::SequenceShiftTooLarge { function }));
    }
    Ok(())
}

fn position_out_of_bounds(state: &State, func_name: &str) -> crate::error::Error {
    super::argument_error(state, 2, func_name, ArgDetail::PositionOutOfBounds)
}

#[cfg(test)]
mod tests {
    use super::{clear_raw_move_interrupt_test_hook, trigger_raw_move_interrupt_after_copies};
    use crate::error::ErrorKind;
    use crate::{ArgCount, Charge, CostModel, Costing, LuaType, Program, RetCount, State};

    #[test]
    fn raw_move_polls_interrupt_after_an_exact_number_of_copies() {
        const COPY_COUNT: usize = 5;

        let model = CostModel::zero().with(Charge::TableWrite, 1);
        let mut state = State::builder().costing(Costing::Metered(model)).build();

        let setup = Program::compile("source = {[1] = 42, [5] = 99} dest = {}", None)
            .expect("the table setup compiles");
        state.load(&setup).expect("the table setup loads");
        state
            .call(ArgCount::Fixed(0), RetCount::Fixed(0))
            .expect("the tables are initialized");

        let source = format!("table.move(source, 1, {COPY_COUNT}, 1, dest)");
        let move_program = Program::compile(&source, None).expect("the move call compiles");
        state.load(&move_program).expect("the move call loads");

        let before = state.cost_used();
        trigger_raw_move_interrupt_after_copies(1);
        let result = state.call(ArgCount::Fixed(0), RetCount::Fixed(0));
        clear_raw_move_interrupt_test_hook();

        let error = result.expect_err("the raw move polls after its first copy");
        assert!(matches!(error.kind(), ErrorKind::Interrupted), "{error}");
        assert_eq!(state.cost_used() - before, COPY_COUNT as u64);

        state.interrupt().reset();
        let inspect = Program::compile("return dest[1], dest[5]", None)
            .expect("the destination inspection compiles");
        state
            .load(&inspect)
            .expect("the destination inspection loads");
        state
            .call(ArgCount::Fixed(0), RetCount::Fixed(2))
            .expect("the destination inspection runs");
        assert_eq!(
            state.to_number(-2).expect("the first copy is numeric"),
            42.0
        );
        assert_eq!(state.typ(-1), LuaType::Nil);
    }
}
