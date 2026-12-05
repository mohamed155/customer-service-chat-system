//! AppConfig — validated environment-driven configuration
//!
//! # Purpose
//! Parse, validate, and expose all runtime configuration from environment
//! variables. Secret-bearing fields are redacted in `Debug` output.
//! Includes rate-limit thresholds, security header directives, OTLP/Sentry
//! endpoints, and proxy trust settings.
//!
//! # Public Interfaces
//! - `AppConfig::from_env()` — parse and validate
//! - `Environment`, `LogFormat` enums
//! - `S3Config` — optional S3-compatible object storage settings
//!
//! # Dependencies
//! None beyond `std` and `url`.
//!
//! # Extension Points
//! - Add new fields by extending the struct, the parser, the Debug impl,
//!   the test cleanup list, and the test matrix.

use std::{env, error::Error, fmt, str::FromStr};
use url::Url;

/// The dashboard and API Content-Security-Policy. `infra/Caddyfile` serves the dashboard document
/// with the same string, and a test in the `server` crate fails if the two differ.
/// `'unsafe-inline'` is on `style-src` only (Angular injects component styles at runtime), never on
/// `script-src`.
pub const DEFAULT_CSP_POLICY: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; connect-src 'self'; frame-ancestors 'none'; base-uri 'self'; form-action 'self'; object-src 'none'; require-trusted-types-for 'script'; trusted-types angular angular#unsafe-bypass";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Environment {
    Production,
    Staging,
    Development,
    Test,
}

impl FromStr for Environment {
    type Err = ConfigError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "production" => Ok(Self::Production),
            "staging" => Ok(Self::Staging),
            "development" => Ok(Self::Development),
            "test" => Ok(Self::Test),
            other => Err(ConfigError(format!(
                "invalid APP_ENVIRONMENT value '{other}': expected one of production, staging, development, test"
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogFormat {
    Json,
    Pretty,
}

impl FromStr for LogFormat {
    type Err = ConfigError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "json" => Ok(Self::Json),
            "pretty" => Ok(Self::Pretty),
            other => Err(ConfigError(format!(
                "invalid LOG_FORMAT value '{other}': expected json or pretty"
            ))),
        }
    }
}

fn validate_origin(s: &str) -> Result<(), ConfigError> {
    if !s.starts_with("http://") && !s.starts_with("https://") {
        return Err(ConfigError(format!(
            "CORS origin '{s}' must start with http:// or https://"
        )));
    }
    let rest = s
        .trim_start_matches("https://")
        .trim_start_matches("http://");
    if rest.is_empty() || !rest.contains('.') && !rest.contains("localhost") && !rest.contains(':')
    {
        return Err(ConfigError(format!(
            "CORS origin '{s}' does not contain a valid host"
        )));
    }
    Ok(())
}

/// Longest connect or request timeout accepted for an outbound HTTP client, in milliseconds.
pub const MAX_HTTP_TIMEOUT_MS: u64 = 600_000;

/// Connect and total request timeouts of one integration's outbound HTTP client, in milliseconds
/// (MOH-82, Principle XI).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HttpTimeouts {
    pub connect_ms: u64,
    pub request_ms: u64,
}

/// Outbound HTTP timeouts per integration. Each reads
/// `APP_HTTP_<NAME>_CONNECT_TIMEOUT_MS` and `APP_HTTP_<NAME>_REQUEST_TIMEOUT_MS`; both must be
/// between 1 and [`MAX_HTTP_TIMEOUT_MS`], and the connect timeout may not exceed the request
/// timeout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboundHttpConfig {
    /// WhatsApp Graph API (`WHATSAPP`): 5 s to connect, 15 s in all.
    pub whatsapp: HttpTimeouts,
    /// AI providers (`AI`): 10 s to connect, 60 s in all (a reply can stream for a while).
    pub ai: HttpTimeouts,
    /// Tenant-registered tool endpoints (`TOOLS`): 5 s to connect, 15 s in all.
    pub tools: HttpTimeouts,
    /// S3-compatible object storage (`STORAGE`): 5 s to connect, 30 s in all.
    pub storage: HttpTimeouts,
    /// Paddle Billing API, including credentials read for this process only.
    pub paddle: PaddleConfig,
}

/// The defaults documented on each field, for a process that reads no environment (tests).
impl Default for OutboundHttpConfig {
    fn default() -> Self {
        let t = |connect_ms, request_ms| HttpTimeouts {
            connect_ms,
            request_ms,
        };
        Self {
            whatsapp: t(5_000, 15_000),
            ai: t(10_000, 60_000),
            tools: t(5_000, 15_000),
            storage: t(5_000, 30_000),
            paddle: PaddleConfig::default(),
        }
    }
}

impl OutboundHttpConfig {
    fn from_env() -> Result<Self, ConfigError> {
        let d = Self::default();
        Ok(Self {
            whatsapp: http_timeouts("WHATSAPP", d.whatsapp)?,
            ai: http_timeouts("AI", d.ai)?,
            tools: http_timeouts("TOOLS", d.tools)?,
            storage: http_timeouts("STORAGE", d.storage)?,
            paddle: PaddleConfig {
                http_timeouts: http_timeouts(
                    "PADDLE",
                    HttpTimeouts {
                        connect_ms: 3_000,
                        request_ms: 10_000,
                    },
                )?,
                ..PaddleConfig::default()
            },
        })
    }
}

/// Parts of the process that use Paddle, used to load only the credentials that process needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaddleProcessMode {
    Api,
    Gateway,
    Worker,
    All,
    Maintenance,
}

/// Optional Paddle integration configuration. Secret values are always redacted in Debug output.
#[derive(Clone, PartialEq, Eq)]
pub struct PaddleConfig {
    pub api_key: Option<String>,
    pub webhook_secret: Option<String>,
    pub api_base_url: String,
    pub checkout_base_url: Option<String>,
    pub webhook_tolerance_secs: u64,
    pub http_timeouts: HttpTimeouts,
}

impl Default for PaddleConfig {
    fn default() -> Self {
        Self {
            api_key: None,
            webhook_secret: None,
            api_base_url: "https://api.paddle.com".into(),
            checkout_base_url: None,
            webhook_tolerance_secs: 300,
            http_timeouts: HttpTimeouts {
                connect_ms: 3_000,
                request_ms: 10_000,
            },
        }
    }
}

impl fmt::Debug for PaddleConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PaddleConfig")
            .field("api_key", &self.api_key.as_ref().map(|_| "[REDACTED]"))
            .field(
                "webhook_secret",
                &self.webhook_secret.as_ref().map(|_| "[REDACTED]"),
            )
            .field("api_base_url", &self.api_base_url)
            .field("checkout_base_url", &self.checkout_base_url)
            .field("webhook_tolerance_secs", &self.webhook_tolerance_secs)
            .field("http_timeouts", &self.http_timeouts)
            .finish()
    }
}

impl PaddleConfig {
    fn from_env(mode: PaddleProcessMode, http_timeouts: HttpTimeouts) -> Result<Self, ConfigError> {
        if mode == PaddleProcessMode::Maintenance {
            return Ok(Self {
                http_timeouts,
                ..PaddleConfig::default()
            });
        }
        let present = |key: &str| -> Result<Option<String>, ConfigError> {
            match env::var(key) {
                Ok(value) if !value.trim().is_empty() => Ok(Some(value)),
                Ok(_) => Err(ConfigError(format!("{key} must not be empty"))),
                Err(env::VarError::NotPresent) => Ok(None),
                Err(_) => Err(ConfigError(format!("{key} must be valid Unicode"))),
            }
        };
        let api_base_url = if mode == PaddleProcessMode::Gateway {
            "https://api.paddle.com".to_owned()
        } else {
            env::var("APP_PADDLE_API_BASE_URL").unwrap_or_else(|_| "https://api.paddle.com".into())
        };
        let webhook_tolerance_secs = env::var("APP_PADDLE_WEBHOOK_TOLERANCE_SECS")
            .unwrap_or_else(|_| "300".into())
            .parse::<u64>()
            .map_err(|_| {
                ConfigError("APP_PADDLE_WEBHOOK_TOLERANCE_SECS must be a positive integer".into())
            })?;
        if webhook_tolerance_secs == 0 || webhook_tolerance_secs > 86_400 {
            return Err(ConfigError(
                "APP_PADDLE_WEBHOOK_TOLERANCE_SECS must be from 1 to 86400".into(),
            ));
        }
        let parsed_api_base = Url::parse(&api_base_url).map_err(|_| {
            ConfigError("APP_PADDLE_API_BASE_URL must be an absolute HTTP(S) URL".into())
        })?;
        if !matches!(parsed_api_base.scheme(), "http" | "https")
            || parsed_api_base.host_str().is_none()
            || !parsed_api_base.username().is_empty()
            || parsed_api_base.password().is_some()
            || parsed_api_base.query().is_some()
            || parsed_api_base.fragment().is_some()
        {
            return Err(ConfigError(
                "APP_PADDLE_API_BASE_URL must be an absolute HTTP(S) URL without credentials, query or fragment".into(),
            ));
        }

        let (api_key, webhook_secret, checkout_base_url) = match mode {
            PaddleProcessMode::Gateway => (None, present("APP_PADDLE_WEBHOOK_SECRET")?, None),
            PaddleProcessMode::Api | PaddleProcessMode::Worker => {
                let api_key = present("APP_PADDLE_API_KEY")?;
                let checkout = present("APP_CHECKOUT_BASE_URL")?;
                if api_key.is_some() != checkout.is_some() {
                    return Err(ConfigError(
                        "APP_PADDLE_API_KEY and APP_CHECKOUT_BASE_URL must be set together".into(),
                    ));
                }
                if let Some(origin) = &checkout {
                    validate_checkout_origin(origin)?;
                }
                (api_key, None, checkout)
            }
            PaddleProcessMode::All => {
                let api_key = present("APP_PADDLE_API_KEY")?;
                let webhook_secret = present("APP_PADDLE_WEBHOOK_SECRET")?;
                let checkout = present("APP_CHECKOUT_BASE_URL")?;
                let configured = usize::from(api_key.is_some())
                    + usize::from(webhook_secret.is_some())
                    + usize::from(checkout.is_some());
                if configured != 0 && configured != 3 {
                    return Err(ConfigError(
                        "APP_PADDLE_API_KEY, APP_PADDLE_WEBHOOK_SECRET and APP_CHECKOUT_BASE_URL must be set together in all mode".into(),
                    ));
                }
                if let Some(origin) = &checkout {
                    validate_checkout_origin(origin)?;
                }
                (api_key, webhook_secret, checkout)
            }
            PaddleProcessMode::Maintenance => (None, None, None),
        };

        Ok(Self {
            api_key,
            webhook_secret,
            api_base_url: parsed_api_base.to_string().trim_end_matches('/').to_owned(),
            checkout_base_url,
            webhook_tolerance_secs,
            http_timeouts,
        })
    }
}

fn validate_checkout_origin(origin: &str) -> Result<(), ConfigError> {
    let parsed = Url::parse(origin).map_err(|_| {
        ConfigError("APP_CHECKOUT_BASE_URL must be an absolute HTTP(S) origin".into())
    })?;
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || (parsed.path() != "/" && !parsed.path().is_empty())
    {
        return Err(ConfigError(
            "APP_CHECKOUT_BASE_URL must be an HTTP(S) origin without credentials, path, query or fragment".into(),
        ));
    }
    Ok(())
}

fn http_timeouts(name: &str, default: HttpTimeouts) -> Result<HttpTimeouts, ConfigError> {
    let read = |suffix: &str, default: u64| -> Result<(String, u64), ConfigError> {
        let key = format!("APP_HTTP_{name}_{suffix}_TIMEOUT_MS");
        let value = match env::var(&key) {
            Ok(raw) => raw.trim().parse::<u64>().map_err(|_| {
                ConfigError(format!(
                    "{key} must be a whole number of milliseconds, got '{raw}'"
                ))
            })?,
            Err(_) => default,
        };
        if value == 0 || value > MAX_HTTP_TIMEOUT_MS {
            return Err(ConfigError(format!(
                "{key} must be between 1 and {MAX_HTTP_TIMEOUT_MS} milliseconds, got {value}"
            )));
        }
        Ok((key, value))
    };
    let (connect_key, connect_ms) = read("CONNECT", default.connect_ms)?;
    let (request_key, request_ms) = read("REQUEST", default.request_ms)?;
    if connect_ms > request_ms {
        return Err(ConfigError(format!(
            "{connect_key} ({connect_ms}) must not exceed {request_key} ({request_ms})"
        )));
    }
    Ok(HttpTimeouts {
        connect_ms,
        request_ms,
    })
}

/// Independent request budgets for password recovery, sharing one time window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PasswordResetLimits {
    pub forgot_email_max: u32,
    pub forgot_ip_max: u32,
    pub reset_ip_max: u32,
    pub window_secs: u64,
}

impl Default for PasswordResetLimits {
    fn default() -> Self {
        Self {
            forgot_email_max: 3,
            forgot_ip_max: 20,
            reset_ip_max: 20,
            window_secs: 900,
        }
    }
}

impl PasswordResetLimits {
    fn from_env() -> Result<Self, ConfigError> {
        let defaults = Self::default();
        Ok(Self {
            forgot_email_max: positive_env(
                "APP_RATE_LIMIT_PASSWORD_RESET_FORGOT_EMAIL_MAX",
                defaults.forgot_email_max,
            )?,
            forgot_ip_max: positive_env(
                "APP_RATE_LIMIT_PASSWORD_RESET_FORGOT_IP_MAX",
                defaults.forgot_ip_max,
            )?,
            reset_ip_max: positive_env(
                "APP_RATE_LIMIT_PASSWORD_RESET_IP_MAX",
                defaults.reset_ip_max,
            )?,
            window_secs: positive_env(
                "APP_RATE_LIMIT_PASSWORD_RESET_WINDOW_SECS",
                defaults.window_secs,
            )?,
        })
    }
}

/// Per-account sign-in backoff. These values are kept separate from the per-client request
/// limiter: they apply across all addresses used to attack one account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoginLockoutLimits {
    pub threshold: i32,
    pub base_secs: i32,
    pub max_secs: i32,
    pub reset_after_secs: i32,
}

impl Default for LoginLockoutLimits {
    fn default() -> Self {
        Self {
            threshold: 5,
            base_secs: 60,
            max_secs: 900,
            reset_after_secs: 86_400,
        }
    }
}

impl LoginLockoutLimits {
    fn from_env() -> Result<Self, ConfigError> {
        fn read(name: &str, default: i32) -> Result<i32, ConfigError> {
            let value = match env::var(name) {
                Ok(raw) => raw.trim().parse::<i32>().map_err(|_| {
                    ConfigError(format!("{name} must be a whole number of seconds/attempts"))
                })?,
                Err(env::VarError::NotPresent) => default,
                Err(error) => return Err(ConfigError(format!("could not read {name}: {error}"))),
            };
            if value <= 0 {
                return Err(ConfigError(format!("{name} must be positive")));
            }
            Ok(value)
        }

        let defaults = Self::default();
        let limits = Self {
            threshold: read("LOGIN_LOCKOUT_THRESHOLD", defaults.threshold)?,
            base_secs: read("LOGIN_LOCKOUT_BASE_SECS", defaults.base_secs)?,
            max_secs: read("LOGIN_LOCKOUT_MAX_SECS", defaults.max_secs)?,
            reset_after_secs: read("LOGIN_LOCKOUT_RESET_AFTER_SECS", defaults.reset_after_secs)?,
        };
        if limits.threshold < 3 {
            return Err(ConfigError(
                "LOGIN_LOCKOUT_THRESHOLD must be at least 3".into(),
            ));
        }
        if limits.max_secs < limits.base_secs {
            return Err(ConfigError(
                "LOGIN_LOCKOUT_MAX_SECS must be at least LOGIN_LOCKOUT_BASE_SECS".into(),
            ));
        }
        Ok(limits)
    }
}

fn positive_env<T: std::str::FromStr + PartialOrd + Default>(
    name: &str,
    default: T,
) -> Result<T, ConfigError> {
    match env::var(name) {
        Err(env::VarError::NotPresent) => Ok(default),
        value => value
            .ok()
            .and_then(|value| value.parse::<T>().ok())
            .filter(|value| *value > T::default())
            .ok_or_else(|| ConfigError(format!("{name} must be a positive integer"))),
    }
}

/// Settings for notification email delivery and unsubscribe links.
#[derive(Clone, PartialEq)]
pub struct EmailConfig {
    pub unsubscribe_keys: Vec<(String, String)>,
    pub hourly_cap: u32,
    pub digest_hour_utc: u8,
    pub delivery_retention_days: u32,
    pub unsubscribe_ttl_days: u32,
}

impl Default for EmailConfig {
    fn default() -> Self {
        Self {
            unsubscribe_keys: Vec::new(),
            hourly_cap: 20,
            digest_hour_utc: 8,
            delivery_retention_days: 90,
            unsubscribe_ttl_days: 180,
        }
    }
}

impl fmt::Debug for EmailConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EmailConfig")
            .field("unsubscribe_keys", &"[REDACTED]")
            .field("hourly_cap", &self.hourly_cap)
            .field("digest_hour_utc", &self.digest_hour_utc)
            .field("delivery_retention_days", &self.delivery_retention_days)
            .field("unsubscribe_ttl_days", &self.unsubscribe_ttl_days)
            .finish()
    }
}

impl EmailConfig {
    fn from_env(smtp_configured: bool) -> Result<Self, ConfigError> {
        let mut keys = Vec::new();
        if let Ok(value) = env::var("APP_EMAIL_UNSUBSCRIBE_KEYS") {
            for pair in value.split(',') {
                let (id, secret) = pair.split_once(':').ok_or_else(|| {
                    ConfigError("APP_EMAIL_UNSUBSCRIBE_KEYS requires kid:secret pairs".into())
                })?;
                if id.trim().is_empty()
                    || id != id.trim()
                    || id.len() > 380
                    || !id
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
                    || secret.trim().is_empty()
                    || secret.len() < 32
                    || keys.iter().any(|(existing, _)| existing == id)
                {
                    return Err(ConfigError(
                        "APP_EMAIL_UNSUBSCRIBE_KEYS has an invalid or duplicate key".into(),
                    ));
                }
                keys.push((id.to_owned(), secret.to_owned()));
            }
        }
        if smtp_configured && keys.is_empty() {
            return Err(ConfigError(
                "APP_EMAIL_UNSUBSCRIBE_KEYS is required when SMTP_URL is set".into(),
            ));
        }
        fn number(name: &str, default: u32, min: u32, max: u32) -> Result<u32, ConfigError> {
            match env::var(name) {
                Err(env::VarError::NotPresent) => Ok(default),
                value => value
                    .ok()
                    .and_then(|v| v.parse::<u32>().ok())
                    .filter(|n| (min..=max).contains(n))
                    .ok_or_else(|| ConfigError(format!("{name} must be between {min} and {max}"))),
            }
        }
        Ok(Self {
            unsubscribe_keys: keys,
            hourly_cap: number("APP_EMAIL_HOURLY_CAP", 20, 1, 1000)?,
            digest_hour_utc: number("APP_EMAIL_DIGEST_HOUR_UTC", 8, 0, 23)? as u8,
            delivery_retention_days: number("APP_EMAIL_DELIVERY_RETENTION_DAYS", 90, 1, u32::MAX)?,
            unsubscribe_ttl_days: number("APP_EMAIL_UNSUBSCRIBE_TTL_DAYS", 180, 1, u32::MAX)?,
        })
    }
}

#[derive(Clone, PartialEq)]
pub struct AppConfig {
    pub database_url: String,
    pub redis_url: String,
    pub port: u16,
    pub bind_address: String,
    pub environment: Environment,
    pub cors_allowed_origins: Vec<String>,
    pub log_format: LogFormat,
    pub smtp_url: Option<String>,
    pub smtp_from: Option<String>,
    pub email: EmailConfig,
    pub public_dashboard_url: String,
    pub ai_key_encryption_key: Option<String>,
    pub integration_secrets_key: Option<String>,
    /// The root key of envelope encryption (`APP_SECRETS_ROOT_KEY`). See [`AppConfig::secrets_root_key`].
    pub secrets_root_key: Option<String>,
    /// The root key before a rotation (`APP_SECRETS_ROOT_KEY_PREVIOUS`), kept only to unwrap keys
    /// it still wraps until `server secrets rewrap-keks` has moved them.
    pub secrets_root_key_previous: Option<String>,
    /// Whether every account must use a second factor (`AUTH_MFA_REQUIRED`): sessions without one
    /// are refused (`mfa_enrolment_required`) and sensitive actions need a fresh code
    /// (`mfa_step_up_required`). On by default in production and staging.
    pub auth_mfa_required: bool,
    pub ai_openai_base_url: Option<String>,
    pub ai_anthropic_base_url: Option<String>,
    pub ai_gemini_base_url: Option<String>,
    pub s3: Option<S3Config>,
    pub db_max_connections: u32,
    pub db_acquire_timeout_ms: u64,
    pub ready_probe_timeout_ms: u64,
    pub shutdown_grace_seconds: u64,
    /// When `true`, the interactive API documentation (`/swagger-ui`) and
    /// machine-readable spec (`/api-docs/openapi.json`) are served. In
    /// non-production environments the docs are always served regardless
    /// of this flag; in production the flag must be explicitly set to
    /// `true` to expose them (default `false` per FR-014).
    pub docs_enabled: bool,
    pub rate_limit_enabled: bool,
    pub rate_limit_login_max: u32,
    pub password_reset_limits: PasswordResetLimits,
    pub rate_limit_login_window_secs: u64,
    pub login_lockout: LoginLockoutLimits,
    pub rate_limit_max_override: u32,
    pub rate_limit_fail_mode: String,
    pub security_headers_enabled: bool,
    pub csp_policy: String,
    pub csp_report_only: bool,
    pub hsts_max_age: u64,
    pub otlp_endpoint: Option<String>,
    pub trace_sample_ratio: f64,
    pub sentry_dsn: Option<String>,
    pub release_sha: Option<String>,
    pub trusted_proxy: bool,
    /// Timeouts of outbound clients and process-specific Paddle credentials (MOH-82, MOH-140).
    pub outbound_http: OutboundHttpConfig,
}

impl fmt::Debug for AppConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let smtp_url = self.smtp_url.as_ref().map(|_| "[REDACTED]");
        let ai_key = self.ai_key_encryption_key.as_ref().map(|_| "[REDACTED]");
        let integration_secrets_key = self.integration_secrets_key.as_ref().map(|_| "[REDACTED]");
        let secrets_root_key = self.secrets_root_key.as_ref().map(|_| "[REDACTED]");
        let secrets_root_key_previous = self
            .secrets_root_key_previous
            .as_ref()
            .map(|_| "[REDACTED]");
        f.debug_struct("AppConfig")
            .field("database_url", &"[REDACTED]")
            .field("redis_url", &"[REDACTED]")
            .field("port", &self.port)
            .field("bind_address", &self.bind_address)
            .field("environment", &self.environment)
            .field("cors_allowed_origins", &self.cors_allowed_origins)
            .field("log_format", &self.log_format)
            .field("db_max_connections", &self.db_max_connections)
            .field("db_acquire_timeout_ms", &self.db_acquire_timeout_ms)
            .field("ready_probe_timeout_ms", &self.ready_probe_timeout_ms)
            .field("docs_enabled", &self.docs_enabled)
            .field("smtp_url", &smtp_url)
            .field("smtp_from", &self.smtp_from)
            .field("email", &self.email)
            .field("public_dashboard_url", &self.public_dashboard_url)
            .field("shutdown_grace_seconds", &self.shutdown_grace_seconds)
            .field("ai_key_encryption_key", &ai_key)
            .field("integration_secrets_key", &integration_secrets_key)
            .field("secrets_root_key", &secrets_root_key)
            .field("secrets_root_key_previous", &secrets_root_key_previous)
            .field("auth_mfa_required", &self.auth_mfa_required)
            .field("ai_openai_base_url", &self.ai_openai_base_url)
            .field("ai_anthropic_base_url", &self.ai_anthropic_base_url)
            .field("ai_gemini_base_url", &self.ai_gemini_base_url)
            .field("s3", &self.s3)
            .field("rate_limit_enabled", &self.rate_limit_enabled)
            .field("rate_limit_login_max", &self.rate_limit_login_max)
            .field("password_reset_limits", &self.password_reset_limits)
            .field(
                "rate_limit_login_window_secs",
                &self.rate_limit_login_window_secs,
            )
            .field("login_lockout", &self.login_lockout)
            .field("rate_limit_max_override", &self.rate_limit_max_override)
            .field("rate_limit_fail_mode", &self.rate_limit_fail_mode)
            .field("security_headers_enabled", &self.security_headers_enabled)
            .field("csp_policy", &self.csp_policy)
            .field("csp_report_only", &self.csp_report_only)
            .field("hsts_max_age", &self.hsts_max_age)
            .field("otlp_endpoint", &self.otlp_endpoint)
            .field("trace_sample_ratio", &self.trace_sample_ratio)
            .field("sentry_dsn", &self.sentry_dsn)
            .field("release_sha", &self.release_sha)
            .field("trusted_proxy", &self.trusted_proxy)
            .field("outbound_http", &self.outbound_http)
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct S3Config {
    pub endpoint: String,
    pub region: String,
    pub bucket: String,
    pub access_key_id: String,
    pub secret_access_key: String,
    pub force_path_style: bool,
}

impl std::fmt::Debug for S3Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("S3Config")
            .field("endpoint", &self.endpoint)
            .field("region", &self.region)
            .field("bucket", &self.bucket)
            .field("access_key_id", &"[REDACTED]")
            .field("secret_access_key", &"[REDACTED]")
            .field("force_path_style", &self.force_path_style)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError(String);
impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl Error for ConfigError {}

impl AppConfig {
    /// The base64 root key for envelope encryption: `APP_SECRETS_ROOT_KEY`, or when that is not
    /// set the AI key (`APP_AI_KEY_ENCRYPTION_KEY`), then the integration key. A process that
    /// only holds one of those keys (the `gateway`) must be given the same root explicitly, or it
    /// cannot unwrap the keys the other processes wrote.
    pub fn secrets_root_key(&self) -> Option<&str> {
        self.secrets_root_key
            .as_deref()
            .or(self.ai_key_encryption_key.as_deref())
            .or(self.integration_secrets_key.as_deref())
    }

    /// Parse and validate the full configuration, including the AI key outside tests.
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::from_env_inner(true, PaddleProcessMode::All)
    }

    /// Same as [`AppConfig::from_env`] for a process that serves only the public gateway
    /// (ADR-010). It leaves `ai_key_encryption_key` unset, even if its environment variable is set.
    pub fn from_env_for_gateway() -> Result<Self, ConfigError> {
        Self::from_env_inner(false, PaddleProcessMode::Gateway)
    }

    /// Load config for a split API or worker process, which may use the Paddle API but does not
    /// accept Paddle webhooks.
    pub fn from_env_for_mode(mode: PaddleProcessMode) -> Result<Self, ConfigError> {
        Self::from_env_inner(mode != PaddleProcessMode::Gateway, mode)
    }

    /// Load configuration for maintenance commands that do not call Paddle.
    pub fn from_env_for_maintenance() -> Result<Self, ConfigError> {
        Self::from_env_inner(true, PaddleProcessMode::Maintenance)
    }

    fn from_env_inner(
        dashboard_secrets: bool,
        paddle_mode: PaddleProcessMode,
    ) -> Result<Self, ConfigError> {
        fn required(name: &str) -> Result<String, ConfigError> {
            env::var(name).map_err(|_| {
                ConfigError(format!("required environment variable {name} is missing"))
            })
        }

        let environment: Environment = required("APP_ENVIRONMENT")?.parse()?;
        let port = env::var("PORT")
            .unwrap_or_else(|_| "8080".into())
            .parse()
            .map_err(|_| ConfigError("PORT must be a valid u16".into()))?;

        let bind_address = env::var("BIND_ADDRESS").unwrap_or_else(|_| "0.0.0.0".into());

        let cors_raw = required("CORS_ALLOWED_ORIGINS")?;
        let cors_allowed_origins: Vec<String> = cors_raw
            .split(',')
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
        for origin in &cors_allowed_origins {
            validate_origin(origin)?;
        }
        if cors_allowed_origins.is_empty() && environment == Environment::Production {
            return Err(ConfigError(
                "CORS_ALLOWED_ORIGINS must contain at least one origin in production".into(),
            ));
        }

        let log_format = env::var("LOG_FORMAT")
            .ok()
            .map(|v| v.parse())
            .unwrap_or_else(|| {
                Ok(match environment {
                    Environment::Production | Environment::Staging => LogFormat::Json,
                    _ => LogFormat::Pretty,
                })
            })?;

        let db_max_connections = env::var("DB_MAX_CONNECTIONS")
            .unwrap_or_else(|_| "10".into())
            .parse()
            .map_err(|_| ConfigError("DB_MAX_CONNECTIONS must be a valid u32".into()))?;

        let db_acquire_timeout_ms = env::var("DB_ACQUIRE_TIMEOUT_MS")
            .unwrap_or_else(|_| "3000".into())
            .parse()
            .map_err(|_| ConfigError("DB_ACQUIRE_TIMEOUT_MS must be a valid u64".into()))?;

        let ready_probe_timeout_ms = env::var("READY_PROBE_TIMEOUT_MS")
            .unwrap_or_else(|_| "2000".into())
            .parse()
            .map_err(|_| ConfigError("READY_PROBE_TIMEOUT_MS must be a valid u64".into()))?;

        let mut outbound_http = OutboundHttpConfig::from_env()?;
        let paddle_timeouts = outbound_http.paddle.http_timeouts;
        outbound_http.paddle = PaddleConfig::from_env(paddle_mode, paddle_timeouts)?;

        let shutdown_grace_seconds = env::var("SHUTDOWN_GRACE_SECONDS")
            .unwrap_or_else(|_| "10".into())
            .parse()
            .map_err(|_| ConfigError("SHUTDOWN_GRACE_SECONDS must be a valid u64".into()))?;

        let smtp_url = env::var("SMTP_URL").ok();
        let smtp_from = env::var("SMTP_FROM").ok();
        let email = EmailConfig::from_env(smtp_url.is_some())?;

        let ai_key_encryption_key = if !dashboard_secrets {
            None
        } else {
            match env::var("APP_AI_KEY_ENCRYPTION_KEY") {
                Ok(v) => {
                    use base64::Engine;
                    let decoded = base64::engine::general_purpose::STANDARD
                        .decode(&v)
                        .map_err(|_| {
                            ConfigError("APP_AI_KEY_ENCRYPTION_KEY must be valid base64".into())
                        })?;
                    if decoded.len() != 32 {
                        return Err(ConfigError(
                        "APP_AI_KEY_ENCRYPTION_KEY must be a base64-encoded string of exactly 32 bytes".into(),
                    ));
                    }
                    Some(v)
                }
                Err(_) if environment == Environment::Test => None,
                Err(_) => {
                    return Err(ConfigError(
                        "required environment variable APP_AI_KEY_ENCRYPTION_KEY is missing".into(),
                    ));
                }
            }
        };
        let integration_secrets_key = match env::var("APP_INTEGRATION_SECRETS_KEY") {
            Ok(v) => {
                use base64::Engine;
                let decoded = base64::engine::general_purpose::STANDARD
                    .decode(&v)
                    .map_err(|_| {
                        ConfigError("APP_INTEGRATION_SECRETS_KEY must be valid base64".into())
                    })?;
                if decoded.len() != 32 {
                    return Err(ConfigError(
                        "APP_INTEGRATION_SECRETS_KEY must be a base64-encoded string of exactly 32 bytes".into(),
                    ));
                }
                Some(v)
            }
            Err(_) => None,
        };
        let secrets_root_key = match env::var("APP_SECRETS_ROOT_KEY") {
            Ok(v) => {
                use base64::Engine;
                let decoded = base64::engine::general_purpose::STANDARD
                    .decode(&v)
                    .map_err(|_| ConfigError("APP_SECRETS_ROOT_KEY must be valid base64".into()))?;
                if decoded.len() != 32 {
                    return Err(ConfigError(
                        "APP_SECRETS_ROOT_KEY must be a base64-encoded string of exactly 32 bytes"
                            .into(),
                    ));
                }
                Some(v)
            }
            Err(_) => None,
        };
        let secrets_root_key_previous = match env::var("APP_SECRETS_ROOT_KEY_PREVIOUS") {
            Ok(v) => {
                use base64::Engine;
                let decoded = base64::engine::general_purpose::STANDARD
                    .decode(&v)
                    .map_err(|_| {
                        ConfigError("APP_SECRETS_ROOT_KEY_PREVIOUS must be valid base64".into())
                    })?;
                if decoded.len() != 32 {
                    return Err(ConfigError(
                        "APP_SECRETS_ROOT_KEY_PREVIOUS must be a base64-encoded string of exactly 32 bytes"
                            .into(),
                    ));
                }
                Some(v)
            }
            Err(_) => None,
        };
        let auth_mfa_required = match env::var("AUTH_MFA_REQUIRED") {
            Ok(v) => match v.trim().to_ascii_lowercase().as_str() {
                "true" | "1" => true,
                "false" | "0" => false,
                _ => {
                    return Err(ConfigError(
                        "AUTH_MFA_REQUIRED must be true or false".into(),
                    ))
                }
            },
            // Mandatory where real accounts live; off in development and tests, where sessions
            // come from a script or the dev header.
            Err(_) => matches!(environment, Environment::Production | Environment::Staging),
        };
        let ai_openai_base_url = env::var("APP_AI_OPENAI_BASE_URL").ok();
        let ai_anthropic_base_url = env::var("APP_AI_ANTHROPIC_BASE_URL").ok();
        let ai_gemini_base_url = env::var("APP_AI_GEMINI_BASE_URL").ok();

        let s3_endpoint = env::var("APP_S3_ENDPOINT").ok();
        let s3_region = env::var("APP_S3_REGION").ok();
        let s3_bucket = env::var("APP_S3_BUCKET").ok();
        let s3_access_key_id = env::var("APP_S3_ACCESS_KEY_ID").ok();
        let s3_secret_access_key = env::var("APP_S3_SECRET_ACCESS_KEY").ok();

        let s3 = match (s3_endpoint, s3_region, s3_bucket, s3_access_key_id, s3_secret_access_key) {
            (Some(endpoint), Some(region), Some(bucket), Some(access_key_id), Some(secret_access_key)) => {
                Some(S3Config {
                    endpoint,
                    region,
                    bucket,
                    access_key_id,
                    secret_access_key,
                    force_path_style: env::var("APP_S3_FORCE_PATH_STYLE").map(|v| v == "true").unwrap_or(true),
                })
            }
            (None, None, None, None, None) => None,
            _ => return Err(ConfigError("APP_S3_* configuration is incomplete: set all of APP_S3_ENDPOINT, APP_S3_REGION, APP_S3_BUCKET, APP_S3_ACCESS_KEY_ID, APP_S3_SECRET_ACCESS_KEY, or none".into())),
        };

        let public_dashboard_url =
            env::var("PUBLIC_DASHBOARD_URL").unwrap_or_else(|_| match environment {
                Environment::Production | Environment::Staging => {
                    "https://dashboard.example.com".into()
                }
                Environment::Development | Environment::Test => "http://localhost:4200".into(),
            });
        validate_public_dashboard_url(&public_dashboard_url)?;

        let docs_enabled = env::var("APP_DOCS_ENABLED")
            .ok()
            .map(|v| match v.to_ascii_lowercase().as_str() {
                "1" | "true" | "yes" | "on" => Ok(true),
                "0" | "false" | "no" | "off" => Ok(false),
                other => Err(ConfigError(format!(
                    "APP_DOCS_ENABLED must be a boolean, got '{other}'"
                ))),
            })
            .transpose()?
            .unwrap_or(false);

        let rate_limit_enabled = parse_bool_env("APP_RATE_LIMIT_ENABLED", true)?;
        let rate_limit_login_max = env::var("APP_RATE_LIMIT_LOGIN_MAX")
            .unwrap_or_else(|_| "10".into())
            .parse()
            .map_err(|_| ConfigError("APP_RATE_LIMIT_LOGIN_MAX must be a valid u32".into()))?;
        let rate_limit_login_window_secs = env::var("APP_RATE_LIMIT_LOGIN_WINDOW_SECS")
            .unwrap_or_else(|_| "60".into())
            .parse()
            .map_err(|_| {
                ConfigError("APP_RATE_LIMIT_LOGIN_WINDOW_SECS must be a valid u64".into())
            })?;
        let rate_limit_max_override = env::var("APP_RATE_LIMIT_MAX_OVERRIDE")
            .unwrap_or_else(|_| "10000".into())
            .parse()
            .map_err(|_| ConfigError("APP_RATE_LIMIT_MAX_OVERRIDE must be a valid u32".into()))?;
        let rate_limit_fail_mode =
            env::var("APP_RATE_LIMIT_FAIL_MODE").unwrap_or_else(|_| "auth_closed".into());
        let security_headers_enabled = parse_bool_env("APP_SECURITY_HEADERS_ENABLED", true)?;
        let csp_policy = env::var("APP_CSP_POLICY").unwrap_or_else(|_| DEFAULT_CSP_POLICY.into());
        // Enforced by default (MOH-38). `APP_CSP_REPORT_ONLY=true` is for trialling a stricter
        // candidate policy: the same value is then sent as `Content-Security-Policy-Report-Only`.
        let csp_report_only = parse_bool_env("APP_CSP_REPORT_ONLY", false)?;
        let hsts_max_age = env::var("APP_HSTS_MAX_AGE")
            .unwrap_or_else(|_| "31536000".into())
            .parse()
            .map_err(|_| ConfigError("APP_HSTS_MAX_AGE must be a valid u64".into()))?;
        let otlp_endpoint = env::var("APP_OTLP_ENDPOINT").ok();
        let trace_sample_ratio = env::var("APP_TRACE_SAMPLE_RATIO")
            .unwrap_or_else(|_| "1.0".into())
            .parse()
            .map_err(|_| ConfigError("APP_TRACE_SAMPLE_RATIO must be a valid f64".into()))?;
        let sentry_dsn = env::var("APP_SENTRY_DSN").ok();
        let release_sha = env::var("APP_RELEASE_SHA").ok();
        let trusted_proxy = parse_bool_env("APP_TRUSTED_PROXY", false)?;

        Ok(Self {
            database_url: required("DATABASE_URL")?,
            redis_url: required("REDIS_URL")?,
            smtp_url,
            smtp_from,
            email,
            public_dashboard_url,
            ai_key_encryption_key,
            integration_secrets_key,
            secrets_root_key,
            secrets_root_key_previous,
            auth_mfa_required,
            ai_openai_base_url,
            ai_anthropic_base_url,
            ai_gemini_base_url,
            s3,
            port,
            bind_address,
            environment,
            cors_allowed_origins,
            log_format,
            db_max_connections,
            db_acquire_timeout_ms,
            ready_probe_timeout_ms,
            shutdown_grace_seconds,
            docs_enabled,
            rate_limit_enabled,
            rate_limit_login_max,
            password_reset_limits: PasswordResetLimits::from_env()?,
            rate_limit_login_window_secs,
            login_lockout: LoginLockoutLimits::from_env()?,
            rate_limit_max_override,
            rate_limit_fail_mode,
            security_headers_enabled,
            csp_policy,
            csp_report_only,
            hsts_max_age,
            otlp_endpoint,
            trace_sample_ratio,
            sentry_dsn,
            release_sha,
            trusted_proxy,
            outbound_http,
        })
    }
}

fn parse_bool_env(key: &str, default: bool) -> Result<bool, ConfigError> {
    Ok(env::var(key)
        .ok()
        .map(|v| match v.to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => Ok(true),
            "0" | "false" | "no" | "off" => Ok(false),
            other => Err(ConfigError(format!(
                "{key} must be a boolean, got '{other}'"
            ))),
        })
        .transpose()?
        .unwrap_or(default))
}

fn validate_public_dashboard_url(url: &str) -> Result<(), ConfigError> {
    let parsed = Url::parse(url)
        .map_err(|e| ConfigError(format!("PUBLIC_DASHBOARD_URL must be a valid URL: {e}")))?;

    match parsed.scheme() {
        "http" | "https" => Ok(()),
        other => Err(ConfigError(format!(
            "PUBLIC_DASHBOARD_URL must use http or https, got {other}"
        ))),
    }
}

#[derive(Clone, Copy)]
pub struct SseRevalidation(pub std::time::Duration);

impl Default for SseRevalidation {
    fn default() -> Self {
        Self(std::time::Duration::from_secs(15))
    }
}

impl SseRevalidation {
    pub fn from_env() -> Result<Self, ConfigError> {
        match std::env::var("SSE_REVALIDATE_SECS") {
            Err(std::env::VarError::NotPresent) => Ok(Self::default()),
            Ok(value) => Self::parse(&value),
            Err(error) => Err(ConfigError(format!("SSE_REVALIDATE_SECS: {error}"))),
        }
    }

    fn parse(value: &str) -> Result<Self, ConfigError> {
        value
            .parse::<u64>()
            .ok()
            .filter(|secs| (5..=300).contains(secs))
            .map(|secs| Self(std::time::Duration::from_secs(secs)))
            .ok_or_else(|| {
                ConfigError("SSE_REVALIDATE_SECS must be an integer from 5 to 300".into())
            })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn sse_revalidation_validates_seconds() {
        use super::SseRevalidation;
        assert_eq!(SseRevalidation::default().0.as_secs(), 15);
        for (value, expected) in [("5", 5), ("15", 15), ("300", 300)] {
            assert_eq!(SseRevalidation::parse(value).unwrap().0.as_secs(), expected);
        }
        for invalid in ["", "4", "301", "5.5", "-1"] {
            assert!(SseRevalidation::parse(invalid).is_err());
        }
    }

    #[test]
    #[serial_test::serial]
    fn paddle_credentials_are_loaded_only_for_the_process_mode_that_needs_them() {
        let _g = EnvGuard::setup(&[]);
        let load = |mode| PaddleConfig::from_env(mode, PaddleConfig::default().http_timeouts);

        // The API and worker can be installed with billing disabled, but the two settings that
        // enable provider calls must always be present together.
        let api_unconfigured = load(PaddleProcessMode::Api).unwrap();
        assert!(api_unconfigured.api_key.is_none());
        assert!(api_unconfigured.checkout_base_url.is_none());
        env::set_var("APP_PADDLE_API_KEY", "fake-api-key");
        assert!(load(PaddleProcessMode::Api).is_err());
        env::set_var("APP_CHECKOUT_BASE_URL", "https://checkout.example.test");
        let api = load(PaddleProcessMode::Api).unwrap();
        assert_eq!(api.api_key.as_deref(), Some("fake-api-key"));
        assert_eq!(
            api.checkout_base_url.as_deref(),
            Some("https://checkout.example.test")
        );
        assert!(api.webhook_secret.is_none());
        assert!(load(PaddleProcessMode::Worker).is_ok());

        // A gateway reads only the webhook secret and never retains the API key or checkout URL.
        env::set_var("APP_PADDLE_WEBHOOK_SECRET", "fake-webhook-secret");
        let gateway = load(PaddleProcessMode::Gateway).unwrap();
        assert!(gateway.api_key.is_none());
        assert!(gateway.checkout_base_url.is_none());
        assert_eq!(
            gateway.webhook_secret.as_deref(),
            Some("fake-webhook-secret")
        );

        // The combined process must have all three settings or none.
        env::remove_var("APP_PADDLE_API_KEY");
        env::remove_var("APP_CHECKOUT_BASE_URL");
        env::remove_var("APP_PADDLE_WEBHOOK_SECRET");
        assert!(load(PaddleProcessMode::All).is_ok());
        env::set_var("APP_PADDLE_API_KEY", "fake-api-key");
        assert!(load(PaddleProcessMode::All).is_err());
        env::set_var("APP_CHECKOUT_BASE_URL", "https://checkout.example.test");
        assert!(load(PaddleProcessMode::All).is_err());
        env::set_var("APP_PADDLE_WEBHOOK_SECRET", "fake-webhook-secret");
        assert!(load(PaddleProcessMode::All).is_ok());
    }

    #[test]
    #[serial_test::serial]
    fn maintenance_config_ignores_partial_paddle_settings() {
        let _g = EnvGuard::setup(&[
            ("DATABASE_URL", "postgres://localhost:5432/test"),
            ("REDIS_URL", "redis://localhost:6379"),
            ("APP_ENVIRONMENT", "production"),
            ("CORS_ALLOWED_ORIGINS", "https://dashboard.example.test"),
            (
                "APP_AI_KEY_ENCRYPTION_KEY",
                "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=",
            ),
            ("APP_PADDLE_API_KEY", "fake-api-key"),
            ("APP_CHECKOUT_BASE_URL", "https://checkout.example.test"),
        ]);

        let config = AppConfig::from_env_for_maintenance().unwrap();
        assert!(config.outbound_http.paddle.api_key.is_none());
        assert!(config.outbound_http.paddle.webhook_secret.is_none());
        assert!(config.outbound_http.paddle.checkout_base_url.is_none());
    }

    #[test]
    #[serial_test::serial]
    fn paddle_configuration_rejects_invalid_origins_and_redacts_secrets() {
        let _g = EnvGuard::setup(&[
            ("APP_PADDLE_API_KEY", "fake-api-key"),
            ("APP_PADDLE_WEBHOOK_SECRET", "fake-webhook-secret"),
            (
                "APP_CHECKOUT_BASE_URL",
                "https://checkout.example.test/path",
            ),
        ]);
        let load = |mode| PaddleConfig::from_env(mode, PaddleConfig::default().http_timeouts);
        assert!(load(PaddleProcessMode::All).is_err());
        env::set_var("APP_CHECKOUT_BASE_URL", "https://checkout.example.test");
        let config = load(PaddleProcessMode::All).unwrap();
        let debug = format!("{config:?}");
        assert!(!debug.contains("fake-api-key"));
        assert!(!debug.contains("fake-webhook-secret"));
        assert!(debug.contains("[REDACTED]"));
    }

    use super::*;

    struct EnvGuard;
    impl EnvGuard {
        fn setup(vars: &[(&str, &str)]) -> Self {
            // Start from a clean slate: the process may inherit any of these
            // (e.g. CI sets variables for the whole job).
            for key in &[
                "DATABASE_URL",
                "REDIS_URL",
                "APP_ENVIRONMENT",
                "PORT",
                "BIND_ADDRESS",
                "CORS_ALLOWED_ORIGINS",
                "LOG_FORMAT",
                "AUTH_JWT_SECRET",
                "AUTH_SESSION_TTL_SECONDS",
                "DB_MAX_CONNECTIONS",
                "DB_ACQUIRE_TIMEOUT_MS",
                "READY_PROBE_TIMEOUT_MS",
                "SHUTDOWN_GRACE_SECONDS",
                "APP_DOCS_ENABLED",
                "APP_EMAIL_UNSUBSCRIBE_KEYS",
                "APP_EMAIL_HOURLY_CAP",
                "APP_EMAIL_DIGEST_HOUR_UTC",
                "APP_EMAIL_DELIVERY_RETENTION_DAYS",
                "APP_EMAIL_UNSUBSCRIBE_TTL_DAYS",
                "SMTP_URL",
                "SMTP_FROM",
                "PUBLIC_DASHBOARD_URL",
                "APP_AI_KEY_ENCRYPTION_KEY",
                "APP_INTEGRATION_SECRETS_KEY",
                "APP_AI_OPENAI_BASE_URL",
                "APP_AI_ANTHROPIC_BASE_URL",
                "APP_AI_GEMINI_BASE_URL",
                "APP_S3_ENDPOINT",
                "APP_S3_REGION",
                "APP_S3_BUCKET",
                "APP_S3_ACCESS_KEY_ID",
                "APP_S3_SECRET_ACCESS_KEY",
                "APP_S3_FORCE_PATH_STYLE",
                "APP_RATE_LIMIT_ENABLED",
                "APP_RATE_LIMIT_LOGIN_MAX",
                "APP_RATE_LIMIT_PASSWORD_RESET_FORGOT_EMAIL_MAX",
                "APP_RATE_LIMIT_PASSWORD_RESET_FORGOT_IP_MAX",
                "APP_RATE_LIMIT_PASSWORD_RESET_IP_MAX",
                "APP_RATE_LIMIT_PASSWORD_RESET_WINDOW_SECS",
                "LOGIN_LOCKOUT_THRESHOLD",
                "LOGIN_LOCKOUT_BASE_SECS",
                "LOGIN_LOCKOUT_MAX_SECS",
                "LOGIN_LOCKOUT_RESET_AFTER_SECS",
                "APP_RATE_LIMIT_LOGIN_WINDOW_SECS",
                "APP_RATE_LIMIT_MAX_OVERRIDE",
                "APP_RATE_LIMIT_FAIL_MODE",
                "APP_SECURITY_HEADERS_ENABLED",
                "APP_CSP_POLICY",
                "APP_CSP_REPORT_ONLY",
                "APP_HSTS_MAX_AGE",
                "APP_OTLP_ENDPOINT",
                "APP_TRACE_SAMPLE_RATIO",
                "APP_SENTRY_DSN",
                "APP_RELEASE_SHA",
                "APP_TRUSTED_PROXY",
                "APP_HTTP_WHATSAPP_CONNECT_TIMEOUT_MS",
                "APP_HTTP_WHATSAPP_REQUEST_TIMEOUT_MS",
                "APP_HTTP_AI_CONNECT_TIMEOUT_MS",
                "APP_HTTP_AI_REQUEST_TIMEOUT_MS",
                "APP_HTTP_TOOLS_CONNECT_TIMEOUT_MS",
                "APP_HTTP_TOOLS_REQUEST_TIMEOUT_MS",
                "APP_HTTP_STORAGE_CONNECT_TIMEOUT_MS",
                "APP_HTTP_STORAGE_REQUEST_TIMEOUT_MS",
                "APP_HTTP_PADDLE_CONNECT_TIMEOUT_MS",
                "APP_HTTP_PADDLE_REQUEST_TIMEOUT_MS",
                "APP_PADDLE_API_KEY",
                "APP_PADDLE_WEBHOOK_SECRET",
                "APP_PADDLE_API_BASE_URL",
                "APP_PADDLE_WEBHOOK_TOLERANCE_SECS",
                "APP_CHECKOUT_BASE_URL",
            ] {
                env::remove_var(key);
            }
            for (k, v) in vars {
                env::set_var(k, v);
            }
            Self
        }
    }
    impl Drop for EnvGuard {
        fn drop(&mut self) {
            for key in &[
                "DATABASE_URL",
                "REDIS_URL",
                "APP_ENVIRONMENT",
                "PORT",
                "BIND_ADDRESS",
                "CORS_ALLOWED_ORIGINS",
                "LOG_FORMAT",
                "AUTH_JWT_SECRET",
                "AUTH_SESSION_TTL_SECONDS",
                "DB_MAX_CONNECTIONS",
                "DB_ACQUIRE_TIMEOUT_MS",
                "READY_PROBE_TIMEOUT_MS",
                "SHUTDOWN_GRACE_SECONDS",
                "APP_DOCS_ENABLED",
                "APP_EMAIL_UNSUBSCRIBE_KEYS",
                "APP_EMAIL_HOURLY_CAP",
                "APP_EMAIL_DIGEST_HOUR_UTC",
                "APP_EMAIL_DELIVERY_RETENTION_DAYS",
                "APP_EMAIL_UNSUBSCRIBE_TTL_DAYS",
                "SMTP_URL",
                "SMTP_FROM",
                "PUBLIC_DASHBOARD_URL",
                "APP_AI_KEY_ENCRYPTION_KEY",
                "APP_INTEGRATION_SECRETS_KEY",
                "APP_AI_OPENAI_BASE_URL",
                "APP_AI_ANTHROPIC_BASE_URL",
                "APP_AI_GEMINI_BASE_URL",
                "APP_S3_ENDPOINT",
                "APP_S3_REGION",
                "APP_S3_BUCKET",
                "APP_S3_ACCESS_KEY_ID",
                "APP_S3_SECRET_ACCESS_KEY",
                "APP_S3_FORCE_PATH_STYLE",
                "APP_RATE_LIMIT_ENABLED",
                "APP_RATE_LIMIT_LOGIN_MAX",
                "APP_RATE_LIMIT_PASSWORD_RESET_FORGOT_EMAIL_MAX",
                "APP_RATE_LIMIT_PASSWORD_RESET_FORGOT_IP_MAX",
                "APP_RATE_LIMIT_PASSWORD_RESET_IP_MAX",
                "APP_RATE_LIMIT_PASSWORD_RESET_WINDOW_SECS",
                "LOGIN_LOCKOUT_THRESHOLD",
                "LOGIN_LOCKOUT_BASE_SECS",
                "LOGIN_LOCKOUT_MAX_SECS",
                "LOGIN_LOCKOUT_RESET_AFTER_SECS",
                "APP_RATE_LIMIT_LOGIN_WINDOW_SECS",
                "APP_RATE_LIMIT_MAX_OVERRIDE",
                "APP_RATE_LIMIT_FAIL_MODE",
                "APP_SECURITY_HEADERS_ENABLED",
                "APP_CSP_POLICY",
                "APP_CSP_REPORT_ONLY",
                "APP_HSTS_MAX_AGE",
                "APP_OTLP_ENDPOINT",
                "APP_TRACE_SAMPLE_RATIO",
                "APP_SENTRY_DSN",
                "APP_RELEASE_SHA",
                "APP_TRUSTED_PROXY",
                "APP_HTTP_WHATSAPP_CONNECT_TIMEOUT_MS",
                "APP_HTTP_WHATSAPP_REQUEST_TIMEOUT_MS",
                "APP_HTTP_AI_CONNECT_TIMEOUT_MS",
                "APP_HTTP_AI_REQUEST_TIMEOUT_MS",
                "APP_HTTP_TOOLS_CONNECT_TIMEOUT_MS",
                "APP_HTTP_TOOLS_REQUEST_TIMEOUT_MS",
                "APP_HTTP_STORAGE_CONNECT_TIMEOUT_MS",
                "APP_HTTP_STORAGE_REQUEST_TIMEOUT_MS",
                "APP_HTTP_PADDLE_CONNECT_TIMEOUT_MS",
                "APP_HTTP_PADDLE_REQUEST_TIMEOUT_MS",
                "APP_PADDLE_API_KEY",
                "APP_PADDLE_WEBHOOK_SECRET",
                "APP_PADDLE_API_BASE_URL",
                "APP_PADDLE_WEBHOOK_TOLERANCE_SECS",
                "APP_CHECKOUT_BASE_URL",
            ] {
                env::remove_var(key);
            }
        }
    }

    #[test]
    #[serial_test::serial]
    fn missing_required_var_returns_error() {
        let _g = EnvGuard::setup(&[("DATABASE_URL", "postgres://localhost:5432/test")]);
        let err = AppConfig::from_env().unwrap_err();
        assert!(
            err.0.contains("REDIS_URL") || err.0.contains("APP_ENVIRONMENT"),
            "Expected error naming a missing variable, got: {err}"
        );
    }

    #[test]
    #[serial_test::serial]
    fn login_lockout_limits_use_the_documented_defaults_and_accept_valid_overrides() {
        let _g = EnvGuard::setup(&[]);
        assert_eq!(
            LoginLockoutLimits::from_env().unwrap(),
            LoginLockoutLimits::default()
        );

        env::set_var("LOGIN_LOCKOUT_THRESHOLD", "7");
        env::set_var("LOGIN_LOCKOUT_BASE_SECS", "30");
        env::set_var("LOGIN_LOCKOUT_MAX_SECS", "600");
        env::set_var("LOGIN_LOCKOUT_RESET_AFTER_SECS", "3600");
        assert_eq!(
            LoginLockoutLimits::from_env().unwrap(),
            LoginLockoutLimits {
                threshold: 7,
                base_secs: 30,
                max_secs: 600,
                reset_after_secs: 3600,
            }
        );
    }

    #[test]
    #[serial_test::serial]
    fn login_lockout_limits_reject_invalid_values() {
        let _g = EnvGuard::setup(&[]);
        for (key, value) in [
            ("LOGIN_LOCKOUT_THRESHOLD", "2"),
            ("LOGIN_LOCKOUT_THRESHOLD", "nope"),
            ("LOGIN_LOCKOUT_BASE_SECS", "0"),
            ("LOGIN_LOCKOUT_MAX_SECS", "0"),
            ("LOGIN_LOCKOUT_RESET_AFTER_SECS", "0"),
            ("LOGIN_LOCKOUT_MAX_SECS", "59"),
        ] {
            env::set_var(key, value);
            assert!(
                LoginLockoutLimits::from_env().is_err(),
                "{key}={value} should be rejected"
            );
            env::remove_var(key);
        }
        env::set_var("LOGIN_LOCKOUT_BASE_SECS", "60");
        env::set_var("LOGIN_LOCKOUT_MAX_SECS", "59");
        assert!(LoginLockoutLimits::from_env().is_err());
    }

    #[test]
    #[serial_test::serial]
    fn invalid_port_returns_error() {
        let _g = EnvGuard::setup(&[
            ("DATABASE_URL", "postgres://localhost:5432/test"),
            ("REDIS_URL", "redis://localhost:6379"),
            ("APP_ENVIRONMENT", "development"),
            ("CORS_ALLOWED_ORIGINS", "http://localhost:4200"),
            ("PORT", "not_a_port"),
            (
                "APP_AI_KEY_ENCRYPTION_KEY",
                "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=",
            ),
        ]);
        let err = AppConfig::from_env().unwrap_err();
        assert!(err.0.contains("PORT"));
    }

    #[test]
    #[serial_test::serial]
    fn invalid_environment_returns_error() {
        let _g = EnvGuard::setup(&[
            ("DATABASE_URL", "postgres://localhost:5432/test"),
            ("REDIS_URL", "redis://localhost:6379"),
            ("APP_ENVIRONMENT", "invalid"),
            ("CORS_ALLOWED_ORIGINS", "http://localhost:4200"),
        ]);
        let err = AppConfig::from_env().unwrap_err();
        assert!(err.0.contains("APP_ENVIRONMENT"));
    }

    #[test]
    #[serial_test::serial]
    fn invalid_cors_origin_returns_error() {
        let _g = EnvGuard::setup(&[
            ("DATABASE_URL", "postgres://localhost:5432/test"),
            ("REDIS_URL", "redis://localhost:6379"),
            ("APP_ENVIRONMENT", "development"),
            ("CORS_ALLOWED_ORIGINS", "not-a-url"),
            (
                "APP_AI_KEY_ENCRYPTION_KEY",
                "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=",
            ),
        ]);
        let err = AppConfig::from_env().unwrap_err();
        assert!(err.0.contains("CORS"));
    }

    #[test]
    #[serial_test::serial]
    fn defaults_applied_for_optional_vars() {
        let _g = EnvGuard::setup(&[
            ("DATABASE_URL", "postgres://localhost:5432/test"),
            ("REDIS_URL", "redis://localhost:6379"),
            ("APP_ENVIRONMENT", "development"),
            ("CORS_ALLOWED_ORIGINS", "http://localhost:4200"),
            (
                "APP_AI_KEY_ENCRYPTION_KEY",
                "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=",
            ),
        ]);
        let config = AppConfig::from_env().unwrap();
        assert_eq!(config.port, 8080);
        assert_eq!(config.db_max_connections, 10);
        assert_eq!(config.db_acquire_timeout_ms, 3000);
        assert_eq!(config.ready_probe_timeout_ms, 2000);
        assert_eq!(config.shutdown_grace_seconds, 10);
        assert_eq!(config.log_format, LogFormat::Pretty);
        assert_eq!(config.ai_openai_base_url, None);
        assert_eq!(config.ai_anthropic_base_url, None);
        assert_eq!(config.ai_gemini_base_url, None);
        assert!(config.rate_limit_enabled);
        assert_eq!(config.rate_limit_login_max, 10);
        assert_eq!(config.rate_limit_login_window_secs, 60);
        assert_eq!(config.rate_limit_max_override, 10000);
        assert_eq!(config.rate_limit_fail_mode, "auth_closed");
        assert!(config.security_headers_enabled);
        assert_eq!(config.csp_policy, DEFAULT_CSP_POLICY);
        assert!(
            !config.csp_report_only,
            "the CSP is enforced unless APP_CSP_REPORT_ONLY says otherwise"
        );
        assert_eq!(config.hsts_max_age, 31536000);
        assert_eq!(config.otlp_endpoint, None);
        assert!((config.trace_sample_ratio - 1.0).abs() < f64::EPSILON);
        assert_eq!(config.sentry_dsn, None);
        assert_eq!(config.release_sha, None);
        assert!(!config.trusted_proxy);
    }

    #[test]
    #[serial_test::serial]
    fn production_requires_non_empty_cors() {
        let _g = EnvGuard::setup(&[
            ("DATABASE_URL", "postgres://localhost:5432/test"),
            ("REDIS_URL", "redis://localhost:6379"),
            ("APP_ENVIRONMENT", "production"),
            ("CORS_ALLOWED_ORIGINS", ""),
            (
                "APP_AI_KEY_ENCRYPTION_KEY",
                "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=",
            ),
        ]);
        let err = AppConfig::from_env().unwrap_err();
        assert!(err.0.contains("CORS_ALLOWED_ORIGINS") || err.0.contains("origin"));
    }

    #[test]
    #[serial_test::serial]
    fn debug_redacts_secrets() {
        let _g = EnvGuard::setup(&[
            ("DATABASE_URL", "postgres://user:pass@localhost:5432/db"),
            ("REDIS_URL", "redis://user:pass@localhost:6379"),
            ("APP_ENVIRONMENT", "development"),
            ("CORS_ALLOWED_ORIGINS", "http://localhost:4200"),
            ("SMTP_URL", "smtp://user:pass@smtp.example.com:587"),
            (
                "APP_EMAIL_UNSUBSCRIBE_KEYS",
                "dev:abcdefghijklmnopqrstuvwxyz012345",
            ),
            ("SMTP_FROM", "alerts@example.com"),
            (
                "APP_AI_KEY_ENCRYPTION_KEY",
                "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=",
            ),
        ]);
        let config = AppConfig::from_env().unwrap();
        let debug_str = format!("{config:?}");
        assert!(
            !debug_str.contains("user:pass"),
            "Debug output leaked secrets: {debug_str}"
        );
        assert!(
            debug_str.contains("[REDACTED]"),
            "Debug output should contain [REDACTED]: {debug_str}"
        );
        assert!(
            !debug_str.contains("0123456789abcdef0123456789abcdef"),
            "Debug output leaked JWT secret: {debug_str}"
        );
        assert!(
            !debug_str.contains("smtp://user:pass@smtp.example.com:587"),
            "Debug output leaked SMTP credentials: {debug_str}"
        );
        assert!(
            debug_str.contains("[REDACTED]"),
            "Debug output should contain a redacted SMTP URL: {debug_str}"
        );
    }

    #[test]
    #[serial_test::serial]
    fn invalid_public_dashboard_url_returns_error() {
        let _g = EnvGuard::setup(&[
            ("DATABASE_URL", "postgres://localhost:5432/test"),
            ("REDIS_URL", "redis://localhost:6379"),
            ("APP_ENVIRONMENT", "development"),
            ("CORS_ALLOWED_ORIGINS", "http://localhost:4200"),
            ("PUBLIC_DASHBOARD_URL", "ftp://example.com"),
            (
                "APP_AI_KEY_ENCRYPTION_KEY",
                "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=",
            ),
        ]);
        let err = AppConfig::from_env().unwrap_err();
        assert!(err.0.contains("PUBLIC_DASHBOARD_URL"));
        assert!(err.0.contains("http or https"));
    }

    #[test]
    #[serial_test::serial]
    fn retired_auth_settings_are_ignored() {
        let _g = EnvGuard::setup(&[
            ("DATABASE_URL", "postgres://localhost:5432/test"),
            ("REDIS_URL", "redis://localhost:6379"),
            ("APP_ENVIRONMENT", "development"),
            ("CORS_ALLOWED_ORIGINS", "http://localhost:4200"),
            ("AUTH_JWT_SECRET", "obsolete"),
            ("AUTH_SESSION_TTL_SECONDS", "obsolete"),
            (
                "APP_AI_KEY_ENCRYPTION_KEY",
                "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=",
            ),
        ]);
        AppConfig::from_env().expect("retired settings are ignored");
    }

    #[test]
    #[serial_test::serial]
    fn ai_key_encryption_key_rejects_non_32_byte_base64() {
        let _g = EnvGuard::setup(&[
            ("DATABASE_URL", "postgres://localhost:5432/test"),
            ("REDIS_URL", "redis://localhost:6379"),
            ("APP_ENVIRONMENT", "development"),
            ("CORS_ALLOWED_ORIGINS", "http://localhost:4200"),
            ("APP_AI_KEY_ENCRYPTION_KEY", "dG9vX3Nob3J0"), // base64 of "too_short" (9 bytes)
        ]);
        let err = AppConfig::from_env().unwrap_err();
        assert!(
            err.0.contains("32 bytes"),
            "Expected 32-byte validation error, got: {err}"
        );
    }

    #[test]
    #[serial_test::serial]
    fn docs_enabled_defaults_to_false() {
        let _g = EnvGuard::setup(&[
            ("DATABASE_URL", "postgres://localhost:5432/test"),
            ("REDIS_URL", "redis://localhost:6379"),
            ("APP_ENVIRONMENT", "production"),
            ("CORS_ALLOWED_ORIGINS", "https://app.example.com"),
            (
                "APP_AI_KEY_ENCRYPTION_KEY",
                "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=",
            ),
        ]);
        let config = AppConfig::from_env().unwrap();
        assert!(
            !config.docs_enabled,
            "docs_enabled should default to false when APP_DOCS_ENABLED is unset"
        );
    }

    #[test]
    #[serial_test::serial]
    fn docs_enabled_can_be_opted_in() {
        let _g = EnvGuard::setup(&[
            ("DATABASE_URL", "postgres://localhost:5432/test"),
            ("REDIS_URL", "redis://localhost:6379"),
            ("APP_ENVIRONMENT", "production"),
            ("CORS_ALLOWED_ORIGINS", "https://app.example.com"),
            ("APP_DOCS_ENABLED", "true"),
            (
                "APP_AI_KEY_ENCRYPTION_KEY",
                "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=",
            ),
        ]);
        let config = AppConfig::from_env().unwrap();
        assert!(config.docs_enabled);

        for value in ["false", "0", "no", "off", "FALSE", "No"] {
            env::set_var("APP_DOCS_ENABLED", value);
            let config = AppConfig::from_env().unwrap();
            assert!(
                !config.docs_enabled,
                "value '{value}' should parse to docs_enabled = false"
            );
        }
    }

    #[test]
    #[serial_test::serial]
    fn docs_enabled_rejects_non_boolean_values() {
        let _g = EnvGuard::setup(&[
            ("DATABASE_URL", "postgres://localhost:5432/test"),
            ("REDIS_URL", "redis://localhost:6379"),
            ("APP_ENVIRONMENT", "production"),
            ("CORS_ALLOWED_ORIGINS", "https://app.example.com"),
            ("APP_DOCS_ENABLED", "maybe"),
            (
                "APP_AI_KEY_ENCRYPTION_KEY",
                "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=",
            ),
        ]);
        let err = AppConfig::from_env().unwrap_err();
        assert!(err.0.contains("APP_DOCS_ENABLED"));
        assert!(err.0.contains("boolean"));
    }

    #[test]
    #[serial_test::serial]
    fn s3_all_unset_returns_none() {
        let _g = EnvGuard::setup(&[
            ("DATABASE_URL", "postgres://localhost:5432/test"),
            ("REDIS_URL", "redis://localhost:6379"),
            ("APP_ENVIRONMENT", "development"),
            ("CORS_ALLOWED_ORIGINS", "http://localhost:4200"),
            (
                "APP_AI_KEY_ENCRYPTION_KEY",
                "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=",
            ),
        ]);
        let config = AppConfig::from_env().unwrap();
        assert_eq!(config.s3, None);
    }

    #[test]
    #[serial_test::serial]
    fn s3_all_set_returns_populated_config() {
        let _g = EnvGuard::setup(&[
            ("DATABASE_URL", "postgres://localhost:5432/test"),
            ("REDIS_URL", "redis://localhost:6379"),
            ("APP_ENVIRONMENT", "development"),
            ("CORS_ALLOWED_ORIGINS", "http://localhost:4200"),
            (
                "APP_AI_KEY_ENCRYPTION_KEY",
                "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=",
            ),
            ("APP_S3_ENDPOINT", "https://s3.example.com"),
            ("APP_S3_REGION", "us-east-1"),
            ("APP_S3_BUCKET", "my-bucket"),
            ("APP_S3_ACCESS_KEY_ID", "AKID123"),
            ("APP_S3_SECRET_ACCESS_KEY", "secret123"),
        ]);
        let config = AppConfig::from_env().unwrap();
        let s3 = config.s3.expect("s3 should be Some");
        assert_eq!(s3.endpoint, "https://s3.example.com");
        assert_eq!(s3.region, "us-east-1");
        assert_eq!(s3.bucket, "my-bucket");
        assert_eq!(s3.access_key_id, "AKID123");
        assert_eq!(s3.secret_access_key, "secret123");
        assert!(s3.force_path_style);
    }

    #[test]
    #[serial_test::serial]
    fn s3_partial_set_returns_error() {
        let _g = EnvGuard::setup(&[
            ("DATABASE_URL", "postgres://localhost:5432/test"),
            ("REDIS_URL", "redis://localhost:6379"),
            ("APP_ENVIRONMENT", "development"),
            ("CORS_ALLOWED_ORIGINS", "http://localhost:4200"),
            (
                "APP_AI_KEY_ENCRYPTION_KEY",
                "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=",
            ),
            ("APP_S3_ENDPOINT", "https://s3.example.com"),
            ("APP_S3_REGION", "us-east-1"),
            // deliberately missing APP_S3_BUCKET, APP_S3_ACCESS_KEY_ID, APP_S3_SECRET_ACCESS_KEY
        ]);
        let err = AppConfig::from_env().unwrap_err();
        assert!(
            err.0.contains("APP_S3_*"),
            "Expected S3 partial error, got: {err}"
        );
    }

    #[test]
    #[serial_test::serial]
    fn s3_debug_redacts_secrets() {
        let _g = EnvGuard::setup(&[
            ("DATABASE_URL", "postgres://localhost:5432/test"),
            ("REDIS_URL", "redis://localhost:6379"),
            ("APP_ENVIRONMENT", "development"),
            ("CORS_ALLOWED_ORIGINS", "http://localhost:4200"),
            (
                "APP_AI_KEY_ENCRYPTION_KEY",
                "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=",
            ),
            ("APP_S3_ENDPOINT", "https://s3.example.com"),
            ("APP_S3_REGION", "us-east-1"),
            ("APP_S3_BUCKET", "my-bucket"),
            ("APP_S3_ACCESS_KEY_ID", "AKID123"),
            ("APP_S3_SECRET_ACCESS_KEY", "secret123"),
        ]);
        let config = AppConfig::from_env().unwrap();
        let debug_str = format!("{config:?}");
        assert!(
            !debug_str.contains("AKID123"),
            "Debug output leaked s3 access_key_id: {debug_str}"
        );
        assert!(
            !debug_str.contains("secret123"),
            "Debug output leaked s3 secret_access_key: {debug_str}"
        );
    }
    #[test]
    #[serial_test::serial]
    fn gateway_config_needs_no_dashboard_secrets() {
        let _g = EnvGuard::setup(&[
            ("DATABASE_URL", "postgres://localhost:5432/test"),
            ("REDIS_URL", "redis://localhost:6379"),
            ("APP_ENVIRONMENT", "production"),
            ("CORS_ALLOWED_ORIGINS", "http://localhost:4200"),
        ]);
        assert!(
            AppConfig::from_env().is_err(),
            "the full config still requires the dashboard secrets"
        );
        let config = AppConfig::from_env_for_gateway().expect("gateway config");
        assert!(config.ai_key_encryption_key.is_none());
    }

    #[test]
    #[serial_test::serial]
    fn gateway_config_ignores_dashboard_secrets_that_are_set() {
        let _g = EnvGuard::setup(&[
            ("DATABASE_URL", "postgres://localhost:5432/test"),
            ("REDIS_URL", "redis://localhost:6379"),
            ("APP_ENVIRONMENT", "production"),
            ("CORS_ALLOWED_ORIGINS", "http://localhost:4200"),
            (
                "APP_AI_KEY_ENCRYPTION_KEY",
                "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=",
            ),
        ]);
        let config = AppConfig::from_env_for_gateway().expect("gateway config");
        assert!(
            config.ai_key_encryption_key.is_none(),
            "the AI key was kept"
        );
    }

    #[test]
    #[serial_test::serial]
    fn outbound_http_timeouts_have_safe_defaults() {
        let _g = EnvGuard::setup(&[
            ("DATABASE_URL", "postgres://localhost:5432/test"),
            ("REDIS_URL", "redis://localhost:6379"),
            ("APP_ENVIRONMENT", "development"),
            ("CORS_ALLOWED_ORIGINS", "http://localhost:4200"),
            (
                "APP_AI_KEY_ENCRYPTION_KEY",
                "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=",
            ),
        ]);
        let http = AppConfig::from_env().unwrap().outbound_http;
        assert_eq!(
            http.whatsapp,
            HttpTimeouts {
                connect_ms: 5_000,
                request_ms: 15_000
            }
        );
        assert_eq!(
            http.ai,
            HttpTimeouts {
                connect_ms: 10_000,
                request_ms: 60_000
            }
        );
        assert_eq!(
            http.tools,
            HttpTimeouts {
                connect_ms: 5_000,
                request_ms: 15_000
            }
        );
        assert_eq!(
            http.storage,
            HttpTimeouts {
                connect_ms: 5_000,
                request_ms: 30_000
            }
        );
    }

    #[test]
    #[serial_test::serial]
    fn outbound_http_timeouts_are_set_per_integration() {
        let _g = EnvGuard::setup(&[
            ("DATABASE_URL", "postgres://localhost:5432/test"),
            ("REDIS_URL", "redis://localhost:6379"),
            ("APP_ENVIRONMENT", "development"),
            ("CORS_ALLOWED_ORIGINS", "http://localhost:4200"),
            (
                "APP_AI_KEY_ENCRYPTION_KEY",
                "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=",
            ),
            ("APP_HTTP_WHATSAPP_CONNECT_TIMEOUT_MS", "1500"),
            ("APP_HTTP_WHATSAPP_REQUEST_TIMEOUT_MS", "8000"),
            ("APP_HTTP_TOOLS_REQUEST_TIMEOUT_MS", "20000"),
        ]);
        let http = AppConfig::from_env().unwrap().outbound_http;
        assert_eq!(
            http.whatsapp,
            HttpTimeouts {
                connect_ms: 1_500,
                request_ms: 8_000
            }
        );
        assert_eq!(
            http.tools,
            HttpTimeouts {
                connect_ms: 5_000,
                request_ms: 20_000
            }
        );
        assert_eq!(
            http.ai,
            HttpTimeouts {
                connect_ms: 10_000,
                request_ms: 60_000
            }
        );
    }

    #[test]
    #[serial_test::serial]
    fn outbound_http_timeouts_that_make_no_sense_are_refused() {
        let base = [
            ("DATABASE_URL", "postgres://localhost:5432/test"),
            ("REDIS_URL", "redis://localhost:6379"),
            ("APP_ENVIRONMENT", "development"),
            ("CORS_ALLOWED_ORIGINS", "http://localhost:4200"),
            (
                "APP_AI_KEY_ENCRYPTION_KEY",
                "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=",
            ),
        ];
        let cases: [(&str, &str, &str); 5] = [
            (
                "APP_HTTP_AI_REQUEST_TIMEOUT_MS",
                "0",
                "between 1 and 600000",
            ),
            (
                "APP_HTTP_AI_REQUEST_TIMEOUT_MS",
                "600001",
                "between 1 and 600000",
            ),
            (
                "APP_HTTP_TOOLS_CONNECT_TIMEOUT_MS",
                "soon",
                "whole number of milliseconds",
            ),
            (
                "APP_HTTP_STORAGE_CONNECT_TIMEOUT_MS",
                "60000",
                "must not exceed APP_HTTP_STORAGE_REQUEST_TIMEOUT_MS",
            ),
            (
                "APP_HTTP_WHATSAPP_CONNECT_TIMEOUT_MS",
                "-5",
                "whole number of milliseconds",
            ),
        ];
        for (key, value, why) in cases {
            let mut vars = base.to_vec();
            vars.push((key, value));
            let _g = EnvGuard::setup(&vars);
            let err = AppConfig::from_env().unwrap_err().to_string();
            assert!(
                err.contains(key) && err.contains(why),
                "{key}={value}: {err}"
            );
        }
    }
    #[test]
    #[serial_test::serial]
    fn email_configuration_validates_keys_and_limits() {
        let _guard = EnvGuard::setup(&[]);
        let config = EmailConfig::from_env(false).unwrap();
        assert_eq!(
            (
                config.hourly_cap,
                config.digest_hour_utc,
                config.delivery_retention_days,
                config.unsubscribe_ttl_days
            ),
            (20, 8, 90, 180)
        );
        assert!(EmailConfig::from_env(true).is_err());
        for value in [
            "",
            ":abcdefghijklmnopqrstuvwxyz012345",
            "id:",
            "id:short",
            "id:abcdefghijklmnopqrstuvwxyz012345,id:abcdefghijklmnopqrstuvwxyz012345",
        ] {
            env::set_var("APP_EMAIL_UNSUBSCRIBE_KEYS", value);
            assert!(
                EmailConfig::from_env(true).is_err(),
                "invalid keys accepted"
            );
        }
        env::set_var(
            "APP_EMAIL_UNSUBSCRIBE_KEYS",
            format!("first:{},second:{}", "x".repeat(32), "y".repeat(32)),
        );
        let config = EmailConfig::from_env(true).unwrap();
        assert!(!format!("{config:?}").contains(&"x".repeat(32)));
        for (key, invalid) in [
            ("APP_EMAIL_HOURLY_CAP", "0"),
            ("APP_EMAIL_HOURLY_CAP", "1001"),
            ("APP_EMAIL_DIGEST_HOUR_UTC", "24"),
            ("APP_EMAIL_DELIVERY_RETENTION_DAYS", "0"),
            ("APP_EMAIL_UNSUBSCRIBE_TTL_DAYS", "0"),
        ] {
            env::set_var(key, invalid);
            assert!(
                EmailConfig::from_env(true).is_err(),
                "{key} accepted {invalid}"
            );
            env::remove_var(key);
        }
    }
}
