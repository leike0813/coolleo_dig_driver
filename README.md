# Coolleo DIG Driver (Rust)

Lightweight headless driver for Coolleo DIG USB HID displays.

## Scope
- Verified: P50i DIG
- Potentially compatible: P60T DIG and other Coolleo DIG models using the same HID display

If you test other models, please share your results.

## Build
```
cargo build --release
```

## Install (systemd)
```
./install.sh
```

The installer will:
- Detect available `hidraw` devices and ask for confirmation
- Write `/etc/coolleo_dig_driver/config.toml`
- Install the binary to `/usr/local/bin`
- Install and reload the systemd unit
- Install a udev rule to allow hidraw access (MODE=0666)

## Run
Start the service:
```
sudo systemctl start coolleo-dig.service
```

Check status:
```
systemctl status coolleo-dig.service
```

View logs:
```
journalctl -u coolleo-dig.service -n 100 --no-pager
```

## Configuration
Config file:
```
/etc/coolleo_dig_driver/config.toml
```

Fields:
- `hidraw_path`: target HID device path (leave empty for auto-detect by VID/PID)
- `temp_unit`: `C` or `F`
- `bar_source`: `temperature` or `cpu`
- `interval_secs`: refresh interval in seconds
- `hid_vid`, `hid_pid`: VID/PID for auto-detection

Example:
```
hidraw_path = "/dev/hidraw1"
temp_unit = "C"
bar_source = "temperature"
interval_secs = 2
hid_vid = "0x1A2C"
hid_pid = "0x4D84"
```

## Protocol Notes (observed)
We discovered the following HID Feature Report mapping (Report ID 0x07, 63-byte payload):
- Byte 0..2: temperature digits (3 digits)
- Byte 4..6: power digits (3 digits)
- Byte 3:
  - High nibble: bar lights (0x00..0x90 => 1..10 lights)
  - Low nibble: temperature unit (0x00 => C, 0x01 => F)

Digits are encoded as direct values:
- `0x00..0x09` => display 0..9
- `0x0A` => blank

Other bytes are currently unknown.

## Contributing
We welcome contributions:
- Additional model testing
- Full mapping of remaining bytes
- Brightness control discovery
- Cleaner udev rules or installer improvements

Please include your device model and the exact bytes tested when reporting findings.
