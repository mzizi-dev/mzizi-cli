# Homebrew formula for the Mzizi CLI, with the sha256 values of the v0.17.0 release (from its
# SHA256SUMS). The published copy is mzizi-dev/homebrew-tap, Formula/mz.rb; this one is its source
# of truth in this repo. Each release changes `version` and the four sha256 values (copy them from
# that release's SHA256SUMS). `brew audit --strict` must pass before it ships.
class Mz < Formula
  desc "The Mzizi CLI: add registry components, check the Bundu floor, plan with fundi"
  homepage "https://mzizi.dev"
  version "0.17.0"
  license "Apache-2.0"

  base = "https://github.com/mzizi-dev/mzizi-cli/releases/download/v#{version}"

  on_macos do
    on_arm do
      url "#{base}/mz-aarch64-apple-darwin"
      sha256 "cd795e2687305ef8e0d3ed830f1e7596db27dd20527946aaf38736c9752253f1"
    end
    on_intel do
      url "#{base}/mz-x86_64-apple-darwin"
      sha256 "0202f217064457db4dcc46be61ab52a73d914c28a1741b66c9d3b19b9d567c51"
    end
  end

  on_linux do
    on_arm do
      url "#{base}/mz-aarch64-unknown-linux-gnu"
      sha256 "990fcf3369d895fc9ee620bf7f06e0b65842bf576003e467092dbf9e1789cb34"
    end
    on_intel do
      url "#{base}/mz-x86_64-unknown-linux-gnu"
      sha256 "d6de6d5753a2fa74b1d2c5d0b0a5be2ef57052548dce7762f68689b5b6284125"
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
