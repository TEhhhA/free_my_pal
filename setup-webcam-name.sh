#!/usr/bin/env bash
# One-time setup: load v4l2loopback with the card label "Instax Pal" and sane limits.
# Run with: sudo ./setup-webcam-name.sh
set -euo pipefail

if [[ "${EUID}" -ne 0 ]]; then
  echo "Please run this script with sudo: sudo $0" >&2
  exit 1
fi

MODPROBE_CONF="/etc/modprobe.d/v4l2loopback.conf"
MODULES_LOAD_CONF="/etc/modules-load.d/v4l2loopback.conf"

cat > "${MODPROBE_CONF}" <<'CONF'
# Instax Pal virtual webcam
options v4l2loopback devices=1 video_nr=0 card_label="Instax Pal" exclusive_caps=0 max_openers=50
CONF

mkdir -p /etc/modules-load.d
cat > "${MODULES_LOAD_CONF}" <<'CONF'
v4l2loopback
CONF

echo "Wrote ${MODPROBE_CONF} and ${MODULES_LOAD_CONF}"

reloaded=1
if lsmod | grep -q '^v4l2loopback'; then
  echo "Reloading v4l2loopback..."
  if ! modprobe -r v4l2loopback 2>/dev/null; then
    reloaded=0
  fi
fi

if [[ "${reloaded}" -eq 1 ]]; then
  modprobe v4l2loopback
  sleep 0.3
else
  echo
  echo "Could not unload v4l2loopback right now (a browser/app is probably using it)."
  echo "The configuration is saved and will apply after a reboot (or after closing camera apps and running:)"
  echo "  sudo modprobe -r v4l2loopback && sudo modprobe v4l2loopback"
  exit 0
fi

echo
found=""
for sys in /sys/class/video4linux/video*; do
  [[ -e "${sys}" ]] || continue
  name="$(cat "${sys}/name" 2>/dev/null || true)"
  if [[ "${name}" == "Instax Pal" ]]; then
    idx="${sys##*/video}"
    found="/dev/video${idx}"
    break
  fi
done

if [[ -n "${found}" ]]; then
  echo "Done. Virtual webcam is now:"
  v4l2-ctl -d "${found}" --info 2>/dev/null | grep -E 'Card type|Driver name' || true
  echo
  echo "Use it with:"
  echo "  ./target/release/instax-pal --address 88:B4:36:C1:78:A0 live-view"
  echo "and select 'Instax Pal' in LibreWolf/Firefox."
else
  echo "Module reloaded, but no 'Instax Pal' video device was found. Check: v4l2-ctl --list-devices"
  exit 1
fi
