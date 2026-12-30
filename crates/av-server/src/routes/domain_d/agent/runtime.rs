use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use av_core::error::AppError;
use axum::extract::{Path, State};
use axum::Json;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::{broadcast, oneshot, watch};

const MAX_BUFFERED_EVENTS: usize = 512;

#[derive(Debug, Clone)]
pub struct BufferedSseEvent {
    pub seq: u64,
    pub event: String,
    pub data: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalDecision {
    ApproveOnce,
    ApproveSession,
    Reject { reason: Option<String> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskUserAnswer {
    pub selected_ids: Vec<String>,
    pub custom_text: Option<String>,
}

#[derive(Debug, Clone)]
pub enum InteractionResponse {
    Approval(ApprovalDecision),
    AskUser(AskUserAnswer),
}

enum PendingInteraction {
    Approval {
        id: String,
        payload: Value,
        tx: oneshot::Sender<ApprovalDecision>,
    },
    AskUser {
        id: String,
        payload: Value,
        tx: oneshot::Sender<AskUserAnswer>,
    },
}

impl PendingInteraction {
    fn id(&self) -> &str {
        match self {
            Self::Approval { id, .. } | Self::AskUser { id, .. } => id,
        }
    }

    fn payload(&self) -> &Value {
        match self {
            Self::Approval { payload, .. } | Self::AskUser { payload, .. } => payload,
        }
    }
}

pub struct ActiveAgentRun {
    pub run_id: String,
    pub thread_id: i64,
    seq: AtomicU64,
    events: Mutex<VecDeque<BufferedSseEvent>>,
    broadcast: broadcast::Sender<BufferedSseEvent>,
    finished: AtomicBool,
    cancel_tx: watch::Sender<bool>,
    pending_interaction: Mutex<Option<PendingInteraction>>,
    session_approved_tools: Mutex<HashSet<String>>,
}

impl ActiveAgentRun {
    pub fn new(thread_id: i64) -> Self {
        let (broadcast, _) = broadcast::channel(256);
        let (cancel_tx, _) = watch::channel(false);
        Self {
            run_id: uuid::Uuid::new_v4().to_string(),
            thread_id,
            seq: AtomicU64::new(0),
            events: Mutex::new(VecDeque::with_capacity(64)),
            broadcast,
            finished: AtomicBool::new(false),
            cancel_tx,
            pending_interaction: Mutex::new(None),
            session_approved_tools: Mutex::new(HashSet::new()),
        }
    }

    pub fn emit(&self, event: &str, data: &Value) -> u64 {
        let seq = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
        let item = BufferedSseEvent {
            seq,
            event: event.to_string(),
            data: data.to_string(),
        };
        if let Ok(mut buf) = self.events.lock() {
            if buf.len() >= MAX_BUFFERED_EVENTS {
                buf.pop_front();
            }
            buf.push_back(item.clone());
        }
        let _ = self.broadcast.send(item);
        seq
    }

    pub fn mark_finished(&self) {
        self.finished.store(true, Ordering::Release);
        if let Ok(mut pending) = self.pending_interaction.lock() {
            *pending = None;
        }
    }

    pub fn is_finished(&self) -> bool {
        self.finished.load(Ordering::Acquire)
    }

    pub fn is_cancelled(&self) -> bool {
        *self.cancel_tx.borrow()
    }

    pub fn subscribe_cancel(&self) -> watch::Receiver<bool> {
        self.cancel_tx.subscribe()
    }

    pub fn cancel(&self) {
        let _ = self.cancel_tx.send(true);
        if let Ok(mut pending) = self.pending_interaction.lock() {
            *pending = None;
        }
    }

    pub fn is_tool_approved(&self, name: &str) -> bool {
        self.session_approved_tools
            .lock()
            .map(|set| set.contains(name))
            .unwrap_or(false)
    }

    pub fn approve_tool(&self, name: &str) {
        if let Ok(mut set) = self.session_approved_tools.lock() {
            set.insert(name.to_string());
        }
    }

    pub fn request_approval(
        &self,
        payload: Value,
    ) -> (String, oneshot::Receiver<ApprovalDecision>) {
        let id = uuid::Uuid::new_v4().to_string();
        let (tx, rx) = oneshot::channel();
        if let Ok(mut pending) = self.pending_interaction.lock() {
            *pending = Some(PendingInteraction::Approval {
                id: id.clone(),
                payload,
                tx,
            });
        }
        (id, rx)
    }

    pub fn request_ask_user(&self, payload: Value) -> (String, oneshot::Receiver<AskUserAnswer>) {
        let id = uuid::Uuid::new_v4().to_string();
        let (tx, rx) = oneshot::channel();
        if let Ok(mut pending) = self.pending_interaction.lock() {
            *pending = Some(PendingInteraction::AskUser {
                id: id.clone(),
                payload,
                tx,
            });
        }
        (id, rx)
    }

    pub fn clear_interaction(&self, id: &str) {
        if let Ok(mut pending) = self.pending_interaction.lock() {
            if pending.as_ref().is_some_and(|p| p.id() == id) {
                *pending = None;
            }
        }
    }

    pub fn pending_interaction_payload(&self) -> Option<(String, Value)> {
        self.pending_interaction
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|p| (p.id().to_string(), p.payload().clone())))
    }

    pub fn resolve_interaction(
        &self,
        interaction_id: &str,
        response: InteractionResponse,
    ) -> Result<(), AppError> {
        let mut guard = self
            .pending_interaction
            .lock()
            .map_err(|_| AppError::internal("交互状态锁已损坏"))?;
        let Some(pending) = guard.take() else {
            return Err(AppError::not_found("当前没有待处理的交互请求"));
        };
        if pending.id() != interaction_id {
            *guard = Some(pending);
            return Err(AppError::not_found("交互请求 ID 不匹配或已过期"));
        }
        match (pending, response) {
            (PendingInteraction::Approval { tx, .. }, InteractionResponse::Approval(decision)) => {
                tx.send(decision)
                    .map_err(|_| AppError::conflict("该审批请求已超时或已取消"))?;
                Ok(())
            }
            (PendingInteraction::AskUser { tx, .. }, InteractionResponse::AskUser(answer)) => {
                tx.send(answer)
                    .map_err(|_| AppError::conflict("该选项询问已超时或已取消"))?;
                Ok(())
            }
            (other, _) => {
                *guard = Some(other);
                Err(AppError::invalid("交互响应类型与当前待处理请求不匹配"))
            }
        }
    }
}

pub struct CompactionGuard {
    thread_id: i64,
    compacting: Arc<Mutex<HashSet<i64>>>,
}

impl Drop for CompactionGuard {
    fn drop(&mut self) {
        if let Ok(mut set) = self.compacting.lock() {
            set.remove(&self.thread_id);
        }
    }
}

pub struct AgentRuntimeHub {
    runs: Mutex<HashMap<i64, Arc<ActiveAgentRun>>>,
    compacting: Arc<Mutex<HashSet<i64>>>,
}

impl Default for AgentRuntimeHub {
    fn default() -> Self {
        Self::new()
    }
}

impl AgentRuntimeHub {
    pub fn new() -> Self {
        Self {
            runs: Mutex::new(HashMap::new()),
            compacting: Arc::new(Mutex::new(HashSet::new())),
        }
    }

    pub fn try_lock_compaction(&self, thread_id: i64) -> Option<CompactionGuard> {
        let mut set = self.compacting.lock().ok()?;
        if set.contains(&thread_id) {
            return None;
        }
        set.insert(thread_id);
        Some(CompactionGuard {
            thread_id,
            compacting: Arc::clone(&self.compacting),
        })
    }

    pub fn start_run(&self, thread_id: i64) -> Arc<ActiveAgentRun> {
        let new_run = Arc::new(ActiveAgentRun::new(thread_id));
        if let Ok(mut runs) = self.runs.lock() {
            if let Some(stale) = runs.insert(thread_id, Arc::clone(&new_run)) {
                stale.cancel();
            }
        }
        new_run
    }

    pub fn get_run(&self, thread_id: i64) -> Option<Arc<ActiveAgentRun>> {
        self.runs.lock().ok()?.get(&thread_id).cloned()
    }

    pub fn cancel_run(&self, thread_id: i64) -> bool {
        let Some(run) = self.get_run(thread_id) else {
            return false;
        };
        if run.is_finished() {
            return false;
        }
        run.cancel();
        true
    }

    pub fn resolve_interaction(
        &self,
        thread_id: i64,
        interaction_id: &str,
        response: InteractionResponse,
    ) -> Result<(), AppError> {
        let run = self
            .get_run(thread_id)
            .ok_or_else(|| AppError::not_found("当前对话没有运行中的任务"))?;
        run.resolve_interaction(interaction_id, response)
    }
}

pub(super) async fn resolve_interaction_handler(
    State(state): State<AppState>,
    Path((thread_id, interaction_id)): Path<(i64, String)>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let response = if let Some(decision_raw) = body.get("decision").and_then(|v| v.as_str()) {
        let decision = match decision_raw.trim() {
            "approve_once" | "approveOnce" => ApprovalDecision::ApproveOnce,
            "approve_session" | "approveSession" => ApprovalDecision::ApproveSession,
            "reject" => {
                let reason = body
                    .get("reason")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string);
                ApprovalDecision::Reject { reason }
            }
            _ => {
                return Err(ApiError(AppError::invalid(
                    "decision 只能是 approve_once、approve_session 或 reject",
                )));
            }
        };
        InteractionResponse::Approval(decision)
    } else if body.get("selectedIds").is_some()
        || body.get("selected_ids").is_some()
        || body.get("customText").is_some()
        || body.get("custom_text").is_some()
        || body.get("kind").and_then(|v| v.as_str()) == Some("ask_user")
    {
        let selected_ids: Vec<String> = body
            .get("selectedIds")
            .or_else(|| body.get("selected_ids"))
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x.as_str().map(|s| s.trim().to_string()))
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let custom_text = body
            .get("customText")
            .or_else(|| body.get("custom_text"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        InteractionResponse::AskUser(AskUserAnswer {
            selected_ids,
            custom_text,
        })
    } else {
        return Err(ApiError(AppError::invalid(
            "缺少有效的交互响应字段（decision 或 selectedIds / customText）",
        )));
    };

    state
        .agent_runtime
        .resolve_interaction(thread_id, &interaction_id, response)?;
    Ok(Json(json!({
        "ok": true,
        "threadId": thread_id,
        "interactionId": interaction_id,
    })))
}

pub(super) async fn cancel_run_handler(
    State(state): State<AppState>,
    Path(thread_id): Path<i64>,
) -> ApiResult<Json<Value>> {
    let cancelled = state.agent_runtime.cancel_run(thread_id);
    Ok(Json(json!({
        "ok": true,
        "threadId": thread_id,
        "cancelled": cancelled,
    })))
}
