//! The two form layouts share the same editor and expression environment.
//! Protocol reference: https://github.com/KettuAI/Kettu/blob/main/src/renderer/src/features/session/reply-cards/read-fields.ts
use super::{HashMap, ReplyCard};

pub(super) enum Control {
    Text,
    Number(f64),
    Range { min: f32, max: f32, step: f32 },
    Toggle,
    Options(Vec<String>),
}

pub(super) struct Field {
    pub name: String,
    pub key: String,
    pub value: String,
    pub unit: String,
    pub control: Control,
}

pub(super) fn switch(value: &str) -> Option<bool> {
    match value.to_lowercase().as_str() {
        "on" | "true" | "yes" | "开" | "开启" | "是" => Some(true),
        "off" | "false" | "no" | "关" | "关闭" | "否" => Some(false),
        _ => None,
    }
}

fn range(text: &str) -> Option<(Control, &str)> {
    let (lo, rest) = text.split_once("..")?;
    let min: f32 = lo.trim().parse().ok()?;
    let part = |s: char| !s.is_ascii_digit() && !matches!(s, '.' | '-' | '+');
    let rest = rest.trim_start();
    let (hi, rest) = rest.split_at(rest.find(part).unwrap_or(rest.len()));
    let max: f32 = hi.parse().ok()?;
    let (step, unit) = if let Some(s) = rest.trim().strip_prefix('/') {
        let s = s.trim_start();
        let (n, u) = s.split_at(s.find(part).unwrap_or(s.len()));
        (n.parse::<f32>().ok()?, u.trim())
    } else {
        (1., rest.trim())
    };
    (max > min && step > 0. && step.is_finite() && ((max - min) / step).is_finite())
        .then_some((Control::Range { min, max, step }, unit))
}

pub(super) fn read(card: &ReplyCard) -> Vec<Field> {
    let column = |prefixes: &[&str]| {
        card.head.iter().enumerate().skip(1).find_map(|(i, name)| {
            prefixes
                .iter()
                .any(|prefix| name.to_lowercase().starts_with(prefix))
                .then_some(i)
        })
    };
    let ctrl = column(&["control", "range", "options", "控件", "范围", "选项"]);
    let keyed = card.head.len() > 3
        && card.rows.iter().enumerate().all(|(i, _)| {
            let key = card.cell(i, 1);
            key.starts_with(|c: char| c.is_ascii_alphabetic())
                && key.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
        });
    let long = keyed || ctrl.is_some();
    let value = column(&[
        "value", "default", "current", "start", "值", "当前", "默认", "现在", "数值",
    ])
    .unwrap_or(if long { 3 } else { 1 });
    let unit = column(&["unit", "单位"]);
    (0..card.rows.len())
        .map(|i| {
            let key = if keyed {
                card.cell(i, 1).to_owned()
            } else {
                format!("p{i}")
            };
            let initial = card.cell(i, value);
            let mut field = Field {
                name: card.cell(i, 0).to_owned(),
                key,
                value: initial.to_owned(),
                unit: unit.map(|j| card.cell(i, j)).unwrap_or_default().to_owned(),
                control: Control::Text,
            };
            let desc = if long {
                card.cell(i, ctrl.unwrap_or(2))
            } else {
                ""
            };
            if let Some((Control::Range { min, max, step }, unit)) = range(desc) {
                field.control = Control::Range { min, max, step };
                field.value = initial
                    .parse::<f32>()
                    .ok()
                    .filter(|n| n.is_finite())
                    .unwrap_or(min)
                    .clamp(min, max)
                    .to_string();
                field.unit = unit.into();
            } else if matches!(
                desc.to_lowercase().as_str(),
                "switch" | "toggle" | "开关" | "yes/no" | "on/off"
            ) || (!long && switch(initial).is_some())
            {
                field.control = Control::Toggle;
                field.value = switch(initial).unwrap_or(false).to_string();
            } else if desc.contains([',', '，']) {
                let opts: Vec<_> = desc
                    .split([',', '，'])
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .map(str::to_owned)
                    .collect();
                if let Some(first) = opts.first() {
                    if !opts.contains(&field.value) {
                        field.value = first.clone();
                    }
                    field.control = Control::Options(opts);
                }
            } else if !long
                && let Some(n) = initial
                    .replace(',', "")
                    .trim_end_matches('%')
                    .parse::<f64>()
                    .ok()
                    .filter(|v| v.is_finite())
            {
                let power = (n.abs().log10().floor() - 1.).clamp(-12., 12.);
                let step = if n.fract() == 0. {
                    10_f64.powf(power.max(0.))
                } else {
                    10_f64.powf(power)
                };
                field.control = Control::Number(step);
                field.value = n.to_string();
                if initial.ends_with('%') {
                    field.unit = "%".into();
                }
            }
            field
        })
        .collect()
}

// Consume a bounded expression directly. Unknown names and non-finite results
// remain errors, so a bad input never produces a plausible total.
struct Expr<'a> {
    rest: &'a str,
    vars: &'a HashMap<String, String>,
    budget: usize,
}

fn num(s: &str) -> Option<f64> {
    s.parse::<f64>()
        .ok()
        .filter(|n| n.is_finite())
        .or_else(|| switch(s).map(|v| u8::from(v) as f64))
}

fn numeric(n: f64) -> Option<String> {
    n.is_finite().then(|| n.to_string())
}

fn call(name: &str, args: &[String]) -> Option<String> {
    if name == "if"
        && let [test, yes, no] = args
    {
        return Some(if num(test)? != 0. { yes } else { no }.clone());
    }
    if matches!(name, "len" | "count")
        && let [s] = args
    {
        return Some(s.encode_utf16().count().to_string());
    }
    if name == "includes"
        && let [s, part] = args
    {
        return Some(s.contains(part).to_string());
    }
    let values: Vec<_> = args.iter().map(|x| num(x)).collect::<Option<_>>()?;
    numeric(match (name, values.as_slice()) {
        ("min", _) => values.into_iter().reduce(f64::min)?,
        ("max", _) => values.into_iter().reduce(f64::max)?,
        ("sum", _) => values.iter().sum(),
        ("clamp", [x, lo, hi]) if hi >= lo => x.clamp(*lo, *hi),
        ("abs", [x]) => x.abs(),
        ("round", [x]) => x.round(),
        ("floor", [x]) => x.floor(),
        ("ceil", [x]) => x.ceil(),
        ("round" | "formatNum", [x, d]) => {
            let f = 10_f64.powi((*d as i32).clamp(0, 6));
            (x * f).round() / f
        }
        ("formatNum", [x]) => *x,
        _ => return None,
    })
}

impl Expr<'_> {
    fn take(&mut self, s: &str) -> bool {
        self.rest = self.rest.trim_start();
        if let Some(rest) = self.rest.strip_prefix(s) {
            self.rest = rest;
            true
        } else {
            false
        }
    }
    fn parse(&mut self, min: u8, depth: u8) -> Option<String> {
        if depth > 24 {
            return None;
        }
        self.budget = self.budget.checked_sub(1)?;
        let mut lhs = if self.take("(") {
            let val = self.parse(0, depth + 1)?;
            self.take(")").then_some(val)?
        } else if self.take("-") {
            numeric(-num(&self.parse(7, depth + 1)?)?)?
        } else if self.take("!") {
            (num(&self.parse(7, depth + 1)?)? == 0.).to_string()
        } else if self.rest.starts_with(['"', '\'']) {
            let quote = self.rest.chars().next()?;
            let (s, tail) = self.rest[1..].split_once(quote)?;
            self.rest = tail;
            s.to_owned()
        } else {
            let end = self
                .rest
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '.'))
                .unwrap_or(self.rest.len());
            if end == 0 {
                return None;
            }
            let (name, tail) = self.rest.split_at(end);
            self.rest = tail;
            if self.take("(") {
                let mut args = vec![self.parse(0, depth + 1)?];
                while self.take(",") {
                    args.push(self.parse(0, depth + 1)?);
                }
                if !self.take(")") {
                    return None;
                }
                call(name, &args)?
            } else if let Some(v) = self.vars.get(name) {
                v.clone()
            } else {
                numeric(num(name)?)?
            }
        };
        loop {
            self.rest = self.rest.trim_start();
            let Some((op, level)) = [
                ("||", 1),
                ("&&", 2),
                ("==", 3),
                ("!=", 3),
                (">=", 4),
                ("<=", 4),
                (">", 4),
                ("<", 4),
                ("+", 5),
                ("-", 5),
                ("*", 6),
                ("/", 6),
                ("%", 6),
            ]
            .into_iter()
            .find(|(op, level)| *level >= min && self.rest.starts_with(op)) else {
                break;
            };
            self.take(op);
            let rhs = self.parse(level + 1, depth + 1)?;
            if matches!(op, "==" | "!=") {
                lhs = ((lhs == rhs) == (op == "==")).to_string();
                continue;
            }
            let (a, b) = (num(&lhs)?, num(&rhs)?);
            lhs = match op {
                "+" => numeric(a + b)?,
                "-" => numeric(a - b)?,
                "*" => numeric(a * b)?,
                "/" => numeric(a / b)?,
                "%" => numeric(a % b)?,
                ">" => (a > b).to_string(),
                "<" => (a < b).to_string(),
                ">=" => (a >= b).to_string(),
                "<=" => (a <= b).to_string(),
                "&&" => (a != 0. && b != 0.).to_string(),
                "||" => (a != 0. || b != 0.).to_string(),
                _ => return None,
            };
        }
        if min == 0 && self.take("?") {
            let yes = self.parse(0, depth + 1)?;
            if !self.take(":") {
                return None;
            }
            let no = self.parse(0, depth + 1)?;
            lhs = if num(&lhs)? != 0. { yes } else { no };
        }
        Some(lhs)
    }
}

pub(super) fn eval(expr: &str, vars: &HashMap<String, String>) -> Option<String> {
    if expr.len() > 2048 {
        return None;
    }
    let mut expr = Expr {
        rest: expr,
        vars,
        budget: 128,
    };
    let value = expr.parse(0, 0)?;
    expr.rest.trim().is_empty().then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reply_cards_form_controls_and_calculations() {
        let card = crate::reply_cards::parse(
            "form",
            "out: Total = n * 2\n|Name|Key|Control|Value|\n|N|n|1..20/2 GB|3|\n|Use|use|switch|on|\n|Plan|plan|A, B|B|",
            true,
        );
        let vars = read(&card).into_iter().map(|f| (f.key, f.value)).collect();
        assert_eq!(eval("use ? n * 2 + 1 : 0", &vars).as_deref(), Some("7"));
        assert_eq!(
            eval("if(plan == 'B', round(n / 2, 1), 0)", &vars).as_deref(),
            Some("1.5")
        );
        for expr in ["1/0", "abc()", "1 +", "1; x", &"-".repeat(300)] {
            assert!(eval(expr, &vars).is_none());
        }
    }
}
