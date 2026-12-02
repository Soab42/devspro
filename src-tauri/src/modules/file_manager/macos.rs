//! macOS: the Trash, the volumes under `/Volumes`, Quick Look thumbnails,
//! the terminal apps in `/Applications` and account names from Directory
//! Services.
//!
//! Everything shells out to tools every Mac ships (`diskutil`, `qlmanage`,
//! `open`, `osascript`) or calls libc; nothing needs a framework binding.
//!
//! The parsing (`diskutil`'s plists, Finder's duplicate names, which
//! terminal to launch) is plain Rust and compiled everywhere so its tests run
//! on every OS; only the parts that touch the system are macOS-only.

#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use super::devices::Device;
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------------------
// Property lists
// ---------------------------------------------------------------------------

/// A value of an XML property list, as `diskutil … -plist` prints them.
/// Dates, data and reals are kept only as their text.
#[derive(Debug, Clone, PartialEq)]
pub enum Plist {
    Dict(Vec<(String, Plist)>),
    Array(Vec<Plist>),
    Str(String),
    Int(i64),
    Bool(bool),
}

impl Plist {
    pub fn get(&self, key: &str) -> Option<&Plist> {
        match self {
            Plist::Dict(pairs) => pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn str(&self, key: &str) -> Option<&str> {
        match self.get(key)? {
            Plist::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn int(&self, key: &str) -> Option<i64> {
        match self.get(key)? {
            Plist::Int(n) => Some(*n),
            _ => None,
        }
    }

    pub fn bool(&self, key: &str) -> Option<bool> {
        match self.get(key)? {
            Plist::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn array(&self, key: &str) -> &[Plist] {
        match self.get(key) {
            Some(Plist::Array(items)) => items,
            _ => &[],
        }
    }
}

#[derive(Debug, PartialEq)]
enum Token {
    Open(String),
    Close(String),
    Empty(String),
    Text(String),
}

fn unescape_xml(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// Tags and the text directly inside an element; the whitespace between
/// elements, the XML declaration, the doctype and comments are dropped.
fn tokenize(xml: &str) -> Vec<Token> {
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find('<') {
        let text = &rest[..start];
        if matches!(out.last(), Some(Token::Open(_))) && !text.is_empty() {
            out.push(Token::Text(unescape_xml(text)));
        }
        let after = &rest[start + 1..];
        let Some(end) = after.find('>') else { break };
        let tag = after[..end].trim();
        rest = &after[end + 1..];
        if tag.starts_with('?') || tag.starts_with('!') {
            continue;
        }
        let name_of = |t: &str| t.split_whitespace().next().unwrap_or("").to_string();
        if let Some(closing) = tag.strip_prefix('/') {
            out.push(Token::Close(name_of(closing)));
        } else if let Some(empty) = tag.strip_suffix('/') {
            out.push(Token::Empty(name_of(empty)));
        } else {
            out.push(Token::Open(name_of(tag)));
        }
    }
    out
}

fn parse_value(tokens: &[Token], i: &mut usize) -> Option<Plist> {
    let token = tokens.get(*i)?;
    *i += 1;
    match token {
        Token::Empty(name) => Some(match name.as_str() {
            "dict" => Plist::Dict(Vec::new()),
            "array" => Plist::Array(Vec::new()),
            "true" => Plist::Bool(true),
            "false" => Plist::Bool(false),
            _ => Plist::Str(String::new()),
        }),
        Token::Open(name) if name == "dict" => {
            let mut pairs = Vec::new();
            loop {
                match tokens.get(*i)? {
                    Token::Close(c) if c == "dict" => {
                        *i += 1;
                        return Some(Plist::Dict(pairs));
                    }
                    Token::Open(k) if k == "key" => {
                        *i += 1;
                        let key = match tokens.get(*i)? {
                            Token::Text(t) => {
                                *i += 1;
                                t.clone()
                            }
                            _ => String::new(),
                        };
                        match tokens.get(*i)? {
                            Token::Close(c) if c == "key" => *i += 1,
                            _ => return None,
                        }
                        let value = parse_value(tokens, i)?;
                        pairs.push((key, value));
                    }
                    Token::Empty(k) if k == "key" => {
                        *i += 1;
                        let value = parse_value(tokens, i)?;
                        pairs.push((String::new(), value));
                    }
                    _ => return None,
                }
            }
        }
        Token::Open(name) if name == "array" => {
            let mut items = Vec::new();
            loop {
                if let Token::Close(c) = tokens.get(*i)? {
                    if c == "array" {
                        *i += 1;
                        return Some(Plist::Array(items));
                    }
                    return None;
                }
                items.push(parse_value(tokens, i)?);
            }
        }
        Token::Open(name) if name == "plist" => {
            let value = parse_value(tokens, i)?;
            if matches!(tokens.get(*i), Some(Token::Close(c)) if c == "plist") {
                *i += 1;
            }
            Some(value)
        }
        Token::Open(name) => {
            let text = match tokens.get(*i)? {
                Token::Text(t) => {
                    *i += 1;
                    t.clone()
                }
                _ => String::new(),
            };
            match tokens.get(*i)? {
                Token::Close(c) if c == name => *i += 1,
                _ => return None,
            }
            Some(match name.as_str() {
                "integer" => text.trim().parse().map(Plist::Int).unwrap_or(Plist::Str(text)),
                _ => Plist::Str(text),
            })
        }
        _ => None,
    }
}

/// The root value of an XML plist; None when it is not one.
pub fn parse_plist(xml: &str) -> Option<Plist> {
    let tokens = tokenize(xml);
    let mut i = 0;
    parse_value(&tokens, &mut i)
}

// ---------------------------------------------------------------------------
// Volumes
// ---------------------------------------------------------------------------

/// What `diskutil info -plist <mount point>` says about one mounted volume,
/// reduced to the sidebar's needs.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct VolumeInfo {
    pub device: Option<String>,
    pub uuid: Option<String>,
    pub name: Option<String>,
    pub kind: &'static str,
    pub ejectable: bool,
}

/// The sidebar kind and ejectability of a volume from its `diskutil info`.
/// External, removable or disk-image volumes can be ejected; an internal
/// fixed disk is a plain drive that can only be unmounted.
pub fn volume_info(info: &Plist) -> VolumeInfo {
    let flag = |k: &str| info.bool(k).unwrap_or(false);
    let protocol = info.str("BusProtocol").unwrap_or("");
    let optical = info.get("OpticalMediaType").is_some() || info.get("OpticalDeviceType").is_some();
    let disk_image = protocol == "Disk Image" || info.str("VirtualOrPhysical") == Some("Virtual") && !flag("Internal");
    let external = !info.bool("Internal").unwrap_or(true)
        || flag("RemovableMediaOrExternalDevice")
        || flag("Removable")
        || flag("RemovableMedia");
    let kind = if optical {
        "disc"
    } else if disk_image {
        "drive"
    } else if external || protocol == "USB" {
        "usb"
    } else {
        "drive"
    };
    VolumeInfo {
        device: info.str("DeviceIdentifier").map(str::to_string),
        uuid: info.str("VolumeUUID").filter(|u| !u.is_empty()).map(str::to_string),
        name: info.str("VolumeName").filter(|n| !n.is_empty()).map(str::to_string),
        kind,
        ejectable: optical || disk_image || external || flag("Ejectable"),
    }
}

/// A network filesystem, by the `f_fstypename` `statfs` reports.
pub fn is_network_fs(fstype: &str) -> bool {
    matches!(fstype, "smbfs" | "afpfs" | "nfs" | "webdav" | "ftp" | "cifs")
}

/// The sidebar entry for one mounted folder under `/Volumes`. `info` is None
/// for what `diskutil` does not know (a network share, a FUSE mount).
pub fn mounted_device(path: &str, info: Option<&VolumeInfo>, fstype: &str, free: Option<u64>) -> Device {
    let label = Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_string());
    let target = format!("path:{path}");
    match info {
        Some(v) => Device {
            id: v.uuid.clone().or_else(|| v.device.clone()).unwrap_or_else(|| path.to_string()),
            label: v.name.clone().unwrap_or(label),
            kind: v.kind.to_string(),
            path: Some(path.to_string()),
            mount: None,
            unmount: Some(target.clone()),
            eject: v.ejectable.then_some(target),
            free,
        },
        None => Device {
            id: path.to_string(),
            label,
            kind: if is_network_fs(fstype) { "network" } else { "drive" }.to_string(),
            path: Some(path.to_string()),
            mount: None,
            unmount: Some(target.clone()),
            // A share has no medium; unmounting it is the whole gesture.
            eject: None,
            free,
        },
    }
}

/// Partitions that never hold the user's files: boot, recovery and APFS
/// container partitions (their volumes are listed under the synthesized disk).
fn system_content(content: &str) -> bool {
    content == "EFI"
        || content.starts_with("Apple_APFS")
        || content == "Apple_Boot"
        || content == "Apple_partition_map"
        || content == "Apple_Free"
        || content == "Microsoft Reserved"
}

/// The volumes `diskutil list -plist external` knows of that are not mounted
/// right now, so a stick the user unmounted can be mounted again.
pub fn unmounted_volumes(list: &Plist) -> Vec<Device> {
    let mut out = Vec::new();
    for disk in list.array("AllDisksAndPartitions") {
        let whole = disk.str("DeviceIdentifier").unwrap_or("");
        let parts: Vec<&Plist> = disk.array("Partitions").iter().chain(disk.array("APFSVolumes")).collect();
        // A stick formatted without a partition table is one volume itself.
        let volumes: Vec<&Plist> = if parts.is_empty() { vec![disk] } else { parts };
        for v in volumes {
            let Some(id) = v.str("DeviceIdentifier").filter(|d| valid_disk_id(d)) else { continue };
            let Some(name) = v.str("VolumeName").filter(|n| !n.is_empty()) else { continue };
            let mounted = v.str("MountPoint").is_some_and(|m| !m.is_empty());
            if mounted || system_content(v.str("Content").unwrap_or("")) || v.bool("OSInternal") == Some(true) {
                continue;
            }
            out.push(Device {
                id: v.str("VolumeUUID").filter(|u| !u.is_empty()).unwrap_or(id).to_string(),
                label: name.to_string(),
                kind: "usb".into(),
                path: None,
                mount: Some(format!("device:{id}")),
                unmount: None,
                eject: valid_disk_id(whole).then(|| format!("device:{whole}")),
                free: None,
            });
        }
    }
    out
}

/// `disk4`, `disk4s2`: the only device names `diskutil` is handed.
pub fn valid_disk_id(id: &str) -> bool {
    let Some(rest) = id.strip_prefix("disk") else { return false };
    let mut parts = rest.split('s');
    let digits = |p: Option<&str>| p.is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
    if !digits(parts.next()) {
        return false;
    }
    parts.all(|p| digits(Some(p)))
}

/// A mounted volume's folder: directly under `/Volumes`, no `..`.
pub fn valid_volume_path(path: &str) -> bool {
    let p = Path::new(path);
    p.parent() == Some(Path::new("/Volumes"))
        && p.components().all(|c| matches!(c, std::path::Component::RootDir | std::path::Component::Normal(_)))
}

/// The `diskutil` argv for a sidebar action, or None for anything else.
pub fn diskutil_args(action: &str, how: &str, location: &str) -> Option<Vec<String>> {
    let verb = match (action, how) {
        ("mount", "device") if valid_disk_id(location) => "mount",
        ("unmount", "path") if valid_volume_path(location) => "unmount",
        ("eject", "path") if valid_volume_path(location) => "eject",
        ("eject", "device") if valid_disk_id(location) => "eject",
        _ => return None,
    };
    Some(vec![verb.to_string(), location.to_string()])
}

#[cfg(target_os = "macos")]
mod sys {
    use super::*;
    use crate::modules::file_manager::process;
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    use std::time::Duration;

    const LIST_TIMEOUT: Duration = Duration::from_secs(10);
    const ACTION_TIMEOUT: Duration = Duration::from_secs(60);

    fn c_path(path: &Path) -> Option<CString> {
        CString::new(path.as_os_str().as_bytes()).ok()
    }

    /// The filesystem type name (`apfs`, `msdos`, `smbfs`, ...).
    fn fs_type(path: &Path) -> String {
        let Some(c) = c_path(path) else { return String::new() };
        let mut st: libc::statfs = unsafe { std::mem::zeroed() };
        // SAFETY: `c` is NUL-terminated and `st` a valid out-pointer.
        if unsafe { libc::statfs(c.as_ptr(), &mut st) } != 0 {
            return String::new();
        }
        // SAFETY: the kernel NUL-terminates f_fstypename.
        unsafe { std::ffi::CStr::from_ptr(st.f_fstypename.as_ptr()) }.to_string_lossy().into_owned()
    }

    fn free_bytes(path: &Path) -> Option<u64> {
        let c = c_path(path)?;
        let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
        // SAFETY: `c` is NUL-terminated and `st` a valid out-pointer.
        if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
            return None;
        }
        Some((st.f_bavail as u64).saturating_mul(st.f_frsize as u64))
    }

    fn diskutil_plist(args: &[&str]) -> Option<Plist> {
        process::run("diskutil", args, None, None, LIST_TIMEOUT).ok().and_then(|xml| parse_plist(&xml))
    }

    /// Every volume mounted under `/Volumes`, then the external ones that
    /// are not. The startup disk's entry there is a symlink to `/` and is
    /// left out: it is "Computer" in the places list already.
    pub fn devices() -> Vec<Device> {
        use crate::modules::fs_compat::MetadataExt;
        let volumes = Path::new("/Volumes");
        let Ok(top) = std::fs::metadata(volumes) else { return Vec::new() };
        let mut out = Vec::new();
        let mut entries: Vec<_> = std::fs::read_dir(volumes).map(|rd| rd.flatten().collect()).unwrap_or_default();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || name.starts_with("com.apple.") {
                continue;
            }
            let path = entry.path();
            let Ok(lmeta) = std::fs::symlink_metadata(&path) else { continue };
            // Only real mount points: a leftover empty folder shares /Volumes' device.
            if lmeta.file_type().is_symlink() || !lmeta.is_dir() || lmeta.dev() == top.dev() {
                continue;
            }
            let shown = path.to_string_lossy().into_owned();
            let info = diskutil_plist(&["info", "-plist", &shown]).map(|p| volume_info(&p));
            out.push(mounted_device(&shown, info.as_ref(), &fs_type(&path), free_bytes(&path)));
        }
        if let Some(list) = diskutil_plist(&["list", "-plist", "external"]) {
            out.extend(unmounted_volumes(&list));
        }
        out
    }

    pub fn device_action(action: &str, how: &str, location: &str, target: &str) -> Result<String, String> {
        let args = diskutil_args(action, how, location).ok_or_else(|| format!("cannot {action} {target}"))?;
        process::run("diskutil", &args, None, None, ACTION_TIMEOUT)?;
        Ok(match action {
            "mount" => "Mounted".into(),
            "unmount" => "Unmounted".into(),
            _ => "Safe to remove".into(),
        })
    }

    // -----------------------------------------------------------------------
    // Accounts
    // -----------------------------------------------------------------------

    /// `getpwuid_r`/`getgrgid_r` with a growing buffer: Directory Services
    /// answers for local, mobile and network accounts alike, which
    /// `/etc/passwd` on a Mac does not list.
    fn lookup(id: u32, user: bool) -> Option<String> {
        let mut size = 1024usize;
        loop {
            let mut buf = vec![0 as libc::c_char; size];
            let (rc, name) = if user {
                let mut pwd: libc::passwd = unsafe { std::mem::zeroed() };
                let mut result: *mut libc::passwd = std::ptr::null_mut();
                // SAFETY: every pointer is valid for the call; `buf` outlives
                // the read of `pw_name` below.
                let rc = unsafe { libc::getpwuid_r(id, &mut pwd, buf.as_mut_ptr(), buf.len(), &mut result) };
                let name = (!result.is_null() && !pwd.pw_name.is_null())
                    // SAFETY: a found entry's name points into `buf`, NUL-terminated.
                    .then(|| unsafe { std::ffi::CStr::from_ptr(pwd.pw_name) }.to_string_lossy().into_owned());
                (rc, name)
            } else {
                let mut grp: libc::group = unsafe { std::mem::zeroed() };
                let mut result: *mut libc::group = std::ptr::null_mut();
                // SAFETY: as above.
                let rc = unsafe { libc::getgrgid_r(id, &mut grp, buf.as_mut_ptr(), buf.len(), &mut result) };
                let name = (!result.is_null() && !grp.gr_name.is_null())
                    // SAFETY: as above.
                    .then(|| unsafe { std::ffi::CStr::from_ptr(grp.gr_name) }.to_string_lossy().into_owned());
                (rc, name)
            };
            if rc == libc::ERANGE && size < 1 << 20 {
                size *= 4;
                continue;
            }
            return name;
        }
    }

    pub fn user_name(uid: u32) -> Option<String> {
        lookup(uid, true)
    }

    pub fn group_name(gid: u32) -> Option<String> {
        lookup(gid, false)
    }

    // -----------------------------------------------------------------------
    // Opening things
    // -----------------------------------------------------------------------

    /// `open`: Launch Services picks the app, as a double-click in Finder.
    pub fn open(target: &str, path: &str) -> Result<(), String> {
        process::run("open", &[target], None, None, Duration::from_secs(20))
            .map(|_| ())
            .map_err(|e| format!("could not open {path}: {e}"))
    }

    /// Whether an app bundle is installed where Launch Services looks first.
    pub fn app_installed(app: &str) -> bool {
        let bundle = format!("{app}.app");
        let home = super::super::home_dir().ok();
        [Some(PathBuf::from("/Applications")), Some(PathBuf::from("/System/Applications/Utilities")), Some(PathBuf::from("/Applications/Utilities")), home.map(|h| h.join("Applications"))]
            .into_iter()
            .flatten()
            .any(|dir| dir.join(&bundle).is_dir())
    }

    // -----------------------------------------------------------------------
    // Thumbnails
    // -----------------------------------------------------------------------

    /// Quick Look renders anything Finder can preview (images, video, PDF):
    /// `qlmanage -t` writes `<file name>.png` into the output folder, which
    /// is moved to `out`.
    pub fn quicklook_thumbnail(input: &Path, out: &Path, size: u32) -> bool {
        let Some(name) = input.file_name() else { return false };
        let Some(parent) = out.parent() else { return false };
        let work = parent.join(format!("ql-{}", uuid::Uuid::new_v4()));
        if std::fs::create_dir_all(&work).is_err() {
            return false;
        }
        let size = size.to_string();
        let args = [
            "-t".as_ref(),
            "-s".as_ref(),
            size.as_ref(),
            "-o".as_ref(),
            work.as_os_str(),
            input.as_os_str(),
        ];
        let ran = process::run::<&std::ffi::OsStr>("qlmanage", &args, None, None, Duration::from_secs(20)).is_ok();
        let mut produced = name.to_os_string();
        produced.push(".png");
        let ok = ran && std::fs::rename(work.join(&produced), out).is_ok();
        let _ = std::fs::remove_dir_all(&work);
        ok && out.is_file()
    }

    // -----------------------------------------------------------------------
    // Trash
    // -----------------------------------------------------------------------

    /// `rename` that never replaces: macOS's `renamex_np(RENAME_EXCL)`.
    /// The Trash cannot be listed without Full Disk Access, so "is that name
    /// free?" cannot be asked beforehand; the kernel answers it instead.
    pub fn rename_exclusive(from: &Path, to: &Path) -> std::io::Result<()> {
        let (Some(f), Some(t)) = (c_path(from), c_path(to)) else {
            return Err(std::io::Error::from(std::io::ErrorKind::InvalidInput));
        };
        // SAFETY: both are NUL-terminated paths that outlive the call.
        if unsafe { libc::renamex_np(f.as_ptr(), t.as_ptr(), libc::RENAME_EXCL) } == 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }

    /// The Trash for `path`: `~/.Trash` on the home volume, otherwise the
    /// volume's own `.Trashes/<uid>`, created as Finder would.
    fn trash_dir(path: &Path, home: &Path) -> Option<PathBuf> {
        use crate::modules::fs_compat::MetadataExt;
        use std::os::unix::fs::PermissionsExt;
        let dev = std::fs::symlink_metadata(path).ok()?.dev();
        let home_dev = std::fs::metadata(home).ok()?.dev();
        if dev == home_dev {
            return Some(home.join(".Trash"));
        }
        // The highest ancestor still on the item's device is the volume root.
        let mut root = path.parent()?;
        while let Some(up) = root.parent() {
            if std::fs::metadata(up).map(|m| m.dev()).ok() != Some(dev) {
                break;
            }
            root = up;
        }
        let trashes = root.join(".Trashes");
        if !trashes.is_dir() {
            std::fs::create_dir(&trashes).ok()?;
            let _ = std::fs::set_permissions(&trashes, std::fs::Permissions::from_mode(0o1333));
        }
        // SAFETY: getuid cannot fail.
        let mine = trashes.join(unsafe { libc::getuid() }.to_string());
        if !mine.is_dir() {
            std::fs::create_dir(&mine).ok()?;
            let _ = std::fs::set_permissions(&mine, std::fs::Permissions::from_mode(0o700));
        }
        Some(mine)
    }

    /// Asks Finder to do it: the fallback for a volume whose Trash we could
    /// not reach. The path travels as an argument, never inside the script.
    /// The first use asks the user to let DevsPro control Finder.
    fn finder_delete(path: &Path) -> Result<(), String> {
        let args = [
            "-e".as_ref(),
            "on run argv".as_ref(),
            "-e".as_ref(),
            "tell application \"Finder\" to delete (POSIX file (item 1 of argv) as alias)".as_ref(),
            "-e".as_ref(),
            "end run".as_ref(),
            path.as_os_str(),
        ];
        process::run::<&std::ffi::OsStr>("osascript", &args, None, None, Duration::from_secs(60))
            .map(|_| ())
            .map_err(|e| format!("could not move {} to the Trash: {e}", path.display()))
    }

    pub fn move_to_trash(path: &Path) -> Result<(), String> {
        let home = super::super::home_dir()?;
        if let Some(trash) = trash_dir(path, &home) {
            match super::trash_into(path, &trash, rename_exclusive) {
                Ok(_) => return Ok(()),
                // Another device after all (a firmlink, a bind): Finder copes.
                Err(e) if e.raw_os_error() == Some(libc::EXDEV) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound && std::fs::symlink_metadata(path).is_err() => {
                    return Err(format!("{} does not exist", path.display()));
                }
                Err(_) => {}
            }
        }
        finder_delete(path)
    }
}

#[cfg(target_os = "macos")]
pub use sys::*;

// ---------------------------------------------------------------------------
// Trash naming
// ---------------------------------------------------------------------------

/// Finder's name for the `n`th item of one name in a folder: `report 2.pdf`,
/// `photos 3`, `.env 2`.
pub fn finder_copy_name(base: &str, n: u32) -> String {
    if n < 2 {
        return base.to_string();
    }
    match base.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() && !ext.contains(' ') => format!("{stem} {n}.{ext}"),
        _ => format!("{base} {n}"),
    }
}

/// Moves `path` into `trash` under its own name, or Finder's numbered one
/// when that is taken. `rename` must refuse to replace (EEXIST) rather than
/// overwrite. Returns where it landed.
pub fn trash_into(
    path: &Path,
    trash: &Path,
    rename: impl Fn(&Path, &Path) -> std::io::Result<()>,
) -> std::io::Result<PathBuf> {
    let base = path
        .file_name()
        .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::InvalidInput))?
        .to_string_lossy()
        .into_owned();
    for n in 1..10_000 {
        let target = trash.join(finder_copy_name(&base, n));
        match rename(path, &target) {
            Ok(()) => return Ok(target),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            // Some filesystems report a taken directory name as ENOTEMPTY.
            Err(e) if e.kind() == std::io::ErrorKind::DirectoryNotEmpty => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists))
}

// ---------------------------------------------------------------------------
// Terminals
// ---------------------------------------------------------------------------

/// Terminal apps by bundle name, in the order they are preferred: a
/// third-party terminal someone installed is the one they use; Terminal is
/// always there to fall back on.
pub const MAC_TERMINALS: &[&str] = &["iTerm", "Warp", "Ghostty", "WezTerm", "kitty", "Alacritty", "Terminal"];

/// The argv that opens `app` in `dir`. `open -a` hands the folder to apps
/// that open folders as new windows; the rest take their own directory flag.
pub fn mac_terminal_command(app: &str, dir: &str) -> Vec<String> {
    let s = |v: &[&str]| v.iter().map(|a| a.to_string()).collect::<Vec<_>>();
    match app {
        "Ghostty" => s(&["open", "-na", "Ghostty", "--args", &format!("--working-directory={dir}")]),
        "WezTerm" => s(&["open", "-na", "WezTerm", "--args", "start", "--cwd", dir]),
        "kitty" => s(&["open", "-na", "kitty", "--args", "--directory", dir]),
        "Alacritty" => s(&["open", "-na", "Alacritty", "--args", "--working-directory", dir]),
        other => s(&["open", "-a", other, dir]),
    }
}

/// The first installed terminal, `$TERMINAL` first when it names one of
/// ours or any installed app.
pub fn mac_terminal_argv(dir: &str, preferred: Option<&str>, installed: &dyn Fn(&str) -> bool) -> Vec<String> {
    let preferred = preferred.map(str::trim).filter(|t| !t.is_empty()).map(|t| {
        // `$TERMINAL` may be a bundle name, a path to one, or a CLI name.
        let t = t.trim_end_matches('/').rsplit('/').next().unwrap_or(t).trim_end_matches(".app");
        MAC_TERMINALS.iter().find(|k| k.eq_ignore_ascii_case(t)).map(|k| k.to_string()).unwrap_or_else(|| t.to_string())
    });
    let app = preferred
        .into_iter()
        .chain(MAC_TERMINALS.iter().map(|s| s.to_string()))
        .find(|a| installed(a))
        .unwrap_or_else(|| "Terminal".to_string());
    mac_terminal_command(&app, dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Trimmed from `diskutil info -plist /Volumes/STICK` on a USB stick.
    const USB_INFO: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Bootable</key>
	<false/>
	<key>BusProtocol</key>
	<string>USB</string>
	<key>DeviceIdentifier</key>
	<string>disk4s1</string>
	<key>Ejectable</key>
	<true/>
	<key>FreeSpace</key>
	<integer>15634726912</integer>
	<key>Internal</key>
	<false/>
	<key>MountPoint</key>
	<string>/Volumes/STICK</string>
	<key>RemovableMediaOrExternalDevice</key>
	<true/>
	<key>VolumeName</key>
	<string>STICK &amp; CO</string>
	<key>VolumeUUID</key>
	<string>0E239BC6-F960-3107-89CF-1C97F78BB46B</string>
	<key>Writable</key>
	<true/>
</dict>
</plist>
"#;

    const INTERNAL_INFO: &str = r#"<plist version="1.0"><dict>
<key>BusProtocol</key><string>Apple Fabric</string>
<key>DeviceIdentifier</key><string>disk3s7</string>
<key>Ejectable</key><false/>
<key>Internal</key><true/>
<key>RemovableMediaOrExternalDevice</key><false/>
<key>VolumeName</key><string>Data2</string>
<key>VolumeUUID</key><string></string>
<key>APFSPhysicalStores</key><array><dict><key>APFSPhysicalStore</key><string>disk0s2</string></dict></array>
</dict></plist>"#;

    const DMG_INFO: &str = r#"<plist version="1.0"><dict>
<key>BusProtocol</key><string>Disk Image</string>
<key>DeviceIdentifier</key><string>disk6s1</string>
<key>Ejectable</key><true/>
<key>Internal</key><false/>
<key>VolumeName</key><string>Installer</string>
</dict></plist>"#;

    /// Trimmed from `diskutil list -plist external`: a USB disk with an EFI
    /// partition, a mounted and an unmounted volume, and an APFS disk whose
    /// one volume is unmounted.
    const LIST: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
	<key>AllDisks</key>
	<array><string>disk4</string><string>disk4s1</string></array>
	<key>AllDisksAndPartitions</key>
	<array>
		<dict>
			<key>Content</key><string>GUID_partition_scheme</string>
			<key>DeviceIdentifier</key><string>disk4</string>
			<key>OSInternal</key><false/>
			<key>Partitions</key>
			<array>
				<dict>
					<key>Content</key><string>EFI</string>
					<key>DeviceIdentifier</key><string>disk4s1</string>
					<key>VolumeName</key><string>EFI</string>
				</dict>
				<dict>
					<key>Content</key><string>Microsoft Basic Data</string>
					<key>DeviceIdentifier</key><string>disk4s2</string>
					<key>MountPoint</key><string>/Volumes/STICK</string>
					<key>VolumeName</key><string>STICK</string>
				</dict>
				<dict>
					<key>Content</key><string>Apple_HFS</string>
					<key>DeviceIdentifier</key><string>disk4s3</string>
					<key>VolumeName</key><string>Backup</string>
					<key>VolumeUUID</key><string>AAAA-BBBB</string>
				</dict>
				<dict>
					<key>Content</key><string>Apple_APFS</string>
					<key>DeviceIdentifier</key><string>disk4s4</string>
				</dict>
			</array>
			<key>Size</key><integer>31914983424</integer>
		</dict>
		<dict>
			<key>APFSVolumes</key>
			<array>
				<dict>
					<key>DeviceIdentifier</key><string>disk5s1</string>
					<key>OSInternal</key><false/>
					<key>VolumeName</key><string>T7</string>
				</dict>
			</array>
			<key>DeviceIdentifier</key><string>disk5</string>
			<key>Partitions</key><array/>
		</dict>
	</array>
	<key>WholeDisks</key>
	<array><string>disk4</string></array>
</dict>
</plist>"#;

    #[test]
    fn plists_parse_into_values() {
        let p = parse_plist(USB_INFO).unwrap();
        assert_eq!(p.str("DeviceIdentifier"), Some("disk4s1"));
        assert_eq!(p.str("VolumeName"), Some("STICK & CO"));
        assert_eq!(p.int("FreeSpace"), Some(15_634_726_912));
        assert_eq!(p.bool("Ejectable"), Some(true));
        assert_eq!(p.bool("Bootable"), Some(false));
        let internal = parse_plist(INTERNAL_INFO).unwrap();
        assert_eq!(internal.str("VolumeUUID"), Some(""));
        assert_eq!(internal.array("APFSPhysicalStores")[0].str("APFSPhysicalStore"), Some("disk0s2"));
        assert_eq!(parse_plist("not a plist"), None);
        assert_eq!(parse_plist("<plist><dict><key>a</key>"), None);
    }

    #[test]
    fn volume_kinds_follow_bus_and_location() {
        let usb = volume_info(&parse_plist(USB_INFO).unwrap());
        assert_eq!((usb.kind, usb.ejectable), ("usb", true));
        assert_eq!(usb.uuid.as_deref(), Some("0E239BC6-F960-3107-89CF-1C97F78BB46B"));
        let internal = volume_info(&parse_plist(INTERNAL_INFO).unwrap());
        assert_eq!((internal.kind, internal.ejectable, internal.uuid.as_deref()), ("drive", false, None));
        let dmg = volume_info(&parse_plist(DMG_INFO).unwrap());
        assert_eq!((dmg.kind, dmg.ejectable), ("drive", true));
    }

    #[test]
    fn mounted_devices_unmount_and_eject_by_path() {
        let usb = volume_info(&parse_plist(USB_INFO).unwrap());
        let d = mounted_device("/Volumes/STICK", Some(&usb), "msdos", Some(42));
        assert_eq!(d.label, "STICK & CO");
        assert_eq!(d.unmount.as_deref(), Some("path:/Volumes/STICK"));
        assert_eq!(d.eject.as_deref(), Some("path:/Volumes/STICK"));
        assert_eq!(d.free, Some(42));
        let internal = volume_info(&parse_plist(INTERNAL_INFO).unwrap());
        assert_eq!(mounted_device("/Volumes/Data2", Some(&internal), "apfs", None).eject, None);
        let share = mounted_device("/Volumes/share", None, "smbfs", None);
        assert_eq!((share.kind.as_str(), share.eject.as_deref()), ("network", None));
        assert_eq!(share.unmount.as_deref(), Some("path:/Volumes/share"));
    }

    #[test]
    fn unmounted_external_volumes_can_be_mounted() {
        let found = unmounted_volumes(&parse_plist(LIST).unwrap());
        let labels: Vec<_> = found.iter().map(|d| d.label.as_str()).collect();
        assert_eq!(labels, vec!["Backup", "T7"]);
        assert_eq!(found[0].mount.as_deref(), Some("device:disk4s3"));
        assert_eq!(found[0].eject.as_deref(), Some("device:disk4"));
        assert_eq!(found[0].id, "AAAA-BBBB");
        assert_eq!(found[1].mount.as_deref(), Some("device:disk5s1"));
    }

    #[test]
    fn diskutil_is_only_handed_disk_ids_and_volume_folders() {
        assert_eq!(diskutil_args("mount", "device", "disk4s3"), Some(vec!["mount".into(), "disk4s3".into()]));
        assert_eq!(diskutil_args("eject", "path", "/Volumes/STICK"), Some(vec!["eject".into(), "/Volumes/STICK".into()]));
        assert_eq!(diskutil_args("unmount", "path", "/Volumes/My Disk"), Some(vec!["unmount".into(), "/Volumes/My Disk".into()]));
        for (a, h, l) in [
            ("mount", "device", "disk4s"),
            ("mount", "device", "/dev/disk4"),
            ("mount", "device", "disk4; rm"),
            ("unmount", "path", "/"),
            ("unmount", "path", "/Volumes"),
            ("unmount", "path", "/Volumes/../etc"),
            ("unmount", "path", "/Users/me"),
            ("eject", "path", "/Volumes/a/b"),
            ("format", "device", "disk4"),
            ("eraseDisk", "path", "/Volumes/STICK"),
        ] {
            assert_eq!(diskutil_args(a, h, l), None, "{a} {h} {l}");
        }
        assert!(valid_disk_id("disk0") && valid_disk_id("disk12s3") && valid_disk_id("disk3s1s1"));
        assert!(!valid_disk_id("disk") && !valid_disk_id("diskXs1") && !valid_disk_id("rdisk1"));
    }

    #[test]
    fn finder_numbers_duplicates_before_the_extension() {
        assert_eq!(finder_copy_name("report.pdf", 1), "report.pdf");
        assert_eq!(finder_copy_name("report.pdf", 2), "report 2.pdf");
        assert_eq!(finder_copy_name("photos", 3), "photos 3");
        assert_eq!(finder_copy_name(".env", 2), ".env 2");
        assert_eq!(finder_copy_name("a.tar.gz", 2), "a.tar 2.gz");
        assert_eq!(finder_copy_name("v1. final", 2), "v1. final 2");
    }

    #[test]
    fn trash_into_takes_the_next_free_name() {
        let dir = std::env::temp_dir().join(format!("devspro-mactrash-{}", uuid::Uuid::new_v4()));
        let trash = dir.join("Trash");
        std::fs::create_dir_all(&trash).unwrap();
        std::fs::write(trash.join("a.txt"), "old").unwrap();
        std::fs::write(trash.join("a 2.txt"), "older").unwrap();
        let victim = dir.join("a.txt");
        std::fs::write(&victim, "new").unwrap();
        // A rename that refuses to replace, as renamex_np(RENAME_EXCL) does.
        let exclusive = |from: &Path, to: &Path| {
            if std::fs::symlink_metadata(to).is_ok() {
                return Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists));
            }
            std::fs::rename(from, to)
        };
        let landed = trash_into(&victim, &trash, exclusive).unwrap();
        assert_eq!(landed, trash.join("a 3.txt"));
        assert!(!victim.exists());
        assert_eq!(std::fs::read_to_string(trash.join("a.txt")).unwrap(), "old");
        assert_eq!(std::fs::read_to_string(landed).unwrap(), "new");
        let err = trash_into(&dir.join("missing"), &trash, exclusive).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn terminals_prefer_an_installed_third_party_app() {
        let only = |names: &'static [&'static str]| move |a: &str| names.contains(&a);
        assert_eq!(mac_terminal_argv("/w", None, &only(&["Terminal"])), vec!["open", "-a", "Terminal", "/w"]);
        assert_eq!(mac_terminal_argv("/w", None, &only(&["Terminal", "iTerm"])), vec!["open", "-a", "iTerm", "/w"]);
        assert_eq!(
            mac_terminal_argv("/w", None, &only(&["Terminal", "Ghostty"])),
            vec!["open", "-na", "Ghostty", "--args", "--working-directory=/w"]
        );
        // $TERMINAL wins when installed, in any spelling.
        assert_eq!(mac_terminal_argv("/w", Some("/Applications/kitty.app"), &only(&["Terminal", "iTerm", "kitty"]))[2], "kitty");
        assert_eq!(mac_terminal_argv("/w", Some("alacritty"), &only(&["Terminal", "Alacritty"]))[2], "Alacritty");
        assert_eq!(mac_terminal_argv("/w", Some("Hyper"), &only(&["Terminal", "Hyper"])), vec!["open", "-a", "Hyper", "/w"]);
        assert_eq!(mac_terminal_argv("/w", Some("ghost"), &only(&["Terminal"]))[2], "Terminal");
        // Even with nothing detected, Terminal ships with every Mac.
        assert_eq!(mac_terminal_argv("/w", None, &only(&[]))[2], "Terminal");
    }
}
