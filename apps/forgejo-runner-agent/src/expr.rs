//! Forgejo/GitHub Actions expression evaluation for run-step fields.
//!
//! # Purpose
//!
//! This module owns evaluating the `${{ }}` expressions the agent honors when
//! preparing a run step: `if:` conditions and interpolated values in `run`,
//! `shell`, `working-directory`, and `env`. It is the only place that parses
//! the expression language, walks the context tree, and dispatches function
//! calls through the registry.
//!
//! # Design
//!
//! One small recursive-descent grammar (`||`, `&&`, `==`/`!=`, unary `!`,
//! parentheses, string and boolean literals, context paths, and `name(args)`
//! calls) evaluates over a **context tree** and a **function registry**.
//!
//! - [`Value`] is the evaluation result: null, bool, number, string, map, or
//!   list. [`Value::get_path`] walks map segments with `.`; a missing segment
//!   yields `Value::Null`, which interpolates to the empty string.
//! - [`EvalCtx`] binds one evaluation to a root `Value` (built by
//!   [`build_context`] from the task and job state), a [`FunctionRegistry`],
//!   and a [`JobStatus`]. The parser sees only generic calls; the four status
//!   functions (`success`, `failure`, `always`, `cancelled`) are dispatched
//!   against `JobStatus`, everything else against the registry.
//! - [`FunctionRegistry::builtin`] registers the pure functions (`contains`,
//!   `startsWith`, `endsWith`, `format`, `join`, `toJSON`, `fromJSON`). Adding
//!   a function is one registry entry; adding a context root is one node on the
//!   tree; neither grows the parser.
//!
//! [`interpolate`] replaces every `${{ ... }}` with the inner value's string
//! form; [`eval_bool`] strips an optional `${{ }}` wrapper and coerces to bool.
//!
//! # Requirements
//!
//! - Missing context paths MUST evaluate to the empty string (Actions
//!   compatibility), never a hard error.
//! - An unknown function MUST fail with a clear error, never pass through as
//!   raw `${{ }}` text.
//! - String `==`/`!=` comparison MUST be ASCII case-insensitive; `contains`,
//!   `startsWith`, and `endsWith` compare ASCII case-insensitively.
//! - `interpolate` MUST fail on a malformed embedded expression rather than
//!   leaving the raw form in the output.
//!
//! # Scoped simplifications (this slice)
//!
//! Only the constructs above are implemented. `hashFiles` is not registered and
//! fails the step when used. `needs`/`matrix`/`inputs` are placed on the tree
//! only when the caller supplies them (empty maps otherwise). List indexing
//! (`a[0]`) is not part of the grammar.
//!
//! # Examples
//!
//! ```rust
//! # use std::collections::HashMap;
//! # use std::path::Path;
//! # use crate::expr::{build_context, eval_bool, interpolate, EvalCtx, FunctionRegistry, JobStatus};
//! let mut env = HashMap::new();
//! env.insert("NAME".to_string(), "world".to_string());
//! let secrets = HashMap::new();
//! let vars = HashMap::new();
//! let steps_outputs = HashMap::new();
//! let root = build_context(&env, &secrets, &vars, &steps_outputs, None, Path::new("/ws"), None, None, None);
//! let registry = FunctionRegistry::builtin();
//! let ctx = EvalCtx {
//!     root: &root,
//!     registry: &registry,
//!     status: JobStatus { failed: false, cancelled: false },
//! };
//! assert_eq!(interpolate("hi ${{ env.NAME }}", &ctx).unwrap(), "hi world");
//! assert!(eval_bool("env.NAME == 'world'", &ctx).unwrap());
//! ```

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

/// The result of evaluating a sub-expression: a scalar or structured value.
///
/// Maps use `BTreeMap` so iteration and serialization order are stable for
/// tests. Numbers are `f64` (sufficient for JSON round-trips).
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Map(BTreeMap<String, Value>),
    List(Vec<Value>),
}

impl Value {
    /// Actions truthiness: null, false, empty string, zero, and empty
    /// list/map are false; everything else is true.
    pub fn as_bool(&self) -> bool {
        match self {
            Value::Null => false,
            Value::Bool(b) => *b,
            Value::Number(n) => *n != 0.0,
            Value::String(s) => !s.is_empty(),
            Value::List(list) => !list.is_empty(),
            Value::Map(map) => !map.is_empty(),
        }
    }

    /// The string form used for interpolation and string comparison.
    ///
    /// Null is the empty string; maps and lists serialize as compact JSON.
    pub fn as_string(&self) -> String {
        match self {
            Value::Null => String::new(),
            Value::Bool(b) => b.to_string(),
            Value::Number(n) => n.to_string(),
            Value::String(s) => s.clone(),
            Value::List(_) | Value::Map(_) => {
                serde_json::to_string(&value_to_json(self)).unwrap_or_default()
            }
        }
    }

    /// Walk a dotted path by map segment. A missing segment (or walking through
    /// a non-map) yields `Value::Null`, which the caller coerces to the empty
    /// string for Actions compatibility.
    pub fn get_path(&self, segments: &[&str]) -> Value {
        let mut current: &Value = self;
        for segment in segments {
            current = match current {
                Value::Map(map) => match map.get(*segment) {
                    Some(value) => value,
                    None => return Value::Null,
                },
                _ => return Value::Null,
            };
        }
        current.clone()
    }
}

/// Convert a [`Value`] to the equivalent `serde_json` value (NaN maps to null).
fn value_to_json(value: &Value) -> serde_json::Value {
    match value {
        Value::Null => serde_json::Value::Null,
        Value::Bool(b) => serde_json::Value::Bool(*b),
        Value::Number(n) => serde_json::Number::from_f64(*n)
            .map(serde_json::Value::Number)
            .unwrap_or(serde_json::Value::Null),
        Value::String(s) => serde_json::Value::String(s.clone()),
        Value::List(list) => serde_json::Value::Array(list.iter().map(value_to_json).collect()),
        Value::Map(map) => serde_json::Value::Object(
            map.iter().map(|(k, v)| (k.clone(), value_to_json(v))).collect(),
        ),
    }
}

/// Convert a `serde_json` value to the equivalent [`Value`].
fn value_from_json(value: serde_json::Value) -> Value {
    match value {
        serde_json::Value::Null => Value::Null,
        serde_json::Value::Bool(b) => Value::Bool(b),
        serde_json::Value::Number(n) => Value::Number(n.as_f64().unwrap_or(0.0)),
        serde_json::Value::String(s) => Value::String(s),
        serde_json::Value::Array(items) => Value::List(items.into_iter().map(value_from_json).collect()),
        serde_json::Value::Object(map) => Value::Map(
            map.into_iter().map(|(k, v)| (k, value_from_json(v))).collect(),
        ),
    }
}

/// The job state the status functions read while preparing a step.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct JobStatus {
    /// The job has already failed (e.g. a prior step failed with
    /// `continue-on-error`).
    pub failed: bool,
    /// The job was cancelled.
    pub cancelled: bool,
}

/// A pure expression function: arguments in, one value out.
pub type Func = fn(&[Value]) -> Result<Value, ExprError>;

/// Map from function name to implementation. The parser only sees `name(args)`;
/// it never hard-codes a function's grammar.
pub struct FunctionRegistry {
    map: HashMap<&'static str, Func>,
}

impl FunctionRegistry {
    /// The registry of pure functions this slice ships. Status functions are
    /// not here: they close over [`JobStatus`] and are dispatched by
    /// [`EvalCtx::call`].
    pub fn builtin() -> Self {
        let mut map = HashMap::new();
        map.insert("contains", fn_contains as Func);
        map.insert("startsWith", fn_starts_with as Func);
        map.insert("endsWith", fn_ends_with as Func);
        map.insert("format", fn_format as Func);
        map.insert("join", fn_join as Func);
        map.insert("toJSON", fn_to_json as Func);
        map.insert("fromJSON", fn_from_json as Func);
        FunctionRegistry { map }
    }

    /// Dispatch a pure function call. Unknown names fail with a clear error.
    pub fn call(&self, name: &str, args: &[Value]) -> Result<Value, ExprError> {
        match self.map.get(name) {
            Some(func) => func(args),
            None => Err(ExprError::UnsupportedFunction(name.to_string())),
        }
    }
}

/// The values one expression evaluation may read: a root context tree, the
/// function registry, and the job status for the status functions.
pub struct EvalCtx<'a> {
    /// The context tree, a map at the root.
    pub root: &'a Value,
    /// The pure-function registry.
    pub registry: &'a FunctionRegistry,
    /// Job status for `success`/`failure`/`always`/`cancelled`.
    pub status: JobStatus,
}

impl<'a> EvalCtx<'a> {
    /// Dispatch a function call. The four status functions read [`JobStatus`]
    /// directly; every other function is looked up in the pure registry.
    fn call(&self, name: &str, args: &[Value]) -> Result<Value, ExprError> {
        match name {
            "success" => Ok(Value::Bool(!self.status.failed)),
            "failure" => Ok(Value::Bool(self.status.failed)),
            "always" => Ok(Value::Bool(true)),
            "cancelled" => Ok(Value::Bool(self.status.cancelled)),
            other => self.registry.call(other, args),
        }
    }
}

/// Errors produced while evaluating an expression.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ExprError {
    #[error("expression parse error: {0}")]
    Parse(String),
    #[error("unsupported expression function: {0}")]
    UnsupportedFunction(String),
    #[error("expression function call error: {0}")]
    Call(String),
}

/// Build the context tree root for one step from the task and job state.
///
/// Roots: `env`, `secrets`, `vars`, `steps` (step id → `outputs` map),
/// `forgejo` and `github` (token, workspace), `runner` (os, arch), plus
/// `needs`/`matrix`/`inputs` when supplied (empty map otherwise).
///
/// The argument list is intentionally flat: each root is one call-site input,
/// so adding a root is one node here, not a struct rewrite.
#[allow(clippy::too_many_arguments)]
pub fn build_context(
    env: &HashMap<String, String>,
    secrets: &HashMap<String, String>,
    vars: &HashMap<String, String>,
    steps_outputs: &HashMap<String, HashMap<String, String>>,
    token: Option<&str>,
    workspace: &Path,
    needs: Option<&Value>,
    matrix: Option<&Value>,
    inputs: Option<&Value>,
) -> Value {
    let mut root = BTreeMap::new();
    root.insert("env".to_string(), map_of_strings(env));
    root.insert("secrets".to_string(), map_of_strings(secrets));
    root.insert("vars".to_string(), map_of_strings(vars));

    let steps: BTreeMap<String, Value> = steps_outputs
        .iter()
        .map(|(id, outputs)| {
            let mut step = BTreeMap::new();
            step.insert("outputs".to_string(), map_of_strings(outputs));
            (id.clone(), Value::Map(step))
        })
        .collect();
    root.insert("steps".to_string(), Value::Map(steps));

    let token = token.unwrap_or("").to_string();
    let workspace = workspace.display().to_string();
    let mut forgejo = BTreeMap::new();
    forgejo.insert("token".to_string(), Value::String(token.clone()));
    forgejo.insert("workspace".to_string(), Value::String(workspace.clone()));
    root.insert("forgejo".to_string(), Value::Map(forgejo.clone()));
    root.insert("github".to_string(), Value::Map(forgejo));

    let mut runner = BTreeMap::new();
    runner.insert("os".to_string(), Value::String(runner_os().to_string()));
    runner.insert("arch".to_string(), Value::String(runner_arch().to_string()));
    root.insert("runner".to_string(), Value::Map(runner));

    root.insert("needs".to_string(), needs.cloned().unwrap_or(Value::Map(BTreeMap::new())));
    root.insert("matrix".to_string(), matrix.cloned().unwrap_or(Value::Map(BTreeMap::new())));
    root.insert("inputs".to_string(), inputs.cloned().unwrap_or(Value::Map(BTreeMap::new())));

    Value::Map(root)
}

/// A string map as a `Value::Map` of string values.
fn map_of_strings(map: &HashMap<String, String>) -> Value {
    Value::Map(
        map.iter()
            .map(|(k, v)| (k.clone(), Value::String(v.clone())))
            .collect(),
    )
}

/// Replace every `${{ ... }}` in `template` with the evaluated value.
///
/// Templates with no `${{ }}` are returned unchanged. Each inner expression is
/// evaluated independently and its value substituted; substituted values are
/// not re-scanned for further expressions.
pub fn interpolate(template: &str, ctx: &EvalCtx<'_>) -> Result<String, ExprError> {
    let mut out = String::new();
    let mut rest = template;
    while let Some(start) = rest.find("${{") {
        out.push_str(&rest[..start]);
        let after_open = &rest[start + 3..];
        let Some(end) = after_open.find("}}") else {
            return Err(ExprError::Parse("unterminated ${{ }}".to_string()));
        };
        let value = eval_value(&after_open[..end], ctx)?;
        out.push_str(&value.as_string());
        rest = &after_open[end + 2..];
    }
    out.push_str(rest);
    Ok(out)
}

/// Evaluate an `if:` condition (bare or `${{ ... }}`-wrapped) to a boolean.
pub fn eval_bool(expr: &str, ctx: &EvalCtx<'_>) -> Result<bool, ExprError> {
    Ok(eval_value(strip_wrapper(expr), ctx)?.as_bool())
}

/// Strip an optional `${{ ... }}` wrapper, leaving the bare expression.
fn strip_wrapper(expr: &str) -> &str {
    let trimmed = expr.trim();
    if let Some(rest) = trimmed.strip_prefix("${{") {
        if let Some(inner) = rest.strip_suffix("}}") {
            return inner.trim();
        }
    }
    trimmed
}

/// Evaluate an expression body (already unwrapped) to a `Value`.
fn eval_value(expr: &str, ctx: &EvalCtx<'_>) -> Result<Value, ExprError> {
    let tokens = tokenize(expr)?;
    Parser::new(tokens, ctx).parse()
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Ident(String),
    Str(String),
    Dot,
    Comma,
    EqEq,
    NotEq,
    AndAnd,
    OrOr,
    Bang,
    LParen,
    RParen,
}

/// Split an expression body into tokens.
fn tokenize(src: &str) -> Result<Vec<Token>, ExprError> {
    let chars: Vec<char> = src.chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        match c {
            '.' => {
                tokens.push(Token::Dot);
                i += 1;
            }
            ',' => {
                tokens.push(Token::Comma);
                i += 1;
            }
            '(' => {
                tokens.push(Token::LParen);
                i += 1;
            }
            ')' => {
                tokens.push(Token::RParen);
                i += 1;
            }
            '=' => {
                if i + 1 < chars.len() && chars[i + 1] == '=' {
                    tokens.push(Token::EqEq);
                    i += 2;
                } else {
                    return Err(ExprError::Parse(format!("unexpected '=' at offset {i}")));
                }
            }
            '!' => {
                if i + 1 < chars.len() && chars[i + 1] == '=' {
                    tokens.push(Token::NotEq);
                    i += 2;
                } else {
                    tokens.push(Token::Bang);
                    i += 1;
                }
            }
            '&' => {
                if i + 1 < chars.len() && chars[i + 1] == '&' {
                    tokens.push(Token::AndAnd);
                    i += 2;
                } else {
                    return Err(ExprError::Parse(format!("unexpected '&' at offset {i}")));
                }
            }
            '|' => {
                if i + 1 < chars.len() && chars[i + 1] == '|' {
                    tokens.push(Token::OrOr);
                    i += 2;
                } else {
                    return Err(ExprError::Parse(format!("unexpected '|' at offset {i}")));
                }
            }
            '\'' => {
                let mut value = String::new();
                i += 1;
                loop {
                    if i >= chars.len() {
                        return Err(ExprError::Parse("unterminated string literal".to_string()));
                    }
                    if chars[i] == '\'' {
                        if i + 1 < chars.len() && chars[i + 1] == '\'' {
                            value.push('\'');
                            i += 2;
                        } else {
                            i += 1;
                            break;
                        }
                    } else {
                        value.push(chars[i]);
                        i += 1;
                    }
                }
                tokens.push(Token::Str(value));
            }
            _ if is_ident_start(c) => {
                let mut name = String::new();
                while i < chars.len() && is_ident_continue(chars[i]) {
                    name.push(chars[i]);
                    i += 1;
                }
                tokens.push(Token::Ident(name));
            }
            other => {
                return Err(ExprError::Parse(format!(
                    "unexpected character {other:?} at offset {i}"
                )));
            }
        }
    }
    Ok(tokens)
}

fn is_ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}

fn is_ident_continue(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

/// A recursive-descent parser over a token stream, bound to one [`EvalCtx`].
struct Parser<'a> {
    tokens: Vec<Token>,
    pos: usize,
    ctx: &'a EvalCtx<'a>,
}

impl<'a> Parser<'a> {
    fn new(tokens: Vec<Token>, ctx: &'a EvalCtx<'a>) -> Self {
        Self { tokens, pos: 0, ctx }
    }

    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<Token> {
        let token = self.tokens.get(self.pos).cloned();
        if token.is_some() {
            self.pos += 1;
        }
        token
    }

    /// Parse the whole token stream to a value, rejecting trailing input.
    fn parse(&mut self) -> Result<Value, ExprError> {
        let value = self.or_expr()?;
        if self.pos != self.tokens.len() {
            return Err(ExprError::Parse(format!(
                "unexpected trailing input at token {}",
                self.pos
            )));
        }
        Ok(value)
    }

    fn or_expr(&mut self) -> Result<Value, ExprError> {
        let mut left = self.and_expr()?;
        while matches!(self.peek(), Some(Token::OrOr)) {
            self.next();
            let right = self.and_expr()?;
            left = Value::Bool(left.as_bool() || right.as_bool());
        }
        Ok(left)
    }

    fn and_expr(&mut self) -> Result<Value, ExprError> {
        let mut left = self.equality()?;
        while matches!(self.peek(), Some(Token::AndAnd)) {
            self.next();
            let right = self.equality()?;
            left = Value::Bool(left.as_bool() && right.as_bool());
        }
        Ok(left)
    }

    fn equality(&mut self) -> Result<Value, ExprError> {
        let mut left = self.unary()?;
        loop {
            match self.peek() {
                Some(Token::EqEq) => {
                    self.next();
                    let right = self.unary()?;
                    left = Value::Bool(left.as_string().eq_ignore_ascii_case(&right.as_string()));
                }
                Some(Token::NotEq) => {
                    self.next();
                    let right = self.unary()?;
                    left = Value::Bool(!left.as_string().eq_ignore_ascii_case(&right.as_string()));
                }
                _ => break,
            }
        }
        Ok(left)
    }

    fn unary(&mut self) -> Result<Value, ExprError> {
        if matches!(self.peek(), Some(Token::Bang)) {
            self.next();
            let value = self.unary()?;
            return Ok(Value::Bool(!value.as_bool()));
        }
        self.primary()
    }

    fn primary(&mut self) -> Result<Value, ExprError> {
        match self.next() {
            Some(Token::Str(s)) => Ok(Value::String(s)),
            Some(Token::LParen) => {
                let value = self.or_expr()?;
                self.expect_rparen()?;
                Ok(value)
            }
            Some(Token::Ident(name)) => self.ident_value(name),
            Some(other) => Err(ExprError::Parse(format!("unexpected token {other:?}"))),
            None => Err(ExprError::Parse("unexpected end of expression".to_string())),
        }
    }

    fn expect_rparen(&mut self) -> Result<(), ExprError> {
        match self.next() {
            Some(Token::RParen) => Ok(()),
            Some(other) => Err(ExprError::Parse(format!(
                "expected ')' but found {other:?}"
            ))),
            None => Err(ExprError::Parse(
                "expected ')' before end of expression".to_string(),
            )),
        }
    }

    /// Handle an identifier: a boolean literal, a `name(args)` call (which may
    /// be followed by a `.`-path), or the first segment of a context path.
    fn ident_value(&mut self, name: String) -> Result<Value, ExprError> {
        if name == "true" || name == "false" {
            if matches!(self.peek(), Some(Token::Dot) | Some(Token::LParen)) {
                return Err(ExprError::Parse(format!(
                    "unexpected token after boolean literal {name:?}"
                )));
            }
            return Ok(Value::Bool(name == "true"));
        }

        if matches!(self.peek(), Some(Token::LParen)) {
            self.next();
            let mut args = Vec::new();
            if !matches!(self.peek(), Some(Token::RParen)) {
                loop {
                    args.push(self.or_expr()?);
                    if matches!(self.peek(), Some(Token::Comma)) {
                        self.next();
                    } else {
                        break;
                    }
                }
            }
            self.expect_rparen()?;
            let value = self.ctx.call(&name, &args)?;
            return self.postfix_path(value);
        }

        let mut segments = vec![name];
        while matches!(self.peek(), Some(Token::Dot)) {
            self.next();
            match self.next() {
                Some(Token::Ident(segment)) => segments.push(segment),
                Some(other) => {
                    return Err(ExprError::Parse(format!(
                        "expected identifier after '.' but found {other:?}"
                    )));
                }
                None => {
                    return Err(ExprError::Parse(
                        "expected identifier after '.' before end of expression".to_string(),
                    ));
                }
            }
        }
        let segments: Vec<&str> = segments.iter().map(String::as_str).collect();
        Ok(self.ctx.root.get_path(&segments))
    }

    /// Walk a `.`-path after a call result (e.g. `fromJSON('...').a.b`).
    fn postfix_path(&mut self, mut value: Value) -> Result<Value, ExprError> {
        while matches!(self.peek(), Some(Token::Dot)) {
            self.next();
            let segment = match self.next() {
                Some(Token::Ident(segment)) => segment,
                Some(other) => {
                    return Err(ExprError::Parse(format!(
                        "expected identifier after '.' but found {other:?}"
                    )));
                }
                None => {
                    return Err(ExprError::Parse(
                        "expected identifier after '.' before end of expression".to_string(),
                    ));
                }
            };
            value = value.get_path(&[&segment]);
        }
        Ok(value)
    }
}

/// Fail when a function does not receive exactly `expected` arguments.
fn arity(args: &[Value], expected: usize, name: &str) -> Result<(), ExprError> {
    if args.len() != expected {
        return Err(ExprError::Call(format!(
            "{name} expects {expected} argument(s), got {}",
            args.len()
        )));
    }
    Ok(())
}

/// ASCII case-insensitive substring search.
fn contains_ignore_case(haystack: &str, needle: &str) -> bool {
    haystack
        .to_ascii_lowercase()
        .contains(&needle.to_ascii_lowercase())
}

/// `contains(search, item)`: string substring or list membership.
fn fn_contains(args: &[Value]) -> Result<Value, ExprError> {
    arity(args, 2, "contains")?;
    let item = args[1].as_string();
    let found = match &args[0] {
        Value::List(list) => list
            .iter()
            .any(|value| value.as_string().eq_ignore_ascii_case(&item)),
        other => contains_ignore_case(&other.as_string(), &item),
    };
    Ok(Value::Bool(found))
}

/// `startsWith(searchString, searchValue)`: ASCII case-insensitive prefix.
fn fn_starts_with(args: &[Value]) -> Result<Value, ExprError> {
    arity(args, 2, "startsWith")?;
    let search = args[0].as_string().to_ascii_lowercase();
    let prefix = args[1].as_string().to_ascii_lowercase();
    Ok(Value::Bool(search.starts_with(&prefix)))
}

/// `endsWith(searchString, searchValue)`: ASCII case-insensitive suffix.
fn fn_ends_with(args: &[Value]) -> Result<Value, ExprError> {
    arity(args, 2, "endsWith")?;
    let search = args[0].as_string().to_ascii_lowercase();
    let suffix = args[1].as_string().to_ascii_lowercase();
    Ok(Value::Bool(search.ends_with(&suffix)))
}

/// `format(str, ...)`: replace `{0}`, `{1}`, ... with the later arguments.
fn fn_format(args: &[Value]) -> Result<Value, ExprError> {
    if args.is_empty() {
        return Err(ExprError::Call(
            "format expects at least one argument".to_string(),
        ));
    }
    let mut out = args[0].as_string();
    for (index, value) in args[1..].iter().enumerate() {
        out = out.replace(&format!("{{{index}}}"), &value.as_string());
    }
    Ok(Value::String(out))
}

/// `join(array, separator?)`: join a list (or a string's characters) with a
/// separator, defaulting to `,`.
fn fn_join(args: &[Value]) -> Result<Value, ExprError> {
    if args.is_empty() || args.len() > 2 {
        return Err(ExprError::Call(format!(
            "join expects 1 or 2 arguments, got {}",
            args.len()
        )));
    }
    let separator = if args.len() == 2 {
        args[1].as_string()
    } else {
        ",".to_string()
    };
    let joined = match &args[0] {
        Value::List(list) => list
            .iter()
            .map(Value::as_string)
            .collect::<Vec<_>>()
            .join(&separator),
        Value::String(s) => s
            .chars()
            .map(|c| c.to_string())
            .collect::<Vec<_>>()
            .join(&separator),
        other => other.as_string(),
    };
    Ok(Value::String(joined))
}

/// `toJSON(value)`: serialize the value as a JSON string.
fn fn_to_json(args: &[Value]) -> Result<Value, ExprError> {
    arity(args, 1, "toJSON")?;
    serde_json::to_string(&value_to_json(&args[0]))
        .map(Value::String)
        .map_err(|err| ExprError::Call(format!("toJSON failed: {err}")))
}

/// `fromJSON(value)`: parse a JSON string to a [`Value`].
fn fn_from_json(args: &[Value]) -> Result<Value, ExprError> {
    arity(args, 1, "fromJSON")?;
    let parsed: serde_json::Value = serde_json::from_str(&args[0].as_string())
        .map_err(|err| ExprError::Call(format!("fromJSON failed: {err}")))?;
    Ok(value_from_json(parsed))
}

/// Map `std::env::consts::OS` to the GitHub `runner.os` name.
fn runner_os() -> &'static str {
    match std::env::consts::OS {
        "linux" => "Linux",
        "windows" => "Windows",
        "macos" => "macOS",
        _ => "undefined",
    }
}

/// Map `std::env::consts::ARCH` to the GitHub `runner.arch` name.
fn runner_arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "X64",
        "aarch64" => "ARM64",
        "x86" => "X86",
        "arm" => "ARM",
        _ => "undefined",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// Test fixture holding owned context values and the built root tree.
    struct Ctx {
        env_map: HashMap<String, String>,
        secrets: HashMap<String, String>,
        vars: HashMap<String, String>,
        steps_outputs: HashMap<String, HashMap<String, String>>,
        token: Option<String>,
        workspace: PathBuf,
        job_has_failed: bool,
        registry: FunctionRegistry,
        root: Value,
    }

    impl Ctx {
        fn new() -> Self {
            let mut ctx = Self {
                env_map: HashMap::new(),
                secrets: HashMap::new(),
                vars: HashMap::new(),
                steps_outputs: HashMap::new(),
                token: None,
                workspace: PathBuf::from("/ws"),
                job_has_failed: false,
                registry: FunctionRegistry::builtin(),
                root: Value::Null,
            };
            ctx.rebuild();
            ctx
        }

        /// Rebuild the context tree after mutating any context field.
        fn rebuild(&mut self) {
            self.root = build_context(
                &self.env_map,
                &self.secrets,
                &self.vars,
                &self.steps_outputs,
                self.token.as_deref(),
                &self.workspace,
                None,
                None,
                None,
            );
        }

        fn eval(&self) -> EvalCtx<'_> {
            EvalCtx {
                root: &self.root,
                registry: &self.registry,
                status: JobStatus {
                    failed: self.job_has_failed,
                    cancelled: false,
                },
            }
        }
    }

    #[test]
    fn interpolates_env_and_secrets() {
        let mut ctx = Ctx::new();
        ctx.env_map.insert("NAME".to_string(), "world".to_string());
        ctx.secrets.insert("API_KEY".to_string(), "hunter2".to_string());
        ctx.rebuild();
        let expr = ctx.eval();
        assert_eq!(
            interpolate("hi ${{ env.NAME }}", &expr).unwrap(),
            "hi world"
        );
        assert_eq!(
            interpolate("${{ secrets.API_KEY }}", &expr).unwrap(),
            "hunter2"
        );
        assert_eq!(
            interpolate("${{ env.NAME }}-${{ secrets.API_KEY }}", &expr).unwrap(),
            "world-hunter2"
        );
    }

    #[test]
    fn resolves_steps_outputs_and_vars() {
        let mut ctx = Ctx::new();
        ctx.vars.insert("MODE".to_string(), "prod".to_string());
        let mut outputs = HashMap::new();
        outputs.insert("answer".to_string(), "42".to_string());
        ctx.steps_outputs.insert("a".to_string(), outputs);
        ctx.rebuild();
        let expr = ctx.eval();
        assert!(eval_bool("steps.a.outputs.answer == '42'", &expr).unwrap());
        assert!(eval_bool("vars.MODE == 'PROD'", &expr).unwrap());
    }

    #[test]
    fn equality_is_case_insensitive_and_supports_not_equal() {
        let ctx = Ctx::new();
        let expr = ctx.eval();
        assert!(eval_bool("'Hello' == 'hello'", &expr).unwrap());
        assert!(eval_bool("'a' != 'b'", &expr).unwrap());
        assert!(!eval_bool("'a' == 'b'", &expr).unwrap());
    }

    #[test]
    fn boolean_operators_and_precedence() {
        let ctx = Ctx::new();
        let expr = ctx.eval();
        assert!(eval_bool("true && !false", &expr).unwrap());
        assert!(eval_bool("false || true", &expr).unwrap());
        assert!(eval_bool("!(false && true)", &expr).unwrap());
        assert!(!eval_bool("true && false", &expr).unwrap());
        assert!(!eval_bool("!true", &expr).unwrap());
        // `&&` binds tighter than `||`.
        assert!(eval_bool("false || true && false || true", &expr).unwrap());
    }

    #[test]
    fn eval_bool_strips_wrapper_or_accepts_bare() {
        let ctx = Ctx::new();
        assert!(eval_bool("${{ success() }}", &ctx.eval()).unwrap());
        assert!(eval_bool("success()", &ctx.eval()).unwrap());
        assert!(eval_bool("${{ true }}", &ctx.eval()).unwrap());
        assert!(eval_bool("true", &ctx.eval()).unwrap());
    }

    #[test]
    fn status_functions_reflect_job_failure() {
        let mut ctx = Ctx::new();
        {
            let expr = ctx.eval();
            assert!(eval_bool("success()", &expr).unwrap());
            assert!(!eval_bool("failure()", &expr).unwrap());
        }
        ctx.job_has_failed = true;
        ctx.rebuild();
        let expr = ctx.eval();
        assert!(!eval_bool("success()", &expr).unwrap());
        assert!(eval_bool("failure()", &expr).unwrap());
        assert!(eval_bool("always()", &expr).unwrap());
        assert!(!eval_bool("cancelled()", &expr).unwrap());
    }

    #[test]
    fn resolves_forgejo_and_github_contexts() {
        let mut ctx = Ctx::new();
        ctx.token = Some("jobtok".to_string());
        ctx.rebuild();
        let expr = ctx.eval();
        assert!(eval_bool("forgejo.token == 'jobtok'", &expr).unwrap());
        assert!(eval_bool("github.token == 'jobtok'", &expr).unwrap());
        assert!(eval_bool("forgejo.workspace == '/ws'", &expr).unwrap());
        assert!(eval_bool("github.workspace == '/ws'", &expr).unwrap());
    }

    #[test]
    fn runner_os_and_arch_map_to_github_names() {
        let ctx = Ctx::new();
        let expr = ctx.eval();
        let os = interpolate("${{ runner.os }}", &expr).unwrap();
        assert!(matches!(
            os.as_str(),
            "Linux" | "Windows" | "macOS" | "undefined"
        ));
        let arch = interpolate("${{ runner.arch }}", &expr).unwrap();
        assert!(matches!(
            arch.as_str(),
            "X64" | "ARM64" | "X86" | "ARM" | "undefined"
        ));
    }

    #[test]
    fn absent_context_keys_evaluate_to_empty_string() {
        let ctx = Ctx::new();
        let expr = ctx.eval();
        assert_eq!(interpolate("${{ env.MISSING }}", &expr).unwrap(), "");
        assert!(eval_bool("env.MISSING == ''", &expr).unwrap());
        assert!(eval_bool("forgejo.token == ''", &expr).unwrap());
    }

    #[test]
    fn string_literal_supports_doubled_quote() {
        let ctx = Ctx::new();
        assert!(eval_bool("'it''s' == 'it''s'", &ctx.eval()).unwrap());
    }

    #[test]
    fn missing_path_and_unknown_root_evaluate_to_empty() {
        let ctx = Ctx::new();
        let expr = ctx.eval();
        // A path through a scalar/absent key, an unknown root, and an absent
        // needs node all resolve to the empty string.
        assert!(eval_bool("env.a.b == ''", &expr).unwrap());
        assert!(eval_bool("runner.os.extra == ''", &expr).unwrap());
        assert!(eval_bool("needs.a.outputs.b == ''", &expr).unwrap());
        assert!(eval_bool("foo.bar == ''", &expr).unwrap());
    }

    #[test]
    fn unknown_function_fails() {
        let ctx = Ctx::new();
        let expr = ctx.eval();
        assert!(matches!(
            eval_bool("hashFiles('**/*.rs')", &expr),
            Err(ExprError::UnsupportedFunction(_))
        ));
        assert!(matches!(
            eval_bool("noSuchFn('x')", &expr),
            Err(ExprError::UnsupportedFunction(_))
        ));
    }

    #[test]
    fn contains_matches_substring_case_insensitively() {
        let ctx = Ctx::new();
        let expr = ctx.eval();
        assert!(eval_bool("contains('Hello world', 'WORLD')", &expr).unwrap());
        assert!(!eval_bool("contains('Hello world', 'absent')", &expr).unwrap());
    }

    #[test]
    fn contains_matches_list_membership() {
        let ctx = Ctx::new();
        let expr = ctx.eval();
        assert!(eval_bool("contains(fromJSON('[\"a\",\"b\"]'), 'b')", &expr).unwrap());
        assert!(!eval_bool("contains(fromJSON('[\"a\",\"b\"]'), 'c')", &expr).unwrap());
    }

    #[test]
    fn starts_with_and_ends_with_are_case_insensitive() {
        let ctx = Ctx::new();
        let expr = ctx.eval();
        assert!(eval_bool("startsWith('Hello', 'he')", &expr).unwrap());
        assert!(eval_bool("endsWith('Hello', 'LO')", &expr).unwrap());
        assert!(!eval_bool("startsWith('Hello', 'x')", &expr).unwrap());
    }

    #[test]
    fn format_replaces_numbered_placeholders() {
        let ctx = Ctx::new();
        let expr = ctx.eval();
        assert_eq!(
            interpolate("${{ format('{0} and {1}', 'a', 'b') }}", &expr).unwrap(),
            "a and b"
        );
        assert_eq!(
            interpolate("${{ format('{0}{0}', 'x') }}", &expr).unwrap(),
            "xx"
        );
        assert_eq!(
            interpolate("${{ format('no placeholders', 'ignored') }}", &expr).unwrap(),
            "no placeholders"
        );
    }

    #[test]
    fn join_joins_list_with_separator() {
        let ctx = Ctx::new();
        let expr = ctx.eval();
        assert_eq!(
            interpolate("${{ join(fromJSON('[\"a\",\"b\",\"c\"]'), '-') }}", &expr).unwrap(),
            "a-b-c"
        );
        assert_eq!(
            interpolate("${{ join(fromJSON('[\"a\",\"b\"]')) }}", &expr).unwrap(),
            "a,b"
        );
    }

    #[test]
    fn to_json_and_from_json() {
        let ctx = Ctx::new();
        let expr = ctx.eval();
        assert_eq!(
            interpolate("${{ toJSON('hi') }}", &expr).unwrap(),
            "\"hi\""
        );
        assert!(eval_bool("fromJSON('{\"a\": 1}').a == '1'", &expr).unwrap());
        assert!(eval_bool("contains(toJSON(fromJSON('{\"a\": 1}')), 'a')", &expr).unwrap());
        assert!(matches!(
            eval_bool("fromJSON('not json')", &expr),
            Err(ExprError::Call(_))
        ));
    }

    #[test]
    fn path_walk_on_nested_maps() {
        let ctx = Ctx::new();
        let expr = ctx.eval();
        assert!(eval_bool(
            "fromJSON('{\"outer\":{\"inner\":\"value\"}}').outer.inner == 'value'",
            &expr
        )
        .unwrap());
    }

    #[test]
    fn malformed_expression_fails() {
        let ctx = Ctx::new();
        let expr = ctx.eval();
        assert!(matches!(
            interpolate("${{ env.NAME", &expr),
            Err(ExprError::Parse(_))
        ));
        assert!(matches!(eval_bool("'unterminated", &expr), Err(ExprError::Parse(_))));
        assert!(matches!(eval_bool("true &&", &expr), Err(ExprError::Parse(_))));
    }
}
