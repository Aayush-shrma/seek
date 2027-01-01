//! "100 usd to eur", with the day's rates of the European Central Bank from frankfurter.dev. They're asked for once, when
//! such a sum is typed first, and the amount stays on this PC.

use crate::calc::number;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Code, what people type for it.
const NAMES: &[(&str, &str)] = &[
    ("USD", "$ dollar dollars us$"), ("EUR", "€ euro euros"), ("GBP", "£ pound pounds quid"), ("JPY", "¥ yen"), ("INR", "₹ rupee rupees rs"),
    ("CNY", "yuan rmb"), ("KRW", "₩ won"), ("CHF", "franc francs"), ("TRY", "₺ lira"), ("PLN", "zł zloty"), ("BRL", "r$ real reais"), ("CAD", "c$"), ("AUD", "a$"),
];

/// What the European Central Bank has rates for.
const CODES: &str = "AUD BRL CAD CHF CNY CZK DKK EUR GBP HKD HUF IDR ILS INR ISK JPY KRW MXN MYR NOK NZD PHP PLN RON SEK SGD THB TRY USD ZAR";

fn code(s: &str) -> Option<String> {
    let s = s.trim();
    if let Some(n) = NAMES.iter().find(|n| n.1.split(' ').any(|w| w == s)) {
        return Some(n.0.into());
    }
    CODES.split(' ').find(|c| c.eq_ignore_ascii_case(s)).map(str::to_string)
}

/// "100 usd to eur" → (100, USD, EUR)
fn parse(q: &str) -> Option<(f64, String, String)> {
    let q = q.trim().to_lowercase();
    let (left, to) = [" to ", " in ", " as "].iter().filter_map(|w| q.rsplit_once(w)).next()?;
    let left = left.trim();
    let at = left.find(|c: char| c.is_ascii_digit())?;
    let (n, from) = if at > 0 {
        (&left[at..], &left[..at]) // $5
    } else {
        left.split_at(left.rfind(|c: char| c.is_ascii_digit() || c == ')')? + 1)
    };
    Some((number(n)?, code(from)?, code(to)?))
}

/// `ask`: may go online for the rates if there are none from today.
pub fn convert(q: &str, ask: bool) -> Option<(f64, String)> {
    static RATES: Mutex<Option<serde_json::Value>> = Mutex::new(None);
    static ASKED: Mutex<Option<Instant>> = Mutex::new(None);
    let (n, from, to) = parse(q)?;
    if ask {
        // hourly at most, and a PC that's offline isn't slowed down on every keystroke
        let due = { let mut a = ASKED.lock().unwrap(); let due = a.is_none_or(|t| t.elapsed() > Duration::from_secs(if RATES.lock().unwrap().is_some() { 3600 } else { 30 })); if due { *a = Some(Instant::now()); } due };
        if due {
            if let Some(v) = crate::weather::get("https://api.frankfurter.dev/v1/latest?base=EUR", Duration::from_secs(3600)).ok().filter(|v| v["rates"].is_object()) {
                *RATES.lock().unwrap() = Some(v["rates"].clone());
            }
        }
    }
    let r = RATES.lock().unwrap();
    let rate = |c: &str| if c == "EUR" { Some(1.0) } else { r.as_ref()?[c].as_f64() };
    r.as_ref()?;
    let v = n / rate(&from)? * rate(&to)?;
    let places = if v.abs() < 1.0 { 1e4 } else { 1e2 };
    Some(((v * places).round() / places, to))
}

#[cfg(test)]
mod tests {
    #[test]
    fn understands_money() {
        let p = |q: &str| super::parse(q).map(|(n, a, b)| (n, format!("{a}>{b}")));
        assert_eq!(p("100 usd to eur"), Some((100.0, "USD>EUR".into())));
        assert_eq!(p("$1,250.50 in INR"), Some((1250.5, "USD>INR".into())));
        assert_eq!(p("2*(3+4) pounds in euros"), Some((14.0, "GBP>EUR".into())));
        assert_eq!(p("50€ to $"), Some((50.0, "EUR>USD".into())));
        for q in ["log in to it", "usd to eur", "3 things to do", "5 to 10", "100 usd", "10 min in sec", "5 cats in zzz"] {
            assert_eq!(p(q), None, "{q}");
        }
    }

    /// cargo test live_money -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_money() {
        println!("{:?} {:?}", super::convert("100 usd to inr", true).unwrap(), super::convert("100 eur in gbp", false).unwrap());
    }
}
