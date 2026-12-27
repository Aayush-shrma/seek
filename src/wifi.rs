//! `/wifi`: list, connect, disconnect, forget and copy the password, through Windows' own WLAN API.
//! Passwords are read from Windows when asked for and never kept by Seek.

use std::time::{Duration, Instant};
use windows::core::{GUID, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_NOT_FOUND, HANDLE};
use windows::Win32::NetworkManagement::WiFi::*;

#[derive(Clone, Debug, PartialEq)]
pub struct Network {
    pub ssid: String,
    /// Windows' name for it; None if it was never joined.
    pub profile: Option<String>,
    /// 0-100; None when out of range.
    pub signal: Option<u32>,
    pub secure: bool,
    pub connected: bool,
}

pub enum State {
    NoAdapter,
    Off,
    /// Windows hides nearby networks from apps while location access is off; the saved ones are still listed.
    NoLocation(Vec<Network>),
    On(Vec<Network>),
}

struct Wlan {
    h: HANDLE,
    guid: GUID,
}

impl Drop for Wlan {
    fn drop(&mut self) {
        unsafe { WlanCloseHandle(self.h, None) };
    }
}

/// A list Windows allocated for us.
struct Owned<T>(*mut T);

impl<T> Drop for Owned<T> {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { WlanFreeMemory(self.0 as _) };
        }
    }
}

fn check(code: u32) -> Result<(), String> {
    match code {
        0 => Ok(()),
        c if c == ERROR_ACCESS_DENIED.0 => Err("Windows only allows that for administrators".into()),
        c if c == ERROR_NOT_FOUND.0 => Err("Windows doesn't know that network any more".into()),
        c => Err(windows::core::Error::from_hresult(windows::core::HRESULT::from_components(1, 7, c)).message().trim().to_string()),
    }
}

fn wide(s: &[u16]) -> String {
    String::from_utf16_lossy(&s[..s.iter().position(|&c| c == 0).unwrap_or(s.len())])
}

fn ssid_of(s: &DOT11_SSID) -> String {
    String::from_utf8_lossy(&s.ucSSID[..(s.uSSIDLength as usize).min(32)]).into_owned()
}

impl Wlan {
    /// None: no Wi-Fi adapter (or its service is stopped).
    fn open() -> Option<Wlan> {
        unsafe {
            let (mut version, mut h) = (0, HANDLE::default());
            if WlanOpenHandle(2, None, &mut version, &mut h) != 0 {
                return None;
            }
            let mut w = Wlan { h, guid: GUID::zeroed() };
            let mut list = Owned(std::ptr::null_mut::<WLAN_INTERFACE_INFO_LIST>());
            if WlanEnumInterfaces(w.h, None, &mut list.0) != 0 || (*list.0).dwNumberOfItems == 0 {
                return None;
            }
            w.guid = (*list.0).InterfaceInfo[0].InterfaceGuid;
            Some(w)
        }
    }

    fn query<T: Copy>(&self, what: WLAN_INTF_OPCODE) -> Option<T> {
        unsafe {
            let mut size = 0;
            let mut data = Owned(std::ptr::null_mut::<core::ffi::c_void>());
            (WlanQueryInterface(self.h, &self.guid, what, None, &mut size, &mut data.0, None) == 0 && size as usize >= size_of::<T>()).then(|| (data.0 as *const T).read_unaligned())
        }
    }

    /// (first radio's index, is it on) for every radio of the adapter.
    fn radios(&self) -> Vec<(u32, bool)> {
        // a variable-length answer: its size covers only the radios there are, so `query` can't read it as the full struct
        unsafe {
            let mut size = 0;
            let mut data = Owned(std::ptr::null_mut::<core::ffi::c_void>());
            if WlanQueryInterface(self.h, &self.guid, wlan_intf_opcode_radio_state, None, &mut size, &mut data.0, None) != 0 {
                return vec![];
            }
            let r = data.0 as *const WLAN_RADIO_STATE;
            let fits = (size as usize).saturating_sub(std::mem::offset_of!(WLAN_RADIO_STATE, PhyRadioState)) / size_of::<WLAN_PHY_RADIO_STATE>();
            let first = &raw const (*r).PhyRadioState as *const WLAN_PHY_RADIO_STATE;
            (0..((*r).dwNumberOfPhys as usize).min(fits)).map(|i| first.add(i).read_unaligned()).map(|p| (p.dwPhyIndex, p.dot11SoftwareRadioState != dot11_radio_state_off && p.dot11HardwareRadioState != dot11_radio_state_off)).collect()
        }
    }

    fn state(&self) -> Option<WLAN_INTERFACE_STATE> {
        self.query(wlan_intf_opcode_interface_state)
    }

    /// (network, profile) in use right now.
    fn current(&self) -> Option<(String, String)> {
        let c: WLAN_CONNECTION_ATTRIBUTES = self.query(wlan_intf_opcode_current_connection)?;
        (c.isState == wlan_interface_state_connected).then(|| (ssid_of(&c.wlanAssociationAttributes.dot11Ssid), wide(&c.strProfileName)))
    }

    /// Windows' name for a saved network.
    fn profile_of(&self, ssid: &str) -> Option<String> {
        let near = || self.nearby().ok()?.iter().filter(|n| ssid_of(&n.dot11Ssid) == ssid).map(|n| wide(&n.strProfileName)).find(|p| !p.is_empty());
        self.current().filter(|c| c.0 == ssid).map(|c| c.1).or_else(near).or_else(|| self.profiles().into_iter().find(|p| p == ssid))
    }

    fn profiles(&self) -> Vec<String> {
        unsafe {
            let mut list = Owned(std::ptr::null_mut::<WLAN_PROFILE_INFO_LIST>());
            if WlanGetProfileList(self.h, &self.guid, None, &mut list.0) != 0 {
                return vec![];
            }
            let first = &raw const (*list.0).ProfileInfo as *const WLAN_PROFILE_INFO;
            (0..(*list.0).dwNumberOfItems as usize).map(|i| wide(&(*first.add(i)).strProfileName)).collect()
        }
    }

    fn nearby(&self) -> Result<Vec<WLAN_AVAILABLE_NETWORK>, u32> {
        unsafe {
            let mut list = Owned(std::ptr::null_mut::<WLAN_AVAILABLE_NETWORK_LIST>());
            match WlanGetAvailableNetworkList(self.h, &self.guid, 0, None, &mut list.0) {
                0 => {
                    let first = &raw const (*list.0).Network as *const WLAN_AVAILABLE_NETWORK;
                    Ok((0..(*list.0).dwNumberOfItems as usize).map(|i| *first.add(i)).collect())
                }
                e => Err(e),
            }
        }
    }

    fn password_xml(&self, profile: &str) -> Result<String, String> {
        unsafe {
            let mut xml = PWSTR::null();
            let mut flags = WLAN_PROFILE_GET_PLAINTEXT_KEY;
            check(WlanGetProfile(self.h, &self.guid, &HSTRING::from(profile), None, &mut xml, Some(&mut flags), None))?;
            let s = xml.to_string().map_err(|e| e.to_string());
            WlanFreeMemory(xml.0 as _);
            s
        }
    }

    fn join(&self, profile: &str) -> Result<(), String> {
        let name = HSTRING::from(profile);
        let p = WLAN_CONNECTION_PARAMETERS { wlanConnectionMode: wlan_connection_mode_profile, strProfile: PCWSTR(name.as_ptr()), dot11BssType: DOT11_BSS_TYPE(1), ..Default::default() };
        check(unsafe { WlanConnect(self.h, &self.guid, &p, None) })
    }

    /// Wait for the outcome of `join`: it only starts connecting.
    fn joined(&self, ssid: &str) -> bool {
        let start = Instant::now();
        let mut idle = 0;
        while start.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_millis(250));
            if self.current().is_some_and(|c| c.0 == ssid) {
                return true;
            }
            // it drops the old network first, so only a lasting "disconnected" means it gave up
            idle = if self.state() == Some(wlan_interface_state_disconnected) { idle + 1 } else { 0 };
            if idle >= 12 {
                return false;
            }
        }
        false
    }
}

fn tag<'a>(xml: &'a str, name: &str) -> Option<&'a str> {
    let from = xml.find(&format!("<{name}>"))? + name.len() + 2;
    Some(&xml[from..from + xml[from..].find("</")?])
}

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// One row per network name, best first: connected, then in range by signal, then saved but out of range.
fn tidy(mut all: Vec<Network>) -> Vec<Network> {
    all.sort_by(|a, b| b.connected.cmp(&a.connected).then(b.signal.cmp(&a.signal)).then(b.profile.is_some().cmp(&a.profile.is_some())).then_with(|| a.ssid.to_lowercase().cmp(&b.ssid.to_lowercase())));
    let mut out: Vec<Network> = vec![];
    for n in all.into_iter().filter(|n| !n.ssid.is_empty()) {
        match out.iter_mut().find(|o| o.ssid == n.ssid) {
            Some(o) => o.profile = o.profile.take().or(n.profile),
            None => out.push(n),
        }
    }
    out
}

/// What's known right now; also asks the adapter to look around, so a call a few seconds later sees more.
pub fn list() -> State {
    let Some(w) = Wlan::open() else { return State::NoAdapter };
    let radios = w.radios();
    if !radios.is_empty() && !radios.iter().any(|r| r.1) {
        return State::Off;
    }
    unsafe { WlanScan(w.h, &w.guid, None, None, None) };
    let current = w.current();
    let saved = w.profiles().into_iter().map(|p| {
        let on = current.as_ref().is_some_and(|c| c.1 == p);
        // a profile is nearly always named after its network
        Network { ssid: if on { current.as_ref().unwrap().0.clone() } else { p.clone() }, profile: Some(p), signal: None, secure: true, connected: on }
    });
    match w.nearby() {
        Ok(near) => {
            let near = near.iter().map(|n| {
                let ssid = ssid_of(&n.dot11Ssid);
                let profile = Some(wide(&n.strProfileName)).filter(|p| !p.is_empty());
                let connected = n.dwFlags & WLAN_AVAILABLE_NETWORK_CONNECTED != 0;
                Network { ssid, profile, signal: Some(n.wlanSignalQuality), secure: n.bSecurityEnabled.as_bool(), connected }
            });
            State::On(tidy(near.chain(saved).collect()))
        }
        Err(e) if e == ERROR_ACCESS_DENIED.0 => State::NoLocation(tidy(saved.collect())),
        Err(_) => State::On(tidy(saved.collect())),
    }
}

/// Blocks until connected or given up (up to 20 s). `password` is only needed for a network that isn't saved.
pub fn connect(ssid: &str, password: Option<&str>) -> Result<(), String> {
    let w = Wlan::open().ok_or("No Wi-Fi adapter found")?;
    let near = w.nearby().unwrap_or_default();
    let net = near.iter().find(|n| ssid_of(&n.dot11Ssid) == ssid);
    let known = w.profile_of(ssid);
    if let (Some(p), None) = (&known, password) {
        w.join(p)?;
        return if w.joined(ssid) { Ok(()) } else { Err(crate::lang::f("Couldn't connect to {0}. Is it in range? If its password changed, forget it and connect again.", &[ssid])) };
    }
    let net = net.ok_or("That network is out of range")?;
    let xml = new_profile(ssid, &net.dot11Ssid, net.dot11DefaultAuthAlgorithm, net.bSecurityEnabled.as_bool(), password)?;
    let mut why = 0;
    // for this user only: a profile for everyone can need an administrator
    check(unsafe { WlanSetProfile(w.h, &w.guid, WLAN_PROFILE_USER, &HSTRING::from(xml), PCWSTR::null(), true, None, &mut why) })?;
    let r = w.join(ssid);
    if r.is_ok() && w.joined(ssid) {
        return Ok(());
    }
    // don't leave a profile with a wrong password behind
    if known.is_none() {
        let _ = forget(ssid);
    }
    r?;
    Err(if password.is_some() { "Couldn't connect. Check the password and try again.".into() } else { crate::lang::f("Couldn't connect to {0}", &[ssid]) })
}

fn new_profile(name: &str, ssid: &DOT11_SSID, auth: DOT11_AUTH_ALGORITHM, secure: bool, password: Option<&str>) -> Result<String, String> {
    let (auth, cipher) = match auth {
        DOT11_AUTH_ALGO_WPA3_SAE => ("WPA3SAE", "AES"),
        DOT11_AUTH_ALGO_RSNA_PSK => ("WPA2PSK", "AES"),
        DOT11_AUTH_ALGO_WPA_PSK => ("WPAPSK", "TKIP"),
        DOT11_AUTH_ALGO_OWE => ("OWE", "AES"),
        DOT11_AUTH_ALGO_80211_OPEN if !secure => ("open", "none"),
        _ => return Err("This kind of network (work, school or very old) has to be set up in Windows' Wi-Fi settings".into()),
    };
    let key = if auth.ends_with("PSK") || auth.ends_with("SAE") {
        let p = password.filter(|p| !p.is_empty()).ok_or("This network needs a password")?;
        if auth.ends_with("PSK") && !(8..=64).contains(&p.len()) {
            return Err("Wi-Fi passwords have at least 8 characters".into());
        }
        let kind = if p.len() == 64 { "networkKey" } else { "passPhrase" };
        format!("<sharedKey><keyType>{kind}</keyType><protected>false</protected><keyMaterial>{}</keyMaterial></sharedKey>", escape(p))
    } else {
        String::new()
    };
    let hex: String = ssid.ucSSID[..(ssid.uSSIDLength as usize).min(32)].iter().map(|b| format!("{b:02X}")).collect();
    Ok(format!(
        "<?xml version=\"1.0\"?><WLANProfile xmlns=\"http://www.microsoft.com/networking/WLAN/profile/v1\"><name>{0}</name><SSIDConfig><SSID><hex>{hex}</hex><name>{0}</name></SSID></SSIDConfig>\
         <connectionType>ESS</connectionType><connectionMode>auto</connectionMode><MSM><security><authEncryption><authentication>{auth}</authentication><encryption>{cipher}</encryption>\
         <useOneX>false</useOneX></authEncryption>{key}</security></MSM></WLANProfile>",
        escape(name)
    ))
}

pub fn disconnect() -> Result<(), String> {
    let w = Wlan::open().ok_or("No Wi-Fi adapter found")?;
    check(unsafe { WlanDisconnect(w.h, &w.guid, None) })
}

pub fn forget(ssid: &str) -> Result<(), String> {
    let w = Wlan::open().ok_or("No Wi-Fi adapter found")?;
    let profile = w.profile_of(ssid).ok_or("That network isn't saved")?;
    check(unsafe { WlanDeleteProfile(w.h, &w.guid, &HSTRING::from(profile), None) })
}

pub fn password(ssid: &str) -> Result<String, String> {
    let w = Wlan::open().ok_or("No Wi-Fi adapter found")?;
    key_of(&w.password_xml(&w.profile_of(ssid).ok_or("That network isn't saved")?)?)
}

fn key_of(xml: &str) -> Result<String, String> {
    match tag(xml, "keyMaterial") {
        Some(_) if tag(xml, "protected") == Some("true") => Err("Windows only shows this password to administrators".into()),
        Some(k) => Ok(unescape(k)),
        None => Err(if tag(xml, "useOneX") == Some("true") { "This network signs in with an account or certificate, there is no password to copy" } else { "This network has no password" }.into()),
    }
}

/// Turn the adapter's radio on or off.
pub fn radio(on: bool) -> Result<(), String> {
    let w = Wlan::open().ok_or("No Wi-Fi adapter found")?;
    for (i, _) in w.radios() {
        let s = WLAN_PHY_RADIO_STATE { dwPhyIndex: i, dot11SoftwareRadioState: if on { dot11_radio_state_on } else { dot11_radio_state_off }, ..Default::default() };
        check(unsafe { WlanSetInterface(w.h, &w.guid, wlan_intf_opcode_radio_state, size_of_val(&s) as u32, &raw const s as _, None) })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_row_per_network() {
        let n = |ssid: &str, profile: Option<&str>, signal, connected| Network { ssid: ssid.into(), profile: profile.map(Into::into), signal, secure: true, connected };
        // Windows lists a saved network twice: once as saved, once as nearby
        let t = tidy(vec![n("Cafe", None, Some(90), false), n("Home", None, Some(40), false), n("Home", Some("Home"), Some(40), true), n("Old", Some("Old"), None, false), n("Cafe", Some("Cafe"), None, false), n("", None, Some(99), false)]);
        assert_eq!(t, [n("Home", Some("Home"), Some(40), true), n("Cafe", Some("Cafe"), Some(90), false), n("Old", Some("Old"), None, false)]);
    }

    #[test]
    fn profiles() {
        let mut ssid = DOT11_SSID { uSSIDLength: 3, ..Default::default() };
        ssid.ucSSID[..3].copy_from_slice(b"A&B");
        let x = new_profile("A&B", &ssid, DOT11_AUTH_ALGO_RSNA_PSK, true, Some("p<a>&ss\"word")).unwrap();
        assert!(x.contains("<name>A&amp;B</name>") && x.contains("<hex>412642</hex>"));
        assert_eq!(key_of(&x).unwrap(), "p<a>&ss\"word", "what goes in comes back out");
        assert!(new_profile("x", &ssid, DOT11_AUTH_ALGO_RSNA_PSK, true, Some("short")).is_err());
        assert!(new_profile("x", &ssid, DOT11_AUTH_ALGO_RSNA_PSK, true, None).is_err());
        assert!(new_profile("x", &ssid, DOT11_AUTH_ALGO_RSNA, true, Some("password1")).is_err(), "company networks need more than a password");
        assert!(key_of("<protected>true</protected><keyMaterial>01AB</keyMaterial>").is_err(), "never hand out the encrypted form");
        assert!(key_of("<authentication>open</authentication>").is_err());
    }

    /// cargo test --release list_wifi -- --ignored --nocapture   (reads only; prints no password)
    #[test]
    #[ignore]
    fn list_wifi() {
        let t = Instant::now();
        let (what, l) = match list() {
            State::On(l) => ("on", l),
            State::NoLocation(l) => ("no location access", l),
            State::Off => ("off", vec![]),
            State::NoAdapter => ("no adapter", vec![]),
        };
        println!("{what}, {} networks in {:?}", l.len(), t.elapsed());
        for n in &l {
            println!("connected {} signal {:?} secure {} saved {} password {}", n.connected, n.signal, n.secure, n.profile.is_some(), n.profile.as_ref().map_or("-".into(), |_| password(&n.ssid).map_or_else(|e| e, |k| format!("{} characters", k.chars().count()))));
        }
    }
}
