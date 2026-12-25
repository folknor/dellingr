//! Every process the integration tests start is constructed here: the CLI
//! binary Cargo built for this test run, and the reference Lua interpreters
//! the example corpus is compared against. A `brokkr.toml` textlint rule keeps
//! `Command` construction out of every other Rust file. (Not named `cli`: no
//! module may share a subject's name, see `corpus::test_conventions`.)

use std::ffi::OsStr;
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Output, Stdio};
#[cfg(unix)]
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

#[cfg(unix)]
const SCRIPT_LIMITS: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/scripts/lib.sh"));

// The CLI's output prefixes, as `src/main.rs` prints them.
/// Prefix of an error the CLI prints.
pub(crate) const ERROR_PREFIX: &str = "Error: ";
/// Prefix of the CLI's cost summary line.
pub(crate) const COST_USED_PREFIX: &str = "Cost used: ";

/// The probe's deadline. It prints one line, so this only has to outlast a
/// loaded host; it is well inside brokkr's per-test cap, so a hung probe fails
/// the test that ran it instead of stopping the run.
const PROBE_DEADLINE: Duration = Duration::from_secs(5);
/// The probe's output limit, far above the one line it prints.
const PROBE_OUTPUT_LIMIT: usize = 1024;

/// Asks the CLI which snapshot shape it was built with and refuses a binary
/// whose shape differs from this test harness (see `super::dellingr_bin`).
/// Going through `command()` would re-enter `dellingr_bin` while it initialises.
pub(super) fn probe_snapshot_shape(binary: &str) -> Result<(), String> {
    let mut command = Command::new(binary);
    command.arg("--internal-snapshot-shape");
    let run = capture(
        &mut command,
        PROBE_OUTPUT_LIMIT,
        Deadline::after(PROBE_DEADLINE),
    )
    .map_err(|error| format!("CLI snapshot shape probe: {error}"))?;
    let status = match run.end {
        End::Exited(status) => status,
        End::Cut(Cut::OutputExceeded) => {
            return Err(format!(
                "CLI snapshot shape probe printed more than {PROBE_OUTPUT_LIMIT} bytes: {:?}",
                String::from_utf8_lossy(&run.stdout)
            ));
        }
        End::Cut(Cut::Unfinished | Cut::CaptureUnfinished(_)) => {
            return Err(format!(
                "CLI snapshot shape probe did not finish within {}s",
                PROBE_DEADLINE.as_secs()
            ));
        }
    };
    let stdout = String::from_utf8_lossy(&run.stdout);
    let stderr = String::from_utf8_lossy(&run.stderr);
    if !status.success() || !run.stderr.is_empty() {
        return Err(format!(
            "CLI snapshot shape probe failed ({status}): stdout {stdout:?}, stderr {stderr:?}"
        ));
    }
    let expected = if cfg!(feature = "snapshot") {
        "snapshot=1\n"
    } else {
        "snapshot=0\n"
    };
    if stdout != expected {
        return Err(format!(
            "Cargo-built CLI snapshot shape differs from the test harness ({stdout:?}, \
             expected {expected:?}); rebuild this shape"
        ));
    }
    Ok(())
}

fn command() -> Command {
    let mut command = Command::new(super::dellingr_bin());
    command.current_dir(Path::new(env!("CARGO_MANIFEST_DIR")));
    command
}

/// A CLI command with the stress-test address-space cap applied on Unix.
pub(crate) fn limited_command() -> Command {
    #[cfg(unix)]
    {
        let mut command = command();
        apply_limits(&mut command, None);
        command
    }
    #[cfg(not(unix))]
    command()
}

/// A reference interpreter the example corpus is compared against.
#[cfg(not(feature = "hotpath"))]
#[derive(Clone, Copy)]
pub(crate) enum ReferenceLua {
    Lua52,
    Lua54,
}

#[cfg(not(feature = "hotpath"))]
impl ReferenceLua {
    /// Every reference, in the order the corpus runs them.
    pub(crate) const ALL: [Self; 2] = [Self::Lua52, Self::Lua54];

    /// The executable, resolved from `PATH`. `scripts/check_tools.py` pins
    /// the version each name must report.
    pub(crate) fn program(self) -> &'static str {
        match self {
            Self::Lua52 => "lua5.2",
            Self::Lua54 => "lua5.4",
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Lua52 => "Lua 5.2",
            Self::Lua54 => "Lua 5.4",
        }
    }
}

/// A command running `script` under the reference interpreter `lua`.
///
/// The reference runs from the manifest directory, as the CLI does, under
/// `LC_ALL=C` (dellingr's character classes are fixed ASCII, while reference
/// Lua follows the locale) and with `-E`, so `LUA_INIT` and `LUA_PATH` cannot
/// change what it does. On Unix it gets the CLI's address-space cap and
/// `RLIMIT_NPROC` 0: it cannot create a process, so `os.execute` and
/// `io.popen` fail, and a script cannot leave a descendant behind that holds
/// its output pipes or outlives the test. (The CLI needs no such limit: it has
/// no `os` or `io` library, so it cannot start a process at all.) The process
/// limit does not bind a process running as uid 0, so a root run is refused
/// rather than left uncontained. A non-root process with CAP_SYS_RESOURCE or
/// CAP_SYS_ADMIN in its ambient set is the one configuration that would still
/// escape it; it is unsupported.
#[cfg(not(feature = "hotpath"))]
pub(crate) fn reference_command(lua: ReferenceLua, script: &Path) -> Result<Command, String> {
    #[cfg(unix)]
    {
        // SAFETY: getuid and geteuid take no arguments, cannot fail and touch
        // no memory the caller owns.
        let privileged = unsafe { libc::getuid() == 0 || libc::geteuid() == 0 };
        if privileged {
            return Err(format!(
                "refusing to run {} as uid 0: RLIMIT_NPROC cannot stop it starting processes",
                lua.label()
            ));
        }
    }
    let mut command = Command::new(lua.program());
    command
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")))
        .env("LC_ALL", "C")
        .arg("-E")
        .arg(script);
    #[cfg(unix)]
    apply_limits(&mut command, Some(0));
    Ok(command)
}

/// Applies the address-space cap and, when `processes` is given, the
/// `RLIMIT_NPROC` limit to the child before it executes.
#[cfg(unix)]
fn apply_limits(command: &mut Command, processes: Option<libc::rlim_t>) {
    use std::os::unix::process::CommandExt;

    let address_space = address_space_limit();
    // SAFETY: The hook only invokes setrlimit with valid captured values and
    // reports its OS error. It does not allocate, acquire locks, or access
    // mutable process state after fork.
    unsafe {
        command.pre_exec(move || {
            let limit = |value| libc::rlimit {
                rlim_cur: value,
                rlim_max: value,
            };
            // Each rlimit is valid for the duration of its system call, and
            // setrlimit reads it synchronously.
            if libc::setrlimit(libc::RLIMIT_AS, &limit(address_space)) != 0 {
                return Err(io::Error::last_os_error());
            }
            if let Some(processes) = processes
                && libc::setrlimit(libc::RLIMIT_NPROC, &limit(processes)) != 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

#[cfg(unix)]
fn address_space_limit() -> libc::rlim_t {
    // process-global: cache the source limit and inherited hard cap for this test process.
    static LIMIT_BYTES: OnceLock<libc::rlim_t> = OnceLock::new();

    *LIMIT_BYTES.get_or_init(|| {
        let limit_kb = SCRIPT_LIMITS
            .lines()
            .find_map(|line| line.strip_prefix("readonly TEST_LIMIT_KB="))
            .unwrap_or_else(|| panic!("scripts/lib.sh must define TEST_LIMIT_KB"));
        let limit_kb = match limit_kb.parse::<u64>() {
            Ok(limit_kb) => limit_kb,
            Err(_) => panic!("scripts/lib.sh TEST_LIMIT_KB must be an unsigned integer"),
        };
        let limit_bytes = match limit_kb.checked_mul(1024) {
            Some(limit_bytes) => limit_bytes,
            None => panic!("scripts/lib.sh TEST_LIMIT_KB is too large"),
        };
        let limit_bytes = match libc::rlim_t::try_from(limit_bytes) {
            Ok(limit_bytes) => limit_bytes,
            Err(_) => panic!("scripts/lib.sh TEST_LIMIT_KB does not fit in libc::rlim_t"),
        };
        let mut inherited_limits = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };

        // SAFETY: `inherited_limits` is a valid writable rlimit for this call.
        if unsafe { libc::getrlimit(libc::RLIMIT_AS, &mut inherited_limits) } != 0 {
            panic!(
                "could not read inherited address-space limit: {}",
                io::Error::last_os_error()
            );
        }

        limit_bytes.min(inherited_limits.rlim_max)
    })
}

/// A point in time the processes of a test must finish by.
///
/// The harness reads the host clock only to bound its own child processes,
/// which affects no Lua-visible value.
#[expect(
    clippy::disallowed_types,
    reason = "Bounding test processes needs the host clock; no Lua-visible value depends on it."
)]
#[derive(Copy)]
pub(crate) struct Deadline(std::time::Instant);

// Written out because a derived `Clone` names the field type in generated code
// that the expectation on the struct does not cover.
impl Clone for Deadline {
    fn clone(&self) -> Self {
        *self
    }
}

#[expect(
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "Bounding test processes needs the host clock; no Lua-visible value depends on it."
)]
impl Deadline {
    /// The deadline `budget` from now.
    pub(crate) fn after(budget: Duration) -> Self {
        Self(std::time::Instant::now() + budget)
    }

    /// The time left, or `None` once the deadline has passed.
    pub(crate) fn remaining(self) -> Option<Duration> {
        self.0
            .checked_duration_since(std::time::Instant::now())
            .filter(|left| !left.is_zero())
    }

    pub(crate) fn passed(self) -> bool {
        self.remaining().is_none()
    }
}

/// How a captured process ended.
pub(crate) enum End {
    /// All configured pipe workers finished and the exit was observed in time.
    Exited(ExitStatus),
    /// The capture was cut short; the process has been reaped.
    Cut(Cut),
}

/// Why a capture was cut short.
pub(crate) enum Cut {
    /// Its combined stdout and stderr passed the output limit.
    OutputExceeded,
    /// Its exit was not observed by the deadline.
    Unfinished,
    /// An exit status was available when checking an incomplete capture.
    CaptureUnfinished(ExitStatus),
}

/// A process's end and the output read from it (everything, after a clean
/// exit; what had arrived, after a cut).
pub(crate) struct Captured {
    pub(crate) end: End,
    pub(crate) stdout: Vec<u8>,
    pub(crate) stderr: Vec<u8>,
}

/// The polling interval of the one wait that has no event to block on: both
/// output streams have closed, which normally means the process has exited,
/// and only the exit status is not visible yet. A process that closed both
/// streams and kept running is polled at this interval until the deadline.
const EXIT_POLL: Duration = Duration::from_millis(1);

enum PipeEvent {
    Exceeded,
    Finished(usize, io::Result<()>),
}

const STREAM_NAMES: [&str; 3] = ["stdout", "stderr", "stdin"];

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ClosedPipe {
    Stdout,
    Stderr,
}

fn output_pipe(closed: bool) -> io::Result<Stdio> {
    if closed {
        let (reader, writer) = io::pipe()?;
        drop(reader);
        Ok(writer.into())
    } else {
        Ok(Stdio::piped())
    }
}

/// Own the child from spawn through reaping, including partial pipe setup.
/// Normal returns report cleanup errors alongside the original failure.
struct ChildGuard {
    child: Child,
    reaped: bool,
}

impl ChildGuard {
    fn spawn(command: &mut Command) -> Result<Self, String> {
        let child = command
            .spawn()
            .map_err(|error| format!("could not start: {error}"))?;
        Ok(Self {
            child,
            reaped: false,
        })
    }

    fn poll(&mut self) -> Result<Option<ExitStatus>, String> {
        let status = self
            .child
            .try_wait()
            .map_err(|error| format!("could not check the process: {error}"))?;
        self.reaped = status.is_some();
        Ok(status)
    }

    fn stop(&mut self) -> Result<(), String> {
        if self.reaped {
            return Ok(());
        }
        if let Err(error) = self.child.kill() {
            // A concurrent exit can make kill fail. Reap it if available,
            // but never block waiting on a live child we could not kill.
            return match self.poll() {
                Ok(Some(_)) => Ok(()),
                Ok(None) => Err(format!("could not stop the process: {error}")),
                Err(check) => Err(format!("could not stop the process: {error}; {check}")),
            };
        }
        self.child
            .wait()
            .map_err(|error| format!("could not reap the stopped process: {error}"))?;
        self.reaped = true;
        Ok(())
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        // Also covers unwinding and retries a failed explicit cleanup.
        if let Err(error) = self.stop() {
            #[expect(
                clippy::disallowed_methods,
                reason = "The harness must report a failed child cleanup even during unwinding."
            )]
            let mut stderr = io::stderr();
            drop(writeln!(stderr, "child cleanup failed: {error}"));
        }
    }
}

/// A worker reports completion after dropping its pipe. Keep the handles
/// until then, including when a later worker could not start.
#[derive(Default)]
struct Pipes {
    workers: [Option<JoinHandle<()>>; 3],
}

impl Pipes {
    fn connect(
        &mut self,
        child: &mut Child,
        source: Option<&[u8]>,
        closed: Option<ClosedPipe>,
        buffers: &[Arc<Mutex<Vec<u8>>>; 2],
        output_limit: usize,
        sender: &mpsc::Sender<PipeEvent>,
    ) -> Result<(), String> {
        let total = Arc::new(AtomicUsize::new(0));
        if closed != Some(ClosedPipe::Stdout) {
            let stdout = child.stdout.take().ok_or("missing stdout pipe")?;
            self.start(
                0,
                sender,
                reader(stdout, &buffers[0], &total, output_limit, sender),
            )?;
        }
        if closed != Some(ClosedPipe::Stderr) {
            let stderr = child.stderr.take().ok_or("missing stderr pipe")?;
            self.start(
                1,
                sender,
                reader(stderr, &buffers[1], &total, output_limit, sender),
            )?;
        }
        if let Some(source) = source {
            // A synchronous write can fill stdin before the deadline is
            // checked. The writer participates in the same wait as readers.
            let mut stdin = child.stdin.take().ok_or("missing stdin pipe")?;
            let bytes = source.to_vec();
            self.start(2, sender, move || match stdin.write_all(&bytes) {
                // Argument rejection and the input cap can close stdin early.
                Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(()),
                result => result,
            })?;
        }
        Ok(())
    }

    fn start(
        &mut self,
        stream: usize,
        sender: &mpsc::Sender<PipeEvent>,
        work: impl FnOnce() -> io::Result<()> + Send + 'static,
    ) -> Result<(), String> {
        let events = sender.clone();
        let worker = std::thread::Builder::new()
            .spawn(move || {
                drop(events.send(PipeEvent::Finished(stream, work())));
            })
            .map_err(|error| format!("could not start {} worker: {error}", STREAM_NAMES[stream]))?;
        self.workers[stream] = Some(worker);
        Ok(())
    }

    fn pending(&self) -> bool {
        self.workers.iter().any(Option::is_some)
    }

    fn join(&mut self, stream: usize) -> Result<(), String> {
        let name = STREAM_NAMES[stream];
        let worker = self.workers[stream]
            .take()
            .ok_or_else(|| format!("unexpected {name} completion"))?;
        worker.join().map_err(|_| format!("{name} worker panicked"))
    }

    // A child normally closes every pipe on exit. Bound cleanup too, in
    // case an unexpected descendant inherited a pipe (see reference_command).
    fn drain(
        &mut self,
        events: &mpsc::Receiver<PipeEvent>,
        deadline: Deadline,
    ) -> Result<(), String> {
        while self.pending() {
            match events.recv_timeout(deadline.remaining().unwrap_or_default()) {
                Ok(PipeEvent::Finished(stream, _)) => self.join(stream)?,
                Ok(PipeEvent::Exceeded) => {}
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return Err("pipe worker panicked".into()),
            }
        }
        Ok(())
    }
}

/// Runs with closed stdin. Success requires observing both EOFs and the
/// exit status before the deadline. A cut or failure stops the direct child
/// and reaps it. A kernel stall after a successful kill is left to brokkr.
pub(crate) fn capture(
    command: &mut Command,
    output_limit: usize,
    deadline: Deadline,
) -> Result<Captured, String> {
    capture_with_input(command, None, None, output_limit, deadline)
}

fn capture_with_input(
    command: &mut Command,
    source: Option<&[u8]>,
    closed: Option<ClosedPipe>,
    output_limit: usize,
    deadline: Deadline,
) -> Result<Captured, String> {
    let output = |pipe| {
        output_pipe(closed == Some(pipe)).map_err(|error| format!("could not make pipe: {error}"))
    };
    command
        .stdin(if source.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(output(ClosedPipe::Stdout)?)
        .stderr(output(ClosedPipe::Stderr)?);
    let buffers: [Arc<Mutex<Vec<u8>>>; 2] = Default::default();
    let (sender, events) = mpsc::channel();
    let mut pipes = Pipes::default();
    if deadline.passed() {
        return Err("not started: the deadline had passed".to_string());
    }
    let mut owner = ChildGuard::spawn(command)?;
    let started = pipes.connect(
        &mut owner.child,
        source,
        closed,
        &buffers,
        output_limit,
        &sender,
    );
    drop(sender);
    let end = finish(&mut owner, &mut pipes, &events, deadline, started)?;
    let output = |index: usize| {
        std::mem::take(
            &mut *buffers[index]
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        )
    };
    Ok(Captured {
        end,
        stdout: output(0),
        stderr: output(1),
    })
}

fn finish(
    owner: &mut ChildGuard,
    pipes: &mut Pipes,
    events: &mpsc::Receiver<PipeEvent>,
    deadline: Deadline,
    started: Result<(), String>,
) -> Result<End, String> {
    let result = started.and_then(|()| wait(owner, events, pipes, deadline));
    let cleanup = owner.stop().and_then(|()| pipes.drain(events, deadline));
    match (result, cleanup) {
        (result, Ok(())) => result,
        (Ok(_), Err(error)) => Err(error),
        (Err(failure), Err(error)) => Err(format!("{failure}; {error}")),
    }
}

fn reader(
    mut source: impl Read + Send + 'static,
    buffer: &Arc<Mutex<Vec<u8>>>,
    total: &Arc<AtomicUsize>,
    output_limit: usize,
    events: &mpsc::Sender<PipeEvent>,
) -> impl FnOnce() -> io::Result<()> + Send + 'static {
    let buffer = Arc::clone(buffer);
    let total = Arc::clone(total);
    let events = events.clone();
    move || {
        let mut chunk = [0; 8192];
        loop {
            match source.read(&mut chunk) {
                Ok(0) => break Ok(()),
                Ok(read) => {
                    let before = total.fetch_add(read, Ordering::Relaxed);
                    let kept = read.min(output_limit.saturating_sub(before));
                    buffer
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .extend_from_slice(&chunk[..kept]);
                    // The counter is shared, so exactly one read crosses the
                    // limit. Reading continues, so the writer never blocks on
                    // a full pipe before it is killed.
                    if before <= output_limit && kept < read {
                        // A send fails only once the capture has stopped
                        // listening, when nothing waits for the event.
                        drop(events.send(PipeEvent::Exceeded));
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => break Err(error),
            }
        }
    }
}

fn wait(
    owner: &mut ChildGuard,
    events: &mpsc::Receiver<PipeEvent>,
    pipes: &mut Pipes,
    deadline: Deadline,
) -> Result<End, String> {
    while pipes.pending() {
        let Some(left) = deadline.remaining() else {
            let cut = owner
                .poll()?
                .map_or(Cut::Unfinished, Cut::CaptureUnfinished);
            return Ok(End::Cut(cut));
        };
        match events.recv_timeout(left) {
            Ok(PipeEvent::Exceeded) => return Ok(End::Cut(Cut::OutputExceeded)),
            Ok(PipeEvent::Finished(stream, result)) => {
                pipes.join(stream)?;
                result.map_err(|error| format!("{} pipe failed: {error}", STREAM_NAMES[stream]))?;
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Err("pipe worker panicked".into()),
        }
    }
    loop {
        // Check after polling: the last event, a sleep or the poll itself
        // can cross the deadline even when an exit is now visible.
        let status = owner.poll()?;
        let Some(left) = deadline.remaining() else {
            return Ok(End::Cut(Cut::Unfinished));
        };
        if let Some(status) = status {
            return Ok(End::Exited(status));
        }
        std::thread::sleep(EXIT_POLL.min(left));
    }
}

const CLI_DEADLINE: Duration = Duration::from_secs(5);
const CLI_OUTPUT_LIMIT: usize = 1024 * 1024;

fn run_cli<I, S>(args: I, source: Option<&[u8]>, closed: Option<ClosedPipe>) -> Output
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut command = command();
    command.args(args);
    let run = capture_with_input(
        &mut command,
        source,
        closed,
        CLI_OUTPUT_LIMIT,
        Deadline::after(CLI_DEADLINE),
    )
    .unwrap_or_else(|error| panic!("CLI capture failed: {error}"));
    let status = match run.end {
        End::Exited(status) => status,
        End::Cut(Cut::OutputExceeded) => panic!("CLI exceeded {CLI_OUTPUT_LIMIT} output bytes"),
        End::Cut(Cut::Unfinished | Cut::CaptureUnfinished(_)) => {
            panic!("CLI capture did not finish within {CLI_DEADLINE:?}");
        }
    };
    Output {
        status,
        stdout: run.stdout,
        stderr: run.stderr,
    }
}

pub(crate) fn run<I, S>(args: I) -> Output
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    run_cli(args, None, None)
}

pub(crate) fn run_stdin<I, S>(args: I, source: impl AsRef<[u8]>) -> Output
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    run_cli(args, Some(source.as_ref()), None)
}

pub(crate) fn run_closed(args: &[&str], source: &str, closed: ClosedPipe) -> ExitStatus {
    run_cli(args, Some(source.as_bytes()), Some(closed)).status
}

#[test]
fn partial_pipe_setup_reaps_the_child_and_joins_the_first_reader() {
    // Keep stdin open so the CLI cannot finish reading on its own. Omit
    // the second pipe to fail startup after the first worker was installed.
    let mut command = command();
    command
        .arg("-")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut owner = ChildGuard::spawn(&mut command).expect("the CLI should start");
    let mut pipes = Pipes::default();
    let (sender, events) = mpsc::channel();
    let started = pipes.connect(
        &mut owner.child,
        None,
        None,
        &Default::default(),
        CLI_OUTPUT_LIMIT,
        &sender,
    );
    drop(sender);
    assert!(pipes.pending());
    let result = finish(
        &mut owner,
        &mut pipes,
        &events,
        Deadline::after(CLI_DEADLINE),
        started,
    );
    assert!(matches!(result, Err(error) if error == "missing stderr pipe"));
    assert!(owner.reaped);
    assert!(!pipes.pending());
}

#[test]
fn an_exit_first_polled_after_the_deadline_is_a_cut() {
    let mut command = command();
    command
        .arg("-")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut owner = ChildGuard::spawn(&mut command).expect("the CLI should start");
    let deadline = Deadline::after(Duration::ZERO);
    owner
        .stop()
        .expect("a stopped child has a cached exit status");
    let (_sender, events) = mpsc::channel();
    let end = wait(&mut owner, &events, &mut Pipes::default(), deadline)
        .expect("the cached status should be available");
    assert!(matches!(end, End::Cut(Cut::Unfinished)));
}

#[test]
fn stdin_capture_limits_combined_output() {
    let mut command = command();
    command.arg("-");
    let run = capture_with_input(
        &mut command,
        Some(b"print('123456789')"),
        None,
        16,
        Deadline::after(CLI_DEADLINE),
    )
    .expect("the CLI should print a line and its cost summary");
    assert!(matches!(run.end, End::Cut(Cut::OutputExceeded)));
    assert_eq!(run.stdout.len() + run.stderr.len(), 16);
}
