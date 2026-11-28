# Changelog

## 1.1.0 - Unreleased

### Breaking changes

- Config file keys now use lowercase names without the `CAPSULA_` prefix (for example, `tap_ms`, `led_dry`). Environment overrides remain uppercase `CAPSULA_*` and are limited to `CAPSULA_CONFIG_FILE`, `CAPSULA_LOG`, `CAPSULA_GAMMA`, `CAPSULA_BT_AUTO_POWER`, and `CAPSULA_LED_DRY`.
