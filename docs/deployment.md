---
revision: capsulad 1.0.1
---

# Deployment

## 1. Filesystem model

The device boots into rootfs, then `S23overlayfs.sh` mounts the overlay:

```text
lowerdir=/   upperdir=/data/overlay/upper   workdir=/data/overlay/work
```

After `pivot_root`, normal writes to `/usr/bin` and `/etc` land in
`/data/overlay/upper`. Rootfs and `/rom` are unchanged. No backups are needed:
removal only requires deleting our files from upper, and the stock config is
restored from lower after a reboot.

`rcS` expands the `S??*` glob **before** `pivot_root`, so the upper-only
`S97capsulad.sh` does not enter the startup list on its own. A shadow of the
existing lower-layer `S97voice-agent.sh` is used instead: that path is already
in the `rcS` list, and after pivot it starts our service with a 5 s delay
(after D-Bus, PulseAudio, and bluetoothd).

## 2. Source of truth: `deploy/files.manifest`

| Group               | Contents                                                                                                                                                           | Uninstall behaviour                         |
|---------------------|-----------------------------------------------------------------------------------------------------------------------------------------------------------------|---------------------------------------------|
| `BINARIES`          | `capsulad`, `ledctl`, `animctl`, `touchctl`, `capplay`, `capbt`                                                                                                     | removed from `/usr/bin`                     |
| `INITD_REMOVABLE`   | `S97capsulad.sh`                                                                                                                                                    | removed                                     |
| `INITD_PERSISTENT`  | `.usb_config`, `S49ntp`, `S61obex`, `S95telemetry.sh`, `S96stereoctl.sh`, `S97okcall.sh`, `S97voice-agent.sh`, `S98selfcheck.sh`, `S99btctl.sh`, `S99sysmon.sh`     | kept                                        |
| `CONFIG_REMOVABLE`  | `etc/pulse/system.pa`                                                                                                                                               | removed; rootfs restores the stock file     |
| `CONFIG_PERSISTENT` | `etc/dnsmasq.conf`                                                                                                                                                  | kept                                        |
| `EXAMPLE_CONFIG`    | `capsulad-example.conf`                                                                                                                                             | copied to `/data/capsula/config`, not the active config |
| `DATA_DIRS`         | `/data/capsula/{music,config,state}`                                                                                                                                | created but otherwise untouched             |

**Forbidden:** copying, pushing, or deleting
`/data/overlay/upper/usr/bin/adbd` or any path containing `adbd`.
`guard_name` and `guard_rel` in the installer and uninstaller, plus the final
staging scan in `push-adb.sh`, enforce this.

## 3. Init scripts

| Script                                                                                         | Status                                                                                                                 |
|------------------------------------------------------------------------------------------------|-------------------------------------------------------------------------------------------------------------------------|
| `S97capsulad.sh`                                                                               | working service: starts the daemon in the background with no extra flags, pidfile, `/tmp/capsulad.log`, SIGTERM -> SIGKILL, `status` |
| `S97voice-agent.sh`                                                                            | boot hook / shadow of the vendor service; `sleep 5`, then starts our service                                             |
| `S49ntp`                                                                                       | working: starts `ntpd` with the configured peers                                                                        |
| `S98selfcheck.sh`                                                                              | working: marks the current boot slot as bootable                                                                        |
| `S61obex`, `S95telemetry.sh`, `S96stereoctl.sh`, `S97okcall.sh`, `S99btctl.sh`, `S99sysmon.sh` | `exit 0` stubs that keep vendor services disabled                                                                       |
| `.usb_config`                                                                                  | not a script but the data file `usb_adb_en` (mode 0644)                                                                  |

`S97capsulad.sh status` returns `0` when the daemon is running (by pidfile or
`pgrep`) and `3` when it is stopped. Arguments other than
`start|stop|restart|status` return code `1`.

After uninstall, `S97voice-agent.sh` is rewritten to `exit 0` so the vendor
voice-agent does not start; the 5 s delay goes away with it.

## 4. Building and installing

The build runs on an x86_64 host (plain `cargo build` and tests also work) or
in a Nix dev-shell. Target: AArch64 with glibc 2.33. `rust-toolchain.toml` pins
Rust 1.100.0 with `rustfmt`, `clippy`, and the `aarch64-unknown-linux-gnu` target,
so rustup selects the same toolchain on every host.

```sh
nix develop # optional
just release   # cargo-zigbuild build --release --target aarch64-unknown-linux-gnu.2.33
just package   # dist/capsulad-<version>-aarch64-release.tar.gz
# cargo-zigbuild 0.24 places binaries without a glibc suffix:
just push      # ./deploy/push-adb.sh target/aarch64-unknown-linux-gnu/release
```

`just deploy` combines the release build, packaging, and push.

`push-adb.sh` creates staging in `/tmp/capsula-install`, first clears the
directory on the device (otherwise `adb push DIR EXISTING_DIR` creates a
nested `capsula-install/capsula-install` and the installer picks up stale
binaries), pushes staging, and calls `install.sh`.

`install.sh` performs:

1. Preflight: presence of the six binaries, ELF architecture check via
   `readelf` (if available), presence of configs and init files;
2. Stops the old daemon;
3. Creates `/data/capsula/{music,config,state}` and writes `40` to
   `sys_volume` **only if the file does not exist**;
4. Copies binaries to `/usr/bin`, init scripts and configs from staging, plus
   `capsulad-example.conf` with all defaults to `/data/capsula/config`;
5. Restarts PulseAudio through `S50pulseaudio`;
6. Runs a hard `capsulad --check` (failure stops installation) and starts the
   service.

The active `/data/capsula/config/capsulad.conf` is neither created nor
overwritten by the installer: the operator prepares it, for example from the
example file. If it is missing, the daemon runs with defaults.

### Archives

Archives are built in `dist/` (a gitignored directory).

- `./deploy/package.sh src` -> `dist/capsulad-<version>.tar.gz`.
  Contains `Cargo.toml`, `Cargo.lock`, `src`, `tests`, `deploy`, `docs`,
  `README.md`, `LICENSE`; `target`, `dist`, `.git`,
  `.direnv`, and local stock assets (`tests/fixtures/device-data/`) are
  excluded.
- `./deploy/package.sh release [release-dir]` ->
  `dist/capsulad-<version>-aarch64-release.tar.gz`. Contains **everything in
  `deploy/`**, plus inside it only the binaries from `BINARIES` under
  `aarch64-unknown-linux-gnu/release/`. Other files from the release directory
  (`build`, `deps`, `incremental`, `.fingerprint`, `.so`, etc.) are not
  included. The release directory path can be passed as an argument.

Both archives first regenerate `deploy/etc/capsulad-example.conf` through
`./deploy/generate-example-config.sh`: the file is printed by `capsulad
--dump-config` itself with a neutralized environment and an empty config, so
it cannot go stale relative to the defaults in code. `deploy/push-adb.sh` does
the same before running from a directory; if given an archive, it takes the
config and binaries from the archive.

`./deploy/push-adb.sh [release-dir-or-archive]` works with both archives and
with a release directory. An archive supplies both the binaries and the
`deploy/` files, so it is self-contained.

### Wake word models

Wake word model files are not included in archives and are not downloaded by
deploy scripts. Run `./deploy/prepare-marusia-wakeword.sh` to pull the factory
model from your own speaker and convert it into `kws.onnx` and `kws_state.npz`
using the vendored `deploy/wakeword/` scripts, then push them to
`/data/capsula/wakeword`. See [`assistant.md`](assistant.md) for setup and
license notes.

The six stock files needed by tests live in `tests/fixtures/device-data/`;
this directory is not stored in the repo and does not enter the source
archive. The synthetic `generated.*` and `als*/` files are always stored in
the repo. Stock assets can be refreshed from a connected speaker:
`./deploy/pull-fixtures.sh [adb-serial]`. Redistribution of the fixtures is
discussed in [`limitations.md`](limitations.md).

## 5. Verification

```sh
adb shell /etc/init.d/S97capsulad.sh status
adb shell capsulad --check
adb shell capsulad --dump-config | grep -E 'VOLUME|PAIRING'
adb shell 'pactl list short modules | grep -E "loopback|bluetooth|bluez5" || true'
adb shell tail -n 200 /tmp/capsulad.log
```

Expected: no `module-loopback`, `module-bluetooth-discover`, or
`module-bluez5-*` in PulseAudio. After a phone connects, the log should show
`A2DP AAC endpoint registered`, `A2DP AAC SetConfiguration`, `A2DP transport
acquired`, and `A2DP AAC PulseAudio stream opened`.

`capsulad --check` prints `check: OK` and returns `0` when LEDs, input devices,
and required assets are available. Missing assistant keys are printed
informationally but do not change the code. Unavailable LEDs, input, or assets
give code `1`; a config error gives code `2`. The installer stops on any
non-zero code. See [`cli.md`](cli.md) and [`limitations.md`](limitations.md).

## 6. Rollback

```sh
adb shell sh /tmp/capsula-install/uninstall.sh
adb reboot # the stock system.pa comes back from rootfs
```

The uninstaller stops the daemon, removes the binaries, `S97capsulad.sh`, and
`system.pa`, and rewrites `S97voice-agent.sh` to a no-op. The init stubs,
`dnsmasq.conf`, and `/data/capsula` are left alone.

## 7. Device configuration specifics

- `system.pa` loads `module-native-protocol-unix auth-anonymous=1
  auth-cookie-enabled=0` and includes the external `/etc/pulse/device.pa` from
  rootfs.
- `dnsmasq.conf` points DNS at public servers and blocks `vc.go.mail.ru`; the
  file is not removed on uninstall.
- `.usb_config` keeps `usb_adb_en`; the `adbd` binary itself is neither copied
  nor changed.
- The current installer is not atomic and does not verify checksums; its
  shortcomings and possible improvements are listed in
  [`limitations.md`](limitations.md).
