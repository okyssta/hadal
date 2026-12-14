use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::oneshot;

use hadal_core::agent::{ApprovalDecision, ApprovalRequest, Approver};
use hadal_core::error::Result;

#[derive(Default)]
pub struct ApprovalBroker {
    waiters: Mutex<HashMap<String, oneshot::Sender<ApprovalDecision>>>,
    early: Mutex<HashMap<String, ApprovalDecision>>,
}

impl ApprovalBroker {
    pub fn resolve(&self, approval_id: &str, decision: ApprovalDecision) {
        let sender = self
            .waiters
            .lock()
            .ok()
            .and_then(|mut w| w.remove(approval_id));
        if let Some(tx) = sender {
            let _ = tx.send(decision);
        } else if let Ok(mut early) = self.early.lock() {
            if early.len() > 256 {
                early.clear();
            }
            early.insert(approval_id.to_string(), decision);
        }
    }

    pub fn pending(&self) -> usize {
        self.waiters.lock().map(|w| w.len()).unwrap_or(0)
    }
}

#[async_trait]
impl Approver for ApprovalBroker {
    async fn approve(&self, req: ApprovalRequest) -> Result<ApprovalDecision> {
        if let Ok(mut early) = self.early.lock() {
            if let Some(d) = early.remove(&req.approval_id) {
                return Ok(d);
            }
        }
        let (tx, rx) = oneshot::channel();
        {
            let mut w = self
                .waiters
                .lock()
                .map_err(|_| hadal_core::HadalError::Other("approval lock".into()))?;
            w.insert(req.approval_id.clone(), tx);
        }
        match tokio::time::timeout(Duration::from_secs(300), rx).await {
            Ok(Ok(d)) => Ok(d),
            _ => {
                if let Ok(mut w) = self.waiters.lock() {
                    w.remove(&req.approval_id);
                }
                Ok(ApprovalDecision::Deny)
            }
        }
    }
}
