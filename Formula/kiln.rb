class Kiln < Formula
  desc "Virtual machine monitor for KVM with snapshots and live fork"
  homepage "https://github.com/konradasb/kiln"
  version "1.0.0"
  license all_of: ["Apache-2.0", "GPL-2.0-only"]

  on_macos do
    depends_on arch: :arm64
    url "https://github.com/konradasb/kiln/releases/download/v1.0.0/kiln-macos-aarch64.tar.gz"
    sha256 "9f0014a36e9131f06b92cadb45fa59fce4e5353f0765757a03146081617190ce"
  end

  on_linux do
    on_intel do
      url "https://github.com/konradasb/kiln/releases/download/v1.0.0/kiln-x86_64.tar.gz"
      sha256 "3460c6baeaae43cbcd1f32b31bcc30b26d4b48c8fbb47aca3ab5f2582ec0a421"
    end

    on_arm do
      url "https://github.com/konradasb/kiln/releases/download/v1.0.0/kiln-aarch64.tar.gz"
      sha256 "ce4687ea8758907a1194eb3aad9d856442da10db349bc823ead3874ddf616aea"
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
