# Homebrew formula for the Mzizi CLI, with the sha256 values of the v0.19.1 release (from its
# SHA256SUMS). The published copy is mzizi-dev/homebrew-tap, Formula/mz.rb; this one is its source
# of truth in this repo. Each release changes `version` and the four sha256 values (copy them from
# that release's SHA256SUMS). `brew audit --strict` must pass before it ships.
class Mz < Formula
  desc "The Mzizi CLI: add registry components, check the Bundu floor, plan with fundi"
  homepage "https://mzizi.dev"
  version "0.19.1"
  license "Apache-2.0"

  base = "https://github.com/mzizi-dev/mzizi-cli/releases/download/v#{version}"

  on_macos do
    on_arm do
      url "#{base}/mz-aarch64-apple-darwin"
      sha256 "1b916e913d38f7e9e08b8d32c2d931e2e96c2f95e0d16ba2517273f3f422468b"
    end
    on_intel do
      url "#{base}/mz-x86_64-apple-darwin"
      sha256 "65407ce1e8f28365aac0e35684996170904cbf0d49c97517e3278578c3ce93d2"
    end
  end

  on_linux do
    on_arm do
      url "#{base}/mz-aarch64-unknown-linux-gnu"
      sha256 "b5d087e29bee888169cacb29259786122a66f7581b264f95e1f971d4f129ba35"
    end
    on_intel do
      url "#{base}/mz-x86_64-unknown-linux-gnu"
      sha256 "eef378e3e541f7931a0967295a2297105f9f63723c9d91035482c78074843734"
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
