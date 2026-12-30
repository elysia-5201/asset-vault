use super::stream::stream_from_run;
use super::threads::validate_raw_attachments;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use av_core::error::AppError;
use av_db::repo::now_iso;
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::sse::{Event, Sse};
use axum::Json;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::convert::Infallible;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, oneshot, watch};

const MAX_BUFFERED_EVENTS: usize = 512;
const FINISHED_RUN_TTL: Duration = Duration::from_secs(60);

#[derive(Debug, Clone)]
pub struct BufferedSseEvent {
    pub seq: u64,
    pub event: String,
    pub data: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SteerItem {
    pub id: String,
    pub message: String,
    pub attachments: Vec<Value>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueuedFollowup {
    pub id: String,
    pub message: String,
    pub attachments: Vec<Value>,
    pub created_at: String,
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
        request_seq: u64,
        tx: oneshot::Sender<ApprovalDecision>,
    },
    AskUser {
        id: String,
        payload: Value,
        request_seq: u64,
        tx: oneshot::Sender<AskUserAnswer>,
    },
}

impl PendingInteraction {
    fn id(&self) -> &str {
        match self {
            Self::Approval { id, .. } | Self::AskUser { id, .. } => id,
        }
    }

    fn kind(&self) -> &'static str {
        match self {
            Self::Approval { .. } => "approval",
            Self::AskUser { .. } => "ask_user",
        }
    }

    fn event_name(&self) -> &'static str {
        match self {
            Self::Approval { .. } => "approval_request",
            Self::AskUser { .. } => "ask_user_request",
        }
    }

    fn payload(&self) -> &Value {
        match self {
            Self::Approval { payload, .. } | Self::AskUser { payload, .. } => payload,
        }
    }

    fn request_seq(&self) -> u64 {
        match self {
            Self::Approval { request_seq, .. } | Self::AskUser { request_seq, .. } => *request_seq,
        }
    }

    fn set_request_seq(&mut self, seq: u64) {
        match self {
            Self::Approval { request_seq, .. } | Self::AskUser { request_seq, .. } => {
                *request_seq = seq;
            }
        }
    }
}

pub type ApprovalRequestPayload = Value;
pub type AskUserRequestPayload = Value;

struct RunQueueState {
    finished: bool,
    finished_at: Option<Instant>,
    steer_queue: VecDeque<SteerItem>,
    followup_queue: VecDeque<QueuedFollowup>,
}

/// In-memory coordinator for an active streaming agent run.
///
/// # Lock Ordering
/// Canonical lock acquisition order to prevent deadlocks:
/// `pending_interaction` -> `events` -> `queue_state`
///
/// Callers must never acquire an earlier lock while holding a later one.
/// `mark_finished` and `try_finish_if_idle` intentionally release `events`
/// (and `queue_state`) before acquiring `pending_interaction`.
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
    queue_state: Mutex<RunQueueState>,
}

impl ActiveAgentRun {
    pub fn new(thread_id: i64) -> Self {
        let (broadcast, _) = broadcast::channel(512);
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
            queue_state: Mutex::new(RunQueueState {
                finished: false,
                finished_at: None,
                steer_queue: VecDeque::new(),
                followup_queue: VecDeque::new(),
            }),
        }
    }

    pub fn emit(&self, event: &str, data: &Value) -> u64 {
        if let Ok(mut buf) = self.events.lock() {
            let seq = self.seq.fetch_add(1, Ordering::AcqRel) + 1;
            let item = BufferedSseEvent {
                seq,
                event: event.to_string(),
                data: data.to_string(),
            };
            if buf.len() >= MAX_BUFFERED_EVENTS {
                buf.pop_front();
            }
            buf.push_back(item.clone());
            let _ = self.broadcast.send(item);
            seq
        } else {
            let seq = self.seq.fetch_add(1, Ordering::AcqRel) + 1;
            let _ = self.broadcast.send(BufferedSseEvent {
                seq,
                event: event.to_string(),
                data: data.to_string(),
            });
            seq
        }
    }

    pub fn subscribe_from(
        &self,
        after_seq: u64,
    ) -> (
        Vec<BufferedSseEvent>,
        broadcast::Receiver<BufferedSseEvent>,
        bool,
    ) {
        let guard = self.events.lock();
        let replayed = match &guard {
            Ok(buf) => buf
                .iter()
                .filter(|ev| ev.seq > after_seq)
                .cloned()
                .collect(),
            Err(_) => Vec::new(),
        };
        let rx = self.broadcast.subscribe();
        let already_finished = self.finished.load(Ordering::Acquire);
        drop(guard);
        (replayed, rx, already_finished)
    }

    pub fn last_seq(&self) -> u64 {
        self.seq.load(Ordering::Acquire)
    }

    pub fn mark_finished(&self) {
        let _events_guard = self.events.lock();
        if let Ok(mut qs) = self.queue_state.lock() {
            qs.finished = true;
            if qs.finished_at.is_none() {
                qs.finished_at = Some(Instant::now());
            }
            self.finished.store(true, Ordering::Release);
        } else {
            self.finished.store(true, Ordering::Release);
        }
        drop(_events_guard);
        if let Ok(mut pending) = self.pending_interaction.lock() {
            *pending = None;
        }
    }

    pub fn try_finish_if_idle(&self) -> bool {
        let _events_guard = self.events.lock();
        let became_finished = match self.queue_state.lock() {
            Ok(mut qs) => {
                if qs.followup_queue.is_empty() && qs.steer_queue.is_empty() {
                    qs.finished = true;
                    if qs.finished_at.is_none() {
                        qs.finished_at = Some(Instant::now());
                    }
                    self.finished.store(true, Ordering::Release);
                    true
                } else {
                    false
                }
            }
            Err(_) => {
                self.finished.store(true, Ordering::Release);
                true
            }
        };
        drop(_events_guard);
        if became_finished {
            if let Ok(mut pending) = self.pending_interaction.lock() {
                *pending = None;
            }
        }
        became_finished
    }

    pub fn is_finished(&self) -> bool {
        self.finished.load(Ordering::Acquire)
    }

    pub fn finished_elapsed(&self) -> Option<Duration> {
        self.queue_state
            .lock()
            .ok()
            .and_then(|qs| qs.finished_at.map(|t| t.elapsed()))
    }

    pub fn is_cancelled(&self) -> bool {
        *self.cancel_tx.borrow()
    }

    pub fn subscribe_cancel(&self) -> watch::Receiver<bool> {
        self.cancel_tx.subscribe()
    }

    pub fn cancel(&self) {
        self.cancel_tx.send_replace(true);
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
        mut payload: Value,
    ) -> (String, oneshot::Receiver<ApprovalDecision>) {
        let id = uuid::Uuid::new_v4().to_string();
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("interactionId".to_string(), json!(id));
        }
        let (tx, rx) = oneshot::channel();
        if let Ok(mut pending) = self.pending_interaction.lock() {
            *pending = Some(PendingInteraction::Approval {
                id: id.clone(),
                payload,
                request_seq: 0,
                tx,
            });
        }
        (id, rx)
    }

    pub fn request_ask_user(
        &self,
        mut payload: Value,
    ) -> (String, oneshot::Receiver<AskUserAnswer>) {
        let id = uuid::Uuid::new_v4().to_string();
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("interactionId".to_string(), json!(id));
        }
        let (tx, rx) = oneshot::channel();
        if let Ok(mut pending) = self.pending_interaction.lock() {
            *pending = Some(PendingInteraction::AskUser {
                id: id.clone(),
                payload,
                request_seq: 0,
                tx,
            });
        }
        (id, rx)
    }

    pub fn emit_approval_request(
        &self,
        interaction_id: String,
        mut payload: ApprovalRequestPayload,
    ) -> (u64, oneshot::Receiver<ApprovalDecision>) {
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("interactionId".to_string(), json!(interaction_id));
        }
        let (tx, rx) = oneshot::channel();
        let mut pending = self.pending_interaction.lock().unwrap_or_else(|e| e.into_inner());
        let seq = self.emit("approval_request", &payload);
        *pending = Some(PendingInteraction::Approval {
            id: interaction_id,
            payload,
            request_seq: seq,
            tx,
        });
        (seq, rx)
    }

    pub fn emit_ask_user_request(
        &self,
        interaction_id: String,
        mut payload: AskUserRequestPayload,
    ) -> (u64, oneshot::Receiver<AskUserAnswer>) {
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("interactionId".to_string(), json!(interaction_id));
        }
        let (tx, rx) = oneshot::channel();
        let mut pending = self.pending_interaction.lock().unwrap_or_else(|e| e.into_inner());
        let seq = self.emit("ask_user_request", &payload);
        *pending = Some(PendingInteraction::AskUser {
            id: interaction_id,
            payload,
            request_seq: seq,
            tx,
        });
        (seq, rx)
    }

    pub fn set_interaction_seq(&self, id: &str, seq: u64) {
        if let Ok(mut pending) = self.pending_interaction.lock() {
            if let Some(p) = pending.as_mut() {
                if p.id() == id {
                    p.set_request_seq(seq);
                }
            }
        }
    }

    pub fn clear_interaction(&self, id: &str) {
        if let Ok(mut pending) = self.pending_interaction.lock() {
            if pending.as_ref().is_some_and(|p| p.id() == id) {
                *pending = None;
            }
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn pending_interaction_payload(&self) -> Option<(String, Value)> {
        self.pending_interaction
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|p| (p.id().to_string(), p.payload().clone())))
    }

    pub fn pending_interaction_for_replay(&self, after_seq: u64) -> Option<(&'static str, Value)> {
        self.pending_interaction.lock().ok().and_then(|g| {
            let p = g.as_ref()?;
            let req_seq = p.request_seq();
            if req_seq > 0 && req_seq <= after_seq {
                Some((p.event_name(), p.payload().clone()))
            } else {
                None
            }
        })
    }

    pub fn pending_interaction_for_replay_with_seq(
        &self,
        after_seq: u64,
    ) -> Option<(u64, &'static str, Value)> {
        self.pending_interaction.lock().ok().and_then(|g| {
            let p = g.as_ref()?;
            let req_seq = p.request_seq();
            if req_seq > after_seq {
                Some((req_seq, p.event_name(), p.payload().clone()))
            } else {
                None
            }
        })
    }

    pub fn try_push_steer(
        &self,
        message: String,
        attachments: Vec<Value>,
    ) -> Result<SteerItem, &'static str> {
        let item = SteerItem {
            id: uuid::Uuid::new_v4().to_string(),
            message,
            attachments,
            created_at: now_iso(),
        };
        let mut qs = self.queue_state.lock().map_err(|_| "run_finished")?;
        if qs.finished {
            return Err("run_finished");
        }
        qs.steer_queue.push_back(item.clone());
        Ok(item)
    }

    pub fn push_steer(&self, message: String, attachments: Vec<Value>) -> SteerItem {
        let item = SteerItem {
            id: uuid::Uuid::new_v4().to_string(),
            message,
            attachments,
            created_at: now_iso(),
        };
        if let Ok(mut qs) = self.queue_state.lock() {
            qs.steer_queue.push_back(item.clone());
        }
        item
    }

    pub fn drain_steers(&self) -> Vec<SteerItem> {
        self.queue_state
            .lock()
            .map(|mut qs| qs.steer_queue.drain(..).collect())
            .unwrap_or_default()
    }

    pub fn list_steers(&self) -> Vec<SteerItem> {
        self.queue_state
            .lock()
            .map(|qs| qs.steer_queue.iter().cloned().collect())
            .unwrap_or_default()
    }

    pub fn try_push_followup(
        &self,
        message: String,
        attachments: Vec<Value>,
    ) -> Result<(QueuedFollowup, Vec<QueuedFollowup>), &'static str> {
        let item = QueuedFollowup {
            id: uuid::Uuid::new_v4().to_string(),
            message,
            attachments,
            created_at: now_iso(),
        };
        let mut qs = self.queue_state.lock().map_err(|_| "run_finished")?;
        if qs.finished {
            return Err("run_finished");
        }
        qs.followup_queue.push_back(item.clone());
        let list = qs.followup_queue.iter().cloned().collect();
        Ok((item, list))
    }

    pub fn push_followup(
        &self,
        message: String,
        attachments: Vec<Value>,
    ) -> (QueuedFollowup, Vec<QueuedFollowup>) {
        let item = QueuedFollowup {
            id: uuid::Uuid::new_v4().to_string(),
            message,
            attachments,
            created_at: now_iso(),
        };
        let list = if let Ok(mut qs) = self.queue_state.lock() {
            qs.followup_queue.push_back(item.clone());
            qs.followup_queue.iter().cloned().collect()
        } else {
            vec![item.clone()]
        };
        (item, list)
    }

    pub fn remove_followup(&self, qid: &str) -> (bool, Vec<QueuedFollowup>) {
        if let Ok(mut qs) = self.queue_state.lock() {
            let before = qs.followup_queue.len();
            qs.followup_queue.retain(|item| item.id != qid);
            let removed = qs.followup_queue.len() < before;
            let list = qs.followup_queue.iter().cloned().collect();
            (removed, list)
        } else {
            (false, Vec::new())
        }
    }

    pub fn pop_followup(&self) -> Option<(QueuedFollowup, usize)> {
        let mut qs = self.queue_state.lock().ok()?;
        let item = qs.followup_queue.pop_front()?;
        let remaining = qs.followup_queue.len();
        Some((item, remaining))
    }

    pub fn list_followups(&self) -> Vec<QueuedFollowup> {
        self.queue_state
            .lock()
            .map(|qs| qs.followup_queue.iter().cloned().collect())
            .unwrap_or_default()
    }

    pub fn snapshot_status(&self) -> Value {
        let finished = self.is_finished();
        let pending_interaction = self
            .pending_interaction
            .lock()
            .ok()
            .and_then(|g| {
                g.as_ref().map(|p| {
                    json!({
                        "kind": p.kind(),
                        "payload": p.payload().clone(),
                    })
                })
            })
            .unwrap_or(Value::Null);
        json!({
            "active": !finished,
            "runId": self.run_id,
            "lastSeq": self.last_seq(),
            "finished": finished,
            "pendingInteraction": pending_interaction,
            "queuedFollowups": self.list_followups(),
            "pendingSteers": self.list_steers(),
        })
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
            (
                PendingInteraction::AskUser {
                    id,
                    payload,
                    request_seq,
                    tx,
                },
                InteractionResponse::AskUser(answer),
            ) => {
                let multi_select = payload
                    .get("multiSelect")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let allow_custom = payload
                    .get("allowCustom")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                let option_ids: Vec<&str> = payload
                    .get("options")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|opt| {
                                opt.get("id")
                                    .and_then(|v| v.as_str())
                                    .or_else(|| opt.as_str())
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let custom_trimmed = answer.custom_text.as_deref().map(str::trim).unwrap_or("");

                let validation_err = if !multi_select && answer.selected_ids.len() > 1 {
                    Some("当前提问仅支持单选")
                } else if !allow_custom && !custom_trimmed.is_empty() {
                    Some("当前提问不允许自定义输入")
                } else if !option_ids.is_empty()
                    && answer
                        .selected_ids
                        .iter()
                        .any(|sid| !option_ids.contains(&sid.as_str()))
                {
                    Some("包含无效的选项 ID")
                } else if answer.selected_ids.is_empty()
                    && custom_trimmed.is_empty()
                    && (!option_ids.is_empty() || allow_custom)
                {
                    Some("请至少选择一个选项或输入自定义回答")
                } else {
                    None
                };

                if let Some(msg) = validation_err {
                    *guard = Some(PendingInteraction::AskUser {
                        id,
                        payload,
                        request_seq,
                        tx,
                    });
                    return Err(AppError::invalid(msg));
                }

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

    fn prune_stale_locked(runs: &mut HashMap<i64, Arc<ActiveAgentRun>>) {
        runs.retain(|_, run| {
            !run.is_finished()
                || run
                    .finished_elapsed()
                    .map(|elapsed| elapsed <= FINISHED_RUN_TTL)
                    .unwrap_or(true)
        });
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
            Self::prune_stale_locked(&mut runs);
            if let Some(stale) = runs.insert(thread_id, Arc::clone(&new_run)) {
                stale.cancel();
            }
        }
        new_run
    }

    pub fn try_start_run(&self, thread_id: i64) -> Option<Arc<ActiveAgentRun>> {
        let mut runs = self.runs.lock().ok()?;
        Self::prune_stale_locked(&mut runs);
        if let Some(existing) = runs.get(&thread_id) {
            if !existing.is_finished() {
                return None;
            }
        }
        let new_run = Arc::new(ActiveAgentRun::new(thread_id));
        runs.insert(thread_id, Arc::clone(&new_run));
        Some(new_run)
    }

    pub fn remove_run(&self, thread_id: i64) -> bool {
        let removed = self.runs.lock().ok().and_then(|mut runs| runs.remove(&thread_id));
        if let Some(run) = removed {
            run.cancel();
            true
        } else {
            false
        }
    }

    pub fn get_run(&self, thread_id: i64) -> Option<Arc<ActiveAgentRun>> {
        let mut runs = self.runs.lock().ok()?;
        Self::prune_stale_locked(&mut runs);
        runs.get(&thread_id).cloned()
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

pub(super) async fn get_run_status_handler(
    State(state): State<AppState>,
    Path(thread_id): Path<i64>,
) -> ApiResult<Json<Value>> {
    if let Some(run) = state.agent_runtime.get_run(thread_id) {
        Ok(Json(run.snapshot_status()))
    } else {
        Ok(Json(json!({
            "active": false,
            "runId": Value::Null,
            "lastSeq": 0,
            "finished": true,
            "pendingInteraction": Value::Null,
            "queuedFollowups": [],
            "pendingSteers": [],
        })))
    }
}

pub(super) async fn attach_run_stream_handler(
    State(state): State<AppState>,
    Path(thread_id): Path<i64>,
    Query(q): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Result<Sse<impl futures_util::Stream<Item = Result<Event, Infallible>>>, ApiError> {
    let run = state
        .agent_runtime
        .get_run(thread_id)
        .ok_or_else(|| ApiError(AppError::not_found("当前对话没有可重连的运行任务")))?;
    let after_seq = q
        .get("after")
        .and_then(|s| s.trim().parse::<u64>().ok())
        .or_else(|| {
            headers
                .get("last-event-id")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.trim().parse::<u64>().ok())
        })
        .unwrap_or(0);
    Ok(stream_from_run(run, after_seq))
}

pub(super) async fn steer_run_handler(
    State(state): State<AppState>,
    Path(thread_id): Path<i64>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let run = state
        .agent_runtime
        .get_run(thread_id)
        .filter(|r| !r.is_finished())
        .ok_or_else(|| ApiError(AppError::conflict("当前对话没有运行中的任务")))?;

    let message = body
        .get("message")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let attachments: Vec<Value> = body
        .get("attachments")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    if message.is_empty() && attachments.is_empty() {
        return Err(ApiError(AppError::invalid("纠偏内容不能为空")));
    }
    validate_raw_attachments(&attachments)?;

    let item = run
        .try_push_steer(message, attachments)
        .map_err(|_| ApiError(AppError::conflict("当前对话没有运行中的任务")))?;
    let pending_steers = run.list_steers();
    run.emit(
        "steer_queued",
        &json!({
            "steer": item,
            "pendingSteers": pending_steers,
        }),
    );
    Ok(Json(json!({
        "ok": true,
        "steer": item,
        "pendingSteers": pending_steers,
    })))
}

pub(super) async fn enqueue_followup_handler(
    State(state): State<AppState>,
    Path(thread_id): Path<i64>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let run = state
        .agent_runtime
        .get_run(thread_id)
        .filter(|r| !r.is_finished())
        .ok_or_else(|| ApiError(AppError::conflict("当前对话没有运行中的任务")))?;

    let message = body
        .get("message")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let attachments: Vec<Value> = body
        .get("attachments")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    if message.is_empty() && attachments.is_empty() {
        return Err(ApiError(AppError::invalid("排队消息不能为空")));
    }
    validate_raw_attachments(&attachments)?;

    let (item, list) = run
        .try_push_followup(message, attachments)
        .map_err(|_| ApiError(AppError::conflict("当前对话没有运行中的任务")))?;
    run.emit("queue_updated", &json!({ "queuedFollowups": list }));
    Ok(Json(json!({
        "ok": true,
        "item": item,
        "queuedFollowups": list,
    })))
}

pub(super) async fn delete_followup_handler(
    State(state): State<AppState>,
    Path((thread_id, qid)): Path<(i64, String)>,
) -> ApiResult<Json<Value>> {
    let run = state
        .agent_runtime
        .get_run(thread_id)
        .ok_or_else(|| ApiError(AppError::not_found("当前对话没有运行中的任务")))?;
    let (removed, list) = run.remove_followup(&qid);
    if !removed {
        return Err(ApiError(AppError::not_found("排队消息不存在或已开始执行")));
    }
    run.emit("queue_updated", &json!({ "queuedFollowups": list }));
    Ok(Json(json!({
        "ok": true,
        "removed": true,
        "queuedFollowups": list,
    })))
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
