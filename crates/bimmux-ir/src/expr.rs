//! Unified arithmetic & conditional visibility formula parser/evaluator shared across
//! `bimcraft`, `family_map`, `pack_scene_v03`, and `metrics`.
//!
//! Supports `+`, `-`, `*`, `/`, unary `+`/`-`, parentheses, multi-word / Unicode parameter names
//! (e.g. `Frame Width`, `Ширина проёма`), case-insensitive fallback variable lookup, and functions
//! `min`, `max`, `abs`, `sqrt`, `round`, `floor`, `ceil`, `clamp`.

use serde_json::Value;
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Num(f64),
    Ident(String),
    Plus,
    Minus,
    Star,
    Slash,
    LParen,
    RParen,
    Comma,
}

fn tokenize(s: &str) -> Result<Vec<Tok>, String> {
    let mut out = Vec::new();
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        match c {
            '+' => {
                out.push(Tok::Plus);
                i += 1;
            }
            '-' => {
                out.push(Tok::Minus);
                i += 1;
            }
            '*' => {
                out.push(Tok::Star);
                i += 1;
            }
            '/' => {
                out.push(Tok::Slash);
                i += 1;
            }
            '(' => {
                out.push(Tok::LParen);
                i += 1;
            }
            ')' => {
                out.push(Tok::RParen);
                i += 1;
            }
            ',' => {
                out.push(Tok::Comma);
                i += 1;
            }
            _ => {
                let start = i;
                while i < chars.len()
                    && !matches!(chars[i], '+' | '-' | '*' | '/' | '(' | ')' | ',')
                {
                    i += 1;
                }
                let raw: String = chars[start..i].iter().collect();
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Ok(n) = trimmed.parse::<f64>() {
                    if n.is_finite() {
                        out.push(Tok::Num(n));
                    } else {
                        return Err(format!("non-finite numeric literal '{}'", trimmed));
                    }
                } else {
                    out.push(Tok::Ident(trimmed.to_string()));
                }
            }
        }
    }
    Ok(out)
}

fn find_var_ci(vars: &HashMap<String, f64>, name: &str) -> Option<f64> {
    if let Some(&v) = vars.get(name) {
        return Some(v);
    }
    let lower = name.to_lowercase();
    for (k, &v) in vars {
        if k.to_lowercase() == lower {
            return Some(v);
        }
    }
    None
}

struct Parser<'a> {
    toks: &'a [Tok],
    pos: usize,
    vars: &'a HashMap<String, f64>,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }

    fn parse_expr(&mut self) -> Result<f64, String> {
        let mut lhs = self.parse_term()?;
        while let Some(t) = self.peek() {
            match t {
                Tok::Plus => {
                    self.pos += 1;
                    lhs += self.parse_term()?;
                }
                Tok::Minus => {
                    self.pos += 1;
                    lhs -= self.parse_term()?;
                }
                _ => break,
            }
        }
        Ok(lhs)
    }

    fn parse_term(&mut self) -> Result<f64, String> {
        let mut lhs = self.parse_unary()?;
        while let Some(t) = self.peek() {
            match t {
                Tok::Star => {
                    self.pos += 1;
                    lhs *= self.parse_unary()?;
                }
                Tok::Slash => {
                    self.pos += 1;
                    let rhs = self.parse_unary()?;
                    if rhs.abs() < 1e-12 {
                        return Err("division by zero".to_string());
                    }
                    lhs /= rhs;
                }
                _ => break,
            }
        }
        Ok(lhs)
    }

    fn parse_unary(&mut self) -> Result<f64, String> {
        match self.peek() {
            Some(Tok::Plus) => {
                self.pos += 1;
                self.parse_unary()
            }
            Some(Tok::Minus) => {
                self.pos += 1;
                Ok(-self.parse_unary()?)
            }
            _ => self.parse_primary(),
        }
    }

    fn parse_primary(&mut self) -> Result<f64, String> {
        match self.peek().cloned() {
            Some(Tok::Num(n)) => {
                self.pos += 1;
                Ok(n)
            }
            Some(Tok::LParen) => {
                self.pos += 1;
                let v = self.parse_expr()?;
                match self.peek() {
                    Some(Tok::RParen) => {
                        self.pos += 1;
                        Ok(v)
                    }
                    _ => Err("missing closing ')'".to_string()),
                }
            }
            Some(Tok::Ident(name)) => {
                self.pos += 1;
                if matches!(self.peek(), Some(Tok::LParen)) {
                    self.pos += 1;
                    let mut args = Vec::new();
                    if !matches!(self.peek(), Some(Tok::RParen)) {
                        args.push(self.parse_expr()?);
                        while matches!(self.peek(), Some(Tok::Comma)) {
                            self.pos += 1;
                            args.push(self.parse_expr()?);
                        }
                    }
                    if !matches!(self.peek(), Some(Tok::RParen)) {
                        return Err(format!("missing ')' after function '{}'", name));
                    }
                    self.pos += 1;
                    return match name.to_lowercase().as_str() {
                        "min" if args.len() >= 2 => {
                            Ok(args.into_iter().fold(f64::INFINITY, f64::min))
                        }
                        "max" if args.len() >= 2 => {
                            Ok(args.into_iter().fold(f64::NEG_INFINITY, f64::max))
                        }
                        "abs" if args.len() == 1 => Ok(args[0].abs()),
                        "sqrt" if args.len() == 1 && args[0] >= 0.0 => Ok(args[0].sqrt()),
                        "round" if args.len() == 1 => Ok(args[0].round()),
                        "floor" if args.len() == 1 => Ok(args[0].floor()),
                        "ceil" if args.len() == 1 => Ok(args[0].ceil()),
                        "clamp" if args.len() == 3 => Ok(args[0].clamp(args[1], args[2])),
                        _ => Err(format!(
                            "unsupported function '{}({} args)'",
                            name,
                            args.len()
                        )),
                    };
                }
                find_var_ci(self.vars, &name)
                    .ok_or_else(|| format!("unknown variable '{}'", name))
            }
            other => Err(format!("unexpected token {:?}", other)),
        }
    }
}

/// Evaluate a formula string against `vars`, returning detailed error text on failure.
pub fn eval_formula_str(expr: &str, vars: &HashMap<String, f64>) -> Result<f64, String> {
    let trimmed = expr.trim();
    if trimmed.is_empty() {
        return Err("empty expression".to_string());
    }
    if let Ok(n) = trimmed.parse::<f64>() {
        return if n.is_finite() {
            Ok(n)
        } else {
            Err(format!("non-finite literal '{}'", trimmed))
        };
    }
    let toks = tokenize(trimmed)?;
    if toks.is_empty() {
        return Err("empty expression".to_string());
    }
    let mut parser = Parser {
        toks: &toks,
        pos: 0,
        vars,
    };
    let val = parser.parse_expr()?;
    if parser.pos != toks.len() {
        return Err(format!(
            "unexpected trailing token {:?}",
            toks.get(parser.pos)
        ));
    }
    if !val.is_finite() {
        return Err("non-finite result".to_string());
    }
    Ok(val)
}

/// Evaluate a pure numeric/function expression with no variables.
pub fn eval_arith(expr: &str) -> Option<f64> {
    let empty = HashMap::new();
    eval_formula_str(expr, &empty).ok()
}

/// Evaluate a JSON number or formula string value against `vars`.
pub fn eval_formula_val(val: Option<&Value>, vars: &HashMap<String, f64>) -> Option<f64> {
    let v = val?;
    if let Some(n) = v.as_f64() {
        return n.is_finite().then_some(n);
    }
    let s = v.as_str()?;
    eval_formula_str(s, vars).ok()
}

/// Evaluate a conditional visibility expression (`true`/`false` or numeric comparison `<=`, `>=`, `!=`, `==`, `<`, `>`).
pub fn eval_visible_cond(val: Option<&Value>, vars: &HashMap<String, f64>) -> bool {
    let Some(v) = val else {
        return true;
    };
    if let Some(b) = v.as_bool() {
        return b;
    }
    let Some(s) = v.as_str() else {
        return true;
    };
    let trimmed = s.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("true") {
        return true;
    }
    if trimmed.eq_ignore_ascii_case("false") {
        return false;
    }
    for op in ["<=", ">=", "!=", "==", "<", ">"] {
        if let Some(idx) = trimmed.find(op) {
            let lhs = eval_formula_str(&trimmed[..idx], vars).ok();
            let rhs = eval_formula_str(&trimmed[idx + op.len()..], vars).ok();
            if let (Some(a), Some(b)) = (lhs, rhs) {
                return match op {
                    "<=" => a <= b + 1e-6,
                    ">=" => a >= b - 1e-6,
                    "!=" => (a - b).abs() > 1e-6,
                    "==" => (a - b).abs() <= 1e-6,
                    "<" => a < b - 1e-6,
                    ">" => a > b + 1e-6,
                    _ => true,
                };
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unified_formula_supports_functions_and_multiword_cyrillic_vars() {
        let mut vars = HashMap::new();
        vars.insert("Width".to_string(), 900.0);
        vars.insert("Frame Width".to_string(), 50.0);
        vars.insert("Ширина проёма".to_string(), 1200.0);

        assert_eq!(eval_formula_str("min(Width, 800) + Frame Width", &vars).unwrap(), 850.0);
        assert_eq!(eval_formula_str("max(Frame Width * 2, 80)", &vars).unwrap(), 100.0);
        assert_eq!(eval_formula_str("Ширина проёма - 2 * frame width", &vars).unwrap(), 1100.0);
        assert_eq!(eval_arith("abs(-12) + sqrt(16) + clamp(25, 0, 10)").unwrap(), 26.0);
        assert!(eval_visible_cond(Some(&Value::String("Width >= 900".into())), &vars));
        assert!(!eval_visible_cond(Some(&Value::String("Width < 900".into())), &vars));
    }
}
