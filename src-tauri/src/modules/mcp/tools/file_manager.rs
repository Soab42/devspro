//! File Manager tools. Off by default for every agent (agents have their own
//! filesystem and git tools); the user grants the module explicitly.

use super::super::registry::{no_arguments, parse, to_value, Tier, Tool};
use crate::modules::file_manager::{self, devices, git};
use serde::Deserialize;
use serde_json::{json, Value};

/// What `fm_read_file` hands an agent at most. The command itself allows the
/// editor's 64 MB; an agent's context does not.
const MAX_READ_BYTES: u64 = 512 * 1024;

fn path_schema(what: &str) -> Value {
    json!({ "type": "string", "description": format!("Absolute path of the {what}.") })
}

/// A field an action needs but the schema can't mark required.
fn need<T>(value: Option<T>, field: &str, action: &str) -> Result<T, String> {
    value.ok_or_else(|| format!("invalid arguments: `{field}` is required for action `{action}`"))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PathArgs {
    path: String,
}

fn path_only() -> Value {
    json!({
        "type": "object",
        "properties": { "path": path_schema("file or folder") },
        "required": ["path"],
        "additionalProperties": false
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StatArgs {
    path: String,
    #[serde(default)]
    detail: bool,
    #[serde(default)]
    totals: bool,
}

fn stat_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "path": path_schema("file or folder"),
            "detail": { "type": "boolean", "description": "Also return created time, owner, group, symbolic mode and MIME type (default false)." },
            "totals": { "type": "boolean", "description": "For a folder, also count files, folders and bytes under it, recursively (capped at 250,000 entries; `truncated` says when the cap was hit). Default false." }
        },
        "required": ["path"],
        "additionalProperties": false
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum GitAction {
    Status,
    Base,
    Blame,
    Log,
    Show,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GitArgs {
    action: GitAction,
    path: String,
    sha: Option<String>,
    rel: Option<String>,
}

fn git_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "action": {
                "type": "string",
                "enum": ["status", "base", "blame", "log", "show"],
                "description": "status: branch, upstream, ahead/behind and changed files of the repository containing `path`. base: the file's staged (index) contents. blame: who last changed each line of the file as it is on disk. log: commits that touched the file, newest first, following renames. show: the file before and after commit `sha`."
            },
            "path": path_schema("file (or, for status, any folder) inside a git repository"),
            "sha": { "type": "string", "description": "show only: the commit id, from a log entry." },
            "rel": { "type": "string", "description": "show only: the repository-relative path of the file at that commit (a log entry's `path`)." }
        },
        "required": ["action", "path"],
        "additionalProperties": false
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum CreateKind {
    Folder,
    File,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateArgs {
    dir: String,
    name: String,
    kind: CreateKind,
}

fn create_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "dir": path_schema("existing folder to create it in"),
            "name": { "type": "string", "description": "The new item's name only, no slashes." },
            "kind": { "type": "string", "enum": ["folder", "file"], "description": "folder, or an empty file." }
        },
        "required": ["dir", "name", "kind"],
        "additionalProperties": false
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CopyArgs {
    path: String,
    dir: String,
}

fn copy_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "path": path_schema("file or folder to copy"),
            "dir": path_schema("destination folder")
        },
        "required": ["path", "dir"],
        "additionalProperties": false
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum MoveAction {
    Rename,
    Move,
    Trash,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MoveArgs {
    action: MoveAction,
    path: String,
    name: Option<String>,
    dir: Option<String>,
}

fn move_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "action": {
                "type": "string",
                "enum": ["rename", "move", "trash"],
                "description": "rename: give it a new `name` in the same folder. move: put it in folder `dir`, keeping its name. trash: move it to the Recycle Bin / trash."
            },
            "path": path_schema("file or folder"),
            "name": { "type": "string", "description": "rename only: the new name, no slashes." },
            "dir": { "type": "string", "description": "move only: absolute path of the destination folder." }
        },
        "required": ["action", "path"],
        "additionalProperties": false
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WriteArgs {
    path: String,
    contents: String,
}

fn write_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "path": path_schema("existing file"),
            "contents": { "type": "string", "description": "The file's complete new text." }
        },
        "required": ["path", "contents"],
        "additionalProperties": false
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum DeviceAction {
    Mount,
    Unmount,
    Eject,
}

impl DeviceAction {
    fn as_str(&self) -> &'static str {
        match self {
            DeviceAction::Mount => "mount",
            DeviceAction::Unmount => "unmount",
            DeviceAction::Eject => "eject",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeviceArgs {
    action: DeviceAction,
    target: String,
}

fn device_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "action": { "type": "string", "enum": ["mount", "unmount", "eject"] },
            "target": { "type": "string", "description": "The device's `mount`, `unmount` or `eject` value (matching the action) from fm_places' `devices`." }
        },
        "required": ["action", "target"],
        "additionalProperties": false
    })
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool {
            name: "fm_places",
            title: "List places and devices",
            description: "The user's home folder, standard places (Desktop, Documents, Downloads, ...) with \
                          absolute paths, and attached devices (drives, USB, phones, network and cloud mounts) \
                          with their mount path and the targets fm_device_action takes.",
            module: "file-manager",
            tier: Tier::Read,
            input_schema: no_arguments,
            handler: |_app, _args| {
                let mut out = to_value(file_manager::fm_places()?)?;
                out["devices"] = to_value(devices::fm_devices())?;
                Ok(out)
            },
        },
        Tool {
            name: "fm_list",
            title: "List a folder",
            description: "Lists the entries of a folder given by absolute path: name, absolute path, whether \
                          it is a folder, symlink or hidden, size in bytes, modified time (Unix seconds) and \
                          octal permissions. Not recursive.",
            module: "file-manager",
            tier: Tier::Read,
            input_schema: path_only,
            handler: |_app, args| {
                let a: PathArgs = parse(args)?;
                file_manager::fm_list(a.path).and_then(to_value)
            },
        },
        Tool {
            name: "fm_stat",
            title: "Inspect a file or folder",
            description: "Size, type, permissions and modified time of one file or folder (absolute path). \
                          Optionally owner, group, MIME type and created time (`detail`), and for a folder \
                          the recursive file/folder/byte totals (`totals`).",
            module: "file-manager",
            tier: Tier::Read,
            input_schema: stat_schema,
            handler: |_app, args| {
                let a: StatArgs = parse(args)?;
                let mut out = if a.detail {
                    to_value(file_manager::fm_stat_detail(a.path.clone())?)?
                } else {
                    to_value(file_manager::fm_stat(a.path.clone())?)?
                };
                if a.totals {
                    out["totals"] = to_value(file_manager::fm_dir_stats(a.path)?)?;
                }
                Ok(out)
            },
        },
        Tool {
            name: "fm_read_file",
            title: "Read a text file",
            description: "Returns the text of a file given by absolute path. UTF-8 text only, at most 512 KB; \
                          binary or larger files are refused.",
            module: "file-manager",
            tier: Tier::Read,
            input_schema: path_only,
            handler: |_app, args| {
                let a: PathArgs = parse(args)?;
                if let Ok(meta) = std::fs::metadata(&a.path) {
                    if meta.is_file() && meta.len() > MAX_READ_BYTES {
                        return Err(format!(
                            "{} is {} KB, more than this tool returns ({} KB)",
                            a.path,
                            meta.len() / 1024,
                            MAX_READ_BYTES / 1024
                        ));
                    }
                }
                file_manager::fm_read_file(a.path).map(Value::String)
            },
        },
        Tool {
            name: "fm_git",
            title: "Git status, blame, log and history of a file",
            description: "Read-only git information for an absolute path: the repository's status, a \
                          file's staged contents, line blame, commit log, or its contents before and after \
                          one commit. Never changes the repository. Status is null outside a repository.",
            module: "file-manager",
            tier: Tier::Read,
            input_schema: git_schema,
            handler: |_app, args| {
                let a: GitArgs = parse(args)?;
                match a.action {
                    GitAction::Status => to_value(git::fm_git_status(a.path)),
                    GitAction::Base => to_value(git::fm_git_base(a.path)),
                    GitAction::Blame => {
                        let contents = file_manager::fm_read_file(a.path.clone())?;
                        git::fm_git_blame(a.path, contents).and_then(to_value)
                    }
                    GitAction::Log => git::fm_git_log(a.path).and_then(to_value),
                    GitAction::Show => {
                        let sha = need(a.sha, "sha", "show")?;
                        let rel = need(a.rel, "rel", "show")?;
                        git::fm_git_show(a.path, sha, rel).and_then(to_value)
                    }
                }
            },
        },
        Tool {
            name: "fm_create",
            title: "Create a folder or empty file",
            description: "Creates a new folder or an empty file named `name` inside the folder at absolute \
                          path `dir`. Fails if something with that name already exists. Returns the new \
                          absolute path.",
            module: "file-manager",
            tier: Tier::Write,
            input_schema: create_schema,
            handler: |_app, args| {
                let a: CreateArgs = parse(args)?;
                match a.kind {
                    CreateKind::Folder => file_manager::fm_mkdir(a.dir, a.name),
                    CreateKind::File => file_manager::fm_create_file(a.dir, a.name),
                }
                .map(Value::String)
            },
        },
        Tool {
            name: "fm_copy",
            title: "Copy a file or folder",
            description: "Copies a file or folder (recursively) into the folder `dir`, keeping its name; \
                          copying into its own folder adds a \"copy\" suffix. Never overwrites: an existing \
                          name is an error. Absolute paths. Returns the copy's path.",
            module: "file-manager",
            tier: Tier::Write,
            input_schema: copy_schema,
            handler: |_app, args| {
                let a: CopyArgs = parse(args)?;
                file_manager::fm_copy(a.path, a.dir).map(Value::String)
            },
        },
        Tool {
            name: "fm_move",
            title: "Rename, move or trash a file or folder",
            description: "Renames a file or folder in place, moves it into another folder (keeping its name), \
                          or moves it to the Recycle Bin / trash. Absolute paths. Never overwrites an \
                          existing name. Returns the new path, or a message for trash.",
            module: "file-manager",
            tier: Tier::Destructive,
            input_schema: move_schema,
            handler: |_app, args| {
                let a: MoveArgs = parse(args)?;
                match a.action {
                    MoveAction::Rename => file_manager::fm_rename(a.path, need(a.name, "name", "rename")?),
                    MoveAction::Move => file_manager::fm_move(a.path, need(a.dir, "dir", "move")?),
                    MoveAction::Trash => file_manager::fm_trash(a.path),
                }
                .map(Value::String)
            },
        },
        Tool {
            name: "fm_write_file",
            title: "Overwrite a text file",
            description: "Replaces the whole contents of an existing file (absolute path) with `contents`, \
                          in place. It does not create files: use fm_create with kind \"file\" first.",
            module: "file-manager",
            tier: Tier::Destructive,
            input_schema: write_schema,
            handler: |_app, args| {
                let a: WriteArgs = parse(args)?;
                file_manager::fm_write_file(a.path, a.contents).map(Value::String)
            },
        },
        Tool {
            name: "fm_device_action",
            title: "Mount, unmount or eject a device",
            description: "Mounts, unmounts or ejects a device listed by fm_places (USB drive, phone, network \
                          share, disc). Unmounting or ejecting cuts off whatever is using it.",
            module: "file-manager",
            tier: Tier::Destructive,
            input_schema: device_schema,
            handler: |_app, args| {
                let a: DeviceArgs = parse(args)?;
                devices::fm_device_action(a.action.as_str().to_string(), a.target).map(Value::String)
            },
        },
    ]
}
