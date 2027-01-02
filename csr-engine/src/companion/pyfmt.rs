/// Python round() uses ties to even; format! follows the same rule for a
/// binary float at a fixed precision (including values such as 2.675).
pub fn round(value: f64) -> f64 {
    value.round_ties_even()
}
pub fn fixed(value: f64, digits: usize) -> String {
    format!("{value:.digits$}")
}
pub fn general(value: f64) -> String {
    if value == 0. {
        return if value.is_sign_negative() {
            "-0".into()
        } else {
            "0".into()
        };
    }
    if !value.is_finite() {
        return if value.is_nan() {
            "nan".into()
        } else if value.is_sign_negative() {
            "-inf".into()
        } else {
            "inf".into()
        };
    }
    let scientific = format!("{value:.5e}");
    let (mant, exponent) = scientific.split_once('e').unwrap();
    let exp = exponent.parse::<i32>().unwrap();
    let digits = 6;
    let rounded = if exp < -4 || exp >= digits {
        format!(
            "{}e{:+03}",
            mant.trim_end_matches('0').trim_end_matches('.'),
            exp
        )
    } else {
        format!("{:.*}", (digits - 1 - exp).max(0) as usize, value)
    };
    if rounded.contains('e') {
        rounded
    } else if rounded.contains('.') {
        rounded.trim_end_matches('0').trim_end_matches('.').into()
    } else {
        rounded
    }
}
pub fn short(n: f64) -> String {
    for (size, unit) in [(1e9, "B"), (1e6, "M"), (1e3, "k")] {
        if n >= size {
            let v = n / size;
            let s = fixed(v, usize::from(v < 10.));
            return format!(
                "{}{unit}",
                if v < 10. {
                    s.trim_end_matches('0').trim_end_matches('.')
                } else {
                    &s
                }
            );
        }
    }
    format!("{}", n as i64)
}
