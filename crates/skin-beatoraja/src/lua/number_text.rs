use std::fmt::Write as _;

use skin_model::present::Val;

use super::residual::{Paid, Text};

pub(crate) const NUMBER_TEXT_MAX: usize = 24;

const PRECISION: usize = 14;

pub(crate) fn number_text(paid: Paid, v: Val) -> Option<String> {
    if matches!(v, Val::Nil | Val::Bool(_)) {
        return None;
    }
    paid.text(NUMBER_TEXT_MAX, |out| {
        match v {
            Val::Nil | Val::Bool(_) => None,
            Val::Int(n) => write!(out, "{n}").ok(),
            Val::Float(f) if f.is_nan() => {
                out.push_str("nan");
                Some(())
            }
            Val::Float(f) if f.is_infinite() => {
                out.push_str(if f > 0.0 { "inf" } else { "-inf" });
                Some(())
            }
            Val::Float(f) => match whole(f) {
                Some(n) => write!(out, "{n}").ok(),
                None => general(f, out),
            },
        }
        .ok_or(())
    })
    .ok()
}

fn whole(f: f64) -> Option<i64> {
    // Both bounds are powers of two, so exact as doubles.
    const LOW: f64 = -9_223_372_036_854_775_808.0;
    (f.fract() == 0.0 && (LOW..-LOW).contains(&f)).then(|| {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "a whole value inside the i64 range, converted exactly"
        )]
        let n = f as i64;
        n
    })
}

fn general(f: f64, out: &mut Text) -> Option<()> {
    let sci = format!("{:.*e}", PRECISION - 1, f);
    let (mantissa, exp) = sci.split_once('e')?;
    let exp: i32 = exp.parse().ok()?;
    let (negative, mantissa) = match mantissa.strip_prefix('-') {
        Some(m) => (true, m),
        None => (false, mantissa),
    };
    let digits: Vec<u8> = mantissa.bytes().filter(u8::is_ascii_digit).collect();
    let used = digits.iter().rposition(|&d| d != b'0').map_or(1, |i| i + 1);
    let digits = digits.get(..used)?;
    if negative {
        out.push('-');
    }
    if (-4..i32::try_from(PRECISION).ok()?).contains(&exp) {
        if exp < 0 {
            out.push_str("0.");
            for _ in 0..(-exp - 1) {
                out.push('0');
            }
            digits.iter().for_each(|&d| out.push(char::from(d)));
        } else {
            let int = usize::try_from(exp).ok()?.saturating_add(1);
            for i in 0..int.max(used) {
                if i == int {
                    out.push('.');
                }
                out.push(char::from(digits.get(i).copied().unwrap_or(b'0')));
            }
        }
    } else {
        let (first, rest) = digits.split_first()?;
        out.push(char::from(*first));
        if !rest.is_empty() {
            out.push('.');
            rest.iter().for_each(|&d| out.push(char::from(d)));
        }
        write!(
            out,
            "e{}{:02}",
            if exp < 0 { '-' } else { '+' },
            exp.unsigned_abs()
        )
        .ok()?;
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::{NUMBER_TEXT_MAX, Val};
    use crate::lua::callback::Analysis;
    use crate::lua::residual::charge;

    fn number_text(v: Val) -> Option<String> {
        let an = Analysis::default();
        let paid = charge(&an, "number text", 24).unwrap_or_else(|_| panic!("refused"));
        super::number_text(paid, v)
    }

    fn value(s: &str) -> Val {
        if let Some(n) = s.strip_prefix("int:") {
            Val::Int(n.parse().expect("a decimal integer"))
        } else if let Some(h) = s.strip_prefix("f64:") {
            Val::Float(f64::from_bits(
                u64::from_str_radix(h, 16).expect("hex bits"),
            ))
        } else {
            panic!("an unknown value column: {s}")
        }
    }

    #[test]
    fn number_text_follows_the_shared_rows() {
        let rows = include_str!("../../tests/number_text.txt");
        let mut n = 0;
        for line in rows
            .lines()
            .filter(|l| !l.starts_with('#') && !l.is_empty())
        {
            let cols: Vec<&str> = line.split('\t').collect();
            let [lua, rust, text] = cols[..] else {
                panic!("a row of three columns: {line}");
            };
            let got = number_text(value(rust)).expect("a number writes a text");
            assert_eq!(got, text, "the row {lua}");
            assert!(got.len() <= NUMBER_TEXT_MAX, "the row {lua} fits");
            n += 1;
        }
        assert_eq!(n, 21, "every row read");
        assert_eq!(number_text(Val::Nil), None);
        assert_eq!(number_text(Val::Bool(true)), None);
    }
}
