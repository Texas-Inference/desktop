//! Ties one ACP connection to the core: notifications go through the
//! mapper (spec 9), permission requests through the broker (spec 6.8, 6.9),
//! and sessions get the checks and mode spec 6.11 requires.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::sync::mpsc;

use crate::events::{CoreEvent, EventSink, StopReason};
use crate::harness::acp_client::{AcpClient, AcpError, Inbound, MODE_APPROVE};
use crate::harness::broker::Broker;
use crate::harness::mapping::{self, AcpEvent, Mapper};
use crate::harness::supervisor::ConnectionHandler;
use crate::harness::watchdog::{WatchAction, Watchdog};

/// Where mapped events go: the UI and the store (step 6).
pub trait AcpEventSink: Send + Sync + 'static {
    fn emit(&self, event: AcpEvent);
    /// Called as soon as `ti-agent` exits, BEFORE interrupted turns are closed,
    /// so cached `session_id`s are cleared before `running` drops to `false`.
    /// Returns an exit generation token passed back to `agent_exited`.
    fn agent_exiting(&self) -> u64 {
        0
    }
    /// Called after interrupted turns have been closed on `ti-agent` exit.
    fn agent_exited(&self, _exit_gen: u64) {}
    /// The agent reported that `session_id` is unknown/missing.
    fn session_invalidated(&self, _chat_id: &str, _session_id: &str) {}
}

/// Forwards `CoreEvent`s to the UI and drops the rest (until step 6 adds the
/// store).
pub struct UiForwarder(pub Arc<dyn EventSink>);

impl AcpEventSink for UiForwarder {
    fn emit(&self, event: AcpEvent) {
        if let AcpEvent::Core(core) = event {
            self.0.emit(core);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SessionError {
    #[error("the agent is not running")]
    NotRunning,
    #[error("{0}")]
    Check(String),
    #[error(transparent)]
    Acp(#[from] AcpError),
    #[error("the agent did not switch to approve mode")]
    ModeMismatch,
}

impl SessionError {
    pub fn code(&self) -> &'static str {
        match self {
            SessionError::NotRunning => "harness_not_running",
            SessionError::Check(_) => "harness_check_failed",
            SessionError::Acp(_) => "acp_error",
            SessionError::ModeMismatch => "mode_mismatch",
        }
    }

    pub fn is_unknown_session(&self) -> bool {
        matches!(self, SessionError::Acp(err) if err.is_unknown_session())
    }
}

#[derive(Debug, Clone)]
struct TurnInfo {
    chat_id: String,
    token: u64,
    broker_turn: String,
}

#[derive(Debug, Clone, Copy)]
struct Process {
    pid: u32,
    pgid: Option<u32>,
}

pub struct Dispatcher {
    mapper: Arc<Mutex<Mapper>>,
    broker: Arc<Broker>,
    sink: Arc<dyn AcpEventSink>,
    client: Mutex<Option<AcpClient>>,
    agent_pid: Mutex<Option<u32>>,
    turns: Mutex<HashMap<String, TurnInfo>>,
    next_turn: AtomicU64,
    watchdog: Mutex<Watchdog>,
    processes: Mutex<HashMap<String, Vec<(String, Process)>>>,
    me: std::sync::Weak<Self>,
}

use crate::lock;

impl Dispatcher {
    pub fn new(broker: Arc<Broker>, sink: Arc<dyn AcpEventSink>) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            me: me.clone(),
            mapper: Arc::new(Mutex::new(Mapper::new())),
            broker,
            sink,
            client: Mutex::new(None),
            agent_pid: Mutex::new(None),
            turns: Mutex::new(HashMap::new()),
            next_turn: AtomicU64::new(0),
            watchdog: Mutex::new(Watchdog::new()),
            processes: Mutex::new(HashMap::new()),
        })
    }

    /// Sets the live `ti-agent` PID used to verify shell process ancestry.
    pub fn set_agent_pid(&self, pid: Option<u32>) {
        *lock(&self.agent_pid) = pid;
    }

    /// Verifies that a reported shell `pid` (and optional `pgid`) belongs to
    /// the running `ti-agent` process tree.
    fn verify_ingress(&self, pid: u32, pgid: Option<u32>) -> Option<(u32, Option<u32>)> {
        if ti_break!("dispatch-unverified-pid") {
            return Some((pid, pgid));
        }
        let root = (*lock(&self.agent_pid))?;
        let desc = crate::harness::proctree::descendants(root);
        if !desc.contains(&pid) {
            return None;
        }
        let clean_pgid = pgid.filter(|g| *g == pid || desc.contains(g));
        Some((pid, clean_pgid))
    }

    /// Kills a previously verified process: full tree if still a descendant of
    /// `agent_pid`, or only its verified process group if the shell exited and
    /// left a reparented background job (spec 6.11).
    fn kill_verified(&self, process: Process) {
        if ti_break!("dispatch-unverified-pid") {
            crate::harness::proctree::kill_tree(process.pid, process.pgid);
            return;
        }
        let Some(root) = *lock(&self.agent_pid) else {
            return;
        };
        if crate::harness::proctree::descendants(root).contains(&process.pid) {
            crate::harness::proctree::kill_tree(process.pid, process.pgid);
        } else if let Some(pgid) = process.pgid
            && crate::harness::proctree::group_alive(Some(pgid))
        {
            crate::harness::proctree::kill_group(pgid);
        }
    }

    /// Shortens the watchdog's silence limit (the IT build only).
    pub fn set_watchdog_silence(&self, silence: Duration) {
        lock(&self.watchdog).set_silence(silence);
    }

    /// Pauses or resumes watchdog silence timers while `SpendPause` is active.
    pub fn set_spend_paused(&self, paused: bool, now: Instant) {
        lock(&self.watchdog).set_spend_paused(paused, now);
    }

    /// The chat's session is gone (chat deleted or project removed).
    pub fn forget(&self, session_id: &str) {
        lock(&self.watchdog).turn_ended(session_id);
        lock(&self.turns).remove(session_id);
        lock(&self.mapper).forget(session_id);
    }

    #[cfg(test)]
    pub(crate) fn mapper_knows_session(&self, session_id: &str) -> bool {
        lock(&self.mapper).is_known_session(session_id)
    }

    #[cfg(test)]
    pub(crate) fn register_test_session(&self, session_id: &str, chat_id: &str) {
        lock(&self.mapper).register(session_id, chat_id);
    }

    /// True while a turn of this session runs.
    pub fn is_running(&self, session_id: &str) -> bool {
        lock(&self.turns).contains_key(session_id)
    }

    /// The running shell processes of a chat (`list_processes`).
    pub fn processes(&self, chat_id: &str) -> Vec<(String, u32)> {
        lock(&self.processes)
            .get(chat_id)
            .map(|list| list.iter().map(|(call, p)| (call.clone(), p.pid)).collect())
            .unwrap_or_default()
    }

    /// Stops one process tree of a chat (`stop_process`).
    pub fn stop_process(&self, chat_id: &str, pid: u32) -> bool {
        let found = lock(&self.processes).get_mut(chat_id).and_then(|list| {
            let index = list.iter().position(|(_, p)| p.pid == pid)?;
            Some(list.remove(index).1)
        });
        match found {
            Some(process) => {
                self.kill_verified(process);
                true
            }
            None => false,
        }
    }

    fn client(&self) -> Result<AcpClient, SessionError> {
        lock(&self.client).clone().ok_or(SessionError::NotRunning)
    }

    async fn pump(self: Arc<Self>, mut inbound: mpsc::UnboundedReceiver<Inbound>) {
        while let Some(message) = inbound.recv().await {
            match message {
                Inbound::Notification(params) => self.on_notification(&params),
                Inbound::Permission { request, responder } => {
                    let session = request
                        .get("sessionId")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let asking = request
                        .pointer("/toolCall/_meta/goose/sessionId")
                        .and_then(Value::as_str)
                        .unwrap_or(&session)
                        .to_string();
                    let parent_meta = request
                        .pointer("/toolCall/_meta/goose/parentSessionId")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    let call = request
                        .pointer("/toolCall/toolCallId")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let (fallback, synthesized) = {
                        let mut mapper = lock(&self.mapper);
                        let parent = match parent_meta.as_deref() {
                            Some(p)
                                if p != session
                                    && mapper.is_known_session(p)
                                    && mapper.root_of(p) == session =>
                            {
                                p
                            }
                            _ => session.as_str(),
                        };
                        match mapper.attribute_subagent(&asking, parent) {
                            Ok(_) => {
                                let known =
                                    mapper.known_tools().get(&(asking.clone(), call)).cloned();
                                let synthesized = mapper.subagent_call(&request);
                                (Ok(known), synthesized)
                            }
                            Err(()) => (Err(()), None),
                        }
                    };
                    if let Some(event) = synthesized {
                        self.sink.emit(event);
                    }
                    // A `_meta.goose.sessionId` this chat's delegate did not
                    // make (another chat's session, say) is refused.
                    let Ok(fallback) = fallback else {
                        let _ = responder
                            .respond(crate::harness::acp_client::answer::reject_once(&request));
                        continue;
                    };
                    let root = lock(&self.mapper).root_of(&session);
                    lock(&self.watchdog).approval_pending(&root, true, Instant::now());
                    let this = self.clone();
                    tokio::spawn(async move {
                        let outcome = this.broker.decide(&request, fallback).await;
                        let _ = responder.respond(outcome.response);
                        lock(&this.watchdog).approval_pending(&root, false, Instant::now());
                    });
                }
                Inbound::Closed => break,
            }
        }
    }

    fn on_notification(&self, params: &Value) {
        let session = params
            .get("sessionId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let events = lock(&self.mapper).on_notification(params);
        let root = lock(&self.mapper).root_of(&session);
        lock(&self.watchdog).traffic(&root, Instant::now());
        for event in events {
            match &event {
                AcpEvent::ShellProcess {
                    chat_id,
                    tool_call_id,
                    pid,
                    pgid,
                } => {
                    if let Some((verified_pid, verified_pgid)) = self.verify_ingress(*pid, *pgid) {
                        lock(&self.processes)
                            .entry(chat_id.clone())
                            .or_default()
                            .push((
                                tool_call_id.clone(),
                                Process {
                                    pid: verified_pid,
                                    pgid: verified_pgid,
                                },
                            ));
                        lock(&self.watchdog).shell_started(
                            &root,
                            tool_call_id,
                            Duration::from_secs(u64::from(
                                crate::harness::env::DEFAULT_EXTENSION_TIMEOUT,
                            )),
                            Instant::now(),
                        );
                    }
                }
                AcpEvent::ToolFinished {
                    chat_id,
                    tool_call_id,
                    ..
                } => {
                    self.broker.command_finished(chat_id, tool_call_id);
                    // A background job left running keeps its group, so
                    // Stop and quit still kill it (spec 6.11).
                    if let Some(list) = lock(&self.processes).get_mut(chat_id) {
                        list.retain(|(call, p)| {
                            call != tool_call_id || crate::harness::proctree::group_alive(p.pgid)
                        });
                    }
                    lock(&self.watchdog).shell_ended(&root, tool_call_id, Instant::now());
                }
                _ => {}
            }
            self.sink.emit(event);
        }
    }

    /// `session/new` with the checks of spec 6.11 (`permission.yaml` and the
    /// sidecar hashes, from `check`), then `set_mode approve`.
    pub async fn new_session(
        &self,
        chat_id: &str,
        cwd: PathBuf,
        mcp_servers: Vec<Value>,
        check: impl FnOnce() -> Result<(), String>,
    ) -> Result<String, SessionError> {
        check().map_err(SessionError::Check)?;
        let client = self.client()?;
        let started = client.new_session(&cwd, mcp_servers).await?;
        {
            let mut mapper = lock(&self.mapper);
            mapper.register(&started.session_id, chat_id);
            mapper.set_cwd(&started.session_id, &cwd.display().to_string());
        }
        self.approve_mode(
            &client,
            &started.session_id,
            started.current_mode.as_deref(),
        )
        .await?;
        Ok(started.session_id)
    }

    /// `session/load`, with UI emission suppressed while history replays.
    pub async fn load_session(
        &self,
        chat_id: &str,
        session_id: &str,
        cwd: PathBuf,
        mcp_servers: Vec<Value>,
        check: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), SessionError> {
        check().map_err(SessionError::Check)?;
        let client = self.client()?;
        {
            let mut mapper = lock(&self.mapper);
            mapper.register(session_id, chat_id);
            mapper.set_cwd(session_id, &cwd.display().to_string());
            mapper.set_replaying(session_id, true);
        }
        let result = client.load_session(session_id, &cwd, mcp_servers).await;
        lock(&self.mapper).set_replaying(session_id, false);
        let started = result?;
        self.approve_mode(&client, session_id, started.current_mode.as_deref())
            .await
    }

    async fn approve_mode(
        &self,
        client: &AcpClient,
        session_id: &str,
        reported: Option<&str>,
    ) -> Result<(), SessionError> {
        let set = client.set_mode_approve(session_id).await;
        if set.is_err() || reported.is_some_and(|mode| mode != MODE_APPROVE) {
            return Err(SessionError::ModeMismatch);
        }
        Ok(())
    }

    /// One turn. Emits `turn_started` and, at the end, the mapped
    /// `turn_ended` with the message flush.
    pub async fn prompt(
        &self,
        chat_id: &str,
        session_id: &str,
        text: &str,
    ) -> Result<StopReason, SessionError> {
        let client = self.client()?;
        let token = self.next_turn.fetch_add(1, Ordering::Relaxed) + 1;
        let broker_turn = self.broker.turn_started(chat_id);
        lock(&self.turns).insert(
            session_id.to_string(),
            TurnInfo {
                chat_id: chat_id.to_string(),
                token,
                broker_turn: broker_turn.clone(),
            },
        );
        lock(&self.watchdog).turn_started_with_token(session_id, token, Instant::now());
        self.sink.emit(AcpEvent::Core(CoreEvent::TurnStarted {
            chat_id: chat_id.to_string(),
        }));
        let result = client.prompt(session_id, text).await;
        let unknown_session = matches!(&result, Err(err) if err.is_unknown_session());
        if result.is_err() && !unknown_session {
            // A dead agent fails the prompt before the supervisor notices.
            // Give it a moment to close this turn as interrupted.
            for _ in 0..40 {
                if !lock(&self.turns)
                    .get(session_id)
                    .is_some_and(|t| t.token == token)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
        lock(&self.watchdog).turn_ended_if(session_id, token);
        self.broker.turn_ended_if(chat_id, &broker_turn);
        let was_running = {
            let mut turns = lock(&self.turns);
            if turns.get(session_id).is_some_and(|t| t.token == token) {
                turns.remove(session_id);
                true
            } else {
                false
            }
        };
        let reason = match result {
            Ok(reason) => mapping::stop_reason(&reason),
            Err(err) => {
                if !was_running {
                    // Already closed as interrupted or stalled; do not disturb
                    // any newer turn that may already be running on session_id.
                    return Err(err.into());
                }
                if unknown_session {
                    self.sink.session_invalidated(chat_id, session_id);
                }
                self.sink.emit(AcpEvent::Core(CoreEvent::Error {
                    chat_id: Some(chat_id.to_string()),
                    code: "acp_error".into(),
                    message: err.message.clone(),
                }));
                StopReason::Cancelled
            }
        };
        if was_running {
            let events = lock(&self.mapper).on_turn_end(session_id, reason);
            for event in events {
                self.sink.emit(event);
            }
            if unknown_session {
                lock(&self.mapper).forget(session_id);
            }
        }
        Ok(reason)
    }

    /// A command prompt that does not start a turn (Goose's `/compact`).
    /// Its notifications still go through the mapper.
    pub async fn command(&self, session_id: &str, text: &str) -> Result<String, SessionError> {
        let client = self.client()?;
        lock(&self.watchdog).traffic(session_id, Instant::now());
        match client.prompt(session_id, text).await {
            Ok(reason) => Ok(reason),
            Err(err) => {
                if err.is_unknown_session() {
                    let chat = lock(&self.mapper).chat_of(session_id);
                    lock(&self.mapper).forget(session_id);
                    if let Some(chat_id) = chat {
                        self.sink.session_invalidated(&chat_id, session_id);
                    }
                }
                Err(err.into())
            }
        }
    }

    /// Stop (spec 6.11): `session/cancel`, pending approvals `cancelled`,
    /// egress credentials revoked, and every shell tree of the chat killed.
    pub fn stop(&self, chat_id: &str, session_id: &str) {
        if let Ok(client) = self.client() {
            let _ = client.cancel(session_id);
        }
        self.broker.stop_chat(chat_id);
        if !ti_break!("it-stop-session-only") {
            self.kill_shells(chat_id);
        }
    }

    fn kill_shells(&self, chat_id: &str) {
        let processes = lock(&self.processes).remove(chat_id).unwrap_or_default();
        for (_, process) in processes {
            self.kill_verified(process);
        }
    }

    fn close_turn(&self, session_id: &str, expected_token: Option<u64>, reason: StopReason) {
        let turn = {
            let mut turns = lock(&self.turns);
            if expected_token
                .is_none_or(|tok| turns.get(session_id).is_some_and(|t| t.token == tok))
            {
                turns.remove(session_id)
            } else {
                None
            }
        };
        let Some(turn) = turn else {
            return;
        };
        self.broker.turn_ended_if(&turn.chat_id, &turn.broker_turn);
        let mut events = lock(&self.mapper).on_turn_end(session_id, reason);
        if events.is_empty() {
            events.push(AcpEvent::Core(CoreEvent::TurnEnded {
                chat_id: turn.chat_id.clone(),
                stop_reason: reason,
            }));
        }
        for event in events {
            self.sink.emit(event);
        }
    }

    /// Runs the watchdog. Returns true when the harness must restart.
    pub fn tick(&self, now: Instant) -> bool {
        let actions = lock(&self.watchdog).tick(now);
        let mut restart = false;
        for action in actions {
            match action {
                WatchAction::Stall { session, token } => {
                    let chat = lock(&self.turns)
                        .get(&session)
                        .filter(|t| t.token == token)
                        .map(|t| t.chat_id.clone());
                    let Some(chat) = chat else {
                        continue;
                    };
                    if let Ok(client) = self.client() {
                        let _ = client.cancel(&session);
                    }
                    self.broker.stop_chat(&chat);
                    self.close_turn(&session, Some(token), StopReason::Stalled);
                }
                WatchAction::KillShells { session } => {
                    if let Some(chat) = lock(&self.mapper).chat_of(&session) {
                        self.kill_shells(&chat);
                    }
                }
                WatchAction::Restart { .. } => restart = true,
            }
        }
        restart
    }
}

impl ConnectionHandler for Dispatcher {
    fn agent_pid(&self, pid: Option<u32>) {
        self.set_agent_pid(pid);
    }

    fn connected(&self, client: AcpClient, inbound: mpsc::UnboundedReceiver<Inbound>) {
        *lock(&self.client) = Some(client);
        if let Some(this) = self.me.upgrade() {
            tokio::spawn(this.pump(inbound));
        }
    }

    fn exited(&self) {
        *lock(&self.client) = None;
        lock(&self.processes).clear();
        self.broker.agent_exited();
        // Clear cached session_ids BEFORE close_turn emits TurnEnded and drops
        // runtime.running to false, preventing any concurrent turn from seeing
        // running=false with a stale session_id.
        let exit_gen = self.sink.agent_exiting();
        let sessions: Vec<(String, u64)> = lock(&self.turns)
            .iter()
            .map(|(s, t)| (s.clone(), t.token))
            .collect();
        for (session, token) in sessions {
            lock(&self.watchdog).turn_ended_if(&session, token);
            if ti_break!("it-no-interrupted") {
                let mut turns = lock(&self.turns);
                if turns.get(&session).is_some_and(|t| t.token == token) {
                    turns.remove(&session);
                }
                continue;
            }
            self.close_turn(&session, Some(token), StopReason::Interrupted);
        }
        lock(&self.mapper).clear();
        self.sink.agent_exited(exit_gen);
    }

    fn quitting(&self) {
        self.broker.approvals.cancel_all();
        let chats: Vec<String> = lock(&self.processes).keys().cloned().collect();
        for chat in chats {
            self.kill_shells(&chat);
        }
        self.broker.credentials.revoke_all();
    }
}

#[cfg(test)]
#[path = "dispatch_tests.rs"]
mod tests;
