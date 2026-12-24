#[cfg(not(any(
    all(feature = "windows-service", target_os = "windows"),
    target_os = "linux"
)))]
use crate::service::core::{ensure_core_sha256_configured, release_managed_core_on_shutdown};
use crate::service::core::{
    hand_over_session, probe_helper_path, start_managed_core, stop_managed_core, watch_output,
    CoreJob, CoreManager, StartFailure, VerifiedCore, EXPECTED_CORE_SHA256, MANAGED_CORE,
};
use crate::service::logs::{log_message, snapshot_logs};
use crate::service::protocol::{
    is_allowed_core_address, is_allowed_host, is_valid_session_id, parse_ping_query, ErrorDetails,
    ErrorResponse, PingParams, StartParams, StartResponse, StopDecision, StopParams, StopResponse,
    MAX_REQUEST_BODY_BYTES, PROTOCOL_VERSION, PROTOCOL_VERSION_HEADER,
};
use bytes::Bytes;
use http::header::{self, HeaderName, HeaderValue};
use http::{Method, Request, StatusCode};
use http_body_util::{BodyExt, Full, LengthLimitError, Limited};
use hyper::body::{Body, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::server::graceful::GracefulShutdown;
use serde::de::DeserializeOwned;
use serde::Serialize;
use std::convert::Infallible;
#[cfg(all(
    not(all(feature = "windows-service", target_os = "windows")),
    not(target_os = "linux")
))]
use std::future::pending;
use std::future::Future;
use std::io::Error;
#[cfg(not(any(
    all(feature = "windows-service", target_os = "windows"),
    target_os = "linux"
)))]
use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
#[cfg(not(any(
    all(feature = "windows-service", target_os = "windows"),
    target_os = "linux"
)))]
use tokio::net::TcpListener;
use tokio::sync::Semaphore;

#[cfg(not(any(
    all(feature = "windows-service", target_os = "windows"),
    target_os = "linux"
)))]
const LISTEN_PORT: u16 = 47890;
const MAX_HEADER_BYTES: usize = 16 * 1024;
const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(5);
const SHUTDOWN_DRAIN_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_CONCURRENT_CONNECTIONS: usize = 32;

type HttpResponse = http::Response<Full<Bytes>>;

fn text_response(body: impl Into<Bytes>, status: StatusCode) -> HttpResponse {
    let mut response = http::Response::new(Full::new(body.into()));
    *response.status_mut() = status;
    response
}

fn with_header(mut response: HttpResponse, name: HeaderName, value: &'static str) -> HttpResponse {
    response
        .headers_mut()
        .insert(name, HeaderValue::from_static(value));
    response
}

fn json_response<T: Serialize>(value: &T, status: StatusCode) -> HttpResponse {
    let body = serde_json::to_vec(value).unwrap_or_default();
    with_header(
        text_response(body, status),
        header::CONTENT_TYPE,
        "application/json",
    )
}

fn error_response(
    code: &'static str,
    message: impl Into<String>,
    status: StatusCode,
) -> HttpResponse {
    json_response(
        &ErrorResponse {
            code,
            message: message.into(),
            details: None,
        },
        status,
    )
}

/// The OS error code is what lets the app tell a Core that Windows refused on
/// policy grounds (Smart App Control, AppLocker) from one that is broken.
fn launch_failure_response(error: &Error) -> HttpResponse {
    json_response(
        &ErrorResponse {
            code: "processLaunchFailed",
            message: error.to_string(),
            details: error
                .raw_os_error()
                .map(|os_error| ErrorDetails { os_error }),
        },
        StatusCode::INTERNAL_SERVER_ERROR,
    )
}

fn start(start_params: StartParams) -> HttpResponse {
    start_with(
        &MANAGED_CORE,
        start_params,
        VerifiedCore::open,
        |core, address| core.spawn(address),
    )
}

fn start_with<V>(
    manager: &std::sync::Mutex<CoreManager>,
    start_params: StartParams,
    verify: impl FnOnce() -> Result<V, Error>,
    spawn: impl FnOnce(V, &str) -> Result<std::process::Child, Error>,
) -> HttpResponse {
    if !is_allowed_core_address(&start_params.address) {
        return error_response(
            "invalidRequest",
            "invalid Core address",
            StatusCode::BAD_REQUEST,
        );
    }
    if !is_valid_session_id(&start_params.session_id) {
        return error_response(
            "invalidRequest",
            "invalid Core session ID",
            StatusCode::BAD_REQUEST,
        );
    }
    #[cfg(target_os = "linux")]
    if let Err(error) = super::linux::ensure_owner_socket(&start_params.address) {
        return error_response("invalidRequest", error.to_string(), StatusCode::BAD_REQUEST);
    }
    let started = start_managed_core(
        manager,
        start_params.session_id.clone(),
        verify,
        |verified| spawn(verified, &start_params.address),
        |child| CoreJob::bind(child),
        watch_output,
        |child| hand_over_session(child, &start_params.session_id),
    );
    match started {
        Ok(pid) => json_response(
            &StartResponse {
                session_id: start_params.session_id,
                pid,
            },
            StatusCode::OK,
        ),
        Err(StartFailure::Release(error)) => {
            log_message(format!("Helper could not start a Core: {error}"));
            error_response(
                "coreStopFailed",
                error.to_string(),
                StatusCode::INTERNAL_SERVER_ERROR,
            )
        }
        Err(StartFailure::Verification(error)) => error_response(
            "coreVerificationFailed",
            error.to_string(),
            StatusCode::CONFLICT,
        ),
        Err(StartFailure::Launch(error)) => {
            log_message(error.to_string());
            launch_failure_response(&error)
        }
        Err(StartFailure::Confine(error)) => {
            log_message(format!("Helper could not confine the Core: {error}"));
            error_response(
                "internalError",
                format!("Core confinement failed: {error}"),
                StatusCode::INTERNAL_SERVER_ERROR,
            )
        }
    }
}

fn stop_core(stop_params: StopParams) -> HttpResponse {
    if !is_valid_session_id(&stop_params.session_id) {
        return error_response(
            "invalidRequest",
            "invalid Core session ID",
            StatusCode::BAD_REQUEST,
        );
    }
    match stop_managed_core(&MANAGED_CORE, &stop_params.session_id) {
        Ok(StopDecision::NotRunning) => json_response(
            &StopResponse {
                session_id: stop_params.session_id,
                stopped: false,
                reason: Some("notRunning"),
            },
            StatusCode::OK,
        ),
        Ok(StopDecision::SessionMismatch) => json_response(
            &StopResponse {
                session_id: stop_params.session_id,
                stopped: false,
                reason: Some("sessionMismatch"),
            },
            StatusCode::CONFLICT,
        ),
        Ok(StopDecision::Stop) => json_response(
            &StopResponse {
                session_id: stop_params.session_id,
                stopped: true,
                reason: None,
            },
            StatusCode::OK,
        ),
        Err(error) => {
            log_message(format!("Helper could not stop the managed Core: {error}"));
            error_response(
                "coreStopFailed",
                error.to_string(),
                StatusCode::INTERNAL_SERVER_ERROR,
            )
        }
    }
}

fn get_logs() -> HttpResponse {
    with_header(
        with_header(
            text_response(snapshot_logs(), StatusCode::OK),
            header::CONTENT_TYPE,
            "text/plain; charset=utf-8",
        ),
        header::CACHE_CONTROL,
        "no-store",
    )
}

fn ping_response(result: Result<PathBuf, Error>) -> HttpResponse {
    let (value, status) = match result {
        Ok(path) => (path.to_string_lossy().into_owned(), StatusCode::OK),
        Err(error) => (error.to_string(), StatusCode::CONFLICT),
    };
    with_header(
        with_header(
            text_response(value, status),
            header::CONTENT_TYPE,
            "text/plain; charset=utf-8",
        ),
        HeaderName::from_static(PROTOCOL_VERSION_HEADER),
        PROTOCOL_VERSION,
    )
}

fn ping_core_sha256_mismatch() -> HttpResponse {
    with_header(
        error_response(
            "coreSha256Mismatch",
            "Core SHA256 mismatch",
            StatusCode::CONFLICT,
        ),
        HeaderName::from_static(PROTOCOL_VERSION_HEADER),
        PROTOCOL_VERSION,
    )
}

fn ping(ping_params: PingParams) -> HttpResponse {
    if ping_params.core_sha256 != EXPECTED_CORE_SHA256 {
        log_message("Helper ping rejected a Core SHA256 mismatch".to_string());
        return ping_core_sha256_mismatch();
    }

    let result = probe_helper_path();
    if let Err(error) = &result {
        log_message(format!("Helper ping failed: {error}"));
    }
    ping_response(result)
}

async fn start_request(start_params: StartParams) -> HttpResponse {
    match tokio::task::spawn_blocking(move || start(start_params)).await {
        Ok(response) => response,
        Err(error) => error_response(
            "internalError",
            format!("Core start task failed: {error}"),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

async fn stop_request(stop_params: StopParams) -> HttpResponse {
    match tokio::task::spawn_blocking(move || stop_core(stop_params)).await {
        Ok(response) => response,
        Err(error) => error_response(
            "internalError",
            format!("Core stop task failed: {error}"),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

async fn ping_request(ping_params: PingParams) -> HttpResponse {
    tokio::task::spawn_blocking(move || ping(ping_params))
        .await
        .unwrap_or_else(|error| {
            ping_response(Err(Error::other(format!(
                "Helper ping task failed: {error}"
            ))))
        })
}

fn forbidden_client_response() -> HttpResponse {
    with_header(
        error_response(
            "invalidRequest",
            "browser origins and non-local hosts are not allowed",
            StatusCode::FORBIDDEN,
        ),
        header::CONNECTION,
        "close",
    )
}

fn payload_too_large_response() -> HttpResponse {
    with_header(
        error_response(
            "invalidRequest",
            "request body exceeds 4096 bytes",
            StatusCode::PAYLOAD_TOO_LARGE,
        ),
        header::CONNECTION,
        "close",
    )
}

fn is_native_client(headers: &http::HeaderMap) -> bool {
    if headers.contains_key(header::ORIGIN) {
        return false;
    }
    let mut hosts = headers.get_all(header::HOST).iter();
    let Some(first) = hosts.next() else {
        return true;
    };
    if hosts.next().is_some() {
        return false;
    }
    first
        .to_str()
        .ok()
        .is_some_and(|host| is_allowed_host(Some(host)))
}

fn is_json_content_type(headers: &http::HeaderMap) -> bool {
    let mut values = headers.get_all(header::CONTENT_TYPE).iter();
    let Some(first) = values.next() else {
        return true;
    };
    if values.next().is_some() {
        return false;
    }
    first
        .to_str()
        .ok()
        .and_then(|value| value.split(';').next())
        .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/json"))
}

enum BodyReadError {
    LengthRequired,
    InvalidHeader,
    TooLarge,
    UnsupportedMediaType,
    InvalidJson,
}

impl BodyReadError {
    fn into_response(self) -> HttpResponse {
        match self {
            Self::LengthRequired => error_response(
                "invalidRequest",
                "request body length is required",
                StatusCode::LENGTH_REQUIRED,
            ),
            Self::InvalidHeader => error_response(
                "invalidRequest",
                "invalid request header",
                StatusCode::BAD_REQUEST,
            ),
            Self::TooLarge => payload_too_large_response(),
            Self::UnsupportedMediaType => error_response(
                "invalidRequest",
                "request body must use application/json",
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
            ),
            Self::InvalidJson => error_response(
                "invalidRequest",
                "invalid JSON request body",
                StatusCode::BAD_REQUEST,
            ),
        }
    }
}

async fn read_json_body<T, B>(request: Request<B>) -> Result<T, BodyReadError>
where
    T: DeserializeOwned,
    B: Body<Data = Bytes>,
    B::Error: std::error::Error + Send + Sync + 'static,
{
    let Some(length_header) = request.headers().get(header::CONTENT_LENGTH) else {
        return Err(BodyReadError::LengthRequired);
    };
    let Ok(length) = length_header
        .to_str()
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .ok_or(())
    else {
        return Err(BodyReadError::InvalidHeader);
    };
    if length > MAX_REQUEST_BODY_BYTES {
        return Err(BodyReadError::TooLarge);
    }
    if !is_json_content_type(request.headers()) {
        return Err(BodyReadError::UnsupportedMediaType);
    }
    let body = match Limited::new(request.into_body(), MAX_REQUEST_BODY_BYTES as usize)
        .collect()
        .await
    {
        Ok(collected) => collected.to_bytes(),
        Err(error) => {
            if error.downcast_ref::<LengthLimitError>().is_some() {
                return Err(BodyReadError::TooLarge);
            }
            return Err(BodyReadError::InvalidJson);
        }
    };
    serde_json::from_slice(&body).map_err(|_| BodyReadError::InvalidJson)
}

async fn handle_request<B>(request: Request<B>) -> HttpResponse
where
    B: Body<Data = Bytes>,
    B::Error: std::error::Error + Send + Sync + 'static,
{
    if !is_native_client(request.headers()) {
        return forbidden_client_response();
    }
    // Match path before method so unknown paths report 404 rather than 405.
    match request.uri().path() {
        "/ping" => {
            if request.method() != Method::GET {
                return error_response(
                    "invalidRequest",
                    "Helper endpoint does not accept this method",
                    StatusCode::METHOD_NOT_ALLOWED,
                );
            }
            let Some(params) = parse_ping_query(request.uri().query()) else {
                return with_header(
                    error_response(
                        "invalidRequest",
                        "invalid ping query",
                        StatusCode::BAD_REQUEST,
                    ),
                    HeaderName::from_static(PROTOCOL_VERSION_HEADER),
                    PROTOCOL_VERSION,
                );
            };
            ping_request(params).await
        }
        "/start" => {
            if request.method() != Method::POST {
                return error_response(
                    "invalidRequest",
                    "Helper endpoint does not accept this method",
                    StatusCode::METHOD_NOT_ALLOWED,
                );
            }
            match read_json_body::<StartParams, _>(request).await {
                Ok(params) => start_request(params).await,
                Err(error) => error.into_response(),
            }
        }
        "/stop" => {
            if request.method() != Method::POST {
                return error_response(
                    "invalidRequest",
                    "Helper endpoint does not accept this method",
                    StatusCode::METHOD_NOT_ALLOWED,
                );
            }
            match read_json_body::<StopParams, _>(request).await {
                Ok(params) => stop_request(params).await,
                Err(error) => error.into_response(),
            }
        }
        "/logs" => {
            if request.method() != Method::GET {
                return error_response(
                    "invalidRequest",
                    "Helper endpoint does not accept this method",
                    StatusCode::METHOD_NOT_ALLOWED,
                );
            }
            get_logs()
        }
        _ => error_response(
            "notFound",
            "Helper endpoint not found",
            StatusCode::NOT_FOUND,
        ),
    }
}

pub(super) async fn serve_incoming<I, A, Fut, F>(accept_next: A, shutdown: F)
where
    I: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    A: FnMut() -> Fut,
    Fut: Future<Output = Option<I>>,
    F: Future<Output = ()>,
{
    serve_incoming_with_limits(
        accept_next,
        shutdown,
        HEADER_READ_TIMEOUT,
        MAX_HEADER_BYTES,
        MAX_CONCURRENT_CONNECTIONS,
    )
    .await;
}

async fn serve_incoming_with_limits<I, A, Fut, F>(
    mut accept_next: A,
    shutdown: F,
    header_read_timeout: Duration,
    max_header_bytes: usize,
    max_connections: usize,
) where
    I: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    A: FnMut() -> Fut,
    Fut: Future<Output = Option<I>>,
    F: Future<Output = ()>,
{
    let graceful = GracefulShutdown::new();
    let connections = Arc::new(Semaphore::new(max_connections));
    let mut http = http1::Builder::new();
    http.max_buf_size(max_header_bytes)
        .timer(TokioTimer::new())
        .header_read_timeout(header_read_timeout);
    let mut limit_logged = false;
    let mut shutdown = pin!(shutdown);

    loop {
        tokio::select! {
            biased;
            () = &mut shutdown => break,
            stream = accept_next() => {
                let Some(stream) = stream else {
                    break;
                };
                let Ok(permit) = connections.clone().try_acquire_owned() else {
                    if !limit_logged {
                        limit_logged = true;
                        log_message(
                            "Helper reached its concurrent connection limit and dropped a connection"
                                .to_string(),
                        );
                    }
                    continue;
                };
                limit_logged = false;
                let connection = http.serve_connection(
                    TokioIo::new(stream),
                    service_fn(|request: Request<Incoming>| async move {
                        Ok::<_, Infallible>(handle_request(request).await)
                    }),
                );
                let watched = graceful.watch(connection);
                tokio::spawn(async move {
                    let _permit = permit;
                    let _ = watched.await;
                });
            }
        }
    }

    let _ = tokio::time::timeout(SHUTDOWN_DRAIN_TIMEOUT, graceful.shutdown()).await;
}

#[cfg(all(
    not(all(feature = "windows-service", target_os = "windows")),
    not(target_os = "linux")
))]
pub async fn run_service() -> anyhow::Result<()> {
    run_service_until(pending(), || Ok(())).await
}

#[cfg(not(any(
    all(feature = "windows-service", target_os = "windows"),
    target_os = "linux"
)))]
async fn run_service_until<F, S>(shutdown: F, on_started: S) -> anyhow::Result<()>
where
    F: Future<Output = ()> + Send + 'static,
    S: FnOnce() -> anyhow::Result<()>,
{
    ensure_core_sha256_configured()?;

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, LISTEN_PORT))
        .await
        .map_err(|error| anyhow::anyhow!("bind helper server: {error}"))?;
    on_started()?;
    serve_incoming(
        || async {
            loop {
                match listener.accept().await {
                    Ok((stream, _)) => return Some(stream),
                    Err(error) => {
                        log_message(format!("Helper could not accept a connection: {error}"));
                        tokio::time::sleep(Duration::from_secs(1)).await;
                    }
                }
            }
        },
        shutdown,
    )
    .await;
    release_managed_core_on_shutdown();

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::core::test_support::{
        adopt_core, install_core, is_idle, lock_process_state, reset_global_core,
        running_child_is_alive, running_session, spawn_placeholder_core, spawn_running_core,
    };
    use std::io;

    #[cfg(not(target_os = "linux"))]
    const ALLOWED_CORE_ADDRESS: &str = r"\\.\pipe\Po0ClashCore_0123456789abcdef0123456789abcdef";
    #[cfg(target_os = "linux")]
    const ALLOWED_CORE_ADDRESS: &str =
        "/run/user/1000/po0-clash/0123456789abcdef0123456789abcdef.sock";

    async fn response_bytes(response: HttpResponse) -> Bytes {
        response.into_body().collect().await.unwrap().to_bytes()
    }

    fn build_request(
        method: &str,
        uri: &str,
        headers: &[(&str, &str)],
        body: Option<Vec<u8>>,
    ) -> Request<Full<Bytes>> {
        let mut builder = Request::builder().method(method).uri(uri);
        for &(name, value) in headers {
            builder = builder.header(name, value);
        }
        let body = match body {
            Some(bytes) => {
                builder = builder.header(header::CONTENT_LENGTH, bytes.len());
                Bytes::from(bytes)
            }
            None => Bytes::new(),
        };
        builder.body(Full::new(body)).unwrap()
    }

    #[tokio::test]
    async fn ping_returns_running_helper_path_for_verified_core() {
        let response = ping_response(Ok(PathBuf::from("Po0ClashHelperService.exe")));

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get(PROTOCOL_VERSION_HEADER).unwrap(),
            PROTOCOL_VERSION
        );
        assert_eq!(
            response_bytes(response).await,
            Bytes::from_static(b"Po0ClashHelperService.exe")
        );
    }

    #[tokio::test]
    async fn ping_response_renders_core_verification_error() {
        let response = ping_response(Err(Error::other("Core executable SHA256 mismatch")));

        assert_eq!(response.status(), StatusCode::CONFLICT);
        assert_eq!(
            response.headers().get(PROTOCOL_VERSION_HEADER).unwrap(),
            PROTOCOL_VERSION
        );
        assert_eq!(
            response_bytes(response).await,
            Bytes::from_static(b"Core executable SHA256 mismatch")
        );
    }

    #[tokio::test]
    async fn unknown_endpoints_are_not_found() {
        let response = handle_request(build_request("GET", "/nope", &[], None)).await;

        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn known_endpoints_reject_the_wrong_method() {
        let response = handle_request(build_request("POST", "/ping", &[], None)).await;

        assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    }

    #[tokio::test]
    async fn ping_is_available_without_authentication() {
        let uri = format!("/ping?coreSha256={EXPECTED_CORE_SHA256}");
        let response = handle_request(build_request("GET", &uri, &[], None)).await;

        assert!(response.status() == StatusCode::OK || response.status() == StatusCode::CONFLICT);
        assert_eq!(
            response.headers().get(PROTOCOL_VERSION_HEADER).unwrap(),
            PROTOCOL_VERSION
        );
    }

    #[tokio::test]
    async fn ping_requires_the_core_sha256_query_parameter() {
        let response = handle_request(build_request("GET", "/ping", &[], None)).await;

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            response.headers().get(PROTOCOL_VERSION_HEADER).unwrap(),
            PROTOCOL_VERSION
        );
    }

    #[tokio::test]
    async fn ping_rejects_a_core_sha256_that_does_not_match() {
        let requested = if EXPECTED_CORE_SHA256.starts_with('0') {
            format!("1{}", EXPECTED_CORE_SHA256.get(1..).unwrap_or(""))
        } else {
            format!("0{}", EXPECTED_CORE_SHA256.get(1..).unwrap_or(""))
        };
        assert_ne!(requested, EXPECTED_CORE_SHA256);

        let uri = format!("/ping?coreSha256={requested}");
        let response = handle_request(build_request("GET", &uri, &[], None)).await;

        assert_eq!(response.status(), StatusCode::CONFLICT);
        assert_eq!(
            response.headers().get(PROTOCOL_VERSION_HEADER).unwrap(),
            PROTOCOL_VERSION
        );
        let body: serde_json::Value =
            serde_json::from_slice(&response_bytes(response).await).unwrap();
        assert_eq!(body["code"], "coreSha256Mismatch");
    }

    #[tokio::test]
    async fn logs_are_available_without_authentication() {
        let response = handle_request(build_request("GET", "/logs", &[], None)).await;

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get("content-type").unwrap(),
            "text/plain; charset=utf-8"
        );
        assert_eq!(response.headers().get("cache-control").unwrap(), "no-store");
    }

    #[tokio::test]
    async fn a_launch_failure_carries_the_os_error_code() {
        let response = launch_failure_response(&Error::from_raw_os_error(577));

        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let body: serde_json::Value =
            serde_json::from_slice(&response_bytes(response).await).unwrap();
        assert_eq!(body["code"], "processLaunchFailed");
        assert_eq!(body["details"]["osError"], 577);
    }

    #[tokio::test]
    async fn a_launch_failure_without_an_os_error_omits_the_details() {
        let response = launch_failure_response(&Error::other("spawn refused"));

        let body: serde_json::Value =
            serde_json::from_slice(&response_bytes(response).await).unwrap();
        assert_eq!(body["message"], "spawn refused");
        assert!(body.get("details").is_none());
    }

    #[tokio::test]
    async fn start_rejects_a_caller_supplied_core_argument() {
        let payload = format!(
            r#"{{"address":{},"sessionId":"0123456789abcdef0123456789abcdef","path":"attacker.exe"}}"#,
            serde_json::to_string(ALLOWED_CORE_ADDRESS).unwrap()
        );
        let response = handle_request(build_request(
            "POST",
            "/start",
            &[("content-type", "application/json")],
            Some(payload.into_bytes()),
        ))
        .await;

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body: serde_json::Value =
            serde_json::from_slice(&response_bytes(response).await).unwrap();
        assert_eq!(body["code"], "invalidRequest");
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn launch_releases_the_managed_core_before_rejecting_an_unverified_core() {
        let _state = lock_process_state();
        let address = TestCoreAddress::new();
        install_core("fedcba9876543210fedcba9876543210", spawn_placeholder_core());

        let response = start(StartParams {
            address: address.as_str().to_string(),
            session_id: "0123456789abcdef0123456789abcdef".to_string(),
        });

        assert_eq!(response.status(), StatusCode::CONFLICT);
        assert!(is_idle(&MANAGED_CORE));
        let body: serde_json::Value =
            serde_json::from_slice(&response_bytes(response).await).unwrap();
        assert_eq!(body["code"], "coreVerificationFailed");
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn stop_confirms_the_exit_before_reporting_success() {
        let _state = lock_process_state();
        let session_id = "0123456789abcdef0123456789abcdef";
        adopt_core(session_id);

        let payload = serde_json::to_vec(&StopParams {
            session_id: session_id.to_string(),
        })
        .unwrap();
        let response = handle_request(build_request(
            "POST",
            "/stop",
            &[("content-type", "application/json")],
            Some(payload),
        ))
        .await;

        assert_eq!(response.status(), StatusCode::OK);
        let body: serde_json::Value =
            serde_json::from_slice(&response_bytes(response).await).unwrap();
        assert_eq!(body["stopped"], true);
        assert!(body.get("reason").is_none());
        assert!(is_idle(&MANAGED_CORE));
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn stop_keeps_another_session_owned_and_running() {
        let _state = lock_process_state();
        adopt_core("fedcba9876543210fedcba9876543210");

        let payload = serde_json::to_vec(&StopParams {
            session_id: "0123456789abcdef0123456789abcdef".to_string(),
        })
        .unwrap();
        let response = handle_request(build_request(
            "POST",
            "/stop",
            &[("content-type", "application/json")],
            Some(payload),
        ))
        .await;

        assert_eq!(response.status(), StatusCode::CONFLICT);
        let body: serde_json::Value =
            serde_json::from_slice(&response_bytes(response).await).unwrap();
        assert_eq!(body["reason"], "sessionMismatch");

        assert_eq!(
            running_session(&MANAGED_CORE).as_deref(),
            Some("fedcba9876543210fedcba9876543210")
        );
        assert!(running_child_is_alive(&MANAGED_CORE));
        reset_global_core();
    }

    #[cfg(not(target_os = "linux"))]
    struct TestCoreAddress(String);

    #[cfg(not(target_os = "linux"))]
    impl TestCoreAddress {
        fn new() -> Self {
            Self(ALLOWED_CORE_ADDRESS.to_string())
        }

        fn as_str(&self) -> &str {
            &self.0
        }
    }

    #[cfg(target_os = "linux")]
    struct TestCoreAddress {
        path: PathBuf,
        _listener: std::os::unix::net::UnixListener,
        prev_uid: Option<std::ffi::OsString>,
        prev_gid: Option<std::ffi::OsString>,
    }

    #[cfg(target_os = "linux")]
    impl TestCoreAddress {
        fn new() -> Self {
            use std::os::unix::fs::PermissionsExt;

            // SAFETY: geteuid/getegid have no preconditions.
            let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
            let dir = {
                let run_dir = PathBuf::from(format!("/run/user/{uid}"));
                if run_dir.is_dir() {
                    run_dir.join("po0-clash")
                } else {
                    PathBuf::from("/tmp/po0-clash")
                }
            };
            std::fs::create_dir_all(&dir).expect("create Core socket directory");
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))
                .expect("secure Core socket directory");
            let id = format!("{:032x}", std::process::id());
            let path = dir.join(format!("{id}.sock"));
            let _ = std::fs::remove_file(&path);
            let listener =
                std::os::unix::net::UnixListener::bind(&path).expect("bind test Core socket");
            let prev_uid = std::env::var_os("FLCLASH_HELPER_OWNER_UID");
            let prev_gid = std::env::var_os("FLCLASH_HELPER_OWNER_GID");
            std::env::set_var("FLCLASH_HELPER_OWNER_UID", uid.to_string());
            std::env::set_var("FLCLASH_HELPER_OWNER_GID", gid.to_string());
            Self {
                path,
                _listener: listener,
                prev_uid,
                prev_gid,
            }
        }

        fn as_str(&self) -> &str {
            self.path.to_str().expect("UTF-8 test Core socket path")
        }
    }

    #[cfg(target_os = "linux")]
    impl Drop for TestCoreAddress {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
            match &self.prev_uid {
                Some(v) => std::env::set_var("FLCLASH_HELPER_OWNER_UID", v),
                None => std::env::remove_var("FLCLASH_HELPER_OWNER_UID"),
            }
            match &self.prev_gid {
                Some(v) => std::env::set_var("FLCLASH_HELPER_OWNER_GID", v),
                None => std::env::remove_var("FLCLASH_HELPER_OWNER_GID"),
            }
        }
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn start_with_wires_prepare_core_and_retires_child_on_delivery_failure() {
        let _state = lock_process_state();
        let address = TestCoreAddress::new();
        let manager = std::sync::Mutex::new(CoreManager::new());
        let mut spawned_pid = None;
        let response = start_with(
            &manager,
            StartParams {
                address: address.as_str().to_string(),
                session_id: "0123456789abcdef0123456789abcdef".to_string(),
            },
            || Ok(()),
            |(), _| {
                let child = spawn_running_core();
                spawned_pid = Some(child.id());
                Ok(child)
            },
        );

        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let body: serde_json::Value =
            serde_json::from_slice(&response_bytes(response).await).unwrap();
        assert_eq!(body["code"], "internalError");
        assert!(is_idle(&manager));

        #[cfg(unix)]
        {
            let pid = spawned_pid.expect("child was spawned");
            let alive = std::process::Command::new("kill")
                .args(["-0", &pid.to_string()])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .expect("run kill -0")
                .success();
            assert!(
                !alive,
                "spawned child {pid} should be terminated and reaped"
            );
        }
    }

    #[tokio::test]
    async fn start_rejects_an_invalid_session_before_core_verification() {
        let payload = serde_json::to_vec(&StartParams {
            address: ALLOWED_CORE_ADDRESS.to_string(),
            session_id: "ABCDEF0123456789abcdef0123456789".to_string(),
        })
        .unwrap();
        let response = handle_request(build_request(
            "POST",
            "/start",
            &[("content-type", "application/json")],
            Some(payload),
        ))
        .await;

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body: serde_json::Value =
            serde_json::from_slice(&response_bytes(response).await).unwrap();
        assert_eq!(body["code"], "invalidRequest");
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn stop_is_available_without_authentication() {
        let _state = lock_process_state();
        let payload = serde_json::to_vec(&StopParams {
            session_id: "0123456789abcdef0123456789abcdef".to_string(),
        })
        .unwrap();
        let response = handle_request(build_request(
            "POST",
            "/stop",
            &[("content-type", "application/json")],
            Some(payload),
        ))
        .await;

        assert_eq!(response.status(), StatusCode::OK);
        let body: serde_json::Value =
            serde_json::from_slice(&response_bytes(response).await).unwrap();
        assert_eq!(body["sessionId"], "0123456789abcdef0123456789abcdef");
        assert_eq!(body["stopped"], false);
        assert_eq!(body["reason"], "notRunning");
    }

    #[tokio::test]
    async fn stop_requires_a_session_json_body() {
        let response = handle_request(build_request("POST", "/stop", &[], Some(Vec::new()))).await;

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body: serde_json::Value =
            serde_json::from_slice(&response_bytes(response).await).unwrap();
        assert_eq!(body["code"], "invalidRequest");
    }

    #[tokio::test]
    async fn stop_rejects_unknown_fields() {
        let response = handle_request(build_request(
            "POST",
            "/stop",
            &[("content-type", "application/json")],
            Some(br#"{"sessionId":"0123456789abcdef0123456789abcdef","force":true}"#.to_vec()),
        ))
        .await;

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body: serde_json::Value =
            serde_json::from_slice(&response_bytes(response).await).unwrap();
        assert_eq!(body["code"], "invalidRequest");
    }

    #[tokio::test]
    async fn browser_origins_and_rebound_hosts_cannot_reach_any_endpoint() {
        for (method, path) in [
            ("GET", "/ping"),
            ("GET", "/logs"),
            ("POST", "/start"),
            ("POST", "/stop"),
        ] {
            for (header, value) in [
                ("origin", "https://attacker.test"),
                ("origin", "null"),
                ("host", "attacker.test:47890"),
            ] {
                let response =
                    handle_request(build_request(method, path, &[(header, value)], None)).await;
                assert_eq!(response.status(), StatusCode::FORBIDDEN);
                assert!(response
                    .headers()
                    .get("access-control-allow-origin")
                    .is_none());
            }
        }
        for host in [
            "127.0.0.1:47890",
            "localhost:47890",
            env!("HELPER_SERVICE_NAME"),
        ] {
            let response =
                handle_request(build_request("GET", "/logs", &[("host", host)], None)).await;
            assert_eq!(response.status(), StatusCode::OK);
        }
    }

    #[tokio::test]
    async fn state_changes_are_size_limited() {
        let oversized = vec![b' '; MAX_REQUEST_BODY_BYTES as usize + 1];
        for path in ["/start", "/stop"] {
            let response =
                handle_request(build_request("POST", path, &[], Some(oversized.clone()))).await;
            assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
            assert_eq!(response.headers()["connection"], "close");

            let response = handle_request(build_request("POST", path, &[], None)).await;
            assert_eq!(response.status(), StatusCode::LENGTH_REQUIRED);
        }
    }

    mod wire_contract {
        use super::*;
        use std::collections::HashMap;
        use std::net::{Ipv4Addr, SocketAddr};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::{TcpListener, TcpStream};
        use tokio::sync::oneshot;

        struct RawResponse {
            status: u16,
            headers: HashMap<String, String>,
            body: Vec<u8>,
        }

        async fn spawn_server_with_limits(
            header_read_timeout: Duration,
            max_header_bytes: usize,
            max_connections: usize,
        ) -> (SocketAddr, oneshot::Sender<()>) {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
            let addr = listener.local_addr().unwrap();
            let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
            tokio::spawn(async move {
                serve_incoming_with_limits(
                    || async { listener.accept().await.ok().map(|(stream, _)| stream) },
                    async move {
                        let _ = shutdown_rx.await;
                    },
                    header_read_timeout,
                    max_header_bytes,
                    max_connections,
                )
                .await;
            });
            (addr, shutdown_tx)
        }

        async fn spawn_server() -> (SocketAddr, oneshot::Sender<()>) {
            spawn_server_with_limits(
                HEADER_READ_TIMEOUT,
                MAX_HEADER_BYTES,
                MAX_CONCURRENT_CONNECTIONS,
            )
            .await
        }

        async fn send_raw(addr: SocketAddr, request: &[u8]) -> RawResponse {
            let mut stream = TcpStream::connect(addr).await.unwrap();
            let _ = stream.write_all(request).await;
            let mut raw = Vec::new();
            match stream.read_to_end(&mut raw).await {
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::ConnectionReset && !raw.is_empty() => {
                }
                Err(error) => panic!("read HTTP response: {error}"),
            }
            let split = raw
                .windows(4)
                .position(|w| w == b"\r\n\r\n")
                .expect("HTTP response header terminator");
            let head = std::str::from_utf8(&raw[..split]).unwrap();
            let mut lines = head.split("\r\n");
            let status_line = lines.next().unwrap();
            let status = status_line
                .split_whitespace()
                .nth(1)
                .unwrap()
                .parse::<u16>()
                .unwrap();
            let mut headers = HashMap::new();
            for line in lines {
                if let Some((name, value)) = line.split_once(':') {
                    headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
                }
            }
            RawResponse {
                status,
                headers,
                body: raw[split + 4..].to_vec(),
            }
        }

        #[tokio::test]
        async fn wire_ping_valid_missing_extra_and_mismatch() {
            let (addr, shutdown) = spawn_server().await;

            let ok_or_conflict = send_raw(
                addr,
                format!(
                    "GET /ping?coreSha256={EXPECTED_CORE_SHA256} HTTP/1.1\r\n\
                     Host: 127.0.0.1:{}\r\n\
                     Connection: close\r\n\r\n",
                    addr.port()
                )
                .as_bytes(),
            )
            .await;
            assert!(ok_or_conflict.status == 200 || ok_or_conflict.status == 409);
            assert_eq!(
                ok_or_conflict
                    .headers
                    .get(PROTOCOL_VERSION_HEADER)
                    .map(String::as_str),
                Some(PROTOCOL_VERSION)
            );

            for path in ["/ping", "/ping?coreSha256=abc&extra=1"] {
                let bad = send_raw(
                    addr,
                    format!(
                        "GET {path} HTTP/1.1\r\n\
                         Host: localhost:{}\r\n\
                         Connection: close\r\n\r\n",
                        addr.port()
                    )
                    .as_bytes(),
                )
                .await;
                assert_eq!(bad.status, 400, "{path}");
                assert_eq!(
                    bad.headers.get(PROTOCOL_VERSION_HEADER).map(String::as_str),
                    Some(PROTOCOL_VERSION)
                );
                let body: serde_json::Value = serde_json::from_slice(&bad.body).unwrap();
                assert_eq!(body["code"], "invalidRequest");
            }

            let wrong = if EXPECTED_CORE_SHA256.starts_with('0') {
                format!("1{}", EXPECTED_CORE_SHA256.get(1..).unwrap_or(""))
            } else {
                format!("0{}", EXPECTED_CORE_SHA256.get(1..).unwrap_or(""))
            };
            let mismatch = send_raw(
                addr,
                format!(
                    "GET /ping?coreSha256={wrong} HTTP/1.1\r\n\
                     Host: {}\r\n\
                     Connection: close\r\n\r\n",
                    env!("HELPER_SERVICE_NAME")
                )
                .as_bytes(),
            )
            .await;
            assert_eq!(mismatch.status, 409);
            assert_eq!(
                mismatch
                    .headers
                    .get(PROTOCOL_VERSION_HEADER)
                    .map(String::as_str),
                Some(PROTOCOL_VERSION)
            );
            let body: serde_json::Value = serde_json::from_slice(&mismatch.body).unwrap();
            assert_eq!(body["code"], "coreSha256Mismatch");

            let _ = shutdown.send(());
        }

        #[tokio::test]
        async fn wire_logs_and_not_found_and_method_not_allowed() {
            let (addr, shutdown) = spawn_server().await;

            let logs = send_raw(
                addr,
                b"GET /logs HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
            )
            .await;
            assert_eq!(logs.status, 200);
            assert_eq!(
                logs.headers.get("content-type").map(String::as_str),
                Some("text/plain; charset=utf-8")
            );
            assert_eq!(
                logs.headers.get("cache-control").map(String::as_str),
                Some("no-store")
            );

            for (method, path) in [
                ("GET", "/nope"),
                ("POST", "/nope"),
                ("GET", "/ping/extra"),
                ("GET", "/ping/"),
                ("GET", "/logs/"),
            ] {
                let resp = send_raw(
                    addr,
                    format!(
                        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
                    )
                    .as_bytes(),
                )
                .await;
                assert_eq!(resp.status, 404, "{method} {path}");
                let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
                assert_eq!(body["code"], "notFound");
            }

            for (method, path) in [
                ("POST", "/ping"),
                ("GET", "/start"),
                ("GET", "/stop"),
                ("POST", "/logs"),
            ] {
                let resp = send_raw(
                    addr,
                    format!(
                        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
                    )
                    .as_bytes(),
                )
                .await;
                assert_eq!(resp.status, 405, "{method} {path}");
                let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
                assert_eq!(body["code"], "invalidRequest");
            }

            let _ = shutdown.send(());
        }

        #[tokio::test]
        #[allow(clippy::await_holding_lock)]
        async fn wire_start_and_stop_body_limits_and_json_validation() {
            let _state = lock_process_state();
            let (addr, shutdown) = spawn_server().await;

            for path in ["/start", "/stop"] {
                let missing_len = send_raw(
                    addr,
                    format!(
                        "POST {path} HTTP/1.1\r\n\
                         Host: 127.0.0.1\r\n\
                         Content-Type: application/json\r\n\
                         Transfer-Encoding: chunked\r\n\
                         Connection: close\r\n\r\n\
                         2\r\n{{}}\r\n0\r\n\r\n"
                    )
                    .as_bytes(),
                )
                .await;
                assert_eq!(missing_len.status, 411, "{path}");
                let body: serde_json::Value = serde_json::from_slice(&missing_len.body).unwrap();
                assert_eq!(body["code"], "invalidRequest");

                let oversized = " ".repeat(MAX_REQUEST_BODY_BYTES as usize + 1);
                let too_large = send_raw(
                    addr,
                    format!(
                        "POST {path} HTTP/1.1\r\n\
                         Host: 127.0.0.1\r\n\
                         Content-Type: application/json\r\n\
                         Content-Length: {}\r\n\r\n{}",
                        oversized.len(),
                        oversized
                    )
                    .as_bytes(),
                )
                .await;
                assert_eq!(too_large.status, 413, "{path}");
                assert_eq!(
                    too_large
                        .headers
                        .get("connection")
                        .map(|v| v.to_ascii_lowercase())
                        .as_deref(),
                    Some("close")
                );
                let body: serde_json::Value = serde_json::from_slice(&too_large.body).unwrap();
                assert_eq!(body["code"], "invalidRequest");

                let malformed_json = send_raw(
                    addr,
                    format!(
                        "POST {path} HTTP/1.1\r\n\
                         Host: 127.0.0.1\r\n\
                         Content-Type: application/json\r\n\
                         Content-Length: 4\r\n\
                         Connection: close\r\n\r\n{{bad"
                    )
                    .as_bytes(),
                )
                .await;
                assert_eq!(malformed_json.status, 400, "{path}");
                let body: serde_json::Value = serde_json::from_slice(&malformed_json.body).unwrap();
                assert_eq!(body["code"], "invalidRequest");

                let valid_payload = r#"{"sessionId":"0123456789abcdef0123456789abcdef"}"#;
                for content_type in ["text/plain", "application/x-www-form-urlencoded"] {
                    let wrong_type = send_raw(
                        addr,
                        format!(
                            "POST {path} HTTP/1.1\r\n\
                             Host: 127.0.0.1\r\n\
                             Content-Type: {content_type}\r\n\
                             Content-Length: {}\r\n\
                             Connection: close\r\n\r\n{valid_payload}",
                            valid_payload.len()
                        )
                        .as_bytes(),
                    )
                    .await;
                    assert_eq!(wrong_type.status, 415, "{path} {content_type}");
                    let body: serde_json::Value = serde_json::from_slice(&wrong_type.body).unwrap();
                    assert_eq!(body["code"], "invalidRequest");
                }

                let oversized_wrong_type = send_raw(
                    addr,
                    format!(
                        "POST {path} HTTP/1.1\r\n\
                         Host: 127.0.0.1\r\n\
                         Content-Type: text/plain\r\n\
                         Content-Length: {}\r\n\r\n{}",
                        oversized.len(),
                        oversized
                    )
                    .as_bytes(),
                )
                .await;
                assert_eq!(oversized_wrong_type.status, 413, "{path}");
            }

            let stop_payload = r#"{"sessionId":"0123456789abcdef0123456789abcdef"}"#;
            for content_type in [
                Some("application/json"),
                Some("application/json; charset=utf-8"),
                None,
            ] {
                let ct_header = content_type
                    .map(|value| format!("Content-Type: {value}\r\n"))
                    .unwrap_or_default();
                let stop_ok = send_raw(
                    addr,
                    format!(
                        "POST /stop HTTP/1.1\r\n\
                         Host: 127.0.0.1\r\n\
                         {ct_header}\
                         Content-Length: {}\r\n\
                         Connection: close\r\n\r\n{stop_payload}",
                        stop_payload.len()
                    )
                    .as_bytes(),
                )
                .await;
                assert_eq!(stop_ok.status, 200, "{content_type:?}");
                let body: serde_json::Value = serde_json::from_slice(&stop_ok.body).unwrap();
                assert_eq!(body["stopped"], false);
                assert_eq!(body["reason"], "notRunning");
            }

            let _ = shutdown.send(());
        }

        #[tokio::test]
        async fn wire_origin_host_malformed_and_oversized_headers() {
            let (addr, shutdown) = spawn_server().await;

            for (header, value) in [
                ("Origin", "https://attacker.test"),
                ("Origin", "null"),
                ("Host", "attacker.test:47890"),
                ("Host", "127.0.0.1.evil.test"),
            ] {
                let host_line = if header == "Host" {
                    format!("Host: {value}\r\n")
                } else {
                    format!("Host: 127.0.0.1\r\n{header}: {value}\r\n")
                };
                let resp = send_raw(
                    addr,
                    format!("GET /logs HTTP/1.1\r\n{host_line}\r\n").as_bytes(),
                )
                .await;
                assert_eq!(resp.status, 403, "{header}: {value}");
                assert_eq!(
                    resp.headers
                        .get("connection")
                        .map(|v| v.to_ascii_lowercase())
                        .as_deref(),
                    Some("close")
                );
                assert!(!resp.headers.contains_key("access-control-allow-origin"));
                let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
                assert_eq!(body["code"], "invalidRequest");
            }

            let duplicate_host = send_raw(
                addr,
                b"GET /logs HTTP/1.1\r\nHost: 127.0.0.1\r\nHost: 127.0.0.1\r\n\r\n",
            )
            .await;
            assert_eq!(duplicate_host.status, 403);
            assert_eq!(
                duplicate_host
                    .headers
                    .get("connection")
                    .map(|v| v.to_ascii_lowercase())
                    .as_deref(),
                Some("close")
            );
            let body: serde_json::Value = serde_json::from_slice(&duplicate_host.body).unwrap();
            assert_eq!(body["code"], "invalidRequest");

            let malformed = send_raw(addr, b"NOT_HTTP\r\n\r\n").await;
            assert_eq!(malformed.status, 400);

            let mut many_headers = String::from("GET /logs HTTP/1.1\r\nHost: 127.0.0.1\r\n");
            for i in 0..120 {
                many_headers.push_str(&format!("X-H-{i}: v\r\n"));
            }
            many_headers.push_str("\r\n");
            let too_many = send_raw(addr, many_headers.as_bytes()).await;
            assert_eq!(too_many.status, 431);

            let huge_header = format!(
                "GET /logs HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Pad: {}\r\n\r\n",
                "a".repeat(MAX_HEADER_BYTES + 1024)
            );
            let too_big = send_raw(addr, huge_header.as_bytes()).await;
            assert_eq!(too_big.status, 431);

            let _ = shutdown.send(());
        }

        #[tokio::test]
        async fn wire_keep_alive_rechecks_origin_and_413_blocks_smuggled_request() {
            let (addr, shutdown) = spawn_server().await;

            let mut pipelined = TcpStream::connect(addr).await.unwrap();
            pipelined
                .write_all(
                    b"GET /logs HTTP/1.1\r\n\
                      Host: 127.0.0.1\r\n\r\n\
                      GET /logs HTTP/1.1\r\n\
                      Host: 127.0.0.1\r\n\
                      Origin: https://attacker.test\r\n\r\n",
                )
                .await
                .unwrap();
            let mut raw = Vec::new();
            pipelined.read_to_end(&mut raw).await.unwrap();
            let text = std::str::from_utf8(&raw).unwrap();
            assert!(text.starts_with("HTTP/1.1 200 OK\r\n"), "{text}");
            assert!(text.contains("HTTP/1.1 403 Forbidden\r\n"), "{text}");
            assert!(text.to_ascii_lowercase().contains("connection: close\r\n"));

            let smuggled = "POST /stop HTTP/1.1\r\n\
                            Host: 127.0.0.1\r\n\
                            Content-Type: application/json\r\n\
                            Content-Length: 48\r\n\
                            Connection: close\r\n\r\n\
                            {\"sessionId\":\"0123456789abcdef0123456789abcdef\"}";
            let padding = " ".repeat(MAX_REQUEST_BODY_BYTES as usize + 1 - smuggled.len());
            let body = format!("{smuggled}{padding}");
            let mut conn = TcpStream::connect(addr).await.unwrap();
            let _ = conn
                .write_all(
                    format!(
                        "POST /start HTTP/1.1\r\n\
                         Host: 127.0.0.1\r\n\
                         Content-Type: application/json\r\n\
                         Content-Length: {}\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await;
            let mut smuggle_raw = Vec::new();
            match conn.read_to_end(&mut smuggle_raw).await {
                Ok(_) => {}
                Err(error)
                    if error.kind() == io::ErrorKind::ConnectionReset
                        && !smuggle_raw.is_empty() => {}
                Err(error) => panic!("read 413 response: {error}"),
            }
            let smuggle_text = std::str::from_utf8(&smuggle_raw).unwrap();
            assert!(
                smuggle_text.starts_with("HTTP/1.1 413 Payload Too Large\r\n"),
                "{smuggle_text}"
            );
            assert_eq!(smuggle_text.matches("HTTP/1.1 ").count(), 1);

            let _ = shutdown.send(());
        }

        #[tokio::test]
        async fn wire_slow_headers_time_out_and_close_connection() {
            let (addr, shutdown) =
                spawn_server_with_limits(Duration::from_millis(100), MAX_HEADER_BYTES, 4).await;

            let mut stream = TcpStream::connect(addr).await.unwrap();
            stream
                .write_all(b"GET /logs HTTP/1.1\r\nHost: 127.0.0.1\r\n")
                .await
                .unwrap();
            let mut buf = Vec::new();
            let read = tokio::time::timeout(Duration::from_secs(2), stream.read_to_end(&mut buf))
                .await
                .expect("slow header connection should close promptly");
            assert!(read.is_ok());

            let mut idle = TcpStream::connect(addr).await.unwrap();
            let mut idle_buf = Vec::new();
            let idle_len =
                tokio::time::timeout(Duration::from_secs(2), idle.read_to_end(&mut idle_buf))
                    .await
                    .expect("zero-byte idle connection should close on header timeout")
                    .unwrap();
            assert_eq!(idle_len, 0);

            let _ = shutdown.send(());
        }

        #[tokio::test]
        async fn wire_excess_concurrent_connections_are_dropped() {
            let (addr, shutdown) =
                spawn_server_with_limits(Duration::from_secs(2), MAX_HEADER_BYTES, 2).await;

            let mut first = TcpStream::connect(addr).await.unwrap();
            first.write_all(b"GET /logs HTTP/1.1\r\n").await.unwrap();
            let mut second = TcpStream::connect(addr).await.unwrap();
            second.write_all(b"GET /logs HTTP/1.1\r\n").await.unwrap();
            tokio::time::sleep(Duration::from_millis(50)).await;

            let mut third = TcpStream::connect(addr).await.unwrap();
            let mut buf = Vec::new();
            let n = tokio::time::timeout(Duration::from_secs(1), third.read_to_end(&mut buf))
                .await
                .expect("third connection should be dropped at limit")
                .unwrap();
            assert_eq!(n, 0);

            drop(first);
            drop(second);
            tokio::time::sleep(Duration::from_millis(50)).await;

            let recovered = send_raw(
                addr,
                b"GET /logs HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
            )
            .await;
            assert_eq!(recovered.status, 200);

            let _ = shutdown.send(());
        }
    }
}
