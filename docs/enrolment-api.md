# The enrolment service's API (decision 0035)

An installation registers itself from the installer: the entity's name,
a contact e-mail and the platform's domain; the service e-mails a 6-digit
code to that address; the code gives a one-time token; the token gives the
installation code (origin fields) and the installation's certificate. No
person approves anything. The installation id, the entity, the e-mail, the
addresses it came from, its certificates and its downloads stay together in
the service's records (`qsdk installations list|show`).

Base URL: the installer release's default (`install.sh` `ENROL_URL`), or
`--enrol-url URL`. Every request and answer is JSON (`content-type:
application/json`), UTF-8, at most 16 KiB. HTTPS only.

## Errors

Any refusal is a non-2xx status with

```json
{"error": "<code>", "message": "<one line for a person, English>"}
```

and, for some, extra fields named below. `429` may come from the API's own
throttling with a body that is not this shape: treat any `429` as "wait a
minute and try again", and any `5xx` as "try again later".

## POST /v1/register

```json
{"entity": "Confiar Cooperativa Financiera", "email": "infraestructura@confiar.example", "domain": "calidad.confiar.example"}
```

- `entity`: 2 to 120 characters, no control characters.
- `email`: an address (`local@domain`, at most 254 characters). The code is
  sent there; it is the installation's contact.
- `domain`: the platform's web domain, a lowercase DNS name (the installer
  lowercases it).

`202`:

```json
{"registration": "reg-01m9x3c23hm86drmntfeqqhp1s", "email": "i***@confiar.example", "expires_in": 600}
```

The code (6 digits) is valid for `expires_in` seconds (10 minutes) and 5
tries.

Refusals: `400 invalid_entity | invalid_email | invalid_domain |
invalid_request`, `403 registration_blocked` (the address, its domain or
the caller's IP address is blocked by the publisher), `429
too_many_registrations` (5 a day per IP address and per e-mail address),
`503 mail_unavailable` (the code could not be sent; try again later).

## POST /v1/verify

```json
{"registration": "reg-01m9x3c23hm86drmntfeqqhp1s", "code": "123456"}
```

`code`: the six digits (spaces and `-` ignored).

`200`:

```json
{"installation": "qd-01m9x3c23hm86drmntfeqqhp1s", "token": "QDT-4HMA-SW9N-F6YY-0938-NKR7", "expires_in": 86400}
```

The token is the installation's enrolment token: give it to `install.sh
--token-file FILE` (or `--token`) within `expires_in` seconds. Keep it only
until the installer has the certificate; it is single-use.

Refusals: `400 invalid_code` with `"tries_left": N`, `404
registration_unknown`, `409 registration_used` (already verified: register
again), `410 registration_expired`, `429 too_many_tries` (5 wrong codes:
register again).

## POST /v1/redeem

```json
{"token": "QDT-4HMA-SW9N-F6YY-0938-NKR7"}
```

`200`:

```json
{"installation": "qd-…", "code": "qdc1-…", "domain": "calidad.confiar.example", "channel": "stable", "index_key_sha256": "…"}
```

`code` is the installation code `install.sh --code` takes (the release
origin's fields); the installer checks its `index_key_sha256` against the
index key shipped in the signed installer release. May be asked again
until the token expires.

## POST /v1/certificate

```json
{"token": "QDT-…", "csr": "-----BEGIN CERTIFICATE REQUEST-----\n…"}
```

`csr`: the request `qd enrol` makes (P-256, ECDSA-SHA256, subject `OU =
installation, CN = <the token's installation id>`).

`200`:

```json
{"installation": "qd-…", "certificate": "-----BEGIN CERTIFICATE-----\n…", "serial": "4A…", "not_after": "2027-12-15T10:00:00Z"}
```

Single use: the first request binds the token to the request's key; the
same token with the same key answers the same certificate again (a rerun
after a crash), another key is refused.

Refusals for `/v1/redeem` and `/v1/certificate`: `400 invalid_token`
(malformed: the token's check character catches a typo locally, see
below), `400 invalid_csr`, `403 installation_revoked`, `404 token_unknown`,
`409 token_used` (another key has the certificate), `410 token_expired`,
`429 too_many_attempts` (20 refused tokens an hour per IP address).

## POST /v1/renew

The agent renews its own certificate at two thirds of its life (and on
`qd renew --enrolment`), with a new key, proving it holds the current one:

```json
{"certificate": "-----BEGIN CERTIFICATE-----\n…", "csr": "-----BEGIN CERTIFICATE REQUEST-----\n…", "time": 1765792800, "signature": "MEUCIQ…"}
```

- `certificate`: the installation's current certificate (PEM).
- `csr`: a request for the same installation (`OU = installation, CN =
  <id>`) with a new P-256 key.
- `time`: Unix seconds, within 5 minutes of the service's clock.
- `signature`: base64 of the DER ECDSA-SHA256 signature, by the current
  certificate's key, of the UTF-8 text

  ```text
  government-data enrolment renewal
  <installation id>
  <time>
  <hex SHA-256 of the csr, trimmed>
  ```

  (lines joined by `\n`, no trailing newline), so a captured proof serves for
  no other request.

The service checks the certificate against the enrolment CA (its
signature, issuer, validity, subject), the signature with the
certificate's key, the serial in the installation's records (not
revoked, nor the installation), and that the new key differs. `200` is
`/v1/certificate`'s answer; the new certificate is recorded as a renewal of
the presented serial (`qsdk installations show`). The same new key asks
again → the same certificate (a retry). The old certificate stays valid
until it ends or `qsdk revoke --serial` of it.

Refusals: `400 invalid_request`, `400 clock`, `400 invalid_csr` (not a
request, or for another installation), `400 same_key`, `403 invalid_proof`
(not the CA's certificate, expired, or a signature that does not verify),
`403 certificate_unknown`, `403 certificate_revoked`, `403
installation_revoked`, `429 too_many_renewals` (3 in 30 days), `429
too_many_attempts` (refused proofs count against the address as refused
tokens do).

## The token's format

`QDT-XXXX-XXXX-XXXX-XXXX-XXXX`: 20 characters of Crockford's base32 in
upper case (`0123456789ABCDEFGHJKMNPQRSTVWXYZ`). The first 19 are random
(95 bits); the 20th is a check character: the alphabet's character at
`(Σ (2i+1)·vᵢ) mod 32`, `vᵢ` the value of the i-th character (from 0) of
the 19. Read leniently: ignore case, whitespace, `-` and `_`, an absent
`QDT` prefix; read `O` as `0`, `I` and `L` as `1`, `U` as `V`.

Vectors (normalized form):

| typed | canonical |
|---|---|
| `qdt-0000-0000-0000-0000-0000` | `QDT-0000-0000-0000-0000-0000` |
| `4hma sw9n f6yy o938 nkr7` | `QDT-4HMA-SW9N-F6YY-0938-NKR7` |
| `QDT-4HMA-SW9N-F6YY-0938-NKR8` | refused: does not check |

`government-data-agent token check TEXT` prints the canonical form, or
says why not (exit 1).

## Download restrictions that follow

- The installation's AWS role may download only from the IP addresses the
  registration, the redeem and the certificate came from (as CIDRs; the
  publisher adds others with `qsdk installations ips ID add CIDR`). An
  entity whose servers leave through several addresses must give them to
  the publisher.
- A monthly download quota (bucket bytes and image layers); over it,
  downloads are refused until the next month (UTC) or until the publisher
  lifts it.
- These hold for certificates the enrolment CA signed (Roles Anywhere's
  `x509Issuer/CN` is its CN). An installation enrolled offline with
  another CA the role trusts is outside the gate; its CRL stops it.
