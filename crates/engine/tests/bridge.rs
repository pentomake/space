use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures::stream::BoxStream;
use futures::{SinkExt, StreamExt};

use space_engine::{EngineCore, HarnessRegistry};
use space_harness::{Harness, HarnessError, RunControls};
use space_proto::{AgentEvent, HarnessId, Model, ReasoningLevel, RunRequest, SteeringMode};
use space_rpc::RpcService;

const CHAT: &str = "chat-bridge";
const ANDROID_UA: &str =
    "Mozilla/5.0 (Linux; Android 14; SM-S918B Build/UP1A) AppleWebKit Chrome/120 Mobile Safari";

struct ParkedHarness {
    prompts: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl Harness for ParkedHarness {
    fn id(&self) -> HarnessId {
        HarnessId::Codex
    }
    fn display_name(&self) -> &str {
        "Parked"
    }
    fn supports_steering(&self) -> bool {
        false
    }
    fn steering_mode(&self) -> SteeringMode {
        SteeringMode::TurnBoundary
    }
    fn reasoning_levels(&self) -> &[ReasoningLevel] {
        &[
            ReasoningLevel::Low,
            ReasoningLevel::Medium,
            ReasoningLevel::High,
        ]
    }
    async fn models(&self) -> Result<Vec<Model>, HarnessError> {
        Ok(vec![Model {
            id: "mock-1".into(),
            label: "Mock One".into(),
            description: None,
            reasoning_levels: vec![
                ReasoningLevel::Low,
                ReasoningLevel::Medium,
                ReasoningLevel::High,
            ],
            options: Vec::new(),
        }])
    }
    async fn run(
        &self,
        request: RunRequest,
        _controls: RunControls,
    ) -> Result<BoxStream<'static, Result<AgentEvent, HarnessError>>, HarnessError> {
        self.prompts.lock().unwrap().push(request.prompt.clone());
        let started = futures::stream::iter(vec![Ok(AgentEvent::SessionStarted {
            harness: HarnessId::Codex,
            model: "mock-1".into(),
            tools: vec![],
            cwd: request.cwd.clone(),
            session_id: "sess-bridge".into(),
            assistant_message_id: format!("a-{}", request.prompt),
        })]);
        Ok(started.chain(futures::stream::pending()).boxed())
    }
}

fn assemble(prompts: Arc<Mutex<Vec<String>>>) -> EngineCore {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.keep();
    let registry = HarnessRegistry::new();
    registry.register(Arc::new(ParkedHarness { prompts }));
    EngineCore::assemble(&path.join("data"), Arc::new(registry), HarnessId::Codex)
        .expect("engine core assembles")
}

async fn wait_for(mut check: impl FnMut() -> bool, what: &str) {
    for _ in 0..400 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("timed out waiting for {what}");
}

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn ws_connect(port: u16, cookie: Option<&str>) -> Result<Ws, String> {
    let url = format!("ws://127.0.0.1:{port}/ws");
    let request = match cookie {
        Some(cookie) => tokio_tungstenite::tungstenite::client::ClientRequestBuilder::new(
            url.parse::<tokio_tungstenite::tungstenite::http::Uri>()
                .unwrap(),
        )
        .with_header("Cookie", cookie),
        None => tokio_tungstenite::tungstenite::client::ClientRequestBuilder::new(
            url.parse::<tokio_tungstenite::tungstenite::http::Uri>()
                .unwrap(),
        ),
    };
    tokio_tungstenite::connect_async(request)
        .await
        .map(|(ws, _)| ws)
        .map_err(|e| e.to_string())
}

async fn ws_call(
    ws: &mut Ws,
    id: u64,
    method: &str,
    params: serde_json::Value,
) -> serde_json::Value {
    ws.send(tokio_tungstenite::tungstenite::Message::Text(
        serde_json::json!({ "id": id, "method": method, "params": params }).to_string(),
    ))
    .await
    .expect("ws send");
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .expect("ws reply in time")
            .expect("ws stays open")
            .expect("ws frame ok");
        match msg {
            tokio_tungstenite::tungstenite::Message::Text(text) => {
                let frame: serde_json::Value = serde_json::from_str(&text).unwrap();
                if frame["id"].as_u64() == Some(id) {
                    return frame;
                }
            }
            tokio_tungstenite::tungstenite::Message::Close(_) => {
                panic!("socket closed waiting for {method} reply")
            }
            _ => continue,
        }
    }
}

async fn connect_status(rpc: &dyn RpcService) -> serde_json::Value {
    let reply = rpc
        .handle(
            space_rpc::methods::GET_CONNECT_SETTINGS,
            serde_json::json!({}),
        )
        .await
        .expect("status");
    let space_rpc::RpcReply::Value(value) = reply else {
        panic!("status is a value")
    };
    value
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bridge_pairing_approval_allowlist_rename_and_refresh() {
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let core = assemble(prompts.clone());
    let rpc = core.rpc_service();

    rpc.handle(
        space_rpc::methods::MUTATE,
        serde_json::json!({ "op": "createChat", "chatId": CHAT, "deviceId": core.device_id }),
    )
    .await
    .expect("createChat");
    core.workspace
        .rename_chat(CHAT, "Bridge chat")
        .expect("rename");

    let status = core.connect.set_enabled(true).await.expect("enable");
    assert!(status.running, "bridge running: {status:?}");
    let port = status.port.expect("bound port");
    let url = status.url.clone().expect("url while running");
    assert!(url.starts_with("http://"), "plain HTTP: {url}");
    assert!(url.contains(".local:"), "the .local address: {url}");
    assert!((4000..=9999).contains(&port), "4-digit port: {port}");

    let base = format!("http://127.0.0.1:{port}");
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();

    let page = http.get(format!("{base}/")).send().await.unwrap();
    assert_eq!(page.status(), 200);
    assert!(
        page.headers()
            .get("content-security-policy")
            .is_some_and(|v| v.to_str().unwrap().contains("default-src 'self'")),
        "CSP header present"
    );

    let anon = http
        .get(format!("{base}/api/session"))
        .send()
        .await
        .unwrap();
    assert_eq!(
        anon.json::<serde_json::Value>().await.unwrap()["paired"],
        false
    );

    assert!(ws_connect(port, None).await.is_err());

    let requested = http
        .post(format!("{base}/pair"))
        .header("User-Agent", ANDROID_UA)
        .send()
        .await
        .unwrap();
    assert_eq!(requested.status(), 202, "pairing asks the computer first");
    let request_id = requested.json::<serde_json::Value>().await.unwrap()["requestId"]
        .as_str()
        .unwrap()
        .to_string();

    let waiting = connect_status(&*rpc).await;
    assert_eq!(waiting["pending"].as_array().unwrap().len(), 1);
    assert_eq!(waiting["pending"][0]["label"], "SM-S918B");
    assert_eq!(waiting["pending"][0]["kind"], "phone");

    let pending = http
        .get(format!("{base}/pair/status?id={request_id}"))
        .send()
        .await
        .unwrap();
    assert_eq!(pending.status(), 200);
    assert_eq!(
        pending.json::<serde_json::Value>().await.unwrap()["status"],
        "pending"
    );

    rpc.handle(
        space_rpc::methods::APPROVE_CONNECT_REQUEST,
        serde_json::json!({ "requestId": request_id }),
    )
    .await
    .expect("approve");
    let after_approve = connect_status(&*rpc).await;
    assert_eq!(after_approve["devices"].as_array().unwrap().len(), 1);
    assert_eq!(after_approve["pending"].as_array().unwrap().len(), 0);
    assert_eq!(after_approve["devices"][0]["kind"], "phone");
    let session_id = after_approve["devices"][0]["sessionId"]
        .as_str()
        .unwrap()
        .to_string();

    let allowed = http
        .get(format!("{base}/pair/status?id={request_id}"))
        .send()
        .await
        .unwrap();
    assert_eq!(allowed.status(), 200);
    let set_cookie = allowed
        .headers()
        .get("set-cookie")
        .expect("session cookie")
        .to_str()
        .unwrap()
        .to_string();
    assert!(set_cookie.starts_with("space_connect="));
    let cookie = set_cookie.split(';').next().unwrap().to_string();

    rpc.handle(
        space_rpc::methods::SET_CONNECT_DISPLAY_NAME,
        serde_json::json!({ "name": "Space Desktop" }),
    )
    .await
    .expect("display name");
    let info: serde_json::Value = http
        .get(format!("{base}/api/info"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(info["computerName"], "Space Desktop");
    assert!(
        info["host"]
            .as_str()
            .unwrap_or_default()
            .ends_with(".local"),
        "the .local host, never an IP: {info}"
    );
    assert!(!info["deviceName"].as_str().unwrap_or_default().is_empty());

    let mut ws = ws_connect(port, Some(&cookie)).await.expect("paired ws");

    let denied = ws_call(&mut ws, 1, "ListRepos", serde_json::json!({})).await;
    assert!(
        denied["err"]
            .as_str()
            .unwrap_or_default()
            .contains("not available over Connect"),
        "denied frame: {denied}"
    );
    assert!(
        ws_call(
            &mut ws,
            2,
            "Mutate",
            serde_json::json!({ "op": "deleteChat" })
        )
        .await["err"]
            .is_string()
    );

    let chats = ws_call(&mut ws, 3, "WatchChats", serde_json::json!({})).await;
    assert!(
        chats["item"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["id"] == CHAT)
    );

    let sent = ws_call(
        &mut ws,
        4,
        "SendMessage",
        serde_json::json!({ "chatId": CHAT, "text": "hello bridge" }),
    )
    .await;
    assert_eq!(sent["ok"]["queued"], false, "sent frame: {sent}");
    wait_for(
        || prompts.lock().unwrap().iter().any(|p| p == "hello bridge"),
        "the run to reach the harness",
    )
    .await;

    let queued = ws_call(
        &mut ws,
        5,
        "SendMessage",
        serde_json::json!({ "chatId": CHAT, "text": "second message" }),
    )
    .await;
    assert_eq!(queued["ok"]["queued"], true, "queued frame: {queued}");
    let queue = ws_call(
        &mut ws,
        6,
        "WatchQueue",
        serde_json::json!({ "chatId": CHAT }),
    )
    .await;
    assert!(
        queue["item"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|q| q["text"] == "second message")
    );

    let switched = ws_call(
        &mut ws,
        7,
        "SetChatModel",
        serde_json::json!({ "chatId": CHAT, "harness": "codex", "model": "mock-1", "reasoning": "high" }),
    )
    .await;
    assert_eq!(
        switched["ok"]["config"]["model"], "mock-1",
        "switch: {switched}"
    );
    assert_eq!(
        core.workspace
            .chat(CHAT)
            .unwrap()
            .unwrap()
            .config
            .unwrap()
            .model
            .as_deref(),
        Some("mock-1")
    );

    let _ = ws_call(&mut ws, 8, "ReportLatency", serde_json::json!({ "ms": 7 })).await;
    assert_eq!(connect_status(&*rpc).await["stats"]["pingMs"], 7);

    let stopped = ws_call(
        &mut ws,
        9,
        "Interrupt",
        serde_json::json!({ "chatId": CHAT }),
    )
    .await;
    assert!(stopped["ok"].is_object(), "interrupt frame: {stopped}");

    let too_long = "A".repeat(space_engine::connect::DEVICE_NAME_MAX + 1);
    let refused = rpc
        .handle(
            space_rpc::methods::RENAME_CONNECT_DEVICE,
            serde_json::json!({ "sessionId": session_id, "label": too_long }),
        )
        .await;
    assert!(refused.is_err(), "over-long names are refused");

    let renamed = rpc
        .handle(
            space_rpc::methods::RENAME_CONNECT_DEVICE,
            serde_json::json!({ "sessionId": session_id, "label": "My phone" }),
        )
        .await
        .expect("rename");
    let space_rpc::RpcReply::Value(renamed) = renamed else {
        panic!("status is a value")
    };
    assert_eq!(renamed["devices"][0]["label"], "My phone");

    let refreshed = core.connect.regenerate_code().await.expect("refresh");
    let refreshed_json = serde_json::to_value(&refreshed).unwrap();
    assert_eq!(
        refreshed_json["devices"].as_array().unwrap().len(),
        1,
        "refresh keeps devices"
    );

    let port = refreshed.port.unwrap();
    let base = format!("http://127.0.0.1:{port}");
    let refreshed_url = refreshed.url.clone().expect("url after refresh");
    assert!(refreshed_url.starts_with("http://") && refreshed_url.contains(".local:"));

    rpc.handle(
        space_rpc::methods::REMOVE_CONNECT_DEVICE,
        serde_json::json!({ "sessionId": session_id }),
    )
    .await
    .expect("remove device");
    assert_eq!(
        connect_status(&*rpc).await["devices"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    let closed = tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(Ok(_)) = ws.next().await {}
    })
    .await;
    assert!(closed.is_ok(), "removed device socket closes");

    let denied_req = http
        .post(format!("{base}/pair"))
        .header("User-Agent", ANDROID_UA)
        .send()
        .await
        .unwrap();
    assert_eq!(denied_req.status(), 202);
    let denied_id = denied_req.json::<serde_json::Value>().await.unwrap()["requestId"]
        .as_str()
        .unwrap()
        .to_string();
    rpc.handle(
        space_rpc::methods::DENY_CONNECT_REQUEST,
        serde_json::json!({ "requestId": denied_id }),
    )
    .await
    .expect("deny");
    let denied_status = http
        .get(format!("{base}/pair/status?id={denied_id}"))
        .send()
        .await
        .unwrap();
    assert_eq!(denied_status.status(), 403);

    let mut last = 0;
    for _ in 0..8 {
        let res = http
            .post(format!("{base}/pair"))
            .header("User-Agent", ANDROID_UA)
            .send()
            .await
            .unwrap();
        last = res.status().as_u16();
        if last == 429 {
            break;
        }
    }
    assert_eq!(last, 429, "a flood hits the throttle");

    core.connect.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bridge_disabled_by_default() {
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let core = assemble(prompts);
    let rpc = core.rpc_service();
    let status = connect_status(&*rpc).await;
    assert_eq!(status["enabled"], false);
    assert_eq!(status["running"], false);
    assert_eq!(status["url"], serde_json::Value::Null);
    assert_eq!(status["devices"].as_array().unwrap().len(), 0);
    assert_eq!(status["pending"].as_array().unwrap().len(), 0);
}
