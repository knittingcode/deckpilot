#!/usr/bin/env bash
# Tests the mirror fallback of install-linux-deps.sh against a fallback
# mirror that lags behind Canonical: a local server that passes Ubuntu's
# indexes through from archive.ubuntu.com but has none of the packages
# (404 for everything under pool/), as mirrors.edge.kernel.org and
# mirrors.mit.edu had none of the day's security updates on 2 Dec 2026.
# The installation must succeed, with every package that mirror lacks
# fetched from Canonical's servers behind it in the mirror list, and with
# apt's signature and hash checks as they are.
#
#   tools/ci/test-install-linux-deps.sh [<extra package>...]
#
# It rewrites apt's configuration and installs packages with sudo, so it
# runs only on a throwaway CI runner (CI=true), Ubuntu.
set -euo pipefail

if [ "${CI:-}" != true ] || [ ! -r /etc/os-release ] || ! grep -q '^ID=ubuntu$' /etc/os-release; then
  echo "only on a throwaway Ubuntu CI runner: it rewrites apt's configuration" >&2
  exit 1
fi

here="$(cd "$(dirname "$0")" && pwd)"
work=$(mktemp -d "${RUNNER_TEMP:-/tmp}/install-linux-deps-test.XXXXXX")
port=8790
mirror="http://127.0.0.1:$port/ubuntu"
failures=0
check() {
  if "${@:2}"; then echo "ok   $1"; else echo "FAIL $1"; failures=$((failures + 1)); fi
}
not() { ! "$@"; }
quiet() { "$@" > /dev/null; }
apt_option_true() { apt-config dump --no-empty "$1" | grep -qi '"true"'; }

# The lagging mirror: indexes from archive.ubuntu.com (IPv4, as apt here),
# no packages. Its log has one line per request: "<status> <path>".
cat > "$work/mirror.py" <<'PY'
import http.client
import socket
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

UPSTREAM = "archive.ubuntu.com"
port, log_path = int(sys.argv[1]), sys.argv[2]
log = open(log_path, "a", buffering=1)
PASSED_ON = ("If-Modified-Since", "Range", "If-Range")
RETURNED = ("Content-Length", "Content-Type", "Last-Modified", "Content-Range", "ETag")


class Mirror(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def answer(self, body):
        path = self.path
        if not path.startswith("/ubuntu/") or path.startswith("/ubuntu/pool/"):
            self.send_response(404)
            self.send_header("Content-Length", "0")
            self.send_header("Connection", "close")
            self.end_headers()
            log.write(f"404 {path}\n")
            return
        address = socket.getaddrinfo(UPSTREAM, 80, socket.AF_INET, socket.SOCK_STREAM)[0][4][0]
        upstream = http.client.HTTPConnection(address, 80, timeout=30)
        headers = {"Host": UPSTREAM}
        headers.update({h: self.headers[h] for h in PASSED_ON if self.headers.get(h)})
        upstream.request(self.command, path, headers=headers)
        response = upstream.getresponse()
        data = response.read()
        self.send_response(response.status)
        for h in RETURNED:
            if response.getheader(h) is not None:
                self.send_header(h, response.getheader(h))
        if response.getheader("Content-Length") is None:
            self.send_header("Content-Length", str(len(data)))
        self.send_header("Connection", "close")
        self.end_headers()
        if body:
            self.wfile.write(data)
        log.write(f"{response.status} {path}\n")
        upstream.close()

    def do_GET(self):
        self.answer(True)

    def do_HEAD(self):
        self.answer(False)


ThreadingHTTPServer(("127.0.0.1", port), Mirror).serve_forever()
PY
python3 -I "$work/mirror.py" "$port" "$work/mirror.log" &
server=$!
trap 'kill "$server" 2> /dev/null || true' EXIT
for _ in $(seq 50); do
  curl -s -o /dev/null "$mirror/dists/" && break
  sleep 0.2
done

# Straight to the fallback mirrors, with only the lagging one.
set +e
INSTALL_LINUX_DEPS_FALLBACK_ONLY=1 INSTALL_LINUX_DEPS_MIRRORS="$mirror" \
  "$here/install-linux-deps.sh" "$@" 2>&1 | tee "$work/install.log"
status=${PIPESTATUS[0]}
set -e

echo
echo "lagging mirror: $(grep -c '' "$work/mirror.log" || true) requests"
check "the installation succeeds" test "$status" -eq 0
check "the mirror list has the lagging mirror first, then Canonical's servers" \
  diff <(printf '%s\tpriority:1\nhttps://archive.ubuntu.com/ubuntu/\tpriority:2\nhttps://security.ubuntu.com/ubuntu/\tpriority:3\n' "$mirror") /etc/apt/apt-mirrors.txt
check "apt asked the lagging mirror for packages (404)" grep -q '^404 /ubuntu/pool/' "$work/mirror.log"
check "and fetched them from Canonical's servers" grep -Eq '^Get:[0-9]+ https://(archive|security)\.ubuntu\.com/ubuntu ' "$work/install.log"
check "the packages are installed" quiet dpkg -s libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libxdo-dev libssl-dev libudev-dev
check "no download failed" not grep -q '^E: ' "$work/install.log"
# apt's checks are as configured by the image: nothing lets an unsigned
# repository or an unauthenticated package through.
for option in APT::Get::AllowUnauthenticated Acquire::AllowInsecureRepositories Acquire::AllowDowngradeToInsecureRepositories Acquire::AllowWeakRepositories; do
  check "$option is not set" not apt_option_true "$option"
done
check "no source is marked trusted" not grep -rEqi 'trusted(=|:[[:space:]]*)yes' /etc/apt/sources.list /etc/apt/sources.list.d

if [ "$failures" -gt 0 ]; then
  echo "lagging mirror log:"
  sed 's/^/  /' "$work/mirror.log" | tail -n 40
  echo "$failures check(s) failed"
  exit 1
fi
echo "all checks passed"
