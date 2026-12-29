#!/bin/sh
set -eu

stack_dir=$(CDPATH= cd "$(dirname "$0")" && pwd)
env_file="$stack_dir/.env"

if [ ! -e "$env_file" ]; then
    (
        umask 077
        temp_file=$(mktemp "$stack_dir/.env.XXXXXX")
        trap 'rm -f "$temp_file"' EXIT
        password=$(openssl rand -hex 24)
        printf 'GRAFANA_ADMIN_PASSWORD=%s\nGRAFANA_COOKIE_SECURE=false\n' "$password" > "$temp_file"

        # Publish the complete file without replacing a password from another launch.
        if ln "$temp_file" "$env_file" 2>/dev/null; then
            printf 'Saved the Grafana admin password in %s\n' "$env_file"
        elif [ ! -f "$env_file" ]; then
            printf 'Could not create %s\n' "$env_file" >&2
            exit 1
        fi
    )
fi

unset GRAFANA_ADMIN_PASSWORD
exec docker compose --env-file "$env_file" -f "$stack_dir/compose.yaml" up -d
