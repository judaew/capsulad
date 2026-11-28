---
revision: capsulad 1.0.1
---

# Observed but unused peripherals

This document describes peripherals and interfaces discovered while exploring
the device but not implemented in the project.

Confirmed parameters of the working subsystems are listed in
[`device-constants.md`](device-constants.md); software limitations are covered
in [`limitations.md`](limitations.md).

## 1. MCU at I2C `0x5a` / RFID board

`i2cdetect -y 2` shows address `0x5a`. The device has no sysfs node or device
tree entry and is accessible only through `/dev/i2c-2`. Register `0x00`
returns the ASCII string `MRC-01 RFIDB`:

```console
$ i2ctransfer -y 2 w1@0x5A 0x00 r16
0x00 0x0b 0x4d 0x52 0x43 0x2d 0x30 0x31 0x20 0x52 0x46 0x49 0x44 0x42 0x00 0x00
```

This identifies the board as an RFID board.

The stock voice-agent has telemetry fields `rfid`, `card_id` and a setting
`overwrite_nfc_card_id`, but the binary itself does not open `/dev/i2c*`, so
that functionality is no longer used.

**Decision:** RFID is not implemented in this project.

## 2. BH1730FVC (`0x29`)

The `bh1730fvc@29` node is present in the device tree, but there is no kernel
driver. The path
`/sys/bus/i2c/drivers/bh1730/.../in_illuminance_both_input` used by stock
`sysmon` does not exist on the speaker.

**Decision:** raw I2C support was not added because it would require a
separate driver. The supported BH1750 sensor (`0x23`) is read by `capsulad ledctl
light` (see [`cli.md`](cli.md) and
[`device-constants.md`](device-constants.md)).
