pub trait Variables {
    fn get(&self, name: &[u8]) -> Option<i64>;
    fn set(&mut self, name: &[u8], value: i64) -> bool;
}

pub fn evaluate<V: Variables>(expression: &[u8], variables: &mut V) -> Option<i64> {
    let mut parser = Parser {
        source: expression,
        pos: 0,
        active: true,
        depth: 0,
        variables,
    };
    let value = parser.comma()?;
    parser.skip_space();
    (parser.pos == expression.len()).then_some(value)
}

#[derive(Clone, Copy)]
enum AssignOp {
    Set,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
}

struct Parser<'a, V: Variables> {
    source: &'a [u8],
    pos: usize,
    active: bool,
    depth: usize,
    variables: &'a mut V,
}

impl<'a, V: Variables> Parser<'a, V> {
    fn skip_space(&mut self) {
        while matches!(
            self.source.get(self.pos),
            Some(b' ' | b'\t' | b'\r' | b'\n' | 0x0b | 0x0c)
        ) {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.source.get(self.pos).copied()
    }

    fn active_result(&self, f: impl FnOnce() -> Option<i64>) -> Option<i64> {
        if self.active {
            f()
        } else {
            Some(0)
        }
    }

    fn take(&mut self, token: &[u8]) -> bool {
        self.skip_space();
        if self.source[self.pos..].starts_with(token) {
            self.pos += token.len();
            true
        } else {
            false
        }
    }

    fn take_single(&mut self, byte: u8) -> bool {
        self.skip_space();
        if self.peek() == Some(byte) && self.source.get(self.pos + 1).copied() != Some(byte) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn identifier_end(&self) -> Option<usize> {
        let first = self.peek()?;
        if !first.is_ascii_alphabetic() && first != b'_' {
            return None;
        }
        let mut end = self.pos + 1;
        while self
            .source
            .get(end)
            .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
        {
            end += 1;
        }
        Some(end)
    }

    fn take_identifier(&mut self) -> Option<&'a [u8]> {
        self.skip_space();
        let start = self.pos;
        let end = self.identifier_end()?;
        self.pos = end;
        let source = self.source;
        Some(&source[start..end])
    }

    fn assignment_op(&mut self) -> Option<AssignOp> {
        self.skip_space();
        let first = self.peek()?;
        let second = self.source.get(self.pos + 1).copied();
        let (op, len) = match (first, second) {
            (b'=', Some(b'=')) => return None,
            (b'=', _) => (AssignOp::Set, 1),
            (b'+', Some(b'=')) => (AssignOp::Add, 2),
            (b'-', Some(b'=')) => (AssignOp::Sub, 2),
            (b'*', Some(b'=')) => (AssignOp::Mul, 2),
            (b'/', Some(b'=')) => (AssignOp::Div, 2),
            (b'%', Some(b'=')) => (AssignOp::Rem, 2),
            _ => return None,
        };
        self.pos += len;
        Some(op)
    }

    fn comma(&mut self) -> Option<i64> {
        if self.depth >= 64 {
            return None;
        }
        self.depth += 1;
        let value = self.comma_inner();
        self.depth -= 1;
        value
    }

    fn comma_inner(&mut self) -> Option<i64> {
        let mut value = self.assignment()?;
        while self.take(b",") {
            value = self.assignment()?;
        }
        Some(value)
    }

    fn assignment(&mut self) -> Option<i64> {
        self.skip_space();
        let start = self.pos;
        let source = self.source;
        if let Some(end) = self.identifier_end() {
            self.pos = end;
            if let Some(op) = self.assignment_op() {
                let lhs = if self.active && !matches!(op, AssignOp::Set) {
                    self.variables.get(&source[start..end])?
                } else {
                    0
                };
                let rhs = self.assignment()?;
                let value = self.active_result(|| assigned(op, lhs, rhs))?;
                if self.active && !self.variables.set(&source[start..end], value) {
                    return None;
                }
                return Some(value);
            }
            self.pos = start;
        }
        self.conditional()
    }

    fn conditional(&mut self) -> Option<i64> {
        let condition = self.logical_or()?;
        if !self.take(b"?") {
            return Some(condition);
        }
        let active = self.active;
        let truth = active && condition != 0;
        self.active = active && truth;
        let when_true = self.comma()?;
        self.active = active && !truth;
        if !self.take(b":") {
            return None;
        }
        let when_false = self.conditional()?;
        self.active = active;
        Some(if !active {
            0
        } else if truth {
            when_true
        } else {
            when_false
        })
    }

    fn logical_or(&mut self) -> Option<i64> {
        let mut value = self.logical_and()?;
        while self.take(b"||") {
            let active = self.active;
            let short = active && value != 0;
            self.active = active && !short;
            let rhs = self.logical_and();
            self.active = active;
            let rhs = rhs?;
            value = if active {
                i64::from(short || rhs != 0)
            } else {
                0
            };
        }
        Some(value)
    }

    fn logical_and(&mut self) -> Option<i64> {
        let mut value = self.bitwise_or()?;
        while self.take(b"&&") {
            let active = self.active;
            let short = active && value == 0;
            self.active = active && !short;
            let rhs = self.bitwise_or();
            self.active = active;
            let rhs = rhs?;
            value = if active {
                i64::from(!short && rhs != 0)
            } else {
                0
            };
        }
        Some(value)
    }

    fn bitwise_or(&mut self) -> Option<i64> {
        let mut value = self.bitwise_xor()?;
        while self.take_single(b'|') {
            let rhs = self.bitwise_xor()?;
            value = if self.active { value | rhs } else { 0 };
        }
        Some(value)
    }

    fn bitwise_xor(&mut self) -> Option<i64> {
        let mut value = self.bitwise_and()?;
        while self.take(b"^") {
            let rhs = self.bitwise_and()?;
            value = if self.active { value ^ rhs } else { 0 };
        }
        Some(value)
    }

    fn bitwise_and(&mut self) -> Option<i64> {
        let mut value = self.equality()?;
        while self.take_single(b'&') {
            let rhs = self.equality()?;
            value = if self.active { value & rhs } else { 0 };
        }
        Some(value)
    }

    fn equality(&mut self) -> Option<i64> {
        let mut value = self.relational()?;
        loop {
            let op = if self.take(b"==") {
                b'='
            } else if self.take(b"!=") {
                b'!'
            } else {
                return Some(value);
            };
            let rhs = self.relational()?;
            value = self.active_result(|| binary(op, value, rhs))?;
        }
    }

    fn relational(&mut self) -> Option<i64> {
        let mut value = self.shift()?;
        loop {
            let op = if self.take(b"<=") {
                b'l'
            } else if self.take(b">=") {
                b'g'
            } else if self.take(b"<") {
                b'<'
            } else if self.take(b">") {
                b'>'
            } else {
                return Some(value);
            };
            let rhs = self.shift()?;
            value = self.active_result(|| binary(op, value, rhs))?;
        }
    }

    fn shift(&mut self) -> Option<i64> {
        let mut value = self.additive()?;
        loop {
            let left = if self.take(b"<<") {
                true
            } else if self.take(b">>") {
                false
            } else {
                return Some(value);
            };
            let rhs = self.additive()?;
            value = self.active_result(|| shift(value, rhs, left))?;
        }
    }

    fn additive(&mut self) -> Option<i64> {
        let mut value = self.multiplicative()?;
        loop {
            let op = if self.take(b"+") {
                b'+'
            } else if self.take(b"-") {
                b'-'
            } else {
                return Some(value);
            };
            let rhs = self.multiplicative()?;
            value = self.active_result(|| binary(op, value, rhs))?;
        }
    }

    fn multiplicative(&mut self) -> Option<i64> {
        let mut value = self.unary()?;
        loop {
            let op = if self.take(b"*") {
                b'*'
            } else if self.take(b"/") {
                b'/'
            } else if self.take(b"%") {
                b'%'
            } else {
                return Some(value);
            };
            let rhs = self.unary()?;
            value = self.active_result(|| binary(op, value, rhs))?;
        }
    }

    fn unary(&mut self) -> Option<i64> {
        if self.depth >= 64 {
            return None;
        }
        self.depth += 1;
        let value = self.unary_inner();
        self.depth -= 1;
        value
    }

    fn unary_inner(&mut self) -> Option<i64> {
        if self.take(b"++") {
            return self.increment(1);
        }
        if self.take(b"--") {
            return self.increment(-1);
        }
        if self.take(b"+") {
            return self.unary();
        }
        if self.take(b"-") {
            self.skip_space();
            if matches!(self.peek(), Some(b'0'..=b'9')) {
                let value = self.number()?;
                if !self.active {
                    return Some(0);
                }
                return i64::try_from(value.checked_neg()?).ok();
            }
            let value = self.unary()?;
            return if self.active {
                value.checked_neg()
            } else {
                Some(0)
            };
        }
        if self.take(b"!") {
            let value = self.unary()?;
            return Some(if self.active {
                i64::from(value == 0)
            } else {
                0
            });
        }
        if self.take(b"~") {
            let value = self.unary()?;
            return Some(if self.active { !value } else { 0 });
        }
        self.postfix()
    }

    fn increment(&mut self, step: i64) -> Option<i64> {
        let name = self.take_identifier()?;
        if !self.active {
            return Some(0);
        }
        let value = self.variables.get(name)?.checked_add(step)?;
        if !self.variables.set(name, value) {
            return None;
        }
        Some(value)
    }

    fn postfix(&mut self) -> Option<i64> {
        self.skip_space();
        let start = self.pos;
        let name = self.take_identifier();
        let mut value = match name {
            Some(name) => {
                if self.active {
                    self.variables.get(name)?
                } else {
                    0
                }
            }
            None => {
                self.pos = start;
                self.atom()?
            }
        };
        let step = if self.take(b"++") {
            1
        } else if self.take(b"--") {
            -1
        } else {
            return Some(value);
        };
        let name = name?;
        if !self.active {
            return Some(0);
        }
        let old = value;
        value = value.checked_add(step)?;
        if !self.variables.set(name, value) {
            return None;
        }
        Some(old)
    }

    fn atom(&mut self) -> Option<i64> {
        self.skip_space();
        match self.peek()? {
            b'(' => {
                self.pos += 1;
                let value = self.comma()?;
                if !self.take(b")") {
                    return None;
                }
                Some(value)
            }
            b'0'..=b'9' => {
                let value = self.number()?;
                if self.active {
                    i64::try_from(value).ok()
                } else {
                    Some(0)
                }
            }
            _ => None,
        }
    }

    fn number(&mut self) -> Option<i128> {
        let radix: i128 = match (self.peek(), self.source.get(self.pos + 1).copied()) {
            (Some(b'0'), Some(b'x' | b'X')) => {
                self.pos += 2;
                16
            }
            (Some(b'0'), _) => 8,
            _ => 10,
        };
        let mut value = 0i128;
        let mut count = 0;
        let mut overflow = false;
        while let Some(digit) = self.peek().and_then(digit) {
            if digit >= radix {
                break;
            }
            self.pos += 1;
            count += 1;
            if !overflow {
                match value
                    .checked_mul(radix)
                    .and_then(|value| value.checked_add(digit))
                {
                    Some(next) => value = next,
                    None => overflow = true,
                }
            }
        }
        if count == 0 || (overflow && self.active) {
            None
        } else if overflow {
            Some(0)
        } else {
            Some(value)
        }
    }
}

fn digit(byte: u8) -> Option<i128> {
    match byte {
        b'0'..=b'9' => Some(i128::from(byte - b'0')),
        b'a'..=b'f' => Some(i128::from(byte - b'a' + 10)),
        b'A'..=b'F' => Some(i128::from(byte - b'A' + 10)),
        _ => None,
    }
}

fn assigned(op: AssignOp, lhs: i64, rhs: i64) -> Option<i64> {
    match op {
        AssignOp::Set => Some(rhs),
        AssignOp::Add => lhs.checked_add(rhs),
        AssignOp::Sub => lhs.checked_sub(rhs),
        AssignOp::Mul => lhs.checked_mul(rhs),
        AssignOp::Div => lhs.checked_div(rhs),
        AssignOp::Rem => lhs.checked_rem(rhs),
    }
}

fn binary(op: u8, lhs: i64, rhs: i64) -> Option<i64> {
    Some(match op {
        b'+' => lhs.checked_add(rhs)?,
        b'-' => lhs.checked_sub(rhs)?,
        b'*' => lhs.checked_mul(rhs)?,
        b'/' => lhs.checked_div(rhs)?,
        b'%' => lhs.checked_rem(rhs)?,
        b'=' => i64::from(lhs == rhs),
        b'!' => i64::from(lhs != rhs),
        b'<' => i64::from(lhs < rhs),
        b'l' => i64::from(lhs <= rhs),
        b'>' => i64::from(lhs > rhs),
        b'g' => i64::from(lhs >= rhs),
        _ => return None,
    })
}

fn shift(value: i64, amount: i64, left: bool) -> Option<i64> {
    let amount = u32::try_from(amount).ok()?;
    if amount >= 64 {
        return None;
    }
    if left {
        i64::try_from(i128::from(value) << amount).ok()
    } else {
        Some(value >> amount)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Fake {
        names: [[u8; 32]; 8],
        lengths: [usize; 8],
        values: [i64; 8],
        len: usize,
        writes: usize,
    }

    impl Fake {
        fn value(&self, name: &[u8]) -> i64 {
            self.get(name).unwrap()
        }
    }

    impl Variables for Fake {
        fn get(&self, name: &[u8]) -> Option<i64> {
            (0..self.len)
                .find(|i| &self.names[*i][..self.lengths[*i]] == name)
                .map(|i| self.values[i])
        }

        fn set(&mut self, name: &[u8], value: i64) -> bool {
            self.writes += 1;
            if name.len() > 32 {
                return false;
            }
            if let Some(i) = (0..self.len).find(|i| &self.names[*i][..self.lengths[*i]] == name) {
                self.values[i] = value;
                return true;
            }
            if self.len == self.values.len() {
                return false;
            }
            self.names[self.len][..name.len()].copy_from_slice(name);
            self.lengths[self.len] = name.len();
            self.values[self.len] = value;
            self.len += 1;
            true
        }
    }

    #[test]
    fn precedence_and_comma() {
        let mut vars = Fake::default();
        assert_eq!(evaluate(b"1 + 2 * 3 << 1", &mut vars), Some(14));
        assert_eq!(evaluate(b"1 | 2 ^ 3 & 1", &mut vars), Some(3));
        assert_eq!(evaluate(b"1 < 2 == 1", &mut vars), Some(1));
        assert_eq!(evaluate(b"2 + 3 * 4 == 14 && 1 || 0", &mut vars), Some(1));
        assert_eq!(evaluate(b"8 >> 1 + 1", &mut vars), Some(2));
        assert_eq!(evaluate(b"0 ? 1 : 1 ? 2 : 3", &mut vars), Some(2));
        assert_eq!(evaluate(b"(x = 1, x += 2, x)", &mut vars), Some(3));
        assert_eq!(vars.value(b"x"), 3);
    }

    #[test]
    fn assignments_and_side_effects() {
        let mut vars = Fake::default();
        assert_eq!(evaluate(b"a = 3, a += 2 * 4, a", &mut vars), Some(11));
        assert_eq!(vars.value(b"a"), 11);
        assert_eq!(evaluate(b"x = y = 4", &mut vars), Some(4));
        assert_eq!(vars.value(b"x"), 4);
        assert_eq!(vars.value(b"y"), 4);
        assert_eq!(evaluate(b"a = 0 ? 5 : 6, a", &mut vars), Some(6));
        assert!(vars.set(b"n", 20));
        assert_eq!(
            evaluate(b"n += 2, n -= 3, n *= 4, n /= 5, n %= 3", &mut vars),
            Some(0)
        );
    }

    #[test]
    fn short_circuit_and_ternary_skip_effects() {
        let mut vars = Fake::default();
        assert!(vars.set(b"x", 0));
        vars.writes = 0;
        assert_eq!(evaluate(b"0 && (x = 1)", &mut vars), Some(0));
        assert_eq!(evaluate(b"1 || (x = 1)", &mut vars), Some(1));
        assert_eq!(evaluate(b"1 || missing", &mut vars), Some(1));
        assert_eq!(evaluate(b"0 && missing", &mut vars), Some(0));
        assert_eq!(vars.value(b"x"), 0);
        assert_eq!(vars.writes, 0);
        assert_eq!(evaluate(b"0 ? (x = 3) : (x = 4)", &mut vars), Some(4));
        assert_eq!(vars.value(b"x"), 4);
        assert_eq!(vars.writes, 1);
        assert_eq!(evaluate(b"1 ? (x = 5) : (x = 6)", &mut vars), Some(5));
        assert_eq!(vars.value(b"x"), 5);
        assert_eq!(vars.writes, 2);
        assert_eq!(evaluate(b"1 || (1 / 0)", &mut vars), Some(1));
        assert_eq!(evaluate(b"0 && (1 / 0)", &mut vars), Some(0));
        assert_eq!(evaluate(b"0 ? (1 / 0) : 9", &mut vars), Some(9));
        assert_eq!(evaluate(b"1 ? (1 / 0) : 9", &mut vars), None);
    }

    #[test]
    fn prefix_and_postfix_increment() {
        let mut vars = Fake::default();
        assert!(vars.set(b"x", 5));
        assert_eq!(evaluate(b"x++ + ++x", &mut vars), Some(12));
        assert_eq!(vars.value(b"x"), 7);
        assert_eq!(evaluate(b"x--", &mut vars), Some(7));
        assert_eq!(vars.value(b"x"), 6);
        assert_eq!(evaluate(b"--x", &mut vars), Some(5));
        assert_eq!(vars.value(b"x"), 5);
        assert_eq!(evaluate(b"x = x++", &mut vars), Some(5));
        assert_eq!(vars.value(b"x"), 5);
    }

    #[test]
    fn literals_and_arithmetic_shifts() {
        let mut vars = Fake::default();
        assert_eq!(evaluate(b"0x2a + 052 + 42", &mut vars), Some(126));
        assert_eq!(evaluate(b"0Xf == 15 && 00 == 0", &mut vars), Some(1));
        assert_eq!(evaluate(b"-9 >> 2 == -3", &mut vars), Some(1));
        assert_eq!(evaluate(b"-1 >> 63 == -1", &mut vars), Some(1));
        assert_eq!(evaluate(b"1 << 2 + 1", &mut vars), Some(8));
        assert_eq!(evaluate(b"-9223372036854775808", &mut vars), Some(i64::MIN));
        assert_eq!(evaluate(b"-0x8000000000000000", &mut vars), Some(i64::MIN));
        assert_eq!(
            evaluate(b"0777777777777777777777", &mut vars),
            Some(i64::MAX)
        );
    }

    #[test]
    fn checked_errors_and_invalid_syntax() {
        let mut vars = Fake::default();
        let invalid: &[&[u8]] = &[
            b"",
            b" ",
            b"1 2",
            b"1 +",
            b"()",
            b"08",
            b"0x",
            b"0xg",
            b"0b10",
            b"1..2",
            b"$x",
            b"1a = 2",
            b"(x) = 1",
            b"1++",
            b"1 ** 2",
            b"1 // 2",
            b"1 || (1 +)",
            b"1 / 0",
            b"1 % 0",
            b"9223372036854775808",
            b"9223372036854775807 + 1",
            b"-9223372036854775808 - 1",
            b"(-9223372036854775808) / -1",
            b"1 << 63",
            b"1 << 64",
            b"1 >> -1",
        ];
        for expression in invalid {
            assert_eq!(evaluate(expression, &mut vars), None, "{:?}", expression);
        }
        assert_eq!(evaluate(b"missing", &mut vars), None);
        assert!(vars.set(b"x", i64::MAX));
        assert_eq!(evaluate(b"x += 1", &mut vars), None);
        assert_eq!(vars.value(b"x"), i64::MAX);
    }

    #[test]
    fn failed_writes_return_none() {
        let mut vars = Fake::default();
        for i in 0..8u8 {
            assert!(vars.set(&[b'a' + i], 0));
        }
        assert_eq!(evaluate(b"z = 1", &mut vars), None);
        assert_eq!(
            evaluate(b"abcdefghijklmnopqrstuvwxyz0123456789 = 1", &mut vars),
            None
        );
    }
}
