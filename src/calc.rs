//! Tiny calculator: + - * / % ^, parentheses, sqrt/sin/cos/tan/log/ln/abs/round/floor/ceil, pi, e.

pub fn eval(s: &str) -> Option<f64> {
    let s = s.trim().trim_end_matches('=').trim();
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

pub fn fmt(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        let s = format!("{:.10}", v);
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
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
        assert_eq!(fmt(7.0 / 2.0), "3.5");
        assert_eq!(fmt(1.0 / 3.0), "0.3333333333");
    }
}
