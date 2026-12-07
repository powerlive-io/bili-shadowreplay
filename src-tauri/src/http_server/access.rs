//! The headless UI, API and event socket share one browser trust boundary.
use std::{
    net::{IpAddr, SocketAddr},
    str::FromStr,
    sync::Arc,
};

use axum::{
    extract::{Request, State},
    http::{header, uri::Authority, HeaderMap, HeaderValue, Method, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    Router,
};
use tower_http::cors::CorsLayer;
use url::{Position, Url};

#[derive(Clone, Debug, clap::Args)]
pub struct ApiAccess {
    /// IP to listen on. Non-loopback listeners require an external access control.
    #[arg(long, env = "BSR_API_BIND", default_value = "127.0.0.1")]
    api_bind: IpAddr,
    /// Trusted external API/UI origin (scheme, host, optional port; repeatable).
    #[arg(
        long = "allow-origin",
        env = "BSR_API_ALLOWED_ORIGINS",
        value_delimiter = ','
    )]
    allowed_origins: Vec<AllowedOrigin>,
}

#[derive(Clone, Debug)]
struct AllowedOrigin {
    origin: HeaderValue,
    authority: String,
}

impl FromStr for AllowedOrigin {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        const INVALID: &str = "expected an exact HTTP(S) origin, e.g. https://bsr.example";
        let url = Url::parse(value).map_err(|_| INVALID)?;
        if !matches!(url.scheme(), "http" | "https")
            || !url.username().is_empty()
            || url.password().is_some()
            || url.host_str().is_none_or(|host| host.contains('*'))
            || url.path() != "/"
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(INVALID);
        }
        Ok(Self {
            origin: url
                .origin()
                .ascii_serialization()
                .parse()
                .map_err(|_| INVALID)?,
            authority: url[Position::BeforeHost..Position::AfterPort].to_owned(),
        })
    }
}

impl ApiAccess {
    pub fn address(&self) -> SocketAddr {
        SocketAddr::new(self.api_bind, crate::constants::API_PORT)
    }

    pub fn protect(self, app: Router) -> Router {
        let cors = CorsLayer::new()
            .allow_origin(
                self.allowed_origins
                    .iter()
                    .map(|o| o.origin.clone())
                    .collect::<Vec<_>>(),
            )
            .allow_methods([Method::GET, Method::HEAD, Method::POST])
            .allow_headers([header::CONTENT_TYPE, header::RANGE]);
        // CORS only governs reading a response. Reject untrusted requests before
        // dispatch, including simple POSTs and Socket.IO upgrades.
        app.layer(cors)
            .layer(middleware::from_fn_with_state(Arc::new(self), guard))
    }

    fn permits(&self, headers: &HeaderMap) -> bool {
        let mut hosts = headers.get_all(header::HOST).iter();
        let Some(host) = hosts.next().and_then(|v| v.to_str().ok()) else {
            return false;
        };
        let Ok(authority) = host.parse::<Authority>() else {
            return false;
        };
        if hosts.next().is_some() || host.contains('@') {
            return false;
        }

        // A literal IP cannot rebind. Named reverse-proxy hosts must be
        // declared by the operator; never trust forwarded headers to grant access.
        let name = authority.host();
        let direct = name.eq_ignore_ascii_case("localhost")
            || name
                .trim_matches(['[', ']'])
                .parse::<IpAddr>()
                .is_ok_and(|ip| {
                    ip.is_loopback() || self.api_bind == ip || self.api_bind.is_unspecified()
                });
        if !direct
            && !self
                .allowed_origins
                .iter()
                .any(|o| o.authority.eq_ignore_ascii_case(host))
        {
            return false;
        }
        let mut origins = headers.get_all(header::ORIGIN).iter();
        let Some(origin) = origins.next() else {
            return true;
        };
        origins.next().is_none()
            && (self.allowed_origins.iter().any(|o| o.origin == *origin)
                || (direct
                    && origin
                        .to_str()
                        .ok()
                        .and_then(|o| o.strip_prefix("http://"))
                        .is_some_and(|origin_host| origin_host.eq_ignore_ascii_case(host))))
    }
}

async fn guard(State(access): State<Arc<ApiAccess>>, request: Request, next: Next) -> Response {
    if !access.permits(request.headers()) {
        return StatusCode::FORBIDDEN.into_response();
    }
    next.run(request).await
}

// Exercise the real CLI defaults without inheriting the machine's deployment settings.
#[cfg(test)]
impl ApiAccess {
    pub(super) fn for_test(args: &[&str]) -> Self {
        use clap::{CommandFactory, FromArgMatches};

        let matches = crate::Args::command()
            .mut_arg("api_bind", |arg| arg.env(None::<&str>))
            .mut_arg("allowed_origins", |arg| arg.env(None::<&str>))
            .try_get_matches_from(std::iter::once("bsr").chain(args.iter().copied()))
            .unwrap();
        crate::Args::from_arg_matches(&matches).unwrap().api
    }
}

#[cfg(test)]
mod headless_http_tests {
    use super::*;

    #[test]
    fn safe_listen_defaults_and_explicit_origins() {
        let access = ApiAccess::for_test(&[]);
        assert_eq!(access.address(), "127.0.0.1:3000".parse().unwrap());
        assert!(access.allowed_origins.is_empty());
        let access = ApiAccess::for_test(&[
            "--api-bind",
            "::",
            "--allow-origin",
            "https://bsr.example:8443",
        ]);
        assert_eq!(access.address(), "[::]:3000".parse().unwrap());
        assert_eq!(access.allowed_origins[0].authority, "bsr.example:8443");
        for invalid in [
            "*",
            "null",
            "https://*.example",
            "file:///tmp",
            "https://u:p@site.example",
            "https://site.example/base",
            "https://site.example/?x",
        ] {
            assert!(invalid.parse::<AllowedOrigin>().is_err(), "{invalid}");
        }
    }

    #[test]
    fn host_is_checked_even_without_origin_and_ambiguous_headers_are_denied() {
        let access = ApiAccess::for_test(&["--allow-origin", "https://ui.example"]);
        let mut headers = HeaderMap::new();
        assert!(!access.permits(&headers));
        headers.insert(header::HOST, "other.example".parse().unwrap());
        headers.insert("x-forwarded-host", "localhost:3000".parse().unwrap());
        assert!(!access.permits(&headers));
        headers.insert(header::ORIGIN, "http://other.example".parse().unwrap());
        assert!(!access.permits(&headers));
        headers.insert(header::HOST, "ui.example".parse().unwrap());
        headers.insert(header::ORIGIN, "https://ui.example".parse().unwrap());
        assert!(access.permits(&headers));
        headers.append(header::ORIGIN, "null".parse().unwrap());
        assert!(!access.permits(&headers));
        headers.remove(header::ORIGIN);
        headers.append(header::HOST, "localhost:3000".parse().unwrap());
        assert!(!access.permits(&headers));
    }
}
