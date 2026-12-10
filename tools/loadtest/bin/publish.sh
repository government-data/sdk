#!/usr/bin/env bash
# publish.sh: the $VERSION made from the local-dev checkouts (release/$VERSION, stage-release.sh) pushed to the
# disposable ECR ($PREFIX/<module>/<image>) and published with qsdk in the disposable
# bucket, signed with the disposable KMS key. Never prints a credential.
set -euo pipefail
. "$(dirname "$0")/env.sh"
awsenv
REL=$S/release/$VERSION
OUT=$S/release/publish
QSDK=$G/sdk/target/debug/qsdk
REG=$(jq -r .registry.value $S/release/outputs.json)
BUCKET=$(jq -r .releases_bucket.value $S/release/outputs.json)
SKOPEO=quay.io/skopeo/stable:v1.16.1@sha256:94f5c5e26997e2e78c234ec9abf19a391c234b39eb22e6d1210d0b527c97dcc8
BUSYBOX=sha256:a7dbc319b1438115a207e11930dc4bb3e643dcb3ec0bdd694bb36cd8fad289ec
mkdir -p $OUT $S/docker && chmod 700 $S/docker
export DOCKER_CONFIG=$S/docker
TOKEN=$(aws ecr get-authorization-token --query 'authorizationData[0].authorizationToken' --output text | base64 -d)
printf '%s' "${TOKEN#*:}" | docker login -u AWS --password-stdin "$REG" >/dev/null 2>&1
TOML=$OUT/$VERSION.toml
cp $REL/$VERSION.toml $TOML
# The release's scan exceptions (sdk decision 0031), read beside the TOML.
cp $G/sdk/packaging/scan-allowlist.yaml $OUT/scan-allowlist.yaml
sed -i -E "s|^package = \"([^/\"][^\"]*)\"|package = \"$REL/\\1\"|" $TOML
sed -i 's|^notes = .*|notes = "Load test: $VERSION made from the local-dev checkouts, disposable release path."|' $TOML

# Third-party images are copied by skopeo on the master (AWS's bandwidth), as they are
# (every platform, the same digest), with an auth file (0600) there, never an argument.
printf '{"auths":{"%s":{"auth":"%s"}}}' "$REG" "$(printf '%s' "$TOKEN" | base64 -w0)" |
  s qd-master 'umask 077; cat > .ecr-auth.json'
copy() { # SRC@DIGEST REPO TAG
  local src
  for src in ${1/#docker.io\//mirror.gcr.io/} "$1"; do
    s -n qd-master "docker run --rm -v \$HOME/.ecr-auth.json:/auth.json:ro $SKOPEO copy -q --all --dest-authfile /auth.json docker://$src docker://$REG/$2:$3" \
      >>$S/logs/publish.log 2>&1 && return 0
  done
  return 1
}

module=""
while IFS= read -r line; do
  if [[ "$line" =~ ^\[modules\.([a-z0-9-]+)\.images\]$ ]]; then module="${BASH_REMATCH[1]}"; continue; fi
  [[ "$line" =~ ^\[ ]] && module=""
  [[ -n "$module" && "$line" =~ ^([a-z0-9-]+)\ =\ \"([^\"]+)\"$ ]] || continue
  name="${BASH_REMATCH[1]}" ref="${BASH_REMATCH[2]}"
  repo="$PREFIX/$module/$name" digest="${ref##*@}"
  if [[ "$ref" == local/* ]]; then
    img=$(awk -F= -v k="$module/$name" '$1==k{print $2}' $REL/images.txt)
    [ -n "$img" ] || { echo "no local image for $module/$name"; exit 1; }
    docker tag "$img" "$REG/$repo:$VERSION"
    docker push -q "$REG/$repo:$VERSION" >>$S/logs/publish.log 2>&1
    pushed=$(aws ecr describe-images --repository-name "$repo" --image-ids imageTag=$VERSION --query 'imageDetails[0].imageDigest' --output text)
    how="pushed $img"
  else
    copy "${ref%@*}@$digest" "$repo" $VERSION || { echo "copy failed: $ref"; exit 1; }
    pushed=$digest how="copied ${ref%@*}"
  fi
  sed -i "s|\"$ref\"|\"$REG/$repo@$pushed\"|" $TOML
  echo "  $module/$name: $how -> $pushed"
done <$REL/$VERSION.toml
copy "docker.io/library/busybox@$BUSYBOX" $PREFIX/tools/busybox 1.37.0 || { echo "busybox copy failed"; exit 1; }
echo "$BUSYBOX" > $S/release/busybox.digest
echo "  tools/busybox copied"
grep -c "$REG" $TOML
"$QSDK" publish --channel stable --bucket "$BUCKET" --region $REGION \
  --kms-key alias/$PREFIX-index-signing --index-key $S/release/index-key.pem $TOML 2>&1 | tee -a $S/logs/publish.log |
  grep -E '^(index|warning|error)' || true
aws s3 ls "s3://$BUCKET/" --recursive | awk '{print $3, $4}'
