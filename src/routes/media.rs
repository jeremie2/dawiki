//! Public read-only media endpoint. Attachments are public like current pages;
//! future read ACLs must be enforced here as well. Trash previews are private.
use std::{io, sync::Arc};

use axum::{
    body::Body,
    extract::{Path, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Extension,
};

use crate::{
    app_state::AppState,
    attachments,
    media_storage::{self, MediaStorage},
};

fn media_response(mut response: Response) -> Response {
    let headers = response.headers_mut();
    // Stable URL, mutable content: even 404 must not be cached.
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("default-src 'none'; sandbox"));
    response
}

fn missing() -> Response {
    media_response((StatusCode::NOT_FOUND, "Immagine non disponibile.").into_response())
}

fn failure(error: impl std::fmt::Display) -> Response {
    eprintln!("Errore lettura allegato: {error}");
    media_response((StatusCode::INTERNAL_SERVER_ERROR, "Impossibile leggere l'immagine.").into_response())
}

pub async fn serve(
    State(state): State<Arc<AppState>>,
    Extension(storage): Extension<MediaStorage>,
    Path((id, file_name)): Path<(i64, String)>,
) -> Response {
    let Some(media_type) = media_storage::media_type(&file_name) else { return missing(); };
    if id <= 0 {
        return missing();
    }
    let attachment = {
        let mut connection = match state.database.acquire().await {
            Ok(connection) => connection,
            Err(error) => return failure(error),
        };
        match attachments::find(&mut connection, id, &file_name).await {
            Ok(Some(attachment)) => attachment,
            Ok(None) => return missing(),
            Err(error) => return failure(error),
        }
    };
    let Some(key) = attachment.active_storage_key else { return missing(); };
    let (Some(stored_type), Some(size)) = (attachment.active_media_type, attachment.active_size_bytes) else {
        return failure("Metadati allegato incompleti");
    };
    serve_blob(storage, key, size, &stored_type, media_type).await
}

/// Private preview by trash row ID. Unlike the public stable media URL, this
/// route is not usable anonymously and ceases to resolve after restoration.
/// The current permission is checked against the owner in the lookup itself.
pub async fn serve_trashed(
    State(state): State<Arc<AppState>>,
    Extension(storage): Extension<MediaStorage>,
    Path(id): Path<i64>,
    headers: HeaderMap,
) -> Response {
    if id <= 0 { return missing(); }
    let actor = match super::auth::current_user(&state, &headers).await {
        Ok(Some(user)) => user,
        Ok(None) => return missing(),
        Err(error) => return failure(format!("{error:?}")),
    };
    let row = sqlx::query_as::<_, (String, String, String, i64)>(
        "SELECT a.file_name,t.storage_key,t.media_type,t.size_bytes
         FROM attachment_trash t JOIN attachments a ON a.id=t.attachment_id
         LEFT JOIN pages p ON p.id=a.owner_page_id JOIN users u ON u.id=?
         WHERE t.id=? AND t.purge_pending=0 AND (u.role IN ('staff','admin') OR (u.role='user' AND p.write_restricted=0))",
    ).bind(actor.id).bind(id).fetch_optional(&state.database).await;
    let (name, key, stored_type, size) = match row {
        Ok(Some(row)) => row,
        Ok(None) => return missing(),
        Err(error) => return failure(error),
    };
    let Some(media_type) = media_storage::media_type(&name) else { return missing(); };
    serve_blob(storage, key, size, &stored_type, media_type).await
}

async fn serve_blob(
    storage: MediaStorage,
    key: String,
    size: i64,
    stored_type: &str,
    media_type: &'static str,
) -> Response {
    if stored_type != media_type {
        return failure("Tipo MIME non coerente con il nome");
    }

    let data = match tokio::task::spawn_blocking(move || storage.read(&key, size)).await {
        Ok(Ok(data)) => data,
        Ok(Err(error)) if error.kind() == io::ErrorKind::NotFound => {
            eprintln!("File fisico mancante per allegato");
            return missing();
        }
        Ok(Err(error)) => return failure(error),
        Err(error) => return failure(error),
    };
    if !media_storage::matches_signature(media_type, &data) {
        return failure("Firma del file non coerente con il tipo MIME");
    }
    let mut response = Response::new(Body::from(data));
    response.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static(media_type));
    // The safe public filename is deliberately not copied into an HTTP header.
    media_response(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;
    use sqlx::sqlite::SqlitePoolOptions;
    use crate::media_storage::TestDirectory;

    // Real tiny PNG fixtures: no decoder dependency required for this step.
    const FIRST: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d,
        0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01,
        0x08, 0x02, 0x00, 0x00, 0x00, 0x90, 0x77, 0x53, 0xde, 0x00, 0x00, 0x00,
        0x0c, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0x00,
        0x00, 0x03, 0x01, 0x01, 0x00, 0xc9, 0xfe, 0x92, 0xef, 0x00, 0x00, 0x00,
        0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];
    const SECOND: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d,
        0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01,
        0x08, 0x02, 0x00, 0x00, 0x00, 0x90, 0x77, 0x53, 0xde, 0x00, 0x00, 0x00,
        0x0c, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x60, 0x60, 0xf8, 0x0f,
        0x00, 0x01, 0x03, 0x01, 0x00, 0x08, 0x89, 0xc2, 0xec, 0x00, 0x00, 0x00,
        0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];

    async fn get(state: &Arc<AppState>, storage: &MediaStorage, id: i64, name: &str) -> Response {
        serve(State(state.clone()), Extension(storage.clone()), Path((id, name.into()))).await
    }

    #[tokio::test]
    async fn media_url_serves_only_the_active_image_and_never_caches() {
        let temporary = TestDirectory::new();
        let storage = temporary.storage(1024);
        let db = SqlitePoolOptions::new().max_connections(1)
            .connect("sqlite::memory:").await.unwrap();
        sqlx::migrate!().run(&db).await.unwrap();
        sqlx::query("INSERT INTO pages(id,path,title,markdown) VALUES(1,'Owner','Owner','')")
            .execute(&db).await.unwrap();
        let key1 = storage.store(FIRST).unwrap();
        let key2 = storage.store(SECOND).unwrap();
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO attachments(owner_page_id,file_name,active_storage_key,active_media_type,
             active_size_bytes,active_uploaded_at)
             VALUES(1,'picture.png',?,'image/png',?,CURRENT_TIMESTAMP) RETURNING id",
        ).bind(&key1).bind(FIRST.len() as i64).fetch_one(&db).await.unwrap();

        let state = Arc::new(AppState { database: db, tera: tera::Tera::default() });
        let response = get(&state, &storage, id, "picture.png").await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CONTENT_TYPE], "image/png");
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(response.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_eq!(to_bytes(response.into_body(), 1024).await.unwrap().as_ref(), FIRST);
        for (bad_id, bad_name) in [(id, "wrong.png"), (id, "../picture.png"), (id, "Picture.png"), (id+1, "picture.png")] {
            let response = get(&state, &storage, bad_id, bad_name).await;
            assert_eq!(response.status(), StatusCode::NOT_FOUND);
            assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        }

        // Test fixture only: simulate the metadata transition in one transaction.
        // The application will get its own publication service in the next step.
        let mut tx = state.database.begin().await.unwrap();
        sqlx::query(
            "UPDATE attachments SET active_storage_key=NULL,active_media_type=NULL,
             active_size_bytes=NULL,active_uploaded_at=NULL,active_uploaded_by=NULL WHERE id=?",
        ).bind(id).execute(&mut *tx).await.unwrap();
        sqlx::query(
            "INSERT INTO attachment_trash(attachment_id,storage_key,media_type,size_bytes,uploaded_at)
             VALUES(?,?,'image/png',?,CURRENT_TIMESTAMP)",
        ).bind(id).bind(&key1).bind(FIRST.len() as i64).execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(get(&state, &storage, id, "picture.png").await.status(), StatusCode::NOT_FOUND);
        assert_eq!(storage.read(&key1, FIRST.len() as i64).unwrap().as_slice(), FIRST);

        sqlx::query(
            "UPDATE attachments SET active_storage_key=?,active_media_type='image/png',
             active_size_bytes=?,active_uploaded_at=CURRENT_TIMESTAMP WHERE id=?",
        ).bind(&key2).bind(SECOND.len() as i64).bind(id)
            .execute(&state.database).await.unwrap();
        let response = get(&state, &storage, id, "picture.png").await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(to_bytes(response.into_body(), 1024).await.unwrap().as_ref(), SECOND);

        // Missing and invalid blobs never fall back to the trash.
        sqlx::query("UPDATE attachments SET active_storage_key=? WHERE id=?")
            .bind("f".repeat(64)).bind(id).execute(&state.database).await.unwrap();
        assert_eq!(get(&state, &storage, id, "picture.png").await.status(), StatusCode::NOT_FOUND);
        let invalid = storage.store(b"not an image").unwrap();
        sqlx::query("UPDATE attachments SET active_storage_key=?,active_size_bytes=12 WHERE id=?")
            .bind(invalid).bind(id).execute(&state.database).await.unwrap();
        assert_eq!(get(&state, &storage, id, "picture.png").await.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }
}
