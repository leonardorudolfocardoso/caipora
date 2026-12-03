use crate::upstream::Upstream;
use std::{collections::HashMap, error::Error, fmt, sync::Arc};

/// Error returned when registering a tool name that is already present in a
/// [`RouteTable`].
#[derive(Debug, PartialEq, Eq)]
pub struct DuplicateRouteError {
    name: String,
}

impl DuplicateRouteError {
    pub fn name(&self) -> &str {
        &self.name
    }
}

impl fmt::Display for DuplicateRouteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "duplicate route for tool {:?}", self.name)
    }
}

impl Error for DuplicateRouteError {}

/// Immutable lookup table mapping MCP tool names to [`Upstream`] backends.
///
/// Cloning a `RouteTable` is a cheap [`Arc`] refcount bump.
#[derive(Clone, Debug)]
pub struct RouteTable {
    routes: Arc<HashMap<String, Upstream>>,
}

impl RouteTable {
    /// Builds a `RouteTable` from `(tool_name, upstream)` pairs, rejecting
    /// duplicate tool names instead of silently shadowing earlier entries.
    ///
    /// # Errors
    ///
    /// Returns [`DuplicateRouteError`] if the same tool name appears more than
    /// once.
    pub fn from_routes<I, S>(entries: I) -> Result<Self, DuplicateRouteError>
    where
        I: IntoIterator<Item = (S, Upstream)>,
        S: Into<String>,
    {
        let mut routes = HashMap::new();
        for (name, upstream) in entries {
            let name = name.into();
            if routes.contains_key(&name) {
                return Err(DuplicateRouteError { name });
            }
            routes.insert(name, upstream);
        }
        Ok(Self {
            routes: Arc::new(routes),
        })
    }

    /// Resolves `name` to its target [`Upstream`].
    pub fn resolve(&self, name: &str) -> Option<&Upstream> {
        self.routes.get(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::upstream::{AdmissionGate, UpstreamUri};

    fn test_upstream(uri: &str) -> Upstream {
        Upstream::new(
            UpstreamUri::parse(uri).expect("test URI is valid"),
            AdmissionGate::unbounded(),
        )
    }

    #[test]
    fn resolve_returns_matching_upstream_and_none_for_unknown() {
        let fast = test_upstream("http://127.0.0.1:8001/mcp");
        let table = RouteTable::from_routes([
            ("add", fast.clone()),
            ("server_info", fast),
            ("sleep", test_upstream("http://127.0.0.1:8002/mcp")),
        ])
        .unwrap();

        assert_eq!(
            table.resolve("add").unwrap().uri().to_string(),
            "http://127.0.0.1:8001/mcp"
        );
        assert_eq!(
            table.resolve("sleep").unwrap().uri().to_string(),
            "http://127.0.0.1:8002/mcp"
        );
        assert!(table.resolve("unknown").is_none());
    }

    #[test]
    fn from_routes_rejects_duplicate_tool_names() {
        let fast = test_upstream("http://127.0.0.1:8001/mcp");
        let err = RouteTable::from_routes([("add", fast.clone()), ("add", fast)]).unwrap_err();

        assert_eq!(err.name(), "add");
        assert_eq!(err.to_string(), "duplicate route for tool \"add\"");
    }
}
