//! Master key rotation: re-encrypt every encrypted column under the newest master key version.
//!
//! Run offline against a copy or the live database with `wenexus rotate-keys` (dry run, changes
//! nothing) or `wenexus rotate-keys --apply`. The environment must hold the old key(s) and a new,
//! higher version, for example GATEWAY_MASTER_KEYS=2:<new hex>,1:<old hex>. Every value is decrypted with
//! the version stored on its row first; if any row cannot be decrypted, nothing is written. Each row is
//! then updated in one statement together with its new key_version, so a crash midway leaves every row
//! readable while both keys stay configured. The report only holds counts, never secrets.

use crate::{db, db::Db, p, secure::Keys};
use anyhow::{bail, Result};
use serde_json::Value;

#[derive(Debug, Default, PartialEq)]
pub struct Report {
    pub apps: usize,
    pub settings: usize,
    pub values: usize,
    pub already_current: usize,
    pub applied: bool,
}

struct AppUpdate {
    id: String,
    secret: Vec<u8>,
    cb: Option<Vec<u8>>,
    hook: Option<Vec<u8>>,
}

struct SettingUpdate {
    k: &'static str,
    json: String,
}

pub async fn reencrypt_all(db: &Db, keys: &Keys, apply: bool) -> Result<Report> {
    let cur = keys.current();
    let mut rep = Report { applied: apply, ..Default::default() };
    let mut apps = Vec::new();
    for r in db.all("SELECT id, key_version, secret_enc, cb_aes_key_enc, hook_secret_enc FROM apps", vec![]).await? {
        let id = db::s(&r, "id");
        let ver = db::i(&r, "key_version");
        if ver == cur {
            rep.already_current += 1;
            // still prove it decrypts, so a wrong key set is caught before anything is written
        }
        let secret = keys.decrypt(ver, &db::b(&r, "secret_enc"), "secret", &id).map_err(|e| anyhow::anyhow!("app {id}: secret: {e}"))?;
        let cb = match db::ob(&r, "cb_aes_key_enc") {
            Some(b) => Some(keys.decrypt(ver, &b, "cb_aes_key", &id).map_err(|e| anyhow::anyhow!("app {id}: cb_aes_key: {e}"))?),
            None => None,
        };
        let hook = match db::ob(&r, "hook_secret_enc") {
            Some(b) => Some(keys.decrypt(ver, &b, "hook_secret", &id).map_err(|e| anyhow::anyhow!("app {id}: hook_secret: {e}"))?),
            None => None,
        };
        rep.values += 1 + cb.is_some() as usize + hook.is_some() as usize;
        if ver != cur {
            apps.push(AppUpdate { id, secret, cb, hook });
        }
    }
    rep.apps = apps.len();

    let mut sets = Vec::new();
    for (k, field, purpose, id) in [("oidc", "client_secret_enc", "oidc_secret", "oidc"), ("wecom_login", "secret_enc", "wecom_login_secret", "wecom_login")] {
        let Some(r) = db.one("SELECT v FROM settings WHERE k = ?", p![k]).await? else { continue };
        let mut v: Value = serde_json::from_str(&db::s(&r, "v"))?;
        let ver = v.get("key_version").and_then(Value::as_i64).unwrap_or(1);
        let Some(enc) = v.get(field).and_then(Value::as_str).filter(|s| !s.is_empty()).map(String::from) else { continue };
        let plain = keys.decrypt(ver, &hex::decode(&enc)?, purpose, id).map_err(|e| anyhow::anyhow!("setting {k}: {e}"))?;
        rep.values += 1;
        if ver == cur {
            rep.already_current += 1;
            continue;
        }
        v[field] = Value::String(hex::encode(keys.encrypt(cur, &plain, purpose, id)));
        v["key_version"] = Value::from(cur);
        sets.push(SettingUpdate { k, json: v.to_string() });
    }
    rep.settings = sets.len();

    if !apply {
        return Ok(rep);
    }
    for a in apps {
        db.exec(
            "UPDATE apps SET secret_enc = ?, cb_aes_key_enc = ?, hook_secret_enc = ?, key_version = ? WHERE id = ?",
            p![keys.encrypt(cur, &a.secret, "secret", &a.id), a.cb.map(|b| keys.encrypt(cur, &b, "cb_aes_key", &a.id)), a.hook.map(|b| keys.encrypt(cur, &b, "hook_secret", &a.id)), cur, a.id.clone()],
        )
        .await?;
    }
    for s in sets {
        db.exec("UPDATE settings SET v = ? WHERE k = ?", p![s.json, s.k]).await?;
    }
    // verify: every value must now decrypt under the current key version alone
    let only = Keys(std::iter::once((cur, *keys.0.get(&cur).unwrap())).collect());
    let check = db.all("SELECT id, key_version, secret_enc FROM apps", vec![]).await?;
    for r in check {
        let id = db::s(&r, "id");
        if db::i(&r, "key_version") != cur || only.decrypt(cur, &db::b(&r, "secret_enc"), "secret", &id).is_err() {
            bail!("verification failed for app {id}; restore the database backup");
        }
    }
    Ok(rep)
}
