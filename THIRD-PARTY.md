# Third-party software

The scripts, installers and oceania-feeder in this repository are under the GNU General Public License, version 3 ([LICENSE](LICENSE)). The MLAT part of oceania-feeder follows [mlat-client](https://github.com/wiedehopf/mlat-client) (GPL-3.0 or later, by Oliver Jowett and others).

The downloads also contain the programs below, each under its own licence. The full licence texts and the exact versions are in the `licenses` folder of each download. Everything is built by the scripts in this repository from the sources named here, at the versions pinned in the Dockerfiles and in `windows/build.sh`.

## Raspberry Pi and Linux

| Program | Licence | Source |
|---|---|---|
| readsb | GPL-3.0 | https://github.com/wiedehopf/readsb |
| AIS-catcher | GPL-3.0 | https://github.com/jvde-github/AIS-catcher |
| librtlsdr | GPL-2.0 or later | https://github.com/osmocom/rtl-sdr |
| libusb | LGPL-2.1 or later | https://github.com/libusb/libusb |
| zlib | zlib | https://github.com/madler/zlib |
| zstd | BSD-3-Clause (or GPL-2.0) | https://github.com/facebook/zstd |
| tar1090 (the local map), with OpenLayers, jQuery and others | GPL-2.0 or later; BSD-2-Clause, MIT | https://github.com/wiedehopf/tar1090 |
| The aircraft list for the map | see Windows, below | |
| Rust libraries in oceania-feeder | listed one by one in the download | https://crates.io |

## Windows

| Program | Licence | Source |
|---|---|---|
| readsb (Windows version) | GPL-3.0 | https://github.com/M1NGS/readsb (win-port branch), with `windows/readsb-win-connect.patch` |
| AIS-catcher | GPL-3.0 | https://github.com/jvde-github/AIS-catcher |
| librtlsdr (RTL-SDR Blog version) | GPL-2.0 or later | https://github.com/rtlsdrblog/rtl-sdr-blog |
| libusb, zlib, zstd | as above | as above |
| tar1090 (the local map) | GPL-2.0 or later | https://github.com/wiedehopf/tar1090 |
| OpenLayers, jQuery and others in tar1090 | BSD-2-Clause, MIT | named in the files of tar1090's `html/libs` |
| Australian aircraft register | CC BY 4.0, © Civil Aviation Safety Authority | https://www.casa.gov.au/aircraft/aircraft-registration/aircraft-register |
| Mictronics aircraft database (military aircraft, types) | ODC-By 1.0 | https://github.com/Mictronics/aircraft-database |
| OurAirports (airport positions) | public domain | https://ourairports.com/data/ |
| libwdi and its wdi-simple (the driver installer) | LGPL-3.0, GPL-3.0 | https://github.com/pbatard/libwdi |
| Rust libraries in oceania-feeder | listed one by one in the download | https://crates.io |

The aircraft list in `windows/aircraft` is made from the three sources above and changed: see [LICENSE-DATA.txt](windows/aircraft/LICENSE-DATA.txt).

Map images come from OpenStreetMap (© OpenStreetMap contributors) and, where chosen, other providers named on the map.

## Not in the downloads

| Program | Licence | Source |
|---|---|---|
| DJI DroneID firmware for the ANTSDR E200, which you put on the ANTSDR yourself | none stated | https://github.com/alphafox02/antsdr_dji_droneid |
