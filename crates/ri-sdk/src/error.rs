use std::time::Duration;
use tokio::time::sleep;

pub type RiResult<T> = anyhow::Result<T>;

pub type RiError = anyhow::Error;

pub fn new_error<M>(message: M) -> RiError
where
    M: std::fmt::Display + std::fmt::Debug + Send + Sync + 'static,
{
    anyhow::Error::msg(message)
}

pub const MAX_RETRIES: u32 = 3;

pub const BASE_RETRY_DELAY_MS: u64 = 1000;

#[derive(Debug, Clone, Copy)]
pub struct RetryConfig {
    pub max_attempts: u32,
    pub initial_delay: Duration,
    pub max_delay: Duration,
    pub exponential_backoff: bool,
}

impl Default for RetryConfig {
    fn default() -> Self {
        Self {
            max_attempts: MAX_RETRIES,
            initial_delay: Duration::from_millis(BASE_RETRY_DELAY_MS),
            max_delay: Duration::from_secs(30),
            exponential_backoff: true,
        }
    }
}

impl RetryConfig {
    pub fn new(max_attempts: u32) -> Self {
        Self {
            max_attempts,
            ..Default::default()
        }
    }

    #[must_use]
    pub fn with_linear_backoff(mut self) -> Self {
        self.exponential_backoff = false;
        self
    }

    #[must_use]
    pub fn with_initial_delay(mut self, delay: Duration) -> Self {
        self.initial_delay = delay;
        self
    }

    pub fn delay_for_attempt(&self, attempt: u32) -> Duration {
        if self.exponential_backoff {
            let exponential = self.initial_delay * 2u32.pow(attempt);
            exponential.min(self.max_delay)
        } else {
            self.initial_delay
        }
    }
}

pub async fn with_retry<F, Fut, T, E>(config: &RetryConfig, operation: F) -> Result<T, E>
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = Result<T, E>>,
    E: std::fmt::Display,
{
    if config.max_attempts == 0 {
        log::warn!("RetryConfig.max_attempts is 0; executing operation once without retries");
        return operation().await;
    }

    let mut last_error = None;

    for attempt in 0..config.max_attempts {
        match operation().await {
            Ok(result) => return Ok(result),
            Err(e) => {
                let error_msg = e.to_string();
                last_error = Some(e);

                if should_not_retry(&error_msg) {
                    break;
                }

                if attempt < config.max_attempts - 1 {
                    let delay = config.delay_for_attempt(attempt);
                    log::warn!(
                        "Operation failed (attempt {}/{}): {}. Retrying in {:?}...",
                        attempt + 1,
                        config.max_attempts,
                        error_msg,
                        delay
                    );
                    sleep(delay).await;
                }
            }
        }
    }

    Err(last_error.expect("last_error is always set when max_attempts > 0"))
}

fn should_not_retry(error: &str) -> bool {
    let non_retryable = [
        "unauthorized",
        "authentication failed",
        "invalid api key",
        "bad request",
        "not found",
        "rate limit exceeded",
    ];

    let error_lower = error.to_lowercase();
    non_retryable
        .iter()
        .any(|&pattern| error_lower.contains(pattern))
}

pub fn format_api_key_error(source: Option<&str>) -> String {
    let mut msg = String::from("This setup is configured for local-only LM Studio.\n\n");
    msg.push_str(
        "No API key or extra environment file should be required for the default chat path.\n",
    );
    msg.push_str(
        "If you reached this message, you likely hit an optional remote-only integration.\n\n",
    );

    if let Some(source) = source {
        msg.push_str(&format!("Source: {}\n", source));
    }
    msg
}

#[derive(Debug, Clone, Copy)]
pub struct ReconnectConfig {
    pub max_attempts: u32,
    pub delay: Duration,
    pub reconnect_on_error: bool,
}

impl Default for ReconnectConfig {
    fn default() -> Self {
        Self {
            max_attempts: 5,
            delay: Duration::from_secs(3),
            reconnect_on_error: true,
        }
    }
}

impl ReconnectConfig {
    pub fn new(max_attempts: u32) -> Self {
        Self {
            max_attempts,
            ..Default::default()
        }
    }

    pub fn disabled() -> Self {
        Self {
            max_attempts: 0,
            ..Default::default()
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionState {
    Disconnected,
    Connecting,
    Connected,
    Reconnecting { attempt: u32 },
    Failed,
}

impl ConnectionState {
    pub fn is_connected(&self) -> bool {
        matches!(self, ConnectionState::Connected)
    }

    pub fn is_connecting(&self) -> bool {
        matches!(
            self,
            ConnectionState::Connecting | ConnectionState::Reconnecting { .. }
        )
    }

    pub fn display(&self) -> &'static str {
        match self {
            ConnectionState::Disconnected => "Disconnected",
            ConnectionState::Connecting => "Connecting...",
            ConnectionState::Connected => "Connected",
            ConnectionState::Reconnecting { .. } => "Reconnecting...",
            ConnectionState::Failed => "Connection Failed",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct TimeoutConfig {
    pub connect: Duration,
    pub request: Duration,
    pub websocket_keepalive: Duration,
}

impl Default for TimeoutConfig {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(10),
            request: Duration::from_secs(120),
            websocket_keepalive: Duration::from_secs(30),
        }
    }
}

impl TimeoutConfig {
    pub fn new(connect_secs: u64, request_secs: u64) -> Self {
        Self {
            connect: Duration::from_secs(connect_secs),
            request: Duration::from_secs(request_secs),
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_retry_config_default() {
        let config = RetryConfig::default();
        assert_eq!(config.max_attempts, 3);
        assert!(config.exponential_backoff);
    }

    #[test]
    fn test_retry_config_delay() {
        let config = RetryConfig::default();
        assert_eq!(config.delay_for_attempt(0), Duration::from_millis(1000));
        assert_eq!(config.delay_for_attempt(1), Duration::from_millis(2000));
        assert_eq!(config.delay_for_attempt(2), Duration::from_millis(4000));
    }

    #[test]
    fn test_retry_config_linear() {
        let config = RetryConfig::default().with_linear_backoff();
        assert_eq!(config.delay_for_attempt(0), Duration::from_millis(1000));
        assert_eq!(config.delay_for_attempt(1), Duration::from_millis(1000));
        assert_eq!(config.delay_for_attempt(2), Duration::from_millis(1000));
    }

    #[test]
    fn test_should_not_retry() {
        assert!(should_not_retry("Authentication failed"));
        assert!(should_not_retry("Invalid API key"));
        assert!(should_not_retry("Unauthorized"));
        assert!(!should_not_retry("Connection timeout"));
        assert!(!should_not_retry("Network error"));
    }

    #[test]
    fn test_connection_state() {
        assert!(ConnectionState::Connected.is_connected());
        assert!(!ConnectionState::Disconnected.is_connected());
        assert!(ConnectionState::Connecting.is_connecting());
        assert!(ConnectionState::Reconnecting { attempt: 1 }.is_connecting());
    }

    #[test]
    fn test_api_key_error_format() {
        let error = format_api_key_error(Some("test"));
        assert!(error.contains("local-only LM Studio"));
        assert!(error.contains("No API key"));
        assert!(error.contains("Source: test"));
        assert!(error.contains("LM Studio"));
    }

    #[tokio::test]
    async fn test_retry_with_zero_attempts_executes_once_without_panic() {
        use std::sync::atomic::{AtomicU32, Ordering};

        let config = RetryConfig::new(0);
        let attempts = AtomicU32::new(0);

        let result = with_retry(&config, || {
            attempts.fetch_add(1, Ordering::SeqCst);
            async { Err::<(), String>("boom".to_string()) }
        })
        .await;

        assert!(result.is_err());
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
    }
}
