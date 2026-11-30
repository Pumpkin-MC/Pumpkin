#!/bin/sh
set -eu

stack_dir=$(CDPATH= cd "$(dirname "$0")" && pwd)

# Compose still interpolates the password when tearing down containers.
GRAFANA_ADMIN_PASSWORD=unused exec docker compose --env-file /dev/null -f "$stack_dir/compose.yaml" down
