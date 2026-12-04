# The environment's own SSH: a key to log in as ubuntu and each guest's
# host key, both made here, so dev.sh connects with host keys checked
# (.ssh/known_hosts) and no key of the person's is needed. All in .ssh/
# beside this file (ignored by git) and in the local state.
resource "tls_private_key" "person" {
  algorithm = "ED25519"
}

resource "tls_private_key" "host" {
  for_each  = local.enabled
  algorithm = "ED25519"
}

resource "local_sensitive_file" "person_key" {
  filename        = "${path.module}/.ssh/id_ed25519"
  content         = tls_private_key.person.private_key_openssh
  file_permission = "0600"
}

resource "local_file" "known_hosts" {
  filename        = "${path.module}/.ssh/known_hosts"
  file_permission = "0644"
  content = join("", [
    for k in keys(local.enabled) :
    "${local.hostname[k]},${local.ip[k]} ${trimspace(tls_private_key.host[k].public_key_openssh)}\n"
  ])
}

resource "local_file" "ssh_config" {
  filename        = "${path.module}/.ssh/config"
  file_permission = "0644"
  content = join("\n", [
    for k in keys(local.enabled) : <<-EOT
      Host ${local.hostname[k]}
        HostName ${local.ip[k]}
        User ubuntu
        IdentityFile ${abspath(path.module)}/.ssh/id_ed25519
        IdentitiesOnly yes
        UserKnownHostsFile ${abspath(path.module)}/.ssh/known_hosts
        HostKeyAlgorithms ssh-ed25519
        ServerAliveInterval 30
    EOT
  ])
}
