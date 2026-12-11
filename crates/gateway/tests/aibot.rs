//! Smart robot (aibot), group robot message types and new self-built app types.
use axum::{
    extract::{ws::{Message as WsMsg, WebSocket, WebSocketUpgrade}, Query, State},
    http::HeaderMap,
    routing::{get, post},
    Json, Router,
};
use gateway::{api, config::Config, spawn_workers, AppState, St};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{atomic::{AtomicU64, Ordering::SeqCst}, Arc, Mutex},
    time::Duration,
};
use wecom_crypto::Crypto;

const ADMIN: &str = "Bearer test-admin-token-123456";

#[derive(Default)]
struct Fake {
    hooks: Mutex<Vec<Value>>,
    uploads: Mutex<Vec<String>>,
    sends: Mutex<Vec<Value>>,
    resp_url: Mutex<Vec<Value>>,
    ws_frames: Mutex<Vec<Value>>,
    ws_conns: AtomicU64,
    sub_fail: Mutex<bool>,
}
type F = Arc<Fake>;

async fn f_hook(State(f): State<F>, Json(b): Json<Value>) -> Json<Value> {
    f.hooks.lock().unwrap().push(b);
    Json(json!({"errcode": 0, "errmsg": "ok"}))
}
async fn f_hook_upload(State(f): State<F>, Query(q): Query<HashMap<String, String>>) -> Json<Value> {
    f.uploads.lock().unwrap().push(q.get("type").cloned().unwrap_or_default());
    Json(json!({"errcode": 0, "type": q.get("type"), "media_id": "HOOKMEDIA", "created_at": "1"}))
}
async fn f_resp_url(State(f): State<F>, Json(b): Json<Value>) -> Json<Value> {
    f.resp_url.lock().unwrap().push(b);
    Json(json!({"errcode": 0, "errmsg": "ok"}))
}
async fn f_sync_hook(State(f): State<F>, Json(b): Json<Value>) -> Json<Value> {
    f.hooks.lock().unwrap().push(b);
    Json(json!({"msgtype": "markdown", "markdown": {"content": "同步回复"}}))
}
async fn f_fail_hook() -> axum::http::StatusCode {
    axum::http::StatusCode::INTERNAL_SERVER_ERROR
}
async fn f_gettoken() -> Json<Value> {
    Json(json!({"errcode": 0, "access_token": "tok", "expires_in": 7200}))
}
async fn f_agent() -> Json<Value> {
    Json(json!({"errcode": 0, "name": "T", "allow_userinfos": {"user": []}, "allow_partys": {"partyid": []}}))
}
async fn f_send(State(f): State<F>, Json(b): Json<Value>) -> Json<Value> {
    f.sends.lock().unwrap().push(b);
    Json(json!({"errcode": 0, "errmsg": "ok", "msgid": "m1"}))
}
async fn f_ws(State(f): State<F>, ws: WebSocketUpgrade) -> axum::response::Response {
    ws.on_upgrade(move |s| ws_loop(f, s))
}
async fn ws_loop(f: F, mut s: WebSocket) {
    f.ws_conns.fetch_add(1, SeqCst);
    while let Some(Ok(m)) = s.recv().await {
        let WsMsg::Text(t) = m else { continue };
        let v: Value = serde_json::from_str(&t).unwrap();
        f.ws_frames.lock().unwrap().push(v.clone());
        let rid = v["headers"]["req_id"].clone();
        let cmd = v["cmd"].as_str().unwrap_or("");
        let code = match cmd {
            "aibot_subscribe" if *f.sub_fail.lock().unwrap() => 40058,
            _ => 0,
        };
        let _ = s.send(WsMsg::Text(json!({"headers": {"req_id": rid}, "errcode": code, "errmsg": if code == 0 {"ok"} else {"bad secret"}}).to_string())).await;
        if cmd == "aibot_subscribe" && code != 0 {
            break;
        }
        if cmd == "aibot_subscribe" {
            // push one inbound message right after subscribing
            let cb = json!({"cmd": "aibot_msg_callback", "headers": {"req_id": "cbreq-1"}, "body": {"msgid": "M1", "aibotid": "BOT1", "chatid": "C1", "chattype": "group", "from": {"userid": "u1"}, "msgtype": "text", "text": {"content": "hello bot"}}});
            let _ = s.send(WsMsg::Text(cb.to_string())).await;
        }
    }
}

struct Env { gw: String, fake: F, st: St, c: reqwest::Client, ws: String, _tmp: tempfile::TempDir }

async fn serve(app: Router) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    format!("{a}")
}

/// Database URL for this test: a sqlite file by default, or a fresh per-test schema on the PG in GATEWAY_TEST_DB.
async fn test_db(tmp: &tempfile::TempDir) -> String {
    match std::env::var("GATEWAY_TEST_DB") {
        Ok(base) => {
            let schema = format!("t{:016x}", rand::random::<u64>());
            sqlx::any::install_default_drivers();
            let pool = sqlx::AnyPool::connect(&base).await.unwrap();
            sqlx::query(&format!("CREATE SCHEMA \"{schema}\"")).execute(&pool).await.unwrap();
            pool.close().await;
            let sep = if base.contains('?') { "&" } else { "?" };
            format!("{base}{sep}options=-c%20search_path%3D{schema}")
        }
        Err(_) => format!("sqlite://{}?mode=rwc", tmp.path().join("t.db").display()),
    }
}

async fn env() -> Env {
    let fake: F = Default::default();
    let fa = Router::new()
        .route("/cgi-bin/webhook/send", post(f_hook))
        .route("/cgi-bin/webhook/upload_media", post(f_hook_upload))
        .route("/cgi-bin/aibot/response", post(f_resp_url))
        .route("/cgi-bin/syncreply", post(f_sync_hook))
        .route("/cgi-bin/failhook", post(f_fail_hook))
        .route("/cgi-bin/gettoken", get(f_gettoken))
        .route("/cgi-bin/agent/get", get(f_agent))
        .route("/cgi-bin/message/send", post(f_send))
        .route("/ws", get(f_ws))
        .with_state(fake.clone());
    let fa_addr = serve(fa).await;
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = Config::for_test(test_db(&tmp).await, tmp.path().join("media"), format!("http://{fa_addr}/cgi-bin"));
    cfg.aibot_ws_url = format!("ws://{fa_addr}/ws");
    let st = AppState::new(cfg).await.unwrap();
    spawn_workers(&st);
    let gw = format!("http://{}", serve(api::router(st.clone())).await);
    Env { gw, fake, st, c: reqwest::Client::new(), ws: format!("http://{fa_addr}/cgi-bin"), _tmp: tmp }
}

impl Env {
    async fn req(&self, m: reqwest::Method, path: &str, auth: &str, body: Option<Value>) -> (u16, Value) {
        let mut r = self.c.request(m, format!("{}{}", self.gw, path)).header("authorization", auth);
        if let Some(b) = body { r = r.json(&b); }
        let r = r.send().await.unwrap();
        (r.status().as_u16(), r.json().await.unwrap_or(Value::Null))
    }
    async fn post(&self, p: &str, a: &str, b: Value) -> (u16, Value) { self.req(reqwest::Method::POST, p, a, Some(b)).await }
    async fn get(&self, p: &str, a: &str) -> (u16, Value) { self.req(reqwest::Method::GET, p, a, None).await }
    async fn key(&self, id: &str) -> String {
        let (s, k) = self.post(&format!("/admin/v1/apps/{id}/keys"), ADMIN, json!({"name": "k"})).await;
        assert_eq!(s, 201);
        format!("Bearer {}", k["key"].as_str().unwrap())
    }
    async fn robot(&self) -> (String, String) {
        let url = format!("{}/webhook/send?key=abcdef12-3456", self.ws);
        let (s, app) = self.post("/admin/v1/apps", ADMIN, json!({"kind": "robot", "name": "r", "webhook_url": url})).await;
        assert_eq!(s, 201, "{app}");
        let id = app["id"].as_str().unwrap().to_string();
        let k = self.key(&id).await;
        (id, k)
    }
}

async fn eventually<T: FnMut() -> bool>(mut f: T) {
    for _ in 0..240 {
        if f() { return; }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("condition not reached");
}

#[tokio::test]
async fn group_robot_all_message_types() {
    let e = env().await;
    let (_, key) = e.robot().await;
    let sent = |e: &Env| e.fake.hooks.lock().unwrap().last().unwrap().clone();
    let (s, v) = e.post("/v1/messages?wait=5", &key, json!({"type": "text", "content": "hi", "mentioned_list": ["@all"], "mentioned_mobile_list": ["13800000000"]})).await;
    assert_eq!((s, v["state"].as_str()), (202, Some("sent")), "{v}");
    assert_eq!(sent(&e)["text"]["mentioned_list"][0], "@all");
    assert_eq!(sent(&e)["text"]["mentioned_mobile_list"][0], "13800000000");
    let (_, v) = e.post("/v1/messages?wait=5", &key, json!({"type": "markdown_v2", "content": "# t"})).await;
    assert_eq!(v["state"], "sent", "{v}");
    assert_eq!(sent(&e)["msgtype"], "markdown_v2");
    let news = json!({"articles": [{"title": "t", "description": "d", "url": "https://a.example", "picurl": "https://a.example/p.png"}]});
    let (_, v) = e.post("/v1/messages?wait=5", &key, json!({"type": "news", "data": news})).await;
    assert_eq!(v["state"], "sent", "{v}");
    assert_eq!(sent(&e)["news"]["articles"][0]["title"], "t");
    let card = json!({"card_type": "text_notice", "main_title": {"title": "x"}, "card_action": {"type": 1, "url": "https://a.example"}});
    let (_, v) = e.post("/v1/messages?wait=5", &key, json!({"type": "template_card", "data": card})).await;
    assert_eq!(v["state"], "sent", "{v}");
    assert_eq!(sent(&e)["template_card"]["card_type"], "text_notice");
    // limits
    let (s, v) = e.post("/v1/messages", &key, json!({"type": "text", "content": "a".repeat(2049)})).await;
    assert_eq!((s, v["error"]["code"].as_str()), (400, Some("CONTENT_TOO_LONG")), "{v}");
    let (s, v) = e.post("/v1/messages", &key, json!({"type": "news", "data": {"articles": []}})).await;
    assert_eq!(s, 400, "{v}");
    // image / file upload through the webhook media endpoint
    let png = reqwest::multipart::Part::bytes(b"\x89PNG\r\n\x1a\nfake-image-bytes".to_vec()).file_name("a.png").mime_str("image/png").unwrap();
    let r = e.c.post(format!("{}/v1/media", e.gw)).header("authorization", &key).multipart(reqwest::multipart::Form::new().part("file", png)).send().await.unwrap();
    let m: Value = r.json().await.unwrap();
    let (_, v) = e.post("/v1/messages?wait=5", &key, json!({"type": "image", "media_id": m["id"]})).await;
    assert_eq!(v["state"], "sent", "{v}");
    assert_eq!(sent(&e)["image"]["md5"].as_str().unwrap().len(), 32);
    let f = reqwest::multipart::Part::bytes(b"hello file content".to_vec()).file_name("a.txt").mime_str("text/plain").unwrap();
    let r = e.c.post(format!("{}/v1/media", e.gw)).header("authorization", &key).multipart(reqwest::multipart::Form::new().part("file", f)).send().await.unwrap();
    let m: Value = r.json().await.unwrap();
    for _ in 0..2 {
        let (_, v) = e.post("/v1/messages?wait=5", &key, json!({"type": "file", "media_id": m["id"]})).await;
        assert_eq!(v["state"], "sent", "{v}");
    }
    assert_eq!(e.fake.uploads.lock().unwrap().as_slice(), ["file"], "upload_media media_id is cached");
    assert_eq!(sent(&e)["file"]["media_id"], "HOOKMEDIA");
}

#[tokio::test]
async fn group_robot_rate_limit_20_per_minute() {
    let e = env().await;
    let (_, key) = e.robot().await;
    let mut limited = 0;
    for i in 0..22 {
        let (s, v) = e.post("/v1/messages", &key, json!({"type": "text", "content": format!("m{i}")})).await;
        if s == 429 { limited += 1; assert_eq!(v["error"]["code"], "RECIPIENT_RATE_LIMITED"); }
    }
    assert_eq!(limited, 2);
}

#[tokio::test]
async fn app_new_message_types() {
    let e = env().await;
    let (s, app) = e.post("/admin/v1/apps", ADMIN, json!({"name": "a", "corp_id": "wxC", "agent_id": 1000002, "secret": "s"})).await;
    assert_eq!(s, 201, "{app}");
    let id = app["id"].as_str().unwrap();
    let key = e.key(id).await;
    let cases = [
        ("news", json!({"articles": [{"title": "t", "url": "https://a.example"}]})),
        ("template_card", json!({"card_type": "text_notice", "main_title": {"title": "x"}, "card_action": {"type": 1, "url": "https://a.example"}})),
        ("miniprogram_notice", json!({"appid": "wx1", "title": "t", "content_item": [{"key": "k", "value": "v"}]})),
    ];
    for (t, data) in cases {
        let (_, v) = e.post("/v1/messages?wait=5", &key, json!({"to": ["alice"], "type": t, "data": data})).await;
        assert_eq!(v["state"], "sent", "{t}: {v}");
        assert_eq!(e.fake.sends.lock().unwrap().last().unwrap()["msgtype"], t);
    }
}

fn now_ts() -> String {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs().to_string()
}

fn aibot_cb(c: &Crypto, plain: &Value, ts: &str, nonce: &str) -> (String, String) {
    let enc = c.encrypt(plain.to_string().as_bytes());
    let sig = c.signature(ts, nonce, &enc);
    (format!("msg_signature={sig}&timestamp={ts}&nonce={nonce}"), json!({"encrypt": enc}).to_string())
}

#[tokio::test]
async fn aibot_url_callback_flow() {
    let e = env().await;
    let (s, app) = e.post("/admin/v1/apps", ADMIN, json!({"kind": "aibot", "aibot_mode": "url_cb", "name": "ab", "welcome_text": "欢迎", "auto_stream": false})).await;
    assert_eq!(s, 201, "{app}");
    let id = app["id"].as_str().unwrap().to_string();
    let (tok, aes) = (app["callback_token"].as_str().unwrap().to_string(), app["callback_aes_key"].as_str().unwrap().to_string());
    assert_eq!(aes.len(), 43);
    assert!(app["callback"]["url"].as_str().unwrap().ends_with(&format!("/cb/aibot/{id}")));
    let key = e.key(&id).await;
    let c = Crypto::new(&tok, &aes, "").unwrap();
    let url = format!("{}/cb/aibot/{id}", e.gw);

    // GET verification
    let echo = c.encrypt(b"echo-plain");
    let ts = now_ts();
    let sig = c.signature(&ts, "n1", &echo);
    let r = e.c.get(&url).query(&[("msg_signature", sig.as_str()), ("timestamp", ts.as_str()), ("nonce", "n1"), ("echostr", echo.as_str())]).send().await.unwrap();
    assert_eq!((r.status().as_u16(), r.text().await.unwrap().as_str()), (200, "echo-plain"));
    let r = e.c.get(&url).query(&[("msg_signature", "bad"), ("timestamp", ts.as_str()), ("nonce", "n1"), ("echostr", echo.as_str())]).send().await.unwrap();
    assert_eq!(r.status(), 403);

    // message: stored once, duplicate ignored
    let resp_url = format!("{}/aibot/response?response_code=RC1", e.ws);
    let msg = json!({"msgid": "MSG1", "aibotid": "BOT1", "chattype": "single", "from": {"userid": "alice"}, "response_url": resp_url, "msgtype": "text", "text": {"content": "你好"}});
    let (q, body) = aibot_cb(&c, &msg, &now_ts(), "n2");
    for _ in 0..2 {
        let r = e.c.post(format!("{url}?{q}")).body(body.clone()).send().await.unwrap();
        assert_eq!(r.status(), 200);
        assert_eq!(r.text().await.unwrap(), "");
    }
    let (_, ev) = e.get("/v1/events", &key).await;
    let evs = ev["events"].as_array().unwrap();
    assert_eq!(evs.len(), 1, "{ev}");
    assert_eq!(evs[0]["content"], "你好");
    assert_eq!(evs[0]["from_user"], "alice");
    let eid = evs[0]["event_id"].as_str().or(evs[0]["id"].as_str()).unwrap().to_string();

    // bad signature rejected
    let r = e.c.post(format!("{url}?msg_signature=bad&timestamp={}&nonce=n2", now_ts())).body(body.clone()).send().await.unwrap();
    assert_eq!(r.status(), 403);

    // enter_chat -> encrypted welcome text
    let ev_in = json!({"msgtype": "event", "aibotid": "BOT1", "from": {"userid": "alice"}, "create_time": 1700000000, "event": {"eventtype": "enter_chat"}});
    let (q, body) = aibot_cb(&c, &ev_in, &now_ts(), "n3");
    let r = e.c.post(format!("{url}?{q}")).body(body).send().await.unwrap();
    let out: Value = serde_json::from_str(&r.text().await.unwrap()).unwrap();
    let plain = c.decrypt(out["encrypt"].as_str().unwrap()).unwrap();
    let plain: Value = serde_json::from_slice(&plain).unwrap();
    assert_eq!(plain["text"]["content"], "欢迎");

    // reply once through response_url, second reply refused
    let (s, v) = e.post("/v1/messages?wait=5", &key, json!({"type": "markdown", "content": "ok", "reply_to": eid})).await;
    assert_eq!((s, v["state"].as_str()), (202, Some("sent")), "{v}");
    assert_eq!(e.fake.resp_url.lock().unwrap()[0]["markdown"]["content"], "ok");
    let (_, v) = e.post("/v1/messages?wait=5", &key, json!({"type": "markdown", "content": "again", "reply_to": eid})).await;
    assert_eq!(v["state"], "failed", "{v}");
    assert_eq!(v["error"]["code"], "AIBOT_RESPONSE_URL_USED");
    // no reply_to in URL mode
    let (s, v) = e.post("/v1/messages", &key, json!({"type": "markdown", "content": "x", "chat_id": "alice"})).await;
    assert!(s == 400 || s == 409, "{s} {v}");

    // self-test from the console
    let (s, v) = e.post(&format!("/admin/v1/apps/{id}/aibot/selftest"), ADMIN, json!({})).await;
    assert_eq!(s, 200, "{v}");

    // auto_stream: callback answered with an open stream, later refresh polls it
    let r = e.req(reqwest::Method::PATCH, &format!("/admin/v1/apps/{id}"), ADMIN, Some(json!({"auto_stream": true}))).await;
    assert_eq!(r.0, 200, "{}", r.1);
    let msg2 = json!({"msgid": "MSG2", "aibotid": "BOT1", "chattype": "single", "from": {"userid": "alice"}, "msgtype": "text", "text": {"content": "q"}});
    let (q, body) = aibot_cb(&c, &msg2, &now_ts(), "n4");
    let r = e.c.post(format!("{url}?{q}")).body(body).send().await.unwrap();
    let out: Value = serde_json::from_str(&r.text().await.unwrap()).unwrap();
    let st1: Value = serde_json::from_slice(&c.decrypt(out["encrypt"].as_str().unwrap()).unwrap()).unwrap();
    assert_eq!(st1["msgtype"], "stream");
    assert_eq!(st1["stream"]["finish"], false);
    let sid = st1["stream"]["id"].as_str().unwrap().to_string();
    let (s, _) = e.req(reqwest::Method::PATCH, &format!("/v1/aibot/streams/{sid}"), &key, Some(json!({"content": "answer", "finish": true}))).await;
    assert_eq!(s, 200);
    let poll = json!({"msgtype": "stream", "stream": {"id": sid}});
    let (q, body) = aibot_cb(&c, &poll, &now_ts(), "n5");
    let r = e.c.post(format!("{url}?{q}")).body(body).send().await.unwrap();
    let out: Value = serde_json::from_str(&r.text().await.unwrap()).unwrap();
    let st2: Value = serde_json::from_slice(&c.decrypt(out["encrypt"].as_str().unwrap()).unwrap()).unwrap();
    assert_eq!((st2["stream"]["finish"].clone(), st2["stream"]["content"].as_str()), (json!(true), Some("answer")));
}

#[tokio::test]
async fn aibot_long_connection_flow() {
    let e = env().await;
    // wrong secret is reported while creating
    *e.fake.sub_fail.lock().unwrap() = true;
    let (s, v) = e.post("/admin/v1/apps", ADMIN, json!({"kind": "aibot", "aibot_mode": "long_conn", "name": "x", "bot_id": "BOT1", "secret": "wrong"})).await;
    assert_eq!((s, v["error"]["code"].as_str()), (400, Some("AIBOT_AUTH_FAILED")), "{v}");
    let (_, list) = e.get("/admin/v1/apps", ADMIN).await;
    assert_eq!(list["apps"].as_array().map(|a| a.len()).unwrap_or(0), 0, "failed app is not kept");
    *e.fake.sub_fail.lock().unwrap() = false;
    e.fake.ws_frames.lock().unwrap().clear();

    let (s, app) = e.post("/admin/v1/apps", ADMIN, json!({"kind": "aibot", "aibot_mode": "long_conn", "name": "lc", "bot_id": "BOT1", "secret": "good-secret"})).await;
    assert_eq!(s, 201, "{app}");
    assert_eq!(app["aibot"]["conn_state"], "connected", "{app}");
    assert!(!app.to_string().contains("good-secret"));
    let id = app["id"].as_str().unwrap().to_string();
    let key = e.key(&id).await;
    // subscribe frame carries bot_id + secret exactly once
    assert_eq!(e.fake.ws_frames.lock().unwrap().iter().filter(|f| f["cmd"] == "aibot_subscribe").count(), 1);
    // heartbeat
    eventually(|| e.fake.ws_frames.lock().unwrap().iter().any(|f| f["cmd"] == "ping")).await;
    // inbound callback stored with chat info
    let mut ev = Value::Null;
    for _ in 0..80 {
        let (_, v) = e.get("/v1/events", &key).await;
        if let Some(x) = v["events"].as_array().and_then(|a| a.first()) { ev = x.clone(); break; }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(ev["content"], "hello bot", "{ev}");
    assert_eq!(ev["fields"]["chat_id"], "C1");
    let eid = ev["event_id"].as_str().or(ev["id"].as_str()).unwrap().to_string();
    // reply passes the original req_id through
    let (_, v) = e.post("/v1/messages?wait=5", &key, json!({"type": "markdown", "content": "pong", "reply_to": eid})).await;
    assert_eq!(v["state"], "sent", "{v}");
    {
        let fr = e.fake.ws_frames.lock().unwrap();
        let r = fr.iter().find(|f| f["cmd"] == "aibot_respond_msg").unwrap();
        assert_eq!(r["headers"]["req_id"], "cbreq-1");
        assert_eq!(r["body"]["markdown"]["content"], "pong");
    }
    // active push to a chat
    let (_, v) = e.post("/v1/messages?wait=5", &key, json!({"type": "markdown", "content": "push", "chat_id": "C1", "chat_type": "group"})).await;
    assert_eq!(v["state"], "sent", "{v}");
    assert!(e.fake.ws_frames.lock().unwrap().iter().any(|f| f["cmd"] == "aibot_send_msg" && f["body"]["chatid"] == "C1"));
    // streaming
    let (s, st) = e.post("/v1/aibot/streams", &key, json!({"reply_to": eid})).await;
    assert_eq!(s, 201, "{st}");
    let sid = st["stream_id"].as_str().unwrap();
    let (s, _) = e.req(reqwest::Method::PATCH, &format!("/v1/aibot/streams/{sid}"), &key, Some(json!({"content": "part", "finish": true}))).await;
    assert_eq!(s, 200);
    assert!(e.fake.ws_frames.lock().unwrap().iter().any(|f| f["cmd"] == "aibot_respond_msg" && f["body"]["msgtype"] == "stream" && f["body"]["stream"]["finish"] == true));
    // chats tab
    let (s, ch) = e.get(&format!("/admin/v1/apps/{id}/chats"), ADMIN).await;
    assert_eq!(s, 200);
    assert!(ch.to_string().contains("C1"), "{ch}");
    // reconnect button
    let before = e.fake.ws_conns.load(SeqCst);
    let (s, _) = e.post(&format!("/admin/v1/apps/{id}/aibot/reconnect"), ADMIN, json!({})).await;
    assert_eq!(s, 202);
    eventually(|| e.fake.ws_conns.load(SeqCst) > before).await;
    // disable stops the connection
    let (s, _) = e.req(reqwest::Method::PATCH, &format!("/admin/v1/apps/{id}"), ADMIN, Some(json!({"enabled": false}))).await;
    assert_eq!(s, 200);
    eventually(|| !e.st.aibot.is_running(&id)).await;
    let _ = HeaderMap::new();
}

#[tokio::test]
async fn aibot_url_stream_placeholder_autofinish_and_append() {
    let e = env().await;
    let (s, app) = e.post("/admin/v1/apps", ADMIN, json!({"kind": "aibot", "aibot_mode": "url_cb", "name": "sp", "auto_stream": true, "stream_placeholder": "思考中…"})).await;
    assert_eq!(s, 201, "{app}");
    let id = app["id"].as_str().unwrap().to_string();
    let (tok, aes) = (app["callback_token"].as_str().unwrap().to_string(), app["callback_aes_key"].as_str().unwrap().to_string());
    assert_eq!(app["aibot"]["stream_placeholder"], "思考中…", "{app}");
    let key = e.key(&id).await;
    let c = Crypto::new(&tok, &aes, "").unwrap();
    let url = format!("{}/cb/aibot/{id}", e.gw);
    let open = |body: &str| {
        let out: Value = serde_json::from_str(body).unwrap();
        serde_json::from_slice::<Value>(&c.decrypt(out["encrypt"].as_str().unwrap()).unwrap()).unwrap()
    };

    // a fresh auto-opened stream starts with the placeholder
    let msg = json!({"msgid": "MP1", "aibotid": "B", "chattype": "single", "from": {"userid": "u"}, "msgtype": "text", "text": {"content": "hi"}});
    let (q, body) = aibot_cb(&c, &msg, &now_ts(), "np1");
    let r = e.c.post(format!("{url}?{q}")).body(body).send().await.unwrap();
    let st1 = open(&r.text().await.unwrap());
    assert_eq!(st1["stream"]["content"], "思考中…", "{st1}");
    assert_eq!(st1["stream"]["finish"], false);
    let sid = st1["stream"]["id"].as_str().unwrap().to_string();

    // append accumulates onto the placeholder
    let (s, _) = e.req(reqwest::Method::PATCH, &format!("/v1/aibot/streams/{sid}"), &key, Some(json!({"content": "第一段"}))).await;
    assert_eq!(s, 200);
    let (s, _) = e.req(reqwest::Method::PATCH, &format!("/v1/aibot/streams/{sid}"), &key, Some(json!({"content": "第二段", "append": true}))).await;
    assert_eq!(s, 200);
    let poll = json!({"msgtype": "stream", "stream": {"id": sid}});
    let (q, body) = aibot_cb(&c, &poll, &now_ts(), "np2");
    let r = e.c.post(format!("{url}?{q}")).body(body).send().await.unwrap();
    let st2 = open(&r.text().await.unwrap());
    assert_eq!(st2["stream"]["content"], "第一段第二段", "{st2}");
    assert_eq!(st2["stream"]["finish"], false);

    // near the hard timeout the stream auto-finishes with whatever exists
    let old = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64 - gateway::aibot::URL_STREAM_MS + 15_000;
    e.st.db.exec("UPDATE aibot_stream SET started_at = ? WHERE stream_id = ?", gateway::p![old, sid.clone()]).await.unwrap();
    let (q, body) = aibot_cb(&c, &poll, &now_ts(), "np3");
    let r = e.c.post(format!("{url}?{q}")).body(body).send().await.unwrap();
    let st3 = open(&r.text().await.unwrap());
    assert_eq!(st3["stream"]["finish"], true, "{st3}");
    assert_eq!(st3["stream"]["content"], "第一段第二段");

    // writing to a finished stream is refused
    let (s, v) = e.req(reqwest::Method::PATCH, &format!("/v1/aibot/streams/{sid}"), &key, Some(json!({"content": "x"}))).await;
    assert_eq!((s, v["error"]["code"].as_str()), (409, Some("STREAM_FINISHED")), "{v}");
}

#[tokio::test]
async fn auto_stream_reply_goes_into_open_stream_then_falls_back_to_response_url() {
    let e = env().await;
    let (s, app) = e.post("/admin/v1/apps", ADMIN, json!({"kind": "aibot", "aibot_mode": "url_cb", "name": "fb", "auto_stream": true})).await;
    assert_eq!(s, 201, "{app}");
    let id = app["id"].as_str().unwrap().to_string();
    let (tok, aes) = (app["callback_token"].as_str().unwrap().to_string(), app["callback_aes_key"].as_str().unwrap().to_string());
    let key = e.key(&id).await;
    let c = Crypto::new(&tok, &aes, "").unwrap();
    let url = format!("{}/cb/aibot/{id}", e.gw);
    let resp_url = format!("{}/aibot/response?response_code=RCX", e.ws);
    let mut ids = vec![];
    for (i, m) in ["FB1", "FB2"].iter().enumerate() {
        let msg = json!({"msgid": m, "aibotid": "B", "chattype": "single", "from": {"userid": "u"}, "response_url": resp_url, "msgtype": "text", "text": {"content": "hi"}});
        let (q, body) = aibot_cb(&c, &msg, &now_ts(), &format!("fb{i}"));
        let r = e.c.post(format!("{url}?{q}")).body(body).send().await.unwrap();
        assert_eq!(r.status(), 200);
    }
    let (_, ev) = e.get("/v1/events", &key).await;
    for x in ev["events"].as_array().unwrap() {
        ids.push(x["event_id"].as_str().or(x["id"].as_str()).unwrap().to_string());
    }
    assert_eq!(ids.len(), 2);

    // 1) stream still open: the reply lands in the stream, response_url untouched
    let (s, v) = e.post("/v1/messages?wait=5", &key, json!({"type": "markdown", "content": "进流", "reply_to": ids[0]})).await;
    assert_eq!((s, v["state"].as_str()), (202, Some("sent")), "{v}");
    assert!(e.fake.resp_url.lock().unwrap().is_empty());
    let r = e.st.db.one("SELECT content, finish FROM aibot_stream WHERE ctx_id = (SELECT id FROM aibot_ctx WHERE event_id = ?)", gateway::p![ids[0].clone()]).await.unwrap().unwrap();
    assert_eq!((gateway::db::s(&r, "content"), gateway::db::i(&r, "finish")), ("进流".to_string(), 1));

    // 2) stream already finished (timed out empty): fall back to the one-shot response_url
    e.st.db.exec("UPDATE aibot_stream SET finish = 1 WHERE ctx_id = (SELECT id FROM aibot_ctx WHERE event_id = ?)", gateway::p![ids[1].clone()]).await.unwrap();
    let (s, v) = e.post("/v1/messages?wait=5", &key, json!({"type": "markdown", "content": "走推送", "reply_to": ids[1]})).await;
    assert_eq!((s, v["state"].as_str()), (202, Some("sent")), "{v}");
    assert_eq!(e.fake.resp_url.lock().unwrap()[0]["markdown"]["content"], "走推送");
}

#[tokio::test]
async fn sync_reply_uses_webhook_response_as_passive_reply() {
    let e = env().await;
    let hook = format!("{}/syncreply", e.ws);
    let (s, app) = e.post("/admin/v1/apps", ADMIN, json!({"kind": "aibot", "aibot_mode": "url_cb", "name": "sr", "event_webhook_url": hook})).await;
    assert_eq!(s, 201, "{app}");
    let id = app["id"].as_str().unwrap().to_string();
    let (tok, aes) = (app["callback_token"].as_str().unwrap().to_string(), app["callback_aes_key"].as_str().unwrap().to_string());
    let c = Crypto::new(&tok, &aes, "").unwrap();
    let url = format!("{}/cb/aibot/{id}", e.gw);
    let r = e.req(reqwest::Method::PATCH, &format!("/admin/v1/apps/{id}"), ADMIN, Some(json!({"sync_reply": true}))).await;
    assert_eq!(r.0, 200, "{}", r.1);
    let msg = json!({"msgid": "SR1", "aibotid": "B", "chattype": "single", "from": {"userid": "u"}, "msgtype": "text", "text": {"content": "hi"}});
    let (q, body) = aibot_cb(&c, &msg, &now_ts(), "sr1");
    let r = e.c.post(format!("{url}?{q}")).body(body).send().await.unwrap();
    assert_eq!(r.status(), 200);
    let out: Value = serde_json::from_str(&r.text().await.unwrap()).unwrap();
    let reply: Value = serde_json::from_slice(&c.decrypt(out["encrypt"].as_str().unwrap()).unwrap()).unwrap();
    assert_eq!(reply["markdown"]["content"], "同步回复");
    // delivered once, by the sync path only
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    assert_eq!(e.fake.hooks.lock().unwrap().len(), 1);
    let r = e.st.db.one("SELECT state FROM inbox WHERE dedup_key LIKE '%SR1%'", vec![]).await.unwrap().unwrap();
    assert_eq!(gateway::db::s(&r, "state"), "delivered");
}

#[tokio::test]
async fn sync_reply_failure_says_what_went_wrong() {
    let e = env().await;
    let hook = format!("{}/failhook", e.ws);
    let (s, app) = e.post("/admin/v1/apps", ADMIN, json!({"kind": "aibot", "aibot_mode": "url_cb", "name": "sf", "event_webhook_url": hook})).await;
    assert_eq!(s, 201, "{app}");
    let id = app["id"].as_str().unwrap().to_string();
    let (tok, aes) = (app["callback_token"].as_str().unwrap().to_string(), app["callback_aes_key"].as_str().unwrap().to_string());
    let c = Crypto::new(&tok, &aes, "").unwrap();
    let url = format!("{}/cb/aibot/{id}", e.gw);
    let r = e.req(reqwest::Method::PATCH, &format!("/admin/v1/apps/{id}"), ADMIN, Some(json!({"sync_reply": true}))).await;
    assert_eq!(r.0, 200);
    let msg = json!({"msgid": "SF1", "aibotid": "B", "chattype": "single", "from": {"userid": "u"}, "msgtype": "text", "text": {"content": "hi"}});
    let (q, body) = aibot_cb(&c, &msg, &now_ts(), "sf1");
    let r = e.c.post(format!("{url}?{q}")).body(body).send().await.unwrap();
    let out: Value = serde_json::from_str(&r.text().await.unwrap()).unwrap();
    let reply: Value = serde_json::from_slice(&c.decrypt(out["encrypt"].as_str().unwrap()).unwrap()).unwrap();
    assert_eq!(reply["stream"]["finish"], true);
    let txt = reply["stream"]["content"].as_str().unwrap();
    assert!(txt.contains("错误") && txt.contains("500"), "{txt}");
}

#[tokio::test]
async fn alert_source_webhook_renders_and_sends() {
    let e = env().await;
    let (_id, key) = e.robot().await;
    let am = json!({"status":"firing","alerts":[{"status":"firing","labels":{"alertname":"HighCPU","severity":"critical","instance":"a:9100"},"annotations":{"summary":"CPU 95%"}}]});
    let (s, v) = e.post("/hook/alertmanager?wait=5", &key, am).await;
    assert_eq!((s, v["state"].as_str()), (202, Some("sent")), "{v}");
    let sent = e.fake.hooks.lock().unwrap().clone();
    assert!(sent.iter().any(|b| b.to_string().contains("HighCPU")), "{sent:?}");
    let (s, _) = e.post("/hook/unknown", &key, json!({})).await;
    assert_eq!(s, 400);
}

#[tokio::test]
async fn selfalert_config_validates_and_saves() {
    let e = env().await;
    let (rid, _k) = e.robot().await;
    let put = |b: Value| e.req(reqwest::Method::PUT, "/admin/v1/selfalert", ADMIN, Some(b));
    let (s, _) = put(json!({"enabled": true, "app_id": "nope"})).await;
    assert_eq!(s, 400);
    let (s, v) = put(json!({"enabled": true, "app_id": rid})).await;
    assert_eq!(s, 200, "{v}");
    let (s, v) = e.get("/admin/v1/selfalert", ADMIN).await;
    assert_eq!((s, v["enabled"].clone(), v["app_id"].as_str()), (200, json!(true), Some(rid.as_str())));
}

#[tokio::test]
async fn hook_dedup_collapses_identical_alerts_but_still_checks_the_key() {
    let e = env().await;
    let (_id, key) = e.robot().await;
    let am = json!({"status":"firing","alerts":[{"status":"firing","labels":{"alertname":"DiskFull"},"annotations":{}}]});
    let (s, v) = e.post("/hook/alertmanager?wait=5", &key, am.clone()).await;
    assert_eq!((s, v["state"].as_str()), (202, Some("sent")), "{v}");
    let (s, v) = e.post("/hook/alertmanager?wait=5", &key, am.clone()).await;
    assert_eq!((s, v["state"].as_str()), (200, Some("deduplicated")), "{v}");
    let (s, _) = e.post("/hook/alertmanager", "Bearer wk_live_bad", am).await;
    assert_eq!(s, 401);
}
