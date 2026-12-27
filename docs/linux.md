# Raspberry Pi and Linux

For a Raspberry Pi 2 or newer (not the first Pi or the Pi Zero) or a 64-bit PC, with Raspberry Pi OS or Debian 12 or newer, or Ubuntu 24.04 or newer.

From the **Releases** page, download `install.sh` and `oceania-feeder-<version>-linux.tar.gz` into the same folder. On a Pi without a screen, copy each file's link and fetch it with `wget`. Then, in that folder:

```sh
sudo bash install.sh
```

It shows what it will do and asks before changing anything. At the end it shows a link and a code: open the link on any phone or computer, sign in or create an account, and approve the code. Then set your antenna's location on the website, which MLAT needs.

To upgrade, download the two files of the new release and run the same command. Your feeder and its settings stay.

## What it does to your computer

| What it finds | What it does |
|---|---|
| A working receiver (readsb, dump1090-fa or similar, with Beast output on port 30005) | Uses it as it is. Your receiver, its services and its settings are not changed. |
| A receiver program that is stopped or has no Beast output, or only a Flightradar24 or RadarBox feeder | Changes nothing, and tells you what to turn on. |
| No receiver program, and an RTL-SDR dongle | Sets up the receiver too (readsb), for this computer only. |
| A serial receiver for aircraft (Aerobits) | Feeds from it, by itself or beside a dongle. |
| AIS-catcher installed already | Leaves it, its dongle and its settings alone, and offers to feed the ships it receives. |
| No receiver program and no dongle | Changes nothing, and tells you what to plug in. |

It installs no packages and runs as its own user without privileges. If an install or upgrade fails, it puts things back as they were.

| It adds | In |
|---|---|
| its programs | `/opt/oceania-feeder` |
| its settings | `/etc/oceania-feeder` |
| its state | `/var/lib/oceania-feeder` |
| its services | `/etc/systemd/system/oceania-feeder-*.service` |
| one rule that lets it use the dongle, if it uses one itself | `/etc/udev/rules.d/90-oceania-feeder-rtlsdr.rules` |

From your network it accepts only the local map on port 8504 and, if you set up an ANTSDR, that device's address on port 52002.

Only one program can use a dongle. If you later install another receiver program for the same dongle, uninstall this feeder first.

## Options

Options go after `install.sh`. Run it again with an option to change a setting.

```sh
sudo bash install.sh --device 00001090
```

| Option | For |
|---|---|
| `--device SERIAL` | choosing the dongle, if there is more than one |
| `--source HOST:PORT` | a receiver on another computer or port |
| `--aircraft-serial DEVICE` or `off` | aircraft from a serial receiver |
| `--ais DEVICE` or `off` | ships from a serial AIS receiver |
| `--ais-radio SERIAL` or `off` | ships from a second RTL-SDR dongle |
| `--ais-catcher on` or `off` | ships from the AIS-catcher you already have |
| `--antsdr IP[:PORT]` or `off` | drones from an ANTSDR E200 |
| `--rid on` or `off` | Remote ID from this computer's Bluetooth (on by default where there is Bluetooth) |
| `--server HOST[:PORT]` | another feed server |
| `--bundle FILE` | the `.tar.gz`, if it is not next to `install.sh` |
| `--yes`, `-y` | not being asked |
| `--no-link` | linking later, with `--link` |

What each receiver needs is in [receivers.md](receivers.md).

**Gain** is set automatically. To set it yourself, add for example `--gain 40` to `RECEIVER_ARGS` in `/etc/oceania-feeder/receiver.env` and run `sudo systemctl restart oceania-feeder-receiver`.

**The local map** is on port 8504. For another port, add `map_port = 8080` to `/etc/oceania-feeder/feeder.toml`; `map_port = 0` turns it off. It changes within a few seconds.

## If something is wrong

Start with `sudo /opt/oceania-feeder/install.sh --status`. `lsusb` should list the dongle as a Realtek RTL2832 or RTL2838.

For a service's own messages:

```sh
sudo journalctl -u oceania-feeder-receiver -n 50
```

| Service | Does |
|---|---|
| `oceania-feeder-helper` | carries everything to oceania.watch, and serves the local map |
| `oceania-feeder-receiver` | the dongle's receiver, only if this feeder set it up |
| `oceania-feeder-readsb` | sends the receiver's aircraft messages to `oceania-feeder-helper` |
| `oceania-feeder-mlat` | MLAT |
| `oceania-feeder-aircraft-serial` | a serial aircraft receiver |
| `oceania-feeder-ais`, `oceania-feeder-ais-radio` | ships, and the dongle that receives them |
| `oceania-feeder-drones` | an ANTSDR |
| `oceania-feeder-rid` | Remote ID, where there is Bluetooth |
