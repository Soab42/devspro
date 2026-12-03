//! The Data Browser: saved connections to MySQL / PostgreSQL servers DevsPro
//! doesn't run, and reading, editing and querying any server it can reach
//! (managed ones included). A connection is named by a "connection ref": a
//! managed server's name (`mysql8`) or `custom:<id>` for a saved connection.

use super::super::registry::{no_arguments, parse, to_value, Tier, Tool};
use crate::modules::databases::{browse, connections, edit::Filter, history};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::path::Path;
use tauri::Manager;

/// Rows per call when the agent doesn't say, and the most it may ask for, so a
/// big table doesn't flood its context.
const DEFAULT_ROWS: u32 = 50;
const MAX_ROWS: u32 = 500;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConnectionArgs {
    id: Option<String>,
    name: String,
    kind: String,
    transport: String,
    #[serde(default)]
    host: String,
    #[serde(default)]
    port: i64,
    #[serde(default)]
    container: String,
    #[serde(default)]
    username: String,
    password: Option<String>,
    #[serde(default)]
    default_database: String,
}

impl ConnectionArgs {
    /// The form's `ConnectionInput`, which takes camelCase.
    fn into_input(self) -> Result<connections::ConnectionInput, String> {
        serde_json::from_value(json!({
            "id": self.id,
            "name": self.name,
            "kind": self.kind,
            "transport": self.transport,
            "host": self.host,
            "port": self.port,
            "container": self.container,
            "username": self.username,
            "password": self.password,
            "defaultDatabase": self.default_database,
        }))
        .map_err(|e| e.to_string())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IdArgs {
    id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ContainerArgs {
    container: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum BrowseAction {
    Databases,
    Schemas,
    Tables,
    Structure,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BrowseArgs {
    action: BrowseAction,
    connection: String,
    database: Option<String>,
    schema: Option<String>,
    table: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RowsArgs {
    connection: String,
    database: String,
    table: String,
    limit: Option<u32>,
    offset: Option<u64>,
    order_by: Option<String>,
    filters: Option<Vec<Filter>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct QueryArgs {
    connection: String,
    database: String,
    sql: String,
    #[serde(default)]
    allow_write: bool,
    schema: Option<String>,
    max_rows: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum EditKind {
    Update,
    Insert,
    Delete,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EditArgs {
    kind: EditKind,
    row: Option<Map<String, Value>>,
    set: Option<Map<String, Value>>,
    values: Option<Map<String, Value>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ApplyEditsArgs {
    connection: String,
    database: String,
    table: String,
    edits: Vec<EditArgs>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AddColumnArgs {
    connection: String,
    database: String,
    table: String,
    name: String,
    data_type: String,
    nullable: Option<bool>,
    default_value: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExportTableArgs {
    connection: String,
    database: String,
    table: String,
    filters: Option<Vec<Filter>>,
    order_by: Option<String>,
    format: String,
    path: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExportQueryArgs {
    connection: String,
    database: String,
    sql: String,
    format: String,
    path: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileArgs {
    connection: String,
    database: String,
    path: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HistoryArgs {
    connection: String,
    limit: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConnectionOnly {
    connection: String,
}

/// A row as `{column: value}` into the `[[column, value], ...]` pairs the grid
/// sends. Values are text or null, as the grid holds them; a number or boolean
/// is taken as its text.
fn pairs(map: Option<Map<String, Value>>, field: &str) -> Result<Value, String> {
    let map = map.ok_or_else(|| format!("this edit needs `{field}`"))?;
    map.into_iter()
        .map(|(column, value)| {
            let value = match value {
                Value::Null => Value::Null,
                Value::String(s) => Value::String(s),
                Value::Number(n) => Value::String(n.to_string()),
                Value::Bool(b) => Value::String(b.to_string()),
                _ => return Err(format!("`{field}.{column}` must be text, a number, a boolean or null")),
            };
            Ok(json!([column, value]))
        })
        .collect::<Result<Vec<_>, _>>()
        .map(Value::Array)
}

/// The edit as `databases::edit::PendingEdit` deserializes it.
fn pending_edit(e: EditArgs) -> Result<Value, String> {
    Ok(match e.kind {
        EditKind::Update => json!({ "kind": "update", "row": pairs(e.row, "row")?, "set": pairs(e.set, "set")? }),
        EditKind::Insert => json!({ "kind": "insert", "values": pairs(e.values, "values")? }),
        EditKind::Delete => json!({ "kind": "delete", "row": pairs(e.row, "row")? }),
    })
}

/// Export and dump write wherever they're told; refusing an existing file keeps
/// them from overwriting anything, which is what lets them be Write tier.
fn new_file(path: &str) -> Result<(), String> {
    let p = Path::new(path);
    if !p.is_absolute() {
        return Err(format!("'{path}' must be an absolute path"));
    }
    if p.exists() {
        return Err(format!("{path} already exists; choose a new file name"));
    }
    Ok(())
}

fn connection_ref() -> Value {
    json!({
        "type": "string",
        "description": "Connection ref: a managed MySQL/PostgreSQL server's name (container name from db_list without `devspro_`), or `custom:<id>` for a saved connection from db_connections."
    })
}

fn database() -> Value {
    json!({ "type": "string", "description": "Database name, from db_browse action \"databases\"." })
}

fn table() -> Value {
    json!({ "type": "string", "description": "Table or view name from db_browse action \"tables\"; for PostgreSQL outside the search path, `schema.table`." })
}

fn filters() -> Value {
    json!({
        "type": "array",
        "description": "Conditions ANDed together.",
        "items": {
            "type": "object",
            "properties": {
                "column": { "type": "string" },
                "op": { "type": "string", "enum": ["eq", "ne", "contains", "not_contains", "starts_with", "ends_with", "gt", "gte", "lt", "lte", "is_null", "not_null"] },
                "value": { "type": "string", "description": "Compared as text; not needed for is_null / not_null." }
            },
            "required": ["column", "op"],
            "additionalProperties": false
        }
    })
}

fn order_by() -> Value {
    json!({ "type": "string", "description": "`<column>` or `<column> asc|desc`." })
}

fn format() -> Value {
    json!({ "type": "string", "enum": ["csv", "json", "sql"], "description": "File format; sql writes INSERT statements." })
}

fn new_path() -> Value {
    json!({ "type": "string", "description": "Absolute path of the file to create. Must not exist yet." })
}

fn connection_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "id": { "type": "string", "description": "A saved connection's id to update it; leave out to add a new one." },
            "name": { "type": "string", "description": "Label shown in the Data Browser." },
            "kind": { "type": "string", "enum": ["mysql", "postgres"] },
            "transport": { "type": "string", "enum": ["tcp", "docker"], "description": "tcp: reach host:port (this machine or remote). docker: run the client inside a container on this machine." },
            "host": { "type": "string", "description": "tcp only." },
            "port": { "type": "integer", "minimum": 1, "maximum": 65535, "description": "tcp only." },
            "container": { "type": "string", "description": "docker only: the container the database runs in." },
            "username": { "type": "string" },
            "password": { "type": "string", "description": "Stored in DevsPro. Leave out to keep the stored one when updating; \"\" clears it." },
            "default_database": { "type": "string", "description": "Database to open first." }
        },
        "required": ["name", "kind", "transport", "username"],
        "additionalProperties": false
    })
}

fn id_schema() -> Value {
    json!({
        "type": "object",
        "properties": { "id": { "type": "string", "description": "Saved connection id, from db_connections." } },
        "required": ["id"],
        "additionalProperties": false
    })
}

fn container_schema() -> Value {
    json!({
        "type": "object",
        "properties": { "container": { "type": "string", "description": "Name or id of a Docker container running MySQL/MariaDB or PostgreSQL." } },
        "required": ["container"],
        "additionalProperties": false
    })
}

fn browse_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "action": {
                "type": "string",
                "enum": ["databases", "schemas", "tables", "structure"],
                "description": "databases: databases on the server. schemas: PostgreSQL schemas in `database` (empty for MySQL). tables: tables and views in `database` (optionally one `schema`) with row estimates and sizes. structure: columns, primary key, indexes and foreign keys of `table`."
            },
            "connection": connection_ref(),
            "database": database(),
            "schema": { "type": "string", "description": "tables only: limit to this PostgreSQL schema." },
            "table": table()
        },
        "required": ["action", "connection"],
        "additionalProperties": false
    })
}

fn rows_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "connection": connection_ref(),
            "database": database(),
            "table": table(),
            "limit": { "type": "integer", "minimum": 1, "maximum": MAX_ROWS, "description": "Rows to return (default 50)." },
            "offset": { "type": "integer", "minimum": 0, "description": "Rows to skip, for paging: next page is offset + limit while it is below `total`." },
            "order_by": order_by(),
            "filters": filters()
        },
        "required": ["connection", "database", "table"],
        "additionalProperties": false
    })
}

fn query_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "connection": connection_ref(),
            "database": database(),
            "sql": { "type": "string", "description": "One SQL statement." },
            "allow_write": { "type": "boolean", "description": "Allow statements that change data or schema (and several statements). Default false: only a single SELECT / SHOW / DESCRIBE / EXPLAIN / WITH / TABLE / VALUES is accepted." },
            "schema": { "type": "string", "description": "PostgreSQL: resolve unqualified names in this schema first." },
            "max_rows": { "type": "integer", "minimum": 1, "maximum": MAX_ROWS, "description": "Most result rows to return (default 50); use LIMIT/OFFSET in the SQL to page." }
        },
        "required": ["connection", "database", "sql"],
        "additionalProperties": false
    })
}

fn row_map(what: &str) -> Value {
    json!({ "type": "object", "description": what, "additionalProperties": { "type": ["string", "number", "boolean", "null"] } })
}

fn apply_edits_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "connection": connection_ref(),
            "database": database(),
            "table": table(),
            "edits": {
                "type": "array",
                "minItems": 1,
                "items": {
                    "type": "object",
                    "properties": {
                        "kind": { "type": "string", "enum": ["update", "insert", "delete"] },
                        "row": row_map("update / delete: the row as db_table_rows returned it, {column: value}; at least its primary key columns. The key is taken from the table's real primary key."),
                        "set": row_map("update: {column: new value}; null sets NULL."),
                        "values": row_map("insert: {column: value} of the new row.")
                    },
                    "required": ["kind"],
                    "additionalProperties": false
                }
            }
        },
        "required": ["connection", "database", "table", "edits"],
        "additionalProperties": false
    })
}

fn add_column_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "connection": connection_ref(),
            "database": database(),
            "table": table(),
            "name": { "type": "string", "description": "New column name." },
            "data_type": { "type": "string", "description": "Column type, e.g. VARCHAR(255), INT, NUMERIC(10, 2), TIMESTAMP." },
            "nullable": { "type": "boolean", "description": "Default true. A NOT NULL column on a table with rows needs default_value." },
            "default_value": { "type": "string" }
        },
        "required": ["connection", "database", "table", "name", "data_type"],
        "additionalProperties": false
    })
}

fn export_table_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "connection": connection_ref(),
            "database": database(),
            "table": table(),
            "filters": filters(),
            "order_by": order_by(),
            "format": format(),
            "path": new_path()
        },
        "required": ["connection", "database", "table", "format", "path"],
        "additionalProperties": false
    })
}

fn export_query_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "connection": connection_ref(),
            "database": database(),
            "sql": { "type": "string", "description": "One read-only statement (SELECT / SHOW / WITH ...)." },
            "format": format(),
            "path": new_path()
        },
        "required": ["connection", "database", "sql", "format", "path"],
        "additionalProperties": false
    })
}

fn dump_schema() -> Value {
    json!({
        "type": "object",
        "properties": { "connection": connection_ref(), "database": database(), "path": new_path() },
        "required": ["connection", "database", "path"],
        "additionalProperties": false
    })
}

fn restore_dump_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "connection": connection_ref(),
            "database": database(),
            "path": { "type": "string", "description": "Absolute path of a .sql dump (e.g. from db_dump)." }
        },
        "required": ["connection", "database", "path"],
        "additionalProperties": false
    })
}

fn history_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "connection": connection_ref(),
            "limit": { "type": "integer", "minimum": 1, "maximum": 500, "description": "Entries to return, newest first (default 50)." }
        },
        "required": ["connection"],
        "additionalProperties": false
    })
}

fn connection_only_schema() -> Value {
    json!({ "type": "object", "properties": { "connection": connection_ref() }, "required": ["connection"], "additionalProperties": false })
}

fn need(value: Option<String>, what: &str) -> Result<String, String> {
    value.filter(|v| !v.is_empty()).ok_or_else(|| format!("this action needs `{what}`"))
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool {
            name: "db_connections",
            title: "List saved database connections",
            description: "Saved connections to MySQL / PostgreSQL servers DevsPro doesn't run (host:port or a \
                          Docker container): id, name, engine, where it points, user, default database and \
                          whether a password is stored (never the password). Use `custom:<id>` as the \
                          connection ref in other db_ tools; managed servers from db_list need no saved \
                          connection.",
            module: "data-browser",
            tier: Tier::Read,
            input_schema: no_arguments,
            handler: |app, _args| connections::databases_connections_list(app.state()).and_then(to_value),
        },
        Tool {
            name: "db_connection_save",
            title: "Add or update a saved database connection",
            description: "Saves a connection to a MySQL / PostgreSQL server (new when id is left out, else \
                          updates that one) and returns it without its password. Check it first with \
                          db_connection_test.",
            module: "data-browser",
            tier: Tier::Write,
            input_schema: connection_schema,
            handler: |app, args| {
                let a: ConnectionArgs = parse(args)?;
                connections::databases_connections_save(app.state(), a.into_input()?).and_then(to_value)
            },
        },
        Tool {
            name: "db_connection_delete",
            title: "Delete a saved database connection",
            description: "Forgets a saved connection and its stored password. The database itself is not \
                          touched.",
            module: "data-browser",
            tier: Tier::Destructive,
            input_schema: id_schema,
            handler: |app, args| {
                let a: IdArgs = parse(args)?;
                connections::databases_connections_delete(app.state(), a.id).map(|_| json!({ "ok": true }))
            },
        },
        Tool {
            name: "db_connection_test",
            title: "Test a database connection",
            description: "Connects with the given details (same fields as db_connection_save; with an id and \
                          no password the stored password is used) and reports the server version. Saves \
                          nothing.",
            module: "data-browser",
            tier: Tier::Read,
            input_schema: connection_schema,
            handler: |app, args| {
                let a: ConnectionArgs = parse(args)?;
                browse::databases_test_connection(app.state(), a.into_input()?).map(Value::String)
            },
        },
        Tool {
            name: "db_inspect_container",
            title: "Read a database container's credentials",
            description: "Reads a MySQL / MariaDB / PostgreSQL container's environment and returns the \
                          engine, admin user, password and database it was started with, for filling in \
                          db_connection_save. Returns a credential, so it is only available when the user \
                          has granted secrets.",
            module: "data-browser",
            tier: Tier::Secret,
            input_schema: container_schema,
            handler: |_app, args| {
                let a: ContainerArgs = parse(args)?;
                connections::databases_inspect_container(a.container).and_then(to_value)
            },
        },
        Tool {
            name: "db_browse",
            title: "Browse databases, schemas, tables and structure",
            description: "Explores a MySQL / PostgreSQL server: its databases, then a database's schemas or \
                          tables, then a table's structure (columns, types, primary key, indexes, foreign \
                          keys). Start with action \"databases\". Read-only.",
            module: "data-browser",
            tier: Tier::Read,
            input_schema: browse_schema,
            handler: |app, args| {
                let a: BrowseArgs = parse(args)?;
                match a.action {
                    BrowseAction::Databases => {
                        browse::databases_list_databases(app.clone(), app.state(), a.connection).and_then(to_value)
                    }
                    BrowseAction::Schemas => {
                        let database = need(a.database, "database")?;
                        browse::databases_list_schemas(app.clone(), app.state(), a.connection, database)
                            .and_then(to_value)
                    }
                    BrowseAction::Tables => {
                        let database = need(a.database, "database")?;
                        browse::databases_list_tables(app.clone(), app.state(), a.connection, database, a.schema)
                            .and_then(to_value)
                    }
                    BrowseAction::Structure => {
                        let database = need(a.database, "database")?;
                        let table = need(a.table, "table")?;
                        browse::databases_table_structure(app.clone(), app.state(), a.connection, database, table)
                            .and_then(to_value)
                    }
                }
            },
        },
        Tool {
            name: "db_table_rows",
            title: "Read a table's rows",
            description: "A page of a table's or view's rows (default 50, at most 500), optionally filtered \
                          and sorted, with column types and `total` matching rows. Page with offset. NULL is \
                          shown as the text \"NULL\". Read-only.",
            module: "data-browser",
            tier: Tier::Read,
            input_schema: rows_schema,
            handler: |app, args| {
                let a: RowsArgs = parse(args)?;
                browse::databases_table_rows(
                    app.clone(),
                    app.state(),
                    a.connection,
                    a.database,
                    a.table,
                    a.limit.unwrap_or(DEFAULT_ROWS).clamp(1, MAX_ROWS),
                    a.offset.unwrap_or(0),
                    a.order_by,
                    a.filters,
                    None,
                )
                .and_then(to_value)
            },
        },
        Tool {
            name: "db_query",
            title: "Run SQL",
            description: "Runs one SQL statement on a MySQL / PostgreSQL connection and returns the first \
                          result set (at most max_rows rows; `truncated` says if there were more). Without \
                          allow_write only a single read statement is accepted, but that check reads the SQL \
                          text, so the user approves every call. With allow_write anything runs; that fails \
                          while the connection is in read-only mode, which only the user can switch. Logged in \
                          the query history.",
            module: "data-browser",
            tier: Tier::Exec,
            input_schema: query_schema,
            handler: |app, args| {
                let a: QueryArgs = parse(args)?;
                let max = a.max_rows.unwrap_or(DEFAULT_ROWS).clamp(1, MAX_ROWS) as usize;
                let mut rs = browse::databases_query(
                    app.clone(),
                    app.state(),
                    a.connection,
                    a.database,
                    a.sql,
                    Some(a.allow_write),
                    a.schema,
                )?;
                let row_count = rs.rows.len();
                rs.rows.truncate(max);
                Ok(json!({
                    "columns": rs.columns,
                    "rows": rs.rows,
                    "row_count": row_count,
                    "truncated": row_count > max,
                }))
            },
        },
        Tool {
            name: "db_apply_edits",
            title: "Insert, update or delete rows",
            description: "Applies row edits to one table in a single transaction: update and delete find \
                          the row by the table's primary key (taken from the `row` values you pass, as \
                          db_table_rows returned them); tables without a primary key can't be edited this \
                          way. Read db_browse structure first. Fails while the connection is in read-only \
                          mode (the default), which only the user can switch in the Data Browser.",
            module: "data-browser",
            tier: Tier::Destructive,
            input_schema: apply_edits_schema,
            handler: |app, args| {
                let a: ApplyEditsArgs = parse(args)?;
                let edits = a.edits.into_iter().map(pending_edit).collect::<Result<Vec<_>, _>>()?;
                let edits = serde_json::from_value(Value::Array(edits)).map_err(|e| e.to_string())?;
                browse::databases_apply_edits(app.clone(), app.state(), a.connection, a.database, a.table, edits)
                    .map(Value::String)
            },
        },
        Tool {
            name: "db_add_column",
            title: "Add a column to a table",
            description: "Runs ALTER TABLE ... ADD COLUMN on an existing table. A schema change; prefer the \
                          project's migrations when it has them. Fails while the connection is in read-only \
                          mode (the default), which only the user can switch in the Data Browser.",
            module: "data-browser",
            tier: Tier::Destructive,
            input_schema: add_column_schema,
            handler: |app, args| {
                let a: AddColumnArgs = parse(args)?;
                browse::databases_add_column(
                    app.clone(),
                    app.state(),
                    a.connection,
                    a.database,
                    a.table,
                    a.name,
                    a.data_type,
                    a.nullable,
                    a.default_value,
                )
                .map(Value::String)
            },
        },
        Tool {
            name: "db_export_table",
            title: "Export a table to a file",
            description: "Writes all of a table's rows (optionally filtered and sorted) to a new CSV, JSON \
                          or SQL INSERT file. Refuses a path that already exists.",
            module: "data-browser",
            tier: Tier::Write,
            input_schema: export_table_schema,
            handler: |app, args| {
                let a: ExportTableArgs = parse(args)?;
                new_file(&a.path)?;
                browse::databases_export(
                    app.clone(),
                    app.state(),
                    a.connection,
                    a.database,
                    None,
                    Some(a.table),
                    a.filters,
                    a.order_by,
                    a.format,
                    a.path,
                )
                .map(Value::String)
            },
        },
        Tool {
            name: "db_export_query",
            title: "Export a query's result to a file",
            description: "Runs one read-only SQL statement and writes its rows to a new CSV, JSON or SQL \
                          INSERT file. Runs your SQL, so the user approves each call. Refuses a path that \
                          already exists.",
            module: "data-browser",
            tier: Tier::Exec,
            input_schema: export_query_schema,
            handler: |app, args| {
                let a: ExportQueryArgs = parse(args)?;
                new_file(&a.path)?;
                browse::databases_export(
                    app.clone(),
                    app.state(),
                    a.connection,
                    a.database,
                    Some(a.sql),
                    None,
                    None,
                    None,
                    a.format,
                    a.path,
                )
                .map(Value::String)
            },
        },
        Tool {
            name: "db_dump",
            title: "Dump a database to a file",
            description: "Writes a full SQL dump (mysqldump / pg_dump) of one database to a new file, for \
                          db_restore_dump later. Works for managed servers and saved connections. Refuses a \
                          path that already exists.",
            module: "data-browser",
            tier: Tier::Write,
            input_schema: dump_schema,
            handler: |app, args| {
                let a: FileArgs = parse(args)?;
                new_file(&a.path)?;
                browse::databases_dump(app.clone(), app.state(), a.connection, a.database, a.path).map(Value::String)
            },
        },
        Tool {
            name: "db_restore_dump",
            title: "Restore a SQL dump into a database",
            description: "Runs a SQL dump file against a database, which can overwrite or drop its tables. \
                          Consider db_dump first. Fails while the connection is in read-only mode (the \
                          default), which only the user can switch in the Data Browser.",
            module: "data-browser",
            tier: Tier::Destructive,
            input_schema: restore_dump_schema,
            handler: |app, args| {
                let a: FileArgs = parse(args)?;
                browse::databases_restore_dump(app.clone(), app.state(), a.connection, a.database, a.path)
                    .map(Value::String)
            },
        },
        Tool {
            name: "db_history",
            title: "Read the SQL query history",
            description: "SQL statements recently run on a connection (from the Data Browser's console or \
                          db_query), newest first, with database, success, row count, duration and time.",
            module: "data-browser",
            tier: Tier::Read,
            input_schema: history_schema,
            handler: |app, args| {
                let a: HistoryArgs = parse(args)?;
                history::databases_history_list(app.state(), a.connection, a.limit).and_then(to_value)
            },
        },
        Tool {
            name: "db_history_clear",
            title: "Clear the SQL query history",
            description: "Deletes a connection's whole query history. The databases are not touched.",
            module: "data-browser",
            tier: Tier::Destructive,
            input_schema: connection_only_schema,
            handler: |app, args| {
                let a: ConnectionOnly = parse(args)?;
                history::databases_history_clear(app.state(), a.connection).map(|_| json!({ "ok": true }))
            },
        },
    ]
}
