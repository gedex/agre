//! Requests waiting for a person. Each holds the channel its hook connection waits on; the first
//! valid answer wins and later ones find it gone.

use std::collections::HashMap;
use std::sync::Mutex;

use agre_core::ask::{self, AnswerRequest};
use agre_core::{Answer, Ask, HookEvent};
use tokio::sync::oneshot;

struct Pending {
    ask: Ask,
    event: HookEvent,
    reply: oneshot::Sender<Answer>,
}

#[derive(Debug, PartialEq)]
pub enum AnswerError {
    /// Answered already, expired, or the agent stopped waiting.
    Gone,
    /// The answer was made for a different request.
    Mismatch,
    Invalid(&'static str),
}

#[derive(Default)]
pub struct Asks {
    pending: Mutex<HashMap<String, Pending>>,
}

impl Asks {
    pub fn list(&self) -> Vec<Ask> {
        let pending = self.pending.lock().expect("asks mutex poisoned");
        let mut asks: Vec<Ask> = pending.values().map(|p| p.ask.clone()).collect();
        asks.sort_by_key(|a| a.created_ms);
        asks
    }

    pub fn open(&self, ask: Ask, event: HookEvent) -> oneshot::Receiver<Answer> {
        let (reply, receiver) = oneshot::channel();
        let id = ask.id.clone();
        self.pending.lock().expect("asks mutex poisoned").insert(id, Pending { ask, event, reply });
        receiver
    }

    pub fn answer(&self, id: &str, request: AnswerRequest) -> Result<(), AnswerError> {
        let mut pending = self.pending.lock().expect("asks mutex poisoned");
        let entry = pending.get(id).ok_or(AnswerError::Gone)?;
        if entry.ask.input_sha != request.input_sha {
            return Err(AnswerError::Mismatch);
        }
        ask::output(&entry.event, &request.answer).map_err(AnswerError::Invalid)?;
        let entry = pending.remove(id).expect("checked above");
        entry.reply.send(request.answer).map_err(|_| AnswerError::Gone)
    }

    pub fn remove(&self, id: &str) -> bool {
        self.pending.lock().expect("asks mutex poisoned").remove(id).is_some()
    }

    /// Lets every waiting agent carry on without an answer.
    pub fn release_all(&self) {
        let drained: Vec<Pending> = self.pending.lock().expect("asks mutex poisoned").drain().map(|(_, p)| p).collect();
        for pending in drained {
            let _ = pending.reply.send(Answer::Release);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agre_core::Tool;
    use serde_json::json;

    fn opened(asks: &Asks) -> oneshot::Receiver<Answer> {
        let event = HookEvent::from_payload(
            Tool::Claude,
            json!({"hook_event_name": "PermissionRequest", "tool_name": "Bash", "tool_input": {"command": "ls"}}),
        );
        let mut ask = ask::build(&event).unwrap();
        ask.id = "a1".into();
        ask.input_sha = "sha".into();
        asks.open(ask, event)
    }

    fn choose(sha: &str, id: &str) -> AnswerRequest {
        AnswerRequest { input_sha: sha.into(), answer: Answer::Option { id: id.into() } }
    }

    #[test]
    fn first_valid_answer_wins() {
        let asks = Asks::default();
        let mut receiver = opened(&asks);
        assert_eq!(asks.answer("a1", choose("other", "allow")), Err(AnswerError::Mismatch));
        assert!(matches!(asks.answer("a1", choose("sha", "maybe")), Err(AnswerError::Invalid(_))));
        assert_eq!(asks.answer("a1", choose("sha", "allow")), Ok(()));
        assert_eq!(asks.answer("a1", choose("sha", "deny")), Err(AnswerError::Gone));
        assert_eq!(receiver.try_recv().unwrap(), Answer::Option { id: "allow".into() });
        assert!(asks.list().is_empty());
    }

    #[test]
    fn release_all_frees_waiting_agents() {
        let asks = Asks::default();
        let mut receiver = opened(&asks);
        asks.release_all();
        assert_eq!(receiver.try_recv().unwrap(), Answer::Release);
    }
}
