//! Tools of the Nginx & SSL module: the web server (nginx or Apache), the local
//! root CA, PHP, ports, sites, public tunnels and the new-project scaffolding.

use super::super::registry::{done, no_arguments, parse, to_value, Tier, Tool};
use crate::modules::nginx_ssl::{
    apache, ca, laravel, locate, nginx, php_fpm, ports, sites,
    web_server::{self, WebServer},
};
use crate::modules::scaffold::{self, wizard};
use crate::modules::tunnel;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use tauri::{AppHandle, Manager};

const MODULE: &str = "nginx-ssl";

/// Where `nginx_ssl_suggest_port` starts looking, as the Add-site form does.
const SUGGEST_FROM: u16 = 3000;

// ---------------------------------------------------------------------------
// Argument types
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ServerArgs {
    server: WebServer,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum NginxAction {
    Start,
    Stop,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NginxControlArgs {
    action: NginxAction,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SuggestPortArgs {
    start: Option<u16>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PortArgs {
    port: u16,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PrecheckArgs {
    hostname: Option<String>,
    project_path: Option<String>,
    port: Option<u16>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum BackendKind {
    Port,
    Laravel,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AddSiteArgs {
    hostname: String,
    backend: BackendKind,
    name: Option<String>,
    port: Option<u16>,
    project_path: Option<String>,
    php_version: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IdArgs {
    id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EnabledArgs {
    id: String,
    enabled: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PhpVersionArgs {
    id: String,
    php_version: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LimitsArgs {
    id: String,
    limits: Map<String, Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SiteIdArgs {
    site_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScaffoldLaravelArgs {
    parent_dir: String,
    project_name: String,
    hostname: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum TemplateArg {
    Laravel,
    Existing,
    Blank,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WizardArgs {
    name: String,
    parent_dir: String,
    template: TemplateArg,
    domain: String,
    php_version: Option<String>,
    db_connection: Option<String>,
    db_name: Option<String>,
    #[serde(default)]
    write_env: bool,
    #[serde(default)]
    run_migrations: bool,
}

// ---------------------------------------------------------------------------
// Schemas
// ---------------------------------------------------------------------------

fn server_prop() -> Value {
    json!({ "type": "string", "enum": ["nginx", "apache"] })
}

fn server_schema() -> Value {
    json!({ "type": "object", "properties": { "server": server_prop() }, "required": ["server"], "additionalProperties": false })
}

fn nginx_control_schema() -> Value {
    json!({
        "type": "object",
        "properties": { "action": { "type": "string", "enum": ["start", "stop"] } },
        "required": ["action"],
        "additionalProperties": false
    })
}

fn port_prop(description: &str) -> Value {
    json!({ "type": "integer", "minimum": 1, "maximum": 65535, "description": description })
}

fn suggest_port_schema() -> Value {
    json!({
        "type": "object",
        "properties": { "start": port_prop("Scan upward from this port (default 3000); up to 200 ports are tried.") },
        "additionalProperties": false
    })
}

fn port_schema() -> Value {
    json!({
        "type": "object",
        "properties": { "port": port_prop("Local port to probe on 127.0.0.1.") },
        "required": ["port"],
        "additionalProperties": false
    })
}

fn precheck_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "hostname": { "type": "string", "description": "Hostname you plan to use, e.g. `myapp.test`." },
            "project_path": { "type": "string", "description": "Absolute path of a Laravel project folder to validate." },
            "port": port_prop("Port your app listens on; reports whether something answers there.")
        },
        "additionalProperties": false
    })
}

fn add_site_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "hostname": { "type": "string", "description": "Local hostname to serve, e.g. `myapp.test`. Letters, digits, dots and hyphens." },
            "backend": { "type": "string", "enum": ["port", "laravel"], "description": "`port`: reverse-proxy to an app already listening on a local port. `laravel`: serve a Laravel project's public/ through PHP directly." },
            "name": { "type": "string", "description": "Display name (default: the hostname). Must be unique among sites." },
            "port": port_prop("Required for backend `port`: the local port your app listens on."),
            "project_path": { "type": "string", "description": "Required for backend `laravel`: absolute path of the project folder (has `artisan` and `public/index.php`)." },
            "php_version": { "type": "string", "description": "Laravel only: pin a PHP version from php_versions (e.g. `8.3`). Leave out for the system default." }
        },
        "required": ["hostname", "backend"],
        "additionalProperties": false
    })
}

fn site_id() -> Value {
    json!({ "type": "string", "description": "The site's id, from site_list." })
}

fn id_only_schema() -> Value {
    json!({ "type": "object", "properties": { "id": site_id() }, "required": ["id"], "additionalProperties": false })
}

fn enabled_schema() -> Value {
    json!({
        "type": "object",
        "properties": { "id": site_id(), "enabled": { "type": "boolean" } },
        "required": ["id", "enabled"],
        "additionalProperties": false
    })
}

fn php_version_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "id": site_id(),
            "php_version": { "type": "string", "description": "A version from php_versions (e.g. `8.2`), or `default` to unpin and use the system default." }
        },
        "required": ["id", "php_version"],
        "additionalProperties": false
    })
}

fn limits_schema() -> Value {
    let size = |d: &str| json!({ "type": ["string", "null"], "description": d });
    let int = |d: &str| json!({ "type": ["integer", "null"], "minimum": 0, "description": d });
    json!({
        "type": "object",
        "properties": {
            "id": site_id(),
            "limits": {
                "type": "object",
                "description": "Only the settings to change; others keep their current value. null resets one to the system default.",
                "properties": {
                    "max_upload_size": size("Upload / request body cap, digits with optional K/M/G, e.g. `64M`. Sets client_max_body_size, upload_max_filesize and post_max_size together."),
                    "memory_limit": size("PHP memory_limit, e.g. `512M`."),
                    "max_execution_time": int("PHP max_execution_time in seconds (also the proxy read timeout)."),
                    "max_input_vars": int("PHP max_input_vars."),
                    "extra_nginx": size("Raw nginx directives added inside the site's server{} block. Must keep braces balanced."),
                    "extra_apache": size("Raw Apache directives added inside the site's <VirtualHost *:443>.")
                },
                "additionalProperties": false
            }
        },
        "required": ["id", "limits"],
        "additionalProperties": false
    })
}

fn tunnel_site_schema() -> Value {
    json!({ "type": "object", "properties": { "site_id": site_id() }, "required": ["site_id"], "additionalProperties": false })
}

fn scaffold_laravel_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "parent_dir": { "type": "string", "description": "Absolute path of an existing folder to create the project in." },
            "project_name": { "type": "string", "description": "Folder and site name: 1-100 letters, digits, - or _, not starting with - or _." },
            "hostname": { "type": "string", "description": "Local hostname for the site, e.g. `myapp.test`." }
        },
        "required": ["parent_dir", "project_name", "hostname"],
        "additionalProperties": false
    })
}

fn wizard_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "name": { "type": "string", "description": "Project folder and site name: 1-100 letters, digits, - or _." },
            "parent_dir": { "type": "string", "description": "Absolute path of the folder the project lives in (the project is <parent_dir>/<name>)." },
            "template": { "type": "string", "enum": ["laravel", "existing", "blank"], "description": "`laravel`: composer create-project laravel/laravel. `existing`: <parent_dir>/<name> already exists. `blank`: create an empty folder." },
            "domain": { "type": "string", "description": "Local hostname, e.g. `myapp.test`." },
            "php_version": { "type": "string", "description": "Pin a PHP version from php_versions; leave out for the default." },
            "db_connection": { "type": "string", "description": "To also create a database: DevsPro's database service to create it on (`mysql`, `postgres` or `mongo`, i.e. the container devspro_<name> from the Databases module). Needs db_name." },
            "db_name": { "type": "string", "description": "Name of the database to create (letters, digits, underscores)." },
            "write_env": { "type": "boolean", "description": "Write APP_URL (and the DB_* values, if a database is created) into the project's .env." },
            "run_migrations": { "type": "boolean", "description": "Run `php artisan key:generate` (if APP_KEY is empty) and `php artisan migrate --force`." }
        },
        "required": ["name", "parent_dir", "template", "domain"],
        "additionalProperties": false
    })
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn find_site(app: &AppHandle, id: &str) -> Result<sites::Site, String> {
    sites::nginx_ssl_list_sites(app.state())?
        .into_iter()
        .find(|s| s.id == id)
        .ok_or_else(|| format!("no site with id {id}; call site_list for the ids"))
}

fn installed_php_versions() -> Vec<String> {
    php_fpm::nginx_ssl_list_php_versions().into_iter().map(|v| v.version).collect()
}

/// The checks the Add-site form makes before it submits, made here so an agent
/// gets a clear refusal instead of a half-applied site.
fn add_site(app: &AppHandle, a: AddSiteArgs) -> Result<Value, String> {
    let hostname = a.hostname.trim().to_lowercase();
    if hostname.is_empty() {
        return Err("hostname is required".to_string());
    }
    if sites::nginx_ssl_hostname_conflict(hostname.clone()) {
        return Err(format!(
            "{hostname} already resolves to another address in the hosts file, outside DevsPro's block. \
             Pick another hostname, or change that entry first (hosts_read, hosts_update, hosts_remove)."
        ));
    }
    let name = a.name.filter(|n| !n.trim().is_empty()).unwrap_or_else(|| hostname.clone());
    let mut warnings: Vec<String> = Vec::new();

    let site = match a.backend {
        BackendKind::Port => {
            if a.project_path.is_some() || a.php_version.is_some() {
                return Err("project_path and php_version are for backend `laravel`, not `port`".to_string());
            }
            let Some(port) = a.port else {
                let hint = ports::nginx_ssl_suggest_port(SUGGEST_FROM)
                    .map(|p| format!(" If your app isn't running yet, {p} is a free port to start it on."))
                    .unwrap_or_default();
                return Err(format!("port is required for backend `port`: the local port your app listens on.{hint}"));
            };
            if !ports::nginx_ssl_check_port(port) {
                warnings.push(format!(
                    "nothing is listening on port {port} yet; the site answers 502 until your app runs there"
                ));
            }
            sites::nginx_ssl_add_site(app.clone(), app.state(), name, hostname, "port".to_string(), Some(port), None, None)?
        }
        BackendKind::Laravel => {
            if a.port.is_some() {
                return Err("port is for backend `port`; a Laravel site is served through PHP directly".to_string());
            }
            let path = a
                .project_path
                .filter(|p| !p.trim().is_empty())
                .ok_or("project_path is required for backend `laravel`: the project's absolute folder path")?;
            laravel::nginx_ssl_validate_laravel_project(path.clone())?;
            let php_version = a.php_version.filter(|v| !v.trim().is_empty());
            match &php_version {
                Some(version) => {
                    let installed = installed_php_versions();
                    if !installed.iter().any(|v| v == version) {
                        return Err(format!(
                            "PHP {version} isn't available here (installed: {}). Leave php_version out for the default.",
                            if installed.is_empty() { "none".to_string() } else { installed.join(", ") }
                        ));
                    }
                }
                None => {
                    let detection = php_fpm::nginx_ssl_detect_php_fpm();
                    if !detection.found {
                        return Err(format!("no usable PHP was found for Laravel sites: {}", detection.install_hint));
                    }
                }
            }
            sites::nginx_ssl_add_site(
                app.clone(),
                app.state(),
                name,
                hostname,
                "laravel".to_string(),
                None,
                Some(path),
                php_version,
            )?
        }
    };
    let url = format!("https://{}", site.hostname);
    Ok(json!({ "site": site, "url": url, "warnings": warnings }))
}

/// Merges the agent's changes over the site's current limits, so leaving a
/// setting out keeps it rather than resetting it.
fn set_limits(app: &AppHandle, a: LimitsArgs) -> Result<Value, String> {
    let site = find_site(app, &a.id)?;
    let mut merged = to_value(&site.limits)?;
    let fields = merged.as_object_mut().ok_or("site limits are not an object")?;
    for (key, value) in a.limits {
        if !fields.contains_key(&key) {
            return Err(format!("unknown limit {key}; known: {}", fields.keys().cloned().collect::<Vec<_>>().join(", ")));
        }
        fields.insert(key, value);
    }
    let limits = serde_json::from_value(merged).map_err(|e| format!("invalid limits: {e}"))?;
    sites::nginx_ssl_set_site_limits(app.clone(), app.state(), a.id.clone(), limits)?;
    to_value(find_site(app, &a.id)?.limits)
}

fn wizard_plan(a: WizardArgs) -> wizard::WizardPlan {
    let create_database = a.db_connection.is_some() || a.db_name.is_some();
    wizard::WizardPlan {
        name: a.name,
        parent_dir: a.parent_dir,
        template: match a.template {
            TemplateArg::Laravel => wizard::Template::Laravel,
            TemplateArg::Existing => wizard::Template::Existing,
            TemplateArg::Blank => wizard::Template::Blank,
        },
        domain: a.domain,
        php_version: a.php_version,
        create_database,
        db_connection: a.db_connection,
        db_name: a.db_name,
        write_env: a.write_env,
        run_migrations: a.run_migrations,
        // Launching an editor on the user's desktop isn't something an agent needs.
        open_in_editor: None,
    }
}

// ---------------------------------------------------------------------------
// Tools
// ---------------------------------------------------------------------------

pub fn tools() -> Vec<Tool> {
    vec![
        Tool {
            name: "webserver_status",
            title: "Web server status",
            description: "Which web server DevsPro writes its local sites for (nginx or Apache), and for each: \
                          whether it is installed, binary/config paths, version, whether it is running and who \
                          manages it (DevsPro, or a bundle such as Laragon/XAMPP). Call this before changing sites. \
                          On Windows, quitting DevsPro stops the nginx it started, so it may need webserver_nginx_control first.",
            module: MODULE,
            tier: Tier::Read,
            input_schema: no_arguments,
            handler: |app, _args| {
                Ok(json!({
                    "sites_served_by": web_server::nginx_ssl_get_web_server(app.state())?,
                    "nginx": nginx::nginx_ssl_detect_nginx(app.state()),
                    "apache": apache::nginx_ssl_detect_apache(app.state()),
                }))
            },
        },
        Tool {
            name: "webserver_nginx_control",
            title: "Start or stop nginx",
            description: "Starts or stops nginx (as DevsPro's own process on Windows, via systemd elsewhere, which \
                          shows the OS admin prompt). Stopping takes every local site offline until it is started \
                          again. Refuses an nginx that a bundle like Laragon manages. On Windows, quitting DevsPro \
                          stops the nginx it started, so start it if webserver_status says it isn't running.",
            module: MODULE,
            tier: if cfg!(windows) { Tier::Write } else { Tier::Elevated },
            input_schema: nginx_control_schema,
            handler: |app, args| {
                let a: NginxControlArgs = parse(args)?;
                match a.action {
                    NginxAction::Start => nginx::nginx_ssl_start_nginx(app.clone(), app.state()),
                    NginxAction::Stop => nginx::nginx_ssl_stop_nginx(app.clone(), app.state()),
                }
                .map(Value::String)
            },
        },
        Tool {
            name: "webserver_reload",
            title: "Test and reload a web server",
            description: "Tests nginx's or Apache's configuration and reloads it (through the OS admin prompt), e.g. \
                          after a config change made outside DevsPro. Touches no site files.",
            module: MODULE,
            tier: Tier::Elevated,
            input_schema: server_schema,
            handler: |app, args| {
                let a: ServerArgs = parse(args)?;
                sites::nginx_ssl_reload_server(app.clone(), app.state(), a.server).map(Value::String)
            },
        },
        Tool {
            name: "webserver_switch",
            title: "Serve sites with nginx or Apache",
            description: "Moves every DevsPro site to the given web server: rewrites each enabled site's config for \
                          it, wires it in, tests and reloads it (OS admin prompt), then removes the old server's \
                          copies. Nothing changes if the new server rejects the set. The old server keeps running and \
                          holds ports 80/443 until stopped. Check webserver_status first: the target must be installed.",
            module: MODULE,
            tier: Tier::Elevated,
            input_schema: server_schema,
            handler: |app, args| {
                let a: ServerArgs = parse(args)?;
                sites::nginx_ssl_set_web_server(app.clone(), app.state(), a.server).map(Value::String)
            },
        },
        Tool {
            name: "webserver_install",
            title: "Install nginx or Apache",
            description: "Installs nginx or Apache with the system package manager (apt/dnf/pacman, winget for nginx \
                          on Windows) through the OS admin prompt. Fails when webserver_status reports no \
                          package_manager for it.",
            module: MODULE,
            tier: Tier::Elevated,
            input_schema: server_schema,
            handler: |app, args| {
                let a: ServerArgs = parse(args)?;
                match a.server {
                    WebServer::Nginx => nginx::nginx_ssl_install_nginx(app.clone()),
                    WebServer::Apache => apache::nginx_ssl_install_apache(app.clone()),
                }
                .map(Value::String)
            },
        },
        Tool {
            name: "webserver_forget_path",
            title: "Forget a web server's remembered path",
            description: "Drops the binary path DevsPro remembered for nginx or Apache, so the next detection searches \
                          again — use it when that install was moved or replaced. Returns the fresh detection.",
            module: MODULE,
            tier: Tier::Write,
            input_schema: server_schema,
            handler: |app, args| {
                let a: ServerArgs = parse(args)?;
                locate::nginx_ssl_forget_server_path(app.state(), a.server)?;
                match a.server {
                    WebServer::Nginx => to_value(nginx::nginx_ssl_detect_nginx(app.state())),
                    WebServer::Apache => to_value(apache::nginx_ssl_detect_apache(app.state())),
                }
            },
        },
        Tool {
            name: "ssl_ca_status",
            title: "Local root CA status",
            description: "Whether DevsPro's local root certificate authority (which signs every site's HTTPS \
                          certificate) exists, when it expires, and whether the OS trust store trusts it: \
                          `trusted` (null where it can't be checked) and `trusted_in` (Windows: LocalMachine\\Root \
                          or CurrentUser\\Root; Linux: the system bundle). Not trusted: ssl_ca_install.",
            module: MODULE,
            tier: Tier::Read,
            input_schema: no_arguments,
            handler: |app, _args| ca::nginx_ssl_ca_status(app.clone()).and_then(to_value),
        },
        Tool {
            name: "ssl_ca_ensure",
            title: "Create the local root CA",
            description: "Creates DevsPro's local root CA if it doesn't exist yet (an existing one is kept) and \
                          returns its status. It is not trusted by browsers until ssl_ca_install.",
            module: MODULE,
            tier: Tier::Write,
            input_schema: no_arguments,
            handler: |app, _args| ca::nginx_ssl_ca_ensure(app.clone()).and_then(to_value),
        },
        Tool {
            name: "ssl_ca_install",
            title: "Trust the local root CA",
            description: "Adds DevsPro's local root CA to the OS trust store (and the browsers' NSS databases on \
                          Linux, installing certutil if needed) through the OS admin prompt, so local sites open \
                          over HTTPS without warnings. Creates the CA first if missing.",
            module: MODULE,
            tier: Tier::Elevated,
            input_schema: no_arguments,
            handler: |app, _args| ca::nginx_ssl_ca_install(app.clone()).map(Value::String),
        },
        Tool {
            name: "php_versions",
            title: "Installed PHP versions",
            description: "The PHP that Laravel sites can be served with: the system default (found, version, \
                          fastcgi target, and an install hint when none is found) and every installed version a \
                          site can be pinned to.",
            module: MODULE,
            tier: Tier::Read,
            input_schema: no_arguments,
            handler: |_app, _args| {
                Ok(json!({
                    "default": php_fpm::nginx_ssl_detect_php_fpm(),
                    "versions": php_fpm::nginx_ssl_list_php_versions(),
                }))
            },
        },
        Tool {
            name: "port_suggest_free",
            title: "Find a free local port",
            description: "The first port on 127.0.0.1 that nothing is bound to, scanning upward from `start` \
                          (default 3000, up to 200 ports). Returns null when all are taken.",
            module: MODULE,
            tier: Tier::Read,
            input_schema: suggest_port_schema,
            handler: |_app, args| {
                let a: SuggestPortArgs = parse(args)?;
                Ok(json!({ "port": ports::nginx_ssl_suggest_port(a.start.unwrap_or(SUGGEST_FROM)) }))
            },
        },
        Tool {
            name: "port_check",
            title: "Is something listening on a port",
            description: "Whether something accepts connections on 127.0.0.1:<port> right now — e.g. whether your \
                          app is up before pointing a site at it.",
            module: MODULE,
            tier: Tier::Read,
            input_schema: port_schema,
            handler: |_app, args| {
                let a: PortArgs = parse(args)?;
                Ok(json!({ "port": a.port, "listening": ports::nginx_ssl_check_port(a.port) }))
            },
        },
        Tool {
            name: "site_list",
            title: "List local sites",
            description: "DevsPro's local HTTPS sites: id, name, hostname, backend (a proxied port, or a Laravel \
                          project with its pinned PHP version), per-site limits, enabled, and certificate expiry.",
            module: MODULE,
            tier: Tier::Read,
            input_schema: no_arguments,
            handler: |app, _args| sites::nginx_ssl_list_sites(app.state()).and_then(to_value),
        },
        Tool {
            name: "site_precheck",
            title: "Check a planned site",
            description: "The checks site_add makes, without changing anything: whether a hostname already points \
                          somewhere else in the hosts file, whether a folder is a Laravel project, and whether \
                          something listens on a port. Give any of hostname, project_path, port.",
            module: MODULE,
            tier: Tier::Read,
            input_schema: precheck_schema,
            handler: |_app, args| {
                let a: PrecheckArgs = parse(args)?;
                let mut out = Map::new();
                if let Some(hostname) = a.hostname {
                    let hostname = hostname.trim().to_lowercase();
                    out.insert(
                        "hostname_conflict".into(),
                        json!(sites::nginx_ssl_hostname_conflict(hostname.clone())),
                    );
                    out.insert("hostname".into(), json!(hostname));
                }
                if let Some(path) = a.project_path {
                    let check = laravel::nginx_ssl_validate_laravel_project(path);
                    out.insert("laravel_project_ok".into(), json!(check.is_ok()));
                    if let Err(e) = check {
                        out.insert("laravel_project_error".into(), json!(e));
                    }
                }
                if let Some(port) = a.port {
                    out.insert("port_listening".into(), json!(ports::nginx_ssl_check_port(port)));
                }
                if out.is_empty() {
                    return Err("give at least one of hostname, project_path, port".to_string());
                }
                Ok(Value::Object(out))
            },
        },
        Tool {
            name: "site_add",
            title: "Add a local HTTPS site",
            description: "Creates a local HTTPS site: issues a certificate from DevsPro's root CA, writes the web \
                          server config, adds the hostname to the hosts file and reloads the server, all in one OS \
                          admin prompt. First refuses a hostname that already resolves elsewhere, a folder that isn't \
                          a Laravel project, or a PHP version that isn't installed; warns when nothing listens on the \
                          port yet. Check webserver_status first (on Windows, quitting DevsPro stops the nginx it \
                          started, so start it with webserver_nginx_control), and ssl_ca_install for trusted HTTPS.",
            module: MODULE,
            tier: Tier::Elevated,
            input_schema: add_site_schema,
            handler: |app, args| {
                let a: AddSiteArgs = parse(args)?;
                add_site(app, a)
            },
        },
        Tool {
            name: "site_set_enabled",
            title: "Enable or disable a site",
            description: "Enables a site (writes its config and hosts entry) or disables it (removes them, keeping the \
                          site and certificate in DevsPro), then reloads the web server through the OS admin prompt.",
            module: MODULE,
            tier: Tier::Elevated,
            input_schema: enabled_schema,
            handler: |app, args| {
                let a: EnabledArgs = parse(args)?;
                let enabled = a.enabled;
                sites::nginx_ssl_set_site_enabled(app.clone(), app.state(), a.id, enabled)
                    .map(|_| done(if enabled { "site enabled" } else { "site disabled" }))
            },
        },
        Tool {
            name: "site_set_php_version",
            title: "Change a Laravel site's PHP version",
            description: "Pins a Laravel site to an installed PHP version (see php_versions) or back to the system \
                          default, then reloads the web server through the OS admin prompt.",
            module: MODULE,
            tier: Tier::Elevated,
            input_schema: php_version_schema,
            handler: |app, args| {
                let a: PhpVersionArgs = parse(args)?;
                let version = a.php_version.trim().to_string();
                let version = match version.as_str() {
                    "" | "default" => None,
                    _ => Some(version),
                };
                sites::nginx_ssl_set_site_php_version(app.clone(), app.state(), a.id, version.clone())
                    .map(|_| done(&format!("PHP version set to {}", version.as_deref().unwrap_or("the system default"))))
            },
        },
        Tool {
            name: "site_set_limits",
            title: "Change a site's upload, memory and timeout limits",
            description: "Changes a site's upload size, PHP memory limit, execution time, max input vars, or raw \
                          nginx/Apache directives; settings left out keep their value. Applied by reloading the \
                          web server (OS admin prompt); if the server rejects it, the old config is restored. \
                          Returns the site's limits afterwards.",
            module: MODULE,
            tier: Tier::Elevated,
            input_schema: limits_schema,
            handler: |app, args| {
                let a: LimitsArgs = parse(args)?;
                set_limits(app, a)
            },
        },
        Tool {
            name: "site_reissue_cert",
            title: "Reissue a site's certificate",
            description: "Issues a fresh HTTPS certificate for a site from the current root CA and reloads the web \
                          server (OS admin prompt) — the fix when one site's certificate is untrusted while others work.",
            module: MODULE,
            tier: Tier::Elevated,
            input_schema: id_only_schema,
            handler: |app, args| {
                let a: IdArgs = parse(args)?;
                sites::nginx_ssl_reissue_site_cert(app.clone(), app.state(), a.id).map(Value::String)
            },
        },
        Tool {
            name: "site_fix_laravel_permissions",
            title: "Fix a Laravel site's folder permissions",
            description: "Makes a Laravel site's storage/ and bootstrap/cache/ writable by the web server, through \
                          the OS admin prompt — the fix for 'permission denied' errors in its log.",
            module: MODULE,
            tier: Tier::Elevated,
            input_schema: id_only_schema,
            handler: |app, args| {
                let a: IdArgs = parse(args)?;
                sites::nginx_ssl_fix_laravel_permissions(app.clone(), app.state(), a.id).map(Value::String)
            },
        },
        Tool {
            name: "site_remove",
            title: "Remove a site",
            description: "Removes a site from DevsPro: deletes its web server config, hosts entry and certificate and \
                          reloads the server (OS admin prompt). The project's own files are not touched.",
            module: MODULE,
            tier: Tier::Elevated,
            input_schema: id_only_schema,
            handler: |app, args| {
                let a: IdArgs = parse(args)?;
                sites::nginx_ssl_remove_site(app.clone(), app.state(), a.id).map(|_| done("site removed"))
            },
        },
        Tool {
            name: "tunnel_status",
            title: "Public tunnels",
            description: "Whether cloudflared (needed for tunnels) is installed, and the public tunnels running now: \
                          site, hostname, public trycloudflare.com URL (null until cloudflared reports it, usually \
                          a few seconds after tunnel_start), and whether it exited, with its last log line.",
            module: MODULE,
            tier: Tier::Read,
            input_schema: no_arguments,
            handler: |app, _args| {
                Ok(json!({
                    "cloudflared_found": tunnel::tunnel_detect().found,
                    "tunnels": tunnel::tunnel_list(app.state())?,
                }))
            },
        },
        Tool {
            name: "tunnel_start",
            title: "Make a site public",
            description: "Opens a cloudflared quick tunnel to an enabled local site, making it reachable by ANYONE on \
                          the internet at a random https://*.trycloudflare.com URL until tunnel_stop or DevsPro quits. \
                          Poll tunnel_status for the URL. Needs cloudflared installed and the web server running.",
            module: MODULE,
            tier: Tier::Exec,
            input_schema: tunnel_site_schema,
            handler: |app, args| {
                let a: SiteIdArgs = parse(args)?;
                tunnel::tunnel_start(app.state(), app.state(), a.site_id).and_then(to_value)
            },
        },
        Tool {
            name: "tunnel_stop",
            title: "Stop a public tunnel",
            description: "Stops the public tunnel of a site, so it is no longer reachable from the internet.",
            module: MODULE,
            tier: Tier::Write,
            input_schema: tunnel_site_schema,
            handler: |app, args| {
                let a: SiteIdArgs = parse(args)?;
                tunnel::tunnel_stop(app.state(), a.site_id).map(|_| done("tunnel stopped"))
            },
        },
        Tool {
            name: "scaffold_laravel_project",
            title: "Create a Laravel project with a site",
            description: "Runs `composer create-project laravel/laravel` into <parent_dir>/<project_name> (Composer \
                          must be on PATH; takes a while) and registers it as an HTTPS site at the hostname (OS admin \
                          prompt). If the site step fails the project folder stays, and site_add can retry it. For \
                          database, .env and migrations too, use scaffold_project_wizard.",
            module: MODULE,
            tier: Tier::Exec,
            input_schema: scaffold_laravel_schema,
            handler: |app, args| {
                let a: ScaffoldLaravelArgs = parse(args)?;
                scaffold::scaffold_create_laravel_project(app.clone(), app.state(), a.parent_dir, a.project_name, a.hostname)
                    .and_then(to_value)
            },
        },
        Tool {
            name: "scaffold_project_wizard",
            title: "Set up a new project end to end",
            description: "The New-project wizard: creates or adopts <parent_dir>/<name> (Laravel via Composer, an \
                          empty folder, or an existing one), adds an HTTPS site for Laravel projects (OS admin \
                          prompt), makes sure the domain is in the hosts file, and optionally creates a database on \
                          a DevsPro database service, writes .env and runs artisan key:generate/migrate. Stops at the \
                          first failing step and reports every step's outcome.",
            module: MODULE,
            tier: Tier::Exec,
            input_schema: wizard_schema,
            handler: |app, args| {
                let a: WizardArgs = parse(args)?;
                if a.db_connection.is_some() != a.db_name.is_some() {
                    return Err("give both db_connection and db_name to create a database, or neither".to_string());
                }
                let steps = scaffold::wizard::scaffold_wizard_run(app.clone(), app.state(), wizard_plan(a))?;
                let ok = steps.iter().all(|s| s.ok);
                Ok(json!({ "ok": ok, "steps": steps }))
            },
        },
    ]
}
