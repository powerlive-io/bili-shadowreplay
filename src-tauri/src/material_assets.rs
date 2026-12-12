//! Routes shared by the desktop static server and the web API. Both keep
//! running when Settings publishes a new material directory.
use std::{path::Path, sync::Arc};

use axum::{
    body::Body,
    extract::{Query, Request},
    http::{header, HeaderValue, StatusCode},
    response::IntoResponse,
    routing::get,
    Router,
};
use tokio::sync::RwLock;
use tower_http::services::ServeDir;

use crate::{config::Config, preview_audio, temp_storage::TempStorage};

pub(crate) fn router<S: Clone + Send + Sync + 'static>(
    config: Arc<RwLock<Config>>,
    temp_storage: TempStorage,
) -> Router<S> {
    let audio_config = config.clone();
    Router::new()
        .route(
            "/preview_audio",
            get(
                move |Query(query): Query<preview_audio::ChunkQuery>| async move {
                    let output = audio_config.read().await.output.clone();
                    preview_audio::respond(Path::new(&output), temp_storage.root(), query).await
                },
            ),
        )
        .nest_service(
            "/output",
            get(move |request: Request| async move {
                let output = config.read().await.output.clone();
                let screenshot = request.uri().path().starts_with("/screenshots/");
                match ServeDir::new(output).try_call(request).await {
                    Ok(response) => {
                        let mut response = response.map(Body::new);
                        if screenshot {
                            // Different roots can contain different PNGs at the same URL.
                            response.headers_mut().insert(
                                header::CACHE_CONTROL,
                                HeaderValue::from_static("no-store"),
                            );
                        }
                        response
                    }
                    Err(error) => {
                        log::warn!("Cannot serve material: {error}");
                        StatusCode::INTERNAL_SERVER_ERROR.into_response()
                    }
                }
            }),
        )
}
