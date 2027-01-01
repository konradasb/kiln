#!/usr/bin/env bash
# Installs the deb or rpm packages in this container, and removes them again.
set -euxo pipefail

architecture=$(uname -m)
if command -v apt-get; then
  # The images leave manual pages out, but this one is to have them.
  rm -f /etc/dpkg/dpkg.cfg.d/*
  apt-get install --yes "/release/kiln-$architecture.deb" "/release/kiln-agent-$architecture.deb"
  zsh=/usr/share/zsh/vendor-completions/_kiln
  licence=/usr/share/doc/kiln/copyright
  remove=(apt-get purge --yes)
else
  dnf install --assumeyes --disablerepo='*' --setopt=tsflags= --nogpgcheck \
    "/release/kiln-$architecture.rpm" "/release/kiln-agent-$architecture.rpm"
  zsh=/usr/share/zsh/site-functions/_kiln
  licence=/usr/share/licenses/kiln/LICENSE
  remove=(dnf remove --assumeyes)
fi

files=(
  /usr/bin/kiln
  /usr/sbin/kiln-agent
  /usr/lib/kiln/kiln-agent
  /usr/lib/kiln/vmlinux
  /usr/share/doc/kiln/kernel-config
  /usr/share/doc/kiln/kernel-copyright
  /usr/lib/udev/rules.d/10-kiln.rules
  /usr/lib/systemd/system/kiln@.service
  /usr/lib/systemd/system/kiln-metrics.service
  /usr/lib/systemd/system/kiln-metrics.timer
  /usr/lib/kiln/kiln-metrics
  /usr/share/man/man1/kiln.1.gz
  /usr/share/man/man1/kiln-fork.1.gz
  /usr/share/bash-completion/completions/kiln
  /usr/share/fish/vendor_completions.d/kiln.fish
  /usr/lib/systemd/system/multi-user.target.wants/kiln-agent.service
  "$zsh"
  "$licence"
)
for file in "${files[@]}"; do
  [[ -s $file ]]
done
# Only root can change what root runs and reads. A link has no mode of its own.
writable=$(find "${files[@]}" /usr/lib/kiln /usr/share/man/man1/kiln* ! -type l \
  \( ! -user root -o ! -group root -o -perm /022 \))
[[ -z $writable ]]
kiln --version
kiln explain KILN-E0102 >/dev/null
# The container has no KVM, which is another finding.
kiln doctor >/tmp/findings || [[ $? == 3 ]]
grep "^ok  *containers " /tmp/findings
# Only the unit of the agent is enabled.
[[ -z $(find /etc/systemd /usr/lib/systemd -path '*.wants/kiln*' ! -name kiln-agent.service) ]]
TEXTFILE_DIRECTORY=/tmp /usr/lib/kiln/kiln-metrics
[[ -f /tmp/kiln.prom ]]
gzip --test /usr/share/man/man1/kiln*.gz
bash -n /usr/share/bash-completion/completions/kiln

"${remove[@]}" kiln kiln-agent
for file in "${files[@]}" /usr/lib/kiln /usr/share/doc/kiln{,-agent} /usr/share/licenses/kiln{,-agent}; do
  [[ ! -e $file && ! -L $file ]]
done
