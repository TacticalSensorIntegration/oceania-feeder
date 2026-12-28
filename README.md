# oceania-feeder

Sends what your receiver hears to [oceania.watch](https://my.oceania.watch):

- **Aircraft:** ADS-B, Mode S and MLAT
- **Ships:** AIS
- **Drones:** Remote ID; on Windows and Android also DJI DroneID, ExpressLRS links and video, with a USB Wi-Fi dongle

Runs on a Raspberry Pi 2 or newer, 64-bit Linux, Docker, Windows 10 and 11, or an Android phone (Android 8 or newer). Needs an RTL-SDR dongle with a 1090 MHz antenna, or a receiver you already run, which it leaves alone.

## Install

Get the files from **Releases**.

| System | Steps | Guide |
|---|---|---|
| Windows | Install the USB driver, then run `FeederSetup.exe` | [windows.md](docs/windows.md) |
| Raspberry Pi OS, Debian 12+, Ubuntu 24.04+ | `sudo bash install.sh`, with the `.tar.gz` beside it | [linux.md](docs/linux.md) |
| Android | Open the `.apk` on the phone and allow the install | [android.md](docs/android.md) |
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

**Map:** `http://<address>:8504/` shows the aircraft, ships and drones this computer hears, and under **Network** those oceania.watch has around you, each within the distance you choose. **My feeders** shows what all feeders of your account hear. A drone heard without a position is a 5 km circle. On Windows it opens from the icon, on that PC only.

**Upgrade:** install the new release over the old one. Settings and the link stay.

## Troubleshooting

| Message | Fix |
|---|---|
| no RTL-SDR dongle is plugged in | Try another USB port or a powered hub. On Windows, check [the driver](docs/windows.md#usb-drivers). |
| the RTL-SDR dongle is in use by ... | If that program is your receiver, turn on its Beast output on port 30005. Otherwise stop it. |
| no aircraft | Check the antenna: plugged in, 1090 MHz, with a view of the sky. |
| MLAT is waiting for a location | Set it on the website: your feeder, **Set location**. |

More for [Linux](docs/linux.md#if-something-is-wrong).

## Privacy

- Sent: the aircraft, ship and drone messages your receiver hears, encrypted, with a key made when you link.
- Your antenna's location is kept on the website, not on the computer. A phone sends the 5 km area it is in with what it hears, never its position.
- Drone and pilot positions are visible to everyone signed in to oceania.watch.
- The maps load background tiles from OpenStreetMap or the provider you pick.

## How it works

```
dongle -> readsb, or your receiver -> 127.0.0.1:30005 -+-> readsb -+-> oceania-feeder -> feed.oceania.watch
                                                       +-> oceania-mlat
```

`oceania-feeder` links, sends, reads serial receivers and Remote ID, and serves the map. Only it holds the key and talks to the server. [`oceania-mlat`](mlat) does MLAT through it. [readsb](https://github.com/wiedehopf/readsb) and [AIS-catcher](https://github.com/jvde-github/AIS-catcher) read the dongles.

## Licence

- **The downloads, from 0.2.0-alpha on:** closed, free to use with oceania.watch: [TERMS.txt](TERMS.txt). The open-source programs in them keep their own licences: [THIRD-PARTY.md](THIRD-PARTY.md).
- **oceania-mlat**, the MLAT client in them: [GPL-3.0](mlat/LICENSE), source in [mlat](mlat).
- **Our patches to other programs, and the scripts that build them:** [third-party](third-party).
- **The rest of the code here** is that of version 0.1.0-alpha, under [GPL-3.0](LICENSE). It is no longer updated.

No warranty. Not for navigation or safety.
