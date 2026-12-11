//! 微信客服 end to end against a fake WeCom: callback -> sync_msg pull with cursor -> inbox dedup -> webhook,
//! welcome on enter_session, and the 5-replies / 48h send limits.

use axum::{
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
    Json, Router,
};
use gateway::{api, config::Config, spawn_workers, AppState, St};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex},
    time::Duration,
};
use wecom_crypto::Crypto;

const CORP: &str = "wxTESTCORP";
const SECRET: &str = "kfsecret";
const ADMIN: &str = "Bearer test-admin-token-123456";

#[derive(Default)]
struct Fake {
    pages: Mutex<VecDeque<Vec<Value>>>,
    sync_reqs: Mutex<Vec<Value>>,
    sends: Mutex<Vec<Value>>,
    welcomes: Mutex<Vec<Value>>,
    send_error: Mutex<Option<i64>>,
}
type F = Arc<Fake>;

async fn f_gettoken(Query(q): Query<HashMap<String, String>>) -> Json<Value> {
    if q.get("corpsecret").map(String::as_str) != Some(SECRET) {
        return Json(json!({"errcode": 40001, "errmsg": "invalid secret"}));
    }
    Json(json!({"errcode": 0, "errmsg": "ok", "access_token": "kftok", "expires_in": 7200}))
}
async fn f_list() -> Json<Value> {
    Json(json!({"errcode": 0, "errmsg": "ok", "account_list": [{"open_kfid": "wk1", "name": "客服A"}]}))
}
async fn f_contact() -> Json<Value> {
    Json(json!({"errcode": 0, "errmsg": "ok", "url": "https://work.weixin.qq.com/kf/kfcxxx"}))
}
async fn f_sync(State(f): State<F>, Json(b): Json<Value>) -> Json<Value> {
    f.sync_reqs.lock().unwrap().push(b);
    let page = f.pages.lock().unwrap().pop_front().unwrap_or_default();
    Json(json!({"errcode": 0, "errmsg": "ok", "next_cursor": format!("C{}", f.sync_reqs.lock().unwrap().len()), "has_more": 0, "msg_list": page}))
}
async fn f_send(State(f): State<F>, Json(b): Json<Value>) -> Json<Value> {
    if let Some(c) = *f.send_error.lock().unwrap() {
        return Json(json!({"errcode": c, "errmsg": "forced"}));
    }
    f.sends.lock().unwrap().push(b);
    Json(json!({"errcode": 0, "errmsg": "ok", "msgid": "kfmid"}))
}
async fn f_welcome(State(f): State<F>, Json(b): Json<Value>) -> Json<Value> {
    f.welcomes.lock().unwrap().push(b);
    Json(json!({"errcode": 0, "errmsg": "ok", "msgid": "wmid"}))
}

#[derive(Default)]
struct Hook {
    got: Mutex<Vec<Value>>,
}
async fn hook(State(h): State<Arc<Hook>>, _headers: HeaderMap, body: String) -> StatusCode {
    h.got.lock().unwrap().push(serde_json::from_str(&body).unwrap());
    StatusCode::OK
}

async fn serve(app: Router) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    format!("http://{addr}")
}

struct Env {
    gw: String,
    fake: F,
    hook: Arc<Hook>,
    st: St,
    c: reqwest::Client,
    id: String,
    crypto: Crypto,
    _tmp: tempfile::TempDir,
}

fn now_s() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64
}

async fn env() -> Env {
    let fake: F = Default::default();
    let fa = Router::new()
        .route("/cgi-bin/gettoken", get(f_gettoken))
        .route("/cgi-bin/kf/account/list", post(f_list))
        .route("/cgi-bin/kf/add_contact_way", post(f_contact))
        .route("/cgi-bin/kf/sync_msg", post(f_sync))
        .route("/cgi-bin/kf/send_msg", post(f_send))
        .route("/cgi-bin/kf/send_msg_on_event", post(f_welcome))
        .with_state(fake.clone());
    let fake_url = serve(fa).await;
    let hk: Arc<Hook> = Default::default();
    let hook_url = serve(Router::new().route("/hook", post(hook)).with_state(hk.clone())).await + "/hook";
    let tmp = tempfile::tempdir().unwrap();
    let cfg = Config::for_test(format!("sqlite://{}?mode=rwc", tmp.path().join("t.db").display()), tmp.path().join("media"), format!("{fake_url}/cgi-bin"));
    let st = AppState::new(cfg).await.unwrap();
    spawn_workers(&st);
    let gw = serve(api::router(st.clone())).await;
    let c = reqwest::Client::new();
    let r = c
        .post(format!("{gw}/admin/v1/apps"))
        .header("authorization", ADMIN)
        .json(&json!({"name": "kf", "kind": "kf", "corp_id": CORP, "secret": SECRET, "event_webhook_url": hook_url, "event_webhook_secret": "hs"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    let v: Value = r.json().await.unwrap();
    let id = v["id"].as_str().unwrap().to_string();
    let crypto = Crypto::new(v["callback_token"].as_str().unwrap(), v["callback_aes_key"].as_str().unwrap(), CORP).unwrap();
    assert!(!v.to_string().contains(SECRET), "secret never echoed");
    Env { gw, fake, hook: hk, st, c, id, crypto, _tmp: tmp }
}

impl Env {
    async fn admin(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let url = format!("{}/admin/v1/apps/{}{}", self.gw, self.id, path);
        let rb = match method {
            "GET" => self.c.get(url),
            "PUT" => self.c.put(url),
            _ => self.c.post(url),
        };
        let rb = rb.header("authorization", ADMIN);
        let r = if let Some(b) = body { rb.json(&b).send().await } else { rb.send().await }.unwrap();
        (r.status().as_u16(), r.json().await.unwrap_or(Value::Null))
    }
    /// A signed + encrypted kf_msg_or_event callback.
    async fn callback(&self, token: &str, sig_override: Option<&str>) -> u16 {
        let xml = format!("<xml><ToUserName><![CDATA[{CORP}]]></ToUserName><CreateTime>{}</CreateTime><MsgType><![CDATA[event]]></MsgType><Event><![CDATA[kf_msg_or_event]]></Event><Token><![CDATA[{token}]]></Token><OpenKfId><![CDATA[wk1]]></OpenKfId></xml>", now_s());
        let enc = self.crypto.encrypt(xml.as_bytes());
        let ts = now_s().to_string();
        let sig = sig_override.map(String::from).unwrap_or_else(|| self.crypto.signature(&ts, "n1", &enc));
        let body = format!("<xml><ToUserName><![CDATA[{CORP}]]></ToUserName><Encrypt><![CDATA[{enc}]]></Encrypt></xml>");
        let r = self.c.post(format!("{}/cb/{}?msg_signature={sig}&timestamp={ts}&nonce=n1", self.gw, self.id)).body(body).send().await.unwrap();
        r.status().as_u16()
    }
    fn queue(&self, page: Vec<Value>) {
        self.fake.pages.lock().unwrap().push_back(page);
    }
    async fn text_send(&self, to: &str) -> (u16, Value) {
        self.admin("POST", "/kf/send", Some(json!({"open_kfid": "wk1", "touser": to, "msgtype": "text", "text": {"content": "reply"}}))).await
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

fn cust_text(id: &str, t: i64, body: &str) -> Value {
    json!({"msgid": id, "open_kfid": "wk1", "external_userid": "wm1", "send_time": t, "origin": 3, "msgtype": "text", "text": {"content": body}})
}

#[tokio::test]
async fn callback_pull_dedup_welcome_and_send_limits() {
    let e = env().await;
    let (s, _) = e.admin("PUT", "/kf/welcome", Some(json!({"text": "欢迎咨询"}))).await;
    assert_eq!(s, 200);

    // a forged signature starts nothing
    assert_eq!(e.callback("TK", Some("deadbeef")).await, 403);
    assert!(e.fake.sync_reqs.lock().unwrap().is_empty());

    let t0 = now_s();
    e.queue(vec![
        cust_text("m1", t0, "你好"),
        json!({"msgid": "m2", "open_kfid": "wk1", "external_userid": "wm1", "send_time": t0, "origin": 4, "msgtype": "event", "event": {"event_type": "enter_session", "welcome_code": "WC1"}}),
        json!({"msgid": "m3", "open_kfid": "wk1", "external_userid": "wm1", "send_time": t0, "origin": 5, "msgtype": "text", "text": {"content": "own reply"}}),
        json!({"msgid": "m4", "open_kfid": "wk1", "external_userid": "wm1", "send_time": t0, "origin": 3, "msgtype": "merged_msg", "merged_msg": {"title": "群聊记录", "item": [{"sender_name": "a", "send_time": 1, "msgtype": "text", "msg_content": "{}"}]}}),
    ]);
    assert_eq!(e.callback("TK", None).await, 200);
    eventually(|| e.hook.got.lock().unwrap().len() == 3).await;
    let got = e.hook.got.lock().unwrap().clone();
    let types: Vec<&str> = got.iter().map(|g| g["msg_type"].as_str().unwrap()).collect();
    assert!(types.contains(&"text") && types.contains(&"event") && types.contains(&"merged_msg"), "{types:?}");
    let t = got.iter().find(|g| g["msg_type"] == "text").unwrap();
    assert_eq!((t["content"].as_str(), t["from_user"].as_str(), t["open_kfid"].as_str()), (Some("你好"), Some("wm1"), Some("wk1")));
    let m = got.iter().find(|g| g["msg_type"] == "merged_msg").unwrap();
    assert_eq!(m["fields"]["merged_msg"]["title"], "群聊记录");
    // the first pull carried the short-lived Token, no cursor
    let reqs = e.fake.sync_reqs.lock().unwrap().clone();
    assert_eq!(reqs[0]["token"], "TK");
    assert!(reqs[0].get("cursor").is_none());
    // welcome sent once with the code
    eventually(|| e.fake.welcomes.lock().unwrap().len() == 1).await;
    assert_eq!(e.fake.welcomes.lock().unwrap()[0]["code"], "WC1");
    assert_eq!(e.fake.welcomes.lock().unwrap()[0]["text"]["content"], "欢迎咨询");

    // same messages again (WeCom retry / poll overlap): the cursor is used and nothing is delivered twice
    e.queue(vec![cust_text("m1", t0, "你好")]);
    assert_eq!(e.callback("TK2", None).await, 200);
    eventually(|| e.fake.sync_reqs.lock().unwrap().len() == 2).await;
    assert_eq!(e.fake.sync_reqs.lock().unwrap()[1]["cursor"], "C1");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(e.hook.got.lock().unwrap().len(), 3, "deduplicated by msgid");
    assert_eq!(e.fake.welcomes.lock().unwrap().len(), 1, "no second welcome");

    // --- send limits: 5 replies per customer message
    let (s, r) = e.text_send("wm1").await;
    assert_eq!(s, 200, "{r}");
    assert_eq!(r["remaining_replies"], 4);
    // an upstream failure gives the allowance back
    *e.fake.send_error.lock().unwrap() = Some(95001);
    let (s, _) = e.text_send("wm1").await;
    assert_ne!(s, 200);
    *e.fake.send_error.lock().unwrap() = None;
    for left in [3, 2, 1, 0] {
        let (s, r) = e.text_send("wm1").await;
        assert_eq!(s, 200, "{r}");
        assert_eq!(r["remaining_replies"], left);
    }
    let (s, r) = e.text_send("wm1").await;
    assert_eq!((s, r["error"]["code"].as_str()), (409, Some("KF_QUOTA_EXHAUSTED")));
    assert_eq!(e.fake.sends.lock().unwrap().len(), 5);
    // a new customer message resets it
    e.queue(vec![cust_text("m9", t0 + 5, "再问一句")]);
    assert_eq!(e.callback("TK3", None).await, 200);
    eventually(|| e.hook.got.lock().unwrap().len() == 4).await;
    let (s, r) = e.text_send("wm1").await;
    assert_eq!((s, r["remaining_replies"].as_i64()), (200, Some(4)));

    // unknown customer, and a customer whose last message is older than 48h
    let (s, r) = e.text_send("stranger").await;
    assert_eq!((s, r["error"]["code"].as_str()), (409, Some("KF_NO_SESSION")));
    e.st.db
        .exec("INSERT INTO kf_quota (app_id, open_kfid, external_userid, last_in_ms, sent) VALUES (?,?,?,?,0)", gateway::p![e.id.as_str(), "wk1", "old", (now_s() - 49 * 3600) * 1000])
        .await
        .unwrap();
    let (s, r) = e.text_send("old").await;
    assert_eq!((s, r["error"]["code"].as_str()), (409, Some("KF_WINDOW_EXPIRED")));

    // bad bodies are refused before anything is spent
    let (s, _) = e.admin("POST", "/kf/send", Some(json!({"open_kfid": "wk1", "touser": "wm1", "msgtype": "text", "text": {"content": "x".repeat(2049)}}))).await;
    assert_eq!(s, 400);
}

#[tokio::test]
async fn accounts_contact_way_status_and_caller_send() {
    let e = env().await;
    let (s, v) = e.admin("GET", "/kf/accounts", None).await;
    assert_eq!((s, v["account_list"][0]["open_kfid"].as_str()), (200, Some("wk1")));
    let (s, v) = e.admin("POST", "/kf/accounts/wk1/contact-way", Some(json!({"scene": "web_1"}))).await;
    assert_eq!((s, v["url"].as_str()), (200, Some("https://work.weixin.qq.com/kf/kfcxxx")));
    let (s, _) = e.admin("POST", "/kf/accounts/wk1/contact-way", Some(json!({"scene": "bad scene!"}))).await;
    assert_eq!(s, 400);
    let (s, v) = e.admin("GET", "/kf", None).await;
    assert_eq!(s, 200);
    assert_eq!(v["limits"]["replies_per_customer_message"], 5);
    // wrong secret is refused at creation
    let r = e.c.post(format!("{}/admin/v1/apps", e.gw)).header("authorization", ADMIN).json(&json!({"name": "x", "kind": "kf", "corp_id": "other", "secret": "nope"})).send().await.unwrap();
    assert_eq!(r.status(), 400);
    // an API key of the kf app can send through /v1/kf/send; an app-kind key cannot
    let (s, key) = e.admin("POST", "/keys", Some(json!({"name": "k"}))).await;
    assert_eq!(s, 201, "{key}");
    let auth = format!("Bearer {}", key["key"].as_str().unwrap());
    e.queue(vec![cust_text("c1", now_s(), "hi")]);
    let (s, _) = e.admin("POST", "/kf/pull", None).await;
    assert_eq!(s, 200);
    let r = e.c.post(format!("{}/v1/kf/send", e.gw)).header("authorization", &auth).json(&json!({"open_kfid": "wk1", "touser": "wm1", "msgtype": "text", "text": {"content": "yo"}})).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(e.fake.sends.lock().unwrap().last().unwrap()["text"]["content"], "yo");
}
