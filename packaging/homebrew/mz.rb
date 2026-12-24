# Homebrew formula for the Mzizi CLI, with the sha256 values of the v0.16.0 release (from its
# SHA256SUMS). The published copy is mzizi-dev/homebrew-tap, Formula/mz.rb; this one is its source
# of truth in this repo. Each release changes `version` and the four sha256 values (copy them from
# that release's SHA256SUMS). `brew audit --strict` must pass before it ships.
class Mz < Formula
  desc "The Mzizi CLI: add registry components, check the Bundu floor, plan with fundi"
  homepage "https://mzizi.dev"
  version "0.16.0"
  license "Apache-2.0"

  base = "https://github.com/mzizi-dev/mzizi-cli/releases/download/v#{version}"

  on_macos do
    on_arm do
      url "#{base}/mz-aarch64-apple-darwin"
      sha256 "20a9a74b30c8dbf067e58f80be79b0554f23e5105121b68f304cb1de93de0987"
    end
    on_intel do
      url "#{base}/mz-x86_64-apple-darwin"
      sha256 "6b11c3f31083f43dcf111fb1f3d67e4641610f45f9b3bd85a7b53bb56b44ed09"
    end
  end

  on_linux do
    on_arm do
      url "#{base}/mz-aarch64-unknown-linux-gnu"
      sha256 "dc1e5f62a99885761a93ea6c24ed0e09281e2b4f0e3d5bc41174785c569070f6"
    end
    on_intel do
      url "#{base}/mz-x86_64-unknown-linux-gnu"
      sha256 "ef01ba18a23b325369d78a1ca7b09664cf099c2bf5b653cf9ffc089f6afd9b21"
    end
  end

  def install
    # The release asset is the bare binary, named mz-<triple>.
    bin.install Dir["mz-*"].first => "mz"
  end

  test do
    assert_equal version.to_s, shell_output("#{bin}/mz --version").strip
  end
end
