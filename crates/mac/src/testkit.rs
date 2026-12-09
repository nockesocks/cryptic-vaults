//! Fakes for the unit tests: files in memory, a clock that does not wait, a scripted terminal and QEMU monitor.
//! No test starts a VM, asks for sudo or touches a disk.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use cryptic_vaults_core::runner::{Cmd, FakeRunner, Output, RunError, Runner};
use cryptic_vaults_core::user::User;
use serde_json::{json, Value};

use crate::config::Paths;
use crate::host::{Host, Session};
use crate::log::Log;
use crate::ports::{Clock, Console, Fs, Interactive, Out};
use crate::qmp::{Qmp, QmpConnector, QmpLink};

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Everything that happened, in order, across all fakes that share it.
#[derive(Clone, Default)]
pub struct Recorder(Arc<Mutex<Vec<String>>>);

impl Recorder {
    pub fn push(&self, event: String) {
        locked(&self.0).push(event);
    }

    pub fn events(&self) -> Vec<String> {
        locked(&self.0).clone()
    }
}

// ── files ──
#[derive(Default)]
struct FsState {
    files: BTreeMap<PathBuf, String>,
    dirs: BTreeSet<PathBuf>,
    mounts: BTreeSet<PathBuf>,
    ops: Vec<String>,
    fail: BTreeMap<String, io::ErrorKind>,
    probe: Option<io::ErrorKind>,
    bad_dirs: BTreeMap<PathBuf, String>,
    unreadable: BTreeMap<PathBuf, io::ErrorKind>,
}

#[derive(Default)]
pub struct FakeFs {
    state: Mutex<FsState>,
}

impl FakeFs {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_file(self, path: &str, content: &str) -> Self {
        locked(&self.state)
            .files
            .insert(path.into(), content.into());
        self
    }

    pub fn with_dir(self, path: &str) -> Self {
        locked(&self.state).dirs.insert(path.into());
        self
    }

    pub fn with_mount(self, path: &str) -> Self {
        let mut s = locked(&self.state);
        s.dirs.insert(path.into());
        s.mounts.insert(path.into());
        drop(s);
        self
    }

    /// Makes the method (`"append"`, `"write"`, `"chown"`, ...) fail with a generic error.
    pub fn failing(self, method: &str) -> Self {
        self.failing_kind(method, io::ErrorKind::Other)
    }

    pub fn failing_kind(self, method: &str, kind: io::ErrorKind) -> Self {
        locked(&self.state).fail.insert(method.into(), kind);
        self
    }

    /// Makes `check_private_dir` refuse this folder with this reason.
    pub fn with_bad_dir(self, path: &str, reason: &str) -> Self {
        locked(&self.state)
            .bad_dirs
            .insert(path.into(), reason.into());
        self
    }

    /// A file that exists but cannot be read (a link, pipe, folder): reading it fails with this kind.
    pub fn with_unreadable(self, path: &str, kind: io::ErrorKind) -> Self {
        let mut s = locked(&self.state);
        s.files.insert(path.into(), String::new());
        s.unreadable.insert(path.into(), kind);
        drop(s);
        self
    }

    /// What `probe_open` answers (`None`: it opens).
    pub fn probing(self, kind: Option<io::ErrorKind>) -> Self {
        locked(&self.state).probe = kind;
        self
    }

    pub fn content(&self, path: &str) -> Option<String> {
        locked(&self.state).files.get(Path::new(path)).cloned()
    }

    pub fn has_file(&self, path: &str) -> bool {
        locked(&self.state).files.contains_key(Path::new(path))
    }

    pub fn has_dir(&self, path: &str) -> bool {
        locked(&self.state).dirs.contains(Path::new(path))
    }

    pub fn ops(&self) -> Vec<String> {
        locked(&self.state).ops.clone()
    }

    fn check(&self, method: &str) -> io::Result<()> {
        match locked(&self.state).fail.get(method) {
            Some(kind) => Err(io::Error::new(*kind, format!("{method} failed (scripted)"))),
            None => Ok(()),
        }
    }

    fn note(&self, op: String) {
        locked(&self.state).ops.push(op);
    }
}

impl Fs for FakeFs {
    fn read_to_string(&self, path: &Path) -> io::Result<String> {
        self.check("read_to_string")?;
        if let Some(kind) = locked(&self.state).unreadable.get(path) {
            return Err(io::Error::new(*kind, "unreadable (scripted)"));
        }
        locked(&self.state)
            .files
            .get(path)
            .cloned()
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))
    }

    fn write(&self, path: &Path, data: &[u8]) -> io::Result<()> {
        self.check("write")?;
        locked(&self.state)
            .files
            .insert(path.into(), String::from_utf8_lossy(data).into_owned());
        Ok(())
    }

    fn append(&self, path: &Path, data: &[u8]) -> io::Result<()> {
        self.check("append")?;
        locked(&self.state)
            .files
            .entry(path.into())
            .or_default()
            .push_str(&String::from_utf8_lossy(data));
        Ok(())
    }

    fn check_private_dir(&self, path: &Path, _uid: u32) -> io::Result<()> {
        match locked(&self.state).bad_dirs.get(path) {
            Some(reason) => Err(io::Error::other(reason.clone())),
            None => Ok(()),
        }
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        self.check("remove_file")?;
        self.note(format!("remove {}", path.display()));
        locked(&self.state)
            .files
            .remove(path)
            .map(drop)
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))
    }

    fn list(&self, dir: &Path) -> io::Result<Vec<String>> {
        self.check("list")?;
        let s = locked(&self.state);
        Ok(s.files
            .keys()
            .filter(|p| p.parent() == Some(dir))
            .filter_map(|p| p.file_name()?.to_str().map(str::to_string))
            .filter(|n| !n.starts_with('.'))
            .collect())
    }

    fn exists(&self, path: &Path) -> bool {
        let s = locked(&self.state);
        s.files.contains_key(path) || s.dirs.contains(path)
    }

    fn is_mount(&self, path: &Path) -> bool {
        locked(&self.state).mounts.contains(path)
    }

    fn chown(&self, path: &Path, uid: Option<u32>, gid: Option<u32>) -> io::Result<()> {
        self.check("chown")?;
        self.note(format!("chown {} {uid:?} {gid:?}", path.display()));
        Ok(())
    }

    fn probe_open(&self, path: &Path) -> io::Result<()> {
        match locked(&self.state).probe {
            Some(kind) => Err(io::Error::new(
                kind,
                format!("{} (scripted)", path.display()),
            )),
            None => Ok(()),
        }
    }
}

// ── time ──
#[derive(Default)]
pub struct FakeClock {
    elapsed: Mutex<Duration>,
    sleeps: Mutex<u32>,
}

impl FakeClock {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn advance(&self, by: Duration) {
        *locked(&self.elapsed) += by;
    }

    pub fn sleeps(&self) -> u32 {
        *locked(&self.sleeps)
    }
}

impl Clock for FakeClock {
    fn now(&self) -> Duration {
        *locked(&self.elapsed)
    }

    fn sleep(&self, duration: Duration) {
        *locked(&self.sleeps) += 1;
        self.advance(duration);
    }

    fn timestamp(&self) -> String {
        "2026-01-02 03:04:05".to_string()
    }
}

// ── terminal ──
pub struct FakeConsole {
    rec: Recorder,
    out_tty: Mutex<bool>,
    in_tty: Mutex<bool>,
    answers: Mutex<VecDeque<String>>,
}

impl FakeConsole {
    fn new(rec: Recorder) -> Self {
        FakeConsole {
            rec,
            out_tty: Mutex::new(false),
            in_tty: Mutex::new(false),
            answers: Mutex::new(VecDeque::new()),
        }
    }

    pub fn tty(&self, stdin: bool, stdout: bool) {
        *locked(&self.in_tty) = stdin;
        *locked(&self.out_tty) = stdout;
    }

    pub fn answer(&self, text: &str) {
        locked(&self.answers).push_back(text.to_string());
    }
}

impl Console for FakeConsole {
    fn say(&self, msg: &str) {
        self.rec.push(format!("say: {msg}"));
    }

    fn line(&self, text: &str) {
        self.rec.push(format!("line: {text}"));
    }

    fn raw(&self, text: &str) {
        self.rec.push(format!("raw: {text}"));
    }

    fn stdout_is_tty(&self) -> bool {
        *locked(&self.out_tty)
    }

    fn stdin_is_tty(&self) -> bool {
        *locked(&self.in_tty)
    }

    fn prompt(&self, question: &str) -> String {
        self.rec.push(format!("prompt: {question}"));
        locked(&self.answers).pop_front().unwrap_or_default()
    }

    fn error_line(&self, text: &str) {
        self.rec.push(format!("error: {text}"));
    }

    fn ignore_interrupt(&self) {
        self.rec.push("ignore interrupt".into());
    }
}

// ── programs on the terminal ──
pub struct FakeInteractive {
    rec: Recorder,
    codes: Mutex<VecDeque<i32>>,
    calls: Mutex<Vec<(Vec<String>, Out)>>,
}

impl FakeInteractive {
    fn new(rec: Recorder) -> Self {
        FakeInteractive {
            rec,
            codes: Mutex::new(VecDeque::new()),
            calls: Mutex::new(Vec::new()),
        }
    }

    /// Exit codes of the next runs, in order (then 0).
    pub fn script(&self, codes: &[i32]) {
        locked(&self.codes).extend(codes.iter().copied());
    }

    pub fn calls(&self) -> Vec<(Vec<String>, Out)> {
        locked(&self.calls).clone()
    }
}

impl Interactive for FakeInteractive {
    fn run(&self, argv: &[String], out: Out) -> io::Result<i32> {
        self.rec.push(format!("tty: {}", argv.join(" ")));
        locked(&self.calls).push((argv.to_vec(), out));
        Ok(locked(&self.codes).pop_front().unwrap_or(0))
    }
}

// ── captured processes ──
/// The core `FakeRunner` plus a note of every call in the shared order.
pub struct RecRunner {
    inner: FakeRunner,
    rec: Recorder,
}

impl RecRunner {
    pub fn calls(&self) -> Vec<cryptic_vaults_core::runner::fake::Call> {
        self.inner.calls()
    }

    pub fn argvs(&self) -> Vec<Vec<String>> {
        self.inner.argvs()
    }

    /// Calls whose argv contains `word`, as one line each.
    pub fn lines_with(&self, word: &str) -> Vec<String> {
        self.argvs()
            .into_iter()
            .filter(|a| a.iter().any(|w| w == word))
            .map(|a| a.join(" "))
            .collect()
    }
}

impl Runner for RecRunner {
    fn run(&self, cmd: Cmd) -> Result<Output, RunError> {
        self.rec.push(format!("run: {}", cmd.argv.join(" ")));
        self.inner.run(cmd)
    }
}

// ── the QEMU monitor ──
#[derive(Clone)]
enum Reply {
    Value(Value),
    Fail(String),
    Close,
    Raw(String),
}

#[derive(Default)]
struct QmpState {
    commands: Vec<String>,
    requests: Vec<Value>,
    replies: BTreeMap<String, VecDeque<Reply>>,
    connections: usize,
    refuse: Option<io::ErrorKind>,
    hang_up_at_start: bool,
    events: bool,
}

pub struct FakeQmp {
    rec: Recorder,
    state: Arc<Mutex<QmpState>>,
}

impl Default for FakeQmp {
    fn default() -> Self {
        Self::with_recorder(Recorder::default())
    }
}

impl FakeQmp {
    pub fn new() -> Self {
        Self::default()
    }

    fn with_recorder(rec: Recorder) -> Self {
        FakeQmp {
            rec,
            state: Arc::new(Mutex::new(QmpState::default())),
        }
    }

    fn reply(self, name: &str, reply: Reply) -> Self {
        locked(&self.state)
            .replies
            .entry(name.into())
            .or_default()
            .push_back(reply);
        self
    }

    /// Every call of `name` answers with this `return` value (the last one repeats).
    pub fn replying(self, name: &str, value: Value) -> Self {
        self.reply(name, Reply::Value(value))
    }

    pub fn failing(self, name: &str, desc: &str) -> Self {
        self.reply(name, Reply::Fail(desc.into()))
    }

    pub fn closing_at(self, name: &str) -> Self {
        self.reply(name, Reply::Close)
    }

    pub fn garbage_at(self, name: &str) -> Self {
        self.reply(name, Reply::Raw("not json".into()))
    }

    pub fn raw_answer(self, name: &str, text: &str) -> Self {
        self.reply(name, Reply::Raw(text.into()))
    }

    pub fn refusing(self, kind: io::ErrorKind) -> Self {
        locked(&self.state).refuse = Some(kind);
        self
    }

    pub fn hanging_up_at_start(self) -> Self {
        locked(&self.state).hang_up_at_start = true;
        self
    }

    pub fn with_events_before_answers(self) -> Self {
        locked(&self.state).events = true;
        self
    }

    /// Names of the commands received, in order (connections' `qmp_capabilities` included).
    pub fn commands(&self) -> Vec<String> {
        locked(&self.state).commands.clone()
    }

    pub fn requests(&self) -> Vec<Value> {
        locked(&self.state).requests.clone()
    }

    /// The request of the first call to `name`.
    pub fn request_of(&self, name: &str) -> Option<Value> {
        self.requests().into_iter().find(|r| r["execute"] == name)
    }

    pub fn connections(&self) -> usize {
        locked(&self.state).connections
    }

    /// A connection that must work; the tests of `Qmp` itself check the failures.
    pub fn open(&self) -> Qmp {
        match Qmp::open(self) {
            Ok(qmp) => qmp,
            Err(e) => panic!("fake QMP did not open: {e}"),
        }
    }
}

struct FakeLink {
    rec: Recorder,
    state: Arc<Mutex<QmpState>>,
    queue: VecDeque<Option<String>>,
}

impl QmpConnector for FakeQmp {
    fn connect(&self) -> io::Result<Box<dyn QmpLink>> {
        let mut s = locked(&self.state);
        if let Some(kind) = s.refuse {
            return Err(io::Error::new(kind, "connection refused (scripted)"));
        }
        s.connections += 1;
        self.rec.push("qmp: connect".into());
        let mut queue = VecDeque::new();
        queue.push_back(if s.hang_up_at_start {
            None
        } else {
            Some(r#"{"QMP": {"version": {}}}"#.to_string())
        });
        drop(s);
        Ok(Box::new(FakeLink {
            rec: self.rec.clone(),
            state: self.state.clone(),
            queue,
        }))
    }
}

impl QmpLink for FakeLink {
    fn send(&mut self, data: &[u8]) -> io::Result<()> {
        let request: Value = serde_json::from_slice(data)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let name = request["execute"].as_str().unwrap_or("").to_string();
        self.rec.push(format!("qmp: {name}"));
        let mut s = locked(&self.state);
        s.commands.push(name.clone());
        s.requests.push(request);
        let events = s.events;
        let reply = match s.replies.get_mut(&name) {
            Some(q) if q.len() > 1 => q.pop_front(),
            Some(q) => q.front().cloned(),
            None => None,
        };
        drop(s);
        if events {
            self.queue
                .push_back(Some(r#"{"event": "DEVICE_DELETED"}"#.to_string()));
        }
        self.queue.push_back(match reply {
            None => Some(json!({"return": {}}).to_string()),
            Some(Reply::Value(v)) => Some(json!({"return": v}).to_string()),
            Some(Reply::Fail(desc)) => {
                Some(json!({"error": {"class": "GenericError", "desc": desc}}).to_string())
            }
            Some(Reply::Close) => None,
            Some(Reply::Raw(text)) => Some(text),
        });
        Ok(())
    }

    fn read_line(&mut self) -> io::Result<Option<String>> {
        Ok(self.queue.pop_front().flatten())
    }
}

// ── everything together ──
pub const ANN_HOME: &str = "/Users/ann";
pub const ANN_UID: u32 = 501;
pub const ANN_GID: u32 = 20;

pub struct Kit {
    pub host: Arc<Host>,
    pub rec: Recorder,
    pub runner: Arc<RecRunner>,
    pub fs: Arc<FakeFs>,
    pub clock: Arc<FakeClock>,
    pub console: Arc<FakeConsole>,
    pub interactive: Arc<FakeInteractive>,
    pub qmp: Arc<FakeQmp>,
}

impl Kit {
    pub fn new(runner: FakeRunner) -> Self {
        Self::build(runner, FakeFs::new(), FakeQmp::new(), |_| {})
    }

    pub fn with_session(runner: FakeRunner, tweak: impl FnOnce(&mut Session)) -> Self {
        Self::build(runner, FakeFs::new(), FakeQmp::new(), tweak)
    }

    pub fn with_fs(runner: FakeRunner, fs: FakeFs) -> Self {
        Self::build(runner, fs, FakeQmp::new(), |_| {})
    }

    pub fn with_fs_qmp(runner: FakeRunner, fs: FakeFs, qmp: FakeQmp) -> Self {
        Self::build(runner, fs, qmp, |_| {})
    }

    pub fn build(
        runner: FakeRunner,
        fs: FakeFs,
        qmp: FakeQmp,
        tweak: impl FnOnce(&mut Session),
    ) -> Self {
        let rec = Recorder::default();
        let runner = Arc::new(RecRunner {
            inner: runner,
            rec: rec.clone(),
        });
        let fs = Arc::new(fs);
        let clock = Arc::new(FakeClock::new());
        let console = Arc::new(FakeConsole::new(rec.clone()));
        let interactive = Arc::new(FakeInteractive::new(rec.clone()));
        let qmp = Arc::new(FakeQmp {
            rec: rec.clone(),
            state: qmp.state.clone(),
        });
        let mut session = Session {
            user: User {
                name: "ann".into(),
                uid: ANN_UID,
                gid: ANN_GID,
                home: ANN_HOME.into(),
            },
            is_root: true,
            path: "/opt/homebrew/bin:/usr/bin".into(),
            term: None,
            colorterm: None,
            terminal_app: None,
        };
        tweak(&mut session);
        let paths = Paths::new(Path::new(ANN_HOME), Path::new("/opt/cv"));
        let log = Log::new(fs.clone(), clock.clone(), paths.log.clone());
        let host = Arc::new(Host {
            runner: runner.clone(),
            interactive: interactive.clone(),
            fs: fs.clone(),
            qmp: qmp.clone(),
            clock: clock.clone(),
            console: console.clone(),
            session,
            paths,
            log,
        });
        Kit {
            host,
            rec,
            runner,
            fs,
            clock,
            console,
            interactive,
            qmp,
        }
    }

    /// The text of the log file.
    pub fn log_text(&self) -> String {
        self.fs
            .content(&self.host.paths.log.to_string_lossy())
            .unwrap_or_default()
    }
}
