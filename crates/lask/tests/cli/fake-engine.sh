#!/bin/sh
# A stand-in for the client of a container engine, which docker, podman and
# nerdctl call alike, for tests that are to need no engine. Its state is
# files under $FAKE_DOCKER_STATE:
#
#   registry/REF    the digest that a tag has upstream
#   present/NAME    an image that the engine has, with its digests
#   calls           every invocation
#   env             each variable that a `run` was given by name, with its
#                   value, and each line of an --env-file
#   daemon-down     every command fails, as where no daemon answers
#   run-fails       what a `run` writes to its standard error before it
#                   exits with the code in run-exit
#   missing/WORD    a command word that the probe of `sync` does not find
#   denied          what the egress proxy logs once a container has run
#
# A reference that is pulled by its name on Docker Hub is also found by its
# short name, as podman finds it. An image inspected with --mode=native is
# answered as nerdctl does.
S="$FAKE_DOCKER_STATE"
mkdir -p "$S/present" "$S/registry"
printf '%s\n' "$(printf '%s' "$*" | tr '\n' ' ')" >> "$S/calls"
key() { printf '%s' "$1" | tr '/:@' '___'; }
repo() { r="${1%@*}"; last="${r##*/}"; case "$last" in *:*) r="${r%:*}";; esac; printf '%s' "$r"; }
[ -f "$S/daemon-down" ] && { echo 'Cannot connect to the Docker daemon' >&2; exit 1; }
case "$1" in
  version) echo 27.0.0 ;;
  info) echo amd64 ;;
  pull)
    for a in "$@"; do ref="$a"; done
    short=$(printf '%s' "$ref" | sed -e 's#^docker.io/library/##' -e 's#^docker.io/##')
    case "$ref" in
      *@*) digest="${ref#*@}" ;;
      *) [ -f "$S/registry/$(key "$short")" ] || { echo "manifest unknown: $ref" >&2; exit 1; }
         digest=$(cat "$S/registry/$(key "$short")") ;;
    esac
    name="$(repo "$ref")@$digest"
    for r in "$ref" "$short" "$name" "$(repo "$short")@$digest"; do printf '["%s"]' "$name" > "$S/present/$(key "$r")"; done
    echo "$name" ;;
  image)
    for a in "$@"; do ref="$a"; done
    if [ "$3" = --mode=native ]; then
      f="$S/present/$(key "$ref")"; [ -f "$f" ] || exit 0
      { tr -d '[]"' < "$f" | tr ',' '\n'; echo; } | while read -r e; do [ -n "$e" ] && echo "$e ${e#*@}"; done; exit 0
    fi
    f="$S/present/$(key "$ref")"
    [ -f "$f" ] || { echo "Error: No such image: $ref" >&2; exit 1; }
    [ "$3" = "--format" ] && cat "$f"; exit 0 ;;
  build) for a in "$@"; do ctx="$a"; done; (cd "$ctx" && find . -type f | sort) > "$S/context"
    tag=''; while [ $# -gt 0 ]; do [ "$1" = -t ] && tag="$2"; shift; done
    printf '[]' > "$S/present/$(key "$tag")" ;;
  network) case "$2" in create) echo net-id ;; esac ;;
  logs) case "$*" in *lask-otel*)
      [ -f "$S/otel-dies" ] && { echo 'otel-collector: cannot bind'; exit 0; }
      echo 'The OpenTelemetry collector and the Grafana LGTM stack are up and running. (created /tmp/ready)'; exit 0 ;; esac
    echo '{"event":"ready"}'; [ -f "$S/workload-ran" ] && [ -f "$S/denied" ] && cat "$S/denied"; exit 0 ;;
  inspect) echo true ;;
  ps) case "$*" in
      *io.lask.owner=*) echo lask-left-behind ;;
      *io.lask.server=otel*) [ -f "$S/otel-running" ] && [ ! -f "$S/stopped-lask-otel" ] && echo lask-otel; exit 0 ;;
    esac ;;
  run) prev=''
    case "$*" in *grafana/otel-lgtm*)
      [ -f "$S/otel-fails" ] && { cat "$S/otel-fails" >&2; exit 125; }
      touch "$S/otel-running"
      case " $* " in *' -d '*) echo otel-container-id; exit 0 ;; esac
      echo 'Grafana is up and running. Startup time: 1 seconds'
      echo 'The OpenTelemetry collector and the Grafana LGTM stack are up and running. (created /tmp/ready)'
      while [ ! -f "$S/stopped-lask-otel" ]; do sleep 0.1; done; exit 143 ;;
    esac
    case " $* " in *' -d '*) echo container-id; exit 0 ;; esac
    touch "$S/workload-ran"
    [ -f "$S/run-fails" ] && { cat "$S/run-fails" >&2; exit "$(cat "$S/run-exit")"; }
    case "$*" in *lask-session-ready*) echo lask-session-ready; cat > /dev/null; exit 0 ;; esac
    case "$*" in *'command -v'*) w=0; for a in "$@"; do if [ $w = 1 ]; then if [ -f "$S/missing/$a" ]; then echo "-$a"; else echo "+$a"; fi; fi; [ "$a" = sh ] && w=1; done; exit 0 ;; esac
    for a in "$@"; do
      if [ "$prev" = --env ]; then case "$a" in *=*) ;; *) eval "v=\${$a-UNSET}"; echo "$a=$v" >> "$S/env" ;; esac; fi
      [ "$prev" = --env-file ] && cat "$a" >> "$S/env"
      prev="$a"
    done
    fed=''; case "$*" in *lask_command=*) fed=$(cat) ;; esac
    case "$* $fed" in *'sleep 30'*) sleep 30 ;; esac; echo ran ;;
  exec) case "$*" in *lask_command=*) last=$(cat) ;; *) for a in "$@"; do last="$a"; done ;; esac; echo "exec: $last" ;;
  stop) for a in "$@"; do last="$a"; done; touch "$S/stopped-$last" ;;
  rm) ;;
  *) echo "fake docker: unsupported: $*" >&2; exit 2 ;;
esac
