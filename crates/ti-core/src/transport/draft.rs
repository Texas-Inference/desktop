//! Draft shapes for the Sealed Transport card (spec 6.3). No stability
//! promise and no production implementation. That card fixes their final
//! shape.

use crate::BoxFuture;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedWorker {
    pub worker_id: String,
    pub hpke_public_key: Vec<u8>,
    pub evidence: Vec<u8>,
    pub expires_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SealedRequest {
    pub encapsulated_key: Vec<u8>,
    pub ciphertext: Vec<u8>,
}

/// Per-request state a `ResponseOpener` needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SealContext {
    pub worker_id: String,
    pub request_id: String,
}

#[derive(Debug, thiserror::Error)]
#[error("worker verification failed: {0}")]
pub struct VerifyError(pub String);

#[derive(Debug, thiserror::Error)]
#[error("sealing failed: {0}")]
pub struct SealError(pub String);

pub trait WorkerVerifier: Send + Sync {
    fn verify(&self) -> BoxFuture<'_, Result<VerifiedWorker, VerifyError>>;
}

pub trait RequestSealer: Send + Sync {
    fn seal(&self, worker: &VerifiedWorker, plaintext: &[u8]) -> Result<SealedRequest, SealError>;
    fn opener(&self, ctx: SealContext) -> Box<dyn ResponseOpener>;
}

/// Opens a sealed response chunk by chunk.
pub trait ResponseOpener: Send {
    fn open(&mut self, chunk: &[u8]) -> Result<Vec<u8>, SealError>;
}
