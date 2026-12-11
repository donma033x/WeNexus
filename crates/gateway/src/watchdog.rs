//! Gateway self-health alerts: a long connection that stays down, an app whose credentials went bad, and new
//! dead-lettered messages are pushed through one of the gateway's own robot / self-built apps, so a failure does
//! not wait for someone to open the console. Settings key `selfalert` = {enabled, app_id, to: [...]}.
//! An alert is sent once when a problem appears and once when it clears.

use crate::{apps, db, outbox, p, St};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct AppSnap {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub long_conn: bool,
    pub conn_state: String,
    pub status: String,
    pub error_code: Option<String>,
}

#[derive(Default)]
pub struct Watch {
    open: HashSet<String>,
    conn_bad: HashMap<String, u32>,
    dead_out: Option<i64>,
    dead_in: Option<i64>,
}

/// Cycles a long connection must stay down before it is reported (one cycle = one minute).
pub const CONN_GRACE: u32 = 5;

impl Watch {
    /// Feed one snapshot; returns the messages to send now.
    pub fn step(&mut self, apps: &[AppSnap], dead_out: i64, dead_in: i64) -> Vec<String> {
        let mut now_bad: HashMap<String, String> = HashMap::new();
        for a in apps.iter().filter(|a| a.enabled) {
            if a.long_conn {
                if a.conn_state != "connected" {
                    let n = self.conn_bad.entry(a.id.clone()).or_insert(0);
                    *n += 1;
                    if *n >= CONN_GRACE {
                        now_bad.insert(format!("conn:{}", a.id), format!("「{}」长连接掉线（{}）", a.name, a.conn_state));
                    }
                } else {
                    self.conn_bad.remove(&a.id);
                }
            }
            if a.status == "invalid" || a.error_code.is_some() {
                now_bad.insert(format!("cred:{}", a.id), format!("「{}」凭据或权限异常（{}）", a.name, a.error_code.clone().unwrap_or_else(|| a.status.clone())));
            }
        }
        let mut out = vec![];
        for (k, m) in &now_bad {
            if self.open.insert(k.clone()) {
                out.push(format!("🔴 网关告警：{m}"));
            }
        }
        let cleared: Vec<String> = self.open.iter().filter(|k| !now_bad.contains_key(*k)).cloned().collect();
        for k in cleared {
            self.open.remove(&k);
            let name = k.split_once(':').and_then(|(_, id)| apps.iter().find(|a| a.id == id)).map(|a| a.name.clone()).unwrap_or_else(|| k.clone());
            out.push(format!("🟢 网关恢复：「{name}」{}", if k.starts_with("conn:") { "长连接已恢复" } else { "凭据状态已恢复" }));
        }
        if let Some(prev) = self.dead_out {
            if dead_out > prev {
                out.push(format!("🔴 网关告警：新增 {} 条发送失败（死信），到控制台「消息」里看原因", dead_out - prev));
            }
        }
        if let Some(prev) = self.dead_in {
            if dead_in > prev {
                out.push(format!("🔴 网关告警：新增 {} 条事件转发失败（死信），检查事件转发 Webhook", dead_in - prev));
            }
        }
        self.dead_out = Some(dead_out);
        self.dead_in = Some(dead_in);
        out
    }
}

async fn snapshot(st: &St) -> anyhow::Result<(Vec<AppSnap>, i64, i64)> {
    let rows = st.db.all("SELECT id, name, enabled, kind, aibot_mode, conn_state, status, error_code FROM apps", vec![]).await?;
    let apps: Vec<AppSnap> = rows
        .iter()
        .map(|r| AppSnap {
            id: db::s(r, "id"),
            name: db::s(r, "name"),
            enabled: db::i(r, "enabled") == 1,
            long_conn: db::s(r, "kind") == "aibot" && db::os(r, "aibot_mode").as_deref() == Some("long_conn"),
            conn_state: db::os(r, "conn_state").unwrap_or_default(),
            status: db::s(r, "status"),
            error_code: db::os(r, "error_code").filter(|e| !e.is_empty()),
        })
        .collect();
    let dead_out = st.db.count("SELECT COUNT(*) FROM outbox WHERE state = 'dead'", vec![]).await?;
    let dead_in = st.db.count("SELECT COUNT(*) FROM inbox WHERE state = 'dead'", vec![]).await?;
    Ok((apps, dead_out, dead_in))
}

pub async fn load_cfg(st: &St) -> Option<Value> {
    let r = st.db.one("SELECT v FROM settings WHERE k = 'selfalert'", vec![]).await.ok()??;
    serde_json::from_str(&db::s(&r, "v")).ok()
}

async fn push(st: &St, cfg: &Value, text: &str) {
    let Some(app_id) = cfg["app_id"].as_str() else { return };
    let Ok(app) = apps::load(&st.db, app_id).await else { return };
    let to: Vec<String> = cfg["to"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
    let req = outbox::SendReq { to, r#type: "text".into(), content: Some(text.to_string()), ..Default::default() };
    if let Err(e) = outbox::enqueue(st, &app, None, None, None, req).await {
        tracing::warn!(error = %e.message, "self alert could not be queued");
    }
}

pub async fn run(st: St) {
    let mut w = Watch::default();
    tokio::time::sleep(Duration::from_secs(30)).await;
    loop {
        if let Ok((apps, dout, din)) = snapshot(&st).await {
            let msgs = w.step(&apps, dout, din);
            if !msgs.is_empty() {
                if let Some(cfg) = load_cfg(&st).await.filter(|c| c["enabled"].as_bool().unwrap_or(false)) {
                    for m in msgs {
                        push(&st, &cfg, &m).await;
                    }
                }
            }
        }
        tokio::time::sleep(Duration::from_secs(60)).await;
    }
}

/// PUT body: {enabled, app_id, to: [..]}. The app must be a group robot (to ignored) or a self-built app (to required).
pub async fn save_cfg(st: &St, b: &Value) -> Result<Value, crate::errors::ApiError> {
    use crate::errors::ApiError;
    let enabled = b["enabled"].as_bool().unwrap_or(false);
    let app_id = b["app_id"].as_str().unwrap_or("").to_string();
    let to: Vec<String> = b["to"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())).collect()).unwrap_or_default();
    if enabled {
        let app = apps::load(&st.db, &app_id).await.map_err(|_| ApiError::bad("app_id 不存在", "选一个群机器人或自建应用"))?;
        if app.is_aibot() {
            return Err(ApiError::bad("智能机器人不能用来发自检告警", "选群机器人或自建应用"));
        }
        if app.kind != "robot" && to.is_empty() {
            return Err(ApiError::bad("自建应用需要填接收人 to", "例：[\"UserID\"] 或 [\"@all\"]"));
        }
    }
    let v = json!({"enabled": enabled, "app_id": app_id, "to": to});
    st.db.exec("INSERT INTO settings (k, v) VALUES ('selfalert', ?) ON CONFLICT (k) DO UPDATE SET v = excluded.v", p![v.to_string()]).await?;
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn app(conn: &str, status: &str, err: Option<&str>) -> AppSnap {
        AppSnap { id: "a1".into(), name: "联调".into(), enabled: true, long_conn: true, conn_state: conn.into(), status: status.into(), error_code: err.map(String::from) }
    }
    #[test]
    fn alerts_once_and_recovers() {
        let mut w = Watch::default();
        for _ in 0..(CONN_GRACE - 1) {
            assert!(w.step(&[app("disconnected", "active", None)], 0, 0).is_empty());
        }
        let m = w.step(&[app("disconnected", "active", None)], 0, 0);
        assert_eq!(m.len(), 1);
        assert!(m[0].contains("长连接掉线"));
        assert!(w.step(&[app("disconnected", "active", None)], 0, 0).is_empty(), "no repeat while still down");
        let m = w.step(&[app("connected", "active", None)], 0, 0);
        assert!(m.len() == 1 && m[0].contains("恢复"));
    }
    #[test]
    fn credential_and_dead_letters() {
        let mut w = Watch::default();
        let m = w.step(&[app("connected", "invalid", Some("IP_NOT_TRUSTED"))], 0, 0);
        assert!(m.iter().any(|x| x.contains("IP_NOT_TRUSTED")));
        let m = w.step(&[app("connected", "invalid", Some("IP_NOT_TRUSTED"))], 2, 1);
        assert_eq!(m.len(), 2, "{m:?}");
    }
}
