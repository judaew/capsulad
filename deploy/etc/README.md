---
revision: capsulad 1.0.1
---

# Device configuration

These files are the speaker's working configuration. They were originally
written by hand on the device in `/data/overlay/upper/etc/`. Since 2026-11-23
they are part of the project and are copied to `/etc/` by the installer.

- `init.d/S97capsulad.sh` - our service. Removed on uninstall.
- `init.d/S97voice-agent.sh` - boot hook / shadow that keeps the vendor
  voice-agent disabled. On uninstall it is rewritten to `exit 0`, but not
  removed.
- The remaining `init.d/*` files and `dnsmasq.conf` are stubs that disable
  vendor services (telemetry, obex, btctl, sysmon, etc.), NTP settings, and
  de-VK DNS. They are not removed on uninstall: otherwise those services
  would come back after a reboot.
- `pulse/system.pa` is the only PulseAudio config we replace. Other stock
  configs (`device.pa`, `daemon.conf`, `client.conf`) stay in rootfs and are
  not part of the package. `system.pa` is simply removed on uninstall; rootfs
  restores the stock file after a reboot.

`usr/bin/adbd` is not included here and must never be copied or removed.
See `files.manifest` and [`deployment.md`](../../docs/deployment.md) for details.
