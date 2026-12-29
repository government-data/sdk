//! Why a release is refused.

/// A release, or one of its files, that must not be packed or applied.
/// Each names the file and the reason; none quotes a file's text.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    /// `configuration.yaml` is not the format this version reads.
    #[error("configuration.yaml is malformed: {0}")]
    Malformed(String),
    /// A format this agent does not know: it needs a newer one.
    #[error("configuration.yaml format {0} is not supported")]
    UnsupportedFormat(u32),
    /// A path outside the allowlist (a folder, an extension, a name).
    #[error("{path}: not allowed in a configuration release ({why})")]
    NotAllowed { path: String, why: String },
    /// A file over the size limit, or a package over its own.
    #[error("{path}: {size} bytes, over the limit of {limit}")]
    TooLarge { path: String, size: u64, limit: u64 },
    /// A file that carries what looks like a credential.
    #[error("{path}: line {line} looks like a secret ({kind}); a release never carries one")]
    Secret {
        path: String,
        line: usize,
        kind: String,
    },
    /// A file that is not UTF-8 text.
    #[error("{0}: not UTF-8 text")]
    NotText(String),
    /// A file whose SHA-256 is not the one `configuration.yaml` lists.
    #[error("{0}: its SHA-256 is not the one configuration.yaml lists (damaged or edited)")]
    Hash(String),
    /// A file listed but not in the archive.
    #[error("{0}: listed in configuration.yaml but missing")]
    Missing(String),
    /// A file in the archive but not listed.
    #[error("{0}: in the archive but not listed in configuration.yaml")]
    Unlisted(String),
    /// `catalog/dimensions.yaml` or `catalog/governed.yaml` does not hold:
    /// the file and every reason.
    #[error("{path}: {why}")]
    Invalid { path: String, why: String },
    /// A rules folder without its dataset's mapping.
    #[error("catalog/rules/{0}/: no mapping catalog/datasets/{0}.yaml")]
    NoMapping(String),
    /// The recorded repository is not the installation's.
    #[error("the release is from {got}, this installation takes {want} (qd config init --replace changes it)")]
    OtherRepository { want: String, got: String },
    /// The platform range does not accept the installed version.
    #[error(
        "the release was checked against platform {range}; this installation runs {installed}"
    )]
    Platform { range: String, installed: String },
    /// `SHA256SUMS` is malformed or does not name the archive.
    #[error("SHA256SUMS: {0}")]
    Sums(String),
    /// The archive's SHA-256 is not the one given.
    #[error("the archive's SHA-256 is {got}, not the {want} given")]
    Checksum { want: String, got: String },
}
