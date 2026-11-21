//! The SSH module: saved hosts, keys in `~/.ssh`, and the checks around them.
//! Nothing here returns a private key or a stored password: hosts carry only
//! whether a password is remembered, keys only their public half.

use super::super::registry::{done, no_arguments, parse, to_value, Tier, Tool};
use crate::modules::ssh::{config, hosts, key_perms, keys, passwords};
use serde::Deserialize;
use serde_json::{json, Value};
use tauri::Manager;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SaveHostArgs {
    id: Option<String>,
    name: String,
    host: String,
    port: Option<i64>,
    username: String,
    auth: String,
    key_path: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HostIdArgs {
    host_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GenerateArgs {
    name: String,
    key_type: Option<String>,
    bits: Option<u32>,
    comment: Option<String>,
    passphrase: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ImportArgs {
    name: String,
    private_key: String,
    public_key: Option<String>,
    passphrase: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct KeyNameArgs {
    name: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InstallArgs {
    host_id: String,
    key_name: String,
    password: Option<String>,
    passphrase: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PathArgs {
    path: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IdentitiesArgs {
    host: String,
    port: Option<u16>,
    username: String,
}

fn host_id_schema() -> Value {
    json!({ "type": "string", "description": "The saved host's id, from ssh_hosts_list." })
}

fn key_name_schema() -> Value {
    json!({ "type": "string", "description": "The key's name: its file name in ~/.ssh without `.pub`, e.g. `id_ed25519` (from ssh_keys_list)." })
}

fn save_host_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "id": { "type": "string", "description": "Leave out to add a host; give an existing id (from ssh_hosts_list) to change it. Changing replaces every field." },
            "name": { "type": "string", "description": "A short name shown in DevsPro." },
            "host": { "type": "string", "description": "Host name or IP address, no spaces." },
            "port": { "type": "integer", "minimum": 1, "maximum": 65535, "description": "SSH port (default 22)." },
            "username": { "type": "string", "description": "Remote account to log in as." },
            "auth": { "type": "string", "enum": ["agent", "key", "password"], "description": "`agent`: the SSH agent and default keys. `key`: the private key at key_path. `password`: asked for at connect time (never stored by this tool)." },
            "key_path": { "type": "string", "description": "Absolute path of the private key; required when auth is `key`, ignored otherwise. ssh_keys_list gives each key's `path`." }
        },
        "required": ["name", "host", "username", "auth"],
        "additionalProperties": false
    })
}

fn host_id_only() -> Value {
    json!({ "type": "object", "properties": { "host_id": host_id_schema() }, "required": ["host_id"], "additionalProperties": false })
}

fn generate_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "name": key_name_schema(),
            "key_type": { "type": "string", "enum": ["ed25519", "rsa"], "description": "Default ed25519." },
            "bits": { "type": "integer", "minimum": 2048, "maximum": 16384, "description": "RSA only (default 4096)." },
            "comment": { "type": "string", "description": "Comment stored in the public key, e.g. `me@laptop`." },
            "passphrase": { "type": "string", "description": "Encrypts the private key. Default none." }
        },
        "required": ["name"],
        "additionalProperties": false
    })
}

fn import_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "name": key_name_schema(),
            "private_key": { "type": "string", "description": "The OpenSSH private key text (`-----BEGIN OPENSSH PRIVATE KEY-----` …). PuTTY .ppk is not accepted." },
            "public_key": { "type": "string", "description": "The matching `.pub` line. Optional: worked out from the private key when left out." },
            "passphrase": { "type": "string", "description": "The private key's passphrase, only to work out its public half; never stored." }
        },
        "required": ["name", "private_key"],
        "additionalProperties": false
    })
}

fn key_name_only() -> Value {
    json!({ "type": "object", "properties": { "name": key_name_schema() }, "required": ["name"], "additionalProperties": false })
}

fn install_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "host_id": host_id_schema(),
            "key_name": key_name_schema(),
            "password": { "type": "string", "description": "Only for a password host with no remembered password: the account's password, used for this one connection and not stored." },
            "passphrase": { "type": "string", "description": "Passphrase of the host's own key, if it has one." }
        },
        "required": ["host_id", "key_name"],
        "additionalProperties": false
    })
}

fn path_schema() -> Value {
    json!({
        "type": "object",
        "properties": { "path": { "type": "string", "description": "Path of the private key file; `~/` is your home folder." } },
        "required": ["path"],
        "additionalProperties": false
    })
}

fn identities_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "host": { "type": "string", "description": "Host name or IP, as it would be saved." },
            "port": { "type": "integer", "minimum": 1, "maximum": 65535, "description": "Default 22." },
            "username": { "type": "string" }
        },
        "required": ["host", "username"],
        "additionalProperties": false
    })
}

/// Turns the connection errors the UI answers with a dialog into words an
/// agent can act on. Shared with the SFTP tools.
pub(super) fn explain_connect_error(e: String) -> String {
    use crate::modules::ssh::session::UNKNOWN_HOST_PREFIX;
    if let Some(fingerprint) = e.strip_prefix(UNKNOWN_HOST_PREFIX) {
        return format!(
            "DevsPro does not know this host's key yet (it offers {fingerprint}). A person has to verify a new \
             host key: ask the user to connect to this host once in DevsPro (SSH page, then Terminal or SFTP) \
             and trust it, then try again."
        );
    }
    if e == "PASSWORD_REQUIRED" {
        return "This host logs in with a password and none is remembered. Ask the user for it and pass it as \
                `password`, or ask them to connect once in DevsPro with \"Remember this password\" ticked."
            .to_string();
    }
    if e == passwords::SAVED_PASSWORD_REJECTED {
        return "The server rejected the remembered password, so DevsPro has forgotten it. Ask the user for the \
                current password and pass it as `password`."
            .to_string();
    }
    e
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool {
            name: "ssh_hosts_list",
            title: "List saved SSH hosts",
            description: "The SSH hosts saved in DevsPro: id, name, address, port, username, how it logs in \
                          (agent / key / password), the key file for key hosts, and whether a password is \
                          remembered (the password itself is never returned). The id is what ssh_* and sftp_* \
                          tools take as host_id.",
            module: "ssh",
            tier: Tier::Read,
            input_schema: no_arguments,
            handler: |app, _args| hosts::ssh_hosts_list(app.state()).and_then(to_value),
        },
        Tool {
            name: "ssh_hosts_save",
            title: "Add or change a saved SSH host",
            description: "Adds a saved SSH host (no id) or changes one (with id; every field is replaced). \
                          Only the connection recipe is saved; no password is stored. Does not connect or \
                          verify the host's key. Returns the saved host.",
            module: "ssh",
            tier: Tier::Write,
            input_schema: save_host_schema,
            handler: |app, args| {
                let a: SaveHostArgs = parse(args)?;
                hosts::ssh_hosts_save(
                    app.state(),
                    a.id,
                    a.name,
                    a.host,
                    a.port.unwrap_or(22),
                    a.username,
                    a.auth,
                    a.key_path,
                )
                .and_then(to_value)
            },
        },
        Tool {
            name: "ssh_hosts_delete",
            title: "Delete a saved SSH host",
            description: "Deletes a saved SSH host and its remembered password, if any. Keys in ~/.ssh and \
                          known_hosts are left alone.",
            module: "ssh",
            tier: Tier::Destructive,
            input_schema: host_id_only,
            handler: |app, args| {
                let a: HostIdArgs = parse(args)?;
                hosts::ssh_hosts_delete(app.state(), a.host_id).map(|_| done("host deleted"))
            },
        },
        Tool {
            name: "ssh_password_forget",
            title: "Forget a host's remembered password",
            description: "Deletes the password DevsPro remembers for a saved host (see has_saved_password in \
                          ssh_hosts_list). The next connection will need the password again; it cannot be \
                          restored from here.",
            module: "ssh",
            tier: Tier::Destructive,
            input_schema: host_id_only,
            handler: |app, args| {
                let a: HostIdArgs = parse(args)?;
                passwords::ssh_password_forget(app.state(), a.host_id).map(|_| done("remembered password forgotten"))
            },
        },
        Tool {
            name: "ssh_keys_list",
            title: "List SSH keys",
            description: "Key pairs in the user's ~/.ssh: name, type, bits, fingerprint, comment, the public \
                          key line, whether the private file exists, and its path (what a key host's key_path \
                          points at). Private key contents are never returned.",
            module: "ssh",
            tier: Tier::Read,
            input_schema: no_arguments,
            handler: |_app, _args| keys::ssh_keys_list().and_then(to_value),
        },
        Tool {
            name: "ssh_keys_generate",
            title: "Generate an SSH key",
            description: "Creates a new key pair in ~/.ssh with ssh-keygen (ed25519 unless asked for rsa). \
                          Refuses a name that already exists, so nothing is overwritten. Returns the new key \
                          (public half only); use ssh_keys_install_on_host to authorize it on a server.",
            module: "ssh",
            tier: Tier::Write,
            input_schema: generate_schema,
            handler: |_app, args| {
                let a: GenerateArgs = parse(args)?;
                keys::ssh_keys_generate(keys::GenerateKeyArgs {
                    name: a.name,
                    key_type: a.key_type.unwrap_or_else(|| "ed25519".to_string()),
                    bits: a.bits,
                    comment: a.comment.unwrap_or_default(),
                    passphrase: a.passphrase.unwrap_or_default(),
                })
                .and_then(to_value)
            },
        },
        Tool {
            name: "ssh_keys_import",
            title: "Import an SSH private key",
            description: "Saves a private key you pass (OpenSSH format) into ~/.ssh under the given name, with \
                          its public half beside it. Refuses a name that already exists. Returns the key \
                          (public half only).",
            module: "ssh",
            tier: Tier::Write,
            input_schema: import_schema,
            handler: |_app, args| {
                let a: ImportArgs = parse(args)?;
                keys::ssh_keys_import(keys::ImportKeyArgs {
                    name: a.name,
                    private_key: a.private_key,
                    public_key: a.public_key.unwrap_or_default(),
                    passphrase: a.passphrase.unwrap_or_default(),
                })
                .and_then(to_value)
            },
        },
        Tool {
            name: "ssh_keys_delete",
            title: "Delete an SSH key",
            description: "Deletes a key pair (private and public file) from ~/.ssh. There is no undo; hosts \
                          that log in with it will stop working.",
            module: "ssh",
            tier: Tier::Destructive,
            input_schema: key_name_only,
            handler: |_app, args| {
                let a: KeyNameArgs = parse(args)?;
                keys::ssh_keys_delete(a.name).map(|_| done("key deleted"))
            },
        },
        Tool {
            name: "ssh_keys_install_on_host",
            title: "Authorize a key on a saved host",
            description: "Like ssh-copy-id: connects to a saved host and appends a key's public half to the \
                          remote account's ~/.ssh/authorized_keys (runs a short shell script there). The host's \
                          key must already be trusted in DevsPro. A password host uses its remembered password \
                          unless you pass one.",
            module: "ssh",
            tier: Tier::Exec,
            input_schema: install_schema,
            handler: |app, args| {
                let a: InstallArgs = parse(args)?;
                // `remember` stays off: a password an agent passes is used once, never stored.
                keys::ssh_keys_install_on_host(
                    app.clone(),
                    app.state(),
                    a.host_id,
                    a.key_name,
                    a.password,
                    a.passphrase,
                    Some(false),
                )
                .map_err(explain_connect_error)
                .map(|message| done(&message))
            },
        },
        Tool {
            name: "ssh_key_permissions",
            title: "Check a private key's permissions",
            description: "Whether ssh will refuse a private key file as too open (\"UNPROTECTED PRIVATE KEY \
                          FILE\"): its mode on Unix, the other accounts with access on Windows. Fix with \
                          ssh_key_restrict.",
            module: "ssh",
            tier: Tier::Read,
            input_schema: path_schema,
            handler: |_app, args| {
                let a: PathArgs = parse(args)?;
                key_perms::ssh_key_permissions(a.path).and_then(to_value)
            },
        },
        Tool {
            name: "ssh_key_restrict",
            title: "Restrict a private key to its owner",
            description: "Makes a private key file readable by you alone, as ssh requires: chmod 600 on Unix; \
                          on Windows its ACL is replaced by one granting only you (other accounts' access is \
                          removed). Check first with ssh_key_permissions.",
            module: "ssh",
            tier: Tier::Destructive,
            input_schema: path_schema,
            handler: |_app, args| {
                let a: PathArgs = parse(args)?;
                key_perms::ssh_key_restrict(a.path).map(|_| done("key restricted to its owner"))
            },
        },
        Tool {
            name: "ssh_config_identities",
            title: "Keys ~/.ssh/config gives a host",
            description: "The IdentityFile paths ~/.ssh/config assigns to this host, port and user: the keys \
                          ssh will offer for it. Useful before saving a host or debugging a failed key login.",
            module: "ssh",
            tier: Tier::Read,
            input_schema: identities_schema,
            handler: |_app, args| {
                let a: IdentitiesArgs = parse(args)?;
                to_value(config::ssh_config_identities(a.host, a.port.unwrap_or(22), a.username))
            },
        },
    ]
}
