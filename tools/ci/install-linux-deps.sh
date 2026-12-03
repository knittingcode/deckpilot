#!/usr/bin/env bash
# Installs the Linux packages the Tauri app and the agent build against.
#
# GitHub's runners sometimes cannot reach Canonical's servers (the Azure
# mirror, archive.ubuntu.com and security.ubuntu.com all stall) and a job
# hangs for an hour in apt. apt is therefore limited to IPv4 with short
# timeouts, and when the configured mirrors fail the job puts mirrors
# outside Canonical's network, in turn, first in the runner's mirror list
# (/etc/apt/apt-mirrors.txt), with Canonical's own servers kept behind
# them for the files a mirror does not have yet (see use_mirror).
#
# Whichever server a file comes from, apt checks it as always: the
# InRelease files must carry a valid signature of Ubuntu's archive key,
# and every index and package must match the hashes they list.
#
# Every package DeckPilot's jobs install comes from Ubuntu. The runner image
# also lists third-party sources (packages.microsoft.com and others); with
# APT::Update::Error-Mode=any one of them failing (it answers 429 Too Many
# Requests at times) failed the job, and no Ubuntu mirror helps with that.
# Those sources are therefore set aside for the rest of the job.
set -euo pipefail

# Arguments add packages a job needs besides these (e.g. Xvfb for the
# tray test).
PACKAGES=(libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libxdo-dev libssl-dev libudev-dev "$@")
# Over https: the signatures protect the content either way, but on the
# network nobody can then withhold files or offer an older signed index.
MIRRORS=(https://mirrors.edge.kernel.org/ubuntu https://mirrors.mit.edu/ubuntu)
# Canonical's servers, which publish every update first; the runner image
# lists them behind its Azure mirror in the same way.
CANONICAL=(https://archive.ubuntu.com/ubuntu/ https://security.ubuntu.com/ubuntu/)
# For tools/ci/test-install-linux-deps.sh only: other fallback mirrors, and
# going to them straight away.
if [ -n "${INSTALL_LINUX_DEPS_MIRRORS:-}" ]; then
  echo "::warning::INSTALL_LINUX_DEPS_MIRRORS is set (test only): fallback mirrors $INSTALL_LINUX_DEPS_MIRRORS"
  read -r -a MIRRORS <<< "$INSTALL_LINUX_DEPS_MIRRORS"
  if [ "${#MIRRORS[@]}" -eq 0 ]; then
    echo "::error::INSTALL_LINUX_DEPS_MIRRORS names no mirror"
    exit 1
  fi
fi
if [ -n "${INSTALL_LINUX_DEPS_FALLBACK_ONLY:-}" ]; then
  echo "::warning::INSTALL_LINUX_DEPS_FALLBACK_ONLY is set (test only): the configured mirrors are skipped"
fi

printf '%s\n' \
  'Acquire::ForceIPv4 "true";' \
  'Acquire::http::Timeout "10";' \
  'Acquire::https::Timeout "10";' \
  'Acquire::Retries "2";' |
  sudo tee /etc/apt/apt.conf.d/99deckpilot-network >/dev/null

# Ubuntu 26.04 runners install the amd64v3 architecture variant: apt reads
# a "<suite>/<component> amd64v3 Packages" index and fetches *_amd64v3.deb
# builds. Right after a security update the index can list amd64v3 builds
# that no mirror serves yet (404 on every mirror for libkrb5-dev
# 1.22.1-2ubuntu4.3, 26 Nov 2026), and the mirror fallbacks below cannot
# help. The packages here are build dependencies, so the baseline amd64
# builds are used: apt enables a variant only when APT::Architecture-Variants
# names it or is "auto" (getArchitectureVariants, apt-pkg/aptconfiguration.cc),
# and #clear empties that list (apt.conf(5)). The part sorts after the
# image's numbered parts; /etc/apt/apt.conf is read after all parts, so the
# result is printed and checked. A package the image already has as an
# amd64v3 build is swapped for the baseline build of the same version when
# it is installed here (the variant counts as another version), nothing else.
printf '%s\n' '#clear APT::Architecture-Variants;' |
  sudo tee /etc/apt/apt.conf.d/zz-deckpilot-baseline-variant >/dev/null
# #clear leaves the option empty, and apt-config dumps empty values unless
# told not to.
variants=$(apt-config --no-empty dump APT::Architecture-Variants | tr '\n' ' ')
if [ -n "$variants" ]; then
  echo "::warning::apt still enables architecture variants ($variants); amd64v3 builds may be used"
else
  echo "apt architecture variants: none (baseline amd64 packages)"
fi

# Sets aside every source file that names a server outside ubuntu.com (the
# runner's mirror list, mirror+file:, is Ubuntu's).
ubuntu_sources_only() {
  local file aside=/etc/apt/sources.list.d.deckpilot-aside
  for file in /etc/apt/sources.list.d/*.list /etc/apt/sources.list.d/*.sources; do
    [ -f "$file" ] || continue
    if grep -Eo 'https?://[^/[:space:]]+' "$file" | grep -Eqv '://([a-z0-9.-]+\.)?ubuntu\.com$'; then
      sudo mkdir -p "$aside"
      sudo mv "$file" "$aside/"
      echo "set aside $(basename "$file") (not an Ubuntu source)"
    fi
  done
}

# A mirror can also stay reachable but crawl: one runner took 12 min 40 s
# for the 68 MB of packages (89 kB/s), where the whole step usually takes
# half a minute, and apt's timeouts only catch a connection that sends
# nothing. The packages are therefore downloaded first, within $1 seconds;
# a download that runs out of time moves on to the next mirror and keeps
# the packages it already has (/var/cache/apt/archives). Only the download
# is cut short, never dpkg, so no half-installed package is left behind.
#
# An update that succeeds but fetches no index at all (no Hit:, Get: or
# Ign: line) means apt has no usable Ubuntu source, not that a mirror is
# down. That happened on 3 Dec 2026 (image ubuntu-26.04 20261122.9.1, job
# 144055229816): the update printed only "Reading package lists...", every
# package was "Unable to locate", and the fallback mirrors cannot help
# because use_mirror only rewrites the sources apt already has. The job
# then prints apt's effective sources and stops with that diagnosis.
install() {
  local update_log status
  update_log=$(mktemp)
  # In the C locale and at quiet level 1, so that the Hit:/Get:/Ign: lines
  # are untranslated and each starts a line.
  timeout 600 sudo env LC_ALL=C apt-get update -o quiet=1 -o APT::Update::Error-Mode=any 2>&1 | tee "$update_log"
  status=${PIPESTATUS[0]}
  if [ "$status" -ne 0 ]; then
    rm -f "$update_log"
    return 1
  fi
  if ! grep -Eq '^(Hit|Get|Ign):' "$update_log"; then
    rm -f "$update_log"
    no_ubuntu_index
  fi
  rm -f "$update_log"
  timeout "$1" sudo apt-get install -y --download-only "${PACKAGES[@]}" &&
    timeout 1200 sudo apt-get install -y "${PACKAGES[@]}"
}

# What apt reads its sources from, for a job whose update fetched nothing.
no_ubuntu_index() {
  local file
  echo "::group::apt sources (the update fetched no index)"
  apt-config dump Dir::Etc::sourcelist Dir::Etc::sourceparts APT::Architecture APT::Architectures APT::Architecture-Variants || true
  # The files set aside are shown too: if one of them was the Ubuntu
  # source, ubuntu_sources_only is at fault.
  for file in /etc/apt/sources.list /etc/apt/sources.list.d/* /etc/apt/apt-mirrors.txt /etc/apt/sources.list.d.deckpilot-aside/*; do
    [ -f "$file" ] || continue
    echo "--- $file"
    cat "$file"
  done
  echo "--- apt-get indextargets"
  # shellcheck disable=SC2016 # apt's own $(FIELD) placeholders
  apt-get indextargets --format '$(SITE) $(RELEASE) $(TARGET_OF) $(IDENTIFIER) $(ARCHITECTURE)' || true
  echo "::endgroup::"
  echo "::error::apt-get update fetched no Ubuntu index: apt has no usable Ubuntu source on this runner (sources above), so no mirror can help"
  exit 1
}

# Fallback mirrors lag behind Canonical, by hours or a day: on 2 Dec 2026
# mirrors.edge.kernel.org served indexes from 10:43 UTC and mirrors.mit.edu
# from the day before, and neither had util-linux 2.41.3-3ubuntu2.4 or
# nghttp2 1.68.0-2ubuntu0.3 (security updates, in -security and -updates)
# hours after Canonical published them. The job had already read
# Canonical's newer indexes through the Azure mirror before switching, and
# the source (mirror+file:...) stays the same when the list changes: the
# update after the switch fetched only the three InRelease files and kept
# the newer indexes. apt then asked the lagging mirror for packages it did
# not have yet: 404 on every fallback mirror, while Canonical's servers
# had them. A mirror list is tried in order of priority for each file, and
# a failed fetch, a 404 included, goes on to the next entry
# (apt-transport-mirror(1)). The fallback mirror is therefore put first
# and Canonical's servers stay behind it, as the runner image lists them
# behind its Azure mirror: a file the mirror lacks comes from Canonical,
# checked against the same signed indexes.
use_mirror() {
  local file
  {
    printf '%s\tpriority:1\n' "$1"
    printf '%s\tpriority:2\n' "${CANONICAL[0]}"
    printf '%s\tpriority:3\n' "${CANONICAL[1]}"
  } | sudo tee /etc/apt/apt-mirrors.txt >/dev/null
  echo "apt mirror list:"
  sed 's/^/  /' /etc/apt/apt-mirrors.txt
  # An Ubuntu source not on the list (not the case on GitHub's images,
  # which put every Ubuntu source on it) is moved onto it, except
  # security.ubuntu.com, which is left as it is: it publishes security
  # updates first and has them all.
  for file in /etc/apt/sources.list /etc/apt/sources.list.d/*.list /etc/apt/sources.list.d/*.sources; do
    [ -f "$file" ] || continue
    sudo sed -i -E 's#https?://([a-z0-9.-]+\.)?archive\.ubuntu\.com/ubuntu/?#mirror+file:/etc/apt/apt-mirrors.txt#g' "$file"
  done
}

ubuntu_sources_only
if [ -z "${INSTALL_LINUX_DEPS_FALLBACK_ONLY:-}" ] && install 300; then
  exit 0
fi
last="${MIRRORS[${#MIRRORS[@]}-1]}"
for mirror in "${MIRRORS[@]}"; do
  echo "::warning::installing Linux packages failed or was too slow; trying $mirror"
  use_mirror "$mirror"
  # The last mirror gets the time the whole installation had before.
  if [ "$mirror" = "$last" ]; then download_timeout=1200; else download_timeout=300; fi
  if install "$download_timeout"; then
    exit 0
  fi
done
echo "::error::no Ubuntu mirror was reachable"
exit 1
