CREATE TABLE IF NOT EXISTS apps (
  id TEXT PRIMARY KEY, name TEXT NOT NULL, kind TEXT NOT NULL DEFAULT 'app',
  corp_id TEXT NOT NULL, agent_id BIGINT NOT NULL,
  secret_enc {BLOB} NOT NULL, key_version BIGINT NOT NULL DEFAULT 1,
  cb_token TEXT, cb_aes_key_enc {BLOB},
  hook_url TEXT, hook_secret_enc {BLOB},
  app_name TEXT, allow_users TEXT NOT NULL DEFAULT '[]', allow_parties TEXT NOT NULL DEFAULT '[]', allow_tags TEXT NOT NULL DEFAULT '[]',
  status TEXT NOT NULL DEFAULT 'active', error_code TEXT,
  owner_id TEXT, enabled BIGINT NOT NULL DEFAULT 1, last_verified_at BIGINT, created_at BIGINT NOT NULL,
  UNIQUE (corp_id, agent_id)
);
CREATE TABLE IF NOT EXISTS api_keys (
  id TEXT PRIMARY KEY, app_id TEXT NOT NULL, name TEXT NOT NULL, prefix TEXT NOT NULL,
  key_hash {BLOB} NOT NULL UNIQUE, rate_limit_per_min BIGINT NOT NULL DEFAULT 60,
  expires_at BIGINT, last_used_at BIGINT, revoked_at BIGINT, created_at BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS outbox (
  id TEXT PRIMARY KEY, app_id TEXT NOT NULL, key_id TEXT,
  idem_key TEXT, request_hash {BLOB}, payload TEXT NOT NULL,
  state TEXT NOT NULL, attempts BIGINT NOT NULL DEFAULT 0, max_attempts BIGINT NOT NULL DEFAULT 5,
  next_at BIGINT NOT NULL, lease_until BIGINT,
  wecom_msgid TEXT, invalid TEXT NOT NULL DEFAULT '[]',
  error_code TEXT, errcode BIGINT, errmsg TEXT,
  created_at BIGINT NOT NULL, sent_at BIGINT,
  UNIQUE (app_id, idem_key)
);
CREATE INDEX IF NOT EXISTS outbox_due ON outbox (state, next_at);
CREATE INDEX IF NOT EXISTS outbox_key_time ON outbox (key_id, created_at);
CREATE TABLE IF NOT EXISTS attempt_log (
  id TEXT PRIMARY KEY, message_id TEXT NOT NULL, attempt_no BIGINT NOT NULL,
  errcode BIGINT, errmsg TEXT, latency_ms BIGINT, created_at BIGINT NOT NULL
);
CREATE INDEX IF NOT EXISTS attempt_msg ON attempt_log (message_id, created_at);
CREATE TABLE IF NOT EXISTS media (
  id TEXT PRIMARY KEY, app_id TEXT NOT NULL, direction TEXT NOT NULL, kind TEXT NOT NULL,
  filename TEXT, mime TEXT, size BIGINT NOT NULL, sha256 TEXT NOT NULL, path TEXT NOT NULL,
  wecom_media_id TEXT, wecom_expires_at BIGINT, expires_at BIGINT NOT NULL, created_at BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS inbox (
  id TEXT PRIMARY KEY, app_id TEXT NOT NULL, dedup_key TEXT NOT NULL,
  msg_type TEXT NOT NULL, from_user TEXT, raw_xml TEXT NOT NULL, event_json TEXT NOT NULL,
  media_id TEXT, state TEXT NOT NULL, attempts BIGINT NOT NULL DEFAULT 0,
  next_at BIGINT NOT NULL, lease_until BIGINT, last_error TEXT, created_at BIGINT NOT NULL,
  UNIQUE (app_id, dedup_key)
);
CREATE INDEX IF NOT EXISTS inbox_due ON inbox (state, next_at);
CREATE TABLE IF NOT EXISTS audit_log (
  id TEXT PRIMARY KEY, actor TEXT, action TEXT NOT NULL, target TEXT, created_at BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS users (
  id TEXT PRIMARY KEY, email TEXT NOT NULL UNIQUE, password_hash TEXT NOT NULL,
  role TEXT NOT NULL DEFAULT 'member', disabled BIGINT NOT NULL DEFAULT 0, created_at BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS settings (k TEXT PRIMARY KEY, v TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS sessions (
  token_hash {BLOB} PRIMARY KEY, user_id TEXT NOT NULL, expires_at BIGINT NOT NULL, created_at BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS identities (
  issuer TEXT NOT NULL, sub TEXT NOT NULL, user_id TEXT NOT NULL, created_at BIGINT NOT NULL,
  PRIMARY KEY (issuer, sub)
);
CREATE TABLE IF NOT EXISTS aibot_ctx (
  id TEXT PRIMARY KEY, app_id TEXT NOT NULL, msgid TEXT NOT NULL,
  req_id TEXT, response_url TEXT, response_url_used BIGINT NOT NULL DEFAULT 0,
  chat_type TEXT, chat_id TEXT, from_user TEXT, event_id TEXT,
  expires_at BIGINT NOT NULL, created_at BIGINT NOT NULL,
  UNIQUE (app_id, msgid)
);
CREATE INDEX IF NOT EXISTS aibot_ctx_event ON aibot_ctx (app_id, event_id);
CREATE TABLE IF NOT EXISTS aibot_stream (
  stream_id TEXT NOT NULL, app_id TEXT NOT NULL, ctx_id TEXT NOT NULL,
  content TEXT NOT NULL DEFAULT '', finish BIGINT NOT NULL DEFAULT 0, msg_item TEXT, feedback_id TEXT,
  started_at BIGINT NOT NULL, updated_at BIGINT NOT NULL,
  PRIMARY KEY (app_id, stream_id)
);
CREATE TABLE IF NOT EXISTS kf_cursor (
  app_id TEXT NOT NULL, open_kfid TEXT NOT NULL, cursor TEXT NOT NULL, updated_at BIGINT NOT NULL,
  PRIMARY KEY (app_id, open_kfid)
);
CREATE TABLE IF NOT EXISTS kf_quota (
  app_id TEXT NOT NULL, open_kfid TEXT NOT NULL, external_userid TEXT NOT NULL,
  last_in_ms BIGINT NOT NULL, sent BIGINT NOT NULL DEFAULT 0,
  PRIMARY KEY (app_id, open_kfid, external_userid)
)
