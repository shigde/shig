pub mod identity;

use serde::Deserialize;

#[derive(Deserialize, Clone, Debug)]
pub struct FederationConfig {
    pub enable: bool,
    pub domain: String,
    pub instance: String,
    pub token: String,
    pub tls: bool,
}
