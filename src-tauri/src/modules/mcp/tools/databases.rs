//! The Databases module: MySQL / PostgreSQL / MongoDB / Redis servers DevsPro
//! runs as containers in its own compose project, their users, passwords and
//! backups. Browsing tables and running SQL is the Data Browser's (see
//! `data_browser.rs`).

use super::super::registry::{no_arguments, parse, to_value, Tier, Tool};
use crate::modules::databases::{self, DbKind};
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateArgs {
    name: String,
    kind: DbKind,
    version: String,
    port: u16,
    username: Option<String>,
    password: Option<String>,
    #[serde(default)]
    with_ui: bool,
    ui_port: Option<u16>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NameArgs {
    name: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RemoveArgs {
    name: String,
    #[serde(default)]
    delete_data: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UserArgs {
    name: String,
    username: String,
    password: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DropUserArgs {
    name: String,
    username: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PasswordArgs {
    name: String,
    username: Option<String>,
    new_password: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RestoreArgs {
    name: String,
    backup_path: String,
    database: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateDatabaseArgs {
    name: String,
    database: String,
}

/// A managed server's name: the compose service, i.e. the container name
/// without its `devspro_` prefix.
fn server_name() -> Value {
    json!({
        "type": "string",
        "description": "The managed server's name: its container name from db_list without the `devspro_` prefix (container `devspro_mysql8` is `mysql8`)."
    })
}

fn password_schema(what: &str) -> Value {
    json!({
        "type": "string",
        "description": format!("{what} Letters, numbers and - _ . ! @ # % ^ * + = only.")
    })
}

fn create_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "name": { "type": "string", "description": "New server name: starts with a lowercase letter, then lowercase letters, numbers and underscores (dashes become underscores). Also the name of the initial database." },
            "kind": { "type": "string", "enum": ["mysql", "postgres", "mongo", "redis"] },
            "version": { "type": "string", "description": "Image tag, e.g. \"8.0\" for MySQL, \"16\" for PostgreSQL, \"7\" for MongoDB/Redis, or \"latest\"." },
            "port": { "type": "integer", "minimum": 1, "maximum": 65535, "description": "Host port to publish the database on; must be free." },
            "username": { "type": "string", "description": "Admin user to create (default: root for MySQL/MongoDB, postgres for PostgreSQL; ignored by Redis)." },
            "password": password_schema("Admin password; a random one is generated when left out."),
            "with_ui": { "type": "boolean", "description": "Also start a web admin UI (Adminer for MySQL/PostgreSQL, mongo-express, Redis Commander)." },
            "ui_port": { "type": "integer", "minimum": 1, "maximum": 65535, "description": "Host port for the admin UI (default: port + 1)." }
        },
        "required": ["name", "kind", "version", "port"],
        "additionalProperties": false
    })
}

fn name_schema() -> Value {
    json!({ "type": "object", "properties": { "name": server_name() }, "required": ["name"], "additionalProperties": false })
}

fn remove_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "name": server_name(),
            "delete_data": { "type": "boolean", "description": "Also delete the server's data volume. Default false: the data is kept and a server created again under the same name finds it." }
        },
        "required": ["name"],
        "additionalProperties": false
    })
}

fn user_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "name": server_name(),
            "username": { "type": "string", "description": "Letters, numbers and underscores only." },
            "password": password_schema("The new user's password.")
        },
        "required": ["name", "username", "password"],
        "additionalProperties": false
    })
}

fn drop_user_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "name": server_name(),
            "username": { "type": "string", "description": "A user from db_users." }
        },
        "required": ["name", "username"],
        "additionalProperties": false
    })
}

fn password_change_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "name": server_name(),
            "username": { "type": "string", "description": "The user whose password to change, from db_users. Leave out to change the server's admin password." },
            "new_password": password_schema("The new password.")
        },
        "required": ["name", "new_password"],
        "additionalProperties": false
    })
}

fn restore_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "name": server_name(),
            "backup_path": { "type": "string", "description": "Absolute path of a backup file, e.g. one db_backup returned." },
            "database": { "type": "string", "description": "MySQL/PostgreSQL only: the database to restore into (default: the one named after the server). MongoDB and Redis backups carry their own scope." }
        },
        "required": ["name", "backup_path"],
        "additionalProperties": false
    })
}

fn create_database_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "name": server_name(),
            "database": { "type": "string", "description": "Database name: 1-64 letters, numbers or underscores, not starting with a digit." }
        },
        "required": ["name", "database"],
        "additionalProperties": false
    })
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool {
            name: "db_list",
            title: "List managed databases",
            description: "The database servers DevsPro runs as containers in its own compose project (MySQL, \
                          PostgreSQL, MongoDB, Redis, plus any `_ui` admin-UI containers): container name, \
                          image, state and published ports. Call this first; other db_ tools take the server \
                          name, which is the container name without `devspro_`. Fails if Docker isn't running.",
            module: "databases",
            tier: Tier::Read,
            input_schema: no_arguments,
            handler: |_app, _args| databases::databases_list().and_then(to_value),
        },
        Tool {
            name: "db_create",
            title: "Create a database server",
            description: "Adds a new MySQL, PostgreSQL, MongoDB or Redis server (optionally with a web admin \
                          UI) to DevsPro's compose project and starts it; the first start pulls the image and \
                          can take a while. Returns its port and admin username. The password is not \
                          returned: you know it if you passed one, otherwise db_credentials reads it (if the \
                          user allows secrets).",
            module: "databases",
            tier: Tier::Write,
            input_schema: create_schema,
            handler: |app, args| {
                let a: CreateArgs = parse(args)?;
                let input = databases::CreateDatabaseInput {
                    name: a.name,
                    kind: a.kind,
                    version: a.version,
                    port: a.port,
                    username: a.username,
                    password: a.password,
                    with_ui: a.with_ui,
                    ui_port: a.ui_port,
                };
                let mut result = to_value(databases::databases_create(app.clone(), input)?)?;
                if let Some(obj) = result.as_object_mut() {
                    obj.remove("password");
                }
                Ok(result)
            },
        },
        Tool {
            name: "db_remove",
            title: "Remove a database server",
            description: "Stops and removes a managed database server (and its admin UI) and drops it from \
                          DevsPro's compose file. With delete_data its data volume is deleted too, which \
                          cannot be undone; without it the data stays on disk.",
            module: "databases",
            tier: Tier::Destructive,
            input_schema: remove_schema,
            handler: |app, args| {
                let a: RemoveArgs = parse(args)?;
                databases::databases_remove(app.clone(), a.name, a.delete_data).map(Value::String)
            },
        },
        Tool {
            name: "db_credentials",
            title: "Read a database server's admin password",
            description: "The admin username and password of a managed database server, as stored in \
                          DevsPro's compose file. Returns a credential, so it is only available when the user \
                          has granted secrets.",
            module: "databases",
            tier: Tier::Secret,
            input_schema: name_schema,
            handler: |app, args| {
                let a: NameArgs = parse(args)?;
                databases::databases_get_credentials(app.clone(), a.name).and_then(to_value)
            },
        },
        Tool {
            name: "db_users",
            title: "List a database server's users",
            description: "The users that exist on a running managed database server (asked of the engine \
                          itself, not the compose file).",
            module: "databases",
            tier: Tier::Read,
            input_schema: name_schema,
            handler: |app, args| {
                let a: NameArgs = parse(args)?;
                databases::databases_list_users(app.clone(), a.name).and_then(to_value)
            },
        },
        Tool {
            name: "db_create_user",
            title: "Create a database user",
            description: "Creates a user with the given password on a running managed database server and \
                          grants it access to the server's database.",
            module: "databases",
            tier: Tier::Write,
            input_schema: user_schema,
            handler: |app, args| {
                let a: UserArgs = parse(args)?;
                databases::databases_create_user(app.clone(), a.name, a.username, a.password).map(Value::String)
            },
        },
        Tool {
            name: "db_drop_user",
            title: "Drop a database user",
            description: "Removes a user from a running managed database server. Anything connecting as that \
                          user stops working.",
            module: "databases",
            tier: Tier::Destructive,
            input_schema: drop_user_schema,
            handler: |app, args| {
                let a: DropUserArgs = parse(args)?;
                databases::databases_drop_user(app.clone(), a.name, a.username).map(Value::String)
            },
        },
        Tool {
            name: "db_change_password",
            title: "Change a database password",
            description: "Changes the admin password of a managed database server (and updates DevsPro's \
                          compose file to match), or, given username, that user's password. Apps still using \
                          the old password stop connecting.",
            module: "databases",
            tier: Tier::Destructive,
            input_schema: password_change_schema,
            handler: |app, args| {
                let a: PasswordArgs = parse(args)?;
                match a.username {
                    Some(username) => {
                        databases::databases_change_user_password(app.clone(), a.name, username, a.new_password)
                    }
                    None => databases::databases_change_admin_password(app.clone(), a.name, a.new_password),
                }
                .map(Value::String)
            },
        },
        Tool {
            name: "db_backup",
            title: "Back up a database server",
            description: "Writes a new timestamped backup of a managed server's database (SQL dump, MongoDB \
                          archive or Redis RDB) under DevsPro's backups folder and returns the file's path, \
                          for db_restore later.",
            module: "databases",
            tier: Tier::Write,
            input_schema: name_schema,
            handler: |app, args| {
                let a: NameArgs = parse(args)?;
                databases::databases_backup(app.clone(), a.name).map(|path| json!({ "path": path }))
            },
        },
        Tool {
            name: "db_restore",
            title: "Restore a database server from a backup",
            description: "Loads a backup file into a managed database server, overwriting what is there \
                          (Redis is restarted). Consider db_backup first so the current state can be \
                          recovered.",
            module: "databases",
            tier: Tier::Destructive,
            input_schema: restore_schema,
            handler: |app, args| {
                let a: RestoreArgs = parse(args)?;
                databases::databases_restore(app.clone(), a.name, a.backup_path, a.database).map(Value::String)
            },
        },
        Tool {
            name: "db_create_database",
            title: "Create a database on a managed server",
            description: "Creates an empty database (schema) on a running managed MySQL, PostgreSQL or \
                          MongoDB server. An existing database of that name is left alone. Not for Redis.",
            module: "databases",
            tier: Tier::Write,
            input_schema: create_database_schema,
            handler: |app, args| {
                let a: CreateDatabaseArgs = parse(args)?;
                databases::databases_create_database(app.clone(), a.name, a.database).map(Value::String)
            },
        },
    ]
}
