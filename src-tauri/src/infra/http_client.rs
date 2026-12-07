use std::future::Future;
use std::pin::Pin;
use std::sync::Mutex;
use std::time::Duration;

use ju_core::features::config::service::validate_endpoint_url;
use ju_core::features::routing::model::EndpointPayload;
use ju_core::shared::error::{JuError, JuResult};

/// Default request timeout for endpoint JSON POST delivery.
pub const DEFAULT_HTTP_TIMEOUT: Duration = Duration::from_secs(3);

/// Boxed `Send` future returned by [`EndpointClient::post_payload`].
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Abstraction for asynchronous JSON POST delivery to a configured HTTP endpoint.
pub trait EndpointClient: Send + Sync {
    fn post_payload<'a>(
        &'a self,
        url: &'a str,
        allow_external: bool,
        payload: &'a EndpointPayload,
    ) -> BoxFuture<'a, JuResult<()>>;
}

/// Production HTTP client backed by `reqwest` (`rustls-tls`) with redirects disabled
/// (`Policy::none()`) to prevent SSRF redirect bypasses.
#[derive(Debug, Clone)]
pub struct ReqwestEndpointClient {
    client: reqwest::Client,
}

impl ReqwestEndpointClient {
    /// Creates a [`ReqwestEndpointClient`] with [`DEFAULT_HTTP_TIMEOUT`] (3 seconds).
    pub fn new() -> JuResult<Self> {
        Self::with_timeout(DEFAULT_HTTP_TIMEOUT)
    }

    /// Creates a [`ReqwestEndpointClient`] with a custom timeout.
    pub fn with_timeout(timeout: Duration) -> JuResult<Self> {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(timeout)
            .build()
            .map_err(|err| JuError::OutputError(format!("failed to build HTTP client: {err}")))?;
        Ok(Self { client })
    }
}

impl EndpointClient for ReqwestEndpointClient {
    fn post_payload<'a>(
        &'a self,
        url: &'a str,
        allow_external: bool,
        payload: &'a EndpointPayload,
    ) -> BoxFuture<'a, JuResult<()>> {
        Box::pin(async move {
            // Re-validate immediately before sending to enforce loopback/SSRF boundaries.
            validate_endpoint_url(url, allow_external)?;

            let response = self
                .client
                .post(url)
                .json(payload)
                .send()
                .await
                .map_err(|err| {
                    JuError::OutputError(format!("HTTP endpoint request failed: {err}"))
                })?;

            let status = response.status();
            if !status.is_success() {
                return Err(JuError::OutputError(format!(
                    "HTTP endpoint returned non-success status {status}"
                )));
            }

            Ok(())
        })
    }
}

/// Recorded invocation captured by [`MockEndpointClient`].
#[derive(Debug, Clone, PartialEq)]
pub struct RecordedEndpointCall {
    pub url: String,
    pub allow_external: bool,
    pub payload: EndpointPayload,
}

/// Deterministic mock [`EndpointClient`] for unit and integration tests.
#[derive(Default)]
pub struct MockEndpointClient {
    calls: Mutex<Vec<RecordedEndpointCall>>,
    fail_with: Mutex<Option<String>>,
}

impl MockEndpointClient {
    /// Creates a new [`MockEndpointClient`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Configures subsequent calls (that pass URL validation) to fail with `message`.
    pub fn set_fail_with(&self, message: Option<String>) {
        match self.fail_with.lock() {
            Ok(mut guard) => *guard = message,
            Err(poisoned) => *poisoned.into_inner() = message,
        }
    }

    /// Returns all recorded valid POST calls.
    pub fn recorded_calls(&self) -> Vec<RecordedEndpointCall> {
        match self.calls.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }
}

impl EndpointClient for MockEndpointClient {
    fn post_payload<'a>(
        &'a self,
        url: &'a str,
        allow_external: bool,
        payload: &'a EndpointPayload,
    ) -> BoxFuture<'a, JuResult<()>> {
        let url_owned = url.to_string();
        let payload_cloned = payload.clone();
        Box::pin(async move {
            validate_endpoint_url(&url_owned, allow_external)?;

            let fail_msg = match self.fail_with.lock() {
                Ok(guard) => guard.clone(),
                Err(poisoned) => poisoned.into_inner().clone(),
            };
            if let Some(msg) = fail_msg {
                return Err(JuError::OutputError(msg));
            }

            let call = RecordedEndpointCall {
                url: url_owned,
                allow_external,
                payload: payload_cloned,
            };
            match self.calls.lock() {
                Ok(mut guard) => guard.push(call),
                Err(poisoned) => poisoned.into_inner().push(call),
            }
            Ok(())
        })
    }
}
