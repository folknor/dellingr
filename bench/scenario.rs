//! Shared by the standalone harness and the registration checks. Preparing a
//! fixture runs SETUP once and never enters the measured repetition loop.
use std::path::Path;

use dellingr::{ArgCount, FieldName, LuaType, Program, RetCount, State};

pub(super) fn chunk_name(script_path: &Path) -> &[u8] {
    script_path.as_os_str().as_encoded_bytes()
}

/// The line a workload carries to have the harness install its host
/// functions before the chunk runs. Workloads without it see the plain
/// `State::new()` environment, so their globals and costs are unchanged.
const HOST_RECORDS_DIRECTIVE: &[u8] = b"-- Harness host: records";

pub(super) fn wants_host_records(source: &[u8]) -> bool {
    source
        .split(|&b| b == b'\n')
        .any(|line| line.trim_ascii_end() == HOST_RECORDS_DIRECTIVE)
}

fn host_decode(state: &mut State) -> dellingr::Result<u8> {
    let (sum, _) = decode(state)?;
    state.push_number(sum)?;
    Ok(1)
}

pub(super) fn install_host_records(state: &mut State) -> dellingr::Result<()> {
    let handle = state.add_rust_fn("_host_decode", host_decode)?;
    state.push_rust_fn(handle)?;
    state.set_global("_host_decode")
}

/// The line prefix that makes a file a Rust-driven scenario rather than a
/// `_bench` workload: `-- Harness scenario: <kind>`, exactly one whole line.
const SCENARIO_DIRECTIVE: &[u8] = b"-- Harness scenario:";
/// Upper bound on a scenario's `count`, so a typo cannot run for days and
/// the count converts to `u32` and `f64` exactly.
const MAX_SCENARIO_COUNT: u32 = 100_000_000;

/// What a scenario's driver does with `count` operations after the file's
/// top level has run. A kind's name is part of the measurement's identity:
/// a stored run pairs with another only through the pinned file, so a
/// change to what a kind does is a new kind name, never an edit under the
/// old one (an older binary would run the old work under the same name).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ScenarioKind {
    /// `State::new()` then drop: construction and teardown of a standard
    /// State.
    StateNew,
    /// `Program::compile` of the `source` string the file built, dropping
    /// each Program: parse and codegen without `State::load`.
    Compile,
    /// The file's `chunk_source` compiled `chunks` times as distinct
    /// Programs and run once each (each roots a closure), then `count`
    /// explicit full collections with automatic collection off: the
    /// per-collection work proportional to retained runtimes.
    ManyChunks,
    /// `State::invoke(&step, (i, 0.5))` returning one number.
    InvokeTyped,
    /// The stack sequence for the same call: push two numbers,
    /// `call_anchor`, `to_number`, `pop`.
    InvokeStack,
    /// Typed calls whose Lua step calls back into Rust to update a record.
    Records,
    /// `State::save_state` of the graph the file built, retaining the
    /// outputs in batches for comparison and disposal outside WARM.
    SnapshotSave,
    /// `State::load_state` of this build's own save of the file's graph,
    /// dropping each restored State (teardown included).
    SnapshotLoad,
}

pub(super) const SCENARIO_KINDS: &[(&str, ScenarioKind)] = &[
    ("state_new_v2", ScenarioKind::StateNew),
    ("compile_v2", ScenarioKind::Compile),
    ("many_chunks_v2", ScenarioKind::ManyChunks),
    ("invoke_typed_v2", ScenarioKind::InvokeTyped),
    ("invoke_stack_v2", ScenarioKind::InvokeStack),
    ("records_v2", ScenarioKind::Records),
    ("snapshot_save_v2", ScenarioKind::SnapshotSave),
    ("snapshot_load_v2", ScenarioKind::SnapshotLoad),
];

impl ScenarioKind {
    pub(super) fn name(self) -> &'static str {
        SCENARIO_KINDS
            .iter()
            .find(|(_, kind)| *kind == self)
            .map(|(name, _)| *name)
            .expect("every kind is listed in SCENARIO_KINDS")
    }

    pub(super) fn needs_snapshot(self) -> bool {
        matches!(self, Self::SnapshotSave | Self::SnapshotLoad)
    }
}

/// The scenario a file declares: `None` for an ordinary `_bench` workload,
/// an error for a malformed or repeated directive or an unknown kind (exact
/// match only, so a renamed kind never falls through to another driver).
pub(super) fn scenario_kind(source: &[u8]) -> Result<Option<ScenarioKind>, String> {
    let mut found = None;
    for line in source.split(|&b| b == b'\n') {
        let line = line.trim_ascii_end();
        let Some(name) = line.strip_prefix(SCENARIO_DIRECTIVE) else {
            continue;
        };
        let name = name
            .strip_prefix(b" ")
            .ok_or_else(|| "expected `-- Harness scenario: <kind>`".to_owned())?;
        if found.is_some() {
            return Err("a scenario file declares one `-- Harness scenario:` line".to_owned());
        }
        let name =
            std::str::from_utf8(name).map_err(|_| "the scenario kind is not UTF-8".to_owned())?;
        let kind = SCENARIO_KINDS
            .iter()
            .find(|(known, _)| *known == name)
            .map(|(_, kind)| *kind)
            .ok_or_else(|| format!("unknown scenario kind `{name}`"))?;
        found = Some(kind);
    }
    Ok(found)
}

/// Reads and clears the file's `count` global: a positive integer no larger
/// than `MAX_SCENARIO_COUNT`. Clearing it keeps the scale dial out of any
/// snapshot the scenario takes.
fn take_count(state: &mut State) -> Result<u32, String> {
    let count = global_count(state, "count")?;
    state.push_nil().map_err(|e| e.to_string())?;
    state.set_global("count").map_err(|e| e.to_string())?;
    Ok(count)
}

fn global_bytes(state: &mut State, name: &str) -> Result<Vec<u8>, String> {
    state.get_global(name).map_err(|e| e.to_string())?;
    let bytes = state
        .to_bytes(-1)
        .map(<[u8]>::to_vec)
        .map_err(|_| format!("this scenario needs a string global `{name}`"))?;
    state.pop(1).map_err(|e| e.to_string())?;
    Ok(bytes)
}

fn global_count(state: &mut State, name: &str) -> Result<u32, String> {
    state.get_global(name).map_err(|e| e.to_string())?;
    let value = state
        .to_number(-1)
        .map_err(|_| format!("this scenario needs a numeric global `{name}`"))?;
    state.pop(1).map_err(|e| e.to_string())?;
    if !(value >= 1.0 && value <= f64::from(MAX_SCENARIO_COUNT) && value.fract() == 0.0) {
        return Err(format!(
            "`{name}` must be an integer from 1 to {MAX_SCENARIO_COUNT}, got {value}"
        ));
    }
    Ok(value as u32)
}

fn anchored_function(state: &mut State, name: &str) -> Result<dellingr::Anchor, String> {
    state.get_global(name).map_err(|e| e.to_string())?;
    state
        .anchor_function()
        .map_err(|_| format!("this scenario needs a global function `{name}`"))
}

/// The fields `_host_decode` and `_update` read, one descriptor per field:
/// the way a host decodes the same fields of many records.
static X: FieldName = FieldName::new("x");
static Y: FieldName = FieldName::new("y");
static VX: FieldName = FieldName::new("vx");
static VY: FieldName = FieldName::new("vy");
static HP: FieldName = FieldName::new("hp");
static PLAYER: FieldName = FieldName::new("player");
static KIND: FieldName = FieldName::new("kind");
static ALIVE: FieldName = FieldName::new("alive");

/// Decode eight own fields in one batch. Both callbacks return the Lua
/// fallback's sum. The updating callback also needs the original x.
fn decode(state: &State) -> dellingr::Result<(f64, f64)> {
    let (x, y, vx, vy, hp, player, kind, alive): (f64, f64, f64, f64, f64, u32, &str, bool) =
        state.raw_fields(1, (&X, &Y, &VX, &VY, &HP, &PLAYER, &KIND, &ALIVE))?;
    let kind_len = kind.len() as f64;
    let sum = x + y + vx + vy + hp + f64::from(player) + kind_len + f64::from(u8::from(alive));
    Ok((sum, x))
}

fn update(state: &mut State) -> dellingr::Result<u8> {
    let (value, x) = decode(state)?;
    state.push_string("x")?;
    state.push_number(x + 1.0)?;
    state.set_table_raw(1)?;
    state.push_number(value)?;
    Ok(1)
}

pub(super) const SNAPSHOT_SOURCE: &str = "snapshot fixture";

/// Runs the chunk's top level: the scenario's fixture.
fn run_scenario_setup(state: &mut State, source: &[u8], name: &[u8]) -> Result<(), String> {
    let program = Program::compile(source, Some(name)).map_err(|e| format!("parse error: {e}"))?;
    state.load(&program).map_err(|e| e.to_string())?;
    state
        .call(ArgCount::Fixed(0), RetCount::Fixed(0))
        .map_err(|e| format!("setup error: {e}"))
}

pub(super) fn preflight(
    kind: ScenarioKind,
    state: &mut State,
    source: &[u8],
    path: &Path,
) -> Result<(u32, Prepared), String> {
    if kind == ScenarioKind::ManyChunks {
        // Keep the cache prune cadence independent of automatic GC.
        state.gc_disable_auto();
    }
    if kind == ScenarioKind::Records {
        let handle = state
            .add_rust_fn("_update", update)
            .map_err(|e| e.to_string())?;
        state.push_rust_fn(handle).map_err(|e| e.to_string())?;
        state.set_global("_update").map_err(|e| e.to_string())?;
    }
    // Saved closures retain the chunk name. Give both snapshot drivers
    // the same source identity regardless of checkout root or scale.
    let name = if kind.needs_snapshot() {
        SNAPSHOT_SOURCE.as_bytes()
    } else {
        chunk_name(path)
    };
    run_scenario_setup(state, source, name)?;
    let count = take_count(state)?;
    state.get_global("verify").map_err(|e| e.to_string())?;
    let verifier_type = state.typ(-1);
    state.pop(1).map_err(|e| e.to_string())?;
    let verify = match verifier_type {
        LuaType::Function => true,
        LuaType::Nil => false,
        _ => return Err("expected a function for `verify`".to_owned()),
    };
    Ok((count, prepare(kind, state, verify)?))
}

pub(super) enum Prepared {
    StateNew,
    Compile(Vec<u8>),
    ManyChunks(u32),
    Invoke {
        step: dellingr::Anchor,
        height: usize,
        kind: ScenarioKind,
    },
    #[cfg(not(feature = "snapshot"))]
    SnapshotFixture,
    #[cfg(feature = "snapshot")]
    Snapshot {
        bytes: Vec<u8>,
        verify: bool,
        save: bool,
    },
}

fn prepare(kind: ScenarioKind, state: &mut State, verify: bool) -> Result<Prepared, String> {
    match kind {
        ScenarioKind::StateNew => Ok(Prepared::StateNew),
        ScenarioKind::Compile => Ok(Prepared::Compile(global_bytes(state, "source")?)),
        ScenarioKind::ManyChunks => {
            let chunk_source = global_bytes(state, "chunk_source")?;
            let chunks = global_count(state, "chunks")?;
            for _ in 0..chunks {
                // A Program compiled on its own is a runtime of its own.
                let program = Program::compile(&chunk_source, Some(b"scenario chunk"))
                    .map_err(|e| format!("chunk_source does not compile: {e}"))?;
                state.load(&program).map_err(|e| e.to_string())?;
                state
                    .call(ArgCount::Fixed(0), RetCount::Fixed(0))
                    .map_err(|e| format!("chunk error: {e}"))?;
            }
            // Settle: free the setup's garbage before the measured loop.
            state.gc_collect();
            Ok(Prepared::ManyChunks(chunks))
        }
        ScenarioKind::InvokeTyped | ScenarioKind::InvokeStack | ScenarioKind::Records => {
            if kind == ScenarioKind::Records && !verify {
                return Err("the record scenario requires a verifier".to_owned());
            }
            Ok(Prepared::Invoke {
                step: anchored_function(state, "step")?,
                height: state.get_top(),
                kind,
            })
        }
        ScenarioKind::SnapshotSave | ScenarioKind::SnapshotLoad => {
            state.gc_collect();
            #[cfg(not(feature = "snapshot"))]
            {
                // The default corpus still exercises the fixture. Only the
                // snapshot build can prepare the reference save.
                Ok(Prepared::SnapshotFixture)
            }
            #[cfg(feature = "snapshot")]
            {
                let bytes = save_bytes(state)?;
                if bytes.is_empty() {
                    return Err("empty reference save".to_owned());
                }
                Ok(Prepared::Snapshot {
                    bytes,
                    verify,
                    save: kind == ScenarioKind::SnapshotSave,
                })
            }
        }
    }
}

#[cfg(feature = "snapshot")]
pub(super) fn save_bytes(state: &State) -> Result<Vec<u8>, String> {
    state
        .save_state()
        .map(|save| save.bytes)
        .map_err(|e| format!("save failed: {e}"))
}
