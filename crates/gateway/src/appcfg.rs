//! Per-app sending config kept in the settings table under `appcfg:<app_id>`:
//! {"templates": {name: {"type": "markdown", "content": "Hi {{name}}"}},
//!  "groups": {name: {"to": [...], "to_party": [...], "to_tag": [...]}},
//!  "quiet": {"start": "23:00", "end": "07:00", "utc_offset_min": 480},
//!  "default_to": ["userid"]}
use crate::{db::now_ms, errors::ApiError, outbox::SendReq, p, St};
use serde_json::{json, Value};

pub async fn load(st: &St, app_id: &str) -> Value {
    let k = format!("appcfg:{app_id}");
    match st.db.one("SELECT v FROM settings WHERE k = ?", p![k]).await {
        Ok(Some(r)) => serde_json::from_str(&crate::db::s(&r, "v")).unwrap_or_else(|_| json!({})),
        _ => json!({}),
    }
}

fn hm(s: &str) -> Option<i64> {
    let (h, m) = s.split_once(':')?;
    let (h, m): (i64, i64) = (h.trim().parse().ok()?, m.trim().parse().ok()?);
    ((0..24).contains(&h) && (0..60).contains(&m)).then_some(h * 60 + m)
}

pub fn validate(b: &Value) -> Result<Value, ApiError> {
    let mut out = json!({});
    if let Some(t) = b.get("templates") {
        let o = t.as_object().ok_or_else(|| ApiError::bad("templates 必须是对象 {名称: {type, content}}", ""))?;
        if o.len() > 100 {
            return Err(ApiError::bad("模板最多 100 个", ""));
        }
        for (n, v) in o {
            if n.is_empty() || n.len() > 64 || !v.get("content").map(Value::is_string).unwrap_or(false) {
                return Err(ApiError::bad(format!("模板 {n:?} 需要名称（≤64）和字符串 content"), ""));
            }
        }
        out["templates"] = t.clone();
    }
    if let Some(g) = b.get("groups") {
        let o = g.as_object().ok_or_else(|| ApiError::bad("groups 必须是对象 {名称: {to, to_party, to_tag}}", ""))?;
        for (n, v) in o {
            if n.is_empty() || n.len() > 64 || !v.is_object() {
                return Err(ApiError::bad(format!("分组 {n:?} 格式不对"), ""));
            }
        }
        out["groups"] = g.clone();
    }
    if let Some(q) = b.get("quiet").filter(|q| !q.is_null()) {
        let (s, e) = (q.get("start").and_then(Value::as_str).and_then(hm), q.get("end").and_then(Value::as_str).and_then(hm));
        if s.is_none() || e.is_none() || s == e {
            return Err(ApiError::bad("quiet 需要不同的 start / end，格式 HH:MM", "例：{\"start\":\"23:00\",\"end\":\"07:00\",\"utc_offset_min\":480}"));
        }
        out["quiet"] = q.clone();
    }
    if let Some(d) = b.get("default_to") {
        if !d.is_array() {
            return Err(ApiError::bad("default_to 必须是 userid 数组", ""));
        }
        out["default_to"] = d.clone();
    }
    Ok(out)
}

pub async fn save(st: &St, app_id: &str, v: &Value) -> anyhow::Result<()> {
    st.db.exec("INSERT INTO settings (k, v) VALUES (?, ?) ON CONFLICT (k) DO UPDATE SET v = excluded.v", p![format!("appcfg:{app_id}"), v.to_string()]).await?;
    Ok(())
}

fn render(tpl: &str, vars: &Value) -> Result<String, ApiError> {
    let mut out = String::new();
    let mut rest = tpl;
    while let Some(i) = rest.find("{{") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 2..];
        let Some(j) = after.find("}}") else {
            out.push_str(&rest[i..]);
            return Ok(out);
        };
        let name = after[..j].trim();
        match vars.get(name) {
            Some(Value::String(s)) => out.push_str(s),
            Some(Value::Null) | None => return Err(ApiError::bad(format!("模板变量 {name} 没有提供"), "在 vars 里补上").with_detail(json!({"missing": name}))),
            Some(v) => out.push_str(&v.to_string()),
        }
        rest = &after[j + 2..];
    }
    out.push_str(rest);
    Ok(out)
}

/// Minutes until the quiet window ends, if `now_ms` is inside it.
pub fn quiet_hold(q: &Value, now: i64) -> Option<i64> {
    let (s, e) = (hm(q.get("start")?.as_str()?)?, hm(q.get("end")?.as_str()?)?);
    let off = q.get("utc_offset_min").and_then(Value::as_i64).unwrap_or(480);
    let local_min = (now / 60_000 + off).rem_euclid(1440);
    let inside = if s < e { local_min >= s && local_min < e } else { local_min >= s || local_min < e };
    inside.then(|| (now / 60_000 + (e - local_min).rem_euclid(1440)) * 60_000)
}

/// Resolve template, groups, default recipients and quiet hours onto the request.
pub async fn apply(st: &St, app: &crate::apps::AppRow, req: &mut SendReq) -> Result<(), ApiError> {
    let cfg = load(st, &app.id).await;
    if let Some(name) = req.template.take() {
        let t = cfg.get("templates").and_then(|t| t.get(&name)).ok_or_else(|| ApiError::bad(format!("没有名为 {name} 的模板"), "在应用详情的“模板”里先建好").with_detail(json!({"template": name})))?;
        req.r#type = t.get("type").and_then(Value::as_str).unwrap_or("text").to_string();
        let vars = req.vars.take().unwrap_or_else(|| json!({}));
        req.content = Some(render(t.get("content").and_then(Value::as_str).unwrap_or(""), &vars)?);
        if let Some(ti) = t.get("title").and_then(Value::as_str) {
            req.title = Some(render(ti, &vars)?);
        }
    }
    req.vars = None;
    if let Some(names) = req.group.take() {
        for n in names.split(',').map(str::trim).filter(|x| !x.is_empty()) {
            let g = cfg.get("groups").and_then(|g| g.get(n)).ok_or_else(|| ApiError::bad(format!("没有名为 {n} 的收件人分组"), "在应用详情的“分组”里先建好").with_detail(json!({"group": n})))?;
            for (key, slot) in [("to", &mut req.to), ("to_party", &mut req.to_party), ("to_tag", &mut req.to_tag)] {
                if let Some(a) = g.get(key).and_then(Value::as_array) {
                    slot.extend(a.iter().filter_map(|x| x.as_str().map(String::from)));
                }
            }
        }
    }
    if req.to.is_empty() && req.to_party.is_empty() && req.to_tag.is_empty() && app.kind != "robot" && !app.is_aibot() {
        if let Some(a) = cfg.get("default_to").and_then(Value::as_array) {
            req.to = a.iter().filter_map(|x| x.as_str().map(String::from)).collect();
        }
    }
    let urgent = req.urgent.take().unwrap_or(false);
    if !urgent {
        if let Some(q) = cfg.get("quiet") {
            req.hold_until = quiet_hold(q, now_ms());
        }
    }
    Ok(())
}
