//! OpenAPI 3.0 description of the caller API (Bearer wk_live_... keys), served at GET /openapi.json.
use serde_json::{json, Value};

fn op(summary: &str, body: Option<Value>, params: Vec<Value>, ok: &str) -> Value {
    let mut o = json!({
        "summary": summary,
        "security": [{"bearer": []}],
        "parameters": params,
        "responses": {
            ok: {"description": "OK"},
            "400": {"description": "Bad request", "content": {"application/json": {"schema": {"$ref": "#/components/schemas/Error"}}}},
            "401": {"description": "Missing or invalid key"},
            "403": {"description": "Key not allowed (IP allow-list, app disabled)"},
            "429": {"description": "Rate limited, see Retry-After"}
        }
    });
    if let Some(b) = body {
        o["requestBody"] = json!({"required": true, "content": {"application/json": {"schema": b}}});
    }
    o
}

fn q(name: &str, desc: &str) -> Value {
    json!({"name": name, "in": "query", "required": false, "description": desc, "schema": {"type": "string"}})
}

fn path_id() -> Value {
    json!({"name": "id", "in": "path", "required": true, "schema": {"type": "string"}})
}

pub fn spec() -> Value {
    let send_body = json!({"$ref": "#/components/schemas/SendReq"});
    let wait = q("wait", "Wait up to N seconds for the first message to reach a final state (capped by the server).");
    let split = q("split", "1/true: split over-length text or markdown into several (i/n) messages instead of a 400.");
    let md = q("markdown_to_text", "1/true: send markdown content as plain text.");
    json!({
        "openapi": "3.0.3",
        "info": {"title": "wenexus", "version": env!("CARGO_PKG_VERSION"), "description": "Send and receive WeCom messages through one HTTP API. Authenticate with `Authorization: Bearer wk_live_...` (or `?key=` on /send and /hook)."},
        "components": {
            "securitySchemes": {"bearer": {"type": "http", "scheme": "bearer"}},
            "schemas": {
                "Error": {"type": "object", "properties": {"error": {"type": "object", "properties": {"code": {"type": "string"}, "message": {"type": "string"}, "fix": {"type": "string"}, "detail": {"type": "object"}}}}},
                "SendReq": {"type": "object", "properties": {
                    "to": {"type": "array", "items": {"type": "string"}, "description": "Member userids, or [\"@all\"]"},
                    "to_party": {"type": "array", "items": {"type": "string"}},
                    "to_tag": {"type": "array", "items": {"type": "string"}},
                    "type": {"type": "string", "enum": ["text", "markdown", "textcard", "image", "voice", "video", "file", "news", "mpnews", "miniprogram_notice", "template_card"], "default": "text"},
                    "content": {"type": "string", "description": "text/markdown body. Limits: 2048 bytes (text), 4096 (robot markdown), 20480 (smart robot markdown)."},
                    "media_id": {"type": "string", "description": "From POST /v1/media"},
                    "title": {"type": "string"}, "description": {"type": "string"}, "url": {"type": "string"}, "btntxt": {"type": "string"},
                    "data": {"type": "object", "description": "Object WeCom expects for news / mpnews / miniprogram_notice / template_card"},
                    "mentioned_list": {"type": "array", "items": {"type": "string"}},
                    "mentioned_mobile_list": {"type": "array", "items": {"type": "string"}},
                    "chat_id": {"type": "string"}, "chat_type": {"type": "string"}, "reply_to": {"type": "string", "description": "Inbound event id to reply to (smart robot)"},
                    "split": {"type": "boolean"}, "markdown_to_text": {"type": "boolean"},
                    "template": {"type": "string", "description": "Per-app template name (see PUT /admin/v1/apps/{id}/config); content uses {{var}}"},
                    "vars": {"type": "object", "description": "Template variables"},
                    "group": {"type": "string", "description": "Recipient group name(s), comma separated; merged into to/to_party/to_tag"},
                    "urgent": {"type": "boolean", "description": "Bypass the app's quiet hours"}
                }}
            }
        },
        "paths": {
            "/healthz": {"get": {"summary": "Liveness", "responses": {"200": {"description": "ok"}}}},
            "/readyz": {"get": {"summary": "Readiness (database)", "responses": {"200": {"description": "ready"}}}},
            "/send": {
                "get": op("Minimal send: ?key=&to=a,b&text=...", None, vec![q("key", "API key"), q("to", "Comma separated userids"), q("text", "Message text"), q("type", "Message type"), wait.clone(), split.clone(), md.clone()], "202"),
                "post": op("Minimal send: JSON, form or plain-text body", Some(send_body.clone()), vec![q("key", "API key"), q("to", "Comma separated userids"), wait.clone(), split.clone(), md.clone()], "202")
            },
            "/hook/{source}": {"post": {"summary": "Alert-source webhook. source: alertmanager | grafana | uptimekuma | emby | generic", "security": [{"bearer": []}], "parameters": [{"name": "source", "in": "path", "required": true, "schema": {"type": "string", "enum": ["alertmanager", "grafana", "uptimekuma", "emby", "generic"]}}, q("key", "API key"), q("to", "Recipients"), q("dedup", "Dedup window in minutes (default 5, 0 disables)")], "requestBody": {"content": {"application/json": {"schema": {"type": "object"}}}}, "responses": {"202": {"description": "Queued"}, "200": {"description": "Deduplicated: {\"state\":\"deduplicated\"}"}}}},
            "/v1/messages": {
                "post": op("Send a message (use Idempotency-Key header to make retries safe)", Some(send_body), vec![json!({"name": "Idempotency-Key", "in": "header", "schema": {"type": "string", "maxLength": 128}}), wait, split, md], "202"),
                "get": op("List messages", None, vec![q("state", "queued|sending|sent|failed|dead"), q("limit", "Page size")], "200")
            },
            "/v1/messages/{id}": {"get": op("Message status with attempt log", None, vec![path_id()], "200")},
            "/v1/messages/{id}/retry": {"post": op("Retry a failed or dead message", None, vec![path_id()], "202")},
            "/v1/messages/{id}/recall": {"post": op("Recall a sent message (WeCom allows 24h)", None, vec![path_id()], "200")},
            "/v1/cards/update": {"post": op("Update a template card", Some(json!({"type": "object"})), vec![], "200")},
            "/v1/media": {"post": {"summary": "Upload media (multipart: type, file)", "security": [{"bearer": []}], "requestBody": {"content": {"multipart/form-data": {"schema": {"type": "object", "properties": {"type": {"type": "string"}, "file": {"type": "string", "format": "binary"}}}}}}, "responses": {"201": {"description": "Created"}}}},
            "/v1/media/{id}": {"get": op("Download uploaded media", None, vec![path_id()], "200")},
            "/v1/aibot/streams": {"post": op("Start a smart-robot streaming reply", Some(json!({"type": "object"})), vec![], "201")},
            "/v1/aibot/streams/{id}": {"patch": op("Append to or finish a stream", Some(json!({"type": "object"})), vec![path_id()], "200")},
            "/v1/aibot/cards/update": {"post": op("Update a smart-robot template card", Some(json!({"type": "object"})), vec![], "200")},
            "/sct/{key}": {"get": {"summary": "Server酱 compatible: /sct/<API key>[.send]?title=&desp=&to=", "parameters": [{"name": "key", "in": "path", "required": true, "schema": {"type": "string"}}, q("title", "Title"), q("desp", "Markdown body"), q("to", "Recipients (default: app default_to)")], "responses": {"200": {"description": "{code:0,data:{pushid}}"}}}},
            "/bark/{key}/{title}/{body}": {"get": {"summary": "Bark compatible: also /bark/{key}/{body}, /bark/{key}/{title}/{subtitle}/{body}, POST /bark/push {device_key,title,body}. level=critical|timeSensitive bypasses quiet hours", "parameters": [{"name": "key", "in": "path", "required": true, "schema": {"type": "string"}}, {"name": "title", "in": "path", "required": true, "schema": {"type": "string"}}, {"name": "body", "in": "path", "required": true, "schema": {"type": "string"}}, q("to", "Recipients (default: app default_to)")], "responses": {"200": {"description": "{code:200,message:success}"}}}},
            "/v1/events": {"get": op("List inbound events", None, vec![q("limit", "Page size")], "200")},
            "/v1/events/{id}/replay": {"post": op("Re-deliver an inbound event to the webhook", None, vec![path_id()], "202")}
        }
    })
}
