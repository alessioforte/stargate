#[derive(Clone, Copy)]
pub(crate) enum ConfigReloadOutcome {
    Success,
    Error,
    TransportError,
    InternalContextError,
    QuotaActivationError,
}

impl ConfigReloadOutcome {
    pub(super) const ALL: [Self; 5] = [
        Self::Success,
        Self::Error,
        Self::TransportError,
        Self::InternalContextError,
        Self::QuotaActivationError,
    ];

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Error => "error",
            Self::TransportError => "transport_error",
            Self::InternalContextError => "internal_context_error",
            Self::QuotaActivationError => "quota_activation_error",
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum GatewayRejection {
    Primary,
    ReplayMemory,
    Ingress,
    Signing,
}

impl GatewayRejection {
    pub(super) const ALL: [Self; 4] = [
        Self::Primary,
        Self::ReplayMemory,
        Self::Ingress,
        Self::Signing,
    ];

    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Primary => "primary",
            Self::ReplayMemory => "replay_memory",
            Self::Ingress => "ingress",
            Self::Signing => "signing",
        }
    }
}

#[cfg(all(feature = "postgres", feature = "redis"))]
#[derive(Clone, Copy)]
pub(crate) enum AuditRelayOutcome {
    Success,
    Error,
}

#[cfg(all(feature = "postgres", feature = "redis"))]
impl AuditRelayOutcome {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Error => "error",
        }
    }
}
