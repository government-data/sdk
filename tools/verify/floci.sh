#!/usr/bin/env bash
# What Floci (the local AWS emulator of the core's infra/floci) does of the
# calls the agent and `qsdk` make, for the dev mode that points them at it
# (decision 0023). No real account: every call goes to the container.
#
#   tools/verify/floci.sh
#
# Starts `floci/floci:2.3.0` as qs-verify-floci on 127.0.0.1:${QD_FLOCI_PORT:-4567}
# and checks, each as one line PASS/FAIL:
#   S3   create a bucket, put, get, a missing key, ListObjectsV2, path style
#   KMS  an ECC_NIST_P256 SIGN_VERIFY key, an alias, Sign of a DIGEST with
#        ECDSA_SHA_256, GetPublicKey, and the signature checked by openssl
#   ECR  a repository, GetAuthorizationToken, docker login and push to the
#        proxy endpoint, DescribeImages of the pushed digest (and of a
#        missing one), a pull by digest
#   STS  GetCallerIdentity
#   Roles Anywhere  CreateSession (expected not emulated)
#
# Runs alone: refuses while a compiler or another qs-verify- or qd-dev-
# container runs. Removes its container, its network, the registry
# container Floci starts and its volume, and the pushed image's local
# tags on exit, also on failure.
#
# Needs: docker, aws (v2), openssl, jq, curl.

set -euo pipefail

IMAGE="floci/floci:2.3.0"
NAME="qs-verify-floci"
PORT="${QD_FLOCI_PORT:-4567}"
ENDPOINT="http://127.0.0.1:$PORT"
WORK="$(mktemp -d)"
FAILED=0

export AWS_ACCESS_KEY_ID=test AWS_SECRET_ACCESS_KEY=test AWS_DEFAULT_REGION=us-east-1
export AWS_PAGER="" AWS_CONFIG_FILE=/dev/null AWS_SHARED_CREDENTIALS_FILE=/dev/null
export DOCKER_CONFIG="$WORK/docker"
mkdir -p "$DOCKER_CONFIG"

# Floci runs ECR's registry as a container of its own, named (with its
# volume) after FLOCI_DOCKER_RESOURCE_NAMESPACE, on Floci's own network: on
# Docker's default bridge (no names) its proxy cannot reach it and answers 503.
REGISTRY="floci-aws-$NAME-ecr-registry"

cleanup() {
  docker rm -f "$NAME" "$REGISTRY" >/dev/null 2>&1 || true
  docker volume rm "$REGISTRY-data" >/dev/null 2>&1 || true
  docker network rm "$NAME" >/dev/null 2>&1 || true
  docker image ls --format '{{.Repository}}:{{.Tag}}' | grep -E "^(localhost|127\.0\.0\.1)[:.].*qs-verify" \
    | xargs -r docker image rm >/dev/null 2>&1 || true
  docker image rm qs-verify-floci-probe:1 >/dev/null 2>&1 || true
  rm -rf "$WORK"
}
trap cleanup EXIT

result() { # result PASS|FAIL text
  printf '%-4s %s\n' "$1" "$2"
  [ "$1" = PASS ] || FAILED=1
}
check() { # check "text" command...
  local what="$1"; shift
  if out="$("$@" 2>&1)"; then result PASS "$what"; else result FAIL "$what: $(echo "$out" | tail -2 | tr '\n' ' ')"; fi
}
aws_() { aws --endpoint-url "$ENDPOINT" "$@"; }

if pgrep -x rustc >/dev/null || pgrep -x cc1plus >/dev/null; then
  echo "a compiler runs: run this alone" >&2; exit 2
fi
if docker ps --format '{{.Names}}' | grep -E '^(qs-verify-|qd-dev-)' >/dev/null; then
  echo "a qs-verify- or qd-dev- container runs: run this alone" >&2; exit 2
fi

docker network create "$NAME" >/dev/null
docker run -d --name "$NAME" --network "$NAME" -p "127.0.0.1:$PORT:4566" \
  -e FLOCI_DOCKER_RESOURCE_NAMESPACE="$NAME" -e FLOCI_SERVICES_ECR_REGISTRY_BASE_PORT=5170 \
  -v /var/run/docker.sock:/var/run/docker.sock "$IMAGE" >/dev/null
for _ in $(seq 60); do
  curl -fsS "$ENDPOINT/_floci/health" >/dev/null 2>&1 || curl -fsS "$ENDPOINT/health" >/dev/null 2>&1 \
    || aws_ sts get-caller-identity >/dev/null 2>&1 && break
  sleep 1
done
echo "floci $(docker inspect -f '{{.Config.Image}} {{.Image}}' "$NAME")"

# --- S3, path style (the client's dev mode sends path style) -------------
check "S3 CreateBucket" curl -fsS -X PUT "$ENDPOINT/qs-verify-releases" \
  --aws-sigv4 "aws:amz:us-east-1:s3" --user test:test -H "x-amz-content-sha256: UNSIGNED-PAYLOAD"
echo '{"a":1}' >"$WORK/obj.json"
check "S3 PutObject (path style, SigV4)" aws_ s3api put-object --bucket qs-verify-releases \
  --key index/stable.json --body "$WORK/obj.json"
check "S3 GetObject" bash -c "aws --endpoint-url $ENDPOINT s3api get-object --bucket qs-verify-releases --key index/stable.json $WORK/got.json >/dev/null && cmp $WORK/obj.json $WORK/got.json"
code="$(curl -s -o /dev/null -w '%{http_code}' --aws-sigv4 "aws:amz:us-east-1:s3" --user test:test \
  -H "x-amz-content-sha256: UNSIGNED-PAYLOAD" "$ENDPOINT/qs-verify-releases/index/none.json")"
if [ "$code" = 404 ]; then result PASS "S3 missing key is 404"; else result FAIL "S3 missing key is $code"; fi
check "S3 ListObjectsV2 prefix" bash -c "curl -fsS --aws-sigv4 aws:amz:us-east-1:s3 --user test:test \
  -H 'x-amz-content-sha256: UNSIGNED-PAYLOAD' '$ENDPOINT/qs-verify-releases?list-type=2&prefix=index%2F' | grep -q '<Key>index/stable.json</Key>'"

# --- KMS: the index's key --------------------------------------------------
if key="$(aws_ kms create-key --key-spec ECC_NIST_P256 --key-usage SIGN_VERIFY \
  --query KeyMetadata.KeyId --output text 2>&1)"; then
  result PASS "KMS CreateKey ECC_NIST_P256 SIGN_VERIFY"
  check "KMS CreateAlias" aws_ kms create-alias --alias-name alias/qs-verify-index --target-key-id "$key"
  printf 'the index' >"$WORK/msg"
  openssl dgst -sha256 -binary "$WORK/msg" >"$WORK/digest"
  if aws_ kms sign --key-id alias/qs-verify-index --message "fileb://$WORK/digest" \
    --message-type DIGEST --signing-algorithm ECDSA_SHA_256 \
    --query Signature --output text 2>"$WORK/err" | base64 -d >"$WORK/sig"; then
    result PASS "KMS Sign DIGEST ECDSA_SHA_256 (by alias)"
  else
    result FAIL "KMS Sign: $(tail -1 "$WORK/err")"
  fi
  if aws_ kms get-public-key --key-id "$key" --query PublicKey --output text 2>"$WORK/err" \
    | base64 -d >"$WORK/pub.der" && [ -s "$WORK/pub.der" ]; then
    result PASS "KMS GetPublicKey"
    check "KMS public key is P-256 SPKI" bash -c "openssl pkey -pubin -inform DER -in $WORK/pub.der -text -noout | grep -q 'prime256v1\|P-256'"
    check "KMS signature verifies (openssl, SHA-256 of the message)" \
      openssl dgst -sha256 -verify <(openssl pkey -pubin -inform DER -in "$WORK/pub.der") \
      -signature "$WORK/sig" "$WORK/msg"
  else
    result FAIL "KMS GetPublicKey: $(tail -1 "$WORK/err")"
  fi
else
  result FAIL "KMS CreateKey: $key"
fi

# --- ECR ------------------------------------------------------------------
check "ECR CreateRepository" aws_ ecr create-repository --repository-name qs-verify/probe
if auth="$(aws_ ecr get-authorization-token --output json 2>&1)"; then
  result PASS "ECR GetAuthorizationToken"
  proxy="$(echo "$auth" | jq -r '.authorizationData[0].proxyEndpoint')"
  host="${proxy#https://}"; host="${host#http://}"; host="${host%/}"
  echo "     proxyEndpoint $proxy"
  token="$(echo "$auth" | jq -r '.authorizationData[0].authorizationToken' | base64 -d)"
  if echo "${token#*:}" | docker login -u "${token%%:*}" --password-stdin "$host" >/dev/null 2>"$WORK/err"; then
    result PASS "docker login to $host"
  else
    result FAIL "docker login: $(tail -1 "$WORK/err")"
  fi
  printf 'FROM scratch\nCOPY f /f\n' >"$WORK/Dockerfile"; date >"$WORK/f"
  docker build -q -t qs-verify-floci-probe:1 "$WORK" >/dev/null
  repo_ref="$host/qs-verify/probe"
  docker tag qs-verify-floci-probe:1 "$repo_ref:qs-verify"
  if docker push -q "$repo_ref:qs-verify" >"$WORK/push" 2>&1; then
    result PASS "docker push to the ECR proxy"
    digest="$(docker image inspect -f '{{range .RepoDigests}}{{println .}}{{end}}' "$repo_ref:qs-verify" | grep -o 'sha256:[0-9a-f]*' | head -1)"
    echo "     digest $digest"
    check "ECR DescribeImages of the pushed digest" bash -c "aws --endpoint-url $ENDPOINT ecr describe-images \
      --repository-name qs-verify/probe --image-ids imageDigest=$digest --output json | jq -e '.imageDetails[0].imageDigest == \"$digest\"'"
    missing="sha256:$(printf '0%.0s' $(seq 64))"
    if out="$(aws_ ecr describe-images --repository-name qs-verify/probe --image-ids "imageDigest=$missing" 2>&1)"; then
      result FAIL "ECR DescribeImages of a missing digest answered: $out"
    elif echo "$out" | grep -q ImageNotFoundException; then
      result PASS "ECR DescribeImages of a missing digest: ImageNotFoundException"
    else
      result FAIL "ECR DescribeImages of a missing digest: $out"
    fi
    docker image rm "$repo_ref:qs-verify" >/dev/null 2>&1 || true
    check "docker pull by digest" docker pull -q "$repo_ref@$digest"
    docker image rm "$repo_ref@$digest" >/dev/null 2>&1 || true
  else
    result FAIL "docker push: $(tail -2 "$WORK/push" | tr '\n' ' ')"
  fi
else
  result FAIL "ECR GetAuthorizationToken: $auth"
fi

# --- STS and Roles Anywhere --------------------------------------------------
check "STS GetCallerIdentity" aws_ sts get-caller-identity
code="$(curl -s -o "$WORK/ra" -w '%{http_code}' -X POST "$ENDPOINT/sessions" \
  -H 'content-type: application/json' -d '{"durationSeconds":3600}')"
echo "     Roles Anywhere CreateSession: HTTP $code $(head -c 200 "$WORK/ra")"
if [ "$code" = 201 ] || [ "$code" = 200 ]; then
  result PASS "Roles Anywhere CreateSession answered"
else
  echo "INFO Roles Anywhere CreateSession is not emulated (expected)"
fi

exit "$FAILED"
