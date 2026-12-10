#!/usr/bin/env bash
# Whether Traefik's file provider templates can read the container's
# environment with `env`: a dynamic file whose router rule is
# Host(`{{ env "APP_DOMAIN" | default "fallback.test" }}`) is loaded by a
# Traefik with APP_DOMAIN set, and the router's rule is read back from
# Traefik's API. Run alone (no build, no other qs-verify- container).
#
#   tools/verify/traefik-file-env.sh [image]
set -euo pipefail

image="${1:-traefik:v3.7.13}"
name="qs-verify-traefik-env"
dir="$(mktemp -d)"

cleanup() {
  docker rm -f "$name" >/dev/null 2>&1 || true
  rm -rf "$dir"
}
trap cleanup EXIT

mkdir -p "$dir/dynamic"
cat >"$dir/dynamic/probe.yml" <<'EOF'
http:
  routers:
    probe-env:
      rule: "Host(`{{ env "APP_DOMAIN" | default "fallback.test" }}`)"
      service: probe
    probe-literal:
      rule: "Host(`literal.test`)"
      service: probe
  services:
    probe:
      loadBalancer:
        servers:
          - url: "http://127.0.0.1:1"
EOF

docker run -d --name "$name" \
  -e APP_DOMAIN=probe.example.test \
  -v "$dir/dynamic:/dynamic:ro" \
  "$image" \
  --api.insecure=true --entrypoints.web.address=:80 \
  --providers.file.directory=/dynamic --providers.file.watch=true \
  --log.level=DEBUG >/dev/null

echo "image: $(docker inspect --format '{{index .RepoDigests 0}}' "$image" 2>/dev/null || echo "$image")"
echo "container APP_DOMAIN: $(docker exec "$name" printenv APP_DOMAIN || echo '<unset>')"

rule=""
for _ in $(seq 1 30); do
  rule="$(docker exec "$name" wget -qO- http://127.0.0.1:8080/api/http/routers/probe-env@file 2>/dev/null |
    sed -n 's/.*"rule":"\([^"]*\)".*/\1/p' || true)"
  [ -n "$rule" ] && break
  sleep 1
done
echo "probe-env rule as loaded: ${rule:-<router not loaded>}"
docker logs "$name" 2>&1 | grep -iE 'error|probe' | head -20 || true

case "$rule" in
  *probe.example.test*) echo "RESULT: env reads the container environment" ;;
  *fallback.test*) echo "RESULT: env returns empty (default used)" ;;
  *) echo "RESULT: router not loaded (see the log above)" ;;
esac
