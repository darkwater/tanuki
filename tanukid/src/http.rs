//! The HTTP side: pushing properties, calling methods and reading instances
//! without a session.
//!
//! `PUT /entities/{entity}/{interface}` with a JSON body sets the instance's
//! properties as if provided without a session (`Provider::Pushed`). The
//! client name comes from the [`CLIENT_HEADER`] header or the `client` query
//! parameter. Success is `204`; failures are a status with a plain-text
//! reason.
//!
//! `POST /entities/{entity}/{interface}/{method}` calls a method without a
//! session. The body is the argument map as JSON (empty means `{}`), the
//! client name comes as for a push, and `timeout` (seconds) may be given as a
//! query parameter. The return value is `200` with JSON; a call that fails
//! for a reason outside the method is a status with a plain-text reason (see
//! [`remote_status`]).
//!
//! `GET /entities`, `GET /entities/{entity}` and
//! `GET /entities/{entity}/{interface}` return a snapshot as JSON, nested
//! entity, interface, instance like the path (the narrower ones return the
//! sub-object). An instance is its `Data` value as JSON. An unknown instance
//! is `404`; an entity without instances is an empty object.

use std::{
    collections::{BTreeMap, HashMap},
    time::Duration,
};

use axum::{
    Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{HeaderMap, StatusCode, header::CONTENT_TYPE},
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use tanuki_protocol::{
    ClientName, Data, EntityId, InstanceKey, InterfaceName, MAX_FRAME, MethodName, NameError,
    Query as SnapshotQuery, RemoteError, Selector, Value,
};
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

/// The query parameter giving a call's timeout in seconds.
pub const TIMEOUT_PARAMETER: &str = "timeout";

/// Serves the push, call and read endpoints.
pub fn router(core: CoreHandle) -> Router {
    Router::new()
        .route("/entities", get(read_all))
        .route("/entities/{entity}", get(read_entity))
        .route(
            "/entities/{entity}/{interface}",
            put(push).get(read_instance),
        )
        .route("/entities/{entity}/{interface}/{method}", post(call))
        // Explicit rather than axum's default of 2 MB: the same as a frame.
        .layer(DefaultBodyLimit::max(MAX_FRAME))
        .with_state(core)
}

#[derive(Debug, thiserror::Error)]
enum HttpError {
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
    #[error("invalid method: {0}")]
    Method(NameError),
    #[error("invalid {TIMEOUT_PARAMETER} {0:?}: give seconds as a non-negative number")]
    Timeout(String),
    #[error("content-type must be application/json")]
    ContentType,
    #[error("the body is not valid JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Value(#[from] JsonError),
    #[error("the server is shutting down")]
    Stopped,
    #[error(transparent)]
    Remote(RemoteError),
}

impl IntoResponse for HttpError {
    fn into_response(self) -> Response {
        let status = match &self {
            Self::ContentType => StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Self::Stopped => StatusCode::SERVICE_UNAVAILABLE,
            Self::Remote(error) => remote_status(error),
            _ => StatusCode::BAD_REQUEST,
        };
        (status, self.to_string()).into_response()
    }
}

/// The status of a call that failed for a reason outside the method: nobody
/// to answer is `404` or `503`, the provider failing `502`, no answer in time
/// `504`. Domain errors are part of the return value (`200`).
fn remote_status(error: &RemoteError) -> StatusCode {
    match error {
        RemoteError::NotProvided | RemoteError::UnknownMethod => StatusCode::NOT_FOUND,
        RemoteError::InvalidArguments(_) => StatusCode::BAD_REQUEST,
        RemoteError::ProviderOffline { .. } | RemoteError::ProviderPushed => {
            StatusCode::SERVICE_UNAVAILABLE
        }
        RemoteError::ProviderGone | RemoteError::TooLarge => StatusCode::BAD_GATEWAY,
        RemoteError::Timeout => StatusCode::GATEWAY_TIMEOUT,
    }
}

fn client_name(
    headers: &HeaderMap,
    query: &HashMap<String, String>,
) -> Result<ClientName, HttpError> {
    let header = headers
        .get(CLIENT_HEADER)
        .map(|value| value.to_str().map_err(|_| HttpError::ClientHeaderEncoding))
        .transpose()?;
    let name = match (header, query.get(CLIENT_PARAMETER).map(String::as_str)) {
        (Some(header), Some(query)) if header != query => {
            return Err(HttpError::ClientMismatch {
                header: header.into(),
                query: query.into(),
            });
        }
        (Some(name), _) | (None, Some(name)) => name,
        (None, None) => return Err(HttpError::NoClient),
    };
    name.parse().map_err(HttpError::ClientName)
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
) -> Result<StatusCode, HttpError> {
    let client = client_name(&headers, &query)?;
    let entity: EntityId = entity.parse().map_err(HttpError::Entity)?;
    let interface: InterfaceName = interface.parse().map_err(HttpError::Interface)?;
    if !is_json(&headers) {
        return Err(HttpError::ContentType);
    }
    let properties = json::from_json(serde_json::from_slice(&body)?)?;
    let key = InstanceKey { entity, interface };
    debug!(%client, %key, "push over HTTP");
    core.push(key, client, properties)
        .await
        .map_err(|_| HttpError::Stopped)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Seconds, from the query; `None` when not given.
fn call_timeout(query: &HashMap<String, String>) -> Result<Option<Duration>, HttpError> {
    let Some(text) = query.get(TIMEOUT_PARAMETER) else {
        return Ok(None);
    };
    text.parse::<f64>()
        .ok()
        .and_then(|seconds| Duration::try_from_secs_f64(seconds).ok())
        .map(Some)
        .ok_or_else(|| HttpError::Timeout(text.clone()))
}

async fn call(
    State(core): State<CoreHandle>,
    Path((entity, interface, method)): Path<(String, String, String)>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<axum::Json<serde_json::Value>, HttpError> {
    let client = client_name(&headers, &query)?;
    let entity: EntityId = entity.parse().map_err(HttpError::Entity)?;
    let interface: InterfaceName = interface.parse().map_err(HttpError::Interface)?;
    let method: MethodName = method.parse().map_err(HttpError::Method)?;
    let timeout = call_timeout(&query)?;
    let args = if body.is_empty() {
        Value::Map(Default::default())
    } else if is_json(&headers) {
        json::from_json(serde_json::from_slice(&body)?)?
    } else {
        return Err(HttpError::ContentType);
    };
    let key = InstanceKey { entity, interface };
    debug!(%client, %key, %method, "call over HTTP");
    let value = core
        .call(client, key, method, args, timeout)
        .await
        .map_err(|_| HttpError::Stopped)?
        .map_err(HttpError::Remote)?;
    Ok(axum::Json(json::to_json(&value)))
}

#[derive(Debug, thiserror::Error)]
enum ReadError {
    #[error("invalid entity: {0}")]
    Entity(NameError),
    #[error("invalid interface: {0}")]
    Interface(NameError),
    #[error("no such instance")]
    NotFound,
    #[error("the server is shutting down")]
    Stopped,
}

impl IntoResponse for ReadError {
    fn into_response(self) -> Response {
        let status = match self {
            Self::NotFound => StatusCode::NOT_FOUND,
            Self::Stopped => StatusCode::SERVICE_UNAVAILABLE,
            _ => StatusCode::BAD_REQUEST,
        };
        (status, self.to_string()).into_response()
    }
}

type Entities = BTreeMap<String, BTreeMap<String, serde_json::Value>>;

/// Reads a snapshot nested entity, interface, instance.
async fn snapshot(core: &CoreHandle, query: SnapshotQuery) -> Result<Entities, ReadError> {
    let entries = core.read(query).await.map_err(|_| ReadError::Stopped)?;
    let mut entities = Entities::new();
    for entry in entries {
        entities
            .entry(entry.key.entity.to_string())
            .or_default()
            .insert(
                entry.key.interface.to_string(),
                json::to_json(&entry.instance.to_value()),
            );
    }
    Ok(entities)
}

async fn read_all(State(core): State<CoreHandle>) -> Result<axum::Json<Entities>, ReadError> {
    debug!("read all over HTTP");
    Ok(axum::Json(snapshot(&core, SnapshotQuery::ALL).await?))
}

async fn read_entity(
    State(core): State<CoreHandle>,
    Path(entity): Path<String>,
) -> Result<axum::Json<BTreeMap<String, serde_json::Value>>, ReadError> {
    let entity: EntityId = entity.parse().map_err(ReadError::Entity)?;
    debug!(%entity, "read entity over HTTP");
    let query = SnapshotQuery {
        entity: Selector::Equals(entity.clone()),
        interface: Selector::Any,
    };
    let mut entities = snapshot(&core, query).await?;
    Ok(axum::Json(
        entities.remove(&entity.to_string()).unwrap_or_default(),
    ))
}

async fn read_instance(
    State(core): State<CoreHandle>,
    Path((entity, interface)): Path<(String, String)>,
) -> Result<axum::Json<serde_json::Value>, ReadError> {
    let entity: EntityId = entity.parse().map_err(ReadError::Entity)?;
    let interface: InterfaceName = interface.parse().map_err(ReadError::Interface)?;
    let key = InstanceKey { entity, interface };
    debug!(%key, "read instance over HTTP");
    let query = SnapshotQuery {
        entity: Selector::Equals(key.entity.clone()),
        interface: Selector::Equals(key.interface.clone()),
    };
    let mut entities = snapshot(&core, query).await?;
    entities
        .remove(&key.entity.to_string())
        .and_then(|mut interfaces| interfaces.remove(&key.interface.to_string()))
        .map(axum::Json)
        .ok_or(ReadError::NotFound)
}
