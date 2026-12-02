//! The operations whose *implementation* is OS-specific, split per target. Everything
//! else in this binary — the allowed-prefix check, the marked-block editing, writing the
//! result file — is plain text and path work that behaves the same everywhere and stays
//! in `main.rs`.
//!
//! | | |
//! | --- | --- |
//! | `reload_nginx()` | Make a running nginx pick up the new config. |
//! | `reload_apache()` | The same for Apache (Unix only — the app restarts it itself on Windows). |
//! | `install_root_ca()` | Put the root CA where browsers will trust it. |
//! | `install_package()` | Install named packages with the manager the caller detected. |
//! | `fix_laravel_permissions()` | Give the PHP process write access to `storage/` and `bootstrap/cache/`. |
//! | `clear_windows_temp()` and the other Cleaner System-tab cleanups | Windows only; refused elsewhere. |
//! | `install_update()` | Install an update `main.rs` has verified: apt-get / rpm on Linux, the NSIS installer on Windows, a swapped `.app` bundle on macOS. |
//!
//! Each returns an `OpResult` rather than a `Result`, because a manifest records an
//! outcome per operation; and each is honest about doing nothing when there is nothing to
//! do on that OS, rather than reporting a success it didn't perform.
//!
//! `unix.rs` is the code this binary ran before the split, moved unchanged down to its
//! result messages — those messages reach the user, so rewording them would be a
//! behaviour change on the platform that already worked.

// macOS reuses the reloads from `unix` and brings its own everything else.
#[cfg(unix)]
#[cfg_attr(target_os = "macos", allow(dead_code))]
mod unix;
#[cfg(all(unix, not(target_os = "macos")))]
pub use unix::*;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::*;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;

/// The Memory module's `ServiceControl`, `DropCaches` and `ReclaimSwap` on Windows. On
/// Unix they are still the `systemctl` / `/proc/sys/vm` code in `main.rs`.
#[cfg(windows)]
mod windows_memory;
#[cfg(windows)]
pub use windows_memory::{drop_caches, reclaim_swap, service_control};
