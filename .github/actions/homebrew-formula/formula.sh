#!/usr/bin/env bash
# Prints the Homebrew formula of a release.
#
#   formula.sh <tag of the GitHub Release> <version> <its SHA256SUMS>
set -euo pipefail

release=${1:?}
version=${2:?}
sums=${3:?}

# The digest of an archive, which has to be listed exactly once.
digest() {
  awk -v name="$1" '{ sub(/^\*/, "", $2) } $2 == name && $1 ~ /^[0-9a-f]{64}$/ { digest = $1; found++ }
    END { if (found != 1) { print "SHA256SUMS does not list " name " once" > "/dev/stderr"; exit 1 } print digest }' "$sums"
}

intel="vault-keyring-$version-x86_64-unknown-linux-musl.tar.gz"
arm="vault-keyring-$version-aarch64-unknown-linux-musl.tar.gz"
intel_digest=$(digest "$intel")
arm_digest=$(digest "$arm")
base="https://github.com/wyrd-company/vault-keyring/releases/download/$release"

# Homebrew reads the version from the URL, and its audit refuses a version line that repeats it.
cat <<FORMULA
class VaultKeyring < Formula
  desc "Linux keyring that keeps its entries in OpenBao or HashiCorp Vault"
  homepage "https://wyrd.foo/tools/vault-keyring"
  url "$base/$intel"
  sha256 "$intel_digest"
  license "Apache-2.0"

  depends_on :linux

  on_linux do
    on_arm do
      url "$base/$arm"
      sha256 "$arm_digest"
    end
  end

  def install
    bin.install "vault-keyring"
    prefix.install_metafiles
  end

  def caveats
    <<~EOS
      Write ~/.config/vault-keyring/config.yml, then make vault-keyring the
      keyring of your session bus:
        vault-keyring register
    EOS
  end

  test do
    assert_match "vault-keyring #{version}", shell_output("#{bin}/vault-keyring --version")
    (testpath/"config.yml").write <<~YAML
      vault: { address: "http://localhost:8200", auth: { mode: none } }
      private: { mount: kv, path: keyrings/test }
    YAML
    assert_match "is valid", shell_output("#{bin}/vault-keyring config validate --config #{testpath}/config.yml")
  end
end
FORMULA
