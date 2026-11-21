use super::super::registry::{done, no_arguments, parse, to_value, Tier, Tool};
use crate::modules::cleaner::{self, large_files, projects, storage_map, system_items, CleanerSettings, Finding};
use serde::Deserialize;
use serde_json::{json, Value};
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::Manager;

/// Default and ceiling for how many findings / files / folders one call
/// returns. Results are sorted biggest first before they are cut.
const DEFAULT_LIMIT: usize = 50;
const MAX_LIMIT: usize = 500;
/// Storage map pruning: how deep and how wide the returned tree goes.
const DEFAULT_DEPTH: usize = 2;
const MAX_DEPTH: usize = 5;
const DEFAULT_CHILDREN: usize = 15;
const MAX_CHILDREN: usize = 100;
const MAX_EXTENSIONS: usize = 20;

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum ScanKind {
    Caches,
    System,
    Docker,
    Projects,
}

impl ScanKind {
    fn as_str(self) -> &'static str {
        match self {
            ScanKind::Caches => "caches",
            ScanKind::System => "system",
            ScanKind::Docker => "docker",
            ScanKind::Projects => "projects",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScanArgs {
    kind: ScanKind,
    scan_id: Option<String>,
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LargeFilesArgs {
    min_bytes: Option<u64>,
    older_than_days: Option<u32>,
    scan_id: Option<String>,
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FolderSizesArgs {
    path: String,
    scan_id: Option<String>,
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StorageMapArgs {
    root: String,
    scan_id: Option<String>,
    depth: Option<usize>,
    max_children: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CancelArgs {
    scan_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum CleanKind {
    Caches,
    Docker,
    Projects,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CleanArgs {
    kind: CleanKind,
    ids: Vec<String>,
    #[serde(default)]
    confirmed: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IdsArgs {
    ids: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RemoveArgs {
    paths: Vec<String>,
    #[serde(default)]
    permanent: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HistoryArgs {
    limit: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SettingsArgs {
    scan_roots: Option<Vec<String>>,
    project_roots: Option<Vec<String>>,
    exclusions: Option<Vec<String>>,
    large_file_min_bytes: Option<u64>,
    project_idle_days: Option<u32>,
}

/// The agent's own scan id (so it can cancel the scan from a parallel call),
/// or a fresh one. The UI only follows progress events of ids it made itself.
fn scan_id(given: Option<String>, tab: &str) -> String {
    given.filter(|s| !s.trim().is_empty()).unwrap_or_else(|| {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        format!("mcp-{tab}-{nanos}")
    })
}

fn limit(requested: Option<usize>) -> usize {
    requested.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT)
}

/// Biggest first, cut to `limit`, with how much was left out.
fn biggest<T: serde::Serialize>(mut items: Vec<T>, bytes: impl Fn(&T) -> u64, limit: usize) -> Result<Value, String> {
    items.sort_by_key(|i| std::cmp::Reverse(bytes(i)));
    let total = items.len();
    let total_bytes: u64 = items.iter().map(&bytes).sum();
    items.truncate(limit);
    Ok(json!({
        "total": total,
        "total_bytes": total_bytes,
        "shown": items.len(),
        "omitted": total - items.len(),
        "items": to_value(items)?,
    }))
}

fn findings(items: Vec<Finding>, limit: usize) -> Result<Value, String> {
    biggest(items, |f| f.bytes, limit)
}

/// The storage tree cut to `depth` levels and `width` children per folder.
fn prune(node: &storage_map::TreeNode, depth: usize, width: usize) -> Value {
    let mut kids: Vec<&storage_map::TreeNode> = node.children.iter().collect();
    kids.sort_by_key(|k| std::cmp::Reverse(k.bytes));
    let shown: Vec<Value> = if depth == 0 {
        Vec::new()
    } else {
        kids.iter().take(width).map(|k| prune(k, depth - 1, width)).collect()
    };
    let omitted = kids.len() - shown.len();
    let mut out = json!({
        "name": node.name,
        "path": node.path,
        "bytes": node.bytes,
        "files": node.files,
        "is_dir": node.is_dir,
    });
    if !shown.is_empty() {
        out["children"] = Value::Array(shown);
    }
    if omitted > 0 {
        out["omitted_children"] = json!(omitted);
        out["omitted_bytes"] = json!(kids.iter().skip(width.min(kids.len())).map(|k| k.bytes).sum::<u64>());
    }
    out
}

fn scan_id_schema() -> Value {
    json!({ "type": "string", "description": "Optional id for this scan; pass the same id to cleaner_cancel_scan from a parallel call to stop it early (it then returns what it found so far)." })
}

fn limit_schema(default: usize) -> Value {
    json!({ "type": "integer", "minimum": 1, "maximum": MAX_LIMIT, "description": format!("How many to return, biggest first (default {default}).") })
}

fn scan_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "kind": {
                "type": "string",
                "enum": ["caches", "system", "docker", "projects"],
                "description": "caches: package-manager and tool caches; system: OS items (temp, update cache, journals, crash dumps); docker: unused images, containers, volumes, build cache; projects: build/dependency folders (node_modules, target, vendor...) of idle projects under the project roots."
            },
            "scan_id": scan_id_schema(),
            "limit": limit_schema(DEFAULT_LIMIT)
        },
        "required": ["kind"],
        "additionalProperties": false
    })
}

fn large_files_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "min_bytes": { "type": "integer", "minimum": 1, "description": "Smallest file to report (default: the Cleaner setting, 500 MB unless changed)." },
            "older_than_days": { "type": "integer", "minimum": 0, "description": "Only files not changed in this many days." },
            "scan_id": scan_id_schema(),
            "limit": limit_schema(DEFAULT_LIMIT)
        },
        "additionalProperties": false
    })
}

fn folder_sizes_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "path": { "type": "string", "description": "Absolute folder inside one of the Cleaner's scan roots (see cleaner_settings_get)." },
            "scan_id": scan_id_schema(),
            "limit": limit_schema(DEFAULT_LIMIT)
        },
        "required": ["path"],
        "additionalProperties": false
    })
}

fn storage_map_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "root": { "type": "string", "description": "Absolute folder or drive to measure, e.g. `C:\\` or `/home/me`. A whole disk can take minutes." },
            "scan_id": scan_id_schema(),
            "depth": { "type": "integer", "minimum": 0, "maximum": MAX_DEPTH, "description": "Folder levels to return below the root (default 2)." },
            "max_children": { "type": "integer", "minimum": 1, "maximum": MAX_CHILDREN, "description": "Biggest children returned per folder (default 15); the rest are summed in omitted_bytes." }
        },
        "required": ["root"],
        "additionalProperties": false
    })
}

fn cancel_schema() -> Value {
    json!({
        "type": "object",
        "properties": { "scan_id": { "type": "string", "description": "The scan_id given to the running scan tool." } },
        "required": ["scan_id"],
        "additionalProperties": false
    })
}

fn clean_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "kind": { "type": "string", "enum": ["caches", "docker", "projects"] },
            "ids": {
                "type": "array",
                "items": { "type": "string" },
                "minItems": 1,
                "description": "caches / docker: finding ids from cleaner_scan of the same kind. projects: the artifact_path values from cleaner_scan kind=projects."
            },
            "confirmed": {
                "type": "array",
                "items": { "type": "string" },
                "description": "docker only: ids of findings that have needs_confirm_text (volumes of DevsPro's own stacks) that the user explicitly agreed to remove. Without it they are skipped."
            }
        },
        "required": ["kind", "ids"],
        "additionalProperties": false
    })
}

fn system_clean_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "ids": { "type": "array", "items": { "type": "string" }, "minItems": 1, "description": "Finding ids from cleaner_scan kind=system." }
        },
        "required": ["ids"],
        "additionalProperties": false
    })
}

fn remove_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "paths": { "type": "array", "items": { "type": "string" }, "minItems": 1, "description": "Absolute paths inside a scan root, e.g. from cleaner_scan_large_files or cleaner_folder_sizes." },
            "permanent": { "type": "boolean", "description": "Delete instead of moving to the Trash / Recycle Bin (default false)." }
        },
        "required": ["paths"],
        "additionalProperties": false
    })
}

fn history_schema() -> Value {
    json!({
        "type": "object",
        "properties": { "limit": { "type": "integer", "minimum": 1, "maximum": 500, "description": "How many entries, newest first (default 50)." } },
        "additionalProperties": false
    })
}

fn settings_schema() -> Value {
    let paths = |d: &str| json!({ "type": "array", "items": { "type": "string" }, "description": d });
    json!({
        "type": "object",
        "properties": {
            "scan_roots": paths("Folders the large-file, folder-size and remove tools may look in and remove from. Replaces the whole list."),
            "project_roots": paths("Folders searched for project junk. Replaces the whole list."),
            "exclusions": paths("Folders never scanned or removed. Replaces the whole list."),
            "large_file_min_bytes": { "type": "integer", "minimum": 1, "description": "Default smallest size for the large-file scan." },
            "project_idle_days": { "type": "integer", "minimum": 0, "description": "A project untouched this long has its junk suggested for cleaning." }
        },
        "additionalProperties": false
    })
}

fn settings(app: &tauri::AppHandle) -> Result<CleanerSettings, String> {
    cleaner::cleaner_settings_get(app.state())
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool {
            name: "cleaner_scan",
            title: "Scan for removable junk",
            description: "Finds what could be cleaned to free disk space: caches, system items, Docker leftovers \
                          or project build folders. Each finding has an id, size, risk (safe/review/danger), \
                          a reason and whether it is suggested. Removes nothing; pass ids to cleaner_clean \
                          (or cleaner_clean_system for kind=system). Can take a minute or more.",
            module: "cleaner",
            tier: Tier::Read,
            input_schema: scan_schema,
            handler: |app, args| {
                let a: ScanArgs = parse(args)?;
                let id = scan_id(a.scan_id, a.kind.as_str());
                let limit = limit(a.limit);
                match a.kind {
                    ScanKind::Caches => findings(
                        cleaner::caches::cleaner_scan_caches(app.clone(), app.state(), app.state(), id)?,
                        limit,
                    ),
                    ScanKind::System => findings(
                        system_items::cleaner_scan_system(app.clone(), app.state(), app.state(), id)?,
                        limit,
                    ),
                    ScanKind::Docker => {
                        let scan = cleaner::docker::cleaner_scan_docker(app.clone(), app.state(), app.state(), id)?;
                        let mut out = findings(scan.findings, limit)?;
                        out["available"] = json!(scan.available);
                        out["message"] = json!(scan.message);
                        Ok(out)
                    }
                    ScanKind::Projects => biggest(
                        projects::cleaner_scan_projects(app.clone(), app.state(), app.state(), id)?,
                        |p| p.bytes,
                        limit,
                    ),
                }
            },
        },
        Tool {
            name: "cleaner_scan_large_files",
            title: "Find large files",
            description: "Large files under the Cleaner's scan roots, biggest first: path, size, modified / \
                          accessed time (Unix seconds) and kind (video, disk-image, archive, db-dump, log...). \
                          Removes nothing. Can take minutes on a big disk.",
            module: "cleaner",
            tier: Tier::Read,
            input_schema: large_files_schema,
            handler: |app, args| {
                let a: LargeFilesArgs = parse(args)?;
                let min_bytes = match a.min_bytes {
                    Some(b) => b,
                    None => settings(app)?.large_file_min_bytes,
                };
                let files = large_files::cleaner_scan_large_files(
                    app.clone(),
                    app.state(),
                    app.state(),
                    scan_id(a.scan_id, "large-files"),
                    min_bytes,
                    a.older_than_days,
                )?;
                biggest(files, |f| f.bytes, limit(a.limit))
            },
        },
        Tool {
            name: "cleaner_folder_sizes",
            title: "Sizes of a folder's contents",
            description: "The files and subfolders directly inside a folder with their total sizes, biggest \
                          first — for drilling down to what uses space. The folder must be inside a scan root.",
            module: "cleaner",
            tier: Tier::Read,
            input_schema: folder_sizes_schema,
            handler: |app, args| {
                let a: FolderSizesArgs = parse(args)?;
                let entries = large_files::cleaner_folder_sizes(
                    app.clone(),
                    app.state(),
                    app.state(),
                    scan_id(a.scan_id, "large-files"),
                    a.path,
                )?;
                biggest(entries, |e| e.bytes, limit(a.limit))
            },
        },
        Tool {
            name: "cleaner_storage_map",
            title: "Storage map of a folder or drive",
            description: "Measures a folder or whole drive and returns its size tree (biggest folders first, \
                          pruned to `depth` and `max_children`) plus the space used per file extension. \
                          `truncated` means it was cancelled or hit the entry limit. Can take minutes.",
            module: "cleaner",
            tier: Tier::Read,
            input_schema: storage_map_schema,
            handler: |app, args| {
                let a: StorageMapArgs = parse(args)?;
                let tree = storage_map::cleaner_scan_tree(app.clone(), app.state(), scan_id(a.scan_id, "storage-map"), a.root)?;
                let depth = a.depth.unwrap_or(DEFAULT_DEPTH).min(MAX_DEPTH);
                let width = a.max_children.unwrap_or(DEFAULT_CHILDREN).clamp(1, MAX_CHILDREN);
                let mut extensions = tree.extensions;
                extensions.sort_by_key(|e| std::cmp::Reverse(e.bytes));
                extensions.truncate(MAX_EXTENSIONS);
                Ok(json!({
                    "total_bytes": tree.total_bytes,
                    "files": tree.files,
                    "truncated": tree.truncated,
                    "root": prune(&tree.root, depth, width),
                    "extensions": to_value(extensions)?,
                }))
            },
        },
        Tool {
            name: "cleaner_cancel_scan",
            title: "Cancel a running cleaner scan",
            description: "Asks a running cleaner scan (started with that scan_id) to stop; the scan call then \
                          returns what it found so far. An unknown or finished id is not an error.",
            module: "cleaner",
            tier: Tier::Write,
            input_schema: cancel_schema,
            handler: |app, args| {
                let a: CancelArgs = parse(args)?;
                cleaner::cleaner_cancel_scan(app.state(), a.scan_id).map(|_| done("cancel requested"))
            },
        },
        Tool {
            name: "cleaner_clean",
            title: "Clean caches, Docker leftovers or project junk",
            description: "Removes findings from cleaner_scan (kind caches, docker or projects): cache folders \
                          are moved to the Trash or cleaned with the tool's own command, Docker items are \
                          pruned/removed (volume data is lost), project build folders are deleted. Returns \
                          each item's outcome and bytes freed. Items a running process holds are skipped. \
                          The user approves each call.",
            module: "cleaner",
            tier: Tier::Destructive,
            input_schema: clean_schema,
            handler: |app, args| {
                let a: CleanArgs = parse(args)?;
                match a.kind {
                    CleanKind::Caches => cleaner::caches::cleaner_clean_caches(app.clone(), app.state(), a.ids),
                    CleanKind::Docker => {
                        cleaner::docker::cleaner_clean_docker(app.clone(), app.state(), a.ids, a.confirmed)
                    }
                    CleanKind::Projects => projects::cleaner_clean_projects(app.state(), a.ids),
                }
                .and_then(to_value)
            },
        },
        Tool {
            name: "cleaner_clean_system",
            title: "Clean system items",
            description: "Cleans system items found by cleaner_scan kind=system (Windows temp, Windows Update \
                          download cache, Delivery Optimization cache, crash dumps; apt cache, journal, old \
                          snaps on Linux). Most go through the OS administrator prompt. Returns each item's \
                          outcome and bytes freed.",
            module: "cleaner",
            tier: Tier::Elevated,
            input_schema: system_clean_schema,
            handler: |app, args| {
                let a: IdsArgs = parse(args)?;
                system_items::cleaner_clean_system(app.clone(), app.state(), a.ids).and_then(to_value)
            },
        },
        Tool {
            name: "cleaner_remove_files",
            title: "Remove files or folders",
            description: "Moves files or folders to the Trash (or deletes them with permanent=true). Only \
                          paths inside the Cleaner's scan roots and outside its exclusions and protected \
                          system folders are accepted. Returns each path's outcome and bytes freed.",
            module: "cleaner",
            tier: Tier::Destructive,
            input_schema: remove_schema,
            handler: |app, args| {
                let a: RemoveArgs = parse(args)?;
                large_files::cleaner_remove_files(app.state(), a.paths, a.permanent).and_then(to_value)
            },
        },
        Tool {
            name: "cleaner_history",
            title: "Cleanup history",
            description: "What the Cleaner removed and when, newest first: tab, label, bytes freed, success \
                          and message.",
            module: "cleaner",
            tier: Tier::Read,
            input_schema: history_schema,
            handler: |app, args| {
                let a: HistoryArgs = parse(args)?;
                cleaner::cleaner_history_list(app.state(), Some(a.limit.unwrap_or(50).clamp(1, 500))).and_then(to_value)
            },
        },
        Tool {
            name: "cleaner_history_clear",
            title: "Clear cleanup history",
            description: "Deletes the Cleaner's history of past cleanups. Restores nothing.",
            module: "cleaner",
            tier: Tier::Destructive,
            input_schema: no_arguments,
            handler: |app, _args| cleaner::cleaner_history_clear(app.state()).map(|_| done("history cleared")),
        },
        Tool {
            name: "cleaner_settings_get",
            title: "Cleaner settings",
            description: "The Cleaner's settings: scan roots, project roots, exclusions, the default large-file \
                          size and the project idle days.",
            module: "cleaner",
            tier: Tier::Read,
            input_schema: no_arguments,
            handler: |app, _args| settings(app).and_then(to_value),
        },
        Tool {
            name: "cleaner_settings_set",
            title: "Change Cleaner settings",
            description: "Changes the Cleaner's settings; anything left out keeps its value, and a list given \
                          replaces the whole list. Returns the saved settings.",
            module: "cleaner",
            tier: Tier::Write,
            input_schema: settings_schema,
            handler: |app, args| {
                let a: SettingsArgs = parse(args)?;
                let now = settings(app)?;
                let next = CleanerSettings {
                    scan_roots: a.scan_roots.unwrap_or(now.scan_roots),
                    project_roots: a.project_roots.unwrap_or(now.project_roots),
                    exclusions: a.exclusions.unwrap_or(now.exclusions),
                    large_file_min_bytes: a.large_file_min_bytes.unwrap_or(now.large_file_min_bytes),
                    project_idle_days: a.project_idle_days.unwrap_or(now.project_idle_days),
                };
                cleaner::cleaner_settings_set(app.state(), next).and_then(to_value)
            },
        },
    ]
}
