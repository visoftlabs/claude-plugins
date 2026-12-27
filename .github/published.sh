#!/usr/bin/env bash
# Checks each zip `marketplace.json` pins: published at its URL, of its sha256, attested by this repository's release.
set -o errexit -o nounset -o pipefail

zip=$(mktemp)
trap 'rm -f "$zip"' EXIT
jq --raw-output '.plugins[].source | "\(.sha256) \(.url)"' .claude-plugin/marketplace.json |
  while read -r sha256 url; do
    curl --fail --silent --show-error --location --output "$zip" "$url"
    printf '%s  %s\n' "$sha256" "$zip" | shasum --algorithm 256 --check --strict
    gh attestation verify "$zip" --repo visoftlabs/claude-plugins \
      --signer-workflow visoftlabs/claude-plugins/.github/workflows/release.yaml < /dev/null
  done
