use std::{
    env::VarError,
    error::Error,
    fmt,
    num::{NonZeroUsize, ParseIntError},
    sync::Arc,
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// Represents an admitted in-flight request held against an [`AdmissionGate`].
/// Dropping it releases the underlying concurrency permit, if bounded.
#[must_use = "dropping the permit releases the concurrency slot immediately"]
#[derive(Debug)]
pub(super) struct AdmissionPermit {
    _permit: Option<OwnedSemaphorePermit>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct ConcurrencyLimitReached;

/// Error returned when parsing a concurrency limit from an environment variable.
#[derive(Debug, PartialEq, Eq)]
pub enum LimitParseError {
    NotUnicode {
        var_name: String,
    },
    InvalidInt {
        var_name: String,
        raw: String,
        source: ParseIntError,
    },
    Zero {
        var_name: String,
    },
}

impl fmt::Display for LimitParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotUnicode { var_name } => write!(f, "{var_name} is not valid UTF-8"),
            Self::InvalidInt {
                var_name,
                raw,
                source,
            } => write!(
                f,
                "{var_name}={raw:?} is not a valid positive integer: {source}"
            ),
            Self::Zero { var_name } => write!(f, "{var_name} must be at least 1, got 0"),
        }
    }
}

impl Error for LimitParseError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::InvalidInt { source, .. } => Some(source),
            Self::NotUnicode { .. } | Self::Zero { .. } => None,
        }
    }
}

#[derive(Clone, Debug)]
enum GateKind {
    Unbounded,
    Bounded {
        semaphore: Arc<Semaphore>,
        limit: NonZeroUsize,
    },
}

/// Concurrency admission control for an [`Upstream`](super::Upstream).
///
/// Cloning an `AdmissionGate` shares the underlying capacity across callers.
#[derive(Clone, Debug)]
pub struct AdmissionGate(GateKind);

impl AdmissionGate {
    /// Creates a gate that admits requests without a concurrency bound.
    pub fn unbounded() -> Self {
        Self(GateKind::Unbounded)
    }

    /// Creates a gate that allows at most `limit` in-flight requests at once.
    pub fn bounded(limit: NonZeroUsize) -> Self {
        Self(GateKind::Bounded {
            semaphore: Arc::new(Semaphore::new(limit.get())),
            limit,
        })
    }

    /// Builds an `AdmissionGate` from the `var_name` environment variable.
    ///
    /// Returns [`Self::unbounded`] when the variable is unset, or a bounded
    /// gate with the parsed positive integer limit.
    ///
    /// # Errors
    ///
    /// Returns [`LimitParseError`] if `var_name` is not valid UTF-8, cannot be
    /// parsed as a `usize`, or is `0`.
    pub fn from_env(var_name: &str) -> Result<Self, LimitParseError> {
        Self::from_env_result(var_name, std::env::var(var_name))
    }

    fn from_env_result(
        var_name: &str,
        value: Result<String, VarError>,
    ) -> Result<Self, LimitParseError> {
        match value {
            Ok(raw) => Ok(Self::bounded(parse_limit_value(var_name, &raw)?)),
            Err(VarError::NotPresent) => Ok(Self::unbounded()),
            Err(VarError::NotUnicode(_)) => Err(LimitParseError::NotUnicode {
                var_name: var_name.to_string(),
            }),
        }
    }

    pub(super) fn try_admit(&self) -> Result<AdmissionPermit, ConcurrencyLimitReached> {
        let permit = match &self.0 {
            GateKind::Unbounded => None,
            GateKind::Bounded { semaphore, .. } => Some(
                semaphore
                    .clone()
                    .try_acquire_owned()
                    .map_err(|_| ConcurrencyLimitReached)?,
            ),
        };
        Ok(AdmissionPermit { _permit: permit })
    }
}

impl fmt::Display for AdmissionGate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            GateKind::Unbounded => f.write_str("unbounded"),
            GateKind::Bounded { limit, .. } => write!(f, "{limit}"),
        }
    }
}

fn parse_limit_value(var_name: &str, raw: &str) -> Result<NonZeroUsize, LimitParseError> {
    let value: usize = raw.parse().map_err(|source| LimitParseError::InvalidInt {
        var_name: var_name.to_string(),
        raw: raw.to_string(),
        source,
    })?;
    NonZeroUsize::new(value).ok_or_else(|| LimitParseError::Zero {
        var_name: var_name.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    fn nz(n: usize) -> NonZeroUsize {
        NonZeroUsize::new(n).expect("test limit must be non-zero")
    }

    #[test]
    fn parse_limit_value_accepts_positive_integers() {
        assert_eq!(parse_limit_value("CAIPORA_LIMIT_FAST", "1"), Ok(nz(1)));
        assert_eq!(parse_limit_value("CAIPORA_LIMIT_FAST", "128"), Ok(nz(128)));
    }

    #[test]
    fn parse_limit_value_rejects_zero_and_non_numeric() {
        let zero = parse_limit_value("CAIPORA_LIMIT_UNSTABLE", "0").unwrap_err();
        assert!(matches!(zero, LimitParseError::Zero { .. }));
        assert!(zero.source().is_none());

        for bad in ["-4", "16s", ""] {
            let err = parse_limit_value("CAIPORA_LIMIT_UNSTABLE", bad).unwrap_err();
            assert!(matches!(err, LimitParseError::InvalidInt { .. }));
            assert!(err.source().is_some());
        }
    }

    #[test]
    fn from_env_result_handles_unset_valid_and_not_unicode() {
        let unset = AdmissionGate::from_env_result("CAIPORA_LIMIT_FAST", Err(VarError::NotPresent))
            .unwrap();
        assert_eq!(unset.to_string(), "unbounded");

        let bounded =
            AdmissionGate::from_env_result("CAIPORA_LIMIT_FAST", Ok("16".to_string())).unwrap();
        assert_eq!(bounded.to_string(), "16");

        let non_utf8 = AdmissionGate::from_env_result(
            "CAIPORA_LIMIT_FAST",
            Err(VarError::NotUnicode(OsString::from("bad"))),
        )
        .unwrap_err();
        assert!(matches!(non_utf8, LimitParseError::NotUnicode { .. }));
        assert!(non_utf8.to_string().contains("not valid UTF-8"));
        assert!(non_utf8.source().is_none());
    }

    #[test]
    fn unbounded_gate_admits_without_limit() {
        let gate = AdmissionGate::unbounded();
        let first = gate.try_admit();
        let second = gate.try_admit();
        assert!(first.is_ok());
        assert!(second.is_ok());
    }

    #[test]
    fn bounded_gate_enforces_capacity_and_recovers_on_drop() {
        let gate = AdmissionGate::bounded(nz(2));

        let first = gate.try_admit().unwrap();
        let second = gate.try_admit().unwrap();
        assert_eq!(gate.try_admit().unwrap_err(), ConcurrencyLimitReached);

        drop(first);
        let third = gate.try_admit().unwrap();
        assert_eq!(gate.try_admit().unwrap_err(), ConcurrencyLimitReached);

        drop(second);
        drop(third);
        assert!(gate.try_admit().is_ok());
    }

    #[test]
    fn cloned_gate_shares_capacity() {
        let gate_a = AdmissionGate::bounded(nz(1));
        let gate_b = gate_a.clone();

        let permit = gate_a.try_admit().unwrap();
        assert_eq!(gate_b.try_admit().unwrap_err(), ConcurrencyLimitReached);

        drop(permit);
        assert!(gate_b.try_admit().is_ok());
    }

    #[test]
    fn display_formats_unbounded_and_bounded_limits() {
        assert_eq!(AdmissionGate::unbounded().to_string(), "unbounded");

        let gate = AdmissionGate::bounded(nz(2));
        assert_eq!(gate.to_string(), "2");

        let _first = gate.try_admit().unwrap();
        let _second = gate.try_admit().unwrap();
        assert_eq!(gate.to_string(), "2");
    }
}
