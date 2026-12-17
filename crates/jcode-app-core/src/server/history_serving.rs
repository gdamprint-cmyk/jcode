//! A new connection's provider fork has no receipt for a turn already in flight.

use super::*;
use crate::server::state::provider_for_session;

pub(super) fn busy_provider(session_id: &str, connection: &Arc<dyn Provider>) -> Arc<dyn Provider> {
    provider_for_session(session_id)
        .filter(|provider| provider.name() == "serverless")
        .unwrap_or_else(|| Arc::clone(connection))
}

pub(super) fn snapshot_model(provider: &dyn Provider, persisted: Option<String>) -> String {
    if provider.name() == "serverless" && provider.serving_account_key().is_some() {
        return provider.model();
    }
    persisted.unwrap_or_else(|| provider.model())
}

