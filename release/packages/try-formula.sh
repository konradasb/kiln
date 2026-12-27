#!/usr/bin/env bash
# Installs the Homebrew formula in this container, with the archive of the release.
set -euxo pipefail

export HOMEBREW_NO_AUTO_UPDATE=1 HOMEBREW_NO_INSTALL_FROM_API=1 HOMEBREW_NO_ANALYTICS=1
# Homebrew takes formulae only from taps.
brew tap-new --no-git local/kiln
formula=$(brew --repository local/kiln)/Formula/kiln.rb
sed 's|url "https://.*/|url "file:///release/|' /release/kiln.rb >"$formula"
grep file:///release/ "$formula"
brew install --verbose local/kiln/kiln
brew test local/kiln/kiln
prefix=$(brew --prefix)
[[ -s $prefix/share/man/man1/kiln-fork.1 && -s $prefix/share/kiln/kernel/COPYING ]]
# The container has no KVM, which is another finding.
kiln doctor >/tmp/findings || [[ $? == 3 ]]
grep "^ok  *containers " /tmp/findings
[[ -s $prefix/etc/bash_completion.d/kiln ]]
brew uninstall kiln
[[ ! -e $prefix/bin/kiln ]]
