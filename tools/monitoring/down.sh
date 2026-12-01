#!/bin/sh
set -eu

stack_dir=$(CDPATH= cd "$(dirname "$0")" && pwd)
env_file="$stack_dir/.env"
if [ ! -e "$env_file" ]; then
    env_file=/dev/null
fi

# Compose still interpolates the password when tearing down containers.
GRAFANA_ADMIN_PASSWORD=unused exec docker compose --env-file "$env_file" -f "$stack_dir/compose.yaml" down
