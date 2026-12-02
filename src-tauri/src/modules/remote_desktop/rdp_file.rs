//! The `.rdp` file a saved connection becomes, for the clients that take one
//! instead of arguments: Windows' Remote Desktop Connection (`mstsc.rs`) and,
//! on macOS, Microsoft's Windows App (formerly Microsoft Remote Desktop).

use super::connections::RemoteDesktop;

/// Strips anything that would end an `.rdp` line early.
fn one_line(value: &str) -> String {
    value.chars().filter(|c| *c != '\r' && *c != '\n').collect()
}

/// `DOMAIN\user`, or just the user when there is no domain.
pub fn account(desktop: &RemoteDesktop) -> String {
    if desktop.domain.is_empty() {
        desktop.username.clone()
    } else {
        format!("{}\\{}", desktop.domain, desktop.username)
    }
}

/// The `.rdp` file for one connection. Pure, so the settings that decide how
/// the window behaves are pinned by tests.
pub fn rdp_file(desktop: &RemoteDesktop) -> String {
    let lines = [
        format!("full address:s:{}:{}", one_line(&desktop.host), desktop.port),
        format!("username:s:{}", one_line(&account(desktop))),
        // 2 is full screen, 1 a window.
        format!("screen mode id:i:{}", if desktop.fullscreen { 2 } else { 1 }),
        // Resize the remote desktop with the window, as FreeRDP's
        // /dynamic-resolution does on Linux.
        "dynamic resolution:i:1".to_string(),
        "redirectclipboard:i:1".to_string(),
        // Warn on an untrusted certificate rather than refuse: the client's own
        // dialog then lets the user accept it, the way FreeRDP's /cert:tofu does.
        "authentication level:i:2".to_string(),
        "prompt for credentials:i:0".to_string(),
    ];
    let mut out = lines.join("\r\n");
    out.push_str("\r\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn desktop(fullscreen: bool, domain: &str) -> RemoteDesktop {
        RemoteDesktop {
            id: "d".into(),
            name: "Office".into(),
            protocol: "rdp".into(),
            host: "pc.local".into(),
            port: 3390,
            username: "alice".into(),
            domain: domain.into(),
            view_only: false,
            scale: false,
            fullscreen,
            created_at: "now".into(),
        }
    }

    #[test]
    fn rdp_file_carries_address_account_and_window_mode() {
        let text = rdp_file(&desktop(false, "CORP"));
        let lines: Vec<&str> = text.split("\r\n").collect();
        assert!(lines.contains(&"full address:s:pc.local:3390"));
        assert!(lines.contains(&"username:s:CORP\\alice"));
        assert!(lines.contains(&"screen mode id:i:1"));
        assert!(text.ends_with("\r\n"));

        let full = rdp_file(&desktop(true, ""));
        assert!(full.contains("username:s:alice\r\n"));
        assert!(full.contains("screen mode id:i:2\r\n"));
    }

    #[test]
    fn rdp_file_cannot_be_given_extra_lines() {
        let mut d = desktop(false, "");
        d.username = "alice\r\nalternate shell:s:cmd".into();
        let text = rdp_file(&d);
        assert!(!text.lines().any(|l| l.starts_with("alternate shell")));
    }
}
