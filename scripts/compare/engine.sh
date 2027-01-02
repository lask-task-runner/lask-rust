#!/bin/sh
# The container engine of scripts/compare.sh: that of the end-to-end tests,
# with every image there is. The digest of a tag is made of its name.
if [ "$1" = pull ]; then
  for a in "$@"; do ref=$a; done
  case $ref in
    *@*) ;;
    *)
      short=$(printf '%s' "$ref" | sed -e 's#^docker.io/library/##' -e 's#^docker.io/##')
      file=$FAKE_DOCKER_STATE/registry/$(printf '%s' "$short" | tr '/:@' '___')
      mkdir -p "$FAKE_DOCKER_STATE/registry"
      sum=$(printf '%s' "$short" | cksum | cut -d ' ' -f 1)
      [ -f "$file" ] || printf 'sha256:%064d' "$sum" > "$file"
      ;;
  esac
fi
exec sh "$FAKE_ENGINE" "$@"
