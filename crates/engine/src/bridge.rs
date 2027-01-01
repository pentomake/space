use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Map as JsonMap, Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use space_doc::SessionCommandPayload;
use space_proto::{
    AccessMode, Chat, ChatConfig, HarnessId, Model, ReasoningLevel, RunRequest, SandboxLevel,
    SessionStatus,
};
use space_rpc::{RpcError, RpcReply, RpcService, methods, parse_params, serve_connection};

use crate::connect::{ConnectInner, ConnectService, PairError, PairStatus};
use crate::registry::{HarnessDescriptor, HarnessRegistry, descriptor_enabled};
use crate::web::{self, CSP};

const MAX_HEADER_BYTES: usize = 16 * 1024;

const MAX_MESSAGE_BYTES: usize = 100_000;

const MAX_ATTACHMENTS: usize = 8;

const MAX_UPLOAD_CHUNK_B64: usize = 680_000;

fn valid_upload_id(id: &str) -> bool {
    (8..=64).contains(&id.len()) && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

fn valid_file_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\', '\0'])
}
const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(10);

const WS_MAX_MESSAGE_BYTES: usize = 2 << 20;

const MAX_CONNECTIONS: usize = 256;

const COOKIE_MAX_AGE_SECS: u64 = 400 * 24 * 60 * 60;

impl ConnectInner {
    fn rpc(&self) -> Option<Arc<dyn RpcService>> {
        self.rpc.lock().unwrap().clone()
    }

    async fn forward(&self, method: &str, params: Value) -> Result<RpcReply, RpcError> {
        let rpc = self
            .rpc()
            .ok_or_else(|| RpcError::Failed("engine is unavailable".into()))?;
        rpc.handle(method, params).await
    }

    fn chat_running(&self, chat_id: &str) -> bool {
        let mut rx = self.sessions_watch.lock().unwrap();
        rx.borrow_and_update().iter().any(|s| {
            s.chat_id == chat_id
                && matches!(
                    s.status,
                    SessionStatus::Working | SessionStatus::AwaitingInput
                )
        })
    }

    fn local_chat(&self, chat_id: &str) -> Result<Chat, RpcError> {
        let chat = self
            .workspace
            .chat(chat_id)
            .map_err(|e| RpcError::Failed(e.to_string()))?
            .ok_or_else(|| RpcError::Failed("chat not found".into()))?;
        if chat.archived {
            return Err(RpcError::Failed("chat is archived".into()));
        }
        if chat.device_id != self.device_id {
            return Err(RpcError::Failed(
                "this chat runs on another computer".into(),
            ));
        }
        Ok(chat)
    }

    fn enabled_harness(&self, raw: &str) -> Result<HarnessId, RpcError> {
        let parsed: HarnessId = serde_json::from_value(Value::String(raw.to_string()))
            .map_err(|_| RpcError::BadParams(format!("unknown harness: {raw}")))?;
        if !self
            .registry
            .descriptors()
            .iter()
            .any(|d| d.id == parsed && descriptor_enabled(d))
        {
            return Err(RpcError::BadParams(format!(
                "{raw} is not enabled on this device"
            )));
        }
        Ok(parsed)
    }

    async fn fetch_models(&self, harness: HarnessId) -> Vec<Model> {
        match self
            .forward(
                methods::LIST_MODELS,
                json!({ "harness": harness, "force": false }),
            )
            .await
        {
            Ok(RpcReply::Value(v)) => serde_json::from_value(v).unwrap_or_default(),
            _ => Vec::new(),
        }
    }

    pub(crate) async fn web_bootstrap(&self) -> serde_json::Value {
        let config = self.default_chat_config().await.ok();
        let harnesses = match self.forward(methods::LIST_HARNESSES, json!({})).await {
            Ok(RpcReply::Value(value)) => value,
            _ => json!([]),
        };
        let models = match config.as_ref() {
            Some(config) => match self
                .forward(
                    methods::LIST_MODELS,
                    json!({ "harness": config.harness, "force": false }),
                )
                .await
            {
                Ok(RpcReply::Value(value)) => value,
                _ => json!([]),
            },
            None => json!([]),
        };

        let chats = self.workspace.read_chats().unwrap_or_default();
        let spaces = self.workspace.read_spaces().unwrap_or_default();

        let ui_font_size = self.ui_font_size();
        json!({
            "config": config,
            "harnesses": harnesses,
            "models": models,
            "chats": chats,
            "spaces": spaces,
            "uiFontSize": ui_font_size,
        })
    }
    async fn default_chat_config(&self) -> Result<ChatConfig, RpcError> {
        let descriptors = self.registry.descriptors();
        let eligible: Vec<&HarnessDescriptor> = descriptors
            .iter()
            .filter(|d| descriptor_enabled(d) && d.id != HarnessId::Mock)
            .collect();
        let title_harness = self.registry.title_settings().harness;
        let picked_id = eligible
            .iter()
            .find(|d| Some(d.id) == title_harness)
            .map(|d| d.id)
            .or_else(|| eligible.first().map(|d| d.id))
            .or_else(|| {
                descriptors
                    .iter()
                    .find(|d| d.installed && d.id != HarnessId::Mock)
                    .map(|d| d.id)
            })
            .or_else(|| descriptors.iter().find(|d| d.installed).map(|d| d.id))
            .or_else(|| descriptors.first().map(|d| d.id))
            .ok_or_else(|| RpcError::Failed("no agent is available yet".into()))?;
        let picked = descriptors
            .iter()
            .find(|d| d.id == picked_id)
            .expect("picked id came from descriptors");
        let models = self.fetch_models(picked.id).await;
        let model = models.first();
        let ladder: &[ReasoningLevel] = match model {
            Some(m) if !m.reasoning_levels.is_empty() => &m.reasoning_levels,
            _ => &picked.reasoning_levels,
        };
        Ok(ChatConfig {
            harness: picked.id,
            model: model.map(|m| m.id.clone()),
            reasoning: default_reasoning(ladder),
            model_options: options_defaults(model),
            sandbox: SandboxLevel::WorkspaceWrite,
            access: resolve_access(&picked.access_modes),
            plan: false,
        })
    }

    async fn send_message(&self, params: Value) -> Result<RpcReply, RpcError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct P {
            chat_id: String,
            text: String,

            #[serde(default)]
            attachments: Vec<Attachment>,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Attachment {
            upload_id: String,
            file_name: String,
        }
        let p: P = parse_params(params)?;
        let text = p.text.trim();
        if p.chat_id.is_empty() || text.is_empty() {
            return Err(RpcError::BadParams("empty message".into()));
        }
        if p.text.len() > MAX_MESSAGE_BYTES {
            return Err(RpcError::BadParams("message is too long".into()));
        }
        if p.attachments.len() > MAX_ATTACHMENTS {
            return Err(RpcError::BadParams("too many attachments".into()));
        }
        for attachment in &p.attachments {
            if !valid_upload_id(&attachment.upload_id) {
                return Err(RpcError::BadParams("bad upload id".into()));
            }
            if !valid_file_name(&attachment.file_name) {
                return Err(RpcError::BadParams("bad attachment name".into()));
            }
        }
        let chat = self.local_chat(&p.chat_id)?;
        let config = match &chat.config {
            Some(config) => config.clone(),
            None => self.default_chat_config().await?,
        };

        if !p.attachments.is_empty() {
            let mut content = p.text.trim_end().to_string();
            let mut transfers = Vec::with_capacity(p.attachments.len());
            for attachment in &p.attachments {
                content.push_str(&format!(
                    "\n- {}",
                    crate::uploads::pending_ref(&attachment.upload_id, &attachment.file_name)
                ));
                transfers.push(json!({
                    "uploadId": attachment.upload_id,
                    "fileName": attachment.file_name,
                }));
            }
            let payload = SessionCommandPayload::Run {
                request: build_run_request(&chat, &config, &content),
                message_id: uuid::Uuid::new_v4().to_string(),
            };
            let command = serde_json::to_value(&payload)
                .map_err(|e| RpcError::Failed(format!("serialize command: {e}")))?;
            return match self
                .forward(
                    methods::QUEUE_COMMAND,
                    json!({ "chatId": chat.id, "command": command, "transfers": transfers }),
                )
                .await?
            {
                RpcReply::Value(v) => {
                    let id = v.get("commandId").cloned().unwrap_or(Value::Null);
                    RpcReply::value(&json!({ "queued": true, "id": id }))
                }
                RpcReply::Stream(_) => RpcReply::value(&json!({ "queued": true })),
            };
        }
        if self.chat_running(&chat.id) {
            return match self
                .forward(
                    methods::QUEUE_MESSAGE,
                    json!({
                        "chatId": chat.id,
                        "text": text,
                        "attachments": [],
                        "holdForTurnEnd": false,
                    }),
                )
                .await?
            {
                RpcReply::Value(v) => {
                    let id = v.get("id").cloned().unwrap_or(Value::Null);
                    RpcReply::value(&json!({ "queued": true, "id": id }))
                }
                RpcReply::Stream(_) => RpcReply::value(&json!({ "queued": true })),
            };
        }
        let payload = SessionCommandPayload::Run {
            request: build_run_request(&chat, &config, text),
            message_id: uuid::Uuid::new_v4().to_string(),
        };
        let command = serde_json::to_value(&payload)
            .map_err(|e| RpcError::Failed(format!("serialize command: {e}")))?;
        match self
            .forward(
                methods::QUEUE_COMMAND,
                json!({ "chatId": chat.id, "command": command, "transfers": [] }),
            )
            .await?
        {
            RpcReply::Value(v) => {
                let id = v.get("commandId").cloned().unwrap_or(Value::Null);
                RpcReply::value(&json!({ "queued": false, "id": id }))
            }
            RpcReply::Stream(_) => RpcReply::value(&json!({ "queued": false })),
        }
    }

    async fn interrupt(&self, params: Value) -> Result<RpcReply, RpcError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct P {
            chat_id: String,
        }
        let p: P = parse_params(params)?;
        let chat = self.local_chat(&p.chat_id)?;
        let command = serde_json::to_value(SessionCommandPayload::Interrupt {})
            .map_err(|e| RpcError::Failed(format!("serialize command: {e}")))?;
        match self
            .forward(
                methods::QUEUE_COMMAND,
                json!({ "chatId": chat.id, "command": command, "transfers": [] }),
            )
            .await?
        {
            RpcReply::Value(v) => Ok(RpcReply::Value(v)),
            RpcReply::Stream(s) => Ok(RpcReply::Stream(s)),
        }
    }

    async fn mark_seen(&self, params: Value) -> Result<RpcReply, RpcError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct P {
            chat_id: String,
        }
        let p: P = parse_params(params)?;
        let chat = self.local_chat(&p.chat_id)?;
        match self
            .forward(
                methods::MUTATE,
                json!({ "op": "markChatSeen", "chatId": chat.id }),
            )
            .await?
        {
            RpcReply::Value(v) => Ok(RpcReply::Value(v)),
            RpcReply::Stream(s) => Ok(RpcReply::Stream(s)),
        }
    }

    async fn create_chat(&self, params: Value) -> Result<RpcReply, RpcError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct P {
            #[serde(default)]
            harness: Option<String>,
            #[serde(default)]
            model: Option<String>,
            #[serde(default)]
            reasoning: Option<ReasoningLevel>,

            #[serde(default)]
            space_id: Option<String>,

            #[serde(default)]
            branch: Option<String>,
        }
        let p: P = if params.is_null() {
            P {
                harness: None,
                model: None,
                reasoning: None,
                space_id: None,
                branch: None,
            }
        } else {
            parse_params(params)?
        };
        let mut config = self.default_chat_config().await?;
        if let Some(harness) = &p.harness {
            config.harness = self.enabled_harness(harness)?;
            config.model = None;
            config.reasoning = None;
        }
        if p.harness.is_some() || p.model.is_some() {
            let models = self.fetch_models(config.harness).await;
            let chosen = p
                .model
                .clone()
                .filter(|id| models.iter().any(|m| &m.id == id))
                .or_else(|| models.first().map(|m| m.id.clone()));
            if p.model.is_some() && chosen.is_none() {
                return Err(RpcError::BadParams(format!(
                    "unknown model for this harness: {}",
                    p.model.as_deref().unwrap_or_default()
                )));
            }
            config.model = chosen;
            let model = models.iter().find(|m| Some(&m.id) == config.model.as_ref());
            config.model_options = options_defaults(model);
            let ladder = reasoning_ladder(&models, &config, &self.registry);
            config.reasoning = default_reasoning(&ladder);
        }
        if let Some(level) = p.reasoning {
            let models = self.fetch_models(config.harness).await;
            let ladder = reasoning_ladder(&models, &config, &self.registry);
            if !ladder.is_empty() && !ladder.contains(&level) {
                return Err(RpcError::BadParams(
                    "reasoning level is not offered by this model".into(),
                ));
            }
            config.reasoning = Some(level);
        }

        let space = match &p.space_id {
            Some(id) => Some(
                self.workspace
                    .space(id)
                    .map_err(|e| RpcError::Failed(e.to_string()))?
                    .ok_or_else(|| RpcError::BadParams("unknown project".into()))?,
            ),
            None => None,
        };

        let branch = match p.branch {
            Some(branch) => {
                let space = space
                    .as_ref()
                    .ok_or_else(|| RpcError::BadParams("pick a project before a branch".into()))?;
                let listed = self
                    .forward(
                        methods::LIST_BRANCHES,
                        json!({ "repoPath": space.path.clone() }),
                    )
                    .await?;
                let branches: Vec<String> = match listed {
                    RpcReply::Value(value) => serde_json::from_value(value).unwrap_or_default(),
                    RpcReply::Stream(_) => Vec::new(),
                };
                if !branches.contains(&branch) {
                    return Err(RpcError::BadParams("unknown branch".into()));
                }
                Some(branch)
            }
            None => None,
        };
        let chat_id = uuid::Uuid::new_v4().to_string();
        let mut create = json!({
            "op": "createChat",
            "chatId": chat_id,
            "deviceId": self.device_id,
            "config": config,
        });
        if let Some(space) = &space {
            create["spaceId"] = json!(space.id);
        }
        if let Some(branch) = branch {
            create["branch"] = json!(branch);
        }
        match self.forward(methods::MUTATE, create).await? {
            RpcReply::Value(_) => RpcReply::value(&json!({ "chatId": chat_id })),
            RpcReply::Stream(_) => Err(RpcError::Failed(
                "unexpected streaming reply for createChat".into(),
            )),
        }
    }

    async fn set_chat_model(&self, params: Value) -> Result<RpcReply, RpcError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct P {
            chat_id: String,
            #[serde(default)]
            harness: Option<String>,
            #[serde(default)]
            model: Option<String>,
            #[serde(default)]
            reasoning: Option<ReasoningLevel>,
        }
        let p: P = parse_params(params)?;
        let chat = self.local_chat(&p.chat_id)?;
        let mut config = match &chat.config {
            Some(config) => config.clone(),
            None => self.default_chat_config().await?,
        };
        let harness_changed = match &p.harness {
            Some(h) => {
                let parsed = self.enabled_harness(h)?;
                let changed = parsed != config.harness;
                config.harness = parsed;
                changed
            }
            None => false,
        };
        let models = self.fetch_models(config.harness).await;
        let model_changed = p.model.is_some() && p.model != config.model;
        if harness_changed || model_changed {
            let chosen = p
                .model
                .clone()
                .filter(|id| models.iter().any(|m| &m.id == id))
                .or_else(|| {
                    if p.model.is_some() {
                        None
                    } else {
                        models.first().map(|m| m.id.clone())
                    }
                });
            if p.model.is_some() && chosen.is_none() {
                return Err(RpcError::BadParams(format!(
                    "unknown model for this harness: {}",
                    p.model.as_deref().unwrap_or_default()
                )));
            }
            config.model = chosen;
            let model_obj = models.iter().find(|m| Some(&m.id) == config.model.as_ref());
            config.model_options = options_defaults(model_obj);
            let ladder = reasoning_ladder(&models, &config, &self.registry);
            if !ladder.is_empty()
                && matches!(config.reasoning, Some(level) if !ladder.contains(&level))
            {
                config.reasoning = default_reasoning(&ladder);
            }
        }
        if let Some(level) = p.reasoning {
            let ladder = reasoning_ladder(&models, &config, &self.registry);
            if !ladder.is_empty() && !ladder.contains(&level) {
                return Err(RpcError::BadParams(
                    "reasoning level is not offered by this model".into(),
                ));
            }
            config.reasoning = Some(level);
        }
        match self
            .forward(
                methods::MUTATE,
                json!({ "op": "setChatConfig", "chatId": chat.id, "config": config }),
            )
            .await?
        {
            RpcReply::Value(_) => RpcReply::value(&json!({ "config": config })),
            RpcReply::Stream(_) => Err(RpcError::Failed(
                "unexpected streaming reply for setChatConfig".into(),
            )),
        }
    }
}

fn build_run_request(chat: &Chat, config: &ChatConfig, text: &str) -> RunRequest {
    RunRequest {
        prompt: text.to_string(),
        harness: Some(config.harness),
        model: config.model.clone(),
        reasoning: config.reasoning,
        model_options: config.model_options.clone(),
        cwd: chat
            .cwd
            .clone()
            .filter(|c| !c.is_empty())
            .unwrap_or_else(|| "~".to_string()),
        sandbox: config.sandbox,
        auto_approve: false,
        access: config.access,
        plan: config.plan,
        resume: None,
        attachments: Vec::new(),
        worktree: None,
        mcp: None,
        env: Default::default(),
    }
}

fn default_reasoning(ladder: &[ReasoningLevel]) -> Option<ReasoningLevel> {
    if ladder.contains(&ReasoningLevel::High) {
        return Some(ReasoningLevel::High);
    }
    if ladder.contains(&ReasoningLevel::Medium) {
        return Some(ReasoningLevel::Medium);
    }
    ladder.first().copied()
}

fn resolve_access(offered: &[AccessMode]) -> AccessMode {
    if offered.is_empty() || offered.contains(&AccessMode::FullAccess) {
        return AccessMode::FullAccess;
    }
    *offered.last().unwrap()
}

fn options_defaults(model: Option<&Model>) -> JsonMap<String, Value> {
    let mut out = JsonMap::new();
    if let Some(m) = model {
        for option in &m.options {
            out.insert(
                option.id.clone(),
                Value::String(option.default_choice.clone()),
            );
        }
    }
    out
}

fn reasoning_ladder(
    models: &[Model],
    config: &ChatConfig,
    registry: &HarnessRegistry,
) -> Vec<ReasoningLevel> {
    if let Some(m) = models.iter().find(|m| Some(&m.id) == config.model.as_ref())
        && !m.reasoning_levels.is_empty()
    {
        return m.reasoning_levels.clone();
    }
    registry
        .descriptors()
        .iter()
        .find(|d| d.id == config.harness)
        .map(|d| d.reasoning_levels.clone())
        .unwrap_or_default()
}

enum BridgeRoute {
    Forward {
        method: &'static str,
        params: Value,
    },

    ForwardChat {
        method: &'static str,
        chat_id: String,
        params: Value,
    },

    ListBranches {
        space_id: String,
    },
    SendMessage,
    Interrupt,
    CreateChat,
    SetChatModel,
    MarkSeen,
    ReportLatency,
    ComposerDefaults,
}

fn route_bridge_method(method: &str, params: &Value) -> Result<BridgeRoute, RpcError> {
    fn req_str(params: &Value, key: &str) -> Result<String, RpcError> {
        params
            .get(key)
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .ok_or_else(|| RpcError::BadParams(format!("missing {key}")))
    }
    match method {
        methods::WATCH_CHATS => Ok(BridgeRoute::Forward {
            method: methods::WATCH_CHATS,
            params: json!({}),
        }),
        methods::WATCH_SPACES => Ok(BridgeRoute::Forward {
            method: methods::WATCH_SPACES,
            params: json!({}),
        }),
        methods::WATCH_SESSIONS => Ok(BridgeRoute::Forward {
            method: methods::WATCH_SESSIONS,
            params: json!({}),
        }),
        methods::WATCH_DOC_MESSAGES => {
            let chat_id = req_str(params, "chatId")?;
            Ok(BridgeRoute::ForwardChat {
                method: methods::WATCH_DOC_MESSAGES,
                params: json!({ "chatId": chat_id.clone() }),
                chat_id,
            })
        }
        methods::WATCH_QUEUE => {
            let chat_id = req_str(params, "chatId")?;
            Ok(BridgeRoute::ForwardChat {
                method: methods::WATCH_QUEUE,
                params: json!({ "chatId": chat_id.clone() }),
                chat_id,
            })
        }
        methods::LIST_HARNESSES => Ok(BridgeRoute::Forward {
            method: methods::LIST_HARNESSES,
            params: json!({}),
        }),
        methods::ENGINE_INFO => Ok(BridgeRoute::Forward {
            method: methods::ENGINE_INFO,
            params: json!({}),
        }),
        methods::LIST_MODELS => {
            let harness = params
                .get("harness")
                .cloned()
                .ok_or_else(|| RpcError::BadParams("missing harness".into()))?;
            Ok(BridgeRoute::Forward {
                method: methods::LIST_MODELS,
                params: json!({ "harness": harness, "force": false }),
            })
        }
        methods::LIST_BRANCHES => Ok(BridgeRoute::ListBranches {
            space_id: req_str(params, "spaceId")?,
        }),
        methods::READ_CHAT_IMAGE_CHUNK => {
            let chat_id = req_str(params, "chatId")?;
            let path = req_str(params, "path")?;
            let offset = params.get("offset").and_then(|v| v.as_u64()).unwrap_or(0);
            Ok(BridgeRoute::ForwardChat {
                method: methods::READ_CHAT_IMAGE_CHUNK,
                chat_id: chat_id.clone(),
                params: json!({ "chatId": chat_id, "path": path, "offset": offset }),
            })
        }
        methods::UPLOAD_CHUNK => {
            let upload_id = req_str(params, "uploadId")?;
            if !valid_upload_id(&upload_id) {
                return Err(RpcError::BadParams("bad upload id".into()));
            }
            let data = params
                .get("data")
                .and_then(Value::as_str)
                .ok_or_else(|| RpcError::BadParams("missing data".into()))?;
            if data.len() > MAX_UPLOAD_CHUNK_B64 {
                return Err(RpcError::BadParams("attachment chunk is too large".into()));
            }
            let seq = match params.get("seq") {
                Some(seq) if !seq.is_null() => Some(
                    seq.as_u64()
                        .ok_or_else(|| RpcError::BadParams("bad chunk index".into()))?,
                ),
                _ => None,
            };
            Ok(BridgeRoute::Forward {
                method: methods::UPLOAD_CHUNK,
                params: json!({ "uploadId": upload_id, "data": data, "seq": seq }),
            })
        }
        "SendMessage" => Ok(BridgeRoute::SendMessage),
        "Interrupt" => Ok(BridgeRoute::Interrupt),
        "CreateChat" => Ok(BridgeRoute::CreateChat),
        "SetChatModel" => Ok(BridgeRoute::SetChatModel),
        "MarkSeen" => Ok(BridgeRoute::MarkSeen),
        "ReportLatency" => Ok(BridgeRoute::ReportLatency),

        "ComposerDefaults" => Ok(BridgeRoute::ComposerDefaults),
        other => Err(RpcError::UnknownMethod(format!(
            "{other} is not available over Connect"
        ))),
    }
}

struct BridgeService {
    inner: Arc<ConnectInner>,
}

#[async_trait]
impl RpcService for BridgeService {
    async fn handle(&self, method: &str, params: Value) -> Result<RpcReply, RpcError> {
        match route_bridge_method(method, &params)? {
            BridgeRoute::Forward { method, params } => {
                if method == methods::LIST_MODELS {
                    let harness = params
                        .get("harness")
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| RpcError::BadParams("missing harness".into()))?;
                    self.inner.enabled_harness(harness)?;
                }
                self.inner.forward(method, params).await
            }
            BridgeRoute::ForwardChat {
                method,
                chat_id,
                params,
            } => {
                let chat = self.inner.local_chat(&chat_id)?;
                let mut params = params;
                if let Some(object) = params.as_object_mut() {
                    object.insert("chatId".into(), Value::String(chat.id));
                }
                self.inner.forward(method, params).await
            }
            BridgeRoute::ListBranches { space_id } => {
                let space = self
                    .inner
                    .workspace
                    .space(&space_id)
                    .map_err(|e| RpcError::Failed(e.to_string()))?
                    .ok_or_else(|| RpcError::BadParams("unknown project".into()))?;
                self.inner
                    .forward(
                        methods::LIST_BRANCHES,
                        json!({ "repoPath": space.path.clone() }),
                    )
                    .await
            }
            BridgeRoute::SendMessage => self.inner.send_message(params).await,
            BridgeRoute::Interrupt => self.inner.interrupt(params).await,
            BridgeRoute::CreateChat => self.inner.create_chat(params).await,
            BridgeRoute::SetChatModel => self.inner.set_chat_model(params).await,
            BridgeRoute::MarkSeen => self.inner.mark_seen(params).await,
            BridgeRoute::ReportLatency => {
                if let Some(ms) = params.get("ms").and_then(|v| v.as_u64()) {
                    self.inner.traffic.report_ping(ms.min(60_000) as u32);
                }
                RpcReply::value(&json!({}))
            }
            BridgeRoute::ComposerDefaults => {
                let config = self.inner.default_chat_config().await?;
                RpcReply::value(&config)
            }
        }
    }
}

pub(crate) async fn accept_loop(
    listener: TcpListener,
    svc: ConnectService,
    cancel: CancellationToken,
) {
    let slots = Arc::new(tokio::sync::Semaphore::new(MAX_CONNECTIONS));
    loop {
        tokio::select! {
            _ = cancel.cancelled() => break,
            accepted = listener.accept() => match accepted {
                Ok((stream, peer)) => {

                    let Ok(slot) = slots.clone().try_acquire_owned() else {
                        drop(stream);
                        continue;
                    };
                    let svc = svc.clone();
                    let token = cancel.clone();
                    tokio::spawn(async move {
                        let _slot = slot;
                        handle_connection(stream, peer, svc, token).await;
                    });
                }
                Err(err) => {
                    tracing::warn!(error = %err, "bridge: accept failed");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            },
        }
    }
}

fn reason_phrase(status: u16) -> &'static str {
    match status {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "Unknown",
    }
}

async fn respond<S>(
    stream: &mut S,
    status: u16,
    content_type: &str,
    body: &[u8],
    extra_headers: &[String],
) where
    S: AsyncWrite + Unpin,
{
    let mut head = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n\
         Cache-Control: no-cache\r\nContent-Security-Policy: {CSP}\r\n\
         X-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\n\
         Referrer-Policy: no-referrer\r\nPermissions-Policy: camera=(), microphone=(), geolocation=()\r\n\
         Cross-Origin-Opener-Policy: same-origin\r\nConnection: close\r\n",
        reason_phrase(status),
        body.len()
    );
    for header in extra_headers {
        head.push_str(header);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(body).await;
    let _ = stream.flush().await;
}

async fn respond_json<S>(stream: &mut S, status: u16, body: &Value)
where
    S: AsyncWrite + Unpin,
{
    let bytes = serde_json::to_vec(body).unwrap_or_default();
    respond(stream, status, "application/json", &bytes, &[]).await;
}

struct RequestHead {
    method: String,
    path: String,
    query: String,
    headers: HashMap<String, String>,
}

fn parse_head(text: &str) -> Option<RequestHead> {
    let mut lines = text.split("\r\n");
    let first = lines.next()?;
    let mut parts = first.split_whitespace();
    let method = parts.next()?.to_string();
    let target = parts.next()?;
    let (path, query) = match target.split_once('?') {
        Some((path, query)) => (path.to_string(), query.to_string()),
        None => (target.to_string(), String::new()),
    };
    let mut headers = HashMap::new();
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    Some(RequestHead {
        method,
        path,
        query,
        headers,
    })
}

fn query_param(query: &str, key: &str) -> Option<String> {
    query.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        (k == key).then(|| v.to_string())
    })
}

fn session_cookie(headers: &HashMap<String, String>) -> Option<String> {
    let cookie = headers.get("cookie")?;
    for part in cookie.split(';') {
        let part = part.trim();
        if let Some(v) = part.strip_prefix("space_connect=") {
            return Some(v.to_string());
        }
    }
    None
}

fn origin_ok(headers: &HashMap<String, String>) -> bool {
    let Some(origin) = headers.get("origin") else {
        return true;
    };
    let Some(host) = headers.get("host") else {
        return false;
    };
    let origin_host = origin
        .strip_prefix("http://")
        .or_else(|| origin.strip_prefix("https://"))
        .unwrap_or(origin);

    origin_host.eq_ignore_ascii_case(host.as_str())
}

fn is_known_path(path: &str) -> bool {
    matches!(
        path,
        "/" | "/index.html"
            | "/theme.css"
            | "/sidebar.css"
            | "/api/info"
            | "/api/session"
            | "/pair"
            | "/pair/status"
            | "/unpair"
            | "/ws"
    ) || web::is_asset_path(path)
}

fn header_end(data: &[u8]) -> Option<usize> {
    data.windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|p| p + 4)
}

async fn read_head<S>(reader: &mut BufReader<S>) -> Option<String>
where
    S: AsyncRead + Unpin,
{
    let mut buf: Vec<u8> = Vec::new();
    loop {
        let chunk = reader.fill_buf().await.ok()?;
        if chunk.is_empty() {
            return None;
        }

        let scan_from = buf.len().saturating_sub(3);
        let mut combined = buf.clone();
        combined.extend_from_slice(chunk);
        let end = header_end(&combined[scan_from.min(combined.len())..]).map(|p| p + scan_from);
        match end {
            Some(end) => {
                if end > MAX_HEADER_BYTES {
                    return None;
                }
                let take = end.min(combined.len());
                let already = buf.len();
                if take > already {
                    buf.extend_from_slice(&chunk[..take - already]);
                    reader.consume(take - already);
                }
                return String::from_utf8(buf).ok();
            }
            None => {
                let n = chunk.len();
                buf.extend_from_slice(chunk);
                reader.consume(n);
                if buf.len() > MAX_HEADER_BYTES {
                    return None;
                }
            }
        }
    }
}

async fn handle_connection(
    stream: TcpStream,
    peer: SocketAddr,
    svc: ConnectService,
    cancel: CancellationToken,
) {
    let _ = stream.set_nodelay(true);
    let mut reader = BufReader::new(stream);
    let head_text = match tokio::time::timeout(HEADER_READ_TIMEOUT, read_head(&mut reader)).await {
        Ok(Some(text)) => text,
        _ => return,
    };
    let Some(req) = parse_head(&head_text) else {
        respond_json(&mut reader, 400, &json!({ "error": "bad request" })).await;
        return;
    };
    let ip = peer.ip();
    let method = req.method.as_str();
    let path = req.path.as_str();

    match (method, path) {
        ("GET", "/") | ("GET", "/index.html") => {
            let paired = match session_cookie(&req.headers) {
                Some(id) => svc.inner.valid_session(&id).await,
                None => false,
            };
            let bootstrap = serde_json::to_string(&svc.inner.web_bootstrap().await)
                .unwrap_or_else(|_| "null".into())
                .replace('<', "\\u003c");
            let html = web::page_html(&svc.inner.computer_name(), paired, &bootstrap).await;
            respond(
                &mut reader,
                200,
                "text/html; charset=utf-8",
                html.as_bytes(),
                &[],
            )
            .await
        }

        ("GET", "/theme.css") => {
            let accent = svc.inner.accent_color();
            let css = web::accent_stylesheet(accent.as_deref(), svc.inner.ui_font_size());
            respond(
                &mut reader,
                200,
                "text/css; charset=utf-8",
                css.as_bytes(),
                &[],
            )
            .await
        }

        ("GET", "/sidebar.css") => {
            let width = req
                .headers
                .get("cookie")
                .and_then(|cookie| {
                    cookie.split(';').find_map(|part| {
                        part.trim()
                            .strip_prefix("space_sidebar_width=")
                            .and_then(|value| value.parse::<f32>().ok())
                    })
                })
                .map(|width| width.clamp(242.0, 400.0));
            let css = match width {
                Some(width) => format!(":root {{ --sidebar-width: {width}px; }}\n"),
                None => String::new(),
            };
            respond(
                &mut reader,
                200,
                "text/css; charset=utf-8",
                css.as_bytes(),
                &[],
            )
            .await
        }

        ("GET", "/api/info") => {
            let (host, port) = svc.inner.advertised_host_port();
            respond_json(
                &mut reader,
                200,
                &json!({
                    "computerName": svc.inner.computer_name(),
                    "deviceName": svc.inner.device_name.clone(),
                    "host": host,
                    "port": port,
                }),
            )
            .await;
        }
        ("GET", "/api/session") => {
            let session = session_cookie(&req.headers);
            let paired = match &session {
                Some(id) => svc.inner.valid_session(id).await,
                None => false,
            };
            if paired {
                let cookie = format!(
                    "Set-Cookie: space_connect={}; HttpOnly; Path=/; Max-Age={COOKIE_MAX_AGE_SECS}; SameSite=Lax",
                    session.unwrap_or_default()
                );
                let body = serde_json::to_vec(&json!({ "paired": true })).unwrap_or_default();
                respond(&mut reader, 200, "application/json", &body, &[cookie]).await;
            } else {
                respond_json(&mut reader, 200, &json!({ "paired": false })).await;
            }
        }
        ("POST", "/pair") => handle_pair(&mut reader, &req, ip, &svc).await,
        ("GET", "/pair/status") => handle_pair_status(&mut reader, &req, &svc).await,
        ("POST", "/unpair") => {
            if let Some(id) = session_cookie(&req.headers) {
                let _ = svc.remove_device(&id).await;
            }
            let clear =
                "Set-Cookie: space_connect=; HttpOnly; Path=/; Max-Age=0; SameSite=Lax".to_string();
            respond(
                &mut reader,
                200,
                "application/json",
                b"{\"ok\":true}",
                &[clear],
            )
            .await;
        }
        ("GET", "/ws") => {
            handle_ws(reader, head_text.clone().into_bytes(), &req, &svc, cancel).await
        }

        ("GET", path) if web::is_asset_path(path) => match web::asset_bytes(path).await {
            Some((bytes, mime)) => respond(&mut reader, 200, mime, &bytes, &[]).await,
            None => respond_json(&mut reader, 404, &json!({ "error": "not found" })).await,
        },
        _ if is_known_path(path) => {
            respond_json(&mut reader, 405, &json!({ "error": "method not allowed" })).await
        }
        _ => respond_json(&mut reader, 404, &json!({ "error": "not found" })).await,
    }
}

async fn handle_pair<S>(stream: &mut S, req: &RequestHead, ip: IpAddr, svc: &ConnectService)
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let len: usize = req
        .headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    if len > 0 && len <= MAX_HEADER_BYTES {
        let mut body = vec![0u8; len];
        let _ = tokio::time::timeout(Duration::from_secs(5), stream.read_exact(&mut body)).await;
    }
    let ua = req
        .headers
        .get("user-agent")
        .map(|s| s.as_str())
        .unwrap_or("");
    match svc.inner.create_pair_request(ip, ua).await {
        Ok(request_id) => {
            respond_json(stream, 202, &json!({ "requestId": request_id })).await;
        }
        Err(PairError::Locked(retry_after)) => {
            respond_json(
                stream,
                429,
                &json!({ "error": "too many attempts", "retryAfter": retry_after }),
            )
            .await;
        }
        Err(PairError::Busy) => {
            respond_json(
                stream,
                503,
                &json!({ "error": "too many waiting requests; decide them first" }),
            )
            .await;
        }
        Err(PairError::Unavailable) => {
            respond_json(
                stream,
                503,
                &json!({ "error": "this computer cannot generate a secure pairing request" }),
            )
            .await;
        }
    }
}

async fn handle_pair_status<S>(stream: &mut S, req: &RequestHead, svc: &ConnectService)
where
    S: AsyncWrite + Unpin,
{
    let Some(request_id) = query_param(&req.query, "id") else {
        respond_json(stream, 400, &json!({ "error": "missing id" })).await;
        return;
    };
    let status = svc.inner.poll_pair_status(&request_id).await;
    match status {
        PairStatus::Unknown => respond_json(stream, 404, &json!({ "status": "unknown" })).await,
        PairStatus::Pending => respond_json(stream, 200, &json!({ "status": "pending" })).await,
        PairStatus::Denied => respond_json(stream, 403, &json!({ "status": "denied" })).await,
        PairStatus::Allowed(session) => {
            let cookie = format!(
                "Set-Cookie: space_connect={session}; HttpOnly; Path=/; Max-Age={COOKIE_MAX_AGE_SECS}; SameSite=Lax"
            );
            let body = serde_json::to_vec(&json!({ "status": "allowed" })).unwrap_or_default();
            respond(stream, 200, "application/json", &body, &[cookie]).await;
        }
    }
}

struct ReplayReader<S> {
    prefix: std::io::Cursor<Vec<u8>>,
    inner: BufReader<S>,
}

impl<S: AsyncRead + Unpin> AsyncRead for ReplayReader<S> {
    fn poll_read(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        let this = self.get_mut();
        if (this.prefix.position() as usize) < this.prefix.get_ref().len() {
            return std::pin::Pin::new(&mut this.prefix).poll_read(cx, buf);
        }
        std::pin::Pin::new(&mut this.inner).poll_read(cx, buf)
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncWrite for ReplayReader<S> {
    fn poll_write(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        std::pin::Pin::new(&mut self.get_mut().inner).poll_write(cx, buf)
    }
    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.get_mut().inner).poll_flush(cx)
    }
    fn poll_shutdown(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.get_mut().inner).poll_shutdown(cx)
    }
}

async fn handle_ws<S>(
    reader: BufReader<S>,
    head_bytes: Vec<u8>,
    req: &RequestHead,
    svc: &ConnectService,
    cancel: CancellationToken,
) where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let Some(session_id) = session_cookie(&req.headers) else {
        let mut reader = reader;
        respond_json(&mut reader, 401, &json!({ "error": "pairing required" })).await;
        return;
    };
    if !svc.inner.valid_session(&session_id).await {
        let mut reader = reader;
        respond_json(&mut reader, 401, &json!({ "error": "pairing required" })).await;
        return;
    }
    if !origin_ok(&req.headers) {
        let mut reader = reader;
        respond_json(&mut reader, 403, &json!({ "error": "origin not allowed" })).await;
        return;
    }
    let stream = ReplayReader {
        prefix: std::io::Cursor::new(head_bytes),
        inner: reader,
    };
    let ws = match tokio_tungstenite::accept_async_with_config(
        stream,
        Some(space_rpc::ws_config_with_limit(WS_MAX_MESSAGE_BYTES)),
    )
    .await
    {
        Ok(ws) => ws,
        Err(err) => {
            tracing::debug!(error = %err, "bridge: websocket handshake failed");
            return;
        }
    };
    let (kick_tx, kick_rx) = oneshot::channel::<()>();
    svc.inner.register_conn(&session_id, kick_tx).await;
    let (out_tx, out_rx) = mpsc::channel::<String>(256);
    let (in_tx, in_rx) = mpsc::channel::<String>(256);
    let (pump_out_tx, pump_out_rx) = mpsc::channel::<String>(256);
    let (pump_in_tx, pump_in_rx) = mpsc::channel::<String>(256);

    let traffic = svc.inner.traffic.clone();
    let down = tokio::spawn(async move {
        let mut rx = out_rx;
        while let Some(frame) = rx.recv().await {
            traffic.add_down(frame.len() as u64);
            if pump_out_tx.send(frame).await.is_err() {
                break;
            }
        }
    });
    let traffic = svc.inner.traffic.clone();
    let up = tokio::spawn(async move {
        let mut rx = pump_in_rx;
        while let Some(frame) = rx.recv().await {
            traffic.add_up(frame.len() as u64);
            if in_tx.send(frame).await.is_err() {
                break;
            }
        }
    });
    let pump = tokio::spawn(space_rpc::ws_pump(ws, pump_out_rx, pump_in_tx));
    let bridge: Arc<dyn RpcService> = Arc::new(BridgeService {
        inner: svc.inner.clone(),
    });
    let mut serve = tokio::spawn(serve_connection(bridge, out_tx, in_rx));
    let mut kick_rx = kick_rx;
    tokio::select! {
        _ = &mut kick_rx => {}
        _ = &mut serve => {}
        _ = cancel.cancelled() => {}
    }
    serve.abort();
    pump.abort();
    down.abort();
    up.abort();
    svc.inner.unregister_conn(&session_id).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_request_stamps_chat_config_never_browser_fields() {
        let chat = Chat {
            id: "c1".into(),
            device_id: "dev1".into(),
            title: None,
            archived: false,
            cwd: Some("/repo".into()),
            branch: None,
            checkout_id: None,
            source_context: None,
            config: None,
            last_message_preview: None,
            last_message_at: None,
            created_at: chrono::Utc::now(),
            harness_session_id: None,
            harness_session_cwd: None,
            harness_session_harness: None,
            room_gen: Some(2),
            space_id: None,
            last_seen_at: None,
            parent_chat_id: None,
        };
        let config = ChatConfig {
            harness: HarnessId::Codex,
            model: Some("gpt-test".into()),
            reasoning: Some(ReasoningLevel::High),
            model_options: JsonMap::new(),
            sandbox: SandboxLevel::WorkspaceWrite,
            access: AccessMode::Supervised,
            plan: true,
        };
        let req = build_run_request(&chat, &config, "hello");
        assert_eq!(req.prompt, "hello");
        assert_eq!(req.cwd, "/repo");
        assert_eq!(req.harness, Some(HarnessId::Codex));
        assert_eq!(req.model.as_deref(), Some("gpt-test"));
        assert_eq!(req.sandbox, SandboxLevel::WorkspaceWrite);
        assert_eq!(req.access, AccessMode::Supervised);
        assert!(req.plan);
        assert!(!req.auto_approve);
        assert!(req.resume.is_none());
        let mut bare = chat.clone();
        bare.cwd = None;
        assert_eq!(build_run_request(&bare, &config, "x").cwd, "~");
    }

    #[test]
    fn default_reasoning_prefers_high_then_medium_then_first() {
        assert_eq!(
            default_reasoning(&[ReasoningLevel::Low, ReasoningLevel::High]),
            Some(ReasoningLevel::High)
        );
        assert_eq!(
            default_reasoning(&[ReasoningLevel::Low, ReasoningLevel::Medium]),
            Some(ReasoningLevel::Medium)
        );
        assert_eq!(
            default_reasoning(&[ReasoningLevel::Minimal]),
            Some(ReasoningLevel::Minimal)
        );
        assert_eq!(default_reasoning(&[]), None);
    }

    #[test]
    fn route_table_forwards_and_denies() {
        for denied in [
            "ListRepos",
            "AddRepo",
            "OpenTerminal",
            "UploadChunk",
            "Mutate",
            "QueueCommand",
            "GetConnectSettings",
            "SetConnectSettings",
            "ApproveConnectRequest",
        ] {
            assert!(
                route_bridge_method(denied, &json!({})).is_err(),
                "{denied} must be denied"
            );
        }
        match route_bridge_method(
            methods::WATCH_DOC_MESSAGES,
            &json!({ "chatId": "c1", "openingTail": true, "evil": 1 }),
        ) {
            Ok(BridgeRoute::ForwardChat {
                method,
                chat_id,
                params,
            }) => {
                assert_eq!(method, methods::WATCH_DOC_MESSAGES);
                assert_eq!(chat_id, "c1");
                assert_eq!(params, json!({ "chatId": "c1" }));
            }
            _ => panic!("expected a chat-scoped forward"),
        }
        assert!(matches!(
            route_bridge_method(methods::WATCH_QUEUE, &json!({ "chatId": "c1" })),
            Ok(BridgeRoute::ForwardChat { .. })
        ));
        assert!(matches!(
            route_bridge_method(
                methods::READ_CHAT_IMAGE_CHUNK,
                &json!({ "chatId": "c1", "path": "a.png" })
            ),
            Ok(BridgeRoute::ForwardChat { .. })
        ));
        assert!(route_bridge_method(methods::WATCH_DOC_MESSAGES, &json!({})).is_err());
        assert!(matches!(
            route_bridge_method("SendMessage", &json!({})),
            Ok(BridgeRoute::SendMessage)
        ));
        assert!(matches!(
            route_bridge_method("ReportLatency", &json!({})),
            Ok(BridgeRoute::ReportLatency)
        ));
    }

    #[test]
    fn header_end_finds_terminator_across_a_split() {
        let first = b"GET / HTTP/1.1\r\nHost: x\r\n";
        let second = b"\r\n";
        let mut combined = first.to_vec();
        combined.extend_from_slice(second);
        assert_eq!(header_end(&combined), Some(combined.len()));
        assert_eq!(header_end(first), None);
    }

    #[test]
    fn origin_check_accepts_only_own_host() {
        let mut headers = HashMap::new();
        headers.insert("host".to_string(), "192.168.1.5:47832".to_string());
        assert!(origin_ok(&headers));
        headers.insert("origin".to_string(), "http://192.168.1.5:47832".to_string());
        assert!(origin_ok(&headers));
        headers.insert("origin".to_string(), "https://evil.example".to_string());
        assert!(!origin_ok(&headers));
    }

    #[test]
    fn cookie_parse_finds_session() {
        let mut headers = HashMap::new();
        headers.insert(
            "cookie".to_string(),
            "other=1; space_connect=abc123; theme=dark".to_string(),
        );
        assert_eq!(session_cookie(&headers).as_deref(), Some("abc123"));
        headers.insert("cookie".to_string(), "other=1".to_string());
        assert_eq!(session_cookie(&headers), None);
    }

    #[test]
    fn ws_config_caps_inbound_messages() {
        let config = space_rpc::ws_config_with_limit(WS_MAX_MESSAGE_BYTES);
        assert_eq!(config.max_message_size, Some(WS_MAX_MESSAGE_BYTES));
        assert_eq!(config.max_frame_size, Some(WS_MAX_MESSAGE_BYTES));
        assert!(WS_MAX_MESSAGE_BYTES < space_rpc::ws_config().max_message_size.unwrap());
    }
}
