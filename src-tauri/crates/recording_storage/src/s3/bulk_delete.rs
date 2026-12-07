//! object_store 0.12 retries all HTTP 5xx before returning to `delete_stream`.
//! Surface an unsupported DeleteObjects operation before that retry loop; leave
//! signing, connection pooling, and retries for transient failures to the SDK.
use std::{error::Error, fmt};

use async_trait::async_trait;
use object_store::client::{
    HttpClient, HttpConnector, HttpError, HttpErrorKind, HttpRequest, HttpResponse, HttpService,
    ReqwestConnector,
};
use reqwest::{Method, StatusCode};

#[derive(Debug)]
pub(super) struct Connector;

impl HttpConnector for Connector {
    fn connect(&self, options: &object_store::ClientOptions) -> object_store::Result<HttpClient> {
        let client = ReqwestConnector::default().connect(options)?;
        Ok(HttpClient::new(Service(client)))
    }
}

#[derive(Debug)]
struct Service(HttpClient);

#[async_trait]
impl HttpService for Service {
    async fn call(&self, request: HttpRequest) -> Result<HttpResponse, HttpError> {
        let is_delete_objects = request.method() == Method::POST
            && request.uri().query().is_some_and(|query| {
                query
                    .split('&')
                    .any(|part| matches!(part, "delete" | "delete="))
            });
        let response = self.0.execute(request).await?;
        if is_delete_objects
            && matches!(
                response.status(),
                StatusCode::METHOD_NOT_ALLOWED | StatusCode::NOT_IMPLEMENTED
            )
        {
            return Err(HttpError::new(
                HttpErrorKind::Unknown,
                Unsupported(response.status()),
            ));
        }
        Ok(response)
    }
}

#[derive(Debug)]
struct Unsupported(StatusCode);

impl fmt::Display for Unsupported {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "S3 DeleteObjects is not supported: HTTP {}", self.0)
    }
}

impl Error for Unsupported {}

pub(super) fn is_unsupported(error: &object_store::Error) -> bool {
    if matches!(
        error,
        object_store::Error::NotSupported { .. } | object_store::Error::NotImplemented
    ) {
        return true;
    }
    let mut source = error.source();
    while let Some(cause) = source {
        if cause.is::<Unsupported>() {
            return true;
        }
        source = cause.source();
    }
    false
}
