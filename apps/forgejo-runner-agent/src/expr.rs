//! Forgejo/GitHub Actions expression evaluation for run-step fields.
//!
//! # Purpose
//!
//! This module owns evaluating the `${{ }}` expressions the agent honors when
//! preparing a run step: `if:` conditions and interpolated values in `run`,
//! `shell`, `working-directory`, and `env`. It is the only place that parses
//! the expression language and resolves context values from the task.
//!
//! # Design
//!
//! `ExprEnv` carries the values an expression may read: the step `env` map,
//! the task `secrets` and `vars`, accumulated `steps` outputs, the job token,
//! the workspace path, and whether the job has already failed.
//!
//! `interpolate` replaces every `${{ ... }}` in a template with the string form
//! of the inner expression's value; `eval_bool` strips an optional `${{ }}`
//! wrapper and coerces the result to a boolean for `if:`. Both share one small
//! recursive-descent parser that gives `||`, `&&`, `==`/`!=`, and unary `!`
//! their standard precedence over string literals, boolean literals, context
//! lookups, and the status functions.
//!
//! # Requirements
//!
//! - Context lookups resolve to an empty string when the key is absent (matching
//!   Actions), but property access outside the listed contexts MUST fail.
//! - String `==`/`!=` comparison MUST be ASCII case-insensitive.
//! - Unsupported functions and contexts MUST fail with a clear error, never be
//!   passed through as raw `${{ }}` text.
//! - `interpolate` MUST fail when an embedded expression is malformed rather
//!   than leaving the raw form in the output.
//!
//! # Scoped simplifications (this slice)
//!
//! Only the constructs above are implemented. `hashFiles`, `contains`, `format`,
//! `fromJSON`, `toJSON`, `join`, `matrix`, and `needs` are not implemented and
//! fail the step when used. `env` lookup is exact-match (case-sensitive), not
//! the Windows case-insensitive lookup.
//!
//! # Examples
//!
//! ```rust
//! # use std::collections::HashMap;
//! # use std::path::Path;
//! # use crate::expr::{eval_bool, interpolate, ExprEnv};
//! let mut env = HashMap::new();
//! env.insert("NAME".to_string(), "world".to_string());
//! let secrets = HashMap::new();
//! let vars = HashMap::new();
//! let steps_outputs = HashMap::new();
//! let ctx = ExprEnv {
//!     env: &env,
//!     secrets: &secrets,
//!     vars: &vars,
//!     steps_outputs: &steps_outputs,
//!     token: None,
//!     workspace: Path::new("/ws"),
//!     job_has_failed: false,
//! };
//! assert_eq!(interpolate("hi ${{ env.NAME }}", &ctx).unwrap(), "hi world");
//! assert!(eval_bool("env.NAME == 'world'", &ctx).unwrap());
//! ```

use std::collections::HashMap;
use std::path::Path;

/// Values an expression may read while preparing one run step.
pub struct ExprEnv<'a> {
    pub env: &'a HashMap<String, String>,
    pub secrets: &'a HashMap<String, String>,
    pub vars: &'a HashMap<String, String>,
    pub steps_outputs: &'a HashMap<String, HashMap<String, String>>,
    pub token: Option<&'a str>,
    pub workspace: &'a Path,
    pub job_has_failed: bool,
}

/// Errors produced while evaluating an expression.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ExprError {
    #[error("expression parse error: {0}")]
    Parse(String),
    #[error("unsupported expression function: {0}")]
    UnsupportedFunction(String),
    #[error("unsupported expression context: {0}")]
    UnsupportedContext(String),
    #[error("expression property access outside listed contexts: {0}")]
    UnsupportedProperty(String),
}

/// Replace every `${{ ... }}` in `template` with the evaluated value.
///
/// Templates with no `${{ }}` are returned unchanged. Each inner expression is
/// evaluated independently and its value substituted; substituted values are
/// not re-scanned for further expressions.
pub fn interpolate(template: &str, ctx: &ExprEnv<'_>) -> Result<String, ExprError> {
    let mut out = String::new();
    let mut rest = template;
    while let Some(start) = rest.find("${{") {
        out.push_str(&rest[..start]);
        let after_open = &rest[start + 3..];
        let Some(end) = after_open.find("}}") else {
            return Err(ExprError::Parse("unterminated ${{ }}".to_string()));
        };
        let value = eval_value(&after_open[..end], ctx)?;
        out.push_str(&to_str(&value));
        rest = &after_open[end + 2..];
    }
    out.push_str(rest);
    Ok(out)
}

/// Evaluate an `if:` condition (bare or `${{ ... }}`-wrapped) to a boolean.
pub fn eval_bool(expr: &str, ctx: &ExprEnv<'_>) -> Result<bool, ExprError> {
    Ok(to_bool(&eval_value(strip_wrapper(expr), ctx)?))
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
fn eval_value(expr: &str, ctx: &ExprEnv<'_>) -> Result<Value, ExprError> {
    let tokens = tokenize(expr)?;
    Parser::new(tokens, ctx).parse()
}

/// The result of evaluating a sub-expression.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Value {
    Str(String),
    Bool(bool),
}

/// Coerce a value to boolean for `&&` / `||` / `!` / `if:`.
///
/// A boolean is itself; a string is true when non-empty (matching Actions).
fn to_bool(value: &Value) -> bool {
    match value {
        Value::Bool(b) => *b,
        Value::Str(s) => !s.is_empty(),
    }
}

/// The string form of a value, for substitution and string comparison.
fn to_str(value: &Value) -> String {
    match value {
        Value::Bool(b) => b.to_string(),
        Value::Str(s) => s.clone(),
    }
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

/// A recursive-descent parser over a token stream, bound to one `ExprEnv`.
struct Parser<'a> {
    tokens: Vec<Token>,
    pos: usize,
    ctx: &'a ExprEnv<'a>,
}

impl<'a> Parser<'a> {
    fn new(tokens: Vec<Token>, ctx: &'a ExprEnv<'a>) -> Self {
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
            left = Value::Bool(to_bool(&left) || to_bool(&right));
        }
        Ok(left)
    }

    fn and_expr(&mut self) -> Result<Value, ExprError> {
        let mut left = self.equality()?;
        while matches!(self.peek(), Some(Token::AndAnd)) {
            self.next();
            let right = self.equality()?;
            left = Value::Bool(to_bool(&left) && to_bool(&right));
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
                    left = Value::Bool(to_str(&left).eq_ignore_ascii_case(&to_str(&right)));
                }
                Some(Token::NotEq) => {
                    self.next();
                    let right = self.unary()?;
                    left = Value::Bool(!to_str(&left).eq_ignore_ascii_case(&to_str(&right)));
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
            return Ok(Value::Bool(!to_bool(&value)));
        }
        self.primary()
    }

    fn primary(&mut self) -> Result<Value, ExprError> {
        match self.next() {
            Some(Token::Str(s)) => Ok(Value::Str(s)),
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

    /// Handle an identifier: boolean literal, status function call, or the
    /// first segment of a dotted context path.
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
            return match name.as_str() {
                "success" | "failure" | "always" | "cancelled" => {
                    self.expect_rparen()?;
                    Ok(match name.as_str() {
                        "success" => Value::Bool(!self.ctx.job_has_failed),
                        "failure" => Value::Bool(self.ctx.job_has_failed),
                        "always" => Value::Bool(true),
                        "cancelled" => Value::Bool(false),
                        _ => unreachable!("matched above"),
                    })
                }
                other => Err(ExprError::UnsupportedFunction(other.to_string())),
            };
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
        resolve_path(&segments, self.ctx)
    }
}

/// Resolve a dotted context path (`env.NAME`, `steps.ID.outputs.NAME`, ...).
fn resolve_path(segments: &[String], ctx: &ExprEnv<'_>) -> Result<Value, ExprError> {
    match segments[0].as_str() {
        "env" => lookup_single(segments, ctx.env),
        "secrets" => lookup_single(segments, ctx.secrets),
        "vars" => lookup_single(segments, ctx.vars),
        "steps" => resolve_steps(segments, ctx),
        "forgejo" | "github" => resolve_forgejo(segments, ctx),
        "runner" => resolve_runner(segments),
        other => Err(ExprError::UnsupportedContext(other.to_string())),
    }
}

/// Resolve a single-level `root.KEY` lookup to a string (empty when absent).
fn lookup_single(segments: &[String], map: &HashMap<String, String>) -> Result<Value, ExprError> {
    if segments.len() != 2 {
        return Err(ExprError::UnsupportedProperty(segments.join(".")));
    }
    Ok(Value::Str(map.get(&segments[1]).cloned().unwrap_or_default()))
}

/// Resolve `steps.ID.outputs.NAME` to the accumulated output (empty if absent).
fn resolve_steps(segments: &[String], ctx: &ExprEnv<'_>) -> Result<Value, ExprError> {
    if segments.len() != 4 || !segments[2].eq_ignore_ascii_case("outputs") {
        return Err(ExprError::UnsupportedProperty(segments.join(".")));
    }
    let value = ctx
        .steps_outputs
        .get(&segments[1])
        .and_then(|outputs| outputs.get(&segments[3]))
        .cloned()
        .unwrap_or_default();
    Ok(Value::Str(value))
}

/// Resolve `forgejo.*` / `github.*` to the token or workspace path.
fn resolve_forgejo(segments: &[String], ctx: &ExprEnv<'_>) -> Result<Value, ExprError> {
    if segments.len() != 2 {
        return Err(ExprError::UnsupportedProperty(segments.join(".")));
    }
    let property = segments[1].as_str();
    if property.eq_ignore_ascii_case("token") {
        Ok(Value::Str(ctx.token.unwrap_or("").to_string()))
    } else if property.eq_ignore_ascii_case("workspace") {
        Ok(Value::Str(ctx.workspace.display().to_string()))
    } else {
        Err(ExprError::UnsupportedProperty(segments.join(".")))
    }
}

/// Resolve `runner.os` / `runner.arch` to GitHub's host names.
fn resolve_runner(segments: &[String]) -> Result<Value, ExprError> {
    if segments.len() != 2 {
        return Err(ExprError::UnsupportedProperty(segments.join(".")));
    }
    match segments[1].as_str() {
        "os" => Ok(Value::Str(runner_os().to_string())),
        "arch" => Ok(Value::Str(runner_arch().to_string())),
        _ => Err(ExprError::UnsupportedProperty(segments.join("."))),
    }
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

    /// Test fixture holding owned context values and exposing an `ExprEnv`.
    struct Ctx {
        env_map: HashMap<String, String>,
        secrets: HashMap<String, String>,
        vars: HashMap<String, String>,
        steps_outputs: HashMap<String, HashMap<String, String>>,
        token: Option<String>,
        workspace: PathBuf,
        job_has_failed: bool,
    }

    impl Ctx {
        fn new() -> Self {
            Self {
                env_map: HashMap::new(),
                secrets: HashMap::new(),
                vars: HashMap::new(),
                steps_outputs: HashMap::new(),
                token: None,
                workspace: PathBuf::from("/ws"),
                job_has_failed: false,
            }
        }

        fn expr(&self) -> ExprEnv<'_> {
            ExprEnv {
                env: &self.env_map,
                secrets: &self.secrets,
                vars: &self.vars,
                steps_outputs: &self.steps_outputs,
                token: self.token.as_deref(),
                workspace: &self.workspace,
                job_has_failed: self.job_has_failed,
            }
        }
    }

    #[test]
    fn interpolates_env_and_secrets() {
        let mut ctx = Ctx::new();
        ctx.env_map.insert("NAME".to_string(), "world".to_string());
        ctx.secrets.insert("API_KEY".to_string(), "hunter2".to_string());
        assert_eq!(
            interpolate("hi ${{ env.NAME }}", &ctx.expr()).unwrap(),
            "hi world"
        );
        assert_eq!(
            interpolate("${{ secrets.API_KEY }}", &ctx.expr()).unwrap(),
            "hunter2"
        );
        assert_eq!(
            interpolate("${{ env.NAME }}-${{ secrets.API_KEY }}", &ctx.expr()).unwrap(),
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
        let expr = ctx.expr();
        assert!(eval_bool("steps.a.outputs.answer == '42'", &expr).unwrap());
        assert!(eval_bool("vars.MODE == 'PROD'", &expr).unwrap());
    }

    #[test]
    fn equality_is_case_insensitive_and_supports_not_equal() {
        let ctx = Ctx::new();
        let expr = ctx.expr();
        assert!(eval_bool("'Hello' == 'hello'", &expr).unwrap());
        assert!(eval_bool("'a' != 'b'", &expr).unwrap());
        assert!(!eval_bool("'a' == 'b'", &expr).unwrap());
    }

    #[test]
    fn boolean_operators_and_precedence() {
        let ctx = Ctx::new();
        let expr = ctx.expr();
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
        assert!(eval_bool("${{ success() }}", &ctx.expr()).unwrap());
        assert!(eval_bool("success()", &ctx.expr()).unwrap());
        assert!(eval_bool("${{ true }}", &ctx.expr()).unwrap());
        assert!(eval_bool("true", &ctx.expr()).unwrap());
    }

    #[test]
    fn status_functions_reflect_job_failure() {
        let mut ctx = Ctx::new();
        assert!(eval_bool("success()", &ctx.expr()).unwrap());
        assert!(!eval_bool("failure()", &ctx.expr()).unwrap());
        ctx.job_has_failed = true;
        let expr = ctx.expr();
        assert!(!eval_bool("success()", &expr).unwrap());
        assert!(eval_bool("failure()", &expr).unwrap());
        assert!(eval_bool("always()", &expr).unwrap());
        assert!(!eval_bool("cancelled()", &expr).unwrap());
    }

    #[test]
    fn resolves_forgejo_and_github_contexts() {
        let mut ctx = Ctx::new();
        ctx.token = Some("jobtok".to_string());
        let expr = ctx.expr();
        assert!(eval_bool("forgejo.token == 'jobtok'", &expr).unwrap());
        assert!(eval_bool("github.token == 'jobtok'", &expr).unwrap());
        assert!(eval_bool("forgejo.workspace == '/ws'", &expr).unwrap());
        assert!(eval_bool("github.workspace == '/ws'", &expr).unwrap());
    }

    #[test]
    fn runner_os_and_arch_map_to_github_names() {
        let ctx = Ctx::new();
        let expr = ctx.expr();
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
        let expr = ctx.expr();
        assert_eq!(interpolate("${{ env.MISSING }}", &expr).unwrap(), "");
        assert!(eval_bool("env.MISSING == ''", &expr).unwrap());
        assert!(eval_bool("forgejo.token == ''", &expr).unwrap());
    }

    #[test]
    fn string_literal_supports_doubled_quote() {
        let ctx = Ctx::new();
        assert!(eval_bool("'it''s' == 'it''s'", &ctx.expr()).unwrap());
    }

    #[test]
    fn unsupported_constructs_fail_clearly() {
        let ctx = Ctx::new();
        let expr = ctx.expr();
        assert!(matches!(
            eval_bool("contains('a','b')", &expr),
            Err(ExprError::UnsupportedFunction(_))
        ));
        assert!(matches!(
            eval_bool("hashFiles('**/*.rs')", &expr),
            Err(ExprError::UnsupportedFunction(_))
        ));
        assert!(matches!(
            eval_bool("needs.a.outputs.b", &expr),
            Err(ExprError::UnsupportedContext(_))
        ));
        assert!(matches!(
            eval_bool("env.a.b", &expr),
            Err(ExprError::UnsupportedProperty(_))
        ));
        assert!(matches!(
            eval_bool("runner.os.extra", &expr),
            Err(ExprError::UnsupportedProperty(_))
        ));
    }

    #[test]
    fn malformed_expression_fails() {
        let ctx = Ctx::new();
        let expr = ctx.expr();
        assert!(matches!(
            interpolate("${{ env.NAME", &expr),
            Err(ExprError::Parse(_))
        ));
        assert!(matches!(eval_bool("'unterminated", &expr), Err(ExprError::Parse(_))));
        assert!(matches!(eval_bool("true &&", &expr), Err(ExprError::Parse(_))));
    }
}
