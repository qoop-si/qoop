//! The store, seen from the runtime.
//!
//! `qoop-store` is synchronous and knows nothing about tokio, which is deliberate: a store
//! that spawns its own tasks is a store that can be called from the reactor by accident.
//! This is the other half of that decision. Every call goes to the blocking pool with a
//! deadline (ADR-011), and the deadline is what keeps a hung filesystem under the database
//! from becoming a hung daemon.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use qoop_store::{Store, StoreError, TerminalRow};

/// How long a command answer is kept before the ledger forgets it.
///
/// The same window the ledger had when it lived in the event log (ADR-017). A client's
/// retry is seconds behind the answer it missed, so this is about forensics on a reap
/// rather than about the retry, and a table that is never trimmed is the one row per
/// mutating command that would grow for as long as the machine is switched on.
pub const LEDGER_RETENTION_SECONDS: i64 = 30 * 24 * 60 * 60;

/// How long a metadata write may take before the caller stops waiting for it.
///
/// A create is acknowledged only when it is durable (ADR-005 rule 2), so this is how long a
/// client can be left waiting on one. Past it the answer is a refusal, which a client can
/// retry, and not silence.
pub const STORE_DEADLINE: Duration = Duration::from_secs(5);

#[derive(Debug, thiserror::Error)]
pub enum HandleError {
    #[error("the store did not answer within {STORE_DEADLINE:?}")]
    Timeout,
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// Writes this process still owes the disk: every store call and every history writer.
/// Per process rather than per daemon, which is the same thing outside the tests. An exit
/// waits for them, because `process::exit` runs no destructors and a buffered history or a
/// close in flight would otherwise be lost with the process.
static OWED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// The history writers alive, counted apart: a daemon that becomes another binary asks them
/// to flush and waits for that, and a writer is alive for as long as its terminal is.
static WRITERS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// One write owed, for as long as it is held. Taken before the task that does the write
/// is spawned, so an exit can never look between the spawn and the task's first step.
pub(crate) struct Owed(&'static std::sync::atomic::AtomicUsize);

impl Owed {
    pub(crate) fn new() -> Self {
        Self::counted(&OWED)
    }

    /// The history writer of a terminal, owed for as long as the terminal is.
    pub(crate) fn writer() -> Self {
        Self::counted(&WRITERS)
    }

    fn counted(counter: &'static std::sync::atomic::AtomicUsize) -> Self {
        counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Owed(counter)
    }
}

impl Drop for Owed {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Wait, until `deadline`, for every owed write to land.
pub(crate) async fn settle_owed(deadline: tokio::time::Instant) {
    wait_for(deadline, || {
        OWED.load(std::sync::atomic::Ordering::SeqCst)
            + WRITERS.load(std::sync::atomic::Ordering::SeqCst)
    })
    .await
}

/// The same for the store alone, for a daemon that has already had every history writer
/// flush and is not ending its terminals.
pub(crate) async fn settle_stores(deadline: tokio::time::Instant) {
    wait_for(deadline, || OWED.load(std::sync::atomic::Ordering::SeqCst)).await
}

async fn wait_for(deadline: tokio::time::Instant, owed: impl Fn() -> usize) {
    while owed() > 0 && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let left = owed();
    if left > 0 {
        crate::say!("qoopd: exiting with {left} writes to disk unfinished");
    }
}

#[derive(Clone)]
pub struct StoreHandle {
    inner: Arc<Mutex<Store>>,
}

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

impl StoreHandle {
    pub fn new(store: Store) -> Self {
        Self {
            inner: Arc::new(Mutex::new(store)),
        }
    }

    pub(crate) async fn run<T, F>(&self, f: F) -> Result<T, HandleError>
    where
        T: Send + 'static,
        F: FnOnce(&mut Store) -> Result<T, StoreError> + Send + 'static,
    {
        let inner = self.inner.clone();
        // Owed from here until the closure is done, whether or not this caller is still
        // waiting: a call past its deadline still runs, and an exit must wait for it.
        let owed = Owed::new();
        // On the store pool, not a raw blocking thread: a hung `qoop.db` then holds the
        // pool's threads and no more, where every call used to add one blocked thread.
        let work = crate::blocking::run_within(STORE_DEADLINE, move || {
            let _owed = owed;
            // A panic under the lock leaves SQLite consistent (an unfinished transaction
            // rolls back when its statement drops), so the lock is taken back rather than
            // failing every later call for the rest of the daemon's life.
            let mut guard = inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            f(&mut guard)
        });
        match work.await {
            Ok(result) => Ok(result?),
            // Out of time, or the job itself panicked. Reported as a timeout rather than
            // unwrapped, because taking the daemon down with it would turn one failed write
            // into every terminal ending.
            Err(_) => Err(HandleError::Timeout),
        }
    }

    /// The daemon's workspace, created on first use.
    ///
    /// One per daemon for now. It exists from the first terminal rather than from the first
    /// time somebody asks for one, because a terminal with no workspace has nowhere to
    /// record its layout and the foreign key would refuse it.
    pub async fn open_workspace(&self) -> Result<i64, HandleError> {
        self.run(move |s| {
            // The lowest id, not the top of the list: a person reordering the spaces must
            // not change which one is the daemon's own.
            if let Some(first) = s.first_workspace()? {
                return Ok(first);
            }
            s.create_workspace("default", now())
        })
        .await
    }

    /// Put a workspace just before `before` in the list, or last. Answers whether there was
    /// such a workspace.
    pub async fn move_workspace(&self, id: i64, before: Option<i64>) -> Result<bool, HandleError> {
        self.run(move |s| s.move_workspace(id, before)).await
    }

    /// Every workspace this daemon holds.
    pub async fn workspaces(&self) -> Result<Vec<qoop_store::WorkspaceRow>, HandleError> {
        self.run(move |s| s.workspaces()).await
    }

    pub async fn create_workspace(&self, name: String) -> Result<i64, HandleError> {
        self.run(move |s| s.create_workspace(&name, now())).await
    }

    pub async fn rename_workspace(&self, id: i64, name: String) -> Result<usize, HandleError> {
        self.run(move |s| s.rename_workspace(id, &name)).await
    }

    pub async fn set_workspace_ink(&self, id: i64, ink: Option<u8>) -> Result<bool, HandleError> {
        self.run(move |s| s.set_workspace_ink(id, ink)).await
    }

    pub async fn set_space_goal(&self, id: i64, goal: String) -> Result<bool, HandleError> {
        let at = now();
        self.run(move |s| s.set_space_goal(id, &goal, at)).await
    }

    pub async fn set_space_dir(&self, id: i64, dir: String) -> Result<bool, HandleError> {
        self.run(move |s| s.set_space_dir(id, &dir)).await
    }

    pub async fn space_connections(
        &self,
        workspace: i64,
    ) -> Result<Vec<qoop_store::SpaceConnection>, HandleError> {
        self.run(move |s| s.space_connections(workspace)).await
    }

    pub async fn set_space_connection(
        &self,
        workspace: i64,
        connection: qoop_store::SpaceConnection,
    ) -> Result<bool, HandleError> {
        self.run(move |s| s.set_space_connection(workspace, &connection))
            .await
    }

    pub async fn drop_space_connection(
        &self,
        workspace: i64,
        connection: String,
    ) -> Result<bool, HandleError> {
        self.run(move |s| s.drop_space_connection(workspace, &connection))
            .await
    }

    pub async fn set_keep_awake(
        &self,
        workspace: i64,
        terminal: Option<u32>,
        on: bool,
    ) -> Result<bool, HandleError> {
        self.run(move |s| match terminal {
            Some(t) => s.set_keep_awake_terminal(i64::from(t), on),
            None => s.set_keep_awake_workspace(workspace, on),
        })
        .await
    }

    pub async fn set_qass_skip(
        &self,
        workspace: i64,
        terminal: Option<u32>,
        on: bool,
    ) -> Result<bool, HandleError> {
        self.run(move |s| match terminal {
            Some(t) => s.set_qass_skip_terminal(i64::from(t), on),
            None => s.set_qass_skip_workspace(workspace, on),
        })
        .await
    }

    pub async fn qass_skips(
        &self,
    ) -> Result<
        (
            std::collections::BTreeSet<i64>,
            std::collections::BTreeSet<i64>,
        ),
        HandleError,
    > {
        self.run(|s| s.qass_skips()).await
    }

    pub async fn kept_awake(
        &self,
    ) -> Result<
        (
            std::collections::BTreeSet<i64>,
            std::collections::BTreeSet<i64>,
        ),
        HandleError,
    > {
        self.run(|s| s.kept_awake()).await
    }

    pub async fn set_parked(&self, terminal: u32, on: bool, at: i64) -> Result<bool, HandleError> {
        self.run(move |s| s.set_parked_terminal(i64::from(terminal), on, at))
            .await
    }

    pub async fn parked(&self) -> Result<std::collections::BTreeMap<i64, i64>, HandleError> {
        self.run(|s| s.parked()).await
    }

    pub async fn delete_workspace(&self, id: i64) -> Result<usize, HandleError> {
        self.run(move |s| s.delete_workspace(id)).await
    }

    pub async fn create_terminal(
        &self,
        id: i64,
        workspace: i64,
        cwd: String,
        argv: String,
    ) -> Result<i64, HandleError> {
        self.run(move |s| s.create_terminal(id, workspace, &cwd, &argv, now()))
            .await
    }

    /// Record a terminal and the answer to the command that asked for it, in one
    /// transaction.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_terminal_answering(
        &self,
        key: String,
        id: i64,
        workspace: i64,
        cwd: String,
        argv: String,
        title: Option<String>,
        abandoned: Arc<std::sync::atomic::AtomicBool>,
    ) -> Result<i64, HandleError> {
        self.run(move |s| {
            s.create_terminal_answering(
                Some(&key),
                id,
                workspace,
                &cwd,
                &argv,
                title.as_deref(),
                Some(&abandoned),
                now(),
            )
        })
        .await
    }

    /// The terminals asleep, as `(terminal, workspace, since)`, the latest first.
    pub async fn asleep(&self) -> Result<Vec<(i64, i64, i64)>, HandleError> {
        self.run(|s| s.asleep()).await
    }

    /// Put terminals to sleep with their agents written down; one transaction.
    pub async fn sleep_terminals(
        &self,
        checkpoints: Vec<qoop_store::Checkpoint>,
    ) -> Result<(), HandleError> {
        self.run(move |s| s.sleep_terminals(now(), &checkpoints))
            .await
    }

    /// Take the sleep marks off terminals. Answers how many had one.
    pub async fn unmark(&self, terminals: Vec<i64>) -> Result<usize, HandleError> {
        self.run(move |s| s.unmark(&terminals)).await
    }

    /// Write the terminals' agents down as a sleep does, marking nothing asleep.
    pub async fn checkpoint(
        &self,
        checkpoints: Vec<qoop_store::Checkpoint>,
    ) -> Result<(), HandleError> {
        self.run(move |s| s.checkpoint(&checkpoints)).await
    }

    /// What the agent in a terminal runs in the background now (see `Store::set_background_live`).
    pub async fn set_background_live(&self, id: i64, live: i64) -> Result<(), HandleError> {
        self.run(move |s| s.set_background_live(id, live)).await
    }

    /// The agent in a terminal is gone for good: its background work is not owed an announcement.
    pub async fn forget_background(&self, id: i64) -> Result<bool, HandleError> {
        self.run(move |s| s.forget_background(id)).await
    }

    /// A cold restore resumed the agent: what it ran is lost. Answers the total now lost.
    pub async fn lose_background(&self, id: i64) -> Result<i64, HandleError> {
        self.run(move |s| s.lose_background(id)).await
    }

    /// The `(live, lost)` background counts of a terminal.
    pub async fn background_of(&self, id: i64) -> Result<(i64, i64), HandleError> {
        self.run(move |s| s.background_of(id)).await
    }

    /// Keep what the agent in a terminal was launched with, as the JSON `agent_launch` reads
    /// back (see `Store::set_agent_launch`).
    pub async fn set_agent_launch(
        &self,
        id: i64,
        program: String,
        launch: String,
    ) -> Result<bool, HandleError> {
        self.run(move |s| s.set_agent_launch(id, &program, &launch))
            .await
    }

    /// What was kept for a terminal, as `(program, launch json)`.
    pub async fn agent_launch(&self, id: i64) -> Result<Option<(String, String)>, HandleError> {
        self.run(move |s| s.agent_launch(id)).await
    }

    /// Keep this launch for the terminal, or nothing when the agent has none to repeat.
    /// Answers whether the store holds the answer now: false when the terminal is gone or
    /// closed, so nothing was written.
    pub async fn keep_launch(
        &self,
        id: i64,
        launch: Option<qoop_detect::Launch>,
    ) -> Result<bool, HandleError> {
        self.run(move |s| match launch {
            Some(l) => s.set_agent_launch(id, &l.program, &serde_json::to_string(&l)?),
            None => s.forget_agent_launch(id).map(|_| true),
        })
        .await
    }

    /// The launch kept for a terminal, when it is `program`'s: a row of another program (an
    /// id handed out again) or one that does not read is not one to apply. What it holds is
    /// cut down to the manifest's list again where it is used, never typed as it is.
    pub async fn launch_of(&self, id: i64, program: &str) -> Option<qoop_detect::Launch> {
        let (kept, json) = self.agent_launch(id).await.ok().flatten()?;
        let launch: qoop_detect::Launch = serde_json::from_str(&json).ok()?;
        (kept == program && launch.program == program).then_some(launch)
    }

    /// What a terminal lost and was not yet told, once.
    pub async fn take_lost_background(&self, id: i64) -> Result<i64, HandleError> {
        self.run(move |s| s.take_lost_background(id)).await
    }

    /// Record an agent's own id for the conversation in a terminal.
    pub async fn set_agent_session(&self, id: i64, session: String) -> Result<(), HandleError> {
        self.run(move |s| s.set_agent_session(id, &session)).await
    }

    /// Forget a conversation id whose agent is gone, if the row still holds it.
    pub async fn forget_agent_session(&self, id: i64, session: String) -> Result<(), HandleError> {
        self.run(move |s| s.forget_agent_session(id, &session))
            .await
    }

    /// The agent of a conversation has left for good: forget the id and end the open cards
    /// asked in it. How many cards ended.
    pub async fn agent_left(
        &self,
        id: i64,
        session: String,
        now: i64,
    ) -> Result<usize, HandleError> {
        self.run(move |s| s.agent_left(id, &session, now)).await
    }

    /// Record where a terminal actually is, so a restart opens it there.
    pub async fn set_cwd(&self, id: i64, cwd: String) -> Result<(), HandleError> {
        self.run(move |s| s.set_cwd(id, &cwd)).await
    }

    /// Record which agent a terminal is running, and its own id for the conversation.
    pub async fn set_agent(
        &self,
        id: i64,
        agent: Option<String>,
        agent_session: Option<String>,
    ) -> Result<(), HandleError> {
        self.run(move |s| s.set_agent(id, agent.as_deref(), agent_session.as_deref()))
            .await
    }

    /// Give a terminal the name a person typed, so a restart brings the name back too.
    pub async fn set_title(&self, id: i64, title: String) -> Result<(), HandleError> {
        self.run(move |s| s.set_title(id, &title)).await
    }

    /// Every conversation a person named, as `(session, title)`.
    pub async fn session_titles(&self) -> Result<Vec<(String, String)>, HandleError> {
        self.run(|s| s.session_titles()).await
    }

    /// Name a conversation, or with `None` give it back its agent's own title.
    pub async fn set_session_title(
        &self,
        session: String,
        title: Option<String>,
    ) -> Result<(), HandleError> {
        self.run(move |s| s.set_session_title(&session, title.as_deref()))
            .await
    }

    /// Move open terminals into a workspace, together, just before `before` or at the end.
    /// Answers whether they moved.
    pub async fn move_terminals(
        &self,
        ids: Vec<i64>,
        workspace: i64,
        before: Option<i64>,
    ) -> Result<bool, HandleError> {
        // A deadline does not cancel the write: the caller is told it failed, so the job
        // is marked abandoned and rolls back instead of landing later, with the tab
        // asleep or running in the space the daemon still has it in.
        let abandoned = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let landed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (flag, done) = (abandoned.clone(), landed.clone());
        let moved = self
            .run(move |s| {
                let moved = s.move_terminals_unless(&ids, workspace, before, Some(&flag));
                // Under the store's lock, so a caller that waits for the lock reads it final.
                done.store(
                    matches!(moved, Ok(true)),
                    std::sync::atomic::Ordering::SeqCst,
                );
                moved
            })
            .await;
        if moved.is_err() {
            abandoned.store(true, std::sync::atomic::Ordering::SeqCst);
            // One that was already committing when the flag was set lands anyway: waiting for
            // the lock tells it apart, and a move that landed is answered as one.
            // ponytail: if this wait times out too the answer stays the failure; a move stuck
            // inside its own commit past two deadlines is not closed.
            let _ = self.run(|_| Ok::<(), StoreError>(())).await;
            if landed.load(std::sync::atomic::Ordering::SeqCst) {
                return Ok(true);
            }
        }
        moved
    }

    /// Every open terminal's place in its workspace's order.
    pub async fn layout_order(&self) -> Result<Vec<(i64, i64)>, HandleError> {
        self.run(|s| s.layout_order()).await
    }

    /// Forget a terminal's name, so a cleared tab comes back cleared too.
    pub async fn clear_title(&self, id: i64) -> Result<(), HandleError> {
        self.run(move |s| s.clear_title(id)).await
    }

    pub async fn close_terminal(&self, id: i64) -> Result<bool, HandleError> {
        self.run(move |s| s.close_terminal(id, now())).await
    }

    pub async fn max_terminal_id(&self) -> Result<i64, HandleError> {
        self.run(|s| s.max_terminal_id()).await
    }

    pub async fn open_terminals(&self, workspace: i64) -> Result<Vec<TerminalRow>, HandleError> {
        self.run(move |s| s.open_terminals(workspace)).await
    }

    /// Every stored split tree, as the JSON it was written as.
    pub async fn splits(&self) -> Result<Vec<String>, HandleError> {
        self.run(move |s| s.splits()).await
    }

    /// Replace every stored split tree in one transaction.
    pub async fn set_splits(&self, trees: Vec<String>) -> Result<(), HandleError> {
        self.run(move |s| s.set_splits(&trees)).await
    }

    /// Write down what a command with this key produced, so a retry of it returns the same
    /// answer instead of doing the work again.
    pub async fn record_applied(
        &self,
        key: String,
        ok: bool,
        detail: serde_json::Value,
    ) -> Result<(), HandleError> {
        self.run(move |s| s.record_applied(&key, ok, &detail, now()))
            .await
    }

    /// What a command with this key already produced, if it has been applied.
    pub async fn applied(
        &self,
        key: String,
    ) -> Result<Option<(bool, serde_json::Value)>, HandleError> {
        self.run(move |s| s.applied(&key)).await
    }

    /// Undo a create whose shell never started: its row and its answer, in one transaction.
    pub async fn abandon_create(&self, key: String, id: i64) -> Result<(), HandleError> {
        self.run(move |s| s.abandon_create(&key, id, now())).await
    }

    /// Forget what a retry can no longer be waiting for.
    ///
    /// Once per start, on the store pool like every other write.
    pub async fn prune_applied(&self) -> Result<usize, HandleError> {
        self.run(move |s| s.prune_applied(now() - LEDGER_RETENTION_SECONDS))
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_create_is_durable_before_it_is_acknowledged() {
        let handle = StoreHandle::new(Store::in_memory().expect("open"));
        let ws = handle
            .create_workspace("w".into())
            .await
            .expect("workspace");
        let t = handle
            .create_terminal(1, ws, "/tmp".into(), "/bin/sh".into())
            .await
            .expect("terminal");
        // Read back through a separate call, which is what "durable" has to mean from the
        // outside: the row is there for the next reader, not just for the writer.
        let open = handle.open_terminals(ws).await.expect("list");
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].id, t);
    }

    /// A kept launch is applied to the agent it was read from and to no other: a row left by
    /// another program (an id handed out again), one whose json names another, and one that
    /// does not read are all ignored.
    #[tokio::test]
    async fn a_kept_launch_is_only_returned_for_its_own_program() {
        let handle = StoreHandle::new(Store::in_memory().expect("open"));
        let ws = handle.create_workspace("w".into()).await.expect("space");
        let t = handle
            .create_terminal(1, ws, "/tmp".into(), "/bin/sh".into())
            .await
            .expect("terminal");
        let launch = qoop_detect::Launch {
            program: "claude".into(),
            flags: vec!["--dangerously-skip-permissions".into()],
            env: vec![],
        };
        handle
            .keep_launch(t, Some(launch.clone()))
            .await
            .expect("kept");
        assert_eq!(handle.launch_of(t, "claude").await, Some(launch.clone()));
        assert_eq!(handle.launch_of(t, "codex").await, None, "another agent");
        let json = serde_json::to_string(&launch).unwrap();
        handle
            .set_agent_launch(t, "codex".into(), json)
            .await
            .unwrap();
        assert_eq!(
            handle.launch_of(t, "claude").await,
            None,
            "a row of another program"
        );
        assert_eq!(
            handle.launch_of(t, "codex").await,
            None,
            "json names another program"
        );
        handle
            .set_agent_launch(t, "claude".into(), "not json".into())
            .await
            .unwrap();
        assert_eq!(handle.launch_of(t, "claude").await, None, "unreadable");
        handle.keep_launch(t, None).await.expect("cleared");
        assert_eq!(handle.agent_launch(t).await.unwrap(), None);
    }

    /// One panic under the lock must not take the store away for the rest of the daemon's
    /// life: the next call works, rather than timing out forever with a message about disks.
    #[tokio::test]
    async fn a_panic_under_the_lock_does_not_poison_the_store_for_good() {
        let handle = StoreHandle::new(Store::in_memory().expect("open"));
        let panicked = handle
            .run(|_| -> Result<(), StoreError> { panic!("a bug under the lock") })
            .await;
        assert!(panicked.is_err());
        handle
            .create_workspace("w".into())
            .await
            .expect("the store works again after a panic");
    }

    #[tokio::test]
    async fn a_terminal_in_a_missing_workspace_is_refused_rather_than_silently_dropped() {
        let handle = StoreHandle::new(Store::in_memory().expect("open"));
        let err = handle
            .create_terminal(1, 404, "/tmp".into(), "/bin/sh".into())
            .await
            .expect_err("a missing workspace is not a create");
        assert!(matches!(
            err,
            HandleError::Store(StoreError::NoWorkspace(404))
        ));
    }
}
