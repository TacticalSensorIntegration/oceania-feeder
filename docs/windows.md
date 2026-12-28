# Windows

For Windows 10 or 11 (64-bit) with an RTL-SDR dongle.

1. Plug in the dongle and install [its driver](#usb-drivers), once per PC.
2. Download `FeederSetup.exe` from the **Releases** page and run it. It adds the feeder as two Windows services, so it runs without anyone signed in, and an icon near the clock.
3. Open the icon's setup page, go to **Account** and link the PC: it shows a code to approve on the website.
4. On the website, set your antenna's location, which MLAT needs.

The installers are not signed yet, so Windows warns that the publisher is unknown. To upgrade, run the new `FeederSetup.exe`; your settings stay. To remove the feeder, use Windows' list of installed apps: it is called **Oceania Feeder**.

The feeder's first releases were called "ADSB Feeder". The installer doesn't take that one over: uninstall it first, then install this one and link the PC again.

Ships, drones and other receivers are set up in the icon's **Settings**: see [receivers.md](receivers.md).

## USB drivers

| Receiver | For | Driver |
|---|---|---|
| RTL-SDR dongle | aircraft, ships | WinUSB |
| MT7921 USB Wi-Fi dongle | drones, if your version has the detector | WinUSB: **it then no longer works for Wi-Fi**, so use a spare one |
| RTL8812 and other Wi-Fi dongles | not used | leave the driver as it is |

There are two ways to install it, once per PC for each kind of receiver.

**The quick way:** download `UsbDriverSetup.exe` from the **Releases** page and run it. It installs the driver for RTL-SDR dongles. If the PC has had an MT7921 plugged in, it offers that too and asks before changing it.

Expect Windows Defender to block it, possibly with the name `Bearfoos.A!ml`. The `!ml` means Defender's machine learning judged that the file looks suspicious, not that it matched a known virus. It looks that way because it is not signed yet, it is new and few people have downloaded it, and it installs a USB driver and adds a certificate so that Windows accepts the driver, which harmful programs do too.

**Don't turn Defender off and don't allow the file.** If it is blocked, leave it blocked and use Zadig. The feeder works the same either way.

**By hand, with Zadig,** a free, signed program:

For an RTL-SDR dongle:

1. Plug in the dongle. Download Zadig from [zadig.akeo.ie](https://zadig.akeo.ie) and run it. The publisher should be **Akeo Consulting**.
2. In the **Options** menu, tick **List All Devices**.
3. In the list, choose **Bulk-In, Interface (Interface 0)**. On some PCs it is called RTL2838UHIDIR, RTL2832U or Blog V4.
4. Check that **USB ID** says **0BDA 2838** (or 0BDA 2832). If not, it isn't the dongle: choose again. Zadig replaces the driver of whatever is chosen, so a wrong choice can stop your mouse or keyboard working.
5. Check that the box to the right of the green arrow says **WinUSB**, then click **Install Driver** or **Replace Driver** and wait for it to finish.

The feeder finds the dongle within a minute or so. If not, unplug it and plug it in again.

RTL-SDR Blog's [quick start guide](https://www.rtl-sdr.com/rtl-sdr-quick-start-guide/) has pictures and help with problems. You only need its Zadig steps, not SDR# or the other programs.

For an MT7921, the same, but choose the entry whose **USB ID** is **0E8D 7961** (or 3574 6211 for a COMFAST) and which is the **Wi-Fi** part. The dongle's Bluetooth part has the same ID: leave it alone.

### Setting a receiver back

Run `UsbDriverSetup.exe` again. It shows what each receiver uses now and offers its old driver back, also after Zadig. It asks before each change.

### The MT7921 in the feeder

- The feeder starts using it by itself. To stop that, untick **USB Wi-Fi dongle** in the icon's **Settings**.
- A program that shares the dongle, such as an SDR program, can't use it at the same time.

The **Antenna position** page, only for a PC that isn't linked, asks open-meteo.com for the ground height of the place you click.

## Where things are

| What | Where |
|---|---|
| the programs | `%ProgramFiles%\Oceania Feeder` |
| settings: `feeder.ini`, `position.ini` | `%ProgramData%\Oceania Feeder` |
| logs, one per part | `%ProgramData%\Oceania Feeder\logs` |
| the account link, closed to ordinary users | `%ProgramData%\Oceania Feeder\helper` |
| the services | **Oceania Feeder** (the receivers) and **Oceania Feeder Helper** (the link to oceania.watch, ships and drones) |

**Quit** in the icon's menu stops the feeder and lets go of the receivers; start **Oceania Feeder** from the Start menu to run it again. It also starts with Windows.

The icon's pages answer on this PC only (`http://127.0.0.1:8504/`). Uninstalling leaves the settings, the logs and the account link in place.
