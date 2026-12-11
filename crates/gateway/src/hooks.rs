//! Native alert-source webhooks: Alertmanager, Grafana, Uptime Kuma, Emby. `POST /hook/{source}?key=&to=`
//! turns the source's own JSON into one readable message and sends it through the normal /send path.

use serde_json::Value;

fn s<'a>(v: &'a Value, p: &str) -> &'a str {
    v.pointer(p).and_then(Value::as_str).unwrap_or("")
}

fn first<'a>(vals: &[&'a str]) -> &'a str {
    vals.iter().copied().find(|x| !x.is_empty()).unwrap_or("")
}

fn mark(status: &str) -> &'static str {
    match status.to_ascii_lowercase().as_str() {
        "firing" | "alerting" | "down" | "critical" | "error" => "🔴",
        "resolved" | "ok" | "up" | "normal" => "🟢",
        "pending" | "warning" => "🟡",
        _ => "🔔",
    }
}

fn alert_line(a: &Value, fallback_status: &str) -> String {
    let status = first(&[s(a, "/status"), fallback_status]);
    let name = first(&[s(a, "/labels/alertname"), s(a, "/labels/rulename"), s(a, "/annotations/summary")]);
    let inst = first(&[s(a, "/labels/instance"), s(a, "/labels/job"), s(a, "/labels/host")]);
    let sev = s(a, "/labels/severity");
    let note = first(&[s(a, "/annotations/summary"), s(a, "/annotations/description"), s(a, "/valueString")]);
    let mut l = format!("{} {}", mark(status), if name.is_empty() { "(未命名告警)" } else { name });
    if !sev.is_empty() {
        l += &format!(" [{sev}]");
    }
    if !inst.is_empty() {
        l += &format!(" @ {inst}");
    }
    if !note.is_empty() && note != name {
        l += &format!("\n   {note}");
    }
    l
}

fn alerts_block(v: &Value, status: &str, head: &str) -> String {
    let list = v.get("alerts").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut out = format!("{} {head}（{}）", mark(status), if status.is_empty() { "?" } else { status });
    if list.is_empty() {
        let m = first(&[s(v, "/message"), s(v, "/commonAnnotations/summary")]);
        if !m.is_empty() {
            out += &format!("\n{m}");
        }
        return out;
    }
    for a in list.iter().take(10) {
        out += &format!("\n{}", alert_line(a, status));
    }
    if list.len() > 10 {
        out += &format!("\n…另有 {} 条", list.len() - 10);
    }
    out
}

/// One message for a source payload. Err when the source name is unknown.
pub fn render(source: &str, v: &Value) -> Result<String, String> {
    match source {
        "alertmanager" => Ok(alerts_block(v, s(v, "/status"), "Alertmanager")),
        "grafana" => {
            let st = first(&[s(v, "/status"), s(v, "/state")]);
            let head = first(&[s(v, "/title"), s(v, "/ruleName"), "Grafana"]);
            Ok(alerts_block(v, st, head))
        }
        "uptimekuma" | "uptime-kuma" => {
            let up = v.pointer("/heartbeat/status").and_then(Value::as_i64).map(|x| x == 1);
            let name = first(&[s(v, "/monitor/name"), "监控"]);
            let msg = first(&[s(v, "/msg"), s(v, "/heartbeat/msg")]);
            let icon = match up {
                Some(true) => "🟢",
                Some(false) => "🔴",
                None => "🔔",
            };
            let mut o = format!("{icon} {name}");
            let u = s(v, "/monitor/url");
            if !u.is_empty() {
                o += &format!("\n{u}");
            }
            if !msg.is_empty() {
                o += &format!("\n{msg}");
            }
            Ok(o)
        }
        "emby" | "jellyfin" => {
            let title = first(&[s(v, "/Title"), s(v, "/Event")]);
            let mut o = format!("🎬 {}", if title.is_empty() { "Emby 通知" } else { title });
            let d = s(v, "/Description");
            if !d.is_empty() {
                o += &format!("\n{d}");
            }
            let (item, user) = (s(v, "/Item/Name"), s(v, "/User/Name"));
            if !item.is_empty() || !user.is_empty() {
                o += &format!("\n{} {}", user, item);
            }
            Ok(o.trim_end().to_string())
        }
        "generic" => {
            let t = first(&[s(v, "/message"), s(v, "/text"), s(v, "/content"), s(v, "/title")]);
            if t.is_empty() {
                Ok(v.to_string())
            } else {
                Ok(t.to_string())
            }
        }
        other => Err(format!("不认识的来源 {other}，支持 alertmanager / grafana / uptimekuma / emby / generic")),
    }
}

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

pub enum Dedup {
    /// Send it; `n` identical messages were swallowed since the last send.
    Send(u32),
    /// Identical to a message sent inside the window; this is the nth swallowed one.
    Skip(u32),
}

fn seen() -> &'static Mutex<HashMap<String, (Instant, u32)>> {
    static M: OnceLock<Mutex<HashMap<String, (Instant, u32)>>> = OnceLock::new();
    M.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Same app + receivers + text inside `window` collapses into one message plus a count on the next one through.
pub fn dedup(key: &str, window: Duration, now: Instant) -> Dedup {
    let mut m = seen().lock().unwrap();
    if m.len() > 2000 {
        m.retain(|_, (t, _)| now.duration_since(*t) < Duration::from_secs(3600));
    }
    match m.get_mut(key) {
        Some((t, n)) if now.duration_since(*t) < window => {
            *n += 1;
            Dedup::Skip(*n)
        }
        Some((t, n)) => {
            let swallowed = *n;
            *t = now;
            *n = 0;
            Dedup::Send(swallowed)
        }
        None => {
            m.insert(key.to_string(), (now, 0));
            Dedup::Send(0)
        }
    }
}

#[cfg(test)]
mod dedup_tests {
    use super::*;
    #[test]
    fn collapses_inside_window() {
        let t0 = Instant::now();
        let w = Duration::from_secs(300);
        assert!(matches!(dedup("k-test", w, t0), Dedup::Send(0)));
        assert!(matches!(dedup("k-test", w, t0 + Duration::from_secs(10)), Dedup::Skip(1)));
        assert!(matches!(dedup("k-test", w, t0 + Duration::from_secs(20)), Dedup::Skip(2)));
        assert!(matches!(dedup("k-test", w, t0 + Duration::from_secs(400)), Dedup::Send(2)));
        assert!(matches!(dedup("other", w, t0), Dedup::Send(0)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn renders() {
        let am = json!({"status":"firing","alerts":[{"status":"firing","labels":{"alertname":"HighCPU","severity":"critical","instance":"a:9100"},"annotations":{"summary":"CPU 95%"}}]});
        let t = render("alertmanager", &am).unwrap();
        assert!(t.contains("🔴") && t.contains("HighCPU") && t.contains("critical") && t.contains("CPU 95%"), "{t}");
        let uk = json!({"heartbeat":{"status":0,"msg":"timeout"},"monitor":{"name":"web","url":"https://x"},"msg":"[web] [Down] timeout"});
        assert!(render("uptimekuma", &uk).unwrap().starts_with("🔴 web"));
        let em = json!({"Title":"播放开始","Item":{"Name":"片名"},"User":{"Name":"u"}});
        assert!(render("emby", &em).unwrap().contains("片名"));
        let gr = json!({"status":"resolved","title":"[RESOLVED] cpu","alerts":[]});
        assert!(render("grafana", &gr).unwrap().starts_with("🟢"));
        assert!(render("nope", &json!({})).is_err());
    }
}
