#!/bin/sh
# A program that a task of scripts/compare.sh runs on the host. It does
# nothing but say how it was called.
printf '%s\n' "host: ${0##*/} $(printf '%s' "$*" | tr '\n' ' ')" >> "$FAKE_DOCKER_STATE/calls"
echo "${0##*/} $*"
