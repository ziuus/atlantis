//! Pure arithmetic evaluator for the launcher; calculations use f64 precision.
pub(crate) fn eval_math(expr: &str) -> Option<String> {
    let clean: String = expr.chars().filter(|c| !c.is_whitespace()).collect();
    if clean.is_empty()
        || !clean
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | '*' | '/' | '.'))
        || !clean.chars().any(|c| matches!(c, '+' | '-' | '*' | '/'))
    {
        return None;
    }
    let val = eval_expr_add_sub(&clean)?;
    if val.is_finite() {
        if val == 0.0 {
            Some("0".into())
        } else if val.abs() > 9_007_199_254_740_992.0 {
            // Beyond f64's consecutive-integer range use shortest scientific
            // notation rather than a clamped integer or long spurious digits.
            Some(format!("{val:e}"))
        } else if val.fract() == 0.0 {
            Some(format!("{val:.0}"))
        } else {
            let rounded = format!("{val:.4}");
            let display = rounded.trim_end_matches('0').trim_end_matches('.');
            // A nonzero result should not be displayed as zero merely
            // because the ordinary four-decimal display cannot represent it.
            if display == "0" || display == "-0" {
                Some(format!("{val:e}"))
            } else {
                Some(display.to_string())
            }
        }
    } else {
        None
    }
}

fn eval_expr_add_sub(s: &str) -> Option<f64> {
    let mut terms = Vec::new();
    let mut ops = Vec::new();
    let mut start = 0usize;
    let bytes = s.as_bytes();
    for i in 0..bytes.len() {
        // A sign immediately after another operator is unary and belongs
        // to the next factor (for example 2*-3 or 8/-4).
        if (bytes[i] == b'+' || bytes[i] == b'-')
            && i > start
            && (bytes[i - 1].is_ascii_digit() || bytes[i - 1] == b'.')
        {
            terms.push(eval_expr_mul_div(&s[start..i])?);
            ops.push(bytes[i]);
            start = i + 1;
        }
    }
    terms.push(eval_expr_mul_div(&s[start..])?);
    let mut acc = terms[0];
    for (idx, &op) in ops.iter().enumerate() {
        if op == b'+' {
            acc += terms[idx + 1];
        } else {
            acc -= terms[idx + 1];
        }
    }
    Some(acc)
}

fn eval_expr_mul_div(s: &str) -> Option<f64> {
    let mut factors = Vec::new();
    let mut ops = Vec::new();
    let mut start = 0usize;
    let bytes = s.as_bytes();
    for i in 0..bytes.len() {
        if (bytes[i] == b'*' || bytes[i] == b'/') && i > start {
            factors.push(s[start..i].parse::<f64>().ok()?);
            ops.push(bytes[i]);
            start = i + 1;
        }
    }
    factors.push(s[start..].parse::<f64>().ok()?);
    let mut acc = factors[0];
    for (idx, &op) in ops.iter().enumerate() {
        if op == b'*' {
            acc *= factors[idx + 1];
        } else {
            if factors[idx + 1] == 0.0 {
                return None;
            }
            acc /= factors[idx + 1];
        }
    }
    Some(acc)
}

#[cfg(test)]
mod tests {
    use super::eval_math;

    #[test]
    fn ordinary_precedence_and_left_association() {
        assert_eq!(eval_math("2 + 3 * 4").as_deref(), Some("14"));
        assert_eq!(eval_math("8 / 4 / 2").as_deref(), Some("1"));
        assert_eq!(eval_math("9 - 3 - 2").as_deref(), Some("4"));
        assert_eq!(eval_math("1 / 3").as_deref(), Some("0.3333"));
    }

    #[test]
    fn signed_multiplication_and_division() {
        assert_eq!(eval_math("2 * -3").as_deref(), Some("-6"));
        assert_eq!(eval_math("8 / -4").as_deref(), Some("-2"));
        assert_eq!(eval_math("-2 * +3 + 7").as_deref(), Some("1"));
        assert_eq!(eval_math("2 - -3").as_deref(), Some("5"));
    }

    #[test]
    fn finite_large_result_is_not_saturated_to_i64() {
        assert_eq!(
            eval_math("10000000000000000000 + 0").as_deref(),
            Some("1e19")
        );
        assert_eq!(
            eval_math("-10000000000000000000 + 0").as_deref(),
            Some("-1e19")
        );
    }

    #[test]
    fn nonzero_small_results_are_not_displayed_as_zero() {
        assert_eq!(eval_math("1 / 100000").as_deref(), Some("1e-5"));
        assert_eq!(eval_math("-1 / 100000").as_deref(), Some("-1e-5"));
        assert_eq!(
            eval_math("1 / 0.0000000000001").as_deref(),
            Some("10000000000000")
        );
    }

    #[test]
    fn malformed_or_nonfinite_input_returns_no_result() {
        for expr in [
            "", "2", "2**3", "2/", "2/0", "2/-0", "1.2.3+4", "hello", "2*(3+4)",
        ] {
            assert_eq!(eval_math(expr), None, "unexpected result for {expr}");
        }
        let overflow = format!("{} * 10", "9".repeat(308));
        assert_eq!(eval_math(&overflow), None);
    }

    #[test]
    fn zero_has_canonical_display() {
        assert_eq!(eval_math("1 - 1").as_deref(), Some("0"));
        assert_eq!(eval_math("-0.0 + 0").as_deref(), Some("0"));
    }
}
