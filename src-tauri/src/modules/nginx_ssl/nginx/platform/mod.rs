//! Where nginx lives on this OS, and what it takes to make it serve DevsPro's site files.
//!
//! | | |
//! | --- | --- |
//! | `find_binary()` | Path to the nginx executable, or `None`. |
//! | `resolve_config_path()` | Turn what `nginx -V` reports into a path that can actually be opened. |
//! | `prefix_for()` | nginx's `-p`, where this OS needs one. |
//! | `wire_in_sites_ops()` | Every elevated operation needed to make nginx include our site files. |
//!
//! The last two exist because the Windows nginx distribution differs from every Linux
//! package in ways that aren't just a matter of paths: it is built with an empty
//! `--prefix=` and a *relative* `--conf-path=`, and it ships no `conf.d` directory nor an
//! include of one. See `windows.rs`.

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::*;

/// What only a Mac does: start, stop and reload a Homebrew nginx as the user.
#[cfg(target_os = "macos")]
pub mod macos;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;

/// The marker pair wrapping anything DevsPro adds to a config file it doesn't own, so it
/// can be found and replaced — or removed again — without disturbing a line around it.
pub const MARKER_BEGIN: &str = "# >>> devspro (do not edit this block manually) >>>";
pub const MARKER_END: &str = "# <<< devspro <<<";

/// The last-resort "ask the system where it is" lookup. Shared with every other tool this
/// app looks for — see `modules::tools`, which is also what keeps the Windows side from
/// picking a `where` match that Windows cannot actually execute.
pub(crate) fn which_nginx() -> Option<String> {
    crate::modules::tools::find("nginx")
}

/// Which of `names` — drop-in directories, relative to nginx.conf's folder — the config
/// text actually `include`s, first match in `names` order. Homebrew's stock nginx.conf
/// has `include servers/*;` inside `http{}` and no `conf.d`; a directory nothing includes
/// would make the sites silently vanish, so mere existence isn't enough. Comments are
/// skipped, and an absolute include of the same folder counts too.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn included_drop_in<'a>(config_text: &str, names: &[&'a str]) -> Option<&'a str> {
    let includes: Vec<&str> = config_text
        .lines()
        .map(|line| line.split('#').next().unwrap_or_default().trim())
        .filter_map(|line| {
            let rest = line.strip_prefix("include")?;
            rest.starts_with(char::is_whitespace).then(|| rest.trim())
        })
        .collect();
    names.iter().copied().find(|name| {
        includes.iter().any(|arg| {
            let arg = arg.trim_end_matches(';').trim().trim_matches(|c| c == '"' || c == '\'');
            arg.starts_with(&format!("{name}/")) || arg.contains(&format!("/{name}/"))
        })
    })
}

#[cfg(test)]
mod drop_in_tests {
    use super::included_drop_in;

    /// Homebrew's stock nginx.conf, trimmed to the lines that matter.
    const HOMEBREW: &str = "worker_processes  1;\nhttp {\n    include       mime.types;\n    #include conf.d/*.conf;\n    server {\n        listen       8080;\n    }\n    include servers/*;\n}\n";

    #[test]
    fn homebrew_layout_uses_its_servers_directory() {
        assert_eq!(included_drop_in(HOMEBREW, &["conf.d", "servers"]), Some("servers"));
    }

    #[test]
    fn a_commented_out_include_does_not_count() {
        assert_eq!(included_drop_in(HOMEBREW, &["conf.d"]), None);
    }

    #[test]
    fn conf_d_wins_when_both_are_included() {
        let text = "http {\n  include /etc/nginx/conf.d/*.conf;\n  include servers/*;\n}\n";
        assert_eq!(included_drop_in(text, &["conf.d", "servers"]), Some("conf.d"));
    }

    #[test]
    fn quoted_and_absolute_includes_count() {
        let text = "http {\n\tinclude \"/opt/local/etc/nginx/servers/*.conf\";\n}\n";
        assert_eq!(included_drop_in(text, &["conf.d", "servers"]), Some("servers"));
    }

    #[test]
    fn include_must_be_the_directive_not_a_prefix() {
        assert_eq!(included_drop_in("includes servers/*;\n", &["servers"]), None);
        assert_eq!(included_drop_in("http { }\n", &["conf.d", "servers"]), None);
    }
}
