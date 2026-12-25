use crate::support::PushNewRustFn;
use dellingr::error::ErrorKind;
use dellingr::{ArgCount, Program, RetCount, State};

fn arm(state: &mut State) -> dellingr::Result<u8> {
    state.interrupt().trigger();
    Ok(0)
}

#[test]
fn interrupted_back_edges_report_the_listed_instruction() {
    for (source, line, opcode) in [
        ("arm()\nwhile true do end\nreturn 17", 2, "JMP -1"),
        ("arm()\nwhile true do\nend\nreturn 17", 3, "JMP -1"),
        ("arm()\nwhile true do\n local x = 1\nend", 3, "JMP -2"),
        ("arm()\nwhile true do\n local x = 1 + 2\nend", 3, "JMP -3"),
        ("arm()\nrepeat until\n false\nreturn 17", 3, "JMP -1"),
        ("local x = false\narm()\nrepeat until\n x", 4, "TEST_FALSE"),
        ("arm()\nrepeat until 1\n < 0", 3, "BR_LT_RK"),
        ("arm()\nrepeat until not (1\n < 2)", 3, "JMP"),
        ("arm()\nrepeat until true and\n false", 3, "JMP -1"),
        (
            "arm()\nrepeat\n local x = 1\n local function f() return x end\nuntil x\n < 0",
            6,
            "TEST_FALSE",
        ),
    ] {
        let program = Program::compile(source, None).expect("loop fixture compiles");
        let listing = program.disassemble().to_string();
        assert!(
            listing.contains(&format!("line {line}  {opcode}")),
            "{listing}"
        );
        let mut state = State::new();
        state.push_new_rust_fn(arm).expect("callback fits");
        state.set_global("arm").expect("arm is writable");
        state.load(&program).expect("loop fixture loads");
        let error = state
            .call(ArgCount::Fixed(0), RetCount::Fixed(0))
            .expect_err("the first backward transfer polls the interrupt");
        assert!(matches!(error.kind(), ErrorKind::Interrupted), "{error}");
        assert_eq!(error.line_num(), line, "{listing}");
        assert_eq!(error.stack_trace()[0].line, line, "{listing}");
        // Instruction context is reserved for internal VM errors.
        assert!(error.vm_fault().is_none());
    }
}

#[test]
fn listing_preserves_sources_of_deferred_values_and_synthetic_edges() {
    for (source, row) in [
        ("while true do end\nreturn 17", "[0] line 1  JMP -1"),
        ("repeat until false\n", "[0] line 1  JMP -1"),
        ("local x = 42\nreturn x", "line 1  LOAD_NUM"),
        ("local x\nlocal y\nreturn x", "line 1  LOAD_NIL 0 2"),
        ("local x = 1\nlocal y = x\nreturn y", "line 2  MOVE"),
        ("local x = print\nreturn x", "line 1  GET_BUILTIN"),
        (
            "local x\nreturn function()\n local y = x\n return y end",
            "line 3  GET_UPVAL",
        ),
        ("while true do\n break\nend", "line 2  JMP +1"),
        ("return 1\n + 2", "line 1  LOAD_NUM"),
        ("return 1\n + 2", "line 2  ADD_RK"),
        ("return true and\n 'ok'", "line 2  LOAD_STR"),
    ] {
        let listing = Program::compile(source, None)
            .expect("listing fixture compiles")
            .disassemble()
            .to_string();
        assert!(listing.contains(row), "{row} missing from {listing}");
    }
}
