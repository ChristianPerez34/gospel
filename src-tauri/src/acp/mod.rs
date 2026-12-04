//! Agent Client Protocol integration built on the official
//! `agent-client-protocol` SDK.
//!
//! - `client`: typed connection glue over the SDK transport
//! - `dialect`: Factory Droid payload dialect (config options, extensions)
//! - `droid`: Factory Droid binary discovery, auth, model catalog
//! - `devin`: Devin binary discovery, auth, model catalog
//! - `turn`: prompt execution, streaming, cancellation, fork
//! - `workspace`: containment, filesystem policy, approval classification

pub mod client;
pub mod devin;
pub mod dialect;
pub mod droid;
pub mod turn;
pub mod workspace;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AcpBackend {
    FactoryDroid,
    Devin,
}

impl AcpBackend {
    pub fn for_provider(provider: &str) -> Option<Self> {
        match provider {
            droid::FACTORY_DROID_PROVIDER_ID => Some(Self::FactoryDroid),
            devin::DEVIN_PROVIDER_ID => Some(Self::Devin),
            _ => None,
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::FactoryDroid => "Factory Droid",
            Self::Devin => "Devin",
        }
    }
}

pub fn is_credentialed_sync(provider: &str) -> bool {
    match AcpBackend::for_provider(provider) {
        Some(AcpBackend::FactoryDroid) => droid::is_credentialed_sync(),
        Some(AcpBackend::Devin) => devin::is_credentialed_sync(),
        None => false,
    }
}

pub async fn probe_auth_status(provider: &str) -> bool {
    match AcpBackend::for_provider(provider) {
        Some(AcpBackend::FactoryDroid) => droid::probe_auth_status().await,
        Some(AcpBackend::Devin) => devin::probe_auth_status().await,
        None => false,
    }
}

pub async fn logout(provider: &str) -> Result<(), String> {
    match AcpBackend::for_provider(provider) {
        Some(AcpBackend::FactoryDroid) => droid::logout().await,
        Some(AcpBackend::Devin) => devin::logout().await,
        None => Err(format!("Provider {provider} is not an ACP backend")),
    }
}
