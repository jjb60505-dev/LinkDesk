//! High-risk command Fail-Closed approval queue and temporary leases.

use super::*;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingApprovalView {
    pub approval_id: Uuid,
    pub requester_name: String,
    pub kind: String,
    pub summary: String,
    pub reason: String,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ApprovalDecision {
    AllowOnce,
    AllowWithLease {
        minutes: u32,
        #[serde(default)]
        include_gui: bool,
    },
    Deny,
}

pub(super) struct PendingApprovalEntry {
    view: PendingApprovalView,
    responder: oneshot::Sender<ApprovalDecision>,
}

#[derive(Default)]
pub struct ApprovalManager {
    pending: Arc<RwLock<HashMap<Uuid, PendingApprovalEntry>>>,
}

impl ApprovalManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn list_pending(&self) -> Vec<PendingApprovalView> {
        let mut list: Vec<PendingApprovalView> = self
            .pending
            .read()
            .await
            .values()
            .map(|e| e.view.clone())
            .collect();
        list.sort_by_key(|v| v.created_at);
        list
    }

    /// Blocks awaiting host UI decision up to `timeout_secs`; strictly Fail-Closed on timeout.
    pub async fn request_approval(
        &self,
        requester_name: String,
        kind: &str,
        summary: String,
        reason: String,
        timeout_secs: u32,
    ) -> ApprovalDecision {
        let clamped = timeout_secs.clamp(3, 300);
        let approval_id = Uuid::new_v4();
        let now = Utc::now();
        let expires_at = now + chrono::Duration::seconds(clamped as i64);
        let (tx, rx) = oneshot::channel();
        let view = PendingApprovalView {
            approval_id,
            requester_name,
            kind: kind.to_string(),
            summary,
            reason,
            created_at: now,
            expires_at,
        };
        self.pending
            .write()
            .await
            .insert(approval_id, PendingApprovalEntry { view, responder: tx });

        let decision = match tokio::time::timeout(
            std::time::Duration::from_secs(clamped as u64),
            rx,
        )
        .await
        {
            Ok(Ok(d)) => d,
            _ => ApprovalDecision::Deny,
        };
        self.pending.write().await.remove(&approval_id);
        decision
    }

    pub async fn respond(&self, approval_id: Uuid, decision: ApprovalDecision) -> Result<()> {
        let entry = self
            .pending
            .write()
            .await
            .remove(&approval_id)
            .context("未找到该待审批请求（可能已超时或已被处理）")?;
        let _ = entry.responder.send(decision);
        Ok(())
    }

    pub async fn deny_all(&self) -> usize {
        let entries: Vec<PendingApprovalEntry> =
            self.pending.write().await.drain().map(|(_, v)| v).collect();
        let count = entries.len();
        for entry in entries {
            let _ = entry.responder.send(ApprovalDecision::Deny);
        }
        count
    }
}
