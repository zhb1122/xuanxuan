#!/bin/bash
#
# Installs the DDRemote rendezvous server on a Linux machine with a public IP
# (Debian / Ubuntu / CentOS / Rocky / Alma / Fedora), as a systemd service.
#
#   sudo bash server/install.sh --host 203.0.113.10
#   sudo bash install.sh --host 203.0.113.10        # or a domain that points here
#   sudo bash install.sh --port 21118 --stun-port 3478
#
# Writes /etc/ddremote-server/client.json: the address, enrollment key and certificate the
# apps need. Run again to update the server; the keys and certificates are kept.

set -euo pipefail

PREFIX=/opt/ddremote-server
CONF=/etc/ddremote-server
PORT=21118
STUN_PORT=3478
HOST=""

while [ $# -gt 0 ]; do
    case "$1" in
        --host) HOST="$2"; shift 2 ;;
        --port) PORT="$2"; shift 2 ;;
        --stun-port) STUN_PORT="$2"; shift 2 ;;
        -h|--help) sed -n '2,12p' "$0"; exit 0 ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
done

[ "$(id -u)" = 0 ] || { echo "run as root (sudo)" >&2; exit 1; }
command -v systemctl >/dev/null || { echo "systemd is required" >&2; exit 1; }

echo "==> packages"
if command -v apt-get >/dev/null; then
    export DEBIAN_FRONTEND=noninteractive
    apt-get update -qq
    apt-get install -y -qq python3 python3-venv openssl curl >/dev/null
elif command -v dnf >/dev/null; then
    dnf install -y -q python3 openssl curl >/dev/null
elif command -v yum >/dev/null; then
    yum install -y -q python3 openssl curl >/dev/null
else
    echo "install python3 (3.9+), openssl and curl, then run again" >&2
    exit 1
fi

if [ -z "${HOST}" ]; then
    HOST="$(curl -fsS4 --max-time 8 https://api.ipify.org || true)"
    [ -n "${HOST}" ] || { echo "could not find this machine's public IP; pass --host" >&2; exit 1; }
fi
case "${HOST}" in
    *[!A-Za-z0-9.:-]*) echo "invalid --host: ${HOST}" >&2; exit 1 ;;
esac
echo "    public address: ${HOST}"

echo "==> server"
mkdir -p "${PREFIX}" "${CONF}" /var/lib/ddremote-server
HERE="$(cd "$(dirname "${BASH_SOURCE[0]:-$0}")" 2>/dev/null && pwd || true)"
if [ -n "${HERE}" ] && [ -f "${HERE}/ddr_server.py" ]; then
    cp "${HERE}/ddr_server.py" "${PREFIX}/ddr_server.py"
else
    echo "ddr_server.py not found next to install.sh" >&2
    exit 1
fi
[ -x "${PREFIX}/venv/bin/python" ] || python3 -m venv "${PREFIX}/venv"
"${PREFIX}/venv/bin/pip" install -q --upgrade pip >/dev/null
"${PREFIX}/venv/bin/pip" install -q "aiohttp>=3.9,<4"
id ddremote >/dev/null 2>&1 || useradd --system --home /var/lib/ddremote-server --shell /usr/sbin/nologin ddremote
chown -R ddremote: /var/lib/ddremote-server

echo "==> certificates"
# A private CA of this server: the apps trust only it, so nothing else can pose as this server.
if [ ! -f "${CONF}/ca.key" ]; then
    openssl ecparam -name prime256v1 -genkey -noout -out "${CONF}/ca.key"
    openssl req -x509 -new -key "${CONF}/ca.key" -sha256 -days 3650 \
        -subj "/CN=DDRemote self-hosted CA" -out "${CONF}/ca.pem"
fi
SAN="DNS:${HOST}"
if [[ "${HOST}" =~ ^[0-9.]+$ || "${HOST}" == *:* ]]; then SAN="IP:${HOST}"; fi
if [ ! -f "${CONF}/server.pem" ] || ! openssl x509 -in "${CONF}/server.pem" -noout -ext subjectAltName 2>/dev/null | grep -q "${HOST}"; then
    openssl ecparam -name prime256v1 -genkey -noout -out "${CONF}/server.key"
    openssl req -new -key "${CONF}/server.key" -subj "/CN=${HOST}" -out "${CONF}/server.csr"
    printf 'subjectAltName=%s\nextendedKeyUsage=serverAuth\n' "${SAN}" >"${CONF}/server.ext"
    openssl x509 -req -in "${CONF}/server.csr" -CA "${CONF}/ca.pem" -CAkey "${CONF}/ca.key" -CAcreateserial \
        -days 3650 -sha256 -extfile "${CONF}/server.ext" -out "${CONF}/server.pem" 2>/dev/null
    rm -f "${CONF}/server.csr" "${CONF}/server.ext"
fi
chmod 600 "${CONF}/ca.key" "${CONF}/server.key"
chown ddremote: "${CONF}/server.key" "${CONF}/server.pem"

if [ ! -f "${CONF}/server.env" ]; then
    KEY="$(openssl rand -hex 24)"
else
    KEY="$(sed -n 's/^DDR_ENROLLMENT_KEY=//p' "${CONF}/server.env")"
fi
cat >"${CONF}/server.env" <<ENV
DDR_PORT=${PORT}
DDR_STUN_PORT=${STUN_PORT}
DDR_PUBLIC_HOST=${HOST}
DDR_STATE_DIR=/var/lib/ddremote-server
DDR_ENROLLMENT_KEY=${KEY}
DDR_TLS_CERT=${CONF}/server.pem
DDR_TLS_KEY=${CONF}/server.key
ENV
chmod 600 "${CONF}/server.env"

URL_HOST="${HOST}"
[[ "${HOST}" == *:* ]] && URL_HOST="[${HOST}]"
python3 - "${CONF}" "https://${URL_HOST}:${PORT}" "${KEY}" <<'PY'
import json, sys
conf, url, key = sys.argv[1:]
with open(f"{conf}/ca.pem", encoding="utf-8") as f:
    ca = f.read()
with open(f"{conf}/client.json", "w", encoding="utf-8") as f:
    json.dump({"server_url": url, "enrollment_key": key, "ca_certificate_pem": ca}, f, indent=2)
PY
chmod 644 "${CONF}/client.json"

echo "==> service"
cat >/etc/systemd/system/ddremote-server.service <<UNIT
[Unit]
Description=DDRemote rendezvous server
After=network-online.target
Wants=network-online.target

[Service]
User=ddremote
EnvironmentFile=${CONF}/server.env
ExecStart=${PREFIX}/venv/bin/python ${PREFIX}/ddr_server.py
Restart=always
RestartSec=3
AmbientCapabilities=CAP_NET_BIND_SERVICE
NoNewPrivileges=true
ProtectSystem=strict
ProtectHome=true
ReadWritePaths=/var/lib/ddremote-server
PrivateTmp=true

[Install]
WantedBy=multi-user.target
UNIT
systemctl daemon-reload
systemctl enable --now ddremote-server >/dev/null
systemctl restart ddremote-server

echo "==> firewall"
if command -v ufw >/dev/null && ufw status | grep -q "Status: active"; then
    ufw allow "${PORT}/tcp" >/dev/null
    ufw allow "${STUN_PORT}/udp" >/dev/null
    echo "    ufw: ${PORT}/tcp ${STUN_PORT}/udp"
elif command -v firewall-cmd >/dev/null && firewall-cmd --state >/dev/null 2>&1; then
    firewall-cmd -q --permanent --add-port="${PORT}/tcp" --add-port="${STUN_PORT}/udp"
    firewall-cmd -q --reload
    echo "    firewalld: ${PORT}/tcp ${STUN_PORT}/udp"
else
    echo "    no active ufw/firewalld; open ${PORT}/tcp and ${STUN_PORT}/udp in your cloud security group"
fi

sleep 1
if curl -fsS --max-time 5 --cacert "${CONF}/ca.pem" "https://${URL_HOST}:${PORT}/healthz" >/dev/null 2>&1 \
    || curl -fsSk --max-time 5 "https://127.0.0.1:${PORT}/healthz" >/dev/null 2>&1; then
    echo "==> running"
else
    echo "==> the service did not answer; see: journalctl -u ddremote-server -n 50" >&2
fi

cat <<DONE

Server:      https://${URL_HOST}:${PORT}   (STUN udp/${STUN_PORT})
App config:  ${CONF}/client.json
             Copy it next to the apps as cloud.json (see the README), or paste the line below
             into the app's server setting:

$(base64 -w0 "${CONF}/client.json" 2>/dev/null || base64 "${CONF}/client.json" | tr -d '\n')

DONE
