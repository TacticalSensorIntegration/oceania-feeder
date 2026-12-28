# Third-party software

[`oceania-mlat`](mlat), the MLAT client, is under the GNU General Public License, version 3 or later. It is a rewrite of parts of [mlat-client](https://github.com/wiedehopf/mlat-client) (GPL-3.0 or later, copyright 2015 Oliver Jowett and others).

The downloads also contain the programs below, each under its own licence, with the full licence texts in the `licenses` folder. The links are to the exact versions used. Our patches to them and the scripts that build them are in [third-party](third-party).

## Raspberry Pi and Linux

| Program | Licence | Source |
|---|---|---|
| readsb | GPL-3.0 | https://github.com/wiedehopf/readsb/tree/5a43f40744ebbaf7f79f7ce9878f614a45609270 |
| AIS-catcher | GPL-3.0 | https://github.com/jvde-github/AIS-catcher/tree/a3cb3bf8f30b462dff58c9b874dd9d932b45406a |
| librtlsdr | GPL-2.0 or later | https://github.com/osmocom/rtl-sdr/tree/797f8143266d983c56d8f35d2d442527529dd8a5 |
| libusb | LGPL-2.1 or later | https://github.com/libusb/libusb/tree/v1.0.30 |
| zlib | zlib | https://github.com/madler/zlib/tree/v1.4 |
| zstd | BSD-3-Clause (or GPL-2.0) | https://github.com/facebook/zstd/tree/v1.6.0 |
| tar1090 (the aircraft map), with OpenLayers, jQuery and others | GPL-2.0 or later; BSD-2-Clause, MIT | https://github.com/wiedehopf/tar1090/tree/9e1b6a48dcb7c4104f3f967f808df45e8f53d44c |
| The aircraft list for the map | see Windows, below | |
| Rust libraries in oceania-feeder | listed one by one in the download | https://crates.io |

## Android

| Program | Licence | Source |
|---|---|---|
| readsb, AIS-catcher, librtlsdr, libusb, zlib, zstd | as for Linux, above; librtlsdr is changed by `third-party/linux/rtlsdr-android.patch` | as above |
| usb-serial-for-android 3.10.0 | MIT | https://github.com/mik3y/usb-serial-for-android |
| Libraries in the closed drone detector | listed one by one in the app, under **Licences** | |

## Windows

| Program | Licence | Source |
|---|---|---|
| readsb (Windows version) | GPL-3.0 | https://github.com/M1NGS/readsb/tree/933e075c053b0be997d4c89eac83580a140d9088, with `third-party/windows/readsb-win-connect.patch` |
| AIS-catcher | GPL-3.0 | https://github.com/jvde-github/AIS-catcher/tree/a3cb3bf8f30b462dff58c9b874dd9d932b45406a |
| librtlsdr (RTL-SDR Blog version) | GPL-2.0 or later | https://github.com/rtlsdrblog/rtl-sdr-blog/tree/67d4a4ed54e964be128a69c05bf95625a16c52d2 |
| libusb, zlib, zstd | as above | as above |
| tar1090 (the aircraft map) | GPL-2.0 or later | https://github.com/wiedehopf/tar1090/tree/9e1b6a48dcb7c4104f3f967f808df45e8f53d44c |
| OpenLayers, jQuery and others in tar1090 | BSD-2-Clause, MIT | named in the files of tar1090's `html/libs` |
| Australian aircraft register | CC BY 4.0, © Civil Aviation Safety Authority | https://www.casa.gov.au/aircraft/aircraft-registration/aircraft-register |
| Mictronics aircraft database (military aircraft, types) | ODC-By 1.0 | https://github.com/Mictronics/aircraft-database |
| OurAirports (airport positions) | public domain | https://ourairports.com/data/ |
| libwdi and its wdi-simple (the driver installer) | LGPL-3.0, GPL-3.0 | https://github.com/pbatard/libwdi/tree/v1.5.1 |
| Rust libraries in oceania-feeder | listed one by one in the download | https://crates.io |

The aircraft list is made from the three sources above and changed: see `aircraft-data.txt` in the `licenses` folder of the download.

Map images come from OpenStreetMap (© OpenStreetMap contributors) and, where chosen, other providers named on the map.
