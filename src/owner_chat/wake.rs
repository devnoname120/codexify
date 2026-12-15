use crate::agent_automation::{AutomationActionKind, AutomationActionStatus, AutomationTaskState};
use crate::markdown_chat::{OFFLINE_AFTER_MS, OwnerChatSummary};
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WakeStatus {
    phase: &'static str,
    label: String,
    description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    until_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sent_at_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_retry_at_ms: Option<u64>,
}

impl WakeStatus {
    pub(super) fn phase(&self) -> &'static str {
        self.phase
    }

    pub(super) fn sent_at_ms(&self) -> Option<u64> {
        self.sent_at_ms
    }

    pub(super) fn next_retry_at_ms(&self) -> Option<u64> {
        self.next_retry_at_ms
    }
}

#[derive(Debug, Clone)]
pub(super) struct BreakerHold {
    pub until_ms: u64,
    pub reason: Option<String>,
}

#[derive(Default)]
pub(super) struct Activity {
    offline_after_ms: Option<u64>,
    last_call: Option<u64>,
    last_user: Option<u64>,
    stopped: bool,
    waiting_until: Option<u64>,
    idle_until: Option<u64>,
    presence_until: Option<u64>,
}

impl From<&OwnerChatSummary> for Activity {
    fn from(summary: &OwnerChatSummary) -> Self {
        Self {
            offline_after_ms: None,
            last_call: summary.last_agent_call_at_ms,
            last_user: summary.last_user_entry_at_ms,
            stopped: summary.agent_stop_requested,
            waiting_until: summary.agent_waiting_until_ms,
            idle_until: summary.agent_idle_until_ms,
            presence_until: summary.agent_presence_until_ms,
        }
    }
}

impl Activity {
    pub fn with_offline_timeout(mut self, timeout: u64) -> Self {
        self.offline_after_ms = Some(timeout);
        self
    }

    pub fn offline(&self, now: u64) -> bool {
        !self.stopped
            && ![self.waiting_until, self.idle_until]
                .into_iter()
                .flatten()
                .any(|until| now < until)
            && self.presence_until.map_or_else(
                || {
                    self.last_call.is_none_or(|last| {
                        now.saturating_sub(last)
                            >= self.offline_after_ms.unwrap_or(OFFLINE_AFTER_MS)
                    })
                },
                |until| now >= until,
            )
    }
}

#[cfg(test)]
pub(super) fn status(
    state: &AutomationTaskState,
    activity: &Activity,
    queued_messages: bool,
    enabled: bool,
    now: u64,
) -> Option<WakeStatus> {
    status_with_hold(state, activity, queued_messages, enabled, now, None)
}

pub(super) fn status_with_hold(
    state: &AutomationTaskState,
    activity: &Activity,
    queued_messages: bool,
    enabled: bool,
    now: u64,
    hold: Option<&BreakerHold>,
) -> Option<WakeStatus> {
    if !enabled
        || !activity.offline(now)
        || state.pairing.verified_owner_generation.is_none()
        || state.action_needs_attention_at(now)
        || state.action.status == AutomationActionStatus::Cancelled
    {
        return None;
    }
    // This receipt is immutable across later action-status updates. An ambiguous
    // action's sendAccepted flag alone is not proof that ChatGPT accepted Send.
    let sent = state.turn_renewal.send.as_ref().filter(|send| {
        state.action.id.as_deref() == Some(send.action_id.as_str())
            && send.pairing_generation == state.pairing.generation
            && Some(send.owner_generation) == state.pairing.verified_owner_generation
    });
    if let Some(send) = sent.filter(|send| activity.last_call.is_none_or(|last| last < send.at_ms))
    {
        let next_retry_at_ms = state.goal_retry_at_ms().filter(|&at| at > now);
        let offline_after = activity.offline_after_ms.unwrap_or(OFFLINE_AFTER_MS);
        if next_retry_at_ms.is_none() && now.saturating_sub(send.at_ms) >= offline_after {
            return None;
        }
        let elapsed_secs = now.saturating_sub(send.at_ms) / 1_000;
        let label = if elapsed_secs >= 60 {
            format!("Sent · waiting ({})", format_elapsed(elapsed_secs))
        } else {
            "Sent · waiting for agent".into()
        };
        let description = if let Some(retry_at) = next_retry_at_ms {
            format!(
                "Message sent to ChatGPT; waiting for the agent's first tool call. Automatic retry in {}.",
                format_remaining(retry_at, now)
            )
        } else {
            "Message sent to ChatGPT; waiting for the agent's first tool call.".into()
        };
        return Some(WakeStatus {
            phase: "waiting",
            label,
            description,
            until_ms: None,
            sent_at_ms: Some(send.at_ms),
            next_retry_at_ms,
        });
    }
    if state.approval_resume.as_ref().is_some_and(|resume| {
        resume.pairing_generation == state.pairing.generation
            && Some(resume.owner_generation) == state.pairing.verified_owner_generation
            && activity
                .last_call
                .is_none_or(|last| last < resume.resumed_at_ms)
    }) {
        return Some(WakeStatus {
            phase: "waiting",
            label: "Waiting for agent".into(),
            description:
                "Conversation resumed after approval; waiting for the agent's next tool call."
                    .into(),
            until_ms: None,
            sent_at_ms: None,
            next_retry_at_ms: None,
        });
    }
    if state.action.kind != Some(AutomationActionKind::PairVerify) {
        match state.action.status {
            AutomationActionStatus::Queued => {
                if let Some(hold) = hold.filter(|hold| now < hold.until_ms) {
                    return Some(paused(hold, now));
                }
                return Some(queued());
            }
            AutomationActionStatus::Navigating | AutomationActionStatus::Sending => {
                return Some(WakeStatus {
                    phase: "sending",
                    label: "Sending to ChatGPT".into(),
                    description:
                        "Opening the conversation and submitting the wake-up message to ChatGPT."
                            .into(),
                    until_ms: None,
                    sent_at_ms: None,
                    next_retry_at_ms: None,
                });
            }
            _ => {}
        }
    }
    if queued_messages
        || activity
            .last_user
            .is_some_and(|user| activity.last_call.is_none_or(|last| user > last))
    {
        return Some(queued());
    }
    None
}

fn format_elapsed(secs: u64) -> String {
    if secs >= 3600 {
        let hours = secs / 3600;
        let mins = (secs % 3600) / 60;
        if mins == 0 {
            format!("{hours}h")
        } else {
            format!("{hours}h {mins}m")
        }
    } else {
        format!("{}m", secs / 60)
    }
}

fn format_remaining(until_ms: u64, now: u64) -> String {
    let secs = until_ms.saturating_sub(now).div_ceil(1_000);
    if secs >= 60 {
        let mins = secs / 60;
        let rem = secs % 60;
        if rem == 0 {
            format!("{mins}m")
        } else {
            format!("{mins}m {rem}s")
        }
    } else {
        format!("{secs}s")
    }
}

fn paused(hold: &BreakerHold, now: u64) -> WakeStatus {
    let remaining = format_remaining(hold.until_ms, now);
    let reason = hold
        .reason
        .as_deref()
        .map(|reason| format!(" ({reason})"))
        .unwrap_or_default();
    WakeStatus {
        phase: "paused",
        label: "Paused · activity guard".into(),
        description: format!(
            "Automatic wakes paused by activity guard{reason}. Resumes in {remaining}, or click Do now / send a message to run immediately."
        ),
        until_ms: Some(hold.until_ms),
        sent_at_ms: None,
        next_retry_at_ms: None,
    }
}

fn queued() -> WakeStatus {
    WakeStatus {
        phase: "queued",
        label: "Queued to wake".into(),
        description:
            "Message queued to wake the agent; submission to ChatGPT has not been confirmed yet."
                .into(),
        until_ms: None,
        sent_at_ms: None,
        next_retry_at_ms: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_automation::turn_renewal::TurnSend;

    #[test]
    fn wake_indicators_follow_submission_proof_and_never_resurrect_after_activity() {
        let mut state = AutomationTaskState::default();
        state.pairing.verified_owner_generation = Some(0);
        state.action.id = Some("wake-action".into());
        state.action.kind = Some(AutomationActionKind::OfflineGoal);
        state.action.status = AutomationActionStatus::Queued;
        let mut activity = Activity::default();
        assert_eq!(
            status(&state, &activity, false, true, 1_000_000)
                .unwrap()
                .phase,
            "queued"
        );
        state.action.status = AutomationActionStatus::Sending;
        assert_eq!(
            status(&state, &activity, false, true, 1_000_000)
                .unwrap()
                .phase,
            "sending"
        );
        state.action.status = AutomationActionStatus::Idle;
        state.action.send_accepted = Some(true);
        assert!(
            status(&state, &activity, false, true, 1_000_000).is_none(),
            "a flag alone is not a Send receipt"
        );
        state.turn_renewal.send = Some(TurnSend {
            action_id: "wake-action".into(),
            at_ms: 999_000,
            model: None,
            effort: None,
            pairing_generation: state.pairing.generation,
            owner_generation: 0,
        });
        assert_eq!(
            status(&state, &activity, false, true, 1_000_000)
                .unwrap()
                .phase,
            "waiting"
        );
        state.action.updated_at_ms = Some(999_999);
        activity.last_call = Some(999_001);
        assert!(
            status(&state, &activity, false, true, 1_000_000).is_none(),
            "later idle must not resurrect the spinner"
        );
        activity.last_call = None;
        state.action.status = AutomationActionStatus::Failed;
        state.action.last_error = Some("Send failed".into());
        assert!(status(&state, &activity, false, true, 1_000_000).is_none());
    }

    #[test]
    fn queued_messages_show_pending_but_online_waiting_stopped_and_disabled_chats_do_not() {
        let mut state = AutomationTaskState::default();
        state.pairing.verified_owner_generation = Some(0);
        let mut activity = Activity::default();
        assert_eq!(
            status(&state, &activity, true, true, 1_000_000)
                .unwrap()
                .phase,
            "queued"
        );
        assert!(status(&state, &activity, true, false, 1_000_000).is_none());
        activity.stopped = true;
        assert!(status(&state, &activity, true, true, 1_000_000).is_none());
        activity.stopped = false;
        activity.waiting_until = Some(1_000_001);
        assert!(status(&state, &activity, true, true, 1_000_000).is_none());
        activity.waiting_until = None;
        activity.last_call = Some(999_999);
        assert!(status(&state, &activity, true, true, 1_000_000).is_none());
    }

    #[test]
    fn queued_actions_held_by_activity_guard_report_paused_with_reason_and_deadline() {
        let mut state = AutomationTaskState::default();
        state.pairing.verified_owner_generation = Some(0);
        state.action.id = Some("wake-action".into());
        state.action.kind = Some(AutomationActionKind::OfflineGoal);
        state.action.status = AutomationActionStatus::Queued;
        let activity = Activity::default();
        let hold = BreakerHold {
            until_ms: 1_090_000,
            reason: Some("60 worker turns in 10 minutes reached the limit of 60".into()),
        };
        let paused = status_with_hold(&state, &activity, false, true, 1_000_000, Some(&hold))
            .expect("paused status");
        assert_eq!(paused.phase, "paused");
        assert_eq!(paused.until_ms, Some(1_090_000));
        assert!(paused.description.contains("60 worker turns"));
        assert!(paused.description.contains("1m 30s"));

        // Once the hold expires, status falls back to ordinary queued.
        let resumed = status_with_hold(&state, &activity, false, true, 1_090_000, Some(&hold))
            .expect("queued status");
        assert_eq!(resumed.phase, "queued");
        assert_eq!(resumed.until_ms, None);
    }

    #[test]
    fn unanswered_waiting_expires_without_retry_and_tracks_elapsed_with_retry() {
        let mut state = AutomationTaskState::default();
        state.pairing.verified_owner_generation = Some(0);
        state.action.id = Some("wake-action".into());
        state.action.kind = Some(AutomationActionKind::OfflineGoal);
        state.action.status = AutomationActionStatus::Idle;
        state.action.send_accepted = Some(true);
        state.action.updated_at_ms = Some(1_000);
        state.turn_renewal.send = Some(TurnSend {
            action_id: "wake-action".into(),
            at_ms: 1_000,
            model: None,
            effort: None,
            pairing_generation: state.pairing.generation,
            owner_generation: 0,
        });
        let activity = Activity::default();

        // No scheduled retry: expires once offline_after_ms has elapsed.
        assert!(status(&state, &activity, false, true, 1_000 + OFFLINE_AFTER_MS - 1).is_some());
        assert!(status(&state, &activity, false, true, 1_000 + OFFLINE_AFTER_MS).is_none());

        // With an active goal + scheduled automatic recovery, waiting stays visible
        // past offline_after_ms while now < retry_at, reporting elapsed time & retry.
        state.goal = Some(crate::agent_automation::GoalRecord {
            revision: 1,
            markdown: "Keep working".into(),
            status: crate::agent_automation::GoalStatus::Active,
            created_at_ms: 500,
            updated_at_ms: 500,
            finished_at_ms: None,
            summary: None,
            blocked_reason: None,
            elapsed_active_ms: 0,
            active_since_ms: None,
            timer_until_ms: None,
            turn_count: 1,
            completed_chat_end: None,
            completed_tool_call_count: None,
        });
        state.action.goal_revision = Some(1);
        state.goal_wake.last_nudged_at_ms = Some(1_000);
        state.retry_timings.goal_recovery_delays_seconds = vec![600];
        state.retry_timings.jitter_percent = 0;

        let waiting = status(&state, &activity, false, true, 1_000 + 360_000)
            .expect("waiting with scheduled retry");
        assert_eq!(waiting.phase, "waiting");
        assert_eq!(waiting.label, "Sent · waiting (6m)");
        assert_eq!(waiting.sent_at_ms, Some(1_000));
        assert_eq!(waiting.next_retry_at_ms, Some(601_000));
        assert!(waiting.description.contains("Automatic retry in 4m"));
    }
}
