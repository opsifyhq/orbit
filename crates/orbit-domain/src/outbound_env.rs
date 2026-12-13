//! The environment variables that carry the platform's outbound policy (#707), read by
//! `orbit_security::OutboundPolicy::from_env` in the API and in every worker.
//!
//! The launcher hands the ones set on it to each worker it starts, and a worker profile
//! may not set them: a profile is tenant configuration, and the policy is the operator's.

/// Policy variables, in the order they are handed on.
pub const OUTBOUND_POLICY_ENV: [&str; 3] = [
    "ORBIT_OUTBOUND_MODE",
    "ORBIT_OUTBOUND_ALLOW_PRIVATE",
    "ORBIT_OUTBOUND_ALLOWED_HOSTS",
];

/// The policy variables `read` returns a value for, to hand on to a started worker.
pub fn outbound_policy_env(read: impl Fn(&str) -> Option<String>) -> Vec<(String, String)> {
    OUTBOUND_POLICY_ENV
        .iter()
        .filter_map(|name| read(name).map(|value| (name.to_string(), value)))
        .collect()
}

/// Whether `name` is one of the policy variables.
pub fn is_outbound_policy_env(name: &str) -> bool {
    OUTBOUND_POLICY_ENV.contains(&name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hands_on_only_the_variables_that_are_set() {
        let env = outbound_policy_env(|name| match name {
            "ORBIT_OUTBOUND_MODE" => Some("allowlist".into()),
            "ORBIT_OUTBOUND_ALLOWED_HOSTS" => Some("gitlab.site.example".into()),
            _ => None,
        });
        assert_eq!(
            env,
            vec![
                ("ORBIT_OUTBOUND_MODE".to_string(), "allowlist".to_string()),
                (
                    "ORBIT_OUTBOUND_ALLOWED_HOSTS".to_string(),
                    "gitlab.site.example".to_string()
                ),
            ]
        );
        assert!(outbound_policy_env(|_| None).is_empty());
        assert!(is_outbound_policy_env("ORBIT_OUTBOUND_ALLOW_PRIVATE"));
        assert!(!is_outbound_policy_env("ORBIT_OUTBOUND"));
    }
}
