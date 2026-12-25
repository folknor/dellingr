use super::*;
use std::convert::Infallible;

#[test]
fn bounded_corruption_sweep_exercises_loaded_data() {
    const MUTATIONS: usize = 96;
    let setup = crate::Program::compile(
        "t = { a = 1, b = 'two', c = { 3, 4, 5 } }; t.self = t",
        None,
    )
    .expect("data corpus compiles");
    let probe = crate::Program::compile("for k, v in pairs(t) do local copy = t[k] end", None)
        .expect("table probe compiles");
    for standard in [false, true] {
        let mut original = if standard { State::new() } else { State::raw() };
        original.load(&setup).expect("data chunk loads");
        original
            .call(crate::ArgCount::Fixed(0), crate::RetCount::Fixed(0))
            .expect("data chunk runs");
        let payload = SaveBuilder::new(&original).finish().expect("data captures");
        // Arbitrary admitted bytecode can contain free infinite loops. Keep
        // this executable mutation corpus data-only, so a budget bounds the
        // probe; bytecode admission has separate verifier rejection tests.
        assert!(payload.bytecode.is_empty());
        let bytes = encode_save(&payload).expect("data encodes");
        let mut seed = 0x5a17_2049_u64;
        // Include the unchanged seed so the exercise path cannot go untested
        // merely because every sampled mutation is rejected.
        for mutation in 0..=MUTATIONS {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let at = (seed as usize) % bytes.len();
            let mut edited = bytes.clone();
            match mutation % 4 {
                _ if mutation == MUTATIONS => {}
                0 => edited[at] ^= 1 << (mutation % 8),
                1 => edited[at] ^= 0xff,
                2 => {
                    let end = (at + 4).min(edited.len());
                    edited[at..end].fill(0xff);
                }
                _ => edited.truncate(at),
            }
            let Ok(mut loaded) =
                State::load_state(&edited, Box::new(crate::DefaultCallbacks), |_| {
                    Ok::<(), Infallible>(())
                })
            else {
                continue;
            };
            loaded.gc_collect();
            loaded.save_state().expect("admitted data resaves after GC");
            // A changed length or tag can reinterpret data as bytecode. Do
            // not execute that graph even if admission accepts it.
            let admitted = SaveBuilder::new(&loaded)
                .finish()
                .expect("admitted data captures");
            if standard && admitted.bytecode.is_empty() {
                // A mutated costing tag may admit an Off State, which
                // refuses a budget; the probe then runs unmetered.
                let _budgeted = loaded.set_cost_budget(1000);
                loaded
                    .load(&probe)
                    .expect("probe loads into admitted state");
                // Mutations may change a table into another valid value.
                // Both success and a normal Lua error must leave it saveable.
                let _result = loaded.call(crate::ArgCount::Fixed(0), crate::RetCount::Fixed(0));
                loaded.save_state().expect("exercised data resaves");
            }
        }
    }
}

fn empty_payload() -> SavePayload {
    SavePayload::empty(false)
}

fn env_record(
    token: &str,
    array_len: u64,
    array_slots: u32,
    entries: Vec<(SavedVal, SavedVal)>,
) -> SavedEnvRecord {
    SavedEnvRecord {
        token: token.to_owned(),
        table: SavedObject::Table {
            array_len,
            array_slots,
            entries,
            metatable: None,
        },
        pins: Vec::new(),
    }
}

/// The environment table `token` of `state`.
fn env_table(state: &State, token: &str) -> TablePtr {
    environment_tokens(state)
        .into_iter()
        .find(|(_, name)| *name == token)
        .expect("the token names an environment table")
        .0
}

#[test]
fn corrupt_environment_key_names_its_table() {
    let mut payload = empty_payload();
    let entries = vec![
        (SavedVal::Nil, SavedVal::Bool(true)),
        (SavedVal::Nil, SavedVal::Bool(true)),
    ];
    payload.env_tables = vec![
        env_record("first", 0, 0, Vec::new()),
        env_record("second", 0, 0, entries),
    ];
    assert!(matches!(
        verify::verify_payload(payload),
        Err(SnapshotError::CorruptArena {
            index: 1,
            location: SaveLocation::EnvironmentTable(1),
            reason: CorruptionReason::NilKey,
        })
    ));
}

#[test]
fn corrupt_metatable_names_its_owner_instead_of_zero() {
    let mut payload = empty_payload();
    payload.objects = vec![
        SavedObject::Table {
            array_len: 0,
            array_slots: 0,
            entries: Vec::new(),
            metatable: None,
        },
        SavedObject::Table {
            array_len: 0,
            array_slots: 0,
            entries: Vec::new(),
            metatable: Some(SavedVal::Bool(false)),
        },
    ];
    assert!(matches!(
        verify::verify_payload(payload),
        Err(SnapshotError::CorruptArena {
            index: 1,
            location: SaveLocation::Objects,
            reason: CorruptionReason::Table(TableCorruption::MetatableNotTable),
        })
    ));
}

#[test]
fn duplicate_string_arena_entries_are_refused() {
    // The first repeat is reported, before any reference to either entry is
    // checked: a table keyed by both ids would otherwise pass as two keys.
    let mut payload = empty_payload();
    payload.strings = vec![
        b"a".to_vec(),
        b"same".to_vec(),
        b"b".to_vec(),
        b"same".to_vec(),
        b"a".to_vec(),
    ];
    payload.objects = vec![SavedObject::Table {
        array_len: 0,
        array_slots: 0,
        entries: vec![
            (SavedVal::Str(1), SavedVal::Bool(true)),
            (SavedVal::Str(3), SavedVal::Bool(true)),
        ],
        metatable: None,
    }];
    assert!(matches!(
        verify::verify_payload(payload),
        Err(SnapshotError::CorruptArena {
            index: 3,
            location: SaveLocation::Strings,
            reason: CorruptionReason::Duplicate {
                entry: DuplicateEntry::String,
                form: KeyForm::Saved,
            },
        })
    ));
}

#[test]
fn duplicate_materialized_table_keys_are_refused() {
    let mut payload = empty_payload();
    payload.objects.push(SavedObject::Table {
        array_len: 0,
        array_slots: 0,
        entries: vec![
            (
                SavedVal::Fn("host.current".to_owned()),
                SavedVal::Bool(true),
            ),
            (
                SavedVal::Fn("host.legacy".to_owned()),
                SavedVal::Bool(false),
            ),
        ],
        metatable: None,
    });
    let bytes = encode_save(&payload).expect("forged table encodes");

    let result = State::load_state(&bytes, Box::new(crate::DefaultCallbacks), |state| {
        state.register_rust_fn("host.current", "host", |_| Ok(0))?;
        let entry = state
            .rust_fns
            .lookup("host.current")
            .expect("setup registered the current id");
        state.rust_fns.alias_for_snapshot_test("host.legacy", entry);
        Ok::<(), crate::error::Error>(())
    });
    assert!(matches!(
        result,
        Err(LoadError::Snapshot(SnapshotError::CorruptArena {
            index: 1,
            location: SaveLocation::TableEntries { object: 0 },
            reason: CorruptionReason::Duplicate {
                entry: DuplicateEntry::TableKey,
                form: KeyForm::Materialized,
            },
        }))
    ));
}

#[test]
fn unique_keys_report_the_first_repeat_inline_and_after_spilling() {
    for len in [3, INLINE_UNIQUE_KEYS, INLINE_UNIQUE_KEYS + 5] {
        let mut keys = UniqueKeys::new();
        for key in 0..len {
            assert!(keys.insert(key), "key {key} of {len} is new");
        }
        for key in 0..len {
            assert!(!keys.insert(key), "key {key} of {len} repeats");
        }
        assert!(keys.insert(len));
    }
}

#[test]
fn saved_keys_share_numeric_equality_and_compare_strings_by_id() {
    // String content equality is the arena's rule (equal entries are refused,
    // see `duplicate_string_arena_entries_are_refused`), so keys compare ids.
    let strings = vec![b"a".to_vec(), b"b".to_vec()];
    let location = SaveLocation::TableEntries { object: 3 };
    let zero = SavedVal::Num(0.0f64.to_bits());
    let negative_zero = SavedVal::Num((-0.0f64).to_bits());
    let (first, second) = (SavedVal::Str(0), SavedVal::Str(1));
    fn key<'a>(value: &'a SavedVal, strings: &[Vec<u8>]) -> ResolvedKey<'a> {
        let location = SaveLocation::TableEntries { object: 3 };
        value
            .table_key(strings, 2, location)
            .expect("valid test key")
    }
    assert!(key(&zero, &strings) == key(&negative_zero, &strings));
    assert!(key(&first, &strings) != key(&second, &strings));
    assert!(matches!(
        SavedVal::Str(2).table_key(&strings, 2, location.clone()),
        Err(SnapshotError::CorruptArena {
            index: 2,
            location: SaveLocation::Strings,
            reason: CorruptionReason::IdOutOfRange(SavedReference::TableKeyString),
        })
    ));
    for invalid in [SavedVal::Nil, SavedVal::Num(f64::NAN.to_bits())] {
        assert!(matches!(
            invalid.table_key(&strings, 2, location.clone()),
            Err(SnapshotError::CorruptArena {
                index: 2,
                location: SaveLocation::TableEntries { object: 3 },
                ..
            })
        ));
    }
}

#[test]
// Per-field coverage of `InFlight` lives in `inventory`'s tests; this checks
// the State-level reset also clears the host-held fields, and leaves nothing
// a save could tell apart from a pristine State.
fn reset_clears_in_flight_and_host_held_state() {
    let mut state = State::new();
    assert!(state.validate_quiescent().is_ok());
    let before = state
        .save_state()
        .expect("pristine state can be saved")
        .bytes;
    state.push_nil().expect("one value fits the test stack");
    state.in_flight.stack_bottom = 1;
    state.in_flight.pending_bytecode_caches.push(1);
    state.in_flight.rooted_values.push(Val::NIL);
    state
        .suspended_envs
        .push(super::super::global_env::SuspendedEnv::detached());
    state.in_flight.metamethod_depth = 1;
    state.in_flight.call_depth = 1;
    state.in_flight.native_call_depth = 1;
    assert_eq!(state.validate_quiescent(), Err(SaveError::NotQuiescent));
    state.reset_in_flight();
    assert!(state.validate_quiescent().is_ok());
    assert_eq!(
        state.save_state().expect("reset state can be saved").bytes,
        before
    );
}

#[test]
fn load_rechecks_environment_before_materialization() {
    let save = State::raw().save_state().expect("empty raw state saves");
    let result = State::load_state(&save.bytes, Box::new(crate::DefaultCallbacks), |state| {
        // Simulate a future internal installation path bypassing the
        // public open_libs guard. Host setup cannot do this directly.
        crate::lua_std::open_libs(state)?;
        state.capture_env_tables();
        Ok::<(), crate::error::Error>(())
    });
    assert!(matches!(result, Err(LoadError::EnvironmentMismatch)));
}

#[test]
fn canonical_environment_tokens_survive_load_without_renaming() {
    let state = State::new();
    let names: BTreeSet<&str> = environment_tokens(&state).into_values().collect();
    assert_eq!(
        names,
        BTreeSet::from([
            "math",
            "string",
            "table",
            "_G.metatable",
            "string.metatable"
        ])
    );
    let before = state
        .save_state()
        .expect("standard environment saves")
        .bytes;
    let loaded = State::load_state(&before, Box::new(crate::DefaultCallbacks), |_| {
        Ok::<(), Infallible>(())
    })
    .expect("standard environment loads");
    assert_eq!(
        loaded.save_state().expect("loaded environment saves").bytes,
        before
    );
}

#[test]
fn environment_fifo_snapshot_is_compact_and_byte_stable() {
    let mut original = State::new();
    let ptr = env_table(&original, "math");
    let mut table = original.heap.edit_table(ptr);
    for key in 1..=10_000 {
        table
            .insert(Val::num(f64::from(key)), Val::boolean(true))
            .unwrap();
        table.insert(Val::num(f64::from(key)), Val::NIL).unwrap();
    }
    table
        .insert(Val::num(10_001.0), Val::boolean(true))
        .unwrap();
    let before = original.save_state().expect("FIFO saves").bytes;
    assert!(
        before.len() < 10_000,
        "discarded prefix must not be encoded"
    );
    let loaded = State::load_state(&before, Box::new(crate::DefaultCallbacks), |_| {
        Ok::<(), Infallible>(())
    })
    .expect("FIFO loads");
    assert_eq!(
        loaded.save_state().expect("restored FIFO saves").bytes,
        before
    );
    let ptr = env_table(&loaded, "math");
    let table = loaded.heap.table(ptr);
    let (len, slots, entries) = table.snapshot_entries();
    assert_eq!(len, 10_001);
    assert_eq!(slots, 1);
    assert_eq!(entries[0], (Val::num(10_001.0), Val::boolean(true)));
}

#[test]
fn environment_empty_array_span_retains_logical_length() {
    let mut original = State::new();
    let ptr = env_table(&original, "math");
    let mut table = original.heap.edit_table(ptr);
    for key in 1..=10_000 {
        table
            .insert(Val::num(f64::from(key)), Val::boolean(true))
            .unwrap();
        table.insert(Val::num(f64::from(key)), Val::NIL).unwrap();
    }
    let before = original.save_state().expect("empty FIFO saves").bytes;
    assert!(
        before.len() < 10_000,
        "empty span must not encode its nil prefix"
    );
    let loaded = State::load_state(&before, Box::new(crate::DefaultCallbacks), |_| {
        Ok::<(), Infallible>(())
    })
    .expect("empty FIFO loads");
    assert_eq!(
        loaded.save_state().expect("empty FIFO resaves").bytes,
        before
    );
}

#[test]
fn environment_array_span_rejects_noncanonical_or_inconsistent_shapes() {
    let num = |n: f64| SavedVal::Num(n.to_bits());
    let live = SavedVal::Bool(true);
    let payload = |record| {
        let mut payload = empty_payload();
        payload.env_tables.push(record);
        payload
    };
    let valid = env_record("math", 1000, 1, vec![(num(1000.0), live.clone())]);
    assert!(verify::verify_payload(payload(valid)).is_ok());
    // A live hash entry inside the logical array, a span key that is not its
    // position, a nil endpoint, and a length past the array limit.
    let in_array = env_record("math", 1000, 0, vec![(num(999.0), live.clone())]);
    let wrong_key = env_record("math", 1000, 1, vec![(num(1001.0), live.clone())]);
    let nil_endpoint = env_record("math", 1000, 1, vec![(num(1000.0), SavedVal::Nil)]);
    let too_long = env_record("math", u64::MAX, 0, Vec::new());
    for record in [in_array, wrong_key, nil_endpoint, too_long] {
        assert!(matches!(
            verify::verify_payload(payload(record)),
            Err(SnapshotError::CorruptArena { .. })
        ));
    }
}

// Decode the same checked-in bytes the integration test compares with a live
// capture. Exhaustive enum matches make new wire variants require review.
#[test]
fn golden_payload_covers_persisted_graph_shapes() {
    let mut bytes = include_bytes!("../../../tests/fixtures/save_golden_current.bin").to_vec();
    // The golden pins its payload, not the cost-model header word: decode it
    // under the current cost model, as the integration round-trip test does.
    bytes[6..8].copy_from_slice(&COST_MODEL_VERSION.to_le_bytes());
    let mut decoder = Decoder::new(&bytes);
    decoder.read_magic_and_versions().expect("golden header");
    decoder
        .read_bytes(SnapshotField::EngineVersion)
        .expect("engine label");
    let payload = SavePayload::decode(&mut decoder).expect("golden payload");
    decoder.finish().expect("no trailing bytes");
    // Name all sections so a new payload section requires a coverage decision.
    let SavePayload {
        has_standard_environment,
        rng_state: _,
        cost: _,
        strings: _,
        bytecode,
        chunk_runtimes,
        upvalues: _,
        objects: _,
        globals: _,
        global_pins: _,
        globals_sealed: _,
        env_tables: _,
        next_format_pointer_id,
        format_pointer_ids: _,
    } = &payload;
    assert!(*has_standard_environment && *next_format_pointer_id > 1);
    for opcode in [
        Instr::OP_NEW_TABLE_TEMPLATE,
        Instr::OP_INIT_FIELD_PINNED,
        Instr::OP_NEW_TABLE_PRESIZED,
    ] {
        assert!(bytecode.iter().any(|chunk| {
            chunk
                .code
                .iter()
                .any(|&word| Instr::from_raw(word).opcode() == opcode)
        }));
    }
    // Runtime membership covers both nested cases: a chunk instantiated
    // without a surviving closure of its own, and one never instantiated.
    let closure_chunks: BTreeSet<u32> = payload
        .objects
        .iter()
        .filter_map(|object| match object {
            SavedObject::Closure { chunk, .. } => Some(*chunk),
            _ => None,
        })
        .collect();
    assert!(chunk_runtimes.iter().any(|id| !closure_chunks.contains(id)));
    assert!(chunk_runtimes.len() < bytecode.len());
    let mut values = [false; 7];
    let mut objects = [false; 4];
    let mut shared_upvalues = BTreeSet::new();
    let mut has_shared_cell = false;
    let mut has_tombstone = false;
    let mut visit = |value: &SavedVal| {
        values[match value {
            SavedVal::Nil => 0,
            SavedVal::Bool(_) => 1,
            SavedVal::Num(_) => 2,
            SavedVal::Str(_) => 3,
            SavedVal::Obj(_) => 4,
            SavedVal::Fn(_) => 5,
            SavedVal::EnvObj(_) => 6,
        }] = true;
    };
    for object in payload
        .objects
        .iter()
        .chain(std::iter::once(&payload.globals))
        .chain(payload.env_tables.iter().map(|record| &record.table))
    {
        match object {
            SavedObject::Table {
                array_slots,
                entries,
                metatable,
                ..
            } => {
                objects[0] = true;
                for (slot, (key, value)) in entries.iter().enumerate() {
                    visit(key);
                    visit(value);
                    // An array slot may hold a nil hole; only a hash slot with
                    // a live key and a nil value is a retained tombstone.
                    has_tombstone |= slot >= *array_slots as usize
                        && !matches!(key, SavedVal::Nil)
                        && matches!(value, SavedVal::Nil);
                }
                if let Some(value) = metatable {
                    visit(value);
                }
            }
            SavedObject::Closure { upvalues, .. } => {
                objects[1] = true;
                for id in upvalues {
                    has_shared_cell |= !shared_upvalues.insert(*id);
                }
            }
            SavedObject::GmatchIter {
                subject, pattern, ..
            } => {
                objects[2] = true;
                visit(subject);
                visit(pattern);
            }
            SavedObject::GmatchEmptyIter { .. } => objects[3] = true,
        }
    }
    for value in &payload.upvalues {
        visit(value);
    }
    assert!(values.into_iter().all(|seen| seen));
    assert!(objects.into_iter().all(|seen| seen));
    assert!(has_tombstone && has_shared_cell);
    assert!(payload.globals_sealed && !payload.global_pins.is_empty());
    let SavedObject::Table {
        entries: global_entries,
        ..
    } = &payload.globals
    else {
        panic!("the global table is saved as a table");
    };
    assert!(
        global_entries
            .iter()
            .any(|(key, _)| !matches!(key, SavedVal::Nil | SavedVal::Str(_))),
        "the golden needs a non-string global key"
    );
    assert!(!payload.strings.is_empty() && !payload.bytecode.is_empty());
    assert!(
        payload
            .format_pointer_ids
            .iter()
            .any(|(value, _)| matches!(value, SavedVal::Fn(_)))
    );
    // Every environment table is saved, whole: with and without a metatable,
    // with an array part, with tombstones, and with pins.
    let tokens: BTreeSet<&str> = payload
        .env_tables
        .iter()
        .map(|record| record.token.as_str())
        .collect();
    assert_eq!(
        tokens,
        BTreeSet::from([
            "math",
            "string",
            "table",
            "_G.metatable",
            "string.metatable"
        ])
    );
    let shapes = |record: &SavedEnvRecord| match &record.table {
        SavedObject::Table {
            array_slots,
            entries,
            metatable,
            ..
        } => (
            metatable.is_some(),
            *array_slots > 0,
            entries[*array_slots as usize..].iter().any(|(key, value)| {
                !matches!(key, SavedVal::Nil) && matches!(value, SavedVal::Nil)
            }),
        ),
        _ => panic!("an environment table is saved as a table"),
    };
    assert!(payload.env_tables.iter().any(|record| shapes(record).0));
    assert!(payload.env_tables.iter().any(|record| !shapes(record).0));
    assert!(payload.env_tables.iter().any(|record| shapes(record).1));
    assert!(payload.env_tables.iter().any(|record| shapes(record).2));
    assert!(
        payload
            .env_tables
            .iter()
            .all(|record| !record.pins.is_empty())
    );
    let verified = verify::verify_payload(payload).expect("golden verifies");
    // The golden covers a resumed iterator, an exhausted iterator and the
    // empty-pattern record.
    let payload = verified.into_inner();
    assert!(
        payload
            .objects
            .iter()
            .any(|object| matches!(object, SavedObject::GmatchIter { resumed: true, .. }))
    );
    // The unsuccessful search of "abc" advances to one past its end.
    assert!(payload.objects.iter().any(|object| matches!(
        object,
        SavedObject::GmatchIter {
            pos: 4,
            resumed: false,
            ..
        }
    )));
    assert!(
        payload
            .objects
            .iter()
            .any(|object| matches!(object, SavedObject::GmatchEmptyIter { .. }))
    );
}
