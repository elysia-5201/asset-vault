use crate::state::AppState;
use axum::Router;

mod booth;
pub mod common;
mod import;
mod pipeline;
mod scan;

/// Domain C: BOOTH Extension, BOOTH Peek/Correction/Updates, Import/Download/Precheck, Scan-Previews, Jobs, Pipeline.
pub fn router() -> Router<AppState> {
    Router::new()
        .merge(booth::router())
        .merge(import::router())
        .merge(scan::router())
        .merge(pipeline::router())
}
