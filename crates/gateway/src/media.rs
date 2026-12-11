use crate::{
    db::{self, now_ms},
    errors::ApiError,
    p, secure, St,
};
use serde_json::{json, Value};
use sqlx::any::AnyRow;

pub const MB: usize = 1024 * 1024;

pub fn limit_for(kind: &str) -> usize {
    match kind {
        "image" => 10 * MB,
        "voice" => 2 * MB,
        "video" => 10 * MB,
        _ => 20 * MB,
    }
}

pub fn infer_kind(mime: &str, filename: &str) -> &'static str {
    let f = filename.to_ascii_lowercase();
    if mime.starts_with("image/") || f.ends_with(".jpg") || f.ends_with(".jpeg") || f.ends_with(".png") {
        "image"
    } else if mime == "audio/amr" || f.ends_with(".amr") {
        "voice"
    } else if mime.starts_with("video/") || f.ends_with(".mp4") {
        "video"
    } else {
        "file"
    }
}

pub fn validate(kind: &str, size: usize) -> Result<(), ApiError> {
    if !["image", "voice", "video", "file"].contains(&kind) {
        return Err(ApiError::bad("type 只能是 image / voice / video / file", ""));
    }
    if size == 0 {
        return Err(ApiError::new(400, "MEDIA_INVALID", "文件为空", "上传非空文件"));
    }
    let lim = limit_for(kind);
    if size > lim {
        return Err(ApiError::new(413, "MEDIA_TOO_LARGE", format!("{kind} 为 {size} 字节，超过 {lim} 字节上限"), "图片 ≤10MB，语音 amr ≤2MB，视频 ≤10MB，文件 ≤20MB").with_detail(json!({"size": size, "limit": lim})));
    }
    Ok(())
}

pub async fn save(st: &St, app_id: &str, direction: &str, kind: &str, filename: Option<&str>, mime: Option<&str>, bytes: &[u8], wecom_media_id: Option<&str>) -> anyhow::Result<String> {
    let id = secure::new_id("med");
    let dir = st.cfg.media_dir.join(app_id);
    tokio::fs::create_dir_all(&dir).await?;
    let path = dir.join(&id);
    tokio::fs::write(&path, bytes).await?;
    let now = now_ms();
    st.db
        .exec(
            "INSERT INTO media (id, app_id, direction, kind, filename, mime, size, sha256, path, wecom_media_id, wecom_expires_at, expires_at, created_at) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?)",
            p![id.clone(), app_id, direction, kind, filename, mime, bytes.len() as i64, secure::sha256_hex(bytes), path.to_string_lossy().to_string(), wecom_media_id, wecom_media_id.map(|_| now + 3 * 86400 * 1000 - 3600 * 1000), now + st.rt().media_retention_days * 86400 * 1000, now],
        )
        .await?;
    Ok(id)
}

pub fn view(r: &AnyRow) -> Value {
    json!({
        "id": db::s(r, "id"), "direction": db::s(r, "direction"), "kind": db::s(r, "kind"),
        "filename": db::os(r, "filename"), "mime": db::os(r, "mime"), "size": db::i(r, "size"),
        "sha256": db::s(r, "sha256"), "expires_at": db::i(r, "expires_at"), "created_at": db::i(r, "created_at"),
    })
}

pub async fn get(st: &St, app_id: &str, id: &str) -> Result<AnyRow, ApiError> {
    st.db
        .one("SELECT * FROM media WHERE id = ? AND app_id = ?", p![id, app_id])
        .await?
        .ok_or_else(|| ApiError::new(404, "MEDIA_NOT_FOUND", "媒体不存在或已过期", "重新上传媒体"))
}

pub async fn cleanup_loop(st: St) {
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(600)).await;
        let _ = cleanup_once(&st).await;
    }
}

pub async fn cleanup_once(st: &St) -> anyhow::Result<usize> {
    let rows = st.db.all("SELECT id, path FROM media WHERE expires_at < ?", p![now_ms()]).await?;
    for r in &rows {
        let _ = tokio::fs::remove_file(db::s(r, "path")).await;
        st.db.exec("DELETE FROM media WHERE id = ?", p![db::s(r, "id")]).await?;
    }
    Ok(rows.len())
}
