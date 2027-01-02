mod app_state;
#[allow(dead_code)] // Trash and confirmation queries come in later steps.
mod attachments;
mod attachment_refs;
#[allow(dead_code)] // Replacement confirmation and some result fields are wired in later steps.
mod attachment_publication;
mod attachment_trash;
mod edit_locks;
mod error;
mod html_sanitizer;
mod markdown;
mod media_storage;
#[allow(dead_code)] // The site settings reader is used in the next moderation steps.
mod moderation;
mod page_metadata;
mod page_categories;
mod page_path;
mod render_cache;
mod revision_store;
mod routes;

use crate::app_state::AppState;
use axum::{
    routing::{get, post},
    Router,
};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePool, SqliteSynchronous};
use std::sync::Arc;
use tera::Tera;
use tower_http::services::ServeDir;

#[tokio::main]
async fn main() {
    // Maintenance is an explicit CLI operation, never part of a page request.
    let args: Vec<String> = std::env::args().skip(1).collect();
    let rebuild = match args.as_slice() {
        [] => None,
        [command] if command == "--rebuild-render-cache" => Some(false),
        [command, flag] if command == "--rebuild-render-cache" && flag == "--force" => Some(true),
        _ => {
            eprintln!("Uso: dawiki [--rebuild-render-cache [--force]]");
            std::process::exit(2);
        }
    };

    dotenvy::dotenv().ok();

    let database_url = std::env::var("DATABASE_URL")
        .expect("DATABASE_URL non impostata");

    // The permanent-deletion marker must survive a crash before any blob
    // can be unlinked. EXTRA also syncs the journal directory in DELETE mode.
    let database_options = database_url.parse::<SqliteConnectOptions>()
        .expect("DATABASE_URL non valido")
        .synchronous(SqliteSynchronous::Extra);
    let database = SqlitePool::connect_with(database_options)
        .await
        .expect("Impossibile connettersi al database");

    sqlx::migrate!()
        .run(&database)
        .await
        .expect("Errore durante l'esecuzione delle migrazioni");

    if let Some(force) = rebuild {
        match render_cache::rebuild(&database, force).await {
            Ok(report) => {
                println!("Versione del renderer: {}", render_cache::RENDER_VERSION);
                println!("Pagine selezionate: {}", report.selected);
                println!("Cache rigenerate: {}", report.updated);
                println!("Pagine saltate (variate o già aggiornate): {}", report.skipped);
                println!("Cache ancora mancanti/obsolete: {}", report.remaining);
                database.close().await;
                if report.remaining != 0 || (force && report.skipped != 0) {
                    eprintln!("Rigenerazione incompleta. Arresta eventuali altri processi DaWiki e ripeti il comando.");
                    std::process::exit(1);
                }
            }
            Err(error) => {
                eprintln!("Rigenerazione interrotta: {error:?}. Le cache già aggiornate restano valide; ripeti il comando.");
                database.close().await;
                std::process::exit(1);
            }
        }
        return;
    }

    let tera = Tera::new("templates/**/*")
        .expect("Errore nel caricamento dei template");

    let media_storage = media_storage::MediaStorage::from_env()
        .expect("Impossibile inizializzare lo storage degli allegati");

    let attachment_body_limit = media_storage.max_upload_bytes() as usize + 64 * 1024;
    let state = Arc::new(AppState { database, tera });

    let static_files = ServeDir::new("static");

    let app = Router::new()
        .route("/", get(routes::pages::view_home))
        .route("/~registrazione", get(routes::auth::show_registration))
        .route("/~registrazione", post(routes::auth::register))
        .route("/~login", get(routes::auth::show_login).post(routes::auth::login))
        .route("/~profilo", get(routes::auth::profile))
        .route("/~admin", get(routes::admin::dashboard))
        .route("/~admin/moderazione", get(routes::admin::site_moderation)
            .post(routes::admin::change_site_moderation)
            .route_layer(axum::extract::DefaultBodyLimit::max(8192)))
        .route("/~admin/manutenzione", get(routes::admin::maintenance)
            .post(routes::admin::change_maintenance)
            .route_layer(axum::extract::DefaultBodyLimit::max(32 * 1024)))
        .route("/~admin/utenti", get(routes::admin::users))
        .route("/~admin/utenti/fiducia", post(routes::admin::change_trust)
            .route_layer(axum::extract::DefaultBodyLimit::max(8192)))
        .route("/~admin/utenti/{id}", get(routes::admin::user_detail))
        .route("/~admin/utenti/{id}/ruolo", post(routes::admin::change_role)
            .route_layer(axum::extract::DefaultBodyLimit::max(4096)))
        .route("/~admin/utenti/{id}/moderazione", post(routes::admin::change_moderation)
            .route_layer(axum::extract::DefaultBodyLimit::max(4096)))
        .route("/~admin/registro", get(routes::admin::role_log))
        .route("/~logout", post(routes::auth::logout))
        .route("/~nuova", get(routes::pages::show_create_form))
        .route("/~nuova", post(routes::pages::create_page))
        .route("/~modifica/{*path}", get(routes::editing::show_edit_form))
        .route("/~modifica/{*path}", post(routes::editing::update_page))
        .route("/~blocco/acquisisci", post(routes::editing::acquire_lock))
        .route("/~blocco/rinnova", post(routes::editing::renew_lock))
        .route("/~blocco/rilascia", post(routes::editing::release_lock))
        .route("/~revisione/{number}/{*path}", get(routes::pages::view_revision))
        .route("/~ripristina/{number}/{*path}", get(routes::pages::show_restore_form).post(routes::pages::restore_revision))
        .route("/~diff/{*path}", get(routes::pages::view_diff))
        .route("/ModificheRecenti", get(routes::pages::view_recent_changes))
        .route("/~rinomina/{*path}", get(routes::page_rename::show).post(routes::page_rename::apply))
        .route("/~redirect", get(routes::redirects::list).post(routes::redirects::create))
        .route("/~redirect/elimina", post(routes::redirects::remove))
        .route("/~ricerca", get(routes::search::view))
        .route("/~categorie", get(routes::categories::index))
        .route("/~categoria/{name}", get(routes::categories::view))
        .route("/~gestione-categorie", get(routes::categories::manage)
            .post(routes::categories::create)
            .route_layer(axum::extract::DefaultBodyLimit::max(4096)))
        .route("/~gestione-categorie/{id}", get(routes::categories::edit_form)
            .post(routes::categories::update)
            .route_layer(axum::extract::DefaultBodyLimit::max(4096)))
        .route("/~gestione-categorie/{id}/elimina", post(routes::categories::remove)
            .route_layer(axum::extract::DefaultBodyLimit::max(4096)))
        .route("/~cestino", get(routes::page_lifecycle::list))
        .route("/~elimina/{*path}", get(routes::page_delete::show).post(routes::page_delete::apply)
            .route_layer(axum::extract::DefaultBodyLimit::max(4096)))
        .route("/~stato-pagina/{*path}", get(routes::page_lifecycle::show).post(routes::page_lifecycle::apply))
        .route("/~protezione/{*path}", get(routes::page_protection::show).post(routes::page_protection::apply)
            .route_layer(axum::extract::DefaultBodyLimit::max(4096)))
        // Step 1: direct test route only; do not expose in the action menu
        // until all read-side visibility controls are implemented in Step 2.
        .route("/~visibilita/{*path}", get(routes::page_visibility::show).post(routes::page_visibility::apply)
            .route_layer(axum::extract::DefaultBodyLimit::max(4096)))
        .route("/~storico/{*path}", get(routes::pages::view_history))
        .route("/~sorgente/{*path}", get(routes::pages::view_source))
        .route("/~archivio-allegati", get(routes::page_attachments::archive))
        .route("/~archivio-allegati/gestione",
            get(routes::page_attachments::archive_manage_show)
                .post(routes::page_attachments::archive_manage_apply)
                .route_layer(axum::extract::DefaultBodyLimit::max(4096))
                .route_layer(axum::Extension(media_storage.clone())))
        .route("/~archivio-allegati/sostituisci/{id}",
            get(routes::page_attachments::archive_replace_show)
                .post(routes::page_attachments::archive_replace_apply)
                .route_layer(axum::extract::DefaultBodyLimit::max(attachment_body_limit))
                .route_layer(axum::Extension(media_storage.clone())))
        .route("/~allegati/{*path}",
            get(routes::page_attachments::show)
                .post(routes::page_attachments::upload)
                .route_layer(axum::extract::DefaultBodyLimit::max(attachment_body_limit))
                .route_layer(axum::Extension(media_storage.clone())))
        .route("/~gestione-allegati/{*path}",
            get(routes::page_attachments::manage_show)
                .post(routes::page_attachments::manage_apply)
                .route_layer(axum::extract::DefaultBodyLimit::max(4096))
                .route_layer(axum::Extension(media_storage.clone())))
        .route("/~media-cestino/{id}",
            get(routes::media::serve_trashed).layer(axum::Extension(media_storage.clone())))
        .route("/~media/{id}/{file_name}",
            get(routes::media::serve).layer(axum::Extension(media_storage)))
        .route("/{*path}", get(routes::pages::view_page))
        .nest_service("/static", static_files)
        .layer(axum::middleware::from_fn_with_state(state.clone(), routes::maintenance::gate))
        .with_state(state);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:3000")
        .await
        .expect("Impossibile avviare il server sulla porta 3000");

    println!("Server avviato: http://127.0.0.1:3000");

    axum::serve(listener, app)
        .await
        .expect("Errore del server Axum");
}
