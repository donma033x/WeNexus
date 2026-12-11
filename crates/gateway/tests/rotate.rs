use gateway::{db::{self, Db}, p, rotate::reencrypt_all, secure::Keys};
use std::collections::BTreeMap;

fn keys(list: &[(i64, u8)]) -> Keys {
    Keys(list.iter().map(|(v, b)| (*v, [*b; 32])).collect::<BTreeMap<_, _>>())
}

#[tokio::test]
async fn rotation_reencrypts_everything_and_keeps_old_rows_readable_until_applied() {
    let dir = tempfile::tempdir().unwrap();
    let url = format!("sqlite://{}/t.db?mode=rwc", dir.path().display());
    let db = Db::connect(&url).await.unwrap();
    let old = keys(&[(1, 7)]);
    db.exec(
        "INSERT INTO apps (id, name, kind, corp_id, agent_id, secret_enc, key_version, cb_token, cb_aes_key_enc, hook_secret_enc, created_at) VALUES (?, 'a', 'app', 'c', 1, ?, 1, 't', ?, ?, 0)",
        p!["app_1", old.encrypt(1, b"sec", "secret", "app_1"), old.encrypt(1, b"aes", "cb_aes_key", "app_1"), old.encrypt(1, b"hook", "hook_secret", "app_1")],
    )
    .await
    .unwrap();
    db.exec("INSERT INTO settings (k, v) VALUES ('oidc', ?)", p![serde_json::json!({"client_secret_enc": hex::encode(old.encrypt(1, b"oi", "oidc_secret", "oidc")), "key_version": 1}).to_string()]).await.unwrap();

    let both = keys(&[(1, 7), (2, 9)]);
    // dry run changes nothing
    let r = reencrypt_all(&db, &both, false).await.unwrap();
    assert_eq!((r.apps, r.settings, r.applied), (1, 1, false));
    let row = db.one("SELECT key_version FROM apps WHERE id = 'app_1'", vec![]).await.unwrap().unwrap();
    assert_eq!(db::i(&row, "key_version"), 1);

    // apply: now readable with the new key alone
    let r = reencrypt_all(&db, &both, true).await.unwrap();
    assert!(r.applied && r.values == 4);
    let new_only = keys(&[(2, 9)]);
    let row = db.one("SELECT key_version, secret_enc, cb_aes_key_enc, hook_secret_enc FROM apps WHERE id = 'app_1'", vec![]).await.unwrap().unwrap();
    assert_eq!(db::i(&row, "key_version"), 2);
    assert_eq!(new_only.decrypt(2, &db::b(&row, "secret_enc"), "secret", "app_1").unwrap(), b"sec");
    assert_eq!(new_only.decrypt(2, &db::ob(&row, "cb_aes_key_enc").unwrap(), "cb_aes_key", "app_1").unwrap(), b"aes");
    assert_eq!(new_only.decrypt(2, &db::ob(&row, "hook_secret_enc").unwrap(), "hook_secret", "app_1").unwrap(), b"hook");
    // idempotent
    let r = reencrypt_all(&db, &both, true).await.unwrap();
    assert_eq!((r.apps, r.settings), (0, 0));
}

#[tokio::test]
async fn rotation_aborts_without_writing_when_a_row_cannot_be_decrypted() {
    let dir = tempfile::tempdir().unwrap();
    let url = format!("sqlite://{}/t.db?mode=rwc", dir.path().display());
    let db = Db::connect(&url).await.unwrap();
    let old = keys(&[(1, 7)]);
    for (id, k) in [("good", 7u8), ("bad", 3u8)] {
        let kk = keys(&[(1, k)]);
        db.exec(
            "INSERT INTO apps (id, name, kind, corp_id, agent_id, secret_enc, key_version, created_at) VALUES (?, 'a', 'app', ?, 1, ?, 1, 0)",
            p![id, id, kk.encrypt(1, b"s", "secret", id)],
        )
        .await
        .unwrap();
    }
    let _ = old;
    let err = reencrypt_all(&db, &keys(&[(1, 7), (2, 9)]), true).await.unwrap_err().to_string();
    assert!(err.contains("bad"), "{err}");
    let n = db.count("SELECT count(*) FROM apps WHERE key_version = 2", vec![]).await.unwrap();
    assert_eq!(n, 0);
}
