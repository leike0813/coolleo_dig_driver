#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BIN_NAME="coolleo_dig_driver"
BIN_SRC=""

if [[ -x "$SCRIPT_DIR/target/release/$BIN_NAME" ]]; then
  BIN_SRC="$SCRIPT_DIR/target/release/$BIN_NAME"
elif [[ -x "$SCRIPT_DIR/$BIN_NAME" ]]; then
  BIN_SRC="$SCRIPT_DIR/$BIN_NAME"
else
  echo "Binary not found. Build first with: cargo build --release"
  exit 1
fi

find_hidraw() {
  local vid="00001A2C"
  local pid="00004D84"
  local uevent
  for uevent in /sys/class/hidraw/hidraw*/device/uevent; do
    [[ -f "$uevent" ]] || continue
    local hid_id
    hid_id="$(grep -m1 '^HID_ID=' "$uevent" | cut -d= -f2 || true)"
    [[ -n "$hid_id" ]] || continue
    local found_vid found_pid
    found_vid="$(echo "$hid_id" | cut -d: -f2)"
    found_pid="$(echo "$hid_id" | cut -d: -f3)"
    if [[ "$found_vid" == "$vid" && "$found_pid" == "$pid" ]]; then
      local hidraw_dir
      hidraw_dir="$(dirname "$(dirname "$uevent")")"
      echo "/dev/$(basename "$hidraw_dir")"
      return 0
    fi
  done
  return 1
}

list_hidraw() {
  local uevent
  for uevent in /sys/class/hidraw/hidraw*/device/uevent; do
    [[ -f "$uevent" ]] || continue
    local hid_id hid_name
    hid_id="$(grep -m1 '^HID_ID=' "$uevent" | cut -d= -f2 || true)"
    hid_name="$(grep -m1 '^HID_NAME=' "$uevent" | cut -d= -f2 || true)"
    local hidraw_dir
    hidraw_dir="$(dirname "$(dirname "$uevent")")"
    echo "/dev/$(basename "$hidraw_dir")  ${hid_id:-unknown}  ${hid_name:-unknown}"
  done
}

HIDRAW_PATH="$(find_hidraw || true)"
echo "Detected hidraw path: ${HIDRAW_PATH:-<none>}"
echo "Available hidraw devices:"
list_hidraw || true
read -r -p "Enter hidraw path [${HIDRAW_PATH:-/dev/hidraw1}]: " INPUT_HIDRAW
HIDRAW_PATH="${INPUT_HIDRAW:-${HIDRAW_PATH:-/dev/hidraw1}}"

read -r -p "Temperature unit (C/F) [C]: " TEMP_UNIT
TEMP_UNIT="${TEMP_UNIT:-C}"
TEMP_UNIT="$(echo "$TEMP_UNIT" | tr '[:lower:]' '[:upper:]')"
if [[ "$TEMP_UNIT" != "C" && "$TEMP_UNIT" != "F" ]]; then
  echo "Invalid TEMP_UNIT. Use C or F."
  exit 1
fi

read -r -p "Bar source (temperature/cpu) [temperature]: " BAR_SOURCE
BAR_SOURCE="${BAR_SOURCE:-temperature}"
if [[ "$BAR_SOURCE" != "temperature" && "$BAR_SOURCE" != "cpu" ]]; then
  echo "Invalid BAR_SOURCE. Use temperature or cpu."
  exit 1
fi

read -r -p "Refresh interval seconds [2]: " INTERVAL_SECS
INTERVAL_SECS="${INTERVAL_SECS:-2}"

echo "Installing udev rule for VID:PID 1A2C:4D84 (MODE=0666)"
sudo tee /etc/udev/rules.d/99-coolleo-hid.rules >/dev/null <<'EOF'
KERNEL=="hidraw*", SUBSYSTEM=="hidraw", ATTRS{idVendor}=="1a2c", ATTRS{idProduct}=="4d84", MODE="0666"
EOF
sudo udevadm control --reload-rules
sudo udevadm trigger

echo "Installing binary to /usr/local/bin/${BIN_NAME}"
sudo install -m 755 "$BIN_SRC" "/usr/local/bin/${BIN_NAME}"

echo "Writing config to /etc/coolleo_dig_driver/config.toml"
sudo mkdir -p /etc/coolleo_dig_driver
sudo tee /etc/coolleo_dig_driver/config.toml >/dev/null <<EOF
hidraw_path = "${HIDRAW_PATH}"
temp_unit = "${TEMP_UNIT}"
bar_source = "${BAR_SOURCE}"
interval_secs = ${INTERVAL_SECS}
hid_vid = "0x1A2C"
hid_pid = "0x4D84"
EOF

echo "Installing systemd service"
sudo install -m 644 "$SCRIPT_DIR/coolleo-dig.service" /etc/systemd/system/coolleo-dig.service

sudo systemctl daemon-reload
echo "Enable service on boot? (y/N)"
read -r ENABLE_SERVICE
if [[ "${ENABLE_SERVICE,,}" == "y" ]]; then
  sudo systemctl enable coolleo-dig.service
fi
echo "Start service now? (y/N)"
read -r START_SERVICE
if [[ "${START_SERVICE,,}" == "y" ]]; then
  sudo systemctl start coolleo-dig.service
fi
echo "Done."
