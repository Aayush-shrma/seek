//! Tiny calculator: + - * / % ^, parentheses, sqrt/sin/cos/tan/log/ln/abs/round/floor/ceil, pi, e,
//! "20% of 50", "20% off 50" and unit conversion ("10 km in miles").

pub fn eval(s: &str) -> Option<f64> {
    // every open bracket is a call deeper: a long pasted run of them would overflow the stack and end Seek
    if s.len() > 1000 || dashed(s.trim()) {
        return None;
    }
    let s = s.to_lowercase();
    let s = s.trim().trim_end_matches('=').trim();
    if let Some((p, of)) = s.split_once("% of ").or_else(|| s.split_once("% off ")) {
        let (p, of) = (number(p)?, number(of)?);
        return Some(if s.contains("% off ") { of - of * p / 100.0 } else { of * p / 100.0 }).filter(|v| v.is_finite());
    }
    // only fire for things that look like math, not plain numbers or words
    let mathy = s.chars().any(|c| "+-*/^%(".contains(c)) || s.contains("pi");
    if !mathy || !s.chars().any(|c| c.is_ascii_digit() || c == 'p' || c == 'e') {
        return None;
    }
    let mut p = P { s: s.as_bytes(), i: 0 };
    let v = p.expr()?;
    p.ws();
    (p.i == p.s.len() && v.is_finite()).then_some(v)
}

/// A date or phone number (2024-01-15, 555-123-4567), not a sum. With spaces or `=` it's a sum again.
fn dashed(s: &str) -> bool {
    let parts: Vec<&str> = s.split('-').collect();
    if parts.len() < 2 || !parts.iter().all(|p| !p.is_empty() && p.bytes().all(|c| c.is_ascii_digit())) {
        return false;
    }
    let len: Vec<usize> = parts.iter().map(|p| p.len()).collect();
    let upto = |i: usize, max: u32| parts[i].parse().is_ok_and(|n: u32| (1..=max).contains(&n));
    parts.iter().any(|p| p.len() > 1 && p.starts_with('0'))
        || match len[..] {
            [4, _, _] => upto(1, 12) && upto(2, 31),
            [_, _, 4] if len[0] < 3 => upto(0, 31) && upto(1, 31),
            [3, 3, 4] | [_, 3, 3, 4] => true,
            _ => false,
        }
}

pub fn fmt(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        let s = format!("{:.10}", v);
        let s = s.trim_end_matches('0').trim_end_matches('.');
        if s == "-0" { "0".into() } else { s.into() }
    }
}

/// A plain number or a sum.
pub fn number(s: &str) -> Option<f64> {
    let s = s.trim().replace(',', "");
    s.parse().ok().filter(|v: &f64| v.is_finite()).or_else(|| eval(&s))
}

/// (kind, size in the kind's base unit, names; the first is shown)
const UNITS: &[(u8, f64, &str)] = &[
    (b'l', 0.001, "mm millimeter millimeters millimetre millimetres"),
    (b'l', 0.01, "cm centimeter centimeters centimetre centimetres"),
    (b'l', 1.0, "m meter meters metre metres"),
    (b'l', 1000.0, "km kilometer kilometers kilometre kilometres"),
    (b'l', 0.0254, "in inch inches"),
    (b'l', 0.3048, "ft foot feet"),
    (b'l', 0.9144, "yd yard yards"),
    (b'l', 1609.344, "mi mile miles"),
    (b'w', 0.001, "mg milligram milligrams"),
    (b'w', 1.0, "g gram grams"),
    (b'w', 1000.0, "kg kgs kilo kilos kilogram kilograms"),
    (b'w', 1_000_000.0, "t tonne tonnes"),
    (b'w', 28.349523125, "oz ounce ounces"),
    (b'w', 453.59237, "lb lbs pound pounds"),
    (b'w', 6350.29318, "st stone"),
    (b'v', 1.0, "ml milliliter milliliters millilitre millilitres"),
    (b'v', 1000.0, "l liter liters litre litres"),
    (b'v', 4.92892159375, "tsp teaspoon teaspoons"),
    (b'v', 14.78676478125, "tbsp tablespoon tablespoons"),
    (b'v', 236.5882365, "cup cups"),
    (b'v', 473.176473, "pt pint pints"),
    (b'v', 3785.411784, "gal gallon gallons"),
    (b't', 0.001, "ms millisecond milliseconds"),
    (b't', 1.0, "s sec secs second seconds"),
    (b't', 60.0, "min mins minute minutes"),
    (b't', 3600.0, "h hr hrs hour hours"),
    (b't', 86400.0, "d day days"),
    (b't', 604800.0, "wk week weeks"),
    (b't', 31_557_600.0, "yr year years"),
    // 1024, like Windows counts file sizes
    (b'd', 1.0, "B byte bytes"),
    (b'd', 1024.0, "KB kilobyte kilobytes"),
    (b'd', 1_048_576.0, "MB megabyte megabytes"),
    (b'd', 1_073_741_824.0, "GB gigabyte gigabytes"),
    (b'd', 1_099_511_627_776.0, "TB terabyte terabytes"),
    (b's', 1.0, "km/h kmh kph"),
    (b's', 1.609344, "mph"),
    (b's', 3.6, "m/s mps"),
    (b's', 1.852, "kn knot knots"),
    // temperatures: the size is unused, see `convert`
    (b'c', 0.0, "°C c celsius"),
    (b'c', 0.0, "°F f fahrenheit"),
    (b'c', 0.0, "K kelvin"),
];

/// "10 km in miles" → (6.21371, "mi")
pub fn convert(s: &str) -> Option<(f64, &'static str)> {
    let s = s.trim().to_lowercase();
    let (left, to) = [" to ", " in ", " as "].iter().filter_map(|w| s.rsplit_once(w)).next()?;
    let (n, from) = left.split_at(left.find(|c: char| c.is_alphabetic() || c == '°')?);
    let unit = |u: &str| UNITS.iter().find(|x| x.2.split(' ').any(|n| n.to_lowercase() == u.trim()));
    let (n, from, to) = (number(n)?, unit(from)?, unit(to)?);
    let sym = |u: &'static str| u.split(' ').next().unwrap_or(u);
    if from.0 != to.0 {
        return None;
    }
    let v = if from.0 == b'c' {
        let c = match sym(from.2) { "°F" => (n - 32.0) / 1.8, "K" => n - 273.15, _ => n };
        match sym(to.2) { "°F" => c * 1.8 + 32.0, "K" => c + 273.15, _ => c }
    } else {
        n * from.1 / to.1
    };
    if !v.is_finite() {
        return None;
    }
    // 6 significant digits, at least 2 decimals
    let digits = if v == 0.0 { 2 } else { (5 - v.abs().log10().floor() as i32).clamp(2, 10) };
    Some((format!("{v:.*}", digits as usize).parse().ok()?, sym(to.2)))
}

struct P<'a> {
    s: &'a [u8],
    i: usize,
}

impl P<'_> {
    fn ws(&mut self) {
        while self.s.get(self.i).is_some_and(|c| c.is_ascii_whitespace()) {
            self.i += 1;
        }
    }
    fn eat(&mut self, c: u8) -> bool {
        self.ws();
        if self.s.get(self.i) == Some(&c) {
            self.i += 1;
            true
        } else {
            false
        }
    }
    fn expr(&mut self) -> Option<f64> {
        let mut v = self.term()?;
        loop {
            if self.eat(b'+') {
                v += self.term()?;
            } else if self.eat(b'-') {
                v -= self.term()?;
            } else {
                return Some(v);
            }
        }
    }
    fn term(&mut self) -> Option<f64> {
        let mut v = self.unary()?;
        loop {
            if self.eat(b'*') || self.eat(b'x') {
                v *= self.unary()?;
            } else if self.eat(b'/') {
                v /= self.unary()?;
            } else if self.eat(b'%') {
                v %= self.unary()?;
            } else {
                return Some(v);
            }
        }
    }
    fn unary(&mut self) -> Option<f64> {
        if self.eat(b'-') {
            return Some(-self.unary()?);
        }
        if self.eat(b'+') {
            return self.unary();
        }
        let b = self.atom()?;
        if self.eat(b'^') {
            return Some(b.powf(self.unary()?)); // right-assoc: 2^3^2 = 2^9
        }
        Some(b)
    }
    fn atom(&mut self) -> Option<f64> {
        self.ws();
        if self.eat(b'(') {
            let v = self.expr()?;
            return self.eat(b')').then_some(v);
        }
        let start = self.i;
        let c = *self.s.get(self.i)?;
        if c.is_ascii_digit() || c == b'.' {
            while self.s.get(self.i).is_some_and(|c| c.is_ascii_digit() || *c == b'.' || *c == b'_') {
                self.i += 1;
            }
            let t: String = std::str::from_utf8(&self.s[start..self.i]).ok()?.replace('_', "");
            return t.parse().ok();
        }
        while self.s.get(self.i).is_some_and(|c| c.is_ascii_alphabetic()) {
            self.i += 1;
        }
        let name = std::str::from_utf8(&self.s[start..self.i]).ok()?;
        match name {
            "pi" => return Some(std::f64::consts::PI),
            "e" => return Some(std::f64::consts::E),
            _ => {}
        }
        let f: fn(f64) -> f64 = match name {
            "sqrt" => f64::sqrt,
            "sin" => f64::sin,
            "cos" => f64::cos,
            "tan" => f64::tan,
            "log" => f64::log10,
            "ln" => f64::ln,
            "abs" => f64::abs,
            "round" => f64::round,
            "floor" => f64::floor,
            "ceil" => f64::ceil,
            _ => return None,
        };
        if !self.eat(b'(') {
            return None;
        }
        let v = self.expr()?;
        self.eat(b')').then(|| f(v))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn calc() {
        assert_eq!(eval("2*(3+4)"), Some(14.0));
        assert_eq!(eval("-2^2"), Some(-4.0));
        assert_eq!(eval("2^3^2"), Some(512.0));
        assert_eq!(eval("10 % 4 ="), Some(2.0));
        assert_eq!(eval("sqrt(16)+1"), Some(5.0));
        assert_eq!(eval("1_000 * 3"), Some(3000.0));
        assert_eq!(eval("42"), None);
        assert_eq!(eval("chrome"), None);
        assert_eq!(eval("my-file"), None);
        assert_eq!(eval("1/0"), None);
        assert_eq!(eval("20% of 50"), Some(10.0));
        assert_eq!(eval("25% off 1,200"), Some(900.0));
        assert_eq!(eval("best% of us"), None);
        assert_eq!(eval("1e308% of 1e308"), None);
        for s in ["2024-01-15", "15-1-2024", "10-05", "555-123-4567", "1-800-555-1234"] {
            assert_eq!(eval(s), None, "{s} is a date or a phone number");
        }
        assert_eq!((eval("100-20"), eval("10-2-3"), eval("2024-1-15="), eval("2024 - 1 - 15")), (Some(80.0), Some(5.0), Some(2008.0), Some(2008.0)));
        assert_eq!(eval(&format!("{}1{}", "(".repeat(499), ")".repeat(499))), Some(1.0));
        assert_eq!((eval(&"(".repeat(100_000)), eval(&"-".repeat(100_000)), convert(&format!("{}1 km in m", "(".repeat(100_000)))), (None, None, None));
        assert_eq!((eval("1000-20-30"), eval("5000-200-300")), (Some(950.0), Some(4500.0)), "no such date");
        assert_eq!(fmt(-1e-16), "0");
        assert_eq!(fmt(7.0 / 2.0), "3.5");
        assert_eq!(fmt(1.0 / 3.0), "0.3333333333");
    }

    #[test]
    fn units() {
        assert_eq!(convert("10 km in miles"), Some((6.21371, "mi")));
        assert_eq!(convert("5 in in cm"), Some((12.7, "cm")));
        assert_eq!(convert("72F to c"), Some((22.2222, "°C")));
        assert_eq!(convert("-40 °c to f"), Some((-40.0, "°F")));
        assert_eq!(convert("2*3 ft to in"), Some((72.0, "in")));
        assert_eq!(convert("1.5 GB to mb"), Some((1536.0, "MB")));
        assert_eq!(convert("1,000 g to kg"), Some((1.0, "kg")));
        assert_eq!(convert("10 km in kg"), None, "different kinds");
        assert_eq!(convert("made in m"), None);
        assert_eq!(convert(&format!("1{} km to mm", "0".repeat(308))), None, "too big");
        assert_eq!(convert("how to c"), None);
    }
}
