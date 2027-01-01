use std::sync::Arc;

use async_trait::async_trait;
use futures::stream::BoxStream;
use serde::{Deserialize, Serialize};

mod client;
pub mod ipc_auth;
mod server;
mod ws;

pub use client::{RpcClient, RpcSubscription, connect_ipc, connect_ws};
pub use server::{serve_connection, serve_ws_listener};

pub use ws::{config as ws_config, config_with_limit as ws_config_with_limit, pump as ws_pump};

pub mod methods {
    pub const VOICE_CAPABILITIES_V2: &str = "VoiceCapabilitiesV2";
    pub const PREPARE_VOICE_V2: &str = "PrepareVoiceV2";
    pub const OWN_VOICE_V2: &str = "OwnVoiceV2";
    pub const NEGOTIATE_VOICE_V2: &str = "NegotiateVoiceV2";
    pub const CONFIRM_VOICE_MEDIA_V2: &str = "ConfirmVoiceMediaV2";
    pub const REPORT_VOICE_MEDIA_V2: &str = "ReportVoiceMediaV2";
    pub const STOP_VOICE_V2: &str = "StopVoiceV2";
    pub const CANCEL_VOICE_ATTEMPT_V2: &str = "CancelVoiceAttemptV2";
    pub const WATCH_PREVIEWS: &str = "WatchPreviews";
    pub const LIST_HARNESSES: &str = "ListHarnesses";
    pub const CANCEL_INSTALL: &str = "CancelInstall";
    pub const INSTALL_HARNESS: &str = "InstallHarness";

    pub const GET_TITLE_SETTINGS: &str = "GetTitleSettings";
    pub const SET_TITLE_SETTINGS: &str = "SetTitleSettings";

    pub const GET_COMMIT_CREDIT: &str = "GetCommitCredit";
    pub const SET_COMMIT_CREDIT: &str = "SetCommitCredit";

    pub const GET_NATIVE_SUBAGENTS: &str = "GetNativeSubagents";
    pub const SET_NATIVE_SUBAGENTS: &str = "SetNativeSubagents";

    pub const GET_CONNECT_SETTINGS: &str = "GetConnectSettings";

    pub const SET_CONNECT_SETTINGS: &str = "SetConnectSettings";

    pub const REGENERATE_CONNECT_CODE: &str = "RegenerateConnectCode";

    pub const DISCONNECT_CONNECT_DEVICE: &str = "DisconnectConnectDevice";

    pub const REMOVE_CONNECT_DEVICE: &str = "RemoveConnectDevice";

    pub const APPROVE_CONNECT_REQUEST: &str = "ApproveConnectRequest";

    pub const DENY_CONNECT_REQUEST: &str = "DenyConnectRequest";

    pub const SET_CONNECT_DISPLAY_NAME: &str = "SetConnectDisplayName";

    pub const SET_CONNECT_ACCENT: &str = "SetConnectAccent";

    pub const RENAME_CONNECT_DEVICE: &str = "RenameConnectDevice";
    pub const SET_HARNESS_ENABLED: &str = "SetHarnessEnabled";
    pub const LIST_MODELS: &str = "ListModels";
    pub const LIST_SKILLS: &str = "ListSkills";
    pub const LIST_COMMANDS: &str = "ListCommands";
    pub const QUEUE_COMMAND: &str = "QueueCommand";
    pub const TAKE_PROJECT_ACTION_SETUP: &str = "TakeProjectActionSetup";
    pub const FORK_SIDE_CHAT: &str = "ForkSideChat";
    pub const WATCH_DOC_MESSAGES: &str = "WatchDocMessages";

    pub const FOCUS_CHAT: &str = "FocusChat";

    pub const SET_VIEWPORT_FOCUS: &str = "SetViewportFocus";

    pub const WATCH_QUEUE: &str = "WatchQueue";

    pub const QUEUE_MESSAGE: &str = "QueueMessage";

    pub const UPDATE_QUEUED_MESSAGE: &str = "UpdateQueuedMessage";

    pub const BEGIN_QUEUED_MESSAGE_EDIT: &str = "BeginQueuedMessageEdit";

    pub const RENEW_QUEUED_MESSAGE_EDIT: &str = "RenewQueuedMessageEdit";

    pub const FINISH_QUEUED_MESSAGE_EDIT: &str = "FinishQueuedMessageEdit";

    pub const MOVE_QUEUED_MESSAGE: &str = "MoveQueuedMessage";
    pub const REMOVE_QUEUED_MESSAGE: &str = "RemoveQueuedMessage";

    pub const SEND_QUEUED_MESSAGE_NOW: &str = "SendQueuedMessageNow";

    pub const STEER_QUEUED_MESSAGE_NOW: &str = "SteerQueuedMessageNow";
    pub const WATCH_CHATS: &str = "WatchChats";
    pub const WATCH_SIDEBAR_PREFERENCES: &str = "WatchSidebarPreferences";
    pub const WATCH_SESSIONS: &str = "WatchSessions";

    pub const WATCH_USAGE_SUMMARY: &str = "WatchUsageSummary";

    pub const WATCH_SPACES: &str = "WatchSpaces";

    pub const MUTATE: &str = "Mutate";

    pub const LOCAL_DEVICE: &str = "LocalDevice";

    pub const ENGINE_INFO: &str = "EngineInfo";

    pub const ENGINE_READY: &str = "EngineReady";

    pub const STOP_ENGINE: &str = "StopEngine";

    pub const LIST_REPOS: &str = "ListRepos";
    pub const ADD_REPO: &str = "AddRepo";
    pub const CLONE_REPO: &str = "CloneRepo";
    pub const CREATE_REPO: &str = "CreateRepo";
    pub const LIST_BRANCHES: &str = "ListBranches";
    pub const LIST_REFS: &str = "ListRefs";
    pub const LIST_GIT_HISTORY: &str = "ListGitHistory";

    pub const SEARCH_GIT_HISTORY: &str = "SearchGitHistory";

    pub const RESOLVE_GIT_AVATARS: &str = "ResolveGitAvatars";

    pub const FETCH_ALL: &str = "FetchAll";
    pub const SWITCH_REF: &str = "SwitchRef";
    pub const LIST_FOLDERS: &str = "ListFolders";
    pub const GET_WORKTREE_SETTINGS: &str = "GetWorktreeSettings";
    pub const SET_WORKTREE_SETTINGS: &str = "SetWorktreeSettings";

    pub const LIST_DRIVES: &str = "ListDrives";

    pub const SEARCH_HOME_FOLDERS: &str = "SearchHomeFolders";

    pub const RELEASE_HOME_FOLDER_SEARCH: &str = "ReleaseHomeFolderSearch";

    pub const SEARCH_FILES: &str = "SearchFiles";

    pub const LIST_WORKSPACE_DIRECTORY: &str = "ListWorkspaceDirectory";
    pub const SEARCH_WORKSPACE_FILES: &str = "SearchWorkspaceFiles";

    pub const WARM_WORKSPACE_SEARCH: &str = "WarmWorkspaceSearch";

    pub const SEARCH_WORKSPACE_CONTENT: &str = "SearchWorkspaceContent";
    pub const READ_WORKSPACE_IMAGE: &str = "ReadWorkspaceImage";
    pub const READ_WORKSPACE_FILE: &str = "ReadWorkspaceFile";
    pub const MOVE_WORKSPACE_ENTRY: &str = "MoveWorkspaceEntry";
    pub const DELETE_WORKSPACE_ENTRY: &str = "DeleteWorkspaceEntry";
    pub const WRITE_WORKSPACE_FILE: &str = "WriteWorkspaceFile";
    pub const WATCH_WORKSPACE_FILES: &str = "WatchWorkspaceFiles";
    pub const CREATE_WORKTREE: &str = "CreateWorktree";
    pub const DELETE_WORKTREE: &str = "DeleteWorktree";

    pub const LIST_PROJECT_ACTIONS: &str = "ListProjectActions";
    pub const UPSERT_PROJECT_ACTION: &str = "UpsertProjectAction";
    pub const DELETE_PROJECT_ACTION: &str = "DeleteProjectAction";
    pub const RUN_PROJECT_ACTION: &str = "RunProjectAction";

    pub const STOP_BACKGROUND_TASK: &str = "StopBackgroundTask";
    pub const READ_BACKGROUND_TASK_OUTPUT: &str = "ReadBackgroundTaskOutput";

    pub const OPEN_TERMINAL: &str = "OpenTerminal";
    pub const SUBSCRIBE_TERMINAL: &str = "SubscribeTerminal";
    pub const WRITE_TERMINAL: &str = "WriteTerminal";
    pub const RESIZE_TERMINAL: &str = "ResizeTerminal";
    pub const CLOSE_TERMINAL: &str = "CloseTerminal";

    pub const WATCH_CHECKOUT_DIFFS: &str = "WatchCheckoutDiffs";
    pub const WATCH_WORKSPACE_GIT_STATUS: &str = "WatchWorkspaceGitStatus";

    pub const WATCH_CHECKOUT_CHANGE_REQUEST: &str = "WatchCheckoutChangeRequest";

    pub const LIST_CHANGE_REQUEST_PAGE: &str = "ListChangeRequestPage";

    pub const GET_CHANGE_REQUEST_REPOSITORY: &str = "GetChangeRequestRepository";
    pub const GET_CHANGE_REQUEST: &str = "GetChangeRequest";
    pub const POST_CHANGE_REQUEST_COMMENT: &str = "PostChangeRequestComment";
    pub const GET_CHANGE_REQUEST_DIFF: &str = "GetChangeRequestDiff";
    pub const GET_CHECKOUT_DIFF: &str = "GetCheckoutDiff";

    pub const DISCARD_WORKING_TREE: &str = "DiscardWorkingTree";
    pub const GET_CHECKOUT_FILE_DIFF_TEXT: &str = "GetCheckoutFileDiffText";

    pub const LIST_AGENT_ACCOUNTS: &str = "ListAgentAccounts";
    pub const ACTIVATE_AGENT_ACCOUNT: &str = "ActivateAgentAccount";
    pub const FORGET_AGENT_ACCOUNT: &str = "ForgetAgentAccount";
    pub const START_AGENT_LOGIN: &str = "StartAgentLogin";
    pub const COMPLETE_AGENT_LOGIN: &str = "CompleteAgentLogin";
    pub const POLL_AGENT_LOGIN: &str = "PollAgentLogin";
    pub const CANCEL_AGENT_LOGIN: &str = "CancelAgentLogin";

    pub const UPLOAD_CHUNK: &str = "UploadChunk";
    pub const UPLOAD_COMMIT: &str = "UploadCommit";
    pub const READ_ATTACHMENT_CHUNK: &str = "ReadAttachmentChunk";

    pub const READ_CHAT_IMAGE_CHUNK: &str = "ReadChatImageChunk";

    pub const PUBLISH_VISUAL: &str = "PublishVisual";

    pub const PUBLISH_IMAGE: &str = "PublishImage";

    pub const UPDATE_STATUS: &str = "UpdateStatus";

    pub const APPLY_UPDATE: &str = "ApplyUpdate";

    pub const WATCH_HARNESS_UPDATES: &str = "WatchHarnessUpdates";
    pub const CHECK_HARNESS_UPDATES: &str = "CheckHarnessUpdates";
    pub const APPLY_HARNESS_UPDATE: &str = "ApplyHarnessUpdate";
    pub const CANCEL_HARNESS_UPDATE: &str = "CancelHarnessUpdate";
    pub const DISMISS_HARNESS_UPDATE: &str = "DismissHarnessUpdate";
    pub const SET_HARNESS_UPDATE_POLICY: &str = "SetHarnessUpdatePolicy";
}

pub mod capability_errors {
    pub const PULL_REQUESTS_CLI_UNAVAILABLE: &str = "pull_requests.cli_unavailable";
    pub const PULL_REQUESTS_AUTHENTICATION: &str = "pull_requests.authentication";
    pub const PULL_REQUESTS_RATE_LIMITED: &str = "pull_requests.rate_limited";
    pub const PULL_REQUESTS_TIMEOUT: &str = "pull_requests.timeout";
    pub const PULL_REQUESTS_DECODE: &str = "pull_requests.decode";
    pub const PULL_REQUESTS_COMMAND_FAILED: &str = "pull_requests.command_failed";
}

#[derive(Debug, thiserror::Error)]
pub enum RpcError {
    #[error("unknown method: {0}")]
    UnknownMethod(String),
    #[error("bad params: {0}")]
    BadParams(String),

    #[error("capability error: {0}")]
    Capability(String),
    #[error("{0}")]
    Failed(String),
    #[error("transport: {0}")]
    Transport(String),
    #[error("connection closed")]
    Closed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientFrame {
    pub id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub params: serde_json::Value,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cancel: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ServerFrame {
    pub id: u64,

    #[serde(
        default,
        deserialize_with = "present_value",
        skip_serializing_if = "Option::is_none"
    )]
    pub ok: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub err: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub done: bool,
}

fn present_value<'de, D>(deserializer: D) -> Result<Option<serde_json::Value>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    serde_json::Value::deserialize(deserializer).map(Some)
}

pub enum RpcReply {
    Value(serde_json::Value),

    Stream(BoxStream<'static, serde_json::Value>),
}

impl RpcReply {
    pub fn value<T: Serialize>(value: &T) -> Result<Self, RpcError> {
        serde_json::to_value(value)
            .map(RpcReply::Value)
            .map_err(|e| RpcError::Failed(format!("serialize response: {e}")))
    }
}

#[async_trait]
pub trait RpcService: Send + Sync + 'static {
    async fn handle(&self, method: &str, params: serde_json::Value) -> Result<RpcReply, RpcError>;
}

pub fn parse_params<T: serde::de::DeserializeOwned>(
    params: serde_json::Value,
) -> Result<T, RpcError> {
    serde_json::from_value(params).map_err(|e| RpcError::BadParams(e.to_string()))
}

pub fn memory_client(service: Arc<dyn RpcService>) -> RpcClient {
    let (client_out, server_in) = tokio::sync::mpsc::channel::<String>(256);
    let (server_out, client_in) = tokio::sync::mpsc::channel::<String>(256);
    tokio::spawn(serve_connection(service, server_out, server_in));
    RpcClient::new(client_out, client_in)
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt;
    use std::sync::Mutex;

    struct TestService;

    struct CancelAwareService {
        dropped: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    }

    struct DropSignal(Option<tokio::sync::oneshot::Sender<()>>);

    impl Drop for DropSignal {
        fn drop(&mut self) {
            if let Some(dropped) = self.0.take() {
                let _ = dropped.send(());
            }
        }
    }

    #[async_trait]
    impl RpcService for CancelAwareService {
        async fn handle(
            &self,
            method: &str,
            _params: serde_json::Value,
        ) -> Result<RpcReply, RpcError> {
            if !matches!(
                method,
                methods::WATCH_CHECKOUT_CHANGE_REQUEST | methods::WATCH_HARNESS_UPDATES | "Silent"
            ) {
                return Err(RpcError::UnknownMethod(method.into()));
            }
            let guard = DropSignal(self.dropped.lock().unwrap().take());
            let stream = futures::stream::unfold(guard, |guard| async move {
                let item = std::future::pending::<Option<(serde_json::Value, DropSignal)>>().await;
                drop(guard);
                item
            });
            if method == methods::WATCH_HARNESS_UPDATES {
                return Ok(RpcReply::Stream(
                    futures::stream::once(async { serde_json::json!([]) })
                        .chain(stream)
                        .boxed(),
                ));
            }
            Ok(RpcReply::Stream(stream.boxed()))
        }
    }

    #[async_trait]
    impl RpcService for TestService {
        async fn handle(
            &self,
            method: &str,
            params: serde_json::Value,
        ) -> Result<RpcReply, RpcError> {
            match method {
                "Echo" => Ok(RpcReply::Value(params)),
                "Count" => {
                    let n = params.get("n").and_then(|v| v.as_u64()).unwrap_or(0);
                    Ok(RpcReply::Stream(
                        futures::stream::iter((0..n).map(|i| serde_json::json!(i))).boxed(),
                    ))
                }
                "Never" => Ok(RpcReply::Stream(futures::stream::pending().boxed())),
                "Boom" => Err(RpcError::Failed("boom".into())),
                "Capability" => Err(RpcError::Capability(
                    capability_errors::PULL_REQUESTS_AUTHENTICATION.into(),
                )),
                other => Err(RpcError::UnknownMethod(other.into())),
            }
        }
    }

    #[tokio::test]
    async fn memory_call_stream_and_error() {
        let client = memory_client(Arc::new(TestService));

        let echoed = client
            .call("Echo", serde_json::json!({"x": 1}))
            .await
            .unwrap();
        assert_eq!(echoed, serde_json::json!({"x": 1}));

        let mut items = client
            .subscribe("Count", serde_json::json!({"n": 3}))
            .await
            .unwrap();
        let mut seen = Vec::new();
        while let Some(v) = items.recv().await {
            seen.push(v);
        }
        assert_eq!(
            seen,
            vec![
                serde_json::json!(0),
                serde_json::json!(1),
                serde_json::json!(2)
            ]
        );

        let err = client
            .call("Boom", serde_json::Value::Null)
            .await
            .unwrap_err();
        assert!(matches!(err, RpcError::Failed(m) if m == "boom"));

        let err = client
            .call("Capability", serde_json::Value::Null)
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            RpcError::Capability(code)
                if code == capability_errors::PULL_REQUESTS_AUTHENTICATION
        ));
    }

    #[tokio::test]
    async fn checked_stream_acknowledges_support_and_preserves_unknown_method() {
        let client = memory_client(Arc::new(TestService));

        let mut items = client
            .subscribe_checked("Count", serde_json::json!({"n": 1}))
            .await
            .unwrap();
        assert_eq!(items.recv().await, Some(serde_json::json!(0)));
        assert_eq!(items.recv().await, None);

        let error = match client
            .subscribe_checked("FutureStream", serde_json::Value::Null)
            .await
        {
            Ok(_) => panic!("old service must reject unknown stream"),
            Err(error) => error,
        };
        assert!(matches!(error, RpcError::UnknownMethod(method) if method == "FutureStream"));
    }

    #[tokio::test]
    async fn dropping_checked_subscription_cancels_pending_server_stream() {
        let (dropped_tx, dropped_rx) = tokio::sync::oneshot::channel();
        let client = memory_client(Arc::new(CancelAwareService {
            dropped: Mutex::new(Some(dropped_tx)),
        }));
        let stream = client
            .subscribe_checked(
                methods::WATCH_CHECKOUT_CHANGE_REQUEST,
                serde_json::Value::Null,
            )
            .await
            .unwrap();

        drop(stream);

        tokio::time::timeout(std::time::Duration::from_secs(1), dropped_rx)
            .await
            .expect("server stream cancelled")
            .expect("drop signal");
    }

    #[tokio::test]
    async fn scoped_subscription_returns_before_first_item_and_cancels_silence() {
        let (dropped_tx, dropped_rx) = tokio::sync::oneshot::channel();
        let service = Arc::new(CancelAwareService {
            dropped: Mutex::new(Some(dropped_tx)),
        });
        let client = memory_client(service.clone());
        let stream = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            client.subscribe_scoped("Silent", serde_json::Value::Null),
        )
        .await
        .unwrap()
        .unwrap();
        while service.dropped.lock().unwrap().is_some() {
            tokio::task::yield_now().await;
        }
        drop(stream);
        tokio::time::timeout(std::time::Duration::from_secs(1), dropped_rx)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn dropping_one_device_update_watch_preserves_the_other() {
        let (first_tx, first_rx) = tokio::sync::oneshot::channel();
        let (second_tx, mut second_rx) = tokio::sync::oneshot::channel();
        let first = memory_client(Arc::new(CancelAwareService {
            dropped: Mutex::new(Some(first_tx)),
        }));
        let second = memory_client(Arc::new(CancelAwareService {
            dropped: Mutex::new(Some(second_tx)),
        }));
        let first_watch = first
            .subscribe_checked(methods::WATCH_HARNESS_UPDATES, serde_json::Value::Null)
            .await
            .unwrap();
        let second_watch = second
            .subscribe_checked(methods::WATCH_HARNESS_UPDATES, serde_json::Value::Null)
            .await
            .unwrap();

        drop(first_watch);
        tokio::time::timeout(std::time::Duration::from_secs(1), first_rx)
            .await
            .expect("first device's quiet stream cancelled")
            .expect("first drop signal");
        assert!(matches!(
            second_rx.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        ));

        drop(second_watch);
        tokio::time::timeout(std::time::Duration::from_secs(1), second_rx)
            .await
            .expect("second device's quiet stream cancelled")
            .expect("second drop signal");
    }

    #[tokio::test]
    async fn unary_null_reply_resolves_the_call() {
        let client = memory_client(Arc::new(TestService));
        let reply = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            client.call("Echo", serde_json::Value::Null),
        )
        .await
        .expect("a null reply is a reply")
        .unwrap();
        assert_eq!(reply, serde_json::Value::Null);
        let frame: ServerFrame = serde_json::from_str(r#"{"id":1,"ok":null}"#).unwrap();
        assert_eq!(frame.ok, Some(serde_json::Value::Null));
        let frame: ServerFrame = serde_json::from_str(r#"{"id":1,"done":true}"#).unwrap();
        assert_eq!(frame.ok, None);
    }

    async fn serve_test(token: &str) -> u16 {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(serve_ws_listener(
            listener,
            Arc::new(TestService),
            token.to_string(),
        ));
        port
    }

    #[tokio::test]
    async fn websocket_round_trip() {
        let token = ipc_auth::generate_token().unwrap();
        let port = serve_test(&token).await;

        let client = connect_ws(&format!("ws://127.0.0.1:{port}"), Some(&token))
            .await
            .unwrap();
        let echoed = client
            .call("Echo", serde_json::json!("hello"))
            .await
            .unwrap();
        assert_eq!(echoed, serde_json::json!("hello"));

        let mut items = client
            .subscribe("Count", serde_json::json!({"n": 2}))
            .await
            .unwrap();
        assert_eq!(items.recv().await, Some(serde_json::json!(0)));
        assert_eq!(items.recv().await, Some(serde_json::json!(1)));
        assert_eq!(items.recv().await, None);
    }

    #[tokio::test]
    async fn websocket_carries_messages_past_the_default_frame_cap() {
        let token = ipc_auth::generate_token().unwrap();
        let port = serve_test(&token).await;

        let big = "é".repeat(9_500_000);

        let client = connect_ws(&format!("ws://127.0.0.1:{port}"), Some(&token))
            .await
            .unwrap();
        let echoed = client.call("Echo", serde_json::json!(big)).await.unwrap();
        assert_eq!(echoed.as_str().map(str::len), Some(big.len()));
        assert_eq!(client.close_reason(), None);

        use futures::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest};
        let mut req = format!("ws://127.0.0.1:{port}")
            .into_client_request()
            .unwrap();
        req.headers_mut()
            .insert("authorization", format!("Bearer {token}").parse().unwrap());
        let (mut legacy, _) = tokio_tungstenite::connect_async(req).await.unwrap();
        let request = serde_json::to_string(&ClientFrame {
            id: 1,
            method: Some("Echo".into()),
            params: serde_json::json!(big),
            cancel: false,
        })
        .unwrap();

        assert!(request.len() > 16 << 20);
        legacy.send(Message::Text(request)).await.unwrap();
        let reply = loop {
            match legacy.next().await.unwrap().unwrap() {
                Message::Text(text) => break text,
                _ => continue,
            }
        };
        let frame: ServerFrame = serde_json::from_str(&reply).unwrap();
        assert_eq!(
            frame.ok.and_then(|v| v.as_str().map(str::len)),
            Some(big.len())
        );
    }

    async fn handshake_status(port: u16, headers: &[(&str, &str)]) -> Option<u16> {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        let mut req = format!("ws://127.0.0.1:{port}")
            .into_client_request()
            .unwrap();
        for (name, value) in headers {
            req.headers_mut().insert(
                tokio_tungstenite::tungstenite::http::HeaderName::from_bytes(name.as_bytes())
                    .unwrap(),
                value.parse().unwrap(),
            );
        }
        match tokio_tungstenite::connect_async(req).await {
            Ok(_) => None,
            Err(tokio_tungstenite::tungstenite::Error::Http(response)) => {
                Some(response.status().as_u16())
            }
            Err(other) => panic!("unexpected handshake failure: {other}"),
        }
    }

    #[tokio::test]
    async fn handshake_with_origin_header_is_rejected() {
        let token = ipc_auth::generate_token().unwrap();
        let port = serve_test(&token).await;
        let bearer = format!("Bearer {token}");

        assert_eq!(
            handshake_status(
                port,
                &[
                    ("origin", "https://evil.example"),
                    ("authorization", &bearer)
                ]
            )
            .await,
            Some(403),
            "handshake carrying an Origin header must be rejected"
        );

        let client = connect_ws(&format!("ws://127.0.0.1:{port}"), Some(&token))
            .await
            .unwrap();
        let echoed = client.call("Echo", serde_json::json!("ok")).await.unwrap();
        assert_eq!(echoed, serde_json::json!("ok"));
    }

    #[tokio::test]
    async fn handshake_requires_the_engine_bearer() {
        let token = ipc_auth::generate_token().unwrap();
        let port = serve_test(&token).await;

        assert_eq!(handshake_status(port, &[]).await, Some(401));
        let wrong = format!("Bearer {}", ipc_auth::generate_token().unwrap());
        assert_eq!(
            handshake_status(port, &[("authorization", &wrong)]).await,
            Some(401)
        );
        assert_eq!(
            handshake_status(port, &[("authorization", &token)]).await,
            Some(401),
            "the Bearer scheme is required"
        );
        let url = format!("ws://127.0.0.1:{port}");
        assert!(connect_ws(&url, None).await.is_err());
        let error = match connect_ws(&url, Some("not-the-token")).await {
            Ok(_) => panic!("a wrong token must not be served"),
            Err(error) => error.to_string(),
        };
        assert!(error.contains("401"), "{error}");

        let right = format!("Bearer {token}");
        assert_eq!(
            handshake_status(port, &[("authorization", &right)]).await,
            None
        );
        let client = connect_ws(&url, Some(&token)).await.unwrap();
        assert_eq!(
            client.call("Echo", serde_json::json!(7)).await.unwrap(),
            serde_json::json!(7)
        );
    }

    #[tokio::test]
    async fn connect_ipc_reads_the_published_token_at_dial_time() {
        let dir = tempfile::tempdir().unwrap();

        let first = ipc_auth::issue_token(dir.path()).unwrap();
        let first_port = serve_test(&first).await;
        let client = connect_ipc(first_port, Some(dir.path())).await.unwrap();
        assert_eq!(
            client.call("Echo", serde_json::json!(1)).await.unwrap(),
            serde_json::json!(1)
        );

        let second = ipc_auth::issue_token(dir.path()).unwrap();
        let second_port = serve_test(&second).await;
        let client = connect_ipc(second_port, Some(dir.path())).await.unwrap();
        assert_eq!(
            client.call("Echo", serde_json::json!(2)).await.unwrap(),
            serde_json::json!(2)
        );

        let stale = tempfile::tempdir().unwrap();
        ipc_auth::write_token(&ipc_auth::token_path(stale.path()), &first).unwrap();
        let error = match connect_ipc(second_port, Some(stale.path())).await {
            Ok(_) => panic!("a rotated token must not be served"),
            Err(error) => error.to_string(),
        };
        assert!(error.contains("rejected"), "{error}");
    }

    #[tokio::test]
    async fn dropping_stream_receiver_cancels_server_side() {
        let client = memory_client(Arc::new(TestService));
        let items = client
            .subscribe("Never", serde_json::Value::Null)
            .await
            .unwrap();
        drop(items);

        let echoed = client.call("Echo", serde_json::json!(2)).await.unwrap();
        assert_eq!(echoed, serde_json::json!(2));
    }
}
