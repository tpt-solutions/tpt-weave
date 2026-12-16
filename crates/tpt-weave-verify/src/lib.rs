//! Execution-boundary contracts (spec2 §4.3, Phase 21.3).
//!
//! `#[requires]` and `#[ensures]` expressions are parsed once and evaluated
//! against the values crossing the boundary. A failed check returns a
//! [`Counterexample`] naming the failing clause and the bindings it saw, so an
//! agent can correct its input.
//!
//! # Expression language
//!
//! ```text
//! expr     := or
//! or       := and ( "||" and )*
//! and      := unary ( "&&" unary )*
//! unary    := "!" unary | primary
//! primary  := "(" expr ")" | "true" | "false"
//!           | operand [ cmp literal ]
//! operand  := name ( "." method "()" )*          method ∈ len | is_empty | is_valid
//! cmp      := "==" | "!=" | "<" | "<=" | ">" | ">="
//! rhs      := operand | literal                  (e.g. `result >= min`)
//! literal  := integer | float | "string" | true | false
//! ```
//!
//! Bindings are the arguments by name, plus `result` in post-conditions.
//! Methods: `len()` (byte length of a string or buffer), `is_empty()`, and
//! `is_valid()`, which is `true` for a non-empty string with no NUL byte, for
//! any buffer, for any integer or boolean, and for finite floats. Unknown
//! bindings, unknown methods and type mismatches are evaluation errors, and the
//! boundary treats them as failures (fail closed).

use serde::{Deserialize, Serialize};
use std::fmt;

/// Which side of the call a contract guards.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContractKind {
    /// `#[requires]`: checked on inputs before execution.
    Pre,
    /// `#[ensures]`: checked on the result after execution.
    Post,
}

impl ContractKind {
    fn label(self) -> &'static str {
        match self {
            ContractKind::Pre => "requires",
            ContractKind::Post => "ensures",
        }
    }
}

/// A value visible to a contract.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Value<'a> {
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(&'a str),
    Bytes(&'a [u8]),
}

impl Value<'_> {
    fn render(&self) -> String {
        match self {
            Value::Bool(value) => value.to_string(),
            Value::Int(value) => value.to_string(),
            Value::Float(value) => value.to_string(),
            Value::Str(value) => {
                const LIMIT: usize = 80;
                if value.chars().count() > LIMIT {
                    let head: String = value.chars().take(LIMIT).collect();
                    format!("{head:?}... (len {})", value.len())
                } else {
                    format!("{value:?}")
                }
            }
            Value::Bytes(bytes) => format!("bytes[len={}]", bytes.len()),
        }
    }
}

/// The exact data point that violated a contract.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Counterexample {
    pub kind: ContractKind,
    /// The whole contract expression as written.
    pub expression: String,
    /// The smallest failing clause, as written in the source.
    pub failing_clause: String,
    /// Every binding the check saw, rendered for humans.
    pub bindings: Vec<(String, String)>,
}

/// Errors from parsing, evaluating or checking a contract.
#[derive(Clone, Debug, PartialEq)]
pub enum VerifyError {
    /// The expression is malformed; `offset` is a byte offset into the source.
    Parse { message: String, offset: usize },
    /// The expression cannot be evaluated against the bindings.
    Eval(String),
    /// The contract was evaluated and did not hold.
    Violated(Box<Counterexample>),
}

impl fmt::Display for VerifyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            VerifyError::Parse { message, offset } => {
                write!(f, "contract parse error at byte {offset}: {message}")
            }
            VerifyError::Eval(message) => write!(f, "contract evaluation error: {message}"),
            VerifyError::Violated(counter) => write!(
                f,
                "{} violated: `{}` failed at `{}`",
                counter.kind.label(),
                counter.expression,
                counter.failing_clause
            ),
        }
    }
}

impl std::error::Error for VerifyError {}

/// A parsed contract, ready to check many calls.
#[derive(Clone, Debug, PartialEq)]
pub struct Contract {
    source: String,
    expr: Expr,
}

impl Contract {
    /// Parses a contract expression.
    pub fn parse(source: &str) -> Result<Self, VerifyError> {
        let tokens = lex(source)?;
        let mut parser = Parser {
            tokens: &tokens,
            pos: 0,
            source,
        };
        let expr = parser.parse_or()?;
        if let Some(token) = parser.tokens.get(parser.pos) {
            return Err(VerifyError::Parse {
                message: format!("unexpected {}", token.describe()),
                offset: token.start,
            });
        }
        Ok(Self {
            source: source.to_string(),
            expr,
        })
    }

    /// The source text of the contract.
    pub fn source(&self) -> &str {
        &self.source
    }

    /// Checks the contract against `bindings`.
    pub fn check(
        &self,
        kind: ContractKind,
        bindings: &[(&str, Value<'_>)],
    ) -> Result<(), VerifyError> {
        if eval(&self.expr, bindings)? {
            return Ok(());
        }
        let failing = failing_span(&self.expr, bindings)?;
        let failing_clause = self.source[failing.0..failing.1].trim().to_string();
        Err(VerifyError::Violated(Box::new(Counterexample {
            kind,
            expression: self.source.clone(),
            failing_clause,
            bindings: bindings
                .iter()
                .map(|(name, value)| ((*name).to_string(), value.render()))
                .collect(),
        })))
    }
}

/// Parses and checks in one step.
pub fn verify(
    kind: ContractKind,
    source: &str,
    bindings: &[(&str, Value<'_>)],
) -> Result<(), VerifyError> {
    Contract::parse(source)?.check(kind, bindings)
}

// ---------------------------------------------------------------------------
// Lexer

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Ident(String),
    Int(i64),
    Float(f64),
    Str(String),
    Op(&'static str),
    LParen,
    RParen,
    Dot,
}

#[derive(Clone, Debug, PartialEq)]
struct Token {
    tok: Tok,
    start: usize,
    end: usize,
}

impl Token {
    fn describe(&self) -> String {
        match &self.tok {
            Tok::Ident(name) => format!("`{name}`"),
            Tok::Int(value) => format!("`{value}`"),
            Tok::Float(value) => format!("`{value}`"),
            Tok::Str(value) => format!("{value:?}"),
            Tok::Op(op) => format!("`{op}`"),
            Tok::LParen => "`(`".to_string(),
            Tok::RParen => "`)`".to_string(),
            Tok::Dot => "`.`".to_string(),
        }
    }
}

fn lex(source: &str) -> Result<Vec<Token>, VerifyError> {
    let bytes = source.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        let start = i;
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        let tok = match c {
            b'(' => {
                i += 1;
                Tok::LParen
            }
            b')' => {
                i += 1;
                Tok::RParen
            }
            b'.' => {
                i += 1;
                Tok::Dot
            }
            b'&' | b'|' => {
                if bytes.get(i + 1) == Some(&c) {
                    i += 2;
                    Tok::Op(if c == b'&' { "&&" } else { "||" })
                } else {
                    return Err(parse_error("expected `&&` or `||`", i));
                }
            }
            b'=' | b'!' | b'<' | b'>' => {
                let two = bytes.get(i + 1) == Some(&b'=');
                let op = match (c, two) {
                    (b'=', true) => "==",
                    (b'!', true) => "!=",
                    (b'<', true) => "<=",
                    (b'<', false) => "<",
                    (b'>', true) => ">=",
                    (b'>', false) => ">",
                    (b'!', false) => "!",
                    _ => return Err(parse_error("expected `==`", i)),
                };
                i += op.len();
                Tok::Op(op)
            }
            b'"' => {
                let (text, next) = lex_string(source, i)?;
                i = next;
                Tok::Str(text)
            }
            b'-' | b'0'..=b'9' => {
                let (tok, next) = lex_number(source, i)?;
                i = next;
                tok
            }
            c if c.is_ascii_alphabetic() || c == b'_' => {
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                Tok::Ident(source[start..i].to_string())
            }
            _ => {
                let ch = source[i..].chars().next().unwrap_or('?');
                return Err(parse_error(&format!("unexpected character `{ch}`"), i));
            }
        };
        tokens.push(Token { tok, start, end: i });
    }
    Ok(tokens)
}

fn parse_error(message: &str, offset: usize) -> VerifyError {
    VerifyError::Parse {
        message: message.to_string(),
        offset,
    }
}

fn lex_string(source: &str, open: usize) -> Result<(String, usize), VerifyError> {
    let mut out = String::new();
    let mut chars = source[open + 1..].char_indices();
    while let Some((offset, ch)) = chars.next() {
        match ch {
            '"' => return Ok((out, open + 1 + offset + 1)),
            '\\' => {
                let Some((_, escaped)) = chars.next() else {
                    break;
                };
                out.push(match escaped {
                    '"' => '"',
                    '\\' => '\\',
                    'n' => '\n',
                    't' => '\t',
                    '0' => '\0',
                    other => {
                        return Err(parse_error(
                            &format!("unknown escape `\\{other}`"),
                            open + 1 + offset,
                        ));
                    }
                });
            }
            other => out.push(other),
        }
    }
    Err(parse_error("unterminated string literal", open))
}

fn lex_number(source: &str, start: usize) -> Result<(Tok, usize), VerifyError> {
    let bytes = source.as_bytes();
    let mut i = start;
    if bytes[i] == b'-' {
        i += 1;
    }
    let digits_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == digits_start {
        return Err(parse_error("expected digits after `-`", start));
    }
    let mut is_float = false;
    if i + 1 < bytes.len() && bytes[i] == b'.' && bytes[i + 1].is_ascii_digit() {
        is_float = true;
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
    }
    let text = &source[start..i];
    let tok = if is_float {
        Tok::Float(
            text.parse()
                .map_err(|_| parse_error("invalid float literal", start))?,
        )
    } else {
        Tok::Int(
            text.parse()
                .map_err(|_| parse_error("integer literal out of range", start))?,
        )
    };
    Ok((tok, i))
}

// ---------------------------------------------------------------------------
// Parser

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Clone, Debug, PartialEq)]
enum Literal {
    Int(i64),
    Float(f64),
    Str(String),
    Bool(bool),
}

#[derive(Clone, Debug, PartialEq)]
struct Operand {
    root: String,
    methods: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
enum Rhs {
    Literal(Literal),
    Operand(Operand),
}

#[derive(Clone, Debug, PartialEq)]
enum ExprKind {
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
    Not(Box<Expr>),
    Const(bool),
    Truth(Operand),
    Compare(Operand, CmpOp, Rhs),
}

#[derive(Clone, Debug, PartialEq)]
struct Expr {
    kind: ExprKind,
    /// Byte span of the expression in the source.
    start: usize,
    end: usize,
}

struct Parser<'t, 's> {
    tokens: &'t [Token],
    pos: usize,
    source: &'s str,
}

impl Parser<'_, '_> {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn end_of_last(&self) -> usize {
        self.tokens
            .get(self.pos.saturating_sub(1))
            .map_or(0, |t| t.end)
    }

    fn eof_error(&self) -> VerifyError {
        VerifyError::Parse {
            message: "unexpected end of expression".to_string(),
            offset: self.source.len(),
        }
    }

    fn parse_or(&mut self) -> Result<Expr, VerifyError> {
        let mut left = self.parse_and()?;
        while matches!(self.peek().map(|t| &t.tok), Some(Tok::Op("||"))) {
            self.pos += 1;
            let right = self.parse_and()?;
            left = Expr {
                start: left.start,
                end: right.end,
                kind: ExprKind::Or(Box::new(left), Box::new(right)),
            };
        }
        Ok(left)
    }

    fn parse_and(&mut self) -> Result<Expr, VerifyError> {
        let mut left = self.parse_unary()?;
        while matches!(self.peek().map(|t| &t.tok), Some(Tok::Op("&&"))) {
            self.pos += 1;
            let right = self.parse_unary()?;
            left = Expr {
                start: left.start,
                end: right.end,
                kind: ExprKind::And(Box::new(left), Box::new(right)),
            };
        }
        Ok(left)
    }

    fn parse_unary(&mut self) -> Result<Expr, VerifyError> {
        let bang = self
            .peek()
            .filter(|token| token.tok == Tok::Op("!"))
            .cloned();
        if let Some(token) = bang {
            self.pos += 1;
            let inner = self.parse_unary()?;
            let end = inner.end;
            return Ok(Expr {
                kind: ExprKind::Not(Box::new(inner)),
                start: token.start,
                end,
            });
        }
        self.parse_primary()
    }

    fn parse_primary(&mut self) -> Result<Expr, VerifyError> {
        let token = self.peek().cloned().ok_or_else(|| self.eof_error())?;
        match &token.tok {
            Tok::LParen => {
                self.pos += 1;
                let inner = self.parse_or()?;
                let close = self.peek().cloned();
                match close {
                    Some(t) if t.tok == Tok::RParen => {
                        self.pos += 1;
                        Ok(Expr {
                            start: token.start,
                            end: t.end,
                            kind: inner.kind,
                        })
                    }
                    Some(t) => Err(VerifyError::Parse {
                        message: format!("expected `)`, found {}", t.describe()),
                        offset: t.start,
                    }),
                    None => Err(self.eof_error()),
                }
            }
            Tok::Ident(name) if (name == "true" || name == "false") && !self.dot_follows() => {
                self.pos += 1;
                Ok(Expr {
                    kind: ExprKind::Const(name == "true"),
                    start: token.start,
                    end: token.end,
                })
            }
            Tok::Ident(_) => {
                let operand = self.parse_operand()?;
                let end = self.end_of_last();
                let comparison = match self.peek().map(|t| &t.tok) {
                    Some(Tok::Op(op)) => cmp_op(op),
                    _ => None,
                };
                if let Some(cmp) = comparison {
                    self.pos += 1;
                    let rhs = self.parse_rhs()?;
                    let end = self.end_of_last();
                    return Ok(Expr {
                        kind: ExprKind::Compare(operand, cmp, rhs),
                        start: token.start,
                        end,
                    });
                }
                Ok(Expr {
                    kind: ExprKind::Truth(operand),
                    start: token.start,
                    end,
                })
            }
            _ => Err(VerifyError::Parse {
                message: format!("expected a condition, found {}", token.describe()),
                offset: token.start,
            }),
        }
    }

    fn dot_follows(&self) -> bool {
        matches!(
            self.tokens.get(self.pos + 1).map(|t| &t.tok),
            Some(Tok::Dot)
        )
    }

    fn parse_operand(&mut self) -> Result<Operand, VerifyError> {
        let root = match self.peek().map(|t| t.tok.clone()) {
            Some(Tok::Ident(name)) => {
                self.pos += 1;
                name
            }
            Some(_) => return Err(self.error_at_peek("expected a name")),
            None => return Err(self.eof_error()),
        };
        let mut methods = Vec::new();
        while matches!(self.peek().map(|t| &t.tok), Some(Tok::Dot)) {
            self.pos += 1;
            let name = match self.peek().map(|t| t.tok.clone()) {
                Some(Tok::Ident(name)) => name,
                Some(_) => return Err(self.error_at_peek("expected a method name")),
                None => return Err(self.eof_error()),
            };
            if !matches!(name.as_str(), "len" | "is_empty" | "is_valid") {
                return Err(self.parse_error_here(&format!(
                    "unknown method `{name}`; expected len, is_empty or is_valid"
                )));
            }
            self.pos += 1;
            if self.peek().map(|t| &t.tok) != Some(&Tok::LParen) {
                return Err(self.parse_error_here("expected `(` after method name"));
            }
            self.pos += 1;
            if self.peek().map(|t| &t.tok) != Some(&Tok::RParen) {
                return Err(self.parse_error_here("methods take no arguments"));
            }
            self.pos += 1;
            methods.push(name);
        }
        Ok(Operand { root, methods })
    }

    /// An error about the next token ("expected X, found Y"), or end-of-input.
    fn error_at_peek(&self, expected: &str) -> VerifyError {
        match self.peek() {
            Some(token) => VerifyError::Parse {
                message: format!("{expected}, found {}", token.describe()),
                offset: token.start,
            },
            None => self.eof_error(),
        }
    }

    fn parse_error_here(&self, message: &str) -> VerifyError {
        match self.peek() {
            Some(token) => VerifyError::Parse {
                message: message.to_string(),
                offset: token.start,
            },
            None => self.eof_error(),
        }
    }

    fn parse_rhs(&mut self) -> Result<Rhs, VerifyError> {
        match self.peek().map(|t| t.tok.clone()) {
            Some(Tok::Ident(name)) if name != "true" && name != "false" => {
                Ok(Rhs::Operand(self.parse_operand()?))
            }
            _ => Ok(Rhs::Literal(self.parse_literal()?)),
        }
    }

    fn parse_literal(&mut self) -> Result<Literal, VerifyError> {
        let token = self.peek().cloned().ok_or_else(|| self.eof_error())?;
        let literal = match &token.tok {
            Tok::Int(value) => Literal::Int(*value),
            Tok::Float(value) => Literal::Float(*value),
            Tok::Str(value) => Literal::Str(value.clone()),
            Tok::Ident(name) if name == "true" => Literal::Bool(true),
            Tok::Ident(name) if name == "false" => Literal::Bool(false),
            _ => {
                return Err(VerifyError::Parse {
                    message: format!("expected a literal, found {}", token.describe()),
                    offset: token.start,
                });
            }
        };
        self.pos += 1;
        Ok(literal)
    }
}

fn cmp_op(op: &str) -> Option<CmpOp> {
    Some(match op {
        "==" => CmpOp::Eq,
        "!=" => CmpOp::Ne,
        "<" => CmpOp::Lt,
        "<=" => CmpOp::Le,
        ">" => CmpOp::Gt,
        ">=" => CmpOp::Ge,
        _ => return None,
    })
}

// ---------------------------------------------------------------------------
// Evaluation

fn lookup<'a>(name: &str, bindings: &[(&str, Value<'a>)]) -> Result<Value<'a>, VerifyError> {
    bindings
        .iter()
        .find(|(bound, _)| *bound == name)
        .map(|(_, value)| *value)
        .ok_or_else(|| VerifyError::Eval(format!("no binding named `{name}`")))
}

fn resolve<'a>(
    operand: &Operand,
    bindings: &[(&str, Value<'a>)],
) -> Result<Value<'a>, VerifyError> {
    let mut value = lookup(&operand.root, bindings)?;
    for method in &operand.methods {
        value = match (method.as_str(), value) {
            ("len", Value::Str(text)) => Value::Int(text.len() as i64),
            ("len", Value::Bytes(bytes)) => Value::Int(bytes.len() as i64),
            ("is_empty", Value::Str(text)) => Value::Bool(text.is_empty()),
            ("is_empty", Value::Bytes(bytes)) => Value::Bool(bytes.is_empty()),
            ("is_valid", Value::Str(text)) => Value::Bool(!text.is_empty() && !text.contains('\0')),
            ("is_valid", Value::Bytes(_)) => Value::Bool(true),
            ("is_valid", Value::Int(_) | Value::Bool(_)) => Value::Bool(true),
            ("is_valid", Value::Float(value)) => Value::Bool(value.is_finite()),
            (name, other) => {
                return Err(VerifyError::Eval(format!(
                    "`{name}()` does not apply to {}",
                    other.render()
                )));
            }
        };
    }
    Ok(value)
}

fn eval(expr: &Expr, bindings: &[(&str, Value<'_>)]) -> Result<bool, VerifyError> {
    match &expr.kind {
        ExprKind::And(left, right) => Ok(eval(left, bindings)? && eval(right, bindings)?),
        ExprKind::Or(left, right) => Ok(eval(left, bindings)? || eval(right, bindings)?),
        ExprKind::Not(inner) => Ok(!eval(inner, bindings)?),
        ExprKind::Const(value) => Ok(*value),
        ExprKind::Truth(operand) => match resolve(operand, bindings)? {
            Value::Bool(value) => Ok(value),
            other => Err(VerifyError::Eval(format!(
                "`{}` is not a boolean (found {})",
                operand.root,
                other.render()
            ))),
        },
        ExprKind::Compare(operand, op, rhs) => {
            let left = resolve(operand, bindings)?;
            match rhs {
                Rhs::Literal(literal) => compare(left, *op, literal_value(literal)),
                Rhs::Operand(other) => compare(left, *op, resolve(other, bindings)?),
            }
        }
    }
}

fn literal_value(literal: &Literal) -> Value<'_> {
    match literal {
        Literal::Int(value) => Value::Int(*value),
        Literal::Float(value) => Value::Float(*value),
        Literal::Str(text) => Value::Str(text),
        Literal::Bool(value) => Value::Bool(*value),
    }
}

fn compare(left: Value<'_>, op: CmpOp, right: Value<'_>) -> Result<bool, VerifyError> {
    use std::cmp::Ordering;
    let ordering: Option<Ordering> = match (left, right) {
        (Value::Int(a), Value::Int(b)) => Some(a.cmp(&b)),
        (Value::Int(a), Value::Float(b)) => (a as f64).partial_cmp(&b),
        (Value::Float(a), Value::Int(b)) => a.partial_cmp(&(b as f64)),
        (Value::Float(a), Value::Float(b)) => a.partial_cmp(&b),
        (Value::Str(a), Value::Str(b)) => Some(a.cmp(b)),
        (Value::Bool(a), Value::Bool(b)) if matches!(op, CmpOp::Eq | CmpOp::Ne) => Some(a.cmp(&b)),
        _ => {
            return Err(VerifyError::Eval(format!(
                "cannot compare {} with {}",
                left.render(),
                right.render()
            )));
        }
    };
    let Some(ordering) = ordering else {
        // NaN: every ordered comparison is false, `!=` is true.
        return Ok(op == CmpOp::Ne);
    };
    Ok(match op {
        CmpOp::Eq => ordering == Ordering::Equal,
        CmpOp::Ne => ordering != Ordering::Equal,
        CmpOp::Lt => ordering == Ordering::Less,
        CmpOp::Le => ordering != Ordering::Greater,
        CmpOp::Gt => ordering == Ordering::Greater,
        CmpOp::Ge => ordering != Ordering::Less,
    })
}

/// The span of the smallest clause that evaluated to `false`.
fn failing_span(
    expr: &Expr,
    bindings: &[(&str, Value<'_>)],
) -> Result<(usize, usize), VerifyError> {
    match &expr.kind {
        ExprKind::And(left, right) => {
            if !eval(left, bindings)? {
                failing_span(left, bindings)
            } else {
                failing_span(right, bindings)
            }
        }
        // Both sides of an `||` failed; the whole disjunction is the clause.
        _ => Ok((expr.start, expr.end)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn post(source: &str, bindings: &[(&str, Value<'_>)]) -> Result<(), VerifyError> {
        verify(ContractKind::Post, source, bindings)
    }

    #[test]
    fn requires_path_validity() {
        let ok = verify(
            ContractKind::Pre,
            "path.is_valid()",
            &[("path", Value::Str("satellite.tif"))],
        );
        assert!(ok.is_ok());
        let bad = verify(
            ContractKind::Pre,
            "path.is_valid()",
            &[("path", Value::Str(""))],
        );
        match bad {
            Err(VerifyError::Violated(counter)) => {
                assert_eq!(counter.failing_clause, "path.is_valid()");
                assert_eq!(
                    counter.bindings,
                    vec![("path".to_string(), "\"\"".to_string())]
                );
            }
            other => panic!("expected violation, got {other:?}"),
        }
    }

    #[test]
    fn ensures_buffer_length() {
        static DATA: [u8; 3] = [1, 2, 3];
        assert!(post("result.len() > 0", &[("result", Value::Bytes(&DATA))]).is_ok());
        let empty: &[u8] = &[];
        assert!(post("result.len() > 0", &[("result", Value::Bytes(empty))]).is_err());
    }

    #[test]
    fn boolean_structure_reports_smallest_failing_clause() {
        let bindings = [("n", Value::Int(5)), ("name", Value::Str("ok"))];
        let err = verify(
            ContractKind::Pre,
            "n >= 1 && n < 3 && name.is_valid()",
            &bindings,
        )
        .unwrap_err();
        match err {
            VerifyError::Violated(counter) => assert_eq!(counter.failing_clause, "n < 3"),
            other => panic!("unexpected {other:?}"),
        }
        assert!(verify(ContractKind::Pre, "n == 1 || n == 5", &bindings).is_ok());
        assert!(verify(ContractKind::Pre, "!(n == 4)", &bindings).is_ok());
    }

    #[test]
    fn unknown_binding_fails_closed() {
        let err = verify(ContractKind::Pre, "missing.is_valid()", &[]).unwrap_err();
        assert!(matches!(err, VerifyError::Eval(_)));
    }

    #[test]
    fn parse_errors_point_at_offset() {
        match Contract::parse("path.size() > 0") {
            Err(VerifyError::Parse { message, .. }) => assert!(message.contains("unknown method")),
            other => panic!("unexpected {other:?}"),
        }
        assert!(matches!(
            Contract::parse("n > 0 &&"),
            Err(VerifyError::Parse { .. })
        ));
        assert!(matches!(
            Contract::parse("n > \"unterminated"),
            Err(VerifyError::Parse { .. })
        ));
    }

    #[test]
    fn comparisons_between_bindings() {
        let bindings = [
            ("min", Value::Float(0.0)),
            ("max", Value::Float(2.0)),
            ("result", Value::Float(1.5)),
        ];
        assert!(
            verify(
                ContractKind::Post,
                "result >= min && result <= max",
                &bindings
            )
            .is_ok()
        );
        let out_of_range = [
            ("min", Value::Float(0.0)),
            ("max", Value::Float(2.0)),
            ("result", Value::Float(3.0)),
        ];
        assert!(verify(ContractKind::Post, "result <= max", &out_of_range).is_err());
        assert!(verify(ContractKind::Post, "result == min", &bindings).is_err());
        assert!(verify(ContractKind::Post, "result == result", &bindings).is_ok());
    }

    #[test]
    fn float_and_string_comparisons() {
        assert!(verify(ContractKind::Pre, "x < 2.5", &[("x", Value::Float(2.0))]).is_ok());
        assert!(
            verify(
                ContractKind::Pre,
                "s == \"a\\\"b\"",
                &[("s", Value::Str("a\"b"))]
            )
            .is_ok()
        );
        assert!(verify(ContractKind::Pre, "s == 1", &[("s", Value::Str("a"))]).is_err());
    }
}
