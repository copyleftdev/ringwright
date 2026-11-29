//! Parameter expressions: numbers, parameter names, + - * / and parentheses,
//! the constant `pi`, and the functions sqrt, abs, sin, cos, tan, asin, acos
//! and atan. Angles are in degrees, as angle parameters are.
//!
//! Evaluated with two explicit stacks, not by recursive descent, so an
//! expression can never exhaust the call stack. Length and nesting are bounded
//! by `limits`.

use crate::limits::{EXPRESSION_BYTES_MAX, EXPRESSION_DEPTH_MAX};

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Num(f64),
    Name(String),
    Op(char),
}

fn tokenize(src: &str) -> Result<Vec<Tok>, String> {
    if src.len() > EXPRESSION_BYTES_MAX {
        return Err(format!(
            "expression is {} bytes, above the limit of {EXPRESSION_BYTES_MAX}",
            src.len()
        ));
    }
    let chars: Vec<char> = src.chars().collect();
    let at = |i: usize| chars.get(i).copied();
    let mut i = 0;
    let mut out = Vec::new();
    while let Some(c) = at(i) {
        let start = i;
        if c.is_whitespace() {
            i += 1;
        } else if c.is_ascii_digit() || (c == '.' && at(i + 1).is_some_and(|d| d.is_ascii_digit()))
        {
            while at(i).is_some_and(|d| d.is_ascii_digit() || d == '.') {
                i += 1;
            }
            let text: String = chars.iter().skip(start).take(i - start).collect();
            out.push(Tok::Num(text.parse().map_err(|_| format!("bad number {text:?}"))?));
        } else if c.is_ascii_alphabetic() || c == '_' {
            while at(i).is_some_and(|d| d.is_ascii_alphanumeric() || d == '_' || d == '.') {
                i += 1;
            }
            out.push(Tok::Name(chars.iter().skip(start).take(i - start).collect()));
        } else if "+-*/()".contains(c) {
            out.push(Tok::Op(c));
            i += 1;
        } else {
            return Err(format!("unexpected character {c:?}"));
        }
        assert!(i > start, "the tokenizer always advances");
    }
    Ok(out)
}

/// The functions an expression may call, each with the operator that stands
/// for it on the operator stack.
const FUNCTIONS: &[(&str, char)] = &[
    ("sqrt", 'q'),
    ("abs", 'a'),
    ("sin", 's'),
    ("cos", 'c'),
    ("tan", 't'),
    ("asin", 'S'),
    ("acos", 'C'),
    ("atan", 'T'),
];

fn function(name: &str) -> Option<char> {
    FUNCTIONS.iter().find(|(n, _)| *n == name).map(|(_, op)| *op)
}

/// Parameter names an expression reads: every name that is not a function
/// being called or the constant `pi`.
pub fn dependencies(src: &str) -> Result<Vec<String>, String> {
    let tokens = tokenize(src)?;
    let mut out = Vec::new();
    for (i, t) in tokens.iter().enumerate() {
        let called = tokens.get(i + 1) == Some(&Tok::Op('('));
        if let Tok::Name(n) = t {
            if n != "pi" && !called {
                out.push(n.clone());
            }
        }
    }
    Ok(out)
}

/// Binding strength. `n` is unary minus and binds tightest.
fn precedence(op: char) -> u8 {
    match op {
        '+' | '-' => 1,
        '*' | '/' => 2,
        _ => 3,
    }
}

/// Applies the operator on top of `ops` to the top of `values`.
fn apply(op: char, values: &mut Vec<f64>) -> Result<(), String> {
    let underflow = || "operator without an operand".to_string();
    let right = values.pop().ok_or_else(underflow)?;
    let one = match op {
        'n' => Some(-right),
        'q' => Some(right.sqrt()),
        'a' => Some(right.abs()),
        's' => Some(right.to_radians().sin()),
        'c' => Some(right.to_radians().cos()),
        't' => Some(right.to_radians().tan()),
        'S' => Some(right.asin().to_degrees()),
        'C' => Some(right.acos().to_degrees()),
        'T' => Some(right.atan().to_degrees()),
        _ => None,
    };
    if let Some(value) = one {
        values.push(value);
        return Ok(());
    }
    let left = values.pop().ok_or_else(underflow)?;
    values.push(match op {
        '+' => left + right,
        '-' => left - right,
        '*' => left * right,
        '/' => left / right,
        other => return Err(format!("unexpected operator {other:?}")),
    });
    Ok(())
}

/// Pops and applies operators down to the nearest open parenthesis, which is
/// removed. Fails when there is none.
fn close_parenthesis(ops: &mut Vec<char>, values: &mut Vec<f64>) -> Result<(), String> {
    while let Some(op) = ops.pop() {
        if op == '(' {
            // A function applies to the parenthesis that follows its name.
            if let Some(f) = ops.last().copied().filter(|f| FUNCTIONS.iter().any(|(_, c)| c == f)) {
                ops.pop();
                apply(f, values)?;
            }
            return Ok(());
        }
        apply(op, values)?;
    }
    Err("unbalanced )".into())
}

pub fn evaluate(src: &str, lookup: &dyn Fn(&str) -> Option<f64>) -> Result<f64, String> {
    let mut values: Vec<f64> = Vec::new();
    let mut ops: Vec<char> = Vec::new();
    let mut depth = 0usize;
    // True where the grammar wants a number, a name, a unary minus or `(`.
    let mut want_operand = true;
    let tokens = tokenize(src)?;
    for (i, tok) in tokens.iter().cloned().enumerate() {
        let called = tokens.get(i + 1) == Some(&Tok::Op('('));
        match (tok, want_operand) {
            (Tok::Num(n), true) => {
                values.push(n);
                want_operand = false;
            }
            (Tok::Name(n), true) if called => {
                let known: Vec<&str> = FUNCTIONS.iter().map(|(n, _)| *n).collect();
                let f = function(&n).ok_or_else(|| {
                    format!("unknown function {n:?}; the functions are {}", known.join(", "))
                })?;
                ops.push(f);
            }
            (Tok::Name(n), true) => {
                let value = lookup(&n).or((n == "pi").then_some(std::f64::consts::PI));
                values.push(value.ok_or_else(|| format!("unknown parameter {n:?}"))?);
                want_operand = false;
            }
            (Tok::Op('-'), true) => ops.push('n'),
            (Tok::Op('('), true) => {
                depth += 1;
                if depth > EXPRESSION_DEPTH_MAX {
                    return Err(format!(
                        "parentheses nest deeper than the limit of {EXPRESSION_DEPTH_MAX}"
                    ));
                }
                ops.push('(');
            }
            (Tok::Op(')'), false) => {
                close_parenthesis(&mut ops, &mut values)?;
                depth -= 1;
            }
            (Tok::Op(c @ ('+' | '-' | '*' | '/')), false) => {
                while let Some(top) =
                    ops.last().copied().filter(|t| *t != '(' && precedence(*t) >= precedence(c))
                {
                    ops.pop();
                    apply(top, &mut values)?;
                }
                ops.push(c);
                want_operand = true;
            }
            (other, _) => return Err(format!("unexpected token {other:?} in {src:?}")),
        }
    }
    if want_operand {
        return Err("unexpected end of expression".into());
    }
    while let Some(op) = ops.pop() {
        if op == '(' {
            return Err("missing )".into());
        }
        apply(op, &mut values)?;
    }
    match values.as_slice() {
        [v] => Ok(*v),
        _ => Err(format!("malformed expression {src:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evaluates_with_precedence_and_names() {
        let look = |n: &str| (n == "plate.width").then_some(120.0);
        assert_eq!(evaluate("plate.width / 2 - (3 + 1) * 2", &look), Ok(52.0));
        assert_eq!(evaluate("-plate.width", &look), Ok(-120.0));
        assert!(evaluate("nope + 1", &look).is_err());
        assert!(evaluate("1 +", &look).is_err());
        assert_eq!(dependencies("a.b * (c - 2)").unwrap(), vec!["a.b", "c"]);
        // Functions, in degrees, and pi.
        let near = |src: &str, want: f64| {
            let got = evaluate(src, &look).unwrap();
            assert!((got - want).abs() < 1e-12, "{src}: {got}");
        };
        near("sqrt(plate.width + 24)", 12.0);
        near("2 * cos(60) + sin(30) - tan(45)", 0.5);
        near("atan(1) + asin(0.5) + acos(0.5)", 135.0);
        near("abs(-3) * pi", 3.0 * std::f64::consts::PI);
        near("-sqrt((1 + 3) * 4)", -4.0);
        assert!(evaluate("root(4)", &look).unwrap_err().contains("unknown function"));
        assert!(evaluate("sqrt 4", &look).is_err());
        assert_eq!(dependencies("sqrt(a) * pi + cos(b.c)").unwrap(), vec!["a", "b.c"]);
    }

    #[test]
    fn unary_minus_and_left_associativity() {
        let none = |_: &str| None;
        assert_eq!(evaluate("8 - 3 - 2", &none), Ok(3.0));
        assert_eq!(evaluate("8 / 4 / 2", &none), Ok(1.0));
        assert_eq!(evaluate("-2 * -3", &none), Ok(6.0));
        assert_eq!(evaluate("--2", &none), Ok(2.0));
        assert_eq!(evaluate("-(1 + 2) * 3", &none), Ok(-9.0));
        assert_eq!(evaluate("2 - -(3)", &none), Ok(5.0));
    }

    #[test]
    fn malformed_input_is_an_error_never_a_panic() {
        let none = |_: &str| None;
        for bad in [
            "", "(", ")", "()", "1 2", "1 + * 2", "(1", "1)", "*", "-", "1 +", "((1)", "1 $ 2",
            "1..2",
        ] {
            assert!(evaluate(bad, &none).is_err(), "{bad:?} should be rejected");
        }
    }

    #[test]
    fn nesting_and_length_are_bounded() {
        let none = |_: &str| None;
        let nested = |n: usize| format!("{}1{}", "(".repeat(n), ")".repeat(n));
        assert_eq!(evaluate(&nested(EXPRESSION_DEPTH_MAX), &none), Ok(1.0));
        assert!(evaluate(&nested(EXPRESSION_DEPTH_MAX + 1), &none).unwrap_err().contains("limit"));
        let long = "1+".repeat(EXPRESSION_BYTES_MAX) + "1";
        assert!(evaluate(&long, &none).unwrap_err().contains("limit"));
    }
}
