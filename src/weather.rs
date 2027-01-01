//! `/weather`: the forecast of the place you picked, from Open-Meteo.com (data under CC BY 4.0, no key, free for
//! non-commercial use). Nothing is asked until `/weather` is used, and then only the place's name or position is sent.

use crate::lang::{f, t};
use crate::{item, Item};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const FRESH: Duration = Duration::from_secs(15 * 60);

#[derive(Serialize, Deserialize, Clone, Default, PartialEq, Debug)]
#[serde(default)]
pub struct Place {
    pub name: String,
    pub region: String,
    /// Fahrenheit and miles are what people there know.
    pub us: bool,
    pub lat: f64,
    pub lon: f64,
}

/// A web answer as JSON, asked again only when it's older than `fresh`.
pub fn get(url: &str, fresh: Duration) -> Result<Value, String> {
    static SEEN: Mutex<Option<HashMap<String, (Instant, Value)>>> = Mutex::new(None);
    if let Some((at, v)) = SEEN.lock().unwrap().get_or_insert_default().get(url) {
        if at.elapsed() < fresh {
            return Ok(v.clone());
        }
    }
    let go = || -> Result<Value, Box<dyn std::error::Error>> {
        let mut r = ureq::get(url).config().timeout_global(Some(Duration::from_secs(6))).build().header("User-Agent", "seek").call()?;
        let text = r.body_mut().read_to_string()?;
        Ok(serde_json::from_str(&text)?) // a hotel's login page isn't an answer
    };
    let v = go().map_err(|e| e.to_string())?;
    let mut seen = SEEN.lock().unwrap();
    let seen = seen.get_or_insert_default();
    seen.retain(|_, (at, _)| at.elapsed() < Duration::from_secs(86400));
    seen.insert(url.into(), (Instant::now(), v.clone()));
    Ok(v)
}

/// (what it's called, which picture)
fn sky(code: i64) -> (&'static str, &'static str) {
    match code {
        0 => ("Clear sky", "sun"),
        1 => ("Mostly clear", "sun"),
        2 => ("Partly cloudy", "partly"),
        3 => ("Cloudy", "cloud"),
        45 | 48 => ("Fog", "fog"),
        51..=57 => ("Drizzle", "rain"),
        61 | 80 => ("Light rain", "rain"),
        63 | 81 => ("Rain", "rain"),
        65 | 82 => ("Heavy rain", "rain"),
        66 | 67 => ("Freezing rain", "rain"),
        71..=77 | 85 | 86 => ("Snow", "snow"),
        95..=99 => ("Thunderstorm", "storm"),
        _ => ("Cloudy", "cloud"),
    }
}

fn offline(e: String) -> Vec<Item> {
    vec![item("info", t("Couldn't get the weather"), e, "", 0)]
}

/// Places called `q`, to pick one.
pub fn places(q: &str) -> Vec<Item> {
    if q.chars().count() < 2 {
        return vec![item("info", t("Type a city"), "", "", 0)];
    }
    let url = format!("https://geocoding-api.open-meteo.com/v1/search?count=8&format=json&language={}&name={}", crate::lang::code(), crate::actions::url_encode(q));
    let v = match get(&url, FRESH) {
        Ok(v) => v,
        Err(e) => return offline(e),
    };
    let found = found(&v);
    if found.is_empty() {
        return vec![item("info", t("No place with that name"), "", "", 0)];
    }
    found.into_iter().map(|p| item("place", &p.name, &p.region, serde_json::to_string(&p).unwrap_or_default(), 0)).collect()
}

fn found(v: &Value) -> Vec<Place> {
    v["results"].as_array().into_iter().flatten().filter_map(|r| {
        let region: Vec<&str> = ["admin1", "country"].iter().filter_map(|k| r[k].as_str()).collect();
        // two decimals are about a kilometre: plenty for weather
        let near = |k: &str| r[k].as_f64().map(|n| (n * 100.0).round() / 100.0);
        Some(Place { name: r["name"].as_str()?.into(), region: region.join(", "), us: r["country_code"] == "US", lat: near("latitude")?, lon: near("longitude")? })
    }).collect()
}

/// `fahrenheit`: what the user picked, if they did.
pub fn items(place: Option<&Place>, fahrenheit: Option<bool>) -> Vec<Item> {
    let Some(p) = place else {
        return vec![item("info", t("Type your city after /weather"), t("Seek asks Open-Meteo.com about that place, and remembers it here"), "", 0)];
    };
    let us = p.us;
    let hot = fahrenheit.unwrap_or(us);
    let units = format!("{}{}", if hot { "&temperature_unit=fahrenheit" } else { "" }, if us { "&wind_speed_unit=mph" } else { "" });
    let url = format!(
        "https://api.open-meteo.com/v1/forecast?latitude={}&longitude={}&timezone=auto&timeformat=unixtime&forecast_days=8{units}\
        &current=temperature_2m,apparent_temperature,relative_humidity_2m,is_day,weather_code,wind_speed_10m\
        &hourly=temperature_2m,precipitation_probability&daily=weather_code,temperature_2m_max,temperature_2m_min,precipitation_probability_max",
        p.lat, p.lon
    );
    let v = match get(&url, FRESH) {
        Ok(v) => v,
        Err(e) => return offline(e),
    };
    let mut out = days(&v, p, crate::now() as i64);
    if out.is_empty() {
        return offline(v["reason"].as_str().unwrap_or_default().into());
    }
    out.push(item("sys", t(if hot { "Show in °C" } else { "Show in °F" }), "", if hot { "weather-c" } else { "weather-f" }, 0));
    out.push(item("hint", t("Another place"), t("Type its name after /weather"), "/weather ", 0));
    out.push(item("url", t("Weather data by Open-Meteo.com"), "CC BY 4.0", "https://open-meteo.com/", 0));
    out
}

fn days(v: &Value, p: &Place, now: i64) -> Vec<Item> {
    const NAMES: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
    let shift = v["utc_offset_seconds"].as_i64().unwrap_or(0);
    let (hourly, daily, cur) = (&v["hourly"], &v["daily"], &v["current"]);
    let times: Vec<i64> = hourly["time"].as_array().into_iter().flatten().filter_map(Value::as_i64).collect();
    let round = |v: &Value| v.as_f64().map(|n| n.round() as i64);
    let starts: Vec<i64> = daily["time"].as_array().into_iter().flatten().filter_map(Value::as_i64).collect();
    starts.iter().enumerate().take(7).filter_map(|(i, &day)| {
        let (sky, pic) = sky(daily["weather_code"][i].as_i64()?);
        let (lo, hi) = (round(&daily["temperature_2m_min"][i])?, round(&daily["temperature_2m_max"][i])?);
        let rain = round(&daily["precipitation_probability_max"][i]).unwrap_or(0);
        // today: from this hour on, by the clock there (India is half an hour off)
        let from = if i == 0 { now - (now + shift).rem_euclid(3600) } else { day };
        let hours: Vec<Value> = times.iter().enumerate().filter(|(_, h)| **h >= from).take(24).filter_map(|(k, &h)| {
            Some(json!([(h + shift).rem_euclid(86400) / 3600, round(&hourly["temperature_2m"][k])?, round(&hourly["precipitation_probability"][k]).unwrap_or(0)]))
        }).collect();
        let name = t(if i == 0 { "Today" } else { NAMES[((day + shift).div_euclid(86400) + 4).rem_euclid(7) as usize] });
        let sub = if rain >= 10 { f("{0}, {1}% chance of rain", &[t(sky), &rain.to_string()]) } else { t(sky).to_string() };
        let mut data = json!({ "icon": pic, "lo": lo, "hi": hi, "hours": hours });
        if i == 0 {
            let (s, pic) = self::sky(cur["weather_code"].as_i64()?);
            data["now"] = json!({
                "place": p.name, "region": p.region, "sky": t(s), "temp": round(&cur["temperature_2m"])?, "feels": round(&cur["apparent_temperature"]),
                "humidity": round(&cur["relative_humidity_2m"]), "wind": round(&cur["wind_speed_10m"]), "speed": if p.us { "mph" } else { "km/h" },
                "icon": match pic { "sun" if cur["is_day"] == 0 => "moon", p => p },
            });
        }
        let copy = format!("{}, {name}: {sub}, {lo}–{hi}°", p.name);
        Some(Item { data, ..item("day", name, sub, copy, 0) })
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_answers() {
        let v = json!({ "results": [{ "name": "Paris", "latitude": 48.85341, "longitude": 2.3488, "country": "France", "country_code": "FR", "admin1": "Île-de-France" }, { "name": "broken" }] });
        assert_eq!(found(&v), [Place { name: "Paris".into(), region: "Île-de-France, France".into(), us: false, lat: 48.85, lon: 2.35 }]);
        assert!(found(&json!({ "generationtime_ms": 0.1 })).is_empty(), "no results key at all when nothing matches");

        // Friday 2027-01-01 in UTC+5:45, asked at 10:50 local time
        let (shift, day) = (20700, 1798761600 - 20700);
        let hours: Vec<i64> = (0..48).map(|h| day + h * 3600).collect();
        let v = json!({
            "utc_offset_seconds": shift,
            "current": { "temperature_2m": 11.6, "weather_code": 0, "is_day": 0, "apparent_temperature": 9.8, "relative_humidity_2m": 62, "wind_speed_10m": 3.2 },
            "hourly": { "time": hours, "temperature_2m": (0..48).collect::<Vec<_>>(), "precipitation_probability": vec![Value::Null; 48] },
            "daily": { "time": [day, day + 86400], "weather_code": [61, 3], "temperature_2m_max": [18.4, 17.0], "temperature_2m_min": [4.6, 5.0], "precipitation_probability_max": [40, null] },
        });
        let d = days(&v, &Place { name: "Kathmandu".into(), ..Default::default() }, day + 10 * 3600 + 3000);
        assert_eq!((d[0].title.as_str(), d[0].sub.as_str(), d[1].title.as_str()), ("Today", "Light rain, 40% chance of rain", "Saturday"));
        assert_eq!((&d[0].data["now"]["icon"], &d[0].data["now"]["temp"], &d[0].data["hi"]), (&json!("moon"), &json!(12), &json!(18)));
        assert_eq!((&d[0].data["hours"][0], d[0].data["hours"].as_array().unwrap().len()), (&json!([10, 10, 0]), 24), "from this hour on");
        assert_eq!(d[1].data["hours"][0], json!([0, 24, 0]));
        assert!(days(&json!({ "error": true }), &Place::default(), 0).is_empty());
    }

    /// cargo test live_weather -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_weather() {
        let found = places("Tokyo");
        println!("{} {}", found[0].title, found[0].sub);
        let p: Place = serde_json::from_str(&found[0].path).unwrap();
        items(Some(&p), None).iter().for_each(|i| println!("{} | {} | {}", i.title, i.sub, i.data));
    }
}
