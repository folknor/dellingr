//! Byte limits on source names, snapshot function ids and diagnostic
//! function names: each boundary is accepted, and one byte more is rejected
//! (or, for function names, truncated). A registered global's name is held
//! to the string limit, rejected before anything registers.

use dellingr::error::ErrorKind;
use dellingr::limits::MAX_SOURCE_NAME_BYTES;
use dellingr::{Program, State};

#[test]
fn source_names_accept_the_limit_and_reject_one_more_byte() {
    let mut name = vec![b's'; MAX_SOURCE_NAME_BYTES];
    name[MAX_SOURCE_NAME_BYTES - 1] = 0xff;
    let program = Program::compile("error('boundary')", Some(&name))
        .expect("source name at the limit compiles");
    assert_eq!(program.source_name(), Some(name.as_slice()));
    let mut too_long = name.clone();
    too_long.push(b's');
    let error = Program::compile("return 1", Some(&too_long))
        .expect_err("oversized source name is rejected");
    assert!(matches!(
        error.kind(),
        ErrorKind::SourceNameSizeExceeded { size, limit }
            if *size == MAX_SOURCE_NAME_BYTES + 1 && *limit == MAX_SOURCE_NAME_BYTES
    ));
    // The name is bounded before the source is examined: an oversized name
    // wins over a malformed source.
    let error = Program::compile("local =", Some(&too_long))
        .expect_err("oversized source name is rejected first");
    assert!(matches!(
        error.kind(),
        ErrorKind::SourceNameSizeExceeded { .. }
    ));

    let mut state = State::new();
    state
        .load(&program)
        .expect("load accepts the source-name boundary");
    // A boundary-length source name must also survive saving.
    #[cfg(feature = "snapshot")]
    {
        // Only a reachable closure carries its chunk into the snapshot.
        state
            .set_global("boundary")
            .expect("loaded chunk is rooted");
        let error = restored_call_error(&state, "boundary");
        assert_eq!(error.source_name(), Some(name.as_slice()));
        assert_eq!(
            error.stack_trace()[0].source.as_deref(),
            Some(name.as_slice())
        );
    }
}

#[cfg(feature = "snapshot")]
#[test]
fn registration_limits_are_checked_before_mutation() {
    fn callback(_: &mut State) -> dellingr::Result<u8> {
        Ok(0)
    }

    let mut state = State::new();
    let before = state.save_state().expect("initial state saves").bytes;
    let id = "f".repeat(dellingr::limits::MAX_SAVE_IDENTIFIER_BYTES);
    let error = state
        .register_rust_fn(&format!("{id}f"), "callback", callback)
        .expect_err("oversized function id is rejected");
    assert!(matches!(
        error.kind(),
        ErrorKind::FunctionIdSizeExceeded { size, limit }
            if *size == dellingr::limits::MAX_SAVE_IDENTIFIER_BYTES + 1
                && *limit == dellingr::limits::MAX_SAVE_IDENTIFIER_BYTES
    ));
    assert_eq!(
        error.kind().to_string(),
        format!(
            "function id size {} exceeds limit {}",
            dellingr::limits::MAX_SAVE_IDENTIFIER_BYTES + 1,
            dellingr::limits::MAX_SAVE_IDENTIFIER_BYTES
        )
    );
    assert_eq!(
        state
            .save_state()
            .expect("rejected registration preserves state")
            .bytes,
        before
    );
    state
        .set_global_named_rust_fn("callback", &id, callback)
        .expect("function id at the limit registers");
    state.save_state().expect("boundary function id saves");
}

/// The global name is checked as `set_global` checks it, before the id is
/// registered: a rejected name leaves the id free, which save bytes alone
/// cannot show, since an unreachable registration saves nothing.
#[cfg(feature = "snapshot")]
#[test]
fn an_oversized_global_name_registers_nothing() {
    fn callback(_: &mut State) -> dellingr::Result<u8> {
        Ok(0)
    }

    let mut state = State::new();
    let before = state.save_state().expect("initial state saves").bytes;
    let name = "n".repeat(dellingr::limits::MAX_STRING_BYTES + 1);
    let error = state
        .set_global_named_rust_fn(&name, "host.callback", callback)
        .expect_err("oversized global name is rejected");
    assert!(matches!(
        error.kind(),
        ErrorKind::StringSizeExceeded { size, limit }
            if *size == dellingr::limits::MAX_STRING_BYTES + 1
                && *limit == dellingr::limits::MAX_STRING_BYTES
    ));
    assert_eq!(state.registered_rust_fn("host.callback"), None);
    assert_eq!(
        state
            .save_state()
            .expect("rejected name preserves state")
            .bytes,
        before
    );
    let handle = state
        .set_global_named_rust_fn("callback", "host.callback", callback)
        .expect("the id is still free");
    assert_eq!(state.registered_rust_fn("host.callback"), Some(handle));
}

#[cfg(feature = "snapshot")]
fn restored_call_error(state: &State, name: &str) -> dellingr::error::Error {
    let mut restored = crate::support::reload(state);
    restored.get_global(name).expect("global lookup succeeds");
    let error = restored
        .call(dellingr::ArgCount::Fixed(0), dellingr::RetCount::Fixed(0))
        .expect_err("the restored function raises");
    assert!(matches!(error.kind(), ErrorKind::ScriptError { .. }));
    error
}

#[cfg(feature = "snapshot")]
#[test]
fn long_function_identifiers_remain_executable_and_savable() {
    let prefix = "f".repeat(dellingr::limits::MAX_CHUNK_NAME_BYTES);
    let name = format!("{prefix}g");
    let source = format!(
        "function {name}(ok) if ok then return 7 end error('boundary') end; return {name}(true)"
    );
    let mut state = State::new();
    crate::support::eval(&mut state, source, 1);
    assert_eq!(
        state.to_number(-1).expect("function returned a number"),
        7.0
    );
    state.pop(1).expect("call result is on the stack");

    // Lookup needs the whole identifier. Only the diagnostic name is cut.
    let error = restored_call_error(&state, &name);
    assert_eq!(
        error.stack_trace()[0].function_name.as_deref(),
        Some(prefix.as_str())
    );
}
