use axum::{
    body::Bytes,
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use gateway::{api, config::Config, spawn_workers, AppState, St};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicU64, Ordering::SeqCst},
        Arc, Mutex,
    },
    time::Duration,
};
use wecom_crypto::Crypto;

const CORP: &str = "wxTESTCORP";
const AES: &str = "jWmYm7qr5nMoAUwZRjGtBxmz3KA1tkAj3ykkR6q2B2C";
const CB_TOKEN: &str = "cbtoken";

#[derive(Default)]
struct Fake {
    tokens: AtomicU64,
    uploads: AtomicU64,
    sends: Mutex<Vec<Value>>,
    // behaviours
    expire_first_send: Mutex<bool>,
    send_error: Mutex<Option<i64>>,
}
type F = Arc<Fake>;

async fn f_gettoken(State(f): State<F>, Query(q): Query<HashMap<String, String>>) -> Json<Value> {
    if q.get("corpsecret").map(String::as_str) == Some("bad") {
        return Json(json!({"errcode": 40001, "errmsg": "invalid secret"}));
    }
    let n = f.tokens.fetch_add(1, SeqCst) + 1;
    Json(json!({"errcode": 0, "errmsg": "ok", "access_token": format!("tok{n}"), "expires_in": 7200}))
}
async fn f_userinfo(Query(q): Query<HashMap<String, String>>) -> Json<Value> {
    match q.get("code").map(String::as_str) {
        Some("c-ext") => Json(json!({"errcode": 0, "external_userid": "wmX"})),
        Some(c) if c.starts_with("c-") => Json(json!({"errcode": 0, "userid": &c[2..]})),
        _ => Json(json!({"errcode": 40029, "errmsg": "invalid code"})),
    }
}
async fn f_user_get(Query(q): Query<HashMap<String, String>>) -> Json<Value> {
    if q.get("userid").map(String::as_str) == Some("alice") {
        Json(json!({"errcode": 0, "userid": "alice", "name": "Alice Wang"}))
    } else {
        Json(json!({"errcode": 60011, "errmsg": "no privilege"}))
    }
}
async fn f_agent() -> Json<Value> {
    Json(json!({"errcode": 0, "name": "TestApp", "allow_userinfos": {"user": [{"userid": "alice"}]}, "allow_partys": {"partyid": [1]}}))
}
async fn f_send(State(f): State<F>, Query(q): Query<HashMap<String, String>>, Json(body): Json<Value>) -> Json<Value> {
    {
        let mut e = f.expire_first_send.lock().unwrap();
        if *e && q.contains_key("access_token") {
            *e = false;
            return Json(json!({"errcode": 42001, "errmsg": "access_token expired"}));
        }
    }
    if let Some(code) = *f.send_error.lock().unwrap() {
        return Json(json!({"errcode": code, "errmsg": "forced"}));
    }
    f.sends.lock().unwrap().push(body.clone());
    if body["touser"].as_str().unwrap_or("").contains("ghost") {
        return Json(json!({"errcode": 0, "errmsg": "ok", "invaliduser": "ghost", "msgid": "mid-partial"}));
    }
    Json(json!({"errcode": 0, "errmsg": "ok", "msgid": "mid-1"}))
}
async fn f_recall(State(f): State<F>, Json(body): Json<Value>) -> Json<Value> {
    f.sends.lock().unwrap().push(json!({"_recall": body["msgid"]}));
    Json(json!({"errcode": 0, "errmsg": "ok"}))
}
async fn f_update_card(State(f): State<F>, Json(body): Json<Value>) -> Json<Value> {
    f.sends.lock().unwrap().push(json!({"_update_card": body}));
    Json(json!({"errcode": 0, "errmsg": "ok"}))
}
async fn f_agent_set(State(f): State<F>, Json(body): Json<Value>) -> Json<Value> {
    f.sends.lock().unwrap().push(json!({"_agent_set": body}));
    Json(json!({"errcode": 0, "errmsg": "ok"}))
}
async fn f_agent_list() -> Json<Value> {
    Json(json!({"errcode": 0, "agentlist": [{"agentid": 1000002, "name": "TestApp"}, {"agentid": 1000003, "name": "Other"}]}))
}
async fn f_cb_ip() -> Json<Value> {
    Json(json!({"errcode": 0, "ip_list": ["203.0.113.7", "203.0.113.8"]}))
}
async fn f_api_ip() -> Json<Value> {
    Json(json!({"errcode": 0, "ip_list": ["198.51.100.1"]}))
}
async fn f_upload(State(f): State<F>, Query(q): Query<HashMap<String, String>>, body: Bytes) -> Json<Value> {
    assert!(body.len() > 10);
    f.uploads.fetch_add(1, SeqCst);
    Json(json!({"errcode": 0, "type": q.get("type"), "media_id": "WMEDIA1", "created_at": "1"}))
}
const PNG: &[u8] = b"\x89PNG\r\n\x1a\nfake-image-bytes";
async fn f_media_get(Query(q): Query<HashMap<String, String>>) -> Response {
    if q.get("media_id").map(String::as_str) == Some("GONE") {
        return Json(json!({"errcode": 40007, "errmsg": "invalid media_id"})).into_response();
    }
    ([("content-type", "image/png"), ("content-disposition", "attachment; filename=\"in.png\"")], PNG.to_vec()).into_response()
}

#[derive(Default)]
struct Hook {
    got: Mutex<Vec<(HeaderMap, String)>>,
    fail_first: AtomicU64,
}
async fn hook(State(h): State<Arc<Hook>>, headers: HeaderMap, body: String) -> StatusCode {
    if h.fail_first.load(SeqCst) > 0 {
        h.fail_first.fetch_sub(1, SeqCst);
        return StatusCode::INTERNAL_SERVER_ERROR;
    }
    h.got.lock().unwrap().push((headers, body));
    StatusCode::OK
}

struct Env {
    gw: String,
    fake: F,
    hook: Arc<Hook>,
    hook_url: String,
    st: St,
    c: reqwest::Client,
    _tmp: tempfile::TempDir,
}

async fn serve(app: Router) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    format!("http://{addr}")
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
        .route("/cgi-bin/gettoken", get(f_gettoken))
        .route("/cgi-bin/agent/get", get(f_agent))
        .route("/cgi-bin/auth/getuserinfo", get(f_userinfo))
        .route("/cgi-bin/user/get", get(f_user_get))
        .route("/cgi-bin/message/send", post(f_send))
        .route("/cgi-bin/message/recall", post(f_recall))
        .route("/cgi-bin/message/update_template_card", post(f_update_card))
        .route("/cgi-bin/agent/set", post(f_agent_set))
        .route("/cgi-bin/agent/list", get(f_agent_list))
        .route("/cgi-bin/getcallbackip", get(f_cb_ip))
        .route("/cgi-bin/get_api_domain_ip", get(f_api_ip))
        .route("/cgi-bin/media/upload", post(f_upload))
        .route("/cgi-bin/media/get", get(f_media_get))
        .with_state(fake.clone());
    let fake_url = serve(fa).await;
    let hk: Arc<Hook> = Default::default();
    let hook_url = serve(Router::new().route("/hook", post(hook)).with_state(hk.clone())).await + "/hook";
    let tmp = tempfile::tempdir().unwrap();
    let cfg = Config::for_test(test_db(&tmp).await, tmp.path().join("media"), format!("{fake_url}/cgi-bin"));
    let st = AppState::new(cfg).await.unwrap();
    spawn_workers(&st);
    let gw = serve(api::router(st.clone())).await;
    Env { gw, fake, hook: hk, hook_url, st, c: reqwest::Client::new(), _tmp: tmp }
}

const ADMIN: &str = "Bearer test-admin-token-123456";

impl Env {
    async fn post(&self, path: &str, auth: &str, body: Value) -> (u16, Value, HeaderMap) {
        let r = self.c.post(format!("{}{}", self.gw, path)).header("authorization", auth).json(&body).send().await.unwrap();
        let (s, h) = (r.status().as_u16(), r.headers().clone());
        (s, r.json().await.unwrap_or(Value::Null), h)
    }
    async fn get(&self, path: &str, auth: &str) -> (u16, Value) {
        let r = self.c.get(format!("{}{}", self.gw, path)).header("authorization", auth).send().await.unwrap();
        (r.status().as_u16(), r.json().await.unwrap_or(Value::Null))
    }
    /// Create an app and an API key. Returns (app_id, "Bearer key").
    async fn app(&self, extra: Value) -> (String, String) {
        let mut body = json!({"name": "t", "corp_id": CORP, "agent_id": 1000002, "secret": "s3cret"});
        for (k, v) in extra.as_object().unwrap() {
            body[k] = v.clone();
        }
        let (s, app, _) = self.post("/admin/v1/apps", ADMIN, body).await;
        assert_eq!(s, 201, "{app}");
        let id = app["id"].as_str().unwrap().to_string();
        let (s, key, _) = self.post(&format!("/admin/v1/apps/{id}/keys"), ADMIN, json!({"name": "k"})).await;
        assert_eq!(s, 201);
        (id, format!("Bearer {}", key["key"].as_str().unwrap()))
    }
}

async fn eventually<F2: FnMut() -> bool>(mut f: F2) {
    for _ in 0..200 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("condition not reached");
}

#[tokio::test]
async fn app_verify_and_secrets_encrypted() {
    let e = env().await;
    let (s, v, _) = e.post("/admin/v1/apps", ADMIN, json!({"name": "x", "corp_id": CORP, "agent_id": 1, "secret": "bad"})).await;
    assert_eq!(s, 400);
    assert_eq!(v["error"]["code"], "INVALID_SECRET");
    assert!(v["error"]["fix"].as_str().unwrap().contains("Secret"));
    let (id, _) = e.app(json!({})).await;
    let (s, v) = e.get(&format!("/admin/v1/apps/{id}"), ADMIN).await;
    assert_eq!(s, 200);
    assert_eq!(v["status"], "active");
    assert_eq!(v["app_name"], "TestApp");
    assert_eq!(v["scope"]["users"], 1);
    assert!(v.to_string().find("s3cret").is_none());
    // stored encrypted
    let row = e.st.db.one("SELECT secret_enc FROM apps WHERE id = ?", gateway::p![id.as_str()]).await.unwrap().unwrap();
    let blob = gateway::db::b(&row, "secret_enc");
    assert!(!String::from_utf8_lossy(&blob).contains("s3cret"));
    // duplicate
    let (s, v, _) = e.post("/admin/v1/apps", ADMIN, json!({"name": "x", "corp_id": CORP, "agent_id": 1000002, "secret": "s3cret"})).await;
    assert_eq!((s, v["error"]["code"].as_str()), (409, Some("APP_EXISTS")));
    // auth
    let (s, _) = e.get("/admin/v1/apps", "Bearer nope").await;
    assert_eq!(s, 401);
}

#[tokio::test]
async fn send_text_idempotency_and_status() {
    let e = env().await;
    let (_, key) = e.app(json!({})).await;
    let (s, m, _) = e.post("/v1/messages?wait=5", &key, json!({"to": ["alice"], "content": "hi"})).await;
    assert_eq!(s, 202, "{m}");
    assert_eq!(m["state"], "sent");
    assert_eq!(m["wecom_msgid"], "mid-1");
    let sent = e.fake.sends.lock().unwrap()[0].clone();
    assert_eq!(sent["touser"], "alice");
    assert_eq!(sent["agentid"], 1000002);
    assert_eq!(sent["enable_duplicate_check"], 1);
    assert_eq!(sent["text"]["content"], "hi");

    let c = e.c.clone();
    let post = |body: Value| {
        let c = c.clone();
        let url = format!("{}/v1/messages?wait=5", e.gw);
        let key = key.clone();
        async move { c.post(url).header("authorization", key).header("idempotency-key", "k1").json(&body).send().await.unwrap() }
    };
    let r1 = post(json!({"to": ["alice"], "content": "once"})).await;
    assert_eq!(r1.status(), 202);
    let id1 = r1.json::<Value>().await.unwrap()["id"].clone();
    let r2 = post(json!({"to": ["alice"], "content": "once"})).await;
    assert_eq!(r2.status(), 200);
    assert_eq!(r2.headers()["idempotent-replayed"], "true");
    assert_eq!(r2.json::<Value>().await.unwrap()["id"], id1);
    let r3 = post(json!({"to": ["alice"], "content": "different"})).await;
    assert_eq!(r3.status(), 409);
    assert_eq!(r3.json::<Value>().await.unwrap()["error"]["code"], "IDEMPOTENCY_KEY_REUSED");
    assert_eq!(e.fake.sends.lock().unwrap().len(), 2, "replay must not send again");

    let (s, g) = e.get(&format!("/v1/messages/{}", id1.as_str().unwrap()), &key).await;
    assert_eq!(s, 200);
    assert_eq!(g["state"], "sent");
    assert_eq!(g["attempt_log"].as_array().unwrap().len(), 1);

    // validation
    let (s, v, _) = e.post("/v1/messages", &key, json!({"content": "x"})).await;
    assert_eq!((s, v["error"]["code"].as_str()), (400, Some("INVALID_RECIPIENTS")));
    let (s, v, _) = e.post("/v1/messages", &key, json!({"to": ["a"], "content": "x".repeat(2049)})).await;
    assert_eq!((s, v["error"]["code"].as_str()), (400, Some("CONTENT_TOO_LONG")));
    // split: over-length text becomes several "(i/n)" messages, none truncated
    let before = e.fake.sends.lock().unwrap().len();
    let long = format!("{}\n{}\n{}", "a".repeat(1500), "b".repeat(1500), "c".repeat(1500));
    let (s, v, _) = e.post("/v1/messages?wait=5", &key, json!({"to": ["a"], "content": long, "split": true})).await;
    assert_eq!(s, 202, "{v}");
    assert_eq!(v["parts"].as_array().map(|a| a.len()), Some(3), "{v}");
    for _ in 0..50 {
        if e.fake.sends.lock().unwrap().len() >= before + 3 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(e.fake.sends.lock().unwrap().len(), before + 3, "all three parts sent");
    let (s, _, _) = e.post("/v1/messages", "Bearer wk_live_nope", json!({"to": ["a"], "content": "x"})).await;
    assert_eq!(s, 401);
}

#[tokio::test]
async fn expired_token_is_refreshed_once_and_send_succeeds() {
    let e = env().await;
    let (_, key) = e.app(json!({})).await;
    // verify() used tok1 but the gateway's own cache is cold: first send fetches tok1? make it expire.
    *e.fake.expire_first_send.lock().unwrap() = true;
    let before = e.fake.tokens.load(SeqCst);
    let (_, m, _) = e.post("/v1/messages?wait=5", &key, json!({"to": ["alice"], "content": "hi"})).await;
    assert_eq!(m["state"], "sent", "{m}");
    assert!(e.fake.tokens.load(SeqCst) >= before + 2);
    assert_eq!(m["attempts"], 1, "token retry happens inside one attempt");
}

#[tokio::test]
async fn partial_and_permanent_failure_and_retry() {
    let e = env().await;
    let (_, key) = e.app(json!({})).await;
    let (_, m, _) = e.post("/v1/messages?wait=5", &key, json!({"to": ["alice", "ghost"], "content": "hi"})).await;
    assert_eq!(m["state"], "partial");
    assert_eq!(m["invalid_recipients"], json!(["ghost"]));
    assert_eq!(m["error"]["code"], "PARTIAL_DELIVERED");

    *e.fake.send_error.lock().unwrap() = Some(60020);
    let (_, m, _) = e.post("/v1/messages?wait=5", &key, json!({"to": ["alice"], "content": "x"})).await;
    assert_eq!(m["state"], "failed");
    assert_eq!(m["error"]["code"], "IP_NOT_TRUSTED");
    assert!(m["error"]["fix"].as_str().unwrap().contains("可信 IP"));
    let id = m["id"].as_str().unwrap().to_string();

    // fix upstream, replay the dead letter
    *e.fake.send_error.lock().unwrap() = None;
    let (s, _, _) = e.post(&format!("/v1/messages/{id}/retry"), &key, json!({})).await;
    assert_eq!(s, 202);
    eventually(|| e.fake.sends.lock().unwrap().iter().any(|b| b["text"]["content"] == "x")).await;
    let mut state = String::new();
    for _ in 0..100 {
        let (_, g) = e.get(&format!("/v1/messages/{id}"), &key).await;
        state = g["state"].as_str().unwrap().to_string();
        if state == "sent" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert_eq!(state, "sent");
}

#[tokio::test]
async fn transient_errors_retry_then_go_dead() {
    let e = env().await;
    let (_, key) = e.app(json!({})).await;
    *e.fake.send_error.lock().unwrap() = Some(-1);
    let (_, m, _) = e.post("/v1/messages?wait=10", &key, json!({"to": ["alice"], "content": "x"})).await;
    assert_eq!(m["state"], "dead", "{m}");
    assert_eq!(m["attempts"], 5);
    assert_eq!(m["error"]["code"], "UPSTREAM_BUSY");
}

#[tokio::test]
async fn recipient_and_key_rate_limits() {
    let e = env().await;
    let (id, key) = e.app(json!({})).await;
    for _ in 0..20 {
        let (s, _, _) = e.post("/v1/messages", &key, json!({"to": ["bob"], "content": "x"})).await;
        assert_eq!(s, 202);
    }
    let (s, v, h) = e.post("/v1/messages", &key, json!({"to": ["bob"], "content": "x"})).await;
    assert_eq!((s, v["error"]["code"].as_str()), (429, Some("RECIPIENT_RATE_LIMITED")));
    assert_eq!(h["retry-after"], "60");
    // another key with a tiny limit
    let (_, k2, _) = e.post(&format!("/admin/v1/apps/{id}/keys"), ADMIN, json!({"name": "tiny", "rate_limit_per_min": 1})).await;
    let tiny = format!("Bearer {}", k2["key"].as_str().unwrap());
    let (s, _, _) = e.post("/v1/messages", &tiny, json!({"to": ["carol"], "content": "x"})).await;
    assert_eq!(s, 202);
    let (s, v, _) = e.post("/v1/messages", &tiny, json!({"to": ["dave"], "content": "x"})).await;
    assert_eq!((s, v["error"]["code"].as_str()), (429, Some("RATE_LIMITED")));
    // revoke
    let kid = k2["id"].as_str().unwrap();
    let r = e.c.delete(format!("{}/admin/v1/keys/{kid}", e.gw)).header("authorization", ADMIN).send().await.unwrap();
    assert_eq!(r.status(), 204);
    let (s, v, _) = e.post("/v1/messages", &tiny, json!({"to": ["x"], "content": "x"})).await;
    assert_eq!((s, v["error"]["code"].as_str()), (401, Some("KEY_REVOKED")));
}

#[tokio::test]
async fn media_upload_send_and_reuse_wecom_media_id() {
    let e = env().await;
    let (_, key) = e.app(json!({})).await;
    let part = reqwest::multipart::Part::bytes(PNG.to_vec()).file_name("a.png").mime_str("image/png").unwrap();
    let r = e.c.post(format!("{}/v1/media", e.gw)).header("authorization", &key).multipart(reqwest::multipart::Form::new().part("file", part)).send().await.unwrap();
    assert_eq!(r.status(), 201);
    let m: Value = r.json().await.unwrap();
    assert_eq!(m["kind"], "image");
    let mid = m["id"].as_str().unwrap();
    for _ in 0..2 {
        let (_, v, _) = e.post("/v1/messages?wait=5", &key, json!({"to": ["alice"], "type": "image", "media_id": mid})).await;
        assert_eq!(v["state"], "sent", "{v}");
    }
    assert_eq!(e.fake.uploads.load(SeqCst), 1, "WeCom media_id is cached");
    let sent = e.fake.sends.lock().unwrap().last().unwrap().clone();
    assert_eq!(sent["msgtype"], "image");
    assert_eq!(sent["image"]["media_id"], "WMEDIA1");
    // kind mismatch + unknown media + too large
    let (s, v, _) = e.post("/v1/messages", &key, json!({"to": ["alice"], "type": "voice", "media_id": mid})).await;
    assert_eq!((s, v["error"]["code"].as_str()), (400, Some("MEDIA_KIND_MISMATCH")));
    let (s, v, _) = e.post("/v1/messages", &key, json!({"to": ["alice"], "type": "file", "media_id": "med_nope"})).await;
    assert_eq!((s, v["error"]["code"].as_str()), (404, Some("MEDIA_NOT_FOUND")));
    let big = reqwest::multipart::Part::bytes(vec![0u8; 3 * 1024 * 1024]).file_name("a.amr");
    let r = e.c.post(format!("{}/v1/media", e.gw)).header("authorization", &key).multipart(reqwest::multipart::Form::new().part("file", big)).send().await.unwrap();
    assert_eq!(r.status(), 413);
    // download round trip
    let r = e.c.get(format!("{}/v1/media/{mid}", e.gw)).header("authorization", &key).send().await.unwrap();
    assert_eq!(r.bytes().await.unwrap().as_ref(), PNG);
}

fn now_ts() -> String {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs().to_string()
}

fn cb_post(c: &Crypto, xml: &str, ts: &str, nonce: &str) -> (String, String) {
    let enc = c.encrypt(xml.as_bytes());
    let sig = c.signature(ts, nonce, &enc);
    (format!("/cb/APP?msg_signature={sig}&timestamp={ts}&nonce={nonce}"), format!("<xml><ToUserName><![CDATA[{CORP}]]></ToUserName><Encrypt><![CDATA[{enc}]]></Encrypt><AgentID><![CDATA[1000002]]></AgentID></xml>"))
}

#[tokio::test]
async fn callback_verify_receive_dedup_webhook_retry_and_media() {
    let e = env().await;
    let (id, key) = e
        .app(json!({"callback_token": CB_TOKEN, "callback_aes_key": AES, "event_webhook_url": e.hook_url.clone(), "event_webhook_secret": "hooksecret"}))
        .await;
    let c = Crypto::new(CB_TOKEN, AES, CORP).unwrap();

    // URL verification
    let echo = c.encrypt(b"echo-plain");
    let ts = now_ts();
    let sig = c.signature(&ts, "n1", &echo);
    let url = format!("{}/cb/{id}", e.gw);
    let r = e.c.get(&url).query(&[("msg_signature", sig.as_str()), ("timestamp", ts.as_str()), ("nonce", "n1"), ("echostr", echo.as_str())]).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.text().await.unwrap(), "echo-plain");
    let r = e.c.get(&url).query(&[("msg_signature", "bad"), ("timestamp", ts.as_str()), ("nonce", "n1"), ("echostr", echo.as_str())]).send().await.unwrap();
    assert_eq!(r.status(), 403);
    // replayed signature with a stale timestamp is refused too
    let old = (ts.parse::<i64>().unwrap() - 3600).to_string();
    let sig_old = c.signature(&old, "n1", &echo);
    let r = e.c.get(&url).query(&[("msg_signature", sig_old.as_str()), ("timestamp", old.as_str()), ("nonce", "n1"), ("echostr", echo.as_str())]).send().await.unwrap();
    assert_eq!(r.status(), 403);

    // text event; webhook fails twice, then succeeds
    e.hook.fail_first.store(2, SeqCst);
    let xml = "<xml><ToUserName><![CDATA[wxTESTCORP]]></ToUserName><FromUserName><![CDATA[alice]]></FromUserName><CreateTime>1700000000</CreateTime><MsgType><![CDATA[text]]></MsgType><Content><![CDATA[你好 <b>&</b>]]></Content><MsgId>9001</MsgId><AgentID>1000002</AgentID></xml>";
    let (path, body) = cb_post(&c, xml, &now_ts(), "n2");
    let path = path.replace("/cb/APP", &format!("/cb/{id}"));
    let r = e.c.post(format!("{}{}", e.gw, path)).body(body.clone()).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.text().await.unwrap(), "success");
    // WeCom retry of the same MsgId must not duplicate
    let r = e.c.post(format!("{}{}", e.gw, path)).body(body).send().await.unwrap();
    assert_eq!(r.status(), 200);
    eventually(|| e.hook.got.lock().unwrap().len() == 1).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(e.hook.got.lock().unwrap().len(), 1, "deduplicated");
    let (headers, body) = e.hook.got.lock().unwrap()[0].clone();
    let ev: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(ev["msg_type"], "text");
    assert_eq!(ev["from_user"], "alice");
    assert_eq!(ev["content"], "你好 <b>&</b>");
    let sig_h = headers["x-wecom-gateway-signature"].to_str().unwrap();
    let (t, v1) = sig_h.split_once(",v1=").unwrap();
    let ts = t.strip_prefix("t=").unwrap();
    assert_eq!(v1, gateway::secure::hmac_sha256_hex(b"hooksecret", format!("{ts}.{body}").as_bytes()));

    // tampered signature rejected
    let (path, body) = cb_post(&c, xml, &now_ts(), "n3");
    let path = path.replace("/cb/APP", &format!("/cb/{id}")).replace("msg_signature=", "msg_signature=0");
    let r = e.c.post(format!("{}{}", e.gw, path)).body(body).send().await.unwrap();
    assert_eq!(r.status(), 403);

    // image message: media fetched, stored, exposed in the event and downloadable
    let img = "<xml><FromUserName><![CDATA[alice]]></FromUserName><CreateTime>1700000001</CreateTime><MsgType><![CDATA[image]]></MsgType><PicUrl><![CDATA[http://x]]></PicUrl><MediaId><![CDATA[MID123]]></MediaId><MsgId>9002</MsgId><AgentID>1000002</AgentID></xml>";
    let (path, body) = cb_post(&c, img, &now_ts(), "n4");
    let path = path.replace("/cb/APP", &format!("/cb/{id}"));
    assert_eq!(e.c.post(format!("{}{}", e.gw, path)).body(body).send().await.unwrap().status(), 200);
    eventually(|| e.hook.got.lock().unwrap().len() == 2).await;
    let ev: Value = serde_json::from_str(&e.hook.got.lock().unwrap()[1].1).unwrap();
    assert_eq!(ev["media"]["kind"], "image");
    assert_eq!(ev["media"]["filename"], "in.png");
    let dl = ev["media"]["download_url"].as_str().unwrap();
    let r = e.c.get(format!("{}{}", e.gw, dl)).header("authorization", &key).send().await.unwrap();
    assert_eq!(r.bytes().await.unwrap().as_ref(), PNG);

    // pull mode lists both events
    let (s, v) = e.get("/v1/events", &key).await;
    assert_eq!(s, 200);
    assert_eq!(v["events"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn dead_webhook_event_can_be_replayed() {
    let e = env().await;
    let (id, key) = e.app(json!({"callback_token": CB_TOKEN, "callback_aes_key": AES, "event_webhook_url": e.hook_url.clone()})).await;
    let c = Crypto::new(CB_TOKEN, AES, CORP).unwrap();
    e.hook.fail_first.store(100, SeqCst);
    let xml = "<xml><FromUserName>bob</FromUserName><CreateTime>1</CreateTime><MsgType>text</MsgType><Content>x</Content><MsgId>77</MsgId></xml>";
    let (path, body) = cb_post(&c, xml, &now_ts(), "n");
    let path = path.replace("/cb/APP", &format!("/cb/{id}"));
    e.c.post(format!("{}{}", e.gw, path)).body(body).send().await.unwrap();
    let mut evid = String::new();
    for _ in 0..200 {
        let (_, v) = e.get("/v1/events", &key).await;
        if v["events"][0]["state"] == "dead" {
            evid = v["events"][0]["event_id"].as_str().unwrap().to_string();
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(!evid.is_empty(), "event should go dead after max attempts");
    e.hook.fail_first.store(0, SeqCst);
    let (s, _, _) = e.post(&format!("/v1/events/{evid}/replay"), &key, json!({})).await;
    assert_eq!(s, 202);
    eventually(|| e.hook.got.lock().unwrap().len() == 1).await;
}

#[tokio::test]
async fn health_and_metrics() {
    let e = env().await;
    assert_eq!(e.c.get(format!("{}/healthz", e.gw)).send().await.unwrap().status(), 200);
    let oa: Value = e.c.get(format!("{}/openapi.json", e.gw)).send().await.unwrap().json().await.unwrap();
    assert_eq!(oa["openapi"], "3.0.3");
    assert!(oa["paths"]["/v1/messages"]["post"].is_object() && oa["paths"]["/hook/{source}"].is_object());
    assert_eq!(e.c.get(format!("{}/readyz", e.gw)).send().await.unwrap().status(), 200);
    let m = e.c.get(format!("{}/metrics", e.gw)).send().await.unwrap().text().await.unwrap();
    assert!(m.contains("wecom_gateway_outbox_queued 0"));
}

// ---------------------------------------------------------------- robot channel

async fn f_webhook(State(f): State<F>, Query(q): Query<HashMap<String, String>>, Json(body): Json<Value>) -> Json<Value> {
    if q.get("key").map(String::as_str) == Some("deadbeef-dead") {
        return Json(json!({"errcode": 93000, "errmsg": "invalid webhook url"}));
    }
    f.sends.lock().unwrap().push(json!({"robot": q.get("key"), "body": body}));
    Json(json!({"errcode": 0, "errmsg": "ok"}))
}

#[tokio::test]
async fn group_robot_channel() {
    // dedicated env so the fake also serves /webhook/send
    let fake: F = Default::default();
    let fa = Router::new().route("/cgi-bin/webhook/send", post(f_webhook)).with_state(fake.clone());
    let base = serve(fa).await;
    let tmp = tempfile::tempdir().unwrap();
    let cfg = Config::for_test(format!("sqlite://{}?mode=rwc", tmp.path().join("t.db").display()), tmp.path().join("media"), format!("{base}/cgi-bin"));
    let st = AppState::new(cfg).await.unwrap();
    spawn_workers(&st);
    let gw = serve(api::router(st.clone())).await;
    let e = Env { gw, fake: fake.clone(), hook: Default::default(), hook_url: String::new(), st, c: reqwest::Client::new(), _tmp: tmp };

    let (s, v, _) = e.post("/admin/v1/apps", ADMIN, json!({"kind": "robot", "name": "r", "webhook_url": "https://evil.example/hook?key=abcdefgh1234"})).await;
    assert_eq!((s, v["error"]["code"].as_str()), (400, Some("INVALID_WEBHOOK")));
    let url = format!("{base}/cgi-bin/webhook/send?key=abcdef12-3456");
    let (s, app, _) = e.post("/admin/v1/apps", ADMIN, json!({"kind": "robot", "name": "r", "webhook_url": url})).await;
    assert_eq!(s, 201, "{app}");
    assert_eq!(app["kind"], "robot");
    assert!(!app.to_string().contains("abcdef12"), "webhook key must not be echoed");
    let id = app["id"].as_str().unwrap();
    let (_, key, _) = e.post(&format!("/admin/v1/apps/{id}/keys"), ADMIN, json!({"name": "k"})).await;
    let key = format!("Bearer {}", key["key"].as_str().unwrap());
    let (_, m, _) = e.post("/v1/messages?wait=5", &key, json!({"type": "markdown", "content": "**hi**"})).await;
    assert_eq!(m["state"], "sent", "{m}");
    assert_eq!(fake.sends.lock().unwrap()[0]["body"]["markdown"]["content"], "**hi**");
    let (s, v, _) = e.post("/v1/messages", &key, json!({"type": "textcard", "title": "t", "description": "d", "url": "https://x.example"})).await;
    assert_eq!((s, v["error"]["code"].as_str()), (400, Some("UNSUPPORTED_FOR_ROBOT")));
    let (s, v, _) = e.post(&format!("/admin/v1/apps/{id}/verify"), ADMIN, json!({})).await;
    assert_eq!((s, v["error"]["code"].as_str()), (409, Some("NOT_SUPPORTED_FOR_ROBOT")));
    // an invalid robot key marks the channel invalid
    let bad = format!("{base}/cgi-bin/webhook/send?key=deadbeef-dead");
    let (_, app2, _) = e.post("/admin/v1/apps", ADMIN, json!({"kind": "robot", "name": "bad", "webhook_url": bad})).await;
    let id2 = app2["id"].as_str().unwrap();
    let (_, k2, _) = e.post(&format!("/admin/v1/apps/{id2}/keys"), ADMIN, json!({"name": "k"})).await;
    let k2 = format!("Bearer {}", k2["key"].as_str().unwrap());
    let (_, m, _) = e.post("/v1/messages?wait=5", &k2, json!({"content": "x"})).await;
    assert_eq!(m["state"], "failed");
    assert_eq!(m["error"]["code"], "INVALID_WEBHOOK");
    let (_, a, _) = (0, e.get(&format!("/admin/v1/apps/{id2}"), ADMIN).await.1, 0);
    assert_eq!(a["status"], "invalid");
}

// ---------------------------------------------------------------- console accounts

fn cookie_of(r: &reqwest::Response) -> String {
    r.headers().get_all("set-cookie").iter().filter_map(|v| v.to_str().ok()).map(|v| v.split(';').next().unwrap().to_string()).find(|c| c.starts_with("wg_session=") && c.len() > 12).unwrap_or_default()
}

#[tokio::test]
async fn console_accounts_sessions_and_scoping() {
    let e = env().await;
    let c = &e.c;
    let url = |p: &str| format!("{}{}", e.gw, p);
    let cfg: Value = c.get(url("/auth/config")).send().await.unwrap().json().await.unwrap();
    assert_eq!(cfg["first_user"], true);

    let r = c.post(url("/auth/register")).json(&json!({"email": "a@x.io", "password": "short"})).send().await.unwrap();
    assert_eq!(r.status(), 400);
    let r = c.post(url("/auth/register")).json(&json!({"email": "A@x.io", "password": "correct-horse-1"})).send().await.unwrap();
    assert_eq!(r.status(), 201);
    let owner = cookie_of(&r);
    assert!(r.headers()["set-cookie"].to_str().unwrap().contains("HttpOnly"));
    assert_eq!(r.json::<Value>().await.unwrap()["role"], "superadmin");
    let r = c.post(url("/auth/register")).json(&json!({"email": "b@x.io", "password": "correct-horse-2"})).send().await.unwrap();
    let member = cookie_of(&r);
    assert_eq!(r.json::<Value>().await.unwrap()["role"], "member");
    let r = c.post(url("/auth/register")).json(&json!({"email": "a@x.io", "password": "correct-horse-1"})).send().await.unwrap();
    assert_eq!(r.status(), 409);

    // CSRF header required for cookie auth
    let r = c.get(url("/auth/me")).header("cookie", &owner).send().await.unwrap();
    assert_eq!(r.status(), 403);
    let r = c.get(url("/auth/me")).header("cookie", &owner).header("x-requested-with", "wecom-gateway").send().await.unwrap();
    assert_eq!(r.json::<Value>().await.unwrap()["email"], "a@x.io");

    // member creates an app; owner sees it; a second member would not
    let mk = |cookie: &str, path: &str, body: Value| {
        c.post(url(path)).header("cookie", cookie.to_string()).header("x-requested-with", "wecom-gateway").json(&body).send()
    };
    let r = mk(&member, "/admin/v1/apps", json!({"name": "m", "corp_id": CORP, "agent_id": 5, "secret": "s"})).await.unwrap();
    assert_eq!(r.status(), 201);
    let app_id = r.json::<Value>().await.unwrap()["id"].as_str().unwrap().to_string();
    let list = |cookie: String| {
        let c = c.clone();
        let u = url("/admin/v1/apps");
        async move { c.get(u).header("cookie", cookie).header("x-requested-with", "wecom-gateway").send().await.unwrap().json::<Value>().await.unwrap()["apps"].as_array().unwrap().len() }
    };
    assert_eq!(list(owner.clone()).await, 1);
    assert_eq!(list(member.clone()).await, 1);
    // owner-created app is invisible to the member
    let r = mk(&owner, "/admin/v1/apps", json!({"name": "o", "corp_id": CORP, "agent_id": 6, "secret": "s"})).await.unwrap();
    let oid = r.json::<Value>().await.unwrap()["id"].as_str().unwrap().to_string();
    assert_eq!(list(owner.clone()).await, 2);
    assert_eq!(list(member.clone()).await, 1);
    let r = c.get(url(&format!("/admin/v1/apps/{oid}"))).header("cookie", &member).header("x-requested-with", "wecom-gateway").send().await.unwrap();
    assert_eq!(r.status(), 404);
    let r = mk(&member, &format!("/admin/v1/apps/{oid}/keys"), json!({"name": "k"})).await.unwrap();
    assert_eq!(r.status(), 404);
    let r = c.get(url(&format!("/admin/v1/apps/{app_id}"))).header("cookie", &member).header("x-requested-with", "wecom-gateway").send().await.unwrap();
    assert_eq!(r.status(), 200);

    // login / logout
    let r = c.post(url("/auth/login")).json(&json!({"email": "a@x.io", "password": "wrong-password"})).send().await.unwrap();
    assert_eq!(r.status(), 401);
    let r = c.post(url("/auth/login")).json(&json!({"email": "a@x.io", "password": "correct-horse-1"})).send().await.unwrap();
    assert_eq!(r.status(), 200);
    let again = cookie_of(&r);
    let r = c.post(url("/auth/logout")).header("cookie", &again).send().await.unwrap();
    assert_eq!(r.status(), 204);
    let r = c.get(url("/auth/me")).header("cookie", &again).header("x-requested-with", "wecom-gateway").send().await.unwrap();
    assert_eq!(r.status(), 401);
    // throttle after repeated failures
    for _ in 0..10 {
        c.post(url("/auth/login")).json(&json!({"email": "victim@x.io", "password": "nope-nope-nope"})).send().await.unwrap();
    }
    let r = c.post(url("/auth/login")).json(&json!({"email": "victim@x.io", "password": "nope-nope-nope"})).send().await.unwrap();
    assert_eq!(r.status(), 429);
    // the admin token still works
    let (s, _) = e.get("/admin/v1/apps", ADMIN).await;
    assert_eq!(s, 200);
}

// ---------------------------------------------------------------- OIDC against a fake IdP (HS256 id_token)

#[derive(Default)]
struct Idp {
    base: Mutex<String>,
    nonce: Mutex<String>,
    sub: Mutex<String>,
    email: Mutex<String>,
    verifier_seen: Mutex<bool>,
}

fn b64u(b: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}

async fn idp_disco(State(i): State<Arc<Idp>>) -> Json<Value> {
    let b = i.base.lock().unwrap().clone();
    Json(json!({"issuer": b, "authorization_endpoint": format!("{b}/authorize"), "token_endpoint": format!("{b}/token"), "jwks_uri": format!("{b}/jwks"),
        "response_types_supported": ["code"], "subject_types_supported": ["public"], "id_token_signing_alg_values_supported": ["HS256"]}))
}
async fn idp_jwks() -> Json<Value> {
    Json(json!({"keys": []}))
}
async fn idp_token(State(i): State<Arc<Idp>>, body: String) -> Json<Value> {
    use hmac::{Hmac, Mac};
    if body.contains("code_verifier=") {
        *i.verifier_seen.lock().unwrap() = true;
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let header = b64u(br#"{"alg":"HS256","typ":"JWT"}"#);
    let payload = b64u(
        json!({"iss": i.base.lock().unwrap().clone(), "sub": i.sub.lock().unwrap().clone(), "aud": "gw-client", "exp": now + 600, "iat": now,
            "nonce": i.nonce.lock().unwrap().clone(), "email": i.email.lock().unwrap().clone(), "email_verified": true})
        .to_string()
        .as_bytes(),
    );
    let mut m = <Hmac<sha2::Sha256> as Mac>::new_from_slice(b"gw-client-secret").unwrap();
    m.update(format!("{header}.{payload}").as_bytes());
    let sig = b64u(&m.finalize().into_bytes());
    Json(json!({"access_token": "at", "token_type": "Bearer", "expires_in": 3600, "id_token": format!("{header}.{payload}.{sig}")}))
}

#[tokio::test]
async fn oidc_login_flow_and_binding_policy() {
    let idp: Arc<Idp> = Default::default();
    let base = serve(Router::new().route("/.well-known/openid-configuration", get(idp_disco)).route("/jwks", get(idp_jwks)).route("/token", post(idp_token)).with_state(idp.clone())).await;
    *idp.base.lock().unwrap() = base.clone();
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = Config::for_test(format!("sqlite://{}?mode=rwc", tmp.path().join("t.db").display()), tmp.path().join("media"), "http://127.0.0.1:1/cgi-bin".into());
    cfg.oidc = Some(gateway::config::OidcCfg {
        issuer: base.clone(),
        client_id: "gw-client".into(),
        client_secret: "gw-client-secret".into(),
        redirect_url: "http://gw.test/auth/oidc/callback".into(),
        scopes: vec!["openid".into(), "email".into(), "profile".into()],
        provider_name: "Fake".into(),
        allowed_domains: vec![],
        admin_emails: vec![],
        auto_create: true,
        link_by_email: false,
    });
    let st = AppState::new(cfg).await.unwrap();
    let gw = serve(api::router(st.clone())).await;
    let c = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();

    let conf: Value = c.get(format!("{gw}/auth/config")).send().await.unwrap().json().await.unwrap();
    assert_eq!(conf["oidc"]["name"], "Fake");

    async fn login(c: &reqwest::Client, gw: &str, idp: &Idp, sub: &str, email: &str) -> reqwest::Response {
        let r = c.get(format!("{gw}/auth/oidc/login")).send().await.unwrap();
        assert_eq!(r.status(), 303, "{:?}", r.text().await);
        let loc = r.headers()["location"].to_str().unwrap().to_string();
        let url = url::Url::parse(&loc).unwrap();
        let q: HashMap<String, String> = url.query_pairs().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        assert!(q["code_challenge"].len() > 20 && q["code_challenge_method"] == "S256", "PKCE");
        assert_eq!(q["client_id"], "gw-client");
        *idp.nonce.lock().unwrap() = q["nonce"].clone();
        *idp.sub.lock().unwrap() = sub.into();
        *idp.email.lock().unwrap() = email.into();
        let cookie = r.headers().get_all("set-cookie").iter().find_map(|v| v.to_str().ok().filter(|v| v.starts_with("wg_oidc="))).unwrap().split(';').next().unwrap().to_string();
        c.get(format!("{gw}/auth/oidc/callback")).query(&[("code", "c1"), ("state", q["state"].as_str())]).header("cookie", cookie).send().await.unwrap()
    }

    let r = login(&c, &gw, &idp, "sub-1", "Sso@Corp.io").await;
    assert_eq!(r.status(), 303);
    assert!(*idp.verifier_seen.lock().unwrap(), "PKCE verifier sent to token endpoint");
    let cookie = cookie_of(&r);
    assert!(!cookie.is_empty(), "session cookie issued: {:?}", r.headers());
    let me: Value = c.get(format!("{gw}/auth/me")).header("cookie", &cookie).header("x-requested-with", "wecom-gateway").send().await.unwrap().json().await.unwrap();
    assert_eq!((me["email"].as_str(), me["role"].as_str()), (Some("sso@corp.io"), Some("superadmin")));
    // same identity again -> same user, no duplicate
    let r = login(&c, &gw, &idp, "sub-1", "sso@corp.io").await;
    assert!(!cookie_of(&r).is_empty());
    assert_eq!(st.db.count("SELECT COUNT(*) FROM users", vec![]).await.unwrap(), 1);
    // a new subject with an existing email is refused unless link_by_email is on
    let r = login(&c, &gw, &idp, "sub-2", "sso@corp.io").await;
    assert!(cookie_of(&r).is_empty());
    assert!(r.headers()["location"].to_str().unwrap().contains("login_error=account_exists"));
    // new person is auto-created as member
    let r = login(&c, &gw, &idp, "sub-3", "other@corp.io").await;
    let ck = cookie_of(&r);
    let me: Value = c.get(format!("{gw}/auth/me")).header("cookie", &ck).header("x-requested-with", "wecom-gateway").send().await.unwrap().json().await.unwrap();
    assert_eq!(me["role"], "member");
    // forged state is rejected
    let r = c.get(format!("{gw}/auth/oidc/callback")).query(&[("code", "c1"), ("state", "x")]).header("cookie", "wg_oidc=00.00").send().await.unwrap();
    assert!(r.headers()["location"].to_str().unwrap().contains("login_error=state_missing"));
}

#[tokio::test]
async fn console_is_embedded() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = Config::for_test(format!("sqlite://{}?mode=rwc", tmp.path().join("t.db").display()), tmp.path().join("media"), "http://127.0.0.1:1/cgi-bin".into());
    let gw = serve(api::router(AppState::new(cfg).await.unwrap())).await;
    let r = reqwest::get(format!("{gw}/")).await.unwrap();
    assert_eq!(r.status(), 200);
    assert!(r.text().await.unwrap().contains("<title>WeNexus</title>"));
    let r = reqwest::get(format!("{gw}/console/app.js")).await.unwrap();
    assert!(r.headers()["content-type"].to_str().unwrap().contains("javascript"));
    assert_eq!(reqwest::get(format!("{gw}/console/nope.js")).await.unwrap().status(), 404);
}

#[tokio::test]
async fn settings_users_audit_and_ssrf_guard() {
    let e = env().await;
    let c = &e.c;
    let url = |p: &str| format!("{}{}", e.gw, p);
    let reg = |email: &str| c.post(url("/auth/register")).json(&json!({"email": email, "password": "correct-horse-1"})).send();
    let owner = cookie_of(&reg("o@x.io").await.unwrap());
    let r = reg("m@x.io").await.unwrap();
    let member = cookie_of(&r);
    let mid = r.json::<Value>().await.unwrap()["id"].as_str().unwrap().to_string();
    let call = |m: reqwest::Method, cookie: &str, path: &str, body: Option<Value>| {
        let mut rb = c.request(m, url(path)).header("cookie", cookie.to_string()).header("x-requested-with", "wecom-gateway");
        if let Some(b) = body {
            rb = rb.json(&b);
        }
        rb.send()
    };
    use reqwest::Method as M;
    // owner-only endpoints
    for p in ["/admin/v1/settings", "/admin/v1/users", "/admin/v1/audit", "/admin/v1/system"] {
        assert_eq!(call(M::GET, &member, p, None).await.unwrap().status(), 403, "{p}");
        assert_eq!(call(M::GET, &owner, p, None).await.unwrap().status(), 200, "{p}");
    }
    let sys: Value = call(M::GET, &owner, "/admin/v1/system", None).await.unwrap().json().await.unwrap();
    assert!(!sys.to_string().contains("secret"), "system view must not expose secrets");
    // validation + local login cannot be disabled without SSO
    assert_eq!(call(M::PUT, &owner, "/admin/v1/settings", Some(json!({"session_days": 0}))).await.unwrap().status(), 400);
    assert_eq!(call(M::PUT, &owner, "/admin/v1/settings", Some(json!({"local_login_enabled": false}))).await.unwrap().status(), 409);
    // closing registration takes effect immediately
    let r = call(M::PUT, &owner, "/admin/v1/settings", Some(json!({"allow_registration": false, "recipient_limit_per_min": 5}))).await.unwrap();
    assert_eq!(r.json::<Value>().await.unwrap()["settings"]["recipient_limit_per_min"], 5);
    assert_eq!(reg("z@x.io").await.unwrap().status(), 403);
    let cfg: Value = c.get(url("/auth/config")).send().await.unwrap().json().await.unwrap();
    assert_eq!(cfg["registration"], false);
    // SSRF guard: member cannot aim the event webhook at internal addresses, owner can
    let body = |u: &str| json!({"name": "h", "corp_id": CORP, "agent_id": 7 + u.len() as i64, "secret": "s", "event_webhook_url": u});
    let r = call(M::POST, &member, "/admin/v1/apps", Some(body("http://127.0.0.1:9/x"))).await.unwrap();
    assert_eq!(r.status(), 403);
    assert_eq!(call(M::POST, &member, "/admin/v1/apps", Some(body("http://169.254.169.254/x"))).await.unwrap().status(), 403);
    assert_eq!(call(M::POST, &member, "/admin/v1/apps", Some(body("file:///etc/passwd"))).await.unwrap().status(), 400);
    assert_eq!(call(M::POST, &member, "/admin/v1/apps", Some(body("https://hooks.example.com/x"))).await.unwrap().status(), 201);
    assert_eq!(call(M::POST, &owner, "/admin/v1/apps", Some(body("http://127.0.0.1:9/x"))).await.unwrap().status(), 201);
    // disabling a user kills their session; last owner is protected
    assert_eq!(call(M::PATCH, &owner, &format!("/admin/v1/users/{mid}"), Some(json!({"disabled": true}))).await.unwrap().status(), 200);
    assert_eq!(call(M::GET, &member, "/auth/me", None).await.unwrap().status(), 401);
    let r = c.post(url("/auth/login")).json(&json!({"email": "m@x.io", "password": "correct-horse-1"})).send().await.unwrap();
    assert_eq!(r.status(), 403);
    let me: Value = call(M::GET, &owner, "/auth/me", None).await.unwrap().json().await.unwrap();
    let oid = me["id"].as_str().unwrap().to_string();
    assert_eq!(call(M::PATCH, &owner, &format!("/admin/v1/users/{oid}"), Some(json!({"role": "member"}))).await.unwrap().status(), 409);
    assert_eq!(call(M::DELETE, &owner, &format!("/admin/v1/users/{oid}"), None).await.unwrap().status(), 409);
    // audit log records who did what
    let a: Value = call(M::GET, &owner, "/admin/v1/audit", None).await.unwrap().json().await.unwrap();
    let acts: Vec<String> = a["audit"].as_array().unwrap().iter().map(|x| x["action"].as_str().unwrap().to_string()).collect();
    assert!(acts.contains(&"settings.update".to_string()) && acts.contains(&"user.update".to_string()) && acts.contains(&"app.create".to_string()), "{acts:?}");
    assert!(a["audit"][0]["actor"].is_string());
}

#[tokio::test]
async fn oidc_configured_from_console_hot_reload() {
    let idp: Arc<Idp> = Default::default();
    let base = serve(Router::new().route("/.well-known/openid-configuration", get(idp_disco)).route("/jwks", get(idp_jwks)).route("/token", post(idp_token)).with_state(idp.clone())).await;
    *idp.base.lock().unwrap() = base.clone();
    let tmp = tempfile::tempdir().unwrap();
    let db_url = format!("sqlite://{}?mode=rwc", tmp.path().join("t.db").display());
    let cfg = Config::for_test(db_url.clone(), tmp.path().join("media"), "http://127.0.0.1:1/cgi-bin".into());
    let st = AppState::new(cfg.clone()).await.unwrap();
    let gw = serve(api::router(st.clone())).await;
    let c = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
    let url = |p: &str| format!("{gw}{p}");
    let owner = cookie_of(&c.post(url("/auth/register")).json(&json!({"email": "o@x.io", "password": "correct-horse-1"})).send().await.unwrap());
    let member = cookie_of(&c.post(url("/auth/register")).json(&json!({"email": "m@x.io", "password": "correct-horse-2"})).send().await.unwrap());
    let call = |m: reqwest::Method, ck: &str, path: &str, body: Option<Value>| {
        let mut rb = c.request(m, url(path)).header("cookie", ck.to_string()).header("x-requested-with", "wecom-gateway");
        if let Some(b) = body {
            rb = rb.json(&b);
        }
        rb.send()
    };
    use reqwest::Method as M;
    let conf = || async { c.get(url("/auth/config")).send().await.unwrap().json::<Value>().await.unwrap() };
    assert!(conf().await["oidc"].is_null());
    assert_eq!(call(M::PUT, &member, "/admin/v1/oidc", Some(json!({}))).await.unwrap().status(), 403);
    assert_eq!(call(M::GET, &member, "/admin/v1/oidc", None).await.unwrap().status(), 403);

    let good = json!({"issuer": base, "client_id": "gw-client", "client_secret": "gw-client-secret", "redirect_url": "http://localhost/auth/oidc/callback", "provider_name": "Fake", "scopes": "openid email", "auto_create": true, "allowed_domains": "@corp.io", "admin_emails": "boss@corp.io"});
    // IdP that does not answer discovery is rejected, nothing is stored
    let mut bad = good.clone();
    bad["issuer"] = json!("http://127.0.0.1:1");
    assert_eq!(call(M::PUT, &owner, "/admin/v1/oidc", Some(bad)).await.unwrap().status(), 502);
    assert!(conf().await["oidc"].is_null());
    // plain http to a non-local host is refused
    let mut http = good.clone();
    http["issuer"] = json!("http://idp.example.com");
    assert_eq!(call(M::PUT, &owner, "/admin/v1/oidc", Some(http)).await.unwrap().status(), 400);
    // missing secret on first setup
    let mut nosecret = good.clone();
    nosecret.as_object_mut().unwrap().remove("client_secret");
    assert_eq!(call(M::PUT, &owner, "/admin/v1/oidc", Some(nosecret)).await.unwrap().status(), 400);

    let r = call(M::PUT, &owner, "/admin/v1/oidc", Some(good.clone())).await.unwrap();
    assert_eq!(r.status(), 200);
    let saved: Value = r.json().await.unwrap();
    assert_eq!(saved["source"], "console");
    assert!(!saved.to_string().contains("gw-client-secret"), "secret never returned");
    // hot reload: no restart needed
    assert_eq!(conf().await["oidc"]["name"], "Fake");
    let got: Value = call(M::GET, &owner, "/admin/v1/oidc", None).await.unwrap().json().await.unwrap();
    assert_eq!(got["config"]["client_secret_set"], true);
    assert_eq!(got["config"]["allowed_domains"], json!(["corp.io"]));
    assert!(!got.to_string().contains("gw-client-secret"));
    // stored encrypted
    let raw = st.db.one("SELECT v FROM settings WHERE k = 'oidc'", vec![]).await.unwrap().unwrap();
    assert!(!gateway::db::s(&raw, "v").contains("gw-client-secret"));
    // a restart (new AppState on the same DB) still has it and can decrypt it
    let st2 = AppState::new(cfg.clone()).await.unwrap();
    assert_eq!(st2.oidc().unwrap().client_secret, "gw-client-secret");
    // partial update keeps the secret
    let r = call(M::PUT, &owner, "/admin/v1/oidc", Some(json!({"provider_name": "Corp SSO"}))).await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(st.oidc().unwrap().client_secret, "gw-client-secret");
    assert_eq!(conf().await["oidc"]["name"], "Corp SSO");

    // the saved config really logs people in (allowed domain, admin email -> owner)
    let login = |sub: &str, email: &str| {
        let (c, gw, idp, sub, email) = (c.clone(), gw.clone(), idp.clone(), sub.to_string(), email.to_string());
        async move {
            let r = c.get(format!("{gw}/auth/oidc/login")).send().await.unwrap();
            assert_eq!(r.status(), 303);
            let loc = url::Url::parse(r.headers()["location"].to_str().unwrap()).unwrap();
            let q: HashMap<String, String> = loc.query_pairs().map(|(k, v)| (k.to_string(), v.to_string())).collect();
            *idp.nonce.lock().unwrap() = q["nonce"].clone();
            *idp.sub.lock().unwrap() = sub;
            *idp.email.lock().unwrap() = email;
            let ck = r.headers().get_all("set-cookie").iter().find_map(|v| v.to_str().ok().filter(|v| v.starts_with("wg_oidc="))).unwrap().split(';').next().unwrap().to_string();
            c.get(format!("{gw}/auth/oidc/callback")).query(&[("code", "c"), ("state", q["state"].as_str())]).header("cookie", ck).send().await.unwrap()
        }
    };
    let r = login("s1", "boss@corp.io").await;
    let ck = cookie_of(&r);
    assert!(!ck.is_empty());
    let me: Value = call(M::GET, &ck, "/auth/me", None).await.unwrap().json().await.unwrap();
    assert_eq!(me["role"], "owner");
    let r = login("s2", "x@evil.io").await;
    assert!(cookie_of(&r).is_empty());
    assert!(r.headers()["location"].to_str().unwrap().contains("domain_not_allowed"));

    // with SSO on, local login can be turned off; disabling SSO forces it back on
    assert_eq!(call(M::PUT, &owner, "/admin/v1/settings", Some(json!({"local_login_enabled": false}))).await.unwrap().status(), 200);
    assert_eq!(c.post(url("/auth/login")).json(&json!({"email": "o@x.io", "password": "correct-horse-1"})).send().await.unwrap().status(), 403);
    // (the owner session cookie is still valid)
    let r = call(M::PUT, &owner, "/admin/v1/oidc", Some(json!({"enabled": false}))).await.unwrap();
    assert_eq!(r.status(), 200);
    assert!(conf().await["oidc"].is_null());
    assert_eq!(c.post(url("/auth/login")).json(&json!({"email": "o@x.io", "password": "correct-horse-1"})).send().await.unwrap().status(), 200);
    assert_eq!(c.get(url("/auth/oidc/login")).send().await.unwrap().status(), 404);
    // restart keeps it disabled; reset removes the override
    assert!(AppState::new(cfg.clone()).await.unwrap().oidc().is_none());
    assert_eq!(call(M::DELETE, &owner, "/admin/v1/oidc", None).await.unwrap().status(), 200);
    let a: Value = call(M::GET, &owner, "/admin/v1/audit", None).await.unwrap().json().await.unwrap();
    let acts: String = a["audit"].as_array().unwrap().iter().map(|x| x["action"].as_str().unwrap().to_string()).collect::<Vec<_>>().join(",");
    assert!(acts.contains("oidc.update") && acts.contains("oidc.disable") && acts.contains("oidc.reset_to_env"), "{acts}");
    assert!(!a.to_string().contains("gw-client-secret"));
}


// ---------------------------------------------------------------- WeCom scan login, approval, superadmin

#[tokio::test]
async fn wecom_scan_login_approval_and_superadmin_rules() {
    let e = env().await;
    let c = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
    let url = |p: &str| format!("{}{}", e.gw, p);
    use reqwest::Method as M;
    let call = |m: M, ck: &str, path: &str, body: Option<Value>| {
        let mut rb = c.request(m, url(path)).header("cookie", ck.to_string()).header("x-requested-with", "wecom-gateway");
        if let Some(b) = body {
            rb = rb.json(&b);
        }
        rb.send()
    };
    let reg = |email: &str| c.post(url("/auth/register")).json(&json!({"email": email, "password": "correct-horse-1"})).send();
    let su = cookie_of(&reg("su@x.io").await.unwrap());
    let mem = cookie_of(&reg("m@x.io").await.unwrap());
    let me: Value = call(M::GET, &su, "/auth/me", None).await.unwrap().json().await.unwrap();
    assert_eq!(me["role"], "superadmin");
    let su_id = me["id"].as_str().unwrap().to_string();

    // config: superadmin only, bad secret rejected, nothing leaks
    let good = json!({"corp_id": CORP, "agent_id": 1000002, "secret": "s3cret", "require_approval": true, "notify": true, "redirect_url": "https://gw.test/auth/wecom/callback"});
    assert_eq!(call(M::PUT, &mem, "/admin/v1/wecom-login", Some(good.clone())).await.unwrap().status(), 403);
    assert_eq!(call(M::GET, &mem, "/admin/v1/wecom-login", None).await.unwrap().status(), 403);
    let mut bad = good.clone();
    bad["secret"] = json!("bad");
    assert_eq!(call(M::PUT, &su, "/admin/v1/wecom-login", Some(bad)).await.unwrap().status(), 400);
    let cfg0: Value = c.get(url("/auth/config")).send().await.unwrap().json().await.unwrap();
    assert!(cfg0["wecom"].is_null());
    let r = call(M::PUT, &su, "/admin/v1/wecom-login", Some(good.clone())).await.unwrap();
    assert_eq!(r.status(), 200);
    let saved = r.text().await.unwrap();
    assert!(!saved.contains("s3cret"));
    let cfg1: Value = c.get(url("/auth/config")).send().await.unwrap().json().await.unwrap();
    assert_eq!(cfg1["wecom"]["login_url"], "/auth/wecom/login");
    let raw = e.st.db.one("SELECT v FROM settings WHERE k = 'wecom_login'", vec![]).await.unwrap().unwrap();
    assert!(!gateway::db::s(&raw, "v").contains("s3cret"), "secret stored encrypted");

    // scan: returns (location, session cookie)
    let scan = |code: &str, bind_ck: Option<&str>| {
        let code = code.to_string();
        let bind_ck = bind_ck.map(String::from);
        let c = c.clone();
        let gw = e.gw.clone();
        async move {
            let mut rb = c.get(format!("{gw}/auth/wecom/login{}", if bind_ck.is_some() { "?bind=1" } else { "" }));
            if let Some(b) = &bind_ck {
                rb = rb.header("cookie", b.clone());
            }
            let r = rb.send().await.unwrap();
            assert_eq!(r.status(), 303, "login start");
            let loc = r.headers()["location"].to_str().unwrap().to_string();
            assert!(loc.starts_with("https://login.work.weixin.qq.com/wwlogin/sso/login?login_type=CorpApp&appid=wxTESTCORP&agentid=1000002&redirect_uri="), "{loc}");
            let state = loc.split("state=").nth(1).unwrap().to_string();
            let wc = r.headers().get_all("set-cookie").iter().find_map(|v| v.to_str().ok().filter(|v| v.starts_with("wg_wecom=")).map(|v| v.split(';').next().unwrap().to_string())).unwrap();
            let mut cookie = wc;
            if let Some(b) = &bind_ck {
                cookie = format!("{cookie}; {b}");
            }
            let r = c.get(format!("{gw}/auth/wecom/callback")).query(&[("code", code.as_str()), ("state", state.as_str())]).header("cookie", cookie).send().await.unwrap();
            let loc = r.headers().get("location").map(|v| v.to_str().unwrap().to_string()).unwrap_or_default();
            (loc, cookie_of(&r))
        }
    };
    let (loc, ck) = scan("c-alice", None).await;
    assert!(loc.ends_with("/?login_pending=1") && ck.is_empty(), "{loc} ck={ck}");
    let (loc, _) = scan("zz-bad", None).await;
    assert!(loc.contains("login_error=code_invalid"), "{loc}");
    let (loc, _) = scan("c-ext", None).await;
    assert!(loc.contains("login_error=not_member"), "{loc}");
    // state mismatch
    let r = c.get(url("/auth/wecom/callback")).query(&[("code", "c-alice"), ("state", "zzz")]).header("cookie", "wg_wecom=00.00").send().await.unwrap();
    assert!(r.headers()["location"].to_str().unwrap().contains("login_error=state_"));

    let list = || async { call(M::GET, &su, "/admin/v1/users", None).await.unwrap().json::<Value>().await.unwrap() };
    let find = |l: &Value, email: &str| l["users"].as_array().unwrap().iter().find(|u| u["email"] == email).cloned().unwrap();
    let l = list().await;
    let alice = find(&l, "alice@wecom.invalid");
    assert_eq!((alice["approval"].as_str(), alice["name"].as_str(), alice["wecom"].as_bool()), (Some("pending"), Some("Alice Wang"), Some(true)));
    let aid = alice["id"].as_str().unwrap().to_string();
    let me: Value = call(M::GET, &su, "/auth/me", None).await.unwrap().json().await.unwrap();
    assert_eq!(me["pending"], 1);

    // bind the superadmin's own WeCom identity, then a new pending user notifies them
    let (loc, _) = scan("c-root", Some(&su)).await;
    assert!(loc.contains("wecom_bound=1"), "{loc}");
    let (loc, _) = scan("c-bob", None).await;
    assert!(loc.contains("login_pending=1"));
    eventually(|| e.fake.sends.lock().unwrap().iter().any(|m| m["touser"] == "root" && m["text"]["content"].as_str().unwrap_or("").contains("bob"))).await;
    // repeat scans do not notify again
    let n = e.fake.sends.lock().unwrap().len();
    let _ = scan("c-bob", None).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(e.fake.sends.lock().unwrap().len(), n);
    // another account cannot take over a bound identity
    let (loc, _) = scan("c-root", Some(&mem)).await;
    assert!(loc.contains("wecom_taken"), "{loc}");

    // approval permissions
    assert_eq!(call(M::POST, &mem, &format!("/admin/v1/users/{aid}/approve"), None).await.unwrap().status(), 403);
    let r = call(M::POST, &su, &format!("/admin/v1/users/{aid}/approve"), Some(json!({"role": "owner"}))).await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(call(M::POST, &su, &format!("/admin/v1/users/{aid}/approve"), None).await.unwrap().status(), 409);
    let (loc, alice_ck) = scan("c-alice", None).await;
    assert!(!alice_ck.is_empty() && !loc.contains("error"), "{loc}");
    let am: Value = call(M::GET, &alice_ck, "/auth/me", None).await.unwrap().json().await.unwrap();
    assert_eq!(am["role"], "owner");

    // owner cannot manage owner/superadmin accounts or hand those roles out; can manage members
    let l = list().await;
    let bob_id = find(&l, "bob@wecom.invalid")["id"].as_str().unwrap().to_string();
    let m_id = find(&l, "m@x.io")["id"].as_str().unwrap().to_string();
    assert_eq!(call(M::POST, &alice_ck, &format!("/admin/v1/users/{bob_id}/approve"), Some(json!({"role": "owner"}))).await.unwrap().status(), 403);
    assert_eq!(call(M::POST, &alice_ck, &format!("/admin/v1/users/{bob_id}/approve"), Some(json!({"role": "member"}))).await.unwrap().status(), 200);
    assert_eq!(call(M::PATCH, &alice_ck, &format!("/admin/v1/users/{su_id}"), Some(json!({"disabled": true}))).await.unwrap().status(), 403);
    assert_eq!(call(M::DELETE, &alice_ck, &format!("/admin/v1/users/{su_id}"), None).await.unwrap().status(), 403);
    assert_eq!(call(M::DELETE, &alice_ck, &format!("/admin/v1/users/{aid}"), None).await.unwrap().status(), 403);
    assert_eq!(call(M::PATCH, &alice_ck, &format!("/admin/v1/users/{m_id}"), Some(json!({"role": "owner"}))).await.unwrap().status(), 403);
    assert_eq!(call(M::PATCH, &alice_ck, &format!("/admin/v1/users/{m_id}"), Some(json!({"disabled": true}))).await.unwrap().status(), 200);
    assert_eq!(call(M::GET, &alice_ck, "/admin/v1/wecom-login", None).await.unwrap().status(), 403);

    // the last superadmin cannot be removed, demoted or disabled
    for (m, body) in [(M::PATCH, Some(json!({"role": "owner"}))), (M::PATCH, Some(json!({"disabled": true}))), (M::DELETE, None)] {
        let r = call(m, &su, &format!("/admin/v1/users/{su_id}"), body).await.unwrap();
        assert_eq!(r.status(), 409);
        assert_eq!(r.json::<Value>().await.unwrap()["error"]["code"], "LAST_SUPERADMIN");
    }
    // with a second superadmin the first can step down
    assert_eq!(call(M::PATCH, &su, &format!("/admin/v1/users/{aid}"), Some(json!({"role": "superadmin"}))).await.unwrap().status(), 200);
    assert_eq!(call(M::GET, &alice_ck, "/auth/me", None).await.unwrap().status(), 401, "role change kicks sessions");
    assert_eq!(call(M::PATCH, &su, &format!("/admin/v1/users/{su_id}"), Some(json!({"role": "owner"}))).await.unwrap().status(), 200);

    // reject, and approval switched off
    let (_, _) = scan("c-carl", None).await;
    let (_, alice_ck) = scan("c-alice", None).await;
    let l = call(M::GET, &alice_ck, "/admin/v1/users", None).await.unwrap().json::<Value>().await.unwrap();
    let carl_id = find(&l, "carl@wecom.invalid")["id"].as_str().unwrap().to_string();
    assert_eq!(call(M::POST, &alice_ck, &format!("/admin/v1/users/{carl_id}/reject"), None).await.unwrap().status(), 200);
    let (loc, ck) = scan("c-carl", None).await;
    assert!(loc.contains("login_error=rejected") && ck.is_empty(), "{loc}");
    let mut open = good.clone();
    open["require_approval"] = json!(false);
    assert_eq!(call(M::PUT, &alice_ck, "/admin/v1/wecom-login", Some(open)).await.unwrap().status(), 200);
    let (loc, dave) = scan("c-dave", None).await;
    assert!(!dave.is_empty() && !loc.contains("error"), "{loc}");
    let dm: Value = call(M::GET, &dave, "/auth/me", None).await.unwrap().json().await.unwrap();
    assert_eq!(dm["role"], "member");
    // disabling the login hides the button and blocks scans
    assert_eq!(call(M::PUT, &alice_ck, "/admin/v1/wecom-login", Some(json!({"enabled": false}))).await.unwrap().status(), 200);
    assert!(c.get(url("/auth/config")).send().await.unwrap().json::<Value>().await.unwrap()["wecom"].is_null());
    let r = c.get(url("/auth/wecom/login")).send().await.unwrap();
    assert!(r.headers()["location"].to_str().unwrap().contains("login_error=wecom_disabled"));
}

#[tokio::test]
async fn ww_verify_file_serving() {
    let e = env().await;
    let dir = e.st.cfg.media_dir.parent().unwrap().join("wwverify");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("WW_verify_abc123.txt"), "abc123").unwrap();
    let r = e.c.get(format!("{}/WW_verify_abc123.txt", e.gw)).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.text().await.unwrap(), "abc123");
    // missing file and traversal attempts 404
    assert_eq!(e.c.get(format!("{}/WW_verify_nope.txt", e.gw)).send().await.unwrap().status(), 404);
    assert_eq!(e.c.get(format!("{}/WW_verify_..%2F..%2Fgateway.db.txt", e.gw)).send().await.unwrap().status(), 404);
    assert_eq!(e.c.get(format!("{}/WW_verify_gateway.db.txt", e.gw)).send().await.unwrap().status(), 404);
}

#[tokio::test]
async fn recall_card_update_and_wecom_admin() {
    let e = env().await;
    let (id, key) = e.app(json!({})).await;

    // send, then recall inside the 24h window
    let (_, v, _) = e.post("/v1/messages?wait=5", &key, json!({"to": ["alice"], "type": "text", "content": "撤回我"})).await;
    assert_eq!(v["state"], "sent", "{v}");
    let mid = v["id"].as_str().unwrap().to_string();
    let (s, v, _) = e.post(&format!("/v1/messages/{mid}/recall"), &key, json!({})).await;
    assert_eq!((s, v["recalled"].as_bool()), (200, Some(true)), "{v}");
    let (_, v) = e.get(&format!("/v1/messages/{mid}"), &key).await;
    assert!(v["recalled_at"].as_i64().unwrap_or(0) > 0, "{v}");
    assert!(e.fake.sends.lock().unwrap().iter().any(|x| x["_recall"] == "mid-1"));
    let (s, v, _) = e.post(&format!("/v1/messages/{mid}/recall"), &key, json!({})).await;
    assert_eq!((s, v["error"]["code"].as_str()), (409, Some("ALREADY_RECALLED")), "{v}");

    // card update with an explicit response_code
    let (s, v, _) = e.post("/v1/cards/update", &key, json!({"response_code": "RC1", "to": ["alice"], "card": {"card_type": "text_notice", "main_title": {"title": "已更新"}}})).await;
    assert_eq!((s, v["updated"].as_bool()), (200, Some(true)), "{v}");
    {
        let s = e.fake.sends.lock().unwrap();
        let u = s.iter().find(|x| x["_update_card"].is_object()).unwrap().clone();
        assert_eq!(u["_update_card"]["response_code"], "RC1");
        assert_eq!(u["_update_card"]["touser"], "alice");
        assert_eq!(u["_update_card"]["agentid"], 1000002);
    }

    // console-side wecom management: agent/set + agent/get + agent/list + ip lists
    let (s, v, _) = e.post(&format!("/admin/v1/apps/{id}/wecom-set"), ADMIN, json!({"name": "新名字"})).await;
    assert_eq!((s, v["ok"].as_bool()), (200, Some(true)), "{v}");
    let (_, a) = e.get(&format!("/admin/v1/apps/{id}"), ADMIN).await;
    assert_eq!(a["name"], "新名字");
    assert!(e.fake.sends.lock().unwrap().iter().any(|x| x["_agent_set"]["name"] == "新名字" && x["_agent_set"]["agentid"] == 1000002));
    let (s, v) = e.get(&format!("/admin/v1/apps/{id}/wecom-agent"), ADMIN).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["agent"]["name"], "TestApp");
    assert_eq!(v["corp_agents"][1]["agentid"], 1000003);
    let (s, v) = e.get(&format!("/admin/v1/apps/{id}/wecom-ips"), ADMIN).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["callback_ips"][0], "203.0.113.7");
    assert_eq!(v["api_domain_ips"][0], "198.51.100.1");
}

#[tokio::test]
async fn minimal_send_url_masks_key_and_diagnose_lists_checks() {
    let e = env().await;
    let (_, auth) = e.app(json!({})).await;
    let key = auth.trim_start_matches("Bearer ").to_string();
    // key in the query, text in the query
    let r = e.c.get(format!("{}/send?key={key}&to=alice&text=hello%20min&wait=5", e.gw)).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 202, "{:?}", r.text().await);
    assert!(e.fake.sends.lock().unwrap().iter().any(|x| x["touser"] == "alice" && x["text"]["content"] == "hello min"));
    // POST plain text body, Bearer header also works
    let r = e.c.post(format!("{}/send?to=bob,carol", e.gw)).header("authorization", &auth).body("纯文本").send().await.unwrap();
    assert_eq!(r.status().as_u16(), 202);
    // wrong key and missing content
    let r = e.c.get(format!("{}/send?key=wk_live_nope&to=a&text=x", e.gw)).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 401);
    let r = e.c.get(format!("{}/send?key={key}&to=a", e.gw)).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 400);
    let body = r.text().await.unwrap();
    assert!(!body.contains(&key));
    // mask helper keeps only the ends
    let m = gateway::api::mask_key(&key);
    assert!(m.starts_with(&key[..4]) && m.ends_with(&key[key.len() - 4..]) && !m.contains(&key[4..key.len() - 4]), "{m}");
    assert_eq!(gateway::api::mask_key("short"), "****");

    // diagnose
    let (s, v) = e.get("/admin/v1/diagnose", ADMIN).await;
    assert_eq!(s, 200, "{v}");
    assert!(v["apps"][0]["checks"].as_array().unwrap().len() >= 2, "{v}");
    assert!(v["global"].as_array().unwrap().len() == 1);
}

#[tokio::test]
async fn templates_groups_quiet_hours_and_compat_entrypoints() {
    let e = env().await;
    let (id, key) = e.app(json!({})).await;
    let raw = key.trim_start_matches("Bearer ").to_string();
    let put = |body: Value| {
        let (c, url) = (e.c.clone(), format!("{}/admin/v1/apps/{id}/config", e.gw));
        async move { c.put(url).header("authorization", ADMIN).json(&body).send().await.unwrap() }
    };
    let r = put(json!({"templates": {"hello": {"type": "text", "content": "Hi {{name}}"}}, "groups": {"ops": {"to": ["bob", "carol"]}}, "default_to": ["dave"]})).await;
    assert_eq!(r.status(), 200);
    let (s, m, _) = e.post("/v1/messages?wait=5", &key, json!({"template": "hello", "vars": {"name": "Z"}, "group": "ops"})).await;
    assert_eq!((s, m["state"].as_str()), (202, Some("sent")), "{m}");
    let last = e.fake.sends.lock().unwrap().last().unwrap().clone();
    assert_eq!(last["touser"], "bob|carol");
    assert_eq!(last["text"]["content"], "Hi Z");
    let (s, v, _) = e.post("/v1/messages", &key, json!({"template": "hello", "group": "ops"})).await;
    assert_eq!((s, v["error"]["message"].as_str().map(|m| m.contains("name"))), (400, Some(true)), "{v}");
    let (s, _, _) = e.post("/v1/messages", &key, json!({"group": "nope", "content": "x"})).await;
    assert_eq!(s, 400);
    // quiet hours: a window around "now" holds the message, urgent bypasses it
    let now_min = (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() / 60) % 1440;
    let fmt = |m: u64| format!("{:02}:{:02}", (m % 1440) / 60, m % 60);
    let r = put(json!({"quiet": {"start": fmt(now_min + 1439), "end": fmt(now_min + 60), "utc_offset_min": 0}})).await;
    assert_eq!(r.status(), 200);
    let before = e.fake.sends.lock().unwrap().len();
    let (s, m, _) = e.post("/v1/messages", &key, json!({"to": ["alice"], "content": "later"})).await;
    assert_eq!((s, m["state"].as_str()), (202, Some("queued")), "{m}");
    let (s, m, _) = e.post("/v1/messages?wait=5", &key, json!({"to": ["alice"], "content": "now", "urgent": true})).await;
    assert_eq!((s, m["state"].as_str()), (202, Some("sent")), "{m}");
    assert_eq!(e.fake.sends.lock().unwrap().len(), before + 1, "held message not sent");
    let r = put(json!({"quiet": null})).await;
    assert_eq!(r.status(), 200);
    // Bark / Server酱 compatible entry points; recipients fall back to default_to
    let r = e.c.get(format!("{}/bark/{raw}/Title/Body?level=active", e.gw)).send().await.unwrap();
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["code"], 200, "{v}");
    let r = e.c.get(format!("{}/sct/{raw}.send?title=T2&desp=D2&to=alice", e.gw)).send().await.unwrap();
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["code"], 0, "{v}");
    eventually(|| {
        let s = e.fake.sends.lock().unwrap();
        s.iter().any(|m| m["markdown"]["content"].as_str().map(|c| c.contains("Title") && c.contains("Body")).unwrap_or(false) && m["touser"] == "dave")
            && s.iter().any(|m| m["markdown"]["content"].as_str().map(|c| c.contains("T2") && c.contains("D2")).unwrap_or(false) && m["touser"] == "alice")
    })
    .await;
}
