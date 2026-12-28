# Receivers

| Receiver | For | How it is found |
|---|---|---|
| RTL-SDR dongle | aircraft | by its serial, if that has 1090 in it (`00001090`), or because it is the only one |
| RTL-SDR dongle | ships | by its serial, if that has 162 or AIS in it (`00000162`) |
| Aerobits Aero and similar, on a serial port | aircraft | by what it sends |
| dAISy | ships | by its USB name |
| Another AIS receiver, on a serial port | ships | by what it sends |
| The computer's Bluetooth and Wi-Fi | drones (Remote ID) | by itself |
| MT7921 USB Wi-Fi dongle, on Windows | drones (DJI, ExpressLRS, video) | by itself, after [its driver](windows.md#usb-drivers), if your version has the detector |

To set them up:

- **Raspberry Pi and Linux:** plug everything in, then run `install.sh`. Run it again after adding a receiver. On a re-run it asks before listening to a new serial port, as that restarts some other boards; with `--yes`, name the port (`--aircraft-serial` or `--ais`). A receiver you turned off with `off` stays off until you name it again.
- **Windows:** in the icon's **Settings**, press **Find receivers**, check what it filled in, and save.
- **Docker:** see [docker.md](docker.md#settings).

## RTL-SDR dongles

One dongle does one job: aircraft and ships are on different frequencies and need different antennas. The dongle's serial says which antenna is on it. To give a dongle its serial, plug in only that one, run `rtl_eeprom -s 00001090` (from the package `rtl-sdr`), and plug it in again. With two dongles that say nothing, `install.sh` asks which to use.

## Serial receivers for aircraft

To find out what a serial receiver is, the feeder only listens, and only on ports with the usual USB serial chips that no other program uses. An Aerobits still on its factory settings is then set to send raw messages at 921600 baud, and keeps that setting.

A serial receiver gives no exact times, so it takes no part in MLAT. With a dongle beside it, the dongle does.

## Ships (AIS)

Ships go to oceania.watch once the computer is linked. Only sentences whose checksum is right are sent.

**A dAISy, or any receiver that sends NMEA sentences (`!AIVDM`) over USB or a serial port.** It is read at 38400 baud, the dAISy's speed.

- **Raspberry Pi and Linux:** a dAISy is found and offered. For another receiver, give its port: `sudo bash install.sh --ais /dev/serial/by-id/usb-...` (list them with `ls -l /dev/serial/by-id/`). For another speed, change the number after `--baud` in `/etc/oceania-feeder/ais.env` and run `sudo systemctl restart oceania-feeder-ais`. `--ais off` stops it.
- **Windows:** in **Settings**, choose its COM port as the **Serial receiver** under **Ships (AIS)**. Choose **None** to stop.

**An RTL-SDR dongle with a 162 MHz antenna.** A dongle labelled for ships is found by itself. Otherwise choose it with `--ais-radio SERIAL`, or on Windows as the **RTL-SDR** under **Ships (AIS)**. For ships only, with no dongle for aircraft, choose **None for aircraft** on Windows. The dongle is decoded on your computer by AIS-catcher, which comes with the feeder, with its sharing to AIS-catcher's own website off.

**The AIS-catcher you already have (Linux).** The feeder doesn't touch it. Run `sudo bash install.sh --ais-catcher on` and add a UDP output to your AIS-catcher, to `127.0.0.1` port 30662 (in `config.cmd`: `-u 127.0.0.1 30662`).

## Drones

Drone and pilot positions are shown to everyone signed in to oceania.watch.

**Remote ID** (ASTM F3411) is what drones broadcast about themselves: their ID and position. The feeder hears it with the computer's own radios. It only listens: it never turns Bluetooth or Wi-Fi on or off, pairs, connects or changes a setting. Bluetooth reaches a few hundred metres outdoors at best.

- **Raspberry Pi and Linux:** Bluetooth, through the system's Bluetooth service (BlueZ). It is on where there is Bluetooth; `sudo bash install.sh --rid off` turns it off. Wi-Fi Remote ID would need a second Wi-Fi adapter in monitor mode, which the feeder doesn't set up.
- **Windows:** Bluetooth, and the Wi-Fi networks Windows finds by itself (the feeder never starts a scan). To turn it off, add `rid=off` to `%ProgramData%\Oceania Feeder\feeder.ini`.
- To see what it hears without sending anything: `oceania-feeder rid --print`.
