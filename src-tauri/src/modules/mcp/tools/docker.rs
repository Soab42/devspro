use super::super::registry::{no_arguments, parse, tail_lines, tail_schema, to_value, Tier, Tool};
use crate::modules::docker;
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum ContainerAction {
    Start,
    Stop,
    Restart,
}

impl ContainerAction {
    fn as_str(&self) -> &'static str {
        match self {
            ContainerAction::Start => "start",
            ContainerAction::Stop => "stop",
            ContainerAction::Restart => "restart",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ContainerActionArgs {
    ids: Vec<String>,
    action: ContainerAction,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LogsArgs {
    id: String,
    tail: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PortArgs {
    id: String,
    container_port: u16,
    new_host_port: u16,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum ProjectAction {
    Up,
    Start,
    Stop,
    Restart,
    Pull,
}

impl ProjectAction {
    fn as_str(&self) -> &'static str {
        match self {
            ProjectAction::Up => "up",
            ProjectAction::Start => "start",
            ProjectAction::Stop => "stop",
            ProjectAction::Restart => "restart",
            ProjectAction::Pull => "pull",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectArgs {
    project: String,
    action: ProjectAction,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectOnly {
    project: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PathArgs {
    path: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadComposeArgs {
    container_id: Option<String>,
    project: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WriteComposeArgs {
    path: String,
    contents: String,
    project: Option<String>,
    service: Option<String>,
}

fn container_id() -> Value {
    json!({ "type": "string", "description": "Container id or name, from docker_list_containers." })
}

fn container_action_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "ids": { "type": "array", "items": container_id(), "minItems": 1 },
            "action": { "type": "string", "enum": ["start", "stop", "restart"] }
        },
        "required": ["ids", "action"],
        "additionalProperties": false
    })
}

fn logs_schema() -> Value {
    json!({
        "type": "object",
        "properties": { "id": container_id(), "tail": tail_schema() },
        "required": ["id"],
        "additionalProperties": false
    })
}

fn port_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "id": container_id(),
            "container_port": { "type": "integer", "minimum": 1, "maximum": 65535, "description": "The port inside the container." },
            "new_host_port": { "type": "integer", "minimum": 1, "maximum": 65535, "description": "The port on this machine to publish it on." }
        },
        "required": ["id", "container_port", "new_host_port"],
        "additionalProperties": false
    })
}

fn project() -> Value {
    json!({ "type": "string", "description": "Compose project name, as docker_list_containers reports it (compose_project)." })
}

fn project_action_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "project": project(),
            "action": { "type": "string", "enum": ["up", "start", "stop", "restart", "pull"] }
        },
        "required": ["project", "action"],
        "additionalProperties": false
    })
}

fn project_only_schema() -> Value {
    json!({ "type": "object", "properties": { "project": project() }, "required": ["project"], "additionalProperties": false })
}

fn path_schema() -> Value {
    json!({
        "type": "object",
        "properties": { "path": { "type": "string", "description": "Absolute path of a docker compose file." } },
        "required": ["path"],
        "additionalProperties": false
    })
}

fn read_compose_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "container_id": { "type": "string", "description": "A container started by compose; its project's file is returned." },
            "project": project()
        },
        "additionalProperties": false
    })
}

fn write_compose_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "path": { "type": "string", "description": "Absolute path of the existing compose file (from docker_compose_read)." },
            "contents": { "type": "string", "description": "The whole new file." },
            "project": project(),
            "service": { "type": "string", "description": "Recreate only this service; leave out to apply to the whole stack." }
        },
        "required": ["path", "contents"],
        "additionalProperties": false
    })
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool {
            name: "docker_status",
            title: "Docker status",
            description: "Whether Docker is installed, whether its engine is reachable, and its version.",
            module: "docker",
            tier: Tier::Read,
            input_schema: no_arguments,
            handler: |_app, _args| to_value(docker::docker_detect()),
        },
        Tool {
            name: "docker_start_engine",
            title: "Start the Docker engine",
            description: "Starts Docker Desktop or the Docker service when its engine isn't running. Wait for \
                          docker_status to report it reachable before using containers.",
            module: "docker",
            tier: Tier::Write,
            input_schema: no_arguments,
            handler: |app, _args| docker::docker_start_engine(app.clone()).map(Value::String),
        },
        Tool {
            name: "docker_list_containers",
            title: "List Docker containers",
            description: "Every Docker container on this machine, running or stopped: id, name, image, state, \
                          published ports and compose project. Fails if the Docker engine isn't running.",
            module: "docker",
            tier: Tier::Read,
            input_schema: no_arguments,
            handler: |_app, _args| docker::docker_list_containers().and_then(to_value),
        },
        Tool {
            name: "docker_container_action",
            title: "Start, stop or restart containers",
            description: "Starts, stops or restarts one or more containers. Reports each container's outcome \
                          separately, so some may succeed while others fail.",
            module: "docker",
            tier: Tier::Write,
            input_schema: container_action_schema,
            handler: |_app, args| {
                let a: ContainerActionArgs = parse(args)?;
                docker::docker_bulk_action(a.action.as_str().to_string(), a.ids).and_then(to_value)
            },
        },
        Tool {
            name: "docker_logs",
            title: "Read a container's log",
            description: "The last lines of a container's log (stdout and stderr).",
            module: "docker",
            tier: Tier::Read,
            input_schema: logs_schema,
            handler: |_app, args| {
                let a: LogsArgs = parse(args)?;
                docker::docker_logs(a.id, tail_lines(a.tail)).map(Value::String)
            },
        },
        Tool {
            name: "docker_change_port",
            title: "Change a container's published port",
            description: "Publishes a container's port on a different host port. Docker can't change ports in \
                          place, so the container is recreated; data in named volumes survives, anything \
                          written inside the container's own filesystem does not.",
            module: "docker",
            tier: Tier::Destructive,
            input_schema: port_schema,
            handler: |_app, args| {
                let a: PortArgs = parse(args)?;
                docker::docker_change_port(a.id, a.container_port, a.new_host_port).map(Value::String)
            },
        },
        Tool {
            name: "docker_compose_project_action",
            title: "Run a compose project action",
            description: "Runs `docker compose up -d`, `start`, `stop`, `restart` or `pull` for a running \
                          compose project, using the compose file its containers came from.",
            module: "docker",
            tier: Tier::Write,
            input_schema: project_action_schema,
            handler: |_app, args| {
                let a: ProjectArgs = parse(args)?;
                docker::docker_compose_project_action(a.project, a.action.as_str().to_string()).map(Value::String)
            },
        },
        Tool {
            name: "docker_compose_down",
            title: "Take a compose project down",
            description: "Runs `docker compose down` for a project: its containers and default network are \
                          removed. Named volumes (database data) are kept.",
            module: "docker",
            tier: Tier::Destructive,
            input_schema: project_only_schema,
            handler: |_app, args| {
                let a: ProjectOnly = parse(args)?;
                docker::docker_compose_project_action(a.project, "down".to_string()).map(Value::String)
            },
        },
        Tool {
            name: "docker_compose_up_file",
            title: "Bring up a compose file",
            description: "Runs `docker compose up -d` on the given compose file, starting whatever it defines. \
                          The user approves each call.",
            module: "docker",
            tier: Tier::Exec,
            input_schema: path_schema,
            handler: |_app, args| {
                let a: PathArgs = parse(args)?;
                docker::docker_compose_up_file(a.path).map(Value::String)
            },
        },
        Tool {
            name: "docker_compose_read",
            title: "Read a compose file",
            description: "The compose file behind a container or a compose project: its path and contents. \
                          Give container_id or project.",
            module: "docker",
            tier: Tier::Read,
            input_schema: read_compose_schema,
            handler: |_app, args| {
                let a: ReadComposeArgs = parse(args)?;
                match (a.container_id, a.project) {
                    (Some(id), _) => docker::docker_read_container_compose(id),
                    (None, Some(project)) => docker::docker_read_project_compose(project),
                    (None, None) => Err("give container_id or project".to_string()),
                }
                .and_then(to_value)
            },
        },
        Tool {
            name: "docker_compose_validate",
            title: "Validate a compose file",
            description: "Checks a compose file with `docker compose config` without changing anything.",
            module: "docker",
            tier: Tier::Read,
            input_schema: path_schema,
            handler: |_app, args| {
                let a: PathArgs = parse(args)?;
                docker::docker_compose_validate(a.path).map(Value::String)
            },
        },
        Tool {
            name: "docker_compose_write",
            title: "Change a compose file and apply it",
            description: "Replaces an existing compose file (after validating the new contents) and runs \
                          `docker compose up -d` so the change takes effect. The user approves each call.",
            module: "docker",
            tier: Tier::Exec,
            input_schema: write_compose_schema,
            handler: |_app, args| {
                let a: WriteComposeArgs = parse(args)?;
                docker::docker_write_compose(a.path, a.contents, a.project, a.service).map(Value::String)
            },
        },
    ]
}
