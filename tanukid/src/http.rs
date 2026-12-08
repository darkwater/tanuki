//! The HTTP side: pushing properties without a session.
//!
//! `PUT /entities/{entity}/{interface}` with a JSON body sets the instance's
//! properties as if provided without a session (`Provider::Pushed`). The
//! client name comes from the [`CLIENT_HEADER`] header or the `client` query
//! parameter. Success is `204`; failures are a status with a plain-text
//! reason.

use std::collections::HashMap;

use axum::{
    Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{HeaderMap, StatusCode, header::CONTENT_TYPE},
    response::{IntoResponse, Response},
    routing::put,
};
use tanuki_protocol::{ClientName, EntityId, InstanceKey, InterfaceName, MAX_FRAME, NameError};
use tracing::debug;

use crate::{
    json::{self, JsonError},
    runtime::CoreHandle,
};

/// The header naming the pushing client.
pub const CLIENT_HEADER: &str = "tanuki-client";

/// The query parameter naming the pushing client, for callers that can't set
/// headers.
pub const CLIENT_PARAMETER: &str = "client";

/// Serves the push endpoint.
pub fn router(core: CoreHandle) -> Router {
    Router::new()
        .route("/entities/{entity}/{interface}", put(push))
        // Explicit rather than axum's default of 2 MB: the same as a frame.
        .layer(DefaultBodyLimit::max(MAX_FRAME))
        .with_state(core)
}

#[derive(Debug, thiserror::Error)]
enum PushError {
    #[error("the {CLIENT_HEADER} header is not valid text")]
    ClientHeaderEncoding,
    #[error(
        "the {CLIENT_HEADER} header ({header}) and the {CLIENT_PARAMETER} query parameter ({query}) differ"
    )]
    ClientMismatch { header: String, query: String },
    #[error(
        "no client name: set the {CLIENT_HEADER} header or the {CLIENT_PARAMETER} query parameter"
    )]
    NoClient,
    #[error("invalid client name: {0}")]
    ClientName(NameError),
    #[error("invalid entity: {0}")]
    Entity(NameError),
    #[error("invalid interface: {0}")]
    Interface(NameError),
    #[error("content-type must be application/json")]
    ContentType,
    #[error("the body is not valid JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Value(#[from] JsonError),
    #[error("the server is shutting down")]
    Stopped,
}

impl IntoResponse for PushError {
    fn into_response(self) -> Response {
        let status = match self {
            Self::ContentType => StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Self::Stopped => StatusCode::SERVICE_UNAVAILABLE,
            _ => StatusCode::BAD_REQUEST,
        };
        (status, self.to_string()).into_response()
    }
}

fn client_name(
    headers: &HeaderMap,
    query: &HashMap<String, String>,
) -> Result<ClientName, PushError> {
    let header = headers
        .get(CLIENT_HEADER)
        .map(|value| value.to_str().map_err(|_| PushError::ClientHeaderEncoding))
        .transpose()?;
    let name = match (header, query.get(CLIENT_PARAMETER).map(String::as_str)) {
        (Some(header), Some(query)) if header != query => {
            return Err(PushError::ClientMismatch {
                header: header.into(),
                query: query.into(),
            });
        }
        (Some(name), _) | (None, Some(name)) => name,
        (None, None) => return Err(PushError::NoClient),
    };
    name.parse().map_err(PushError::ClientName)
}

/// `application/json`, with optional parameters like `; charset=utf-8`.
fn is_json(headers: &HeaderMap) -> bool {
    headers
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|essence| essence.trim().eq_ignore_ascii_case("application/json"))
}

async fn push(
    State(core): State<CoreHandle>,
    Path((entity, interface)): Path<(String, String)>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<StatusCode, PushError> {
    let client = client_name(&headers, &query)?;
    let entity: EntityId = entity.parse().map_err(PushError::Entity)?;
    let interface: InterfaceName = interface.parse().map_err(PushError::Interface)?;
    if !is_json(&headers) {
        return Err(PushError::ContentType);
    }
    let properties = json::from_json(serde_json::from_slice(&body)?)?;
    let key = InstanceKey { entity, interface };
    debug!(%client, %key, "push over HTTP");
    core.push(key, client, properties)
        .await
        .map_err(|_| PushError::Stopped)?;
    Ok(StatusCode::NO_CONTENT)
}
