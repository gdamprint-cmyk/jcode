// reference: https://github.com/TerrifiedBug/omp-nous-portal-provider (README: portal base, inference base, client id)
// reference: https://hermes-agent.nousresearch.com/docs/integrations/nous-portal (Portal subscription models and OAuth)

//! Nous Portal provider metadata: the native OAuth subscription route.
//!
//! `nous-oauth` is distinct from a user-defined API-key provider such as
//! `[providers.nous-paid]`: credentials come from the Jcode-managed device-flow
//! store (`jcode-base::auth::nous`), never from `NOUS_PORTAL_API_KEY`. The tuple
//! below is pinned by `load_openai_compatible_profile_api_key` so a
//! pay-as-you-go key cannot masquerade as the subscription credential.

use super::{
    LoginProviderAuthKind, LoginProviderAuthStateKey, LoginProviderDescriptor,
    LoginProviderSurfaceOrder, LoginProviderTarget, OpenAiCompatibleProfile,
};

pub const NOUS_OAUTH_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "nous-oauth",
    display_name: "Nous Portal (subscription)",
    api_base: "https://inference-api.nousresearch.com/v1",
    // Placeholder only: the credential is read from `auth::nous`, and the
    // resolver pins this exact tuple before touching the store.
    api_key_env: "JCODE_NOUS_OAUTH_ACCESS_TOKEN",
    env_file: "nous-portal.env",
    setup_url: "https://portal.nousresearch.com/manage-subscription",
    // Portal's current recommended agentic default.
    default_model: Some("anthropic/claude-sonnet-4.6"),
    requires_api_key: true,
};

/// Native Nous Portal OAuth login (device code).
pub const NOUS_OAUTH_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "nous-oauth",
    display_name: "Nous Portal (subscription)",
    auth_kind: LoginProviderAuthKind::DeviceCode,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "device code",
    aliases: &["nous", "nous-portal"],
    menu_detail: "Nous Portal OAuth subscription (no Hermes install needed)",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(NOUS_OAUTH_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(42), Some(42), Some(42), Some(42), Some(42)),
};
