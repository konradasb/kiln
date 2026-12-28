class Kiln < Formula
  desc "Virtual machine monitor for KVM with snapshots and live fork"
  homepage "https://github.com/konradasb/kiln"
  version "1.0.1"
  license all_of: ["Apache-2.0", "GPL-2.0-only"]

  on_macos do
    depends_on arch: :arm64
    url "https://github.com/konradasb/kiln/releases/download/v1.0.1/kiln-macos-aarch64.tar.gz"
    sha256 "74947784b655d2031dffb7e4398bea2d7ca26ccc52fcaa0125e4a833ce2589f1"
  end

  on_linux do
    on_intel do
      url "https://github.com/konradasb/kiln/releases/download/v1.0.1/kiln-x86_64.tar.gz"
      sha256 "19082d5606d21ae8586120f3d6e2f9c8250b5a7d98b8e32abb59838979f46514"
    end

    on_arm do
      url "https://github.com/konradasb/kiln/releases/download/v1.0.1/kiln-aarch64.tar.gz"
      sha256 "d082f2a50270f050c3364ba2ba3419e79d21d3b4f5fd09a8a6838ea1b9c222b2"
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
