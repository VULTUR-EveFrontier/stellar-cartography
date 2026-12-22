use std::sync::Arc;
use vultur_sso_api_client::{Config, VulturSSOClient};

pub use vultur_sso_api_client::{RequireAuth, UserInfo};

pub fn require_admin(user: &UserInfo) -> Result<(), crate::error::ApiError> {
    if user.is_admin {
        Ok(())
    } else {
        Err(crate::error::ApiError::Forbidden(
            "VULTUR SSO admin privileges are required".to_string(),
        ))
    }
}

pub fn init_sso_client(ident_api_url: String) -> Result<Arc<VulturSSOClient>, vultur_sso_api_client::VulturSSOError> {
    let verify = std::env::var("SSO_VERIFY_JWT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(true);
    let config = Config::builder()
        .ident_api_url(ident_api_url)
        .application_name("stellar-cartography")
        .verify_jwt_signature(verify)
        .build()
        .map_err(|e| {
            vultur_sso_api_client::VulturSSOError::config_error(format!(
                "Failed to build SSO config: {}",
                e
            ))
        })?;
    Ok(Arc::new(VulturSSOClient::new(config)))
}
