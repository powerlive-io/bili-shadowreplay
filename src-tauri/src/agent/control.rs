//! A stream receives a random, single-run control token. It never doubles as
//! a task ID, a conversation continuation, or permission to execute a tool.
use super::{BsrToolError, FrameSender};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use tokio::sync::watch;

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Interrupt {
    Stop,
    Steer,
}

#[derive(Default)]
struct Status {
    requested: Option<Interrupt>,
    writing: usize,
}

#[derive(Clone)]
pub(super) struct Control(watch::Sender<Status>);

impl Default for Control {
    fn default() -> Self {
        Self(watch::Sender::new(Status::default()))
    }
}

impl Control {
    fn request(&self, action: Interrupt) -> bool {
        self.0.send_if_modified(|status| {
            if status.requested.is_some() {
                return false;
            }
            status.requested = Some(action);
            true
        })
    }

    pub(super) fn action(&self) -> Option<Interrupt> {
        self.0.borrow().requested
    }

    pub(super) async fn requested(&self) {
        let _ = self.0.subscribe().wait_for(|s| s.requested.is_some()).await;
    }

    /// Dropping the provider future stops generation and ordinary reads. For
    /// writes first let the handler report its result (or a queued task ID).
    pub(super) async fn safe_to_drop(&self, frames: Option<&FrameSender>) {
        if let Some(tx) = frames {
            tokio::select! {
                _ = tx.closed() => { self.request(Interrupt::Stop); }
                _ = self.requested() => {}
            }
        }
        let _ = self
            .0
            .subscribe()
            .wait_for(|s| s.requested.is_some() && s.writing == 0)
            .await;
    }

    pub(super) fn begin(&self, writing: bool) -> Result<Option<Write<'_>>, BsrToolError> {
        // A control request and admission of another tool must be ordered even
        // when the provider issued multiple calls in the same turn.
        let mut accepted = false;
        self.0.send_modify(|s| {
            if s.requested.is_none() {
                accepted = true;
                s.writing += usize::from(writing);
            }
        });
        if !accepted {
            return Err(BsrToolError("对话已中断".into()));
        }
        Ok(writing.then_some(&self.0).map(Write))
    }
}

pub(super) struct Write<'a>(&'a watch::Sender<Status>);

impl Drop for Write<'_> {
    fn drop(&mut self) {
        self.0.send_modify(|s| s.writing -= 1);
    }
}

#[derive(Clone, Default)]
pub(super) struct Active(Arc<Mutex<HashMap<String, Control>>>);

pub(super) struct Registration<'a> {
    active: &'a Active,
    pub token: String,
}

impl Active {
    pub(super) fn register(&self, control: &Control) -> Registration<'_> {
        let token = uuid::Uuid::new_v4().to_string();
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(token.clone(), control.clone());
        Registration {
            active: self,
            token,
        }
    }

    pub(super) fn interrupt(&self, token: &str, action: Interrupt) -> bool {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(token)
            .is_some_and(|control| control.request(action))
    }
}

impl Drop for Registration<'_> {
    fn drop(&mut self) {
        self.active
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.token);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::FutureExt;

    #[tokio::test]
    async fn stop_is_scoped_and_waits_only_for_already_started_writes() {
        let active = Active::default();
        let a = Control::default();
        let b = Control::default();
        let registration = active.register(&a);
        let _other = active.register(&b);
        let token = registration.token.clone();
        let writer = a.begin(true).unwrap();
        assert!(active.interrupt(&token, Interrupt::Steer));
        assert!(!active.interrupt(&token, Interrupt::Stop));
        assert_eq!(a.action(), Some(Interrupt::Steer));
        assert_eq!(b.action(), None);
        assert!(a.begin(true).is_err());
        assert!(a.safe_to_drop(None).now_or_never().is_none());
        drop(writer);
        assert!(a.safe_to_drop(None).now_or_never().is_some());
        drop(registration);
        assert!(!active.interrupt(&token, Interrupt::Stop));
        assert_eq!(active.0.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn closed_stream_stops_a_pending_model() {
        let (tx, rx) = tokio::sync::mpsc::channel(1);
        let control = Control::default();
        drop(rx);
        control.safe_to_drop(Some(&tx)).await;
        assert_eq!(control.action(), Some(Interrupt::Stop));
        assert!(control.begin(false).is_err());
    }
}
