# shellcheck shell=bash
# The stand-in machines' certificates (tools/dev/platform.sh renew). No
# qd-node runs for the lake machine or the Trino worker (lib/node.sh), and
# a machine's certificate lasts 24 hours (core decision 0066): once one
# expires, the lake's gate and the worker's proxy refuse each other
# ("x509: certificate has expired") and every Trino read of the lake fails
# (ICEBERG_CANNOT_OPEN_SPLIT). Sourced after lib/node.sh.
#
# renew does what their node agent does: when under two thirds of the
# certificate is left, a new key and a signing request over the renew
# route, presenting the current certificate; then each copy a module reads
# is replaced (written aside and renamed, same owner and mode) and its
# reader told. An expired certificate cannot renew (the internal entry
# point refuses it at the handshake): it is recovered on the public entry
# point with its current key, as qd-node does (core decision 0099), with
# no sign-in. Only if that is refused (past the grace, retired) is the
# machine retired and joined again under its name, as an administrator
# does, which takes a person's sign-in (asked on the terminal, never kept).

RENEW_WARN=$((6 * 3600)) # status, up and reload warn under this

stand_ins() { # NAME:ROLE of each stand-in machine that joined
  local n
  for n in "$LAKE:lake" "$WORKER:trino-worker"; do
    [ -s "$DEV/machines/${n%%:*}/machine.pem" ] && echo "$n"
  done
}

cert_date() { # NAME start|end: the certificate's date, in seconds
  local d
  d="$(openssl x509 -in "$DEV/machines/$1/machine.pem" -noout "-${2}date" 2>/dev/null)" || return 1
  date -d "${d#*=}" +%s
}

cert_left() { # NAME: seconds its certificate has left (negative once expired)
  local end
  end="$(cert_date "$1" end)" || return 1
  echo $((end - $(date +%s)))
}

cert_due() { # NAME: under two thirds of its lifetime left, as qd-node renews at its start
  local start end
  start="$(cert_date "$1" start)" && end="$(cert_date "$1" end)" || return 0
  [ $((end - $(date +%s))) -lt $(((end - start) * 2 / 3)) ]
}

hours() { # SECONDS: "5h 12m left", or "expired"
  [ "$1" -gt 0 ] || { echo expired; return; }
  echo "$(($1 / 3600))h $(($1 % 3600 / 60))m left"
}

machine_renew() { # NAME: a new key and certificate over the renew route, presenting the current one
  local name=$1 t rc=1
  t="$(mktemp -d "$DEV/machines/$name/.renew.XXXXXX")" || return 1
  openssl req -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -subj "/CN=$name" \
    -keyout "$t/key" -out "$t/csr" 2>/dev/null &&
    jq -n --rawfile c "$t/csr" '{csr: $c}' |
    machine_call "$name" POST /internal/machines/renew -H 'content-type: application/json' -d @- |
      jq -r '.certificate // empty' >"$t/crt" 2>/dev/null
  # The certificate is for this key, or nothing is replaced.
  if openssl x509 -in "$t/crt" -noout 2>/dev/null &&
    [ "$(openssl x509 -in "$t/crt" -noout -pubkey)" = "$(openssl pkey -in "$t/key" -pubout 2>/dev/null)" ]; then
    machine_store "$name" "$t/crt" "$t/key" && rc=0
  fi
  rm -rf "$t"
  return $rc
}

machine_recover() { # NAME: its expired certificate recovered with its current key, no sign-in (core decision 0099)
  local name=$1 d="$DEV/machines/$1" t nonce rc=1
  t="$(mktemp -d "$d/.recover.XXXXXX")" || return 1
  # The proof: the old key's signature over the nonce, the new request's
  # SHA-256 exactly as sent, and the name (qd-node's recover::message).
  if openssl pkey -in "$d/machine.pem" -out "$t/old.key" 2>/dev/null &&
    openssl x509 -in "$d/machine.pem" -out "$t/old.crt" 2>/dev/null &&
    openssl req -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -subj "/CN=$name" \
      -keyout "$t/key" -out "$t/csr" 2>/dev/null &&
    nonce="$(core_web /api/install/recover/nonce | jq -r '.nonce // empty')" && [ -n "$nonce" ] &&
    printf 'qd-recover-v1\n%s\n%s\n%s' "$nonce" "$(sha256sum <"$t/csr" | cut -d' ' -f1)" "$name" >"$t/msg" &&
    openssl dgst -sha256 -sign "$t/old.key" -out "$t/sig" "$t/msg" 2>/dev/null; then
    jq -n --rawfile c "$t/old.crt" --rawfile r "$t/csr" --arg n "$nonce" --arg p "$(base64 -w0 "$t/sig")" \
      '{certificate: $c, csr: $r, nonce: $n, proof: $p}' |
      core_web /api/install/recover -H 'content-type: application/json' -d @- |
      jq -r '.certificate // empty' >"$t/crt" 2>/dev/null
  fi
  # The certificate is for the new key, or nothing is replaced.
  if openssl x509 -in "$t/crt" -noout 2>/dev/null &&
    [ "$(openssl x509 -in "$t/crt" -noout -pubkey)" = "$(openssl pkey -in "$t/key" -pubout 2>/dev/null)" ]; then
    machine_store "$name" "$t/crt" "$t/key" && rc=0
  fi
  rm -rf "$t"
  return $rc
}

# machine_rejoin NAME ROLE: retired and joined again under its name, with
# a person's sign-in, asked once (ADMIN_EMAIL and ADMIN_PASSWORD are
# renew_stand_ins's locals, read by admin_login here and in machine_join).
machine_rejoin() {
  local name=$1 role=$2 jar="$DEV/setup.jar" csrf id code
  [ -t 0 ] || { say "$name: run tools/dev/platform.sh renew in a terminal (an administrator signs in)"; return 1; }
  say "$name's certificate was not recovered (past the grace, or retired): it is retired and joined"
  say "again under its name, as an administrator does in Settings."
  if [ -z "$ADMIN_PASSWORD" ]; then
    say "Sign in as an administrator (nothing is kept):"
    read -rp "  email: " ADMIN_EMAIL
    read -rsp "  password: " ADMIN_PASSWORD
    echo
  fi
  csrf="$(admin_login "$jar")" || { rm -f "$jar"; say "the sign-in was refused"; return 1; }
  id="$(admin_call "$jar" "$csrf" /api/machines |
    jq -r --arg n "$name" '.machines[]? | select(.name == $n and .state != "retired") | .id' | head -1)"
  if [ -n "$id" ]; then
    code="$(admin_call "$jar" "$csrf" "/api/machines/$id/retire" -X POST -o /dev/null -w '%{http_code}')"
    [ "$code" = 200 ] || { rm -f "$jar"; say "$name was not retired (HTTP $code)"; return 1; }
  fi
  rm -f "$jar"
  machine_join "$name" "$role"
}

stand_in_copies() { # NAME: its renewed machine.pem where its modules read it, as each copy was made
  local name=$1 src="$DEV/machines/$1/machine.pem" d own
  case "$name" in
    "$LAKE") # lib/lake.sh's: RustFS, the gate and the adapter look at the file and take it
      install -m 0600 "$src" "$DEV/.lakem.pem.new" && mv -f "$DEV/.lakem.pem.new" "$DEV/lakem.pem"
      [ -d "$DEV/lakem" ] || return 0
      as_root "install -o 10001 -g 10001 -m 0400 '$src' '$DEV/lakem/.machine.pem.new' &&
        mv -f '$DEV/lakem/.machine.pem.new' '$DEV/lakem/machine.pem'"
      ;;
    "$WORKER") # lib/node.sh's: Trino re-reads its keystore (1 min); its proxy, once its file is touched
      d="$DEV/nodes/$WORKER/query-trino"
      [ -d "$d/machine" ] || return 0
      own="$(stat -c %u:%g "$d/machine")"
      as_root "install -o ${own%:*} -g ${own#*:} -m 0400 '$src' '$d/machine/.machine.pem.new' &&
        mv -f '$d/machine/.machine.pem.new' '$d/machine/machine.pem'"
      touch "$d/proxy/dynamic.yml"
      ;;
  esac
}

# renew_stand_ins [--force] [--auto]: each stand-in machine's certificate
# renewed when due (--force: now); an expired one recovered, and only if
# that is refused joined again, except with --auto (up, reload), which
# then only says so.
renew_stand_ins() {
  local force="" auto="" a n name role left failed=0
  # The person's sign-in, if an expired machine needs one (machine_rejoin); never the setup's.
  # shellcheck disable=SC2034 # ADMIN_EMAIL: read by admin_login
  local ADMIN_EMAIL="" ADMIN_PASSWORD=""
  for a in "$@"; do
    case "$a" in
      --force) force=1 ;;
      --auto) auto=1 ;;
      *) die "renew: unknown option $a" ;;
    esac
  done
  for n in $(stand_ins); do
    name=${n%%:*} role=${n#*:}
    left="$(cert_left "$name")" || { say "$name: its certificate cannot be read"; continue; }
    if [ "$left" -le 60 ]; then
      if machine_recover "$name"; then
        say "$name's expired certificate was recovered"
      elif [ -n "$auto" ]; then
        say "WARNING: $name's expired certificate was not recovered: the lake cannot be read. Run tools/dev/platform.sh renew"
        continue
      else
        machine_rejoin "$name" "$role" || { say "$name was not joined again"; failed=1; continue; }
        [ "$name" != "$LAKE" ] || lake_address # its address in the core, as refresh sets it
      fi
    elif [ -n "$force" ] || cert_due "$name"; then
      machine_renew "$name" || { say "$name's certificate was not renewed ($(hours "$left"))"; failed=1; continue; }
    else
      [ -n "$auto" ] || say "$name: $(hours "$left"), not due"
      continue
    fi
    stand_in_copies "$name" || { say "$name's new certificate was not copied to its modules"; failed=1; continue; }
    say "$name: a new certificate, $(hours "$(cert_left "$name")")"
  done
  return $failed
}

renew_warn() { # status: each stand-in's time left, a warning under RENEW_WARN
  local n name left
  for n in $(stand_ins); do
    name=${n%%:*}
    left="$(cert_left "$name")" || continue
    if [ "$left" -lt "$RENEW_WARN" ]; then
      say "WARNING: $name's certificate: $(hours "$left"). Run tools/dev/platform.sh renew"
    else
      say "  $name's certificate: $(hours "$left")"
    fi
  done
}
