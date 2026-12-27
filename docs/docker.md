# Docker

For a 64-bit PC or a Raspberry Pi 2 or newer that runs Linux with Docker and its `compose` plugin. Docker Desktop on Windows or a Mac can't reach the dongle: on Windows, use [the installer](windows.md). Use either Docker or `install.sh` on a computer, not both.

Download `oceania-feeder-<version>-linux.tar.gz` from the **Releases** page. Then, in its folder:

```sh
tar -xzf oceania-feeder-*-linux.tar.gz
cd oceania-feeder-*/docker
docker compose up -d
docker compose logs -f
```

The log shows a link and a code: open the link, sign in and approve the code. Then set your antenna's location on the website. Ctrl+C leaves the log; the feeder keeps running, also after the computer restarts.

```sh
docker compose exec feeder oceania-feeder status    # whether it is connected
docker compose down                                 # stop it; add -v to forget the link too
```

To link it again with a new sign-in, keeping the feeder it is:

```sh
docker compose exec feeder oceania-feeder link --replace
docker compose restart
```

## Settings

At its first start the feeder uses a receiver that answers on this computer's port 30005, or else the RTL-SDR dongle, and keeps to that choice. If your receiver runs in Docker too (ultrafeeder, for example), publish its port as `127.0.0.1:30005:30005`.

To choose yourself, make a file named `.env` next to `compose.yaml` and run `docker compose up -d` again:

| Setting | For |
|---|---|
| `SOURCE=HOST:PORT` | a receiver on another computer or port |
| `SOURCE=dongle` | the USB dongle |
| `DEVICE=00001090` | the dongle's serial, if there is more than one |
| `GAIN=40` | the dongle's gain; automatic without it |
| `AIRCRAFT_SERIAL=/dev/serial/by-id/usb-...` | aircraft from a serial receiver, such as an Aerobits |
| `AIS_SERIAL=/dev/serial/by-id/usb-...` | ships from a serial AIS receiver, such as a dAISy |
| `AIS_DEVICE=00000162` or `off` | ships from the RTL-SDR dongle with this serial |
| `AIS_CATCHER=on` | ships from an AIS-catcher of your own that sends to `127.0.0.1` port 30662 (UDP) |
| `ANTSDR=192.168.1.10` or `192.168.1.10:52010` | drones from an ANTSDR E200 at this address, which sends to this computer's port 52002 or the one given |
| `RID=on` | drones' Remote ID from this computer's Bluetooth |
| `MAP_PORT=8080` | the local map on another port than 8504; `0` turns it off |
| `SERVER=HOST` | another feed server |

A dongle labelled by its serial is found by itself (see [receivers.md](receivers.md)); a serial receiver has to be named here. If a program outside Docker uses the dongle labelled for ships, set `AIS_DEVICE=off`.

Remote ID uses the computer's Bluetooth service (BlueZ) and is off unless you set `RID=on`. On Ubuntu, Docker's AppArmor profile may keep the container from that service: if the log says Remote ID keeps stopping, add `security_opt: ["apparmor=unconfined"]` to the service in `compose.yaml`, or use `install.sh`. This part has not been tried on as many computers as the rest.

## Upgrading

Unpack the new release, copy your `.env` into its `docker` folder if you made one, and run `docker compose up -d` there. The feeder stays linked.

For Debian's security updates in between, run `docker compose build --pull` and then `docker compose up -d`.
