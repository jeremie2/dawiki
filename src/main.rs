mod app_state;
mod edit_locks;
mod error;
mod html_sanitizer;
mod markdown;
mod page_metadata;
mod page_path;
mod revision_store;
mod routes;

#[cfg(test)]
mod render_benchmark;

use crate::app_state::AppState;
use axum::{
    routing::{get, post},
    Router,
};
use sqlx::sqlite::SqlitePool;
use std::sync::Arc;
use tera::Tera;
use tower_http::services::ServeDir;

const HOME_PAGE_PATH: &str = "Documentazione";

#[tokio::main]
async fn main() {
    dotenvy::dotenv().ok();

    let database_url = std::env::var("DATABASE_URL")
        .expect("DATABASE_URL non impostata");

    let database = SqlitePool::connect(&database_url)
        .await
        .expect("Impossibile connettersi al database");

    sqlx::migrate!()
        .run(&database)
        .await
        .expect("Errore durante l'esecuzione delle migrazioni");

    let tera = Tera::new("templates/**/*")
        .expect("Errore nel caricamento dei template");

    let state = Arc::new(AppState { database, tera });

    let static_files = ServeDir::new("static");

    let app = Router::new()
        .route("/", get(routes::pages::view_home))
        .route("/~registrazione", get(routes::auth::show_registration))
        .route("/~registrazione", post(routes::auth::register))
        .route("/~login", get(routes::auth::show_login).post(routes::auth::login))
        .route("/~profilo", get(routes::auth::profile))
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
        .route("/~storico/{*path}", get(routes::pages::view_history))
        .route("/~sorgente/{*path}", get(routes::pages::view_source))
        .route("/{*path}", get(routes::pages::view_page))
        .nest_service("/static", static_files)
        .with_state(state);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:3000")
        .await
        .expect("Impossibile avviare il server sulla porta 3000");

    println!("Server avviato: http://127.0.0.1:3000");

    axum::serve(listener, app)
        .await
        .expect("Errore del server Axum");
}
