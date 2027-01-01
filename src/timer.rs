//! `timer 10m tea`: kept in home.json, so a restart or an update of Seek in between doesn't lose them.

use crate::lang::{f, t};
use crate::{item, Item};
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
pub struct Timer {
    pub label: String,
    /// Unix seconds.
    pub end: u64,
    /// How long it was set for; 0 in timers from before this was kept.
    pub secs: u64,
}

/// "10m tea", "1h 30m", "pasta 8 min", "25" (minutes) → seconds and what it's for.
pub fn parse(s: &str) -> Option<(u64, String)> {
    let unit = |u: &str| match u {
        "s" | "sec" | "secs" | "second" | "seconds" => Some(1.0),
        "m" | "min" | "mins" | "minute" | "minutes" | "minuto" | "minutos" => Some(60.0),
        "h" | "hr" | "hrs" | "hour" | "hours" | "hora" | "horas" => Some(3600.0),
        _ => None,
    };
    let words: Vec<&str> = s.split_whitespace().collect();
    let (mut secs, mut label, mut i) = (0.0, vec![], 0);
    while i < words.len() {
        let w = words[i].to_lowercase();
        i += 1;
        // "1h30m" is several in one word
        let (mut rest, mut sum) = (w.as_str(), Some(0.0));
        while let (Some(so_far), false) = (sum, rest.is_empty()) {
            let digits = rest.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(rest.len());
            let Ok(n) = rest[..digits].parse::<f64>() else { sum = None; break };
            let after = &rest[digits..];
            let end = after.find(|c: char| c.is_ascii_digit()).unwrap_or(after.len());
            let each = match &after[..end] {
                // a number on its own: "8 min", or just minutes
                "" => words.get(i).and_then(|u| unit(&u.to_lowercase())).inspect(|_| i += 1).or(Some(60.0)),
                u => unit(u),
            };
            sum = each.map(|e| so_far + n * e);
            rest = &after[end..];
        }
        match sum {
            Some(n) => secs += n,
            None => label.push(words[i - 1]),
        }
    }
    (1.0..=86400.0 * 7.0).contains(&secs).then(|| (secs as u64, label.join(" ")))
}

/// 1:05:09, 4:59
fn clock(s: u64) -> String {
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

/// The row that starts it.
pub fn offer(rest: &str) -> Option<Item> {
    let (secs, label) = parse(rest)?;
    let title = if label.is_empty() { f("Start a timer: {0}", &[&clock(secs)]) } else { f("Start a timer: {0} ({1})", &[&clock(secs), &label]) };
    Some(Item { data: json!({ "secs": secs, "label": label }), ..item("newtimer", title, t("Seek tells you when it's over"), rest, 9000) })
}

pub fn items(all: &[Timer], rest: &str, now: u64) -> Vec<Item> {
    let mut out: Vec<Item> = offer(rest).into_iter().collect();
    let mut all: Vec<&Timer> = all.iter().filter(|_| rest.is_empty()).collect();
    all.sort_by_key(|t| t.end);
    out.extend(all.into_iter().map(|x| Item { confirm: true, data: json!({ "end": x.end, "secs": x.secs, "label": x.label }), ..item("timer", if x.label.is_empty() { t("Timer") } else { &x.label }, f("{0} left", &[&clock(x.end.saturating_sub(now))]), format!("{}|{}", x.end, x.label), 0) }));
    if out.is_empty() {
        out.push(item("info", t(if rest.is_empty() { "No timer is running" } else { "How long?" }), t("Type how long after /timer, like 10m tea or 1h 30m"), "", 0));
    }
    out
}

/// A notification that stays until it's dismissed, with Windows' alarm sound.
pub fn ring(label: &str) {
    let label = if label.is_empty() { t("Timer") } else { label };
    #[cfg(windows)]
    {
        let safe = label.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
        toast(&format!(
            r#"<toast scenario="reminder"><visual><binding template="ToastGeneric"><text>{safe}</text><text>{}</text></binding></visual><actions><action activationType="system" arguments="dismiss" content=""/></actions><audio src="ms-winsoundevent:Notification.Looping.Alarm2"/></toast>"#,
            t("Time's up")
        ));
    }
    #[cfg(not(windows))]
    let _ = std::process::Command::new("notify-send").args(["-u", "critical", "-a", "Seek", label, t("Time's up")]).spawn();
}

/// A quiet notification.
pub fn tell(title: &str, text: &str) {
    #[cfg(windows)]
    toast(&format!(r#"<toast><visual><binding template="ToastGeneric"><text>{}</text><text>{}</text></binding></visual></toast>"#, crate::paper::safe(title), crate::paper::safe(text)));
    #[cfg(not(windows))]
    let _ = std::process::Command::new("notify-send").args(["-a", "Seek", title, text]).spawn();
}

#[cfg(windows)]
pub fn toast(xml: &str) {
    use windows::core::HSTRING;
    use windows::Data::Xml::Dom::XmlDocument;
    use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};
    const ID: &str = "dev.seek.launcher";
    // Windows shows notifications only for apps it knows by name
    if let Ok((k, _)) = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER).create_subkey(format!(r"Software\Classes\AppUserModelId\{ID}")) {
        let _ = k.set_value("DisplayName", &"Seek");
    }
    let show = || -> windows::core::Result<()> {
        let doc = XmlDocument::new()?;
        doc.LoadXml(&HSTRING::from(xml))?;
        ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(ID))?.Show(&ToastNotification::CreateToastNotification(&doc)?)
    };
    if let Err(e) = show() {
        eprintln!("notification: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        let p = |s: &str| parse(s).map(|(n, l)| (n, l.to_string()));
        for (s, secs, label) in [("10m tea", 600, "tea"), ("1h30m", 5400, ""), ("1h 30m", 5400, ""), ("1h 0m", 3600, ""), ("pasta 8 min", 480, "pasta"), ("25", 1500, ""), ("90s", 90, ""), ("1.5h Call Mum", 5400, "Call Mum"), ("5 Minutes break", 300, "break")] {
            assert_eq!(p(s), Some((secs, label.into())), "{s}");
        }
        for s in ["", "tea", "0m", "m", "app.rs", "999999h", "10x", "."] {
            assert_eq!(p(s), None, "{s}");
        }
        assert_eq!((clock(3909), clock(299)), ("1:05:09".into(), "4:59".into()));
        let all = [Timer { label: "b".into(), end: 200, secs: 100 }, Timer { end: 130, ..Default::default() }];
        let i = items(&all, "", 100);
        assert_eq!((i[0].title.as_str(), i[0].sub.as_str(), i[1].title.as_str()), ("Timer", "0:30 left", "b"));
    }

    /// cargo test live_ring -- --ignored
    #[test]
    #[ignore]
    fn live_ring() {
        ring("Tea & <biscuits>");
        std::thread::sleep(std::time::Duration::from_secs(2));
    }
}
