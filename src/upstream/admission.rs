use std::{fmt, sync::Arc};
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

#[derive(Clone)]
pub(super) enum AdmissionGate {
    Unbounded,
    Bounded(Arc<Semaphore>),
}

impl AdmissionGate {
    pub(super) fn bounded(max_in_flight: usize) -> Self {
        Self::Bounded(Arc::new(Semaphore::new(max_in_flight)))
    }

    /// Builds an `AdmissionGate` from the `var_name` environment variable.
    ///
    /// Returns [`Self::Unbounded`] when the variable is unset, or a bounded
    /// gate with the parsed positive integer limit.
    ///
    /// # Panics
    ///
    /// Panics if `var_name` is not valid UTF-8, cannot be parsed as a `usize`,
    /// or is `0`.
    pub(super) fn from_env(var_name: &str) -> Self {
        match std::env::var(var_name) {
            Ok(raw) => {
                let permits = parse_limit_value(var_name, &raw)
                    .unwrap_or_else(|msg| panic!("invalid concurrency limit: {msg}"));
                Self::bounded(permits)
            }
            Err(std::env::VarError::NotPresent) => Self::Unbounded,
            Err(std::env::VarError::NotUnicode(_)) => {
                panic!("invalid concurrency limit: {var_name} is not valid UTF-8")
            }
        }
    }

    pub(super) fn try_admit(&self) -> Result<AdmissionPermit, ConcurrencyLimitReached> {
        let permit = match self {
            Self::Unbounded => None,
            Self::Bounded(sem) => Some(
                sem.clone()
                    .try_acquire_owned()
                    .map_err(|_| ConcurrencyLimitReached)?,
            ),
        };
        Ok(AdmissionPermit { _permit: permit })
    }
}

impl fmt::Display for AdmissionGate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unbounded => f.write_str("unbounded"),
            Self::Bounded(sem) => write!(f, "{}", sem.available_permits()),
        }
    }
}

fn parse_limit_value(var_name: &str, raw: &str) -> Result<usize, String> {
    let value: usize = raw
        .parse()
        .map_err(|e| format!("{var_name}={raw:?} is not a valid positive integer: {e}"))?;
    if value == 0 {
        return Err(format!("{var_name} must be at least 1, got 0"));
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_limit_value_accepts_positive_integers() {
        assert_eq!(parse_limit_value("CAIPORA_LIMIT_FAST", "1"), Ok(1));
        assert_eq!(parse_limit_value("CAIPORA_LIMIT_FAST", "128"), Ok(128));
    }

    #[test]
    fn parse_limit_value_rejects_zero_and_non_numeric() {
        assert!(parse_limit_value("CAIPORA_LIMIT_UNSTABLE", "0").is_err());
        assert!(parse_limit_value("CAIPORA_LIMIT_UNSTABLE", "-4").is_err());
        assert!(parse_limit_value("CAIPORA_LIMIT_UNSTABLE", "16s").is_err());
        assert!(parse_limit_value("CAIPORA_LIMIT_UNSTABLE", "").is_err());
    }

    #[test]
    fn unbounded_gate_admits_without_limit() {
        let gate = AdmissionGate::Unbounded;
        let first = gate.try_admit();
        let second = gate.try_admit();
        assert!(first.is_ok());
        assert!(second.is_ok());
    }

    #[test]
    fn bounded_gate_enforces_capacity_and_recovers_on_drop() {
        let gate = AdmissionGate::bounded(2);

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
        let gate_a = AdmissionGate::bounded(1);
        let gate_b = gate_a.clone();

        let permit = gate_a.try_admit().unwrap();
        assert_eq!(gate_b.try_admit().unwrap_err(), ConcurrencyLimitReached);

        drop(permit);
        assert!(gate_b.try_admit().is_ok());
    }

    #[test]
    fn display_formats_unbounded_and_bounded_limits() {
        assert_eq!(AdmissionGate::Unbounded.to_string(), "unbounded");
        assert_eq!(AdmissionGate::bounded(16).to_string(), "16");
    }
}
