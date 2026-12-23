use thiserror::Error;

#[derive(Debug, Error)]
pub enum ProtocolError {
    #[error("report (de)serialization failed: {0}")]
    Codec(#[from] deku::DekuError),

    #[error("invalid command argument: {0}")]
    InvalidArgument(&'static str),

    #[error("could not parse device response: {0}")]
    BadResponse(&'static str),
}
