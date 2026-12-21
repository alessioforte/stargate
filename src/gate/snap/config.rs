use crate::ctx::sign;
use crate::data::db;
use crate::err::{ErrorCode, ErrorResponse};
use crate::gate::transport::{self, PreparedTransports, TransportPreparationError};
use crate::obs::telemetry::{self, ConfigReloadOutcome};
use ::db::ent::{ConfigDocument, ConfigKind, ConfigSaveOutcome, ConfigSource, TrustedAuditContext};
use gate::cfg::{Config, RuntimeConfig};
use std::{env, sync::Arc};

#[derive(Debug, thiserror::Error)]
pub(crate) enum GatewayPreparationError {
    #[error(transparent)]
    Config(#[from] gate::cfg::ConfigLoadError),
    #[error(transparent)]
    InternalContext(#[from] sign::InternalContextError),
    #[error(transparent)]
    Transport(#[from] TransportPreparationError),
    #[error(transparent)]
    Core(#[from] gate::graph::CompileError),
    #[error("unable to serialize gateway configuration: {0}")]
    Serialization(String),
    #[error("gateway configuration version exhausted")]
    VersionExhausted,
    #[error("unable to activate durable quota definitions: {0}")]
    QuotaActivation(#[source] anyhow::Error),
    #[error("gateway configuration task failed: {0}")]
    ActivationTask(#[from] tokio::task::JoinError),
    #[error(
        "process gateway budgets cannot change on reload; restart the process to apply runtime capacities"
    )]
    BudgetChange,
}

impl GatewayPreparationError {
    pub(super) fn reload_outcome(&self) -> ConfigReloadOutcome {
        match self {
            Self::Config(_)
            | Self::Core(_)
            | Self::Serialization(_)
            | Self::VersionExhausted
            | Self::ActivationTask(_)
            | Self::BudgetChange => ConfigReloadOutcome::Error,
            Self::QuotaActivation(_) => ConfigReloadOutcome::QuotaActivationError,
            Self::InternalContext(_) => ConfigReloadOutcome::InternalContextError,
            Self::Transport(_) => ConfigReloadOutcome::TransportError,
        }
    }
}

pub(crate) struct PreparedConfig {
    pub(crate) config: RuntimeConfig,
    pub(super) config_revision: String,
    pub(super) config_document_version: i64,
    pub(super) transports: PreparedTransports,
}

pub(crate) fn prepare_config(raw: Config) -> Result<PreparedConfig, GatewayPreparationError> {
    let yaml = raw
        .to_yaml_string()
        .map_err(|error| GatewayPreparationError::Serialization(error.to_string()))?;
    prepare_runtime_config(
        RuntimeConfig::from_raw(raw)?,
        ::db::ent::config_revision(&yaml),
    )
}

pub(super) fn prepare_runtime_config(
    config: RuntimeConfig,
    config_revision: String,
) -> Result<PreparedConfig, GatewayPreparationError> {
    sign::preflight_config(&config)?;
    let transports = transport::prepare(&config)?;
    Ok(PreparedConfig {
        config,
        config_revision,
        config_document_version: 0,
        transports,
    })
}

pub(in crate::gate) fn get_config_path() -> String {
    let filename = env::var("CONFIG_FILENAME").unwrap_or_else(|_| "config.yaml".to_string());
    format!("{}/{}", crate::conf::config_dir(), filename)
}

pub(in crate::gate) async fn load_gateway_document() -> anyhow::Result<ConfigDocument> {
    load_gateway_document_from_path(&get_config_path()).await
}

pub(crate) fn validate_gateway_document(content: &str) -> Result<(), gate::cfg::ConfigLoadError> {
    RuntimeConfig::from_yaml_str(content).map(|_| ())
}

async fn load_gateway_document_from_path(path: &str) -> anyhow::Result<ConfigDocument> {
    db::active_or_seed(ConfigKind::Gateway, || async {
        let content = match tokio::fs::read_to_string(path).await {
            Ok(content) => content,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                anyhow::bail!("no gateway configuration in the database and no seed file at {path}")
            }
            Err(error) => return Err(error.into()),
        };
        validate_gateway_document(&content)?;
        Ok(content)
    })
    .await
}

#[cfg(all(test, feature = "memory"))]
pub(in crate::gate) fn prepare_gateway_config(
    yaml: &str,
) -> Result<PreparedConfig, GatewayPreparationError> {
    prepare_runtime_config(
        RuntimeConfig::from_yaml_str(yaml)?,
        ::db::ent::config_revision(yaml),
    )
}

pub(in crate::gate) fn prepare_gateway_document(
    document: &ConfigDocument,
) -> Result<PreparedConfig, GatewayPreparationError> {
    let mut prepared = prepare_runtime_config(
        RuntimeConfig::from_yaml_str(&document.content)?,
        document.revision.clone(),
    )?;
    prepared.config_document_version = document.version;
    Ok(prepared)
}

#[derive(serde::Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ConfigActivation {
    Applied,
    RestartRequired,
}

#[derive(serde::Serialize, utoipa::ToSchema)]
pub(crate) struct DurableQuotaRestartWarning {
    /// Names of durable quotas added, removed, or changed relative to this replica's active runtime.
    pub quotas: Vec<String>,
    /// The first replica to start activates these definitions; restart all replicas together.
    pub message: &'static str,
}

pub(crate) struct SavedGatewayConfig {
    pub document: ConfigDocument,
    pub activation: ConfigActivation,
    pub durable_quota_warning: Option<DurableQuotaRestartWarning>,
}

pub(crate) async fn save_gateway_config(
    gate: Arc<super::Gate>,
    config: Config,
    revision: String,
    context: TrustedAuditContext,
) -> Result<SavedGatewayConfig, ErrorResponse> {
    let runtime = gate.clone();
    let (yaml, activation, changed_quotas) = tokio::task::spawn_blocking(move || {
        let prepared = prepare_config(config).map_err(invalid_config)?;
        let yaml = prepared
            .config
            .raw
            .to_yaml_string()
            .map_err(ErrorResponse::internal)?;
        let (activation, changed_quotas) =
            runtime.prepare_update(prepared).map_err(invalid_config)?;
        Ok::<_, ErrorResponse>((yaml, activation, changed_quotas))
    })
    .await
    .map_err(ErrorResponse::internal)??;
    let document = match db::save_config_document(
        ConfigKind::Gateway,
        yaml,
        Some(revision),
        ConfigSource::AdminApi,
        context,
    )
    .await
    .map_err(ErrorResponse::internal)?
    {
        ConfigSaveOutcome::Conflict { .. } => {
            return Err(ErrorResponse::new(ErrorCode::ConfigurationRevisionConflict));
        }
        ConfigSaveOutcome::Unchanged(document)
            if gate.snapshot().config_document_version == document.version =>
        {
            return Ok(SavedGatewayConfig {
                document,
                activation: ConfigActivation::Applied,
                durable_quota_warning: None,
            });
        }
        ConfigSaveOutcome::Saved(document) | ConfigSaveOutcome::Unchanged(document) => document,
    };
    let outcome = match activation {
        Some(activation) => {
            gate.publish_document(activation, document.version)
                .await
                .map_err(ErrorResponse::internal)?;
            telemetry::record_config_reload(ConfigKind::Gateway, ConfigReloadOutcome::Success);
            ConfigActivation::Applied
        }
        None => ConfigActivation::RestartRequired,
    };
    let durable_quota_warning = (!changed_quotas.is_empty()).then(|| {
        let warning = DurableQuotaRestartWarning {
            quotas: changed_quotas,
            message: "The first replica to start, including after scale-up, a crash, or a rolling restart, activates the changed durable quotas. Replicas using the previous definitions return 503 gateway.limiter_unavailable when reserving new batches until restarted. Restart all replicas together.",
        };
        tracing::warn!(
            version = document.version,
            quotas = ?warning.quotas,
            "{}", warning.message
        );
        warning
    });
    Ok(SavedGatewayConfig {
        document,
        activation: outcome,
        durable_quota_warning,
    })
}

fn invalid_config(error: GatewayPreparationError) -> ErrorResponse {
    telemetry::record_config_reload(ConfigKind::Gateway, error.reload_outcome());
    ErrorResponse::new(ErrorCode::ConfigurationInvalid).with_message(error.to_string())
}

#[cfg(all(test, feature = "sqlite"))]
mod tests;
