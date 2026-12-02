//! The PHP FastCGI backend a Laravel site talks to, per OS.
//!
//! | | |
//! | --- | --- |
//! | `list_available_versions()` | Every PHP a site could be pointed at, newest first. |
//! | `detect_default()` | What "system default" resolves to, or `None`. |
//! | `target_for_version()` | The `fastcgi_pass` value for one pinned version. |
//! | `install_hint()` | What to tell a user who has no usable PHP. |
//! | `missing_version_hint()` | Why a pinned version can't be used right now. |
//! | `cli_binary()` | The PHP CLI to run artisan with, matching a pinned version. |
//!
//! The contract deliberately returns whole `fastcgi_pass` values rather than socket paths:
//! Unix hands nginx `unix:/run/php/php8.3-fpm.sock` and Windows hands it
//! `127.0.0.1:9803`, and the renderer shouldn't have to know which world it's in.
//!
//! There is one semantic difference worth knowing about, documented at length in
//! `windows.rs`: on Unix, "available" means a pool is *running*, because starting one is
//! the system's job. On Windows nothing starts `php-cgi.exe`, so "available" means
//! installed, and `target_for_version` starts the listener itself.

//!
//! macOS sits between the two: "available" means running, as on Linux, but Homebrew's
//! pools listen on TCP (`127.0.0.1:9000` by default) rather than under `/run/php`, and a
//! pool that is installed but stopped may be started — as the user, with `brew services`
//! — when a site needs it. See `macos.rs`.

#[cfg(all(unix, not(target_os = "macos")))]
mod unix;
#[cfg(all(unix, not(target_os = "macos")))]
pub use unix::*;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::*;

/// The `listen =` value of a PHP-FPM pool config (`php-fpm.d/www.conf`): the last
/// uncommented assignment of exactly `listen`, not `listen.owner` and the like. `;` and
/// `#` start comments in these ini-style files.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn parse_listen(pool_conf: &str) -> Option<String> {
    pool_conf
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with(';') && !line.starts_with('#'))
        .filter_map(|line| {
            let (key, value) = line.split_once('=')?;
            (key.trim() == "listen").then(|| value.trim().trim_matches('"').to_string())
        })
        .filter(|value| !value.is_empty())
        .last()
}

/// A `listen` value as nginx's `fastcgi_pass` (and Apache's `fcgi://`) can reach it: a
/// socket path gets the `unix:` scheme, a bare port or a wildcard address is reached over
/// loopback.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn fastcgi_pass_for_listen(listen: &str) -> String {
    if listen.starts_with('/') {
        return format!("unix:{listen}");
    }
    if listen.chars().all(|c| c.is_ascii_digit()) {
        return format!("127.0.0.1:{listen}");
    }
    match listen.rsplit_once(':') {
        Some((host, port)) if matches!(host, "0.0.0.0" | "[::]" | "*" | "localhost" | "[::1]") => {
            format!("127.0.0.1:{port}")
        }
        _ => listen.to_string(),
    }
}

/// The `X.Y` PHP version of a Homebrew keg path, e.g. `8.3` for
/// `/opt/homebrew/Cellar/php@8.3/8.3.19/sbin/php-fpm` or `8.4` for
/// `/opt/homebrew/Cellar/php/8.4.5`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn keg_php_version(path: &str) -> Option<String> {
    let (_, rest) = path.split_once("/Cellar/")?;
    let mut parts = rest.split('/');
    let keg = parts.next()?;
    if keg != "php" && !keg.starts_with("php@") {
        return None;
    }
    let version = parts.next()?;
    let mut numbers = version.split('.');
    let major = numbers.next().filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()))?;
    let minor = numbers.next().map(|s| s.chars().take_while(char::is_ascii_digit).collect::<String>())?;
    (!minor.is_empty()).then(|| format!("{major}.{minor}"))
}

#[cfg(test)]
mod pool_tests {
    use super::*;

    /// Homebrew's stock www.conf, trimmed: the default, a commented alternative, and the
    /// `listen.*` keys that must not be mistaken for it.
    const WWW_CONF: &str = "[www]\nuser = _www\n; listen = /tmp/php.sock\nlisten = 127.0.0.1:9000\n;listen.owner = _www\nlisten.allowed_clients = 127.0.0.1\n";

    #[test]
    fn reads_homebrews_default_listen() {
        assert_eq!(parse_listen(WWW_CONF).as_deref(), Some("127.0.0.1:9000"));
    }

    #[test]
    fn the_last_assignment_wins_and_comments_are_skipped() {
        let conf = format!("{WWW_CONF}listen = /opt/homebrew/var/run/php-fpm.sock\n# listen = 9999\n");
        assert_eq!(parse_listen(&conf).as_deref(), Some("/opt/homebrew/var/run/php-fpm.sock"));
        assert_eq!(parse_listen("[www]\n;listen = 9000\n"), None);
    }

    #[test]
    fn listen_values_become_reachable_fastcgi_targets() {
        assert_eq!(fastcgi_pass_for_listen("127.0.0.1:9000"), "127.0.0.1:9000");
        assert_eq!(fastcgi_pass_for_listen("9001"), "127.0.0.1:9001");
        assert_eq!(fastcgi_pass_for_listen("[::]:9002"), "127.0.0.1:9002");
        assert_eq!(fastcgi_pass_for_listen("0.0.0.0:9003"), "127.0.0.1:9003");
        assert_eq!(fastcgi_pass_for_listen("/tmp/php-fpm.sock"), "unix:/tmp/php-fpm.sock");
    }

    #[test]
    fn keg_paths_name_their_php_version() {
        assert_eq!(keg_php_version("/opt/homebrew/Cellar/php@8.3/8.3.19/sbin/php-fpm").as_deref(), Some("8.3"));
        assert_eq!(keg_php_version("/usr/local/Cellar/php/8.4.5_1").as_deref(), Some("8.4"));
        assert_eq!(keg_php_version("/opt/homebrew/Cellar/nginx/1.27.3/bin/nginx"), None);
        assert_eq!(keg_php_version("/usr/sbin/php-fpm"), None);
    }
}

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;
