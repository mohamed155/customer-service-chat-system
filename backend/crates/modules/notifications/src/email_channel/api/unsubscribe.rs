//! Public signed-token endpoint for notification email unsubscription.

use axum::{
    body::to_bytes,
    extract::{Request, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Extension,
};
use chrono::Utc;
use config::AppConfig;
use serde::Deserialize;
use sqlx::PgPool;
use std::sync::Arc;
use utoipa::ToSchema;

use crate::email_channel::infrastructure::{unsubscribe, unsubscribe_token};

const MAX_JSON_BODY_BYTES: usize = 4096;

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct UnsubscribeBody {
    token: String,
}

fn query_token(query: Option<&str>) -> Option<String> {
    query.and_then(|query| {
        url::form_urlencoded::parse(query.as_bytes())
            .find_map(|(key, value)| (key == "token").then(|| value.into_owned()))
    })
}

fn request_token(query: Option<&str>, headers: &HeaderMap, body: &[u8]) -> Option<String> {
    if let Some(token) = query_token(query) {
        return Some(token);
    }
    let is_json = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value
                .split(';')
                .next()
                .is_some_and(|mime| mime.trim() == "application/json")
        });
    if !is_json || body.len() > MAX_JSON_BODY_BYTES {
        return None;
    }
    serde_json::from_slice::<UnsubscribeBody>(body)
        .ok()
        .map(|payload| payload.token)
}

/// Publicly disables email for the kind named by a valid signed unsubscribe token.
#[utoipa::path(
    post,
    path = "/notification-emails/unsubscribe",
    tag = "notifications",
    operation_id = "unsubscribe_notification_email",
    params(
        ("token" = Option<String>, Query, description = "Signed unsubscribe token from the email link."),
    ),
    request_body(content = Option<UnsubscribeBody>, content_type = "application/json"),
    responses(
        (status = 204, description = "Unsubscribe request accepted."),
        (status = 429, description = "Too many requests."),
        (status = 500, description = "Internal server error.", body = kernel::ErrorEnvelope),
    ),
    security(()),
)]
pub async fn unsubscribe_email(
    State(pool): State<PgPool>,
    Extension(config): Extension<Arc<AppConfig>>,
    request: Request,
) -> Response {
    let (parts, body) = request.into_parts();
    let body = match to_bytes(body, MAX_JSON_BODY_BYTES).await {
        Ok(body) => body,
        Err(_) => return StatusCode::NO_CONTENT.into_response(),
    };
    // Read the raw URI query so malformed or missing token input stays on the same 204 path.
    let token = request_token(parts.uri.query(), &parts.headers, &body);
    let (keys, _) = match unsubscribe_token::configured_or_ephemeral(&config.email.unsubscribe_keys)
    {
        Ok(keys) => keys,
        Err(_) => return StatusCode::NO_CONTENT.into_response(),
    };
    let Some(token) = token else {
        return StatusCode::NO_CONTENT.into_response();
    };
    let Ok(claims) = unsubscribe_token::verify(&keys, &token, Utc::now()) else {
        return StatusCode::NO_CONTENT.into_response();
    };

    let mut uow = match db::UnitOfWork::begin_for_tenant(&pool, claims.tenant_id).await {
        Ok(uow) => uow,
        Err(error) => {
            tracing::error!(%error, "begin notification email unsubscribe unit of work failed");
            return kernel::ApiError::internal_error("Failed to process unsubscribe request")
                .into_response();
        }
    };
    let active = match tenancy::directory::is_active_member(
        uow.conn(),
        claims.tenant_id,
        claims.membership_id,
    )
    .await
    {
        Ok(active) => active,
        Err(error) => {
            tracing::error!(%error, "resolve notification email unsubscribe membership failed");
            return kernel::ApiError::internal_error("Failed to process unsubscribe request")
                .into_response();
        }
    };
    if !active {
        return StatusCode::NO_CONTENT.into_response();
    }
    let (changed, preference_id) = match unsubscribe::disable(
        uow.conn(),
        claims.tenant_id,
        claims.membership_id,
        claims.kind,
    )
    .await
    {
        Ok(changed) => changed,
        Err(error) => {
            tracing::error!(%error, "disable notification email preference failed");
            return kernel::ApiError::internal_error("Failed to process unsubscribe request")
                .into_response();
        }
    };
    if changed {
        let resource_id = preference_id.map(|id| id.to_string());
        if let Err(error) = audit_log::record_in_tx(
            uow.conn(),
            "notification_email.unsubscribed",
            None,
            Some(claims.tenant_id),
            "notification_email_preference",
            resource_id.as_deref(),
            &serde_json::json!({ "kind": claims.kind.as_str() }),
        )
        .await
        {
            tracing::error!(%error, "audit notification email unsubscribe failed");
            return kernel::ApiError::internal_error("Failed to process unsubscribe request")
                .into_response();
        }
    }
    if let Err(error) = uow.commit().await {
        tracing::error!(%error, "commit notification email unsubscribe failed");
        return kernel::ApiError::internal_error("Failed to process unsubscribe request")
            .into_response();
    }
    StatusCode::NO_CONTENT.into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_token_takes_precedence_and_form_body_is_ignored() {
        let headers = HeaderMap::from_iter([(
            header::CONTENT_TYPE,
            "application/x-www-form-urlencoded"
                .parse()
                .expect("valid header"),
        )]);
        assert_eq!(
            request_token(Some("token=query"), &headers, b"token=body"),
            Some("query".into())
        );
        assert_eq!(
            request_token(None, &headers, b"List-Unsubscribe=One-Click"),
            None
        );
    }

    #[test]
    fn json_token_is_bounded_and_malformed_input_is_ignored() {
        let headers = HeaderMap::from_iter([(
            header::CONTENT_TYPE,
            "application/json".parse().expect("valid header"),
        )]);
        assert_eq!(
            request_token(None, &headers, br#"{"token":"abc"}"#),
            Some("abc".into())
        );
        assert_eq!(request_token(None, &headers, b"not json"), None);
        assert_eq!(
            request_token(None, &headers, &vec![b' '; MAX_JSON_BODY_BYTES + 1]),
            None
        );
    }
}
