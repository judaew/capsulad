---
revision: capsulad 1.0.0
---

# Capsulad

Capsulad is a local control daemon for Capsula v14. It replaces the stock
`voice-agent` control plane without changing rootfs: all files are written to
the overlay `upper` after `pivot_root`. A single process handles Bluetooth
A2DP AAC audio, gestures, LED feedback, volume, and the voice assistant.

> This project is developed with AI assistance. Design decisions, code changes,
> and releases are reviewed and accepted by a human maintainer.

## Documentation

- [Architecture](docs/architecture.md)
- [CLI reference](docs/cli.md)
- [Bluetooth](docs/bluetooth.md)
- [Gesture control](docs/gestures.md)
- [Voice assistant](docs/assistant.md)
- [Device constants](docs/device-constants.md)
- [Hardware unknowns](docs/hardware-unknowns.md)
- [Deployment](docs/deployment.md)
- [Testing](docs/testing.md)
- [Limitations and technical debt](docs/limitations.md)
