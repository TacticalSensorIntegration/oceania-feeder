# oceania-feeder

Sends what your receiver hears to [oceania.watch](https://my.oceania.watch):

- **Aircraft:** ADS-B, Mode S and MLAT
- **Ships:** AIS
- **Drones:** Remote ID and DJI DroneID

Runs on a Raspberry Pi 2 or newer, 64-bit Linux, Docker, or Windows 10 and 11. Needs an RTL-SDR dongle with a 1090 MHz antenna, or a receiver you already run, which it leaves alone.

## Install

Get the files from **Releases**.

| System | Steps | Guide |
|---|---|---|
| Windows | Install the dongle's driver, then run `FeederSetup.exe` | [windows.md](docs/windows.md) |
| Raspberry Pi OS, Debian 12+, Ubuntu 24.04+ | `sudo bash install.sh`, with the `.tar.gz` beside it | [linux.md](docs/linux.md) |
| Docker | Unpack the `.tar.gz`, then `docker compose up -d` in `docker/` | [docker.md](docs/docker.md) |

1. The feeder shows a link and a code. Open the link, sign in and approve the code.
2. Set your antenna's location on the website. MLAT needs it.

Ships, drones, serial receivers and second dongles: [receivers.md](docs/receivers.md).

## Use

**Windows:** the icon near the clock shows the state and opens the map, **Account** and **Settings**.

**Linux:**

```sh
sudo /opt/oceania-feeder/install.sh --status
sudo /opt/oceania-feeder/install.sh --link
sudo /opt/oceania-feeder/install.sh --uninstall
```

**Map:** `http://<address>:8504/` shows what this receiver hears. Its **Network map** shows the aircraft, ships and drones oceania.watch has within 100 nm. On Windows it opens from the icon, on that PC only.

**Upgrade:** install the new release over the old one. Settings and the link stay.

## Troubleshooting

| Message | Fix |
|---|---|
| no RTL-SDR dongle is plugged in | Try another USB port or a powered hub. On Windows, check [the driver](docs/windows.md#the-dongles-driver). |
| the RTL-SDR dongle is in use by ... | If that program is your receiver, turn on its Beast output on port 30005. Otherwise stop it. |
| no aircraft | Check the antenna: plugged in, 1090 MHz, with a view of the sky. |
| MLAT is waiting for a location | Set it on the website: your feeder, **Set location**. |

More for [Linux](docs/linux.md#if-something-is-wrong).

## Privacy

- Sent: the aircraft, ship and drone messages your receiver hears, encrypted, with a key made when you link.
- Your antenna's location is kept on the website, not on the computer.
- Drone and pilot positions are visible to everyone signed in to oceania.watch.
- The maps load background tiles from OpenStreetMap or the provider you pick.

## How it works

```
dongle -> readsb, or your receiver -> 127.0.0.1:30005 -+-> readsb -+-> oceania-feeder -> feed.oceania.watch
                                                       +-> MLAT ---+
```

`oceania-feeder` is one Rust program: it links, sends, does MLAT, reads serial receivers and Remote ID, and serves the map. Only it holds the key and talks to the server. [readsb](https://github.com/wiedehopf/readsb) and [AIS-catcher](https://github.com/jvde-github/AIS-catcher) are built from source.

| Folder | Contents |
|---|---|
| `feeder` | `oceania-feeder` and the Windows tray icon |
| `web` | map and setup pages |
| `linux` | `install.sh`, systemd units, readsb and AIS-catcher builds |
| `docker` | the container |
| `windows` | the installers |
| `sim` | simulated receivers and server for the tests |

## Build

Needs Docker and make.

```sh
make bundle         # Linux: dist/install.sh and the .tar.gz
make windows        # dist/windows/FeederSetup.exe and RtlSdrDriverSetup.exe
make test           # Linux installs in throwaway Debian and Ubuntu systems
make docker-test    # the same, then Docker
make windows-test   # the installers under Wine
make feeder-test    # the Rust tests, lints and licence check
```

`install.sh` holds the SHA-256 of its `.tar.gz` and refuses any other: publish the two together.

## Licence

[GPL-3.0](LICENSE). Bundled programs keep their own licences: [THIRD-PARTY.md](THIRD-PARTY.md).

No warranty. Not for navigation or safety.
