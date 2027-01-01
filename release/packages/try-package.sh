#!/usr/bin/env bash
# Installs the deb or rpm packages in this container, and removes them again. If /previous contains
# the packages of an earlier release, this script installs them first, and then upgrades them.
set -euxo pipefail

architecture=$(uname -m)
if command -v apt-get; then
  # The images leave manual pages out, but this one is to have them.
  rm -f /etc/dpkg/dpkg.cfg.d/*
  install=(apt-get install --yes)
  upgrade=(dpkg --install)
  format=deb
  zsh=/usr/share/zsh/vendor-completions/_kiln
  licence=/usr/share/doc/kiln/copyright
  remove=(apt-get purge --yes)
else
  install=(dnf install --assumeyes --disablerepo='*' --setopt=tsflags= --nogpgcheck)
  upgrade=(rpm --upgrade --force)
  format=rpm
  zsh=/usr/share/zsh/site-functions/_kiln
  licence=/usr/share/licenses/kiln/LICENSE
  remove=(dnf remove --assumeyes)
fi

# The files of an administrator, which no upgrade and no removal may change.
own=(
  /etc/systemd/system/kiln@.service.d/limits.conf
  /etc/systemd/system/multi-user.target.wants/kiln@web.service
  /srv/kiln/web.env
  /srv/kiln/web/vm.json
)
for file in "${own[@]}"; do
  mkdir -p "${file%/*}"
  echo "# own" >"$file"
done

packages=("kiln-$architecture.$format" "kiln-agent-$architecture.$format")
if [[ -d /previous ]]; then
  "${install[@]}" "${packages[@]/#//previous/}"
  # Between two releases, a build has the version of the earlier one. apt and dnf would keep that.
  "${upgrade[@]}" "${packages[@]/#//release/}"
else
  "${install[@]}" "${packages[@]/#//release/}"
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
# The packages enable only the unit of the agent.
[[ -z $(find /etc/systemd /usr/lib/systemd -path '*.wants/kiln*' ! -name kiln-agent.service \
  ! -name kiln@web.service) ]]
TEXTFILE_DIRECTORY=/tmp /usr/lib/kiln/kiln-metrics
[[ -f /tmp/kiln.prom ]]
gzip --test /usr/share/man/man1/kiln*.gz
bash -n /usr/share/bash-completion/completions/kiln

"${remove[@]}" kiln kiln-agent
for file in "${files[@]}" /usr/lib/kiln /usr/share/doc/kiln{,-agent} /usr/share/licenses/kiln{,-agent}; do
  [[ ! -e $file && ! -L $file ]]
done
for file in "${own[@]}"; do
  [[ $(<"$file") == "# own" ]]
done
