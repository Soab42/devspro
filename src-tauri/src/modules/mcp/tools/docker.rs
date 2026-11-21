use super::super::registry::{no_arguments, to_value, Tier, Tool};
use crate::modules::docker;

pub fn tools() -> Vec<Tool> {
    vec![Tool {
        name: "docker_list_containers",
        title: "List Docker containers",
        description: "Every Docker container on this machine, running or stopped: id, name, image, state, \
                      published ports and compose project. Fails if the Docker engine isn't running.",
        module: "docker",
        tier: Tier::Read,
        input_schema: no_arguments,
        handler: |_app, _args| docker::docker_list_containers().and_then(to_value),
    }]
}
