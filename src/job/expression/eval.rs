use sha2::{Digest, Sha256};
use tracing::debug;

use super::ExprContext;
use super::parser::{BinOp, Expr, PropertySegment};
use super::value::{Value, ordinal_ignore_case, ordinal_key};

struct Evaluation<'a, 'b> {
    context: &'a ExprContext<'b>,
    roots: Value,
}
impl<'a, 'b> std::ops::Deref for Evaluation<'a, 'b> {
    type Target = ExprContext<'b>;
    fn deref(&self) -> &Self::Target {
        self.context
    }
}
pub(crate) fn eval(expr: &Expr, ctx: &ExprContext) -> Result<Value, String> {
    let evaluation = Evaluation {
        context: ctx,
        roots: super::context::snapshot(ctx),
    };
    eval_inner(expr, &evaluation)
}
fn eval_inner(expr: &Expr, ctx: &Evaluation<'_, '_>) -> Result<Value, String> {
    match expr {
        Expr::Literal(v) => Ok(v.clone()),
        Expr::Property(segments) => resolve_property(segments, ctx),
        Expr::Call(name, args) => eval_function(name, args, ctx),
        Expr::Member(base, segments) => {
            let value = eval_inner(base, ctx)?;
            walk(&value, segments, ctx)
        }
        Expr::Binary(op, left, right) => eval_binary(op, left, right, ctx),
        Expr::Not(inner) => {
            let val = eval_inner(inner, ctx)?;
            Ok(Value::Bool(!val.is_truthy()))
        }
    }
}

fn eval_binary(
    op: &BinOp,
    left: &Expr,
    right: &Expr,
    ctx: &Evaluation<'_, '_>,
) -> Result<Value, String> {
    match op {
        BinOp::And => {
            let l = eval_inner(left, ctx)?;
            if !l.is_truthy() {
                return Ok(l);
            }
            return eval_inner(right, ctx);
        }
        BinOp::Or => {
            let l = eval_inner(left, ctx)?;
            if l.is_truthy() {
                return Ok(l);
            }
            return eval_inner(right, ctx);
        }
        _ => {}
    }

    let l = eval_inner(left, ctx)?;
    let r = eval_inner(right, ctx)?;

    let result = match op {
        BinOp::Eq => l == r,
        BinOp::Neq => l != r,
        BinOp::Le if l == r => true,
        BinOp::Ge if l == r => true,
        BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge => {
            let cmp = l.compare(&r);
            matches!(
                (op, cmp),
                (BinOp::Lt, Some(std::cmp::Ordering::Less))
                    | (BinOp::Gt, Some(std::cmp::Ordering::Greater))
                    | (
                        BinOp::Le,
                        Some(std::cmp::Ordering::Less | std::cmp::Ordering::Equal)
                    )
                    | (
                        BinOp::Ge,
                        Some(std::cmp::Ordering::Greater | std::cmp::Ordering::Equal)
                    )
            )
        }
        BinOp::And | BinOp::Or => unreachable!(),
    };

    Ok(Value::Bool(result))
}

// ── Property resolution ─────────────────────────────────────────────

fn segment_to_key(seg: &PropertySegment, ctx: &Evaluation<'_, '_>) -> Result<String, String> {
    match seg {
        PropertySegment::Dot(name) => Ok(name.clone()),
        PropertySegment::Bracket(expr) => {
            let val = eval_inner(expr, ctx)?;
            Ok(val.to_display())
        }
        PropertySegment::Wildcard => Err("wildcard cannot be used as a key".into()),
    }
}

fn resolve_property(
    segments: &[PropertySegment],
    ctx: &Evaluation<'_, '_>,
) -> Result<Value, String> {
    let value = walk(&ctx.roots, segments, ctx)?;
    if matches!(value, Value::Null)
        && (ctx.action_inputs || ctx.expression_env.is_none())
        && segments.len() == 2
        && matches!(&segments[0], PropertySegment::Dot(name) if name.eq_ignore_ascii_case("inputs"))
    {
        let key = segment_to_key(&segments[1], ctx)?;
        if let Some(value) = ctx
            .env
            .get(&format!("INPUT_{}", key.to_uppercase().replace(' ', "_")))
        {
            return Ok(Value::String(value.clone()));
        }
    }
    Ok(value)
}

trait Node: Sized {
    fn child(&self, key: &Value) -> Option<&Self>;
    fn children(&self) -> Vec<&Self>;
    fn to_value(&self) -> Value;
}

impl Node for Value {
    fn child(&self, key: &Value) -> Option<&Self> {
        match self {
            Value::Object(object) if key.is_primitive() => object
                .entries
                .iter()
                .find(|(k, _)| {
                    *k == key.to_display()
                        || (!object.case_sensitive
                            && ordinal_ignore_case(k, &key.to_display()).is_eq())
                })
                .map(|(_, v)| v),
            Value::Array(items) => {
                let number = key.number();
                if number >= 0.0 && number.floor() <= i32::MAX as f64 {
                    items.get(number.floor() as usize)
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    fn children(&self) -> Vec<&Self> {
        match self {
            Value::Object(object) => object.entries.iter().map(|(_, v)| v).collect(),
            Value::Array(items) => items.iter().collect(),
            _ => Vec::new(),
        }
    }

    fn to_value(&self) -> Value {
        self.clone()
    }
}

/// Follow `segments` from `root`. As in GitHub's expression engine, a missing key
/// is null, and after a `*` every further key is looked up in each item, keeping
/// only the items that have it.
fn walk<N: Node>(
    root: &N,
    segments: &[PropertySegment],
    ctx: &Evaluation<'_, '_>,
) -> Result<Value, String> {
    enum Cursor<'a, N> {
        Single(Option<&'a N>),
        Filtered(Vec<&'a N>),
    }

    let mut cursor = Cursor::Single(Some(root));
    for segment in segments {
        cursor = match (segment, cursor) {
            (PropertySegment::Wildcard, Cursor::Single(node)) => {
                Cursor::Filtered(node.map(Node::children).unwrap_or_default())
            }
            (PropertySegment::Wildcard, Cursor::Filtered(nodes)) => {
                Cursor::Filtered(nodes.into_iter().flat_map(Node::children).collect())
            }
            (segment, Cursor::Single(node)) => {
                let key = match segment {
                    PropertySegment::Dot(name) => Value::String(name.clone()),
                    PropertySegment::Bracket(expr) => eval_inner(expr, ctx)?,
                    PropertySegment::Wildcard => unreachable!(),
                };
                Cursor::Single(node.and_then(|n| n.child(&key)))
            }
            (segment, Cursor::Filtered(nodes)) => {
                let key = match segment {
                    PropertySegment::Dot(name) => Value::String(name.clone()),
                    PropertySegment::Bracket(expr) => eval_inner(expr, ctx)?,
                    PropertySegment::Wildcard => unreachable!(),
                };
                Cursor::Filtered(nodes.into_iter().filter_map(|n| n.child(&key)).collect())
            }
        };
    }

    Ok(match cursor {
        Cursor::Single(node) => node.map_or(Value::Null, Node::to_value),
        Cursor::Filtered(nodes) => Value::array(nodes.into_iter().map(Node::to_value).collect()),
    })
}

// ── Built-in Functions ──────────────────────────────────────────────

fn eval_function(name: &str, args: &[Expr], ctx: &Evaluation<'_, '_>) -> Result<Value, String> {
    match name.to_ascii_lowercase().as_str() {
        "success" => return Ok(Value::Bool(ctx.success())),
        "failure" => return Ok(Value::Bool(ctx.failure())),
        "always" => return Ok(Value::Bool(true)),
        "cancelled" => return Ok(Value::Bool(ctx.job_cancelled)),
        _ => {}
    }

    match name.to_ascii_lowercase().as_str() {
        "case" => {
            if args.len().is_multiple_of(2) {
                return Err("case requires an odd number of arguments".into());
            }
            for pair in args[..args.len() - 1].chunks(2) {
                let Value::Bool(predicate) = eval_inner(&pair[0], ctx)? else {
                    return Err("case predicate must evaluate to a boolean value".into());
                };
                if predicate {
                    return eval_inner(&pair[1], ctx);
                }
            }
            eval_inner(&args[args.len() - 1], ctx)
        }
        "contains" => {
            check_args(name, args, 2)?;
            let haystack = eval_inner(&args[0], ctx)?;
            match haystack {
                Value::Array(items) if !items.is_empty() => {
                    let needle = eval_inner(&args[1], ctx)?;
                    Ok(Value::Bool(items.iter().any(|item| item == &needle)))
                }
                value if value.is_primitive() => {
                    let needle = eval_inner(&args[1], ctx)?;
                    if !needle.is_primitive() {
                        return Ok(Value::Bool(false));
                    }
                    let value = ordinal_key(&value.to_display());
                    let needle = ordinal_key(&needle.to_display());
                    Ok(Value::Bool(
                        needle.is_empty() || value.windows(needle.len()).any(|part| part == needle),
                    ))
                }
                _ => Ok(Value::Bool(false)),
            }
        }
        "startswith" | "endswith" => {
            check_args(name, args, 2)?;
            let value = eval_inner(&args[0], ctx)?;
            if !value.is_primitive() {
                return Ok(Value::Bool(false));
            }
            let needle = eval_inner(&args[1], ctx)?;
            if !needle.is_primitive() {
                return Ok(Value::Bool(false));
            }
            let value = ordinal_key(&value.to_display());
            let needle = ordinal_key(&needle.to_display());
            Ok(Value::Bool(if name.eq_ignore_ascii_case("startswith") {
                value.starts_with(&needle)
            } else {
                value.ends_with(&needle)
            }))
        }
        "format" => super::format::format(args, |expr| eval_inner(expr, ctx)),
        "join" => {
            if args.is_empty() || args.len() > 2 {
                return Err("join() requires 1-2 arguments".into());
            }
            let value = eval_inner(&args[0], ctx)?;
            match value {
                Value::Array(items) if !items.is_empty() => {
                    let separator = if items.len() > 1 && args.len() > 1 {
                        let value = eval_inner(&args[1], ctx)?;
                        if value.is_primitive() {
                            value.to_display()
                        } else {
                            ",".into()
                        }
                    } else {
                        ",".into()
                    };
                    Ok(Value::String(
                        items
                            .iter()
                            .map(Value::to_display)
                            .collect::<Vec<_>>()
                            .join(&separator),
                    ))
                }
                value if value.is_primitive() => Ok(Value::String(value.to_display())),
                _ => Ok(Value::String(String::new())),
            }
        }
        "tojson" => {
            check_args(name, args, 1)?;
            let val = eval_inner(&args[0], ctx)?;
            Ok(Value::String(val.json_text()))
        }
        "fromjson" => {
            check_args(name, args, 1)?;
            let s = eval_inner(&args[0], ctx)?.to_display();
            serde_json::from_str::<Value>(&s).map_err(|e| format!("fromJSON(): invalid JSON: {e}"))
        }
        "hashfiles" => {
            if args.is_empty() {
                return Err("hashFiles() requires at least 1 argument".into());
            }

            let workspace_ref;
            let workspace = if let Some(ref wp) = ctx.workspace_path {
                wp.as_str()
            } else {
                workspace_ref = ctx
                    .env
                    .get("GITHUB_WORKSPACE")
                    .ok_or("hashFiles() requires GITHUB_WORKSPACE to be set")?;
                workspace_ref.as_str()
            };

            let mut patterns = Vec::new();
            for arg in args {
                patterns.push(eval_inner(arg, ctx)?.to_display());
            }

            hash_files(workspace, &patterns)
        }

        _ => Err(format!("unknown function: {name}()")),
    }
}

fn check_args(name: &str, args: &[Expr], expected: usize) -> Result<(), String> {
    if args.len() != expected {
        Err(format!(
            "{name}() requires {expected} arguments, got {}",
            args.len()
        ))
    } else {
        Ok(())
    }
}

fn hash_files(workspace: &str, patterns: &[String]) -> Result<Value, String> {
    let workspace_path = std::path::Path::new(workspace);
    // Like the official runner, only files inside the workspace count, so neither
    // `../` patterns nor symlinks can hash (and so probe) files elsewhere on the host.
    let workspace_root = workspace_path
        .canonicalize()
        .map_err(|e| format!("failed to resolve workspace '{workspace}': {e}"))?;
    let mut matched_paths = Vec::new();

    for pattern in patterns {
        let full_pattern = workspace_path.join(pattern).to_string_lossy().to_string();
        let entries = glob::glob(&full_pattern)
            .map_err(|e| format!("invalid glob pattern '{pattern}': {e}"))?;

        for entry in entries {
            let path = entry.map_err(|e| format!("glob error: {e}"))?;
            if !path.is_file() {
                continue;
            }
            match path.canonicalize() {
                Ok(real_path) if real_path.starts_with(&workspace_root) => {
                    matched_paths.push(path);
                }
                _ => {
                    debug!(path = %path.display(), "hashFiles: ignoring file outside the workspace")
                }
            }
        }
    }

    if matched_paths.is_empty() {
        return Ok(Value::String(String::new()));
    }

    matched_paths.sort();
    matched_paths.dedup();

    let mut hasher = Sha256::new();
    for path in &matched_paths {
        let mut file = std::fs::File::open(path)
            .map_err(|e| format!("failed to read '{}': {e}", path.display()))?;
        std::io::copy(&mut file, &mut hasher)
            .map_err(|e| format!("failed to read '{}': {e}", path.display()))?;
    }

    Ok(Value::String(format!("{:x}", hasher.finalize())))
}
