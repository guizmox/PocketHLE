//! Colors reads the Gizmondo shell registry before making its first HTTP call.
//! Identity belongs to the persisted device, not to each game/process launch.
use crate::{
    registry::{Registry, RegistryValue},
    KernelState,
};

pub fn configure(state: &mut KernelState, endpoint: &str, terminal: &str) -> Result<(), String> {
    state.internet.set_colors_endpoint(endpoint).map_err(|_| {
        "Invalid Colors server URL: use http://host:port or https://host:port".to_owned()
    })?;
    configure_identity(&mut state.registry, terminal)
}

fn configure_identity(registry: &mut Registry, terminal: &str) -> Result<(), String> {
    if !terminal.is_empty()
        && (terminal.len() > 128
            || !terminal
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)))
    {
        return Err("Colors player ID must contain 1..128 letters, digits, '-', '_' or '.'".into());
    }
    let existing = registry.value(r"HKLM\GTShell", "TerminalID");
    let selected = if !terminal.is_empty() {
        Some(terminal.to_owned())
    } else if matches!(existing, Some(RegistryValue::Sz(ref value)) if !value.is_empty()) {
        None
    } else {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_nanos();
        Some(format!("PHLE-{stamp:x}-{:x}", std::process::id()))
    };
    if let Some(value) = selected {
        if !registry.set_value(r"HKLM\GTShell", "TerminalID", RegistryValue::Sz(value)) {
            return Err("Insufficient device RAM for Colors player identity".into());
        }
    }
    // Colors f41e4 extracts the host between the URL's second and third
    // slash. A bare hostname silently becomes an empty InternetConnectW host.
    // Restore the default when no GNS is configured, including persisted blank
    // strings and the previous bare-host seed.
    let needs_default = match registry.value(r"HKLM\GTShell", "GNS") {
        None => true,
        Some(RegistryValue::Sz(value)) => {
            value.trim().is_empty() || value == "us.mygiz.gizmondo.com"
        }
        _ => false,
    };
    if needs_default
        && !registry.set_value(
            r"HKLM\GTShell",
            "GNS",
            RegistryValue::Sz("http://us.mygiz.gizmondo.com/".into()),
        )
    {
        return Err("Insufficient device RAM for Gizmondo network settings".into());
    }
    registry
        .flush()
        .map_err(|e| format!("Cannot save Colors player identity: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gns_seed_repairs_blank_and_legacy_values_and_preserves_a_custom_url() {
        let mut registry = Registry::default();
        for value in ["", " \t", "us.mygiz.gizmondo.com"] {
            registry.set_value(r"HKLM\GTShell", "GNS", RegistryValue::Sz(value.into()));
            configure_identity(&mut registry, "Player-A").unwrap();
            assert_eq!(
                registry.value(r"HKLM\GTShell", "GNS"),
                Some(RegistryValue::Sz("http://us.mygiz.gizmondo.com/".into())),
                "initial GNS value: {value:?}"
            );
        }
        registry.set_value(
            r"HKLM\GTShell",
            "GNS",
            RegistryValue::Sz("https://custom.example/".into()),
        );
        configure_identity(&mut registry, "Player-A").unwrap();
        assert_eq!(
            registry.value(r"HKLM\GTShell", "GNS"),
            Some(RegistryValue::Sz("https://custom.example/".into()))
        );
    }
    #[test]
    fn repeated_launch_keeps_identity_and_explicit_player_override_is_persisted() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("registry-gizmondo.json");
        let mut registry = Registry::default();
        registry.configure_persistence(&path).unwrap();
        configure_identity(&mut registry, "").unwrap();
        let first = registry.value(r"HKLM\GTShell", "TerminalID");
        configure_identity(&mut registry, "").unwrap();
        assert_eq!(registry.value(r"HKLM\GTShell", "TerminalID"), first);
        configure_identity(&mut registry, "Player-B").unwrap();
        assert_eq!(
            registry.value(r"HKLM\GTShell", "TerminalID"),
            Some(RegistryValue::Sz("Player-B".into()))
        );
        let mut reloaded = Registry::default();
        reloaded.configure_persistence(&path).unwrap();
        assert_eq!(
            reloaded.value(r"HKLM\GTShell", "TerminalID"),
            Some(RegistryValue::Sz("Player-B".into()))
        );
        assert!(configure_identity(&mut reloaded, "invalid/id").is_err());
        let mut another = Registry::default();
        configure_identity(&mut another, "").unwrap();
        assert_ne!(another.value(r"HKLM\GTShell", "TerminalID"), first);
    }
}
