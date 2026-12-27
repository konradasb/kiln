# Homebrew formula. release/formula.sh fills in the version and the checksums.
class Kiln < Formula
  desc "Virtual machine monitor for KVM with snapshots and live fork"
  homepage "https://github.com/konradasb/kiln"
  version "@VERSION@"
  license all_of: ["Apache-2.0", "GPL-2.0-only"]

  on_macos do
    depends_on arch: :arm64
    url "https://github.com/konradasb/kiln/releases/download/v@VERSION@/kiln-macos-aarch64.tar.gz"
    sha256 "@SHA256_MACOS@"
  end

  on_linux do
    on_intel do
      url "https://github.com/konradasb/kiln/releases/download/v@VERSION@/kiln-x86_64.tar.gz"
      sha256 "@SHA256_X86_64@"
    end

    on_arm do
      url "https://github.com/konradasb/kiln/releases/download/v@VERSION@/kiln-aarch64.tar.gz"
      sha256 "@SHA256_AARCH64@"
    end
  end

  def install
    bin.install "kiln"
    # VMs from container images need these files. The agent can also be copied into other images.
    pkgshare.install "kiln-agent", "vmlinux", "kernel" if OS.linux?
    system bin/"kiln", "man-pages", buildpath/"man"
    man1.install Dir["man/*"]
    generate_completions_from_executable(bin/"kiln", "completion")
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/kiln --version")
  end
end
