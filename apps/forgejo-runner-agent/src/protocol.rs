//! Runner protocol HTTP client (Forgejo Connect).
//!
//! # Purpose
//!
//! This module owns the agent's HTTP JSON client for the Forgejo runner
//! protocol: the `Ping`, `Declare`, and `FetchTask` calls the process makes
//! before executing any job. It is the only place that constructs runner
//! protocol request bodies and sends the `x-runner-uuid` / `x-runner-token`
//! authentication headers.
//!
//! # Design
//!
//! `ProtocolClient` is a blocking `reqwest` client (rustls TLS) bound to one
//! server base URL (trailing slashes trimmed) and one registration credential.
//! Each RPC is a `POST` of a JSON body to a Connect path. Request and response
//! bodies use serde with the proto JSON field names exactly as the server
//! expects: `tasksVersion` and `taskCapacity` are JSON numbers, not strings.
//! Responses are parsed loosely — unknown fields are ignored — so the client
//! tolerates server additions without recompiling.
//!
//! In addition to declaring and fetching, this module owns the two reporting
//! RPCs the process uses while and after running a job: `UpdateLog` (stream
//! masked log rows with an ack index) and `UpdateTask` (terminal job result).
//! It does not run jobs itself; the `job` module drives these calls.
//!
//! # Requirements
//!
//! - TLS MUST use rustls; there MUST be no insecure (skip-verify) option.
//! - `Declare`, `FetchTask`, `UpdateLog`, and `UpdateTask` MUST send
//!   `x-runner-uuid` and `x-runner-token`.
//! - `FetchTask` MUST send `tasksVersion` and `taskCapacity` as JSON numbers.
//! - `UpdateTask` MUST send the terminal result as a JSON number in `state`.
//! - `UpdateLog` MUST send `taskId`, `index`, `noMore`, and timestamped rows
//!   with proto JSON camelCase field names.
//! - A non-2xx response MUST surface as an error carrying the status and body.
//! - The registration token MUST never be logged.
//!
//! # Examples
//!
//! ```rust,no_run
//! # use crate::protocol::ProtocolClient;
//! let client = ProtocolClient::new(
//!     "https://forgejo.example.com",
//!     "uuid".to_string(),
//!     "token".to_string(),
//! ).unwrap();
//! let labels = vec!["windows".to_string(), "amd64".to_string()];
//! client.declare("0.1.0", &labels).unwrap();
//! match client.fetch_task(0, 1).unwrap() {
//!     Some(task) => println!("task id={}", task.id),
//!     None => println!("no task"),
//! }
//! ```

use std::collections::HashMap;

use reqwest::header::CONTENT_TYPE;
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};

/// The agent's HTTP client for one Forgejo server and one registration
/// credential.
pub struct ProtocolClient {
    server: String,
    uuid: String,
    token: String,
    client: reqwest::blocking::Client,
}

impl ProtocolClient {
    /// Build a client for `server` authenticated as the runner `uuid`/`token`.
    ///
    /// `server` is a base URL; trailing slashes are trimmed before use.
    pub fn new(server: &str, uuid: String, token: String) -> Result<Self, ProtocolError> {
        let client = reqwest::blocking::Client::builder().build()?;
        Ok(Self {
            server: server.trim_end_matches('/').to_string(),
            uuid,
            token,
            client,
        })
    }

    /// Connectivity smoke test (no authentication headers).
    ///
    /// Optional in this slice: implemented but not wired into a command.
    #[allow(dead_code)]
    pub fn ping(&self) -> Result<(), ProtocolError> {
        let body = PingRequest {
            data: "forgejo-runner-agent".to_string(),
        };
        self.post_json("/api/actions/ping.v1.PingService/Ping", &body)?;
        Ok(())
    }

    /// Declare the agent `version` and `labels` to Forgejo.
    pub fn declare(&self, version: &str, labels: &[String]) -> Result<(), ProtocolError> {
        let body = DeclareRequest {
            version: version.to_string(),
            labels: labels.to_vec(),
        };
        self.post_auth("/api/actions/runner.v1.RunnerService/Declare", &body)?;
        Ok(())
    }

    /// Claim at most one task, if one is assigned.
    ///
    /// Returns `None` when no task is available and the task when one is
    /// assigned. `tasks_version` and `task_capacity` are sent as JSON numbers.
    pub fn fetch_task(
        &self,
        tasks_version: i64,
        task_capacity: i64,
    ) -> Result<Option<Task>, ProtocolError> {
        let body = FetchTaskRequest {
            tasks_version,
            task_capacity,
        };
        let bytes = self.post_auth("/api/actions/runner.v1.RunnerService/FetchTask", &body)?;
        let response: FetchTaskResponse = serde_json::from_slice(&bytes)?;
        Ok(response.task)
    }

    /// Stream one batch of log rows for `task_id` and return the server's ack
    /// index.
    ///
    /// `index` is the starting index of the batch; each row is an RFC 3339
    /// timestamp plus a content string. `no_more` tells the server this is the
    /// final batch for the task.
    pub fn update_log(
        &self,
        task_id: i64,
        index: i64,
        rows: &[(String, String)],
        no_more: bool,
    ) -> Result<i64, ProtocolError> {
        let body = UpdateLogRequest {
            task_id,
            index,
            rows: rows
                .iter()
                .map(|(time, content)| LogRow {
                    time: time.clone(),
                    content: content.clone(),
                })
                .collect(),
            no_more,
        };
        let bytes = self.post_auth("/api/actions/runner.v1.RunnerService/UpdateLog", &body)?;
        let response: UpdateLogResponse = serde_json::from_slice(&bytes)?;
        Ok(response.ack_index)
    }

    /// Report the terminal `result` for `task_id`.
    pub fn update_task(&self, task_id: i64, result: ResultKind) -> Result<(), ProtocolError> {
        let body = UpdateTaskRequest {
            state: TaskState {
                id: task_id,
                result: result as i32,
            },
        };
        self.post_auth("/api/actions/runner.v1.RunnerService/UpdateTask", &body)?;
        Ok(())
    }

    /// POST a JSON body with the runner auth headers, returning the raw
    /// response body after checking the status.
    fn post_auth(&self, path: &str, body: &impl Serialize) -> Result<Vec<u8>, ProtocolError> {
        let url = format!("{}{}", self.server, path);
        let response = self
            .client
            .post(&url)
            .header(CONTENT_TYPE, "application/json")
            .header("x-runner-uuid", &self.uuid)
            .header("x-runner-token", &self.token)
            .json(body)
            .send()?;
        response_to_bytes(response, "POST", &url)
    }

    /// POST a JSON body without runner auth headers (ping), returning the raw
    /// response body after checking the status.
    #[allow(dead_code)] // reachable only via `ping`, which is not wired yet
    fn post_json(&self, path: &str, body: &impl Serialize) -> Result<Vec<u8>, ProtocolError> {
        let url = format!("{}{}", self.server, path);
        let response = self
            .client
            .post(&url)
            .header(CONTENT_TYPE, "application/json")
            .json(body)
            .send()?;
        response_to_bytes(response, "POST", &url)
    }
}

/// Check the HTTP status and return the response body bytes, surfacing
/// non-2xx responses as an error carrying the status and body.
fn response_to_bytes(
    response: reqwest::blocking::Response,
    method: &'static str,
    url: &str,
) -> Result<Vec<u8>, ProtocolError> {
    let status = response.status();
    let bytes = response.bytes()?;
    if !status.is_success() {
        let body = String::from_utf8_lossy(&bytes).into_owned();
        return Err(ProtocolError::Status {
            status,
            method,
            url: url.to_string(),
            body,
        });
    }
    Ok(bytes.to_vec())
}

/// The `Ping` request body.
#[derive(Debug, Serialize)]
#[allow(dead_code)] // constructed only by `ping`, which is not wired yet
struct PingRequest {
    data: String,
}

/// The `Declare` request body: version plus labels (proto JSON camelCase).
#[derive(Debug, Serialize)]
struct DeclareRequest {
    version: String,
    labels: Vec<String>,
}

/// The `FetchTask` request body. Field names are proto JSON camelCase and the
/// values are JSON numbers, not strings.
#[derive(Debug, Serialize)]
struct FetchTaskRequest {
    #[serde(rename = "tasksVersion")]
    tasks_version: i64,
    #[serde(rename = "taskCapacity")]
    task_capacity: i64,
}

/// The `FetchTask` response body. Unknown fields (for example
/// `additionalTasks`) are ignored so server additions do not break the client.
#[derive(Debug, Deserialize)]
struct FetchTaskResponse {
    #[serde(default)]
    task: Option<Task>,
    #[serde(default, rename = "tasksVersion")]
    #[allow(dead_code)] // read by the poll loop in a later slice
    tasks_version: i64,
}

/// A runner task (one job attempt): the job `id`, the workflow fragment for
/// this job, the context struct, and the job `secrets` / `vars` maps.
///
/// `workflowPayload` is `serde_json::Value` because the server may deliver the
/// YAML as a UTF-8 string or as a base64-encoded string; the `job` module
/// resolves the exact form. `needs` (prior job outputs) is deliberately absent
/// until the expression engine reads it.
#[derive(Debug, Deserialize)]
pub struct Task {
    pub id: i64,
    #[serde(default, rename = "workflowPayload")]
    pub workflow_payload: Option<serde_json::Value>,
    #[serde(default)]
    pub context: Option<serde_json::Value>,
    #[serde(default)]
    pub secrets: HashMap<String, String>,
    /// Non-secret job variables. Deserialized but not yet consumed: the
    /// expression engine reads them in a later slice.
    #[serde(default)]
    #[allow(dead_code)]
    pub vars: HashMap<String, String>,
}

/// The terminal result reported in `UpdateTask`. Serialized as a JSON number
/// matching the proto `Result` enum. `Unspecified` / `Cancelled` / `Skipped`
/// are part of the protocol but not yet produced by this slice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum ResultKind {
    Unspecified = 0,
    Success = 1,
    Failure = 2,
    Cancelled = 3,
    Skipped = 4,
}

/// The `UpdateLog` request body (proto JSON camelCase).
#[derive(Debug, Serialize)]
struct UpdateLogRequest {
    #[serde(rename = "taskId")]
    task_id: i64,
    index: i64,
    rows: Vec<LogRow>,
    #[serde(rename = "noMore")]
    no_more: bool,
}

/// One log row: RFC 3339 timestamp plus masked content.
#[derive(Debug, Serialize)]
struct LogRow {
    time: String,
    content: String,
}

/// The `UpdateLog` response body: the acknowledged index.
#[derive(Debug, Deserialize)]
struct UpdateLogResponse {
    #[serde(default, rename = "ackIndex")]
    ack_index: i64,
}

/// The `UpdateTask` request body: terminal task state.
#[derive(Debug, Serialize)]
struct UpdateTaskRequest {
    state: TaskState,
}

/// Task state carried in `UpdateTask`.
#[derive(Debug, Serialize)]
struct TaskState {
    id: i64,
    result: i32,
}

/// Errors produced by the runner protocol client.
#[derive(Debug, thiserror::Error)]
pub enum ProtocolError {
    #[error("runner protocol request failed: {0}")]
    Request(#[from] reqwest::Error),
    #[error("runner protocol response was not valid JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("runner protocol HTTP {status} {method} {url}: {body}")]
    Status {
        status: StatusCode,
        method: &'static str,
        url: String,
        body: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fetch_task_response_no_task_key() {
        let json = r#"{"tasksVersion":0}"#;
        let response: FetchTaskResponse = serde_json::from_str(json).expect("parse");
        assert!(response.task.is_none());
        assert_eq!(response.tasks_version, 0);
    }

    #[test]
    fn fetch_task_response_null_task() {
        let json = r#"{"task":null,"tasksVersion":0}"#;
        let response: FetchTaskResponse = serde_json::from_str(json).expect("parse");
        assert!(response.task.is_none());
        assert_eq!(response.tasks_version, 0);
    }

    #[test]
    fn fetch_task_response_with_task() {
        let json = r#"{"task":{"id":42,"workflowPayload":"..."},"tasksVersion":0,"additionalTasks":[]}"#;
        let response: FetchTaskResponse = serde_json::from_str(json).expect("parse");
        let task = response.task.expect("task present");
        assert_eq!(task.id, 42);
        assert_eq!(response.tasks_version, 0);
    }

    #[test]
    fn declare_request_serializes_shape() {
        let request = DeclareRequest {
            version: "0.1.0".to_string(),
            labels: vec!["windows".to_string(), "amd64".to_string()],
        };
        let json = serde_json::to_string(&request).expect("serialize");
        assert_eq!(
            json,
            r#"{"version":"0.1.0","labels":["windows","amd64"]}"#
        );
    }

    #[test]
    fn fetch_task_request_serializes_numbers_not_strings() {
        let request = FetchTaskRequest {
            tasks_version: 0,
            task_capacity: 1,
        };
        let json = serde_json::to_string(&request).expect("serialize");
        assert_eq!(json, r#"{"tasksVersion":0,"taskCapacity":1}"#);
    }

    #[test]
    fn task_deserializes_workflow_payload_and_secrets() {
        let json = r#"{
            "id": 7,
            "workflowPayload": "name: ci\njobs:\n  build:\n    runs-on: [windows]\n    steps:\n      - run: echo hi\n",
            "context": {"forgejo": {"token": "jobtoken"}},
            "secrets": {"API_KEY": "hunter2"},
            "vars": {"MODE": "prod"}
        }"#;
        let task: Task = serde_json::from_str(json).expect("parse");
        assert_eq!(task.id, 7);
        let payload = task.workflow_payload.expect("payload present");
        assert!(payload.as_str().expect("string").contains("jobs:"));
        assert_eq!(task.secrets.get("API_KEY").map(String::as_str), Some("hunter2"));
        assert_eq!(task.vars.get("MODE").map(String::as_str), Some("prod"));
    }

    #[test]
    fn update_log_request_serializes_camel_case() {
        let request = UpdateLogRequest {
            task_id: 123,
            index: 0,
            rows: vec![LogRow {
                time: "2020-01-01T00:00:00Z".to_string(),
                content: "line".to_string(),
            }],
            no_more: false,
        };
        let json = serde_json::to_string(&request).expect("serialize");
        assert_eq!(
            json,
            r#"{"taskId":123,"index":0,"rows":[{"time":"2020-01-01T00:00:00Z","content":"line"}],"noMore":false}"#
        );
    }

    #[test]
    fn update_task_request_serializes_result_as_number() {
        let request = UpdateTaskRequest {
            state: TaskState {
                id: 123,
                result: ResultKind::Success as i32,
            },
        };
        let json = serde_json::to_string(&request).expect("serialize");
        assert_eq!(json, r#"{"state":{"id":123,"result":1}}"#);
    }
}
