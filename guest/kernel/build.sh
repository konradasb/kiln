#!/usr/bin/env bash
# Builds the guest kernel for the tests and benchmarks of Kiln: the kernel.org
# release in kernel.env with the patches in patches/. The configuration is
# base-ARCH.config with the changes in features.config, and in
# features-ARCH.config if it exists.
#
#   ./build.sh x86_64|aarch64 OUT
#
# The directory OUT receives the final configuration and these files:
#
# - x86_64: vmlinux-x86_64 (ELF) and bzImage-x86_64
# - aarch64: Image-aarch64
#
# On a machine of the other architecture, the script uses a cross-compiler.
# DOWNLOADS is an optional directory that caches the source tarball. JOBS is the
# number of parallel jobs.
set -euo pipefail

architecture=${1:?usage: build.sh x86_64|aarch64 OUT}
out=${2:?usage: build.sh x86_64|aarch64 OUT}
here=$(cd "$(dirname "$0")" && pwd)
# shellcheck source=kernel.env
source "$here/kernel.env"

case $architecture in
x86_64) kernel_arch=x86_64 targets=(vmlinux bzImage) ;;
aarch64) kernel_arch=arm64 targets=(Image) ;;
*) echo "unknown architecture $architecture: want x86_64 or aarch64" >&2; exit 1 ;;
esac

make_flags=(ARCH="$kernel_arch")
if [[ $(uname -m) != "$architecture" ]]; then
  make_flags+=(CROSS_COMPILE="$architecture-linux-gnu-")
fi

mkdir -p "$out"
out=$(cd "$out" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
downloads=${DOWNLOADS:-$work}

tarball=linux-$LINUX_VERSION.tar.xz
if [[ ! -f $downloads/$tarball ]]; then
  curl -fsSL -o "$downloads/$tarball.part" \
    "https://cdn.kernel.org/pub/linux/kernel/v${LINUX_VERSION%%.*}.x/$tarball"
  mv "$downloads/$tarball.part" "$downloads/$tarball"
fi
echo "$LINUX_SHA256  $downloads/$tarball" | sha256sum --check --quiet
tar -xJf "$downloads/$tarball" -C "$work"
source=$work/linux-$LINUX_VERSION

for patch in "$here"/patches/*.patch; do
  patch --directory="$source" --strip=1 --quiet <"$patch"
done

cp "$here/base-$architecture.config" "$source/.config"
features=("$here/features.config")
if [[ -f $here/features-$architecture.config ]]; then
  features+=("$here/features-$architecture.config")
fi
(cd "$source" && ./scripts/kconfig/merge_config.sh -m .config "${features[@]}" >/dev/null)
make -C "$source" "${make_flags[@]}" olddefconfig >/dev/null

# merge_config.sh prints only a warning if an option has no effect.
missing=0
while IFS= read -r line; do
  [[ $line =~ ^(CONFIG_|# CONFIG_.* is not set) ]] || continue
  if ! grep -qxF "$line" "$source/.config"; then
    echo "the final configuration lacks: $line" >&2
    missing=1
  fi
done < <(cat "${features[@]}")
((missing == 0)) || exit 1

make -C "$source" "${make_flags[@]}" -s -j"${JOBS:-$(nproc)}" "${targets[@]}"
case $architecture in
x86_64)
  cp "$source/vmlinux" "$out/vmlinux-x86_64"
  cp "$source/arch/x86/boot/bzImage" "$out/bzImage-x86_64"
  ;;
aarch64) cp "$source/arch/arm64/boot/Image" "$out/Image-aarch64" ;;
esac
cp "$source/.config" "$out/config-$architecture"
echo "built $architecture kernel $LINUX_VERSION in $out"
