//! The per-turn watchdog (spec 6.11, BE-14) as a pure state machine with
//! the clock passed in, so tests drive time directly.
//!
//! A running turn stalls when the core sees no ACP traffic for its session
//! for 180 s while no approval is pending and no shell command of the
//! session runs, or when a shell command runs 30 s past its timeout. A stall
//! sends `session/cancel` and marks the turn `stalled`. The session's shell
//! trees are killed 10 s later. If the cancel gets no answer in 30 s, the
//! supervisor restarts the harness.

use std::collections::HashMap;
use std::time::{Duration, Instant};

pub const SILENCE: Duration = Duration::from_secs(180);
pub const SHELL_GRACE: Duration = Duration::from_secs(30);
pub const KILL_AFTER_CANCEL: Duration = Duration::from_secs(10);
pub const CANCEL_ANSWER: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchAction {
    /// Send `session/cancel` and mark the turn `stalled`.
    Stall { session: String, token: u64 },
    /// Kill the session's shell process trees.
    KillShells { session: String },
    /// `session/cancel` got no answer: restart the harness.
    Restart { session: String },
}

#[derive(Debug)]
struct Turn {
    token: u64,
    last_traffic: Instant,
    approvals: u32,
    shells: HashMap<String, (Instant, Duration)>,
    cancelled_at: Option<Instant>,
    killed: bool,
}

pub struct Watchdog {
    turns: HashMap<String, Turn>,
    silence: Duration,
    spend_paused: bool,
}

impl Default for Watchdog {
    fn default() -> Self {
        Self::new()
    }
}

impl Watchdog {
    pub fn new() -> Self {
        Self {
            turns: HashMap::new(),
            silence: SILENCE,
            spend_paused: false,
        }
    }

    /// Pauses silence timers while `SpendPause` holds model requests, and
    /// resets each running turn's silence baseline when unpaused.
    pub fn set_spend_paused(&mut self, paused: bool, now: Instant) {
        if self.spend_paused == paused {
            return;
        }
        self.spend_paused = paused;
        if !paused {
            for turn in self.turns.values_mut() {
                if turn.cancelled_at.is_none() {
                    turn.last_traffic = now;
                }
            }
        }
    }

    /// The silence limit (180 s). Only the IT build shortens it, to run
    /// IT-27 with accelerated time.
    pub fn set_silence(&mut self, silence: Duration) {
        self.silence = silence;
    }

    pub fn turn_started(&mut self, session: &str, now: Instant) {
        self.turn_started_with_token(session, 0, now);
    }

    pub fn turn_started_with_token(&mut self, session: &str, token: u64, now: Instant) {
        self.turns.insert(
            session.to_string(),
            Turn {
                token,
                last_traffic: now,
                approvals: 0,
                shells: HashMap::new(),
                cancelled_at: None,
                killed: false,
            },
        );
    }

    /// The turn ended, or the `session/cancel` was answered.
    pub fn turn_ended(&mut self, session: &str) {
        self.turns.remove(session);
    }

    /// Ends the watch only if `token` still matches the active turn on `session`,
    /// so an unwinding stalled turn never removes a newer turn's watch.
    pub fn turn_ended_if(&mut self, session: &str, token: u64) {
        if self.turns.get(session).is_some_and(|t| t.token == token) {
            self.turns.remove(session);
        }
    }

    pub fn traffic(&mut self, session: &str, now: Instant) {
        if let Some(turn) = self.turns.get_mut(session) {
            turn.last_traffic = now;
        }
    }

    pub fn approval_pending(&mut self, session: &str, pending: bool, now: Instant) {
        if let Some(turn) = self.turns.get_mut(session) {
            if pending {
                turn.approvals += 1;
            } else {
                turn.approvals = turn.approvals.saturating_sub(1);
            }
            turn.last_traffic = now;
        }
    }

    pub fn shell_started(&mut self, session: &str, call: &str, timeout: Duration, now: Instant) {
        if let Some(turn) = self.turns.get_mut(session) {
            turn.shells.insert(call.to_string(), (now, timeout));
        }
    }

    pub fn shell_ended(&mut self, session: &str, call: &str, now: Instant) {
        if let Some(turn) = self.turns.get_mut(session) {
            turn.shells.remove(call);
            turn.last_traffic = now;
        }
    }

    pub fn is_running(&self, session: &str) -> bool {
        self.turns.contains_key(session)
    }

    /// What to do now.
    pub fn tick(&mut self, now: Instant) -> Vec<WatchAction> {
        let disabled = ti_break!("watchdog-off") || ti_break!("it-watchdog-off");
        let mut actions = Vec::new();
        for (session, turn) in &mut self.turns {
            if disabled {
                break;
            }
            match turn.cancelled_at {
                None => {
                    let silent = !self.spend_paused
                        && turn.approvals == 0
                        && turn.shells.is_empty()
                        && now.duration_since(turn.last_traffic) >= self.silence;
                    let overdue = turn.shells.values().any(|(start, timeout)| {
                        now.duration_since(*start) >= *timeout + SHELL_GRACE
                    });
                    if silent || overdue {
                        turn.cancelled_at = Some(now);
                        actions.push(WatchAction::Stall {
                            session: session.clone(),
                            token: turn.token,
                        });
                    }
                }
                Some(at) => {
                    if !turn.killed && now.duration_since(at) >= KILL_AFTER_CANCEL {
                        turn.killed = true;
                        actions.push(WatchAction::KillShells {
                            session: session.clone(),
                        });
                    }
                    if now.duration_since(at) >= CANCEL_ANSWER {
                        actions.push(WatchAction::Restart {
                            session: session.clone(),
                        });
                    }
                }
            }
        }
        actions.retain(|action| !matches!(action, WatchAction::Restart { .. }) || !disabled);
        for action in &actions {
            if let WatchAction::Restart { session } = action {
                self.turns.remove(session);
            }
        }
        actions
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: &str = "s";

    #[test]
    fn silence_stalls_then_kills_then_restarts() {
        let t0 = Instant::now();
        let mut w = Watchdog::new();
        w.turn_started(S, t0);
        assert!(w.tick(t0 + Duration::from_secs(179)).is_empty());
        w.traffic(S, t0 + Duration::from_secs(100));
        assert!(w.tick(t0 + Duration::from_secs(279)).is_empty());
        let at = t0 + Duration::from_secs(280);
        assert_eq!(
            w.tick(at),
            vec![WatchAction::Stall {
                session: S.into(),
                token: 0
            }]
        );
        assert!(w.tick(at + Duration::from_secs(9)).is_empty());
        assert_eq!(
            w.tick(at + Duration::from_secs(10)),
            vec![WatchAction::KillShells { session: S.into() }]
        );
        assert_eq!(
            w.tick(at + Duration::from_secs(30)),
            vec![WatchAction::Restart { session: S.into() }]
        );
        assert!(!w.is_running(S));
    }

    #[test]
    fn answered_cancel_ends_the_watch() {
        let t0 = Instant::now();
        let mut w = Watchdog::new();
        w.turn_started(S, t0);
        assert_eq!(w.tick(t0 + SILENCE).len(), 1);
        w.turn_ended(S);
        assert!(w.tick(t0 + SILENCE + CANCEL_ANSWER).is_empty());
    }

    #[test]
    fn pending_approval_or_running_shell_holds_the_turn() {
        let t0 = Instant::now();
        let mut w = Watchdog::new();
        w.turn_started(S, t0);
        w.approval_pending(S, true, t0);
        assert!(w.tick(t0 + Duration::from_secs(3600)).is_empty());
        w.approval_pending(S, false, t0 + Duration::from_secs(3600));
        w.shell_started(
            S,
            "c1",
            Duration::from_secs(300),
            t0 + Duration::from_secs(3600),
        );
        assert!(w.tick(t0 + Duration::from_secs(3600 + 329)).is_empty());
    }

    #[test]
    fn shell_past_its_timeout_stalls() {
        let t0 = Instant::now();
        let mut w = Watchdog::new();
        w.turn_started(S, t0);
        w.shell_started(S, "c1", Duration::from_secs(300), t0);
        w.traffic(S, t0 + Duration::from_secs(320));
        assert!(w.tick(t0 + Duration::from_secs(329)).is_empty());
        assert_eq!(
            w.tick(t0 + Duration::from_secs(330)),
            vec![WatchAction::Stall {
                session: S.into(),
                token: 0
            }]
        );
    }

    #[test]
    fn spend_pause_pauses_silence_timer_and_resumes_on_unpause() {
        let t0 = Instant::now();
        let mut w = Watchdog::new();
        w.turn_started(S, t0);
        // Pause silence timers while SpendPause holds upstream requests.
        w.set_spend_paused(true, t0 + Duration::from_secs(100));
        assert!(w.tick(t0 + SILENCE * 5).is_empty());
        // Unpause: silence timer resumes from the unpause instant, never
        // stalling immediately for the time spent paused.
        let t1 = t0 + Duration::from_secs(1000);
        w.set_spend_paused(false, t1);
        assert!(w.tick(t1 + SILENCE - Duration::from_secs(1)).is_empty());
        assert_eq!(
            w.tick(t1 + SILENCE),
            vec![WatchAction::Stall {
                session: S.into(),
                token: 0
            }]
        );
    }

    #[test]
    fn stale_turn_ended_if_does_not_clear_newer_turn_watch() {
        let t0 = Instant::now();
        let mut w = Watchdog::new();
        w.turn_started_with_token(S, 1, t0);
        assert_eq!(
            w.tick(t0 + SILENCE),
            vec![WatchAction::Stall {
                session: S.into(),
                token: 1
            }]
        );
        // Turn 2 starts on the same session before Turn 1 unwinds.
        let t2 = t0 + SILENCE + Duration::from_secs(1);
        w.turn_started_with_token(S, 2, t2);
        // Turn 1's late teardown must NOT clear Turn 2's watch.
        w.turn_ended_if(S, 1);
        assert!(w.is_running(S));
        assert!(w.tick(t2 + SILENCE - Duration::from_secs(1)).is_empty());
        assert_eq!(
            w.tick(t2 + SILENCE),
            vec![WatchAction::Stall {
                session: S.into(),
                token: 2
            }]
        );
    }
}
