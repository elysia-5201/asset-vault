use super::runtime::{ActiveAgentRun, BufferedSseEvent};
use axum::response::sse::{Event, KeepAlive, Sse};
use serde_json::{json, Value};
use std::convert::Infallible;
use std::sync::Arc;

pub(super) fn stream_from_run(
    run: Arc<ActiveAgentRun>,
    after_seq: u64,
) -> Sse<impl futures_util::Stream<Item = Result<Event, Infallible>>> {
    let (replayed, rx, already_finished) = run.subscribe_from(after_seq);
    let pending_replay = if !already_finished && after_seq > 0 {
        run.pending_interaction_for_replay_with_seq(after_seq)
            .filter(|(seq, _, _)| !replayed.iter().any(|ev| ev.seq == *seq))
    } else {
        None
    };

    struct StreamState {
        run: Arc<ActiveAgentRun>,
        replayed: std::collections::VecDeque<BufferedSseEvent>,
        pending_replay: Option<(u64, &'static str, Value)>,
        rx: tokio::sync::broadcast::Receiver<BufferedSseEvent>,
        last_sent_seq: u64,
        done: bool,
        already_finished: bool,
    }

    let init = StreamState {
        run,
        replayed: replayed.into_iter().collect(),
        pending_replay,
        rx,
        last_sent_seq: after_seq,
        done: false,
        already_finished,
    };

    let stream = futures_util::stream::unfold(init, |mut st| async move {
        if let Some(ev) = st.replayed.pop_front() {
            if ev.seq > st.last_sent_seq {
                st.last_sent_seq = ev.seq;
            }
            if ev.event == "run_end" {
                st.done = true;
            }
            let sse_ev = Event::default()
                .id(ev.seq.to_string())
                .event(ev.event)
                .data(ev.data);
            return Some((Ok(sse_ev), st));
        }

        if let Some((seq, ev_name, payload)) = st.pending_replay.take() {
            if !st.done {
                if seq > st.last_sent_seq {
                    st.last_sent_seq = seq;
                }
                // Omit `id` when replaying an interaction evicted before `last_sent_seq` so client seq-dedup keeps it.
                let sse_ev = if seq >= st.last_sent_seq {
                    Event::default()
                        .id(seq.to_string())
                        .event(ev_name)
                        .data(payload.to_string())
                } else {
                    Event::default()
                        .event(ev_name)
                        .data(payload.to_string())
                };
                return Some((Ok(sse_ev), st));
            }
        }

        if st.done || st.already_finished {
            return None;
        }

        loop {
            match st.rx.recv().await {
                Ok(ev) => {
                    if ev.seq <= st.last_sent_seq {
                        continue;
                    }
                    st.last_sent_seq = ev.seq;
                    if ev.event == "run_end" {
                        st.done = true;
                    }
                    let sse_ev = Event::default()
                        .id(ev.seq.to_string())
                        .event(ev.event)
                        .data(ev.data);
                    return Some((Ok(sse_ev), st));
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                    let (replayed, new_rx, finished) = st.run.subscribe_from(st.last_sent_seq);
                    st.rx = new_rx;
                    st.replayed.extend(replayed);
                    if finished {
                        st.already_finished = true;
                    } else if st.pending_replay.is_none() {
                        st.pending_replay = st
                            .run
                            .pending_interaction_for_replay_with_seq(st.last_sent_seq)
                            .filter(|(seq, _, _)| !st.replayed.iter().any(|ev| ev.seq == *seq));
                    }
                    let sse_ev = Event::default()
                        .event("resync")
                        .data(json!({ "skipped": skipped }).to_string());
                    return Some((Ok(sse_ev), st));
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
            }
        }
    });

    Sse::new(stream).keep_alive(KeepAlive::default())
}
