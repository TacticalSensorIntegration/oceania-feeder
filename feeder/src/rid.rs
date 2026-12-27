//! `oceania-feeder rid`: Remote ID from this computer's own Bluetooth and, on Windows, Wi-Fi. Drones'
//! Bluetooth adverts (ASTM F3411 / ASD-STAN, service data 0xFFFA) and Wi-Fi beacons become
//! detections posted to `/feed/rid` like the ANTSDR's (see [`crate::drones`]); the server decodes
//! them.
//!
//! Listen-only: it never powers an adapter on or off, pairs, connects or changes a setting. On
//! Linux it asks BlueZ (the system's Bluetooth service, shared with every other program) for Low
//! Energy discovery; BlueZ ends that discovery when this program exits.

use serde_json::{Value, json};

/// The Remote ID service's 16-bit UUID (ASTM F3411), as BlueZ spells it.
pub const RID_UUID: &str = "0000fffa-0000-1000-8000-00805f9b34fb";
/// The Open Drone ID application code, the first byte of the service data.
const APP_CODE: u8 = 0x0D;

/// The detection for one advert's service data (the bytes after the UUID: the application code,
/// a counter, then a 25-byte message or a message pack), or `None` if it isn't Remote ID.
pub fn detection(mac: &str, rssi: Option<i16>, data: &[u8]) -> Option<Value> {
    if data.len() < 2 + 25 || data[0] != APP_CODE {
        return None;
    }
    let odid = &data[2..];
    // A pack (0xF?) needs more room than a legacy advert has: Bluetooth 5 extended advertising.
    let via = if odid[0] >> 4 == 0xF {
        "bt_long"
    } else {
        "bt_legacy"
    };
    Some(found(via, mac, rssi, odid))
}

fn found(via: &str, mac: &str, rssi: Option<i16>, odid: &[u8]) -> Value {
    let mut v = json!({"via": via, "mac": mac, "odid": hex(odid)});
    if let Some(r) = rssi {
        v["rssi"] = json!(r);
    }
    v
}

/// The ASTM F3411 vendor-specific element's OUI and type, in Wi-Fi beacons.
const WIFI_OUI: [u8; 3] = [0xFA, 0x0B, 0xBC];
const WIFI_OUI_TYPE: u8 = 0x0D;

/// The detection in a Wi-Fi beacon's information elements (as the network list gives them), or
/// `None` if the beacon carries no Remote ID. `bssid` is the sender's address.
pub fn wifi_beacon(bssid: &str, rssi: Option<i16>, ies: &[u8]) -> Option<Value> {
    let mut rest = ies;
    while let [id, len, tail @ ..] = rest {
        let len = usize::from(*len);
        let body = tail.get(..len)?;
        rest = &tail[len..];
        // vendor-specific: OUI, OUI type, counter, then a message pack
        if *id == 0xDD
            && body.len() >= 5 + 3 + 25
            && body[..3] == WIFI_OUI
            && body[3] == WIFI_OUI_TYPE
            && body[5] >> 4 == 0xF
        {
            return Some(found("wifi_beacon", bssid, rssi, &body[5..]));
        }
    }
    None
}

/// A MAC address as the server takes it, from its six bytes.
pub fn mac(b: [u8; 6]) -> String {
    b.iter()
        .map(|x| format!("{x:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// The address in a BlueZ device path (`/org/bluez/hci0/dev_AA_BB_CC_DD_EE_FF`).
pub fn mac_of_path(path: &str) -> Option<String> {
    let d = path.rsplit('/').next()?.strip_prefix("dev_")?;
    (d.len() == 17
        && d.split('_')
            .all(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_hexdigit())))
    .then(|| d.replace('_', ":"))
}

#[cfg(target_os = "linux")]
pub mod bluez {
    //! BlueZ over the system D-Bus.
    use std::{collections::HashMap, time::Duration};

    use futures_util::StreamExt;
    use zbus::{
        Connection, MatchRule, MessageStream,
        zvariant::{OwnedObjectPath, OwnedValue, Value},
    };

    use super::{RID_UUID, detection, mac_of_path};
    use crate::drones::Queue;

    type Props = HashMap<String, OwnedValue>;

    /// The first Bluetooth adapter BlueZ has, if any.
    async fn adapter(conn: &Connection) -> zbus::Result<Option<OwnedObjectPath>> {
        let reply = conn
            .call_method(
                Some("org.bluez"),
                "/",
                Some("org.freedesktop.DBus.ObjectManager"),
                "GetManagedObjects",
                &(),
            )
            .await?;
        let objects: HashMap<OwnedObjectPath, HashMap<String, Props>> =
            reply.body().deserialize()?;
        let mut found: Vec<_> = objects
            .into_iter()
            .filter(|(_, ifs)| ifs.contains_key("org.bluez.Adapter1"))
            .map(|(p, _)| p)
            .collect();
        found.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        Ok(found.into_iter().next())
    }

    fn powered(props: &Props) -> bool {
        props
            .get("Powered")
            .and_then(|v| bool::try_from(v.clone()).ok())
            .unwrap_or(false)
    }

    /// Remote ID service data in a device's properties, with its RSSI.
    fn service_data(props: &Props) -> Option<(Vec<u8>, Option<i16>)> {
        let sd = props.get("ServiceData")?;
        let map: Props = HashMap::try_from(sd.try_clone().ok()?).ok()?;
        let data = map.get(RID_UUID)?;
        let bytes: Vec<u8> = match &**data {
            Value::Value(inner) => Vec::<u8>::try_from((**inner).try_clone().ok()?).ok()?,
            other => Vec::<u8>::try_from(other.try_clone().ok()?).ok()?,
        };
        let rssi = props
            .get("RSSI")
            .and_then(|v| i16::try_from(v.clone()).ok());
        Some((bytes, rssi))
    }

    /// Listens until the system bus or BlueZ goes away; the caller starts it again.
    pub async fn listen(q: &Queue) -> Result<(), String> {
        let conn = Connection::system()
            .await
            .map_err(|e| format!("no system bus: {e}"))?;
        let Some(path) = adapter(&conn)
            .await
            .map_err(|e| format!("BlueZ isn't answering: {e}"))?
        else {
            return Err("this computer has no Bluetooth adapter".into());
        };
        let props: Props = conn
            .call_method(
                Some("org.bluez"),
                path.as_str(),
                Some("org.freedesktop.DBus.Properties"),
                "GetAll",
                &("org.bluez.Adapter1",),
            )
            .await
            .and_then(|r| r.body().deserialize())
            .map_err(|e| format!("can't read the adapter: {e}"))?;
        if !powered(&props) {
            return Err("Bluetooth is off (it is left as it is)".into());
        }
        // Signals first, so no advert between the start and the subscription is missed.
        let rule = MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .sender("org.bluez")
            .map_err(|e| e.to_string())?
            .build();
        let mut signals = MessageStream::for_match_rule(rule, &conn, Some(256))
            .await
            .map_err(|e| format!("can't listen to BlueZ: {e}"))?;
        let mut filter: HashMap<&str, Value> = HashMap::new();
        filter.insert("Transport", Value::from("le"));
        filter.insert("DuplicateData", Value::from(true));
        // No "UUIDs": BlueZ compares it with the services an advert lists, and a Remote ID advert
        // lists none (its data alone fills it). What isn't Remote ID is left out below.
        conn.call_method(
            Some("org.bluez"),
            path.as_str(),
            Some("org.bluez.Adapter1"),
            "SetDiscoveryFilter",
            &(filter,),
        )
        .await
        .map_err(|e| format!("BlueZ refused the discovery filter: {e}"))?;
        conn.call_method(
            Some("org.bluez"),
            path.as_str(),
            Some("org.bluez.Adapter1"),
            "StartDiscovery",
            &(),
        )
        .await
        .map_err(|e| format!("BlueZ refused discovery: {e}"))?;
        eprintln!(
            "rid: listening for Remote ID on Bluetooth ({})",
            path.as_str()
        );
        let prefix = format!("{}/dev_", path.as_str());
        let mut heard: u64 = 0;
        let mut check = tokio::time::interval(Duration::from_secs(30));
        loop {
            let msg = tokio::select! {
                m = signals.next() => match m {
                    Some(Ok(m)) => m,
                    _ => return Err("BlueZ went away".into()),
                },
                // zbus 5 stops reading at a message it can't parse (RUSTSEC-2026-0724): start again.
                _ = conn.closed() => return Err("the system bus closed the connection".into()),
                _ = check.tick() => {
                    // Bluetooth turned off meanwhile: stop, and wait for it to come back.
                    let on = conn.call_method(Some("org.bluez"), path.as_str(),
                        Some("org.freedesktop.DBus.Properties"), "Get", &("org.bluez.Adapter1", "Powered"))
                        .await.ok()
                        .and_then(|r| r.body().deserialize::<OwnedValue>().ok())
                        .and_then(|v| bool::try_from(v).ok())
                        .unwrap_or(false);
                    if !on { return Err("Bluetooth was turned off (it is left as it is)".into()); }
                    continue;
                }
            };
            let h = msg.header();
            let (Some(member), Some(obj)) = (h.member(), h.path()) else {
                continue;
            };
            let found = match member.as_str() {
                "PropertiesChanged" => {
                    let Ok((iface, changed, _)) =
                        msg.body().deserialize::<(String, Props, Vec<String>)>()
                    else {
                        continue;
                    };
                    if iface != "org.bluez.Device1" || !obj.as_str().starts_with(&prefix) {
                        continue;
                    }
                    service_data(&changed).map(|d| (obj.as_str().to_owned(), d))
                }
                "InterfacesAdded" => {
                    let Ok((p, ifs)) = msg
                        .body()
                        .deserialize::<(OwnedObjectPath, HashMap<String, Props>)>()
                    else {
                        continue;
                    };
                    ifs.get("org.bluez.Device1")
                        .and_then(service_data)
                        .filter(|_| p.as_str().starts_with(&prefix))
                        .map(|d| (p.as_str().to_owned(), d))
                }
                _ => None,
            };
            let Some((dev, (bytes, rssi))) = found else {
                continue;
            };
            let Some(mac) = mac_of_path(&dev) else {
                continue;
            };
            if let Some(v) = detection(&mac, rssi, &bytes) {
                q.push(v);
                heard += 1;
                if heard == 1 || heard.is_multiple_of(1000) {
                    eprintln!("rid: {heard} Remote ID adverts heard so far");
                }
            }
        }
    }
}

#[cfg(windows)]
pub mod win {
    //! Windows: the Bluetooth advert watcher, passive (it never sends a scan request), and the
    //! Wi-Fi networks Windows has already found (this never starts a scan of its own). Both
    //! leave Bluetooth and Wi-Fi as they are for everything else.
    use std::{collections::HashMap, time::Duration};

    use windows::{
        Devices::Bluetooth::Advertisement::{
            BluetoothLEAdvertisementReceivedEventArgs, BluetoothLEAdvertisementWatcher,
            BluetoothLEAdvertisementWatcherStatus, BluetoothLEScanningMode,
        },
        Foundation::TypedEventHandler,
        Storage::Streams::DataReader,
        Win32::{
            Foundation::HANDLE,
            NetworkManagement::WiFi::{
                WLAN_BSS_ENTRY, WLAN_BSS_LIST, WLAN_INTERFACE_INFO_LIST, WlanCloseHandle,
                WlanEnumInterfaces, WlanFreeMemory, WlanGetNetworkBssList, WlanOpenHandle,
                dot11_BSS_type_any,
            },
        },
    };

    use super::{detection, mac, wifi_beacon};
    use crate::drones::Queue;

    /// Service data, 16-bit UUID: its first two bytes are the UUID (0xFFFA), little-endian.
    const SERVICE_DATA_16: u8 = 0x16;

    fn bt_mac(addr: u64) -> String {
        let b = addr.to_be_bytes();
        mac([b[2], b[3], b[4], b[5], b[6], b[7]])
    }

    fn on_advert(
        q: &Queue,
        args: &BluetoothLEAdvertisementReceivedEventArgs,
    ) -> windows::core::Result<()> {
        let sections = args.Advertisement()?.DataSections()?;
        for s in &sections {
            if s.DataType()? != SERVICE_DATA_16 {
                continue;
            }
            let buf = s.Data()?;
            let mut data = vec![0u8; buf.Length()? as usize];
            DataReader::FromBuffer(&buf)?.ReadBytes(&mut data)?;
            if data.len() > 2 && data[..2] == [0xFA, 0xFF] {
                let rssi = args.RawSignalStrengthInDBm().ok();
                if let Some(v) = detection(&bt_mac(args.BluetoothAddress()?), rssi, &data[2..]) {
                    q.push(v);
                }
            }
        }
        Ok(())
    }

    /// Starts the Bluetooth watcher; it runs until the program ends. Err: no Bluetooth (or off).
    pub fn bluetooth(q: Queue) -> Result<BluetoothLEAdvertisementWatcher, String> {
        let w = BluetoothLEAdvertisementWatcher::new().map_err(|e| e.to_string())?;
        w.SetScanningMode(BluetoothLEScanningMode::Passive)
            .map_err(|e| e.to_string())?;
        // Bluetooth 5 long range (Windows 10 2004 and later; older ones hear legacy adverts only).
        let _ = w.SetAllowExtendedAdvertisements(true);
        w.Received(&TypedEventHandler::new(
            move |_, args: windows::core::Ref<BluetoothLEAdvertisementReceivedEventArgs>| {
                if let Some(a) = args.as_ref() {
                    let _ = on_advert(&q, a);
                }
                Ok(())
            },
        ))
        .map_err(|e| e.to_string())?;
        w.Start().map_err(|e| e.to_string())?;
        std::thread::sleep(Duration::from_millis(500));
        match w.Status() {
            Ok(BluetoothLEAdvertisementWatcherStatus::Started) => Ok(w),
            Ok(st) => Err(format!(
                "Bluetooth isn't available (watcher status {})",
                st.0
            )),
            Err(e) => Err(e.to_string()),
        }
    }

    /// Whether Bluetooth's watcher is still listening (it stops when Bluetooth is turned off).
    pub fn listening(w: &BluetoothLEAdvertisementWatcher) -> bool {
        matches!(
            w.Status(),
            Ok(BluetoothLEAdvertisementWatcherStatus::Started)
        )
    }

    /// One look at the Wi-Fi networks Windows has seen, on every Wi-Fi adapter. A beacon is
    /// passed on once for each new counter value, not again while it sits unchanged in the list.
    #[allow(unsafe_code)]
    pub fn wifi_once(q: &Queue, last: &mut HashMap<String, String>) -> Result<(), String> {
        // SAFETY: the WLAN API's documented use. Every list it allocates is read only within the
        // count it gives, while it is alive, and freed once with WlanFreeMemory; an entry's
        // information elements are ulIeSize bytes at ulIeOffset from the entry itself
        // (WLAN_BSS_ENTRY's documentation); the handle is closed on every path.
        unsafe {
            let mut version = 0u32;
            let mut h = HANDLE::default();
            if WlanOpenHandle(2, None, &mut version, &mut h) != 0 {
                return Err("no Wi-Fi here (the WLAN service isn't running)".into());
            }
            let mut ifs: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
            if WlanEnumInterfaces(h, None, &mut ifs) != 0 || ifs.is_null() {
                WlanCloseHandle(h, None);
                return Err("can't list the Wi-Fi adapters".into());
            }
            let n = (*ifs).dwNumberOfItems as usize;
            let infos = std::slice::from_raw_parts((*ifs).InterfaceInfo.as_ptr(), n);
            for info in infos {
                let mut list: *mut WLAN_BSS_LIST = std::ptr::null_mut();
                if WlanGetNetworkBssList(
                    h,
                    &info.InterfaceGuid,
                    None,
                    dot11_BSS_type_any,
                    false,
                    None,
                    &mut list,
                ) != 0
                    || list.is_null()
                {
                    continue;
                }
                let count = (*list).dwNumberOfItems as usize;
                let entries: &[WLAN_BSS_ENTRY] =
                    std::slice::from_raw_parts((*list).wlanBssEntries.as_ptr(), count);
                for e in entries {
                    let base = (e as *const WLAN_BSS_ENTRY).cast::<u8>();
                    let ies = std::slice::from_raw_parts(
                        base.add(e.ulIeOffset as usize),
                        e.ulIeSize as usize,
                    );
                    let bssid = mac(e.dot11Bssid);
                    let rssi = i16::try_from(e.lRssi).ok();
                    if let Some(v) = wifi_beacon(&bssid, rssi, ies) {
                        let odid = v["odid"].as_str().unwrap_or_default().to_owned();
                        if last.get(&bssid) != Some(&odid) {
                            last.insert(bssid, odid);
                            q.push(v);
                        }
                    }
                }
                WlanFreeMemory(list.cast());
            }
            WlanFreeMemory(ifs.cast());
            WlanCloseHandle(h, None);
        }
        if last.len() > 4096 {
            last.clear();
        }
        Ok(())
    }

    /// Listens until the program ends: Bluetooth (again every 30 s while it is off or missing)
    /// and the Wi-Fi network list every 2 s. Runs on a thread of its own.
    pub fn listen(q: Queue) {
        let mut watcher = None;
        let mut last = HashMap::new();
        let mut wifi_said = false;
        let mut tick: u64 = 0;
        loop {
            if tick.is_multiple_of(15) && !watcher.as_ref().is_some_and(listening) {
                match bluetooth(q.clone()) {
                    Ok(w) => {
                        eprintln!("rid: listening for Remote ID on Bluetooth");
                        watcher = Some(w);
                    }
                    Err(why) => {
                        if watcher.take().is_some() || tick == 0 {
                            eprintln!("rid: {why}; trying again every 30 seconds");
                        }
                    }
                }
            }
            match wifi_once(&q, &mut last) {
                Ok(()) if !wifi_said => {
                    eprintln!(
                        "rid: listening for Remote ID in Wi-Fi beacons (the networks Windows finds)"
                    );
                    wifi_said = true;
                }
                Err(why) if wifi_said || tick == 0 => {
                    eprintln!("rid: {why}");
                    wifi_said = false;
                }
                _ => {}
            }
            tick += 1;
            std::thread::sleep(Duration::from_secs(2));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(kind: u8) -> Vec<u8> {
        let mut d = vec![APP_CODE, 7, kind << 4 | 2];
        d.resize(2 + 25, 0x41);
        d
    }

    #[test]
    fn remote_id_service_data_becomes_a_detection() {
        let v = detection("AA:BB:CC:DD:EE:FF", Some(-70), &message(0)).unwrap();
        assert_eq!(v["via"], "bt_legacy");
        assert_eq!(v["mac"], "AA:BB:CC:DD:EE:FF");
        assert_eq!(v["rssi"], -70);
        assert_eq!(v["odid"].as_str().unwrap().len(), 50);
        assert!(v["odid"].as_str().unwrap().starts_with("02"));
        // a message pack: Bluetooth 5 long range
        let mut pack = vec![APP_CODE, 1, 0xF2, 25, 2];
        pack.resize(2 + 3 + 2 * 25, 0);
        assert_eq!(detection("m", None, &pack).unwrap()["via"], "bt_long");
        assert!(detection("m", None, &pack).unwrap().get("rssi").is_none());
    }

    #[test]
    fn other_service_data_is_ignored() {
        let mut other = message(0);
        other[0] = 0x0C;
        assert!(detection("m", None, &other).is_none());
        assert!(detection("m", None, &[APP_CODE, 1, 2]).is_none());
        assert!(detection("m", None, &[]).is_none());
    }

    #[test]
    fn a_wifi_beacon_with_remote_id_becomes_a_detection() {
        let mut pack = vec![0xF2, 25, 1];
        pack.extend([0x02; 25]);
        let mut vendor = vec![0xFA, 0x0B, 0xBC, 0x0D, 9];
        vendor.extend(&pack);
        let mut ies = vec![0, 4, b'D', b'R', b'O', b'N']; // SSID
        ies.extend([0xDD, 4, 0x00, 0x50, 0xF2, 0x02]); // another vendor's element
        ies.extend([0xDD, vendor.len() as u8]);
        ies.extend(&vendor);
        let v = wifi_beacon("02:00:00:00:00:01", Some(-55), &ies).unwrap();
        assert_eq!(v["via"], "wifi_beacon");
        assert_eq!(v["mac"], "02:00:00:00:00:01");
        assert_eq!(v["rssi"], -55);
        assert_eq!(v["odid"].as_str().unwrap(), hex(&pack));
        // no Remote ID, a cut-off element, nothing at all
        assert!(wifi_beacon("m", None, &ies[..12]).is_none());
        assert!(wifi_beacon("m", None, &ies[..ies.len() - 3]).is_none());
        assert!(wifi_beacon("m", None, &[]).is_none());
        assert_eq!(mac([0x0a, 0, 0, 0, 0, 0xff]), "0A:00:00:00:00:FF");
    }

    #[test]
    fn the_address_comes_from_bluez_paths_only() {
        assert_eq!(
            mac_of_path("/org/bluez/hci0/dev_AA_BB_CC_DD_EE_0F").as_deref(),
            Some("AA:BB:CC:DD:EE:0F")
        );
        assert!(mac_of_path("/org/bluez/hci0").is_none());
        assert!(mac_of_path("/org/bluez/hci0/dev_AA_BB").is_none());
        assert!(mac_of_path("/org/bluez/hci0/dev_ZZ_BB_CC_DD_EE_FF").is_none());
    }
}
