//! The one error shape every API reply uses: `{"error": {"code", "message", ...}}`, with a status to match.

use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Map, Value, json};

use crate::{engine::EngineError, store::StoreError, upload::UploadError};

#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: &'static str,
    pub message: String,
    pub extra: Map<String, Value>,
}

impl ApiError {
    pub fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> ApiError {
        ApiError { status, code, message: message.into(), extra: Map::new() }
    }
    pub fn bad_request(message: impl Into<String>) -> ApiError {
        ApiError::new(StatusCode::BAD_REQUEST, "bad_request", message)
    }
    pub fn invalid(message: impl Into<String>) -> ApiError {
        ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "invalid", message)
    }
    pub fn not_found(message: impl Into<String>) -> ApiError {
        ApiError::new(StatusCode::NOT_FOUND, "not_found", message)
    }
    pub fn with(mut self, key: &str, v: impl Into<Value>) -> ApiError {
        self.extra.insert(key.to_string(), v.into());
        self
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut e = Map::new();
        e.insert("code".into(), json!(self.code));
        e.insert("message".into(), json!(self.message));
        e.extend(self.extra);
        (self.status, Json(json!({ "error": e }))).into_response()
    }
}

impl From<EngineError> for ApiError {
    fn from(e: EngineError) -> ApiError {
        let m = e.message().to_string();
        match e {
            EngineError::NotFound(_) => ApiError::not_found(m),
            EngineError::LinkLost(_) => ApiError::new(StatusCode::CONFLICT, "link_lost", m),
            EngineError::Invalid(_) => ApiError::invalid(m),
            EngineError::Empty(_) => ApiError::new(StatusCode::CONFLICT, "empty", m),
            EngineError::Conflict(_) => ApiError::new(StatusCode::CONFLICT, "conflict", m),
        }
    }
}

impl From<StoreError> for ApiError {
    fn from(e: StoreError) -> ApiError {
        let m = e.to_string();
        match e {
            StoreError::NotFound(_) => ApiError::not_found(m),
            StoreError::Invalid(_) => ApiError::invalid(m),
            StoreError::Conflict(_) => ApiError::new(StatusCode::CONFLICT, "conflict", m),
            StoreError::InUse(by) => ApiError::new(StatusCode::CONFLICT, "in_use", m).with("usedBy", by),
            StoreError::UnsupportedPattern(_) => ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "unsupported_pattern", m),
            StoreError::Io(_) => ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", m),
        }
    }
}

impl From<UploadError> for ApiError {
    fn from(e: UploadError) -> ApiError {
        let m = e.to_string();
        match e {
            UploadError::TooLarge => ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, "too_large", m),
            UploadError::Unsupported(_) => ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "unsupported_format", m),
            UploadError::Invalid(_) => ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "invalid_file", m),
        }
    }
}
