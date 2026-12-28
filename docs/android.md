# Android

For a phone with Android 8 or newer and a 64-bit ARM processor (nearly every phone).

1. From the **Releases** page, open `OceaniaFeeder-<version>.apk` on the phone. Android asks once whether your browser may install apps.
2. Open the app and tap **Link this phone**. Sign in on the page it opens and approve the code.
3. Tap **Start feeding** and allow what Android asks for. Feeding goes on with the screen off.

To upgrade, open the new `.apk`. The phone stays linked; tap **Start feeding** again.

## What it hears

| With | It hears |
|---|---|
| nothing plugged in | drones' Remote ID, by Bluetooth and Wi-Fi |
| an RTL-SDR dongle | aircraft, or ships: choose in **Settings**. A second dongle does the other |
| an Aerobits, on USB | aircraft |
| a dAISy, on USB | ships |
| an MT7921 USB Wi-Fi dongle | DJI DroneID, ExpressLRS links and video |

A dongle needs a USB-C (OTG) adapter, and may need a powered hub. Android asks before the app may use it.

## Location

A phone moves, so no location is set on the website and it takes no part in MLAT. With what it hears it sends the 5 km area it is in, never its position. If Android gives no location, the area is left out.

**Precise** location works best. With **Approximate**, Android gives a position only every 10 minutes or so, which can be wrong while you travel, and gives no Remote ID from the phone's own Bluetooth and Wi-Fi.

## Map

**This phone** shows what the phone hears, **My feeders** what all feeders of your account hear, and **Network** what oceania.watch has around you, each within the distance you choose.
