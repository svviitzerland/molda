//! Jinja, the way Ansible uses it.
//!
//! The parser comes from minijinja. The working out happens here, because three
//! things have to be told apart that a template engine would lump together. A
//! value that is not there, a value nobody can know before the run, and a
//! feature Molda does not have. Only the first is the playbook's own mistake.

use super::filters;
use minijinja::machinery::ast::{self, BinOpKind, CallArg, CompareOpKind, Expr, Stmt, UnaryOpKind};
use minijinja::machinery::{parse, parse_expr};
use minijinja::syntax::SyntaxConfig;
use serde_json::{Map, Number, Value, json};
use std::collections::HashMap;

/// Why an answer could not be given.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Bad {
    /// A value the playbook uses and never sets.
    Undefined(String),
    /// It depends on something that has not run yet.
    Unknown(String),
    /// Ansible can do this and Molda cannot. Never run past one of these.
    Unsupported(String),
    /// It is wrong whoever reads it.
    Wrong(String),
}

impl std::fmt::Display for Bad {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Bad::Undefined(name) => write!(f, "`{name}` is not set anywhere"),
            Bad::Unknown(why) | Bad::Unsupported(why) | Bad::Wrong(why) => f.write_str(why),
        }
    }
}

pub fn unsupported<T>(why: impl Into<String>) -> Result<T, Bad> {
    Err(Bad::Unsupported(why.into()))
}

pub fn wrong<T>(why: impl Into<String>) -> Result<T, Bad> {
    Err(Bad::Wrong(why.into()))
}

/// Stands in for a value that is only known after a step has run.
const LATER: &str = "\u{0}later:";
/// In a map, says that any name missing from it is unknown, not absent.
pub const OPEN: &str = "\u{0}open";
/// In a map, says that any name missing from it is one Molda never gathers.
pub const PARTIAL: &str = "\u{0}partial";
/// What `omit` holds. An argument with this value is left out.
pub const OMIT: &str = "\u{0}omit";

pub fn later(why: &str) -> Value {
    Value::String(format!("{LATER}{why}"))
}

/// Is any part of this unknown until the run.
pub fn is_later(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => s.strip_prefix(LATER).map(str::to_string),
        Value::Array(list) => list.iter().find_map(is_later),
        Value::Object(map) => map
            .get(OPEN)
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| map.values().find_map(is_later)),
        _ => None,
    }
}

/// Refuse to write out a whole map that Molda knows only a part of.
pub fn whole(value: &Value) -> Result<(), Bad> {
    match value {
        Value::Object(map) if map.contains_key(PARTIAL) => {
            unsupported("using everything a step or a server said at once is not done (yet)")
        }
        Value::Object(map) => map.values().try_for_each(whole),
        Value::Array(list) => list.iter().try_for_each(whole),
        _ => Ok(()),
    }
}

/// The same value without Molda's own marks, for a person to read.
pub fn unmarked(value: Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.into_iter()
                .filter(|(k, _)| !k.starts_with('\u{0}'))
                .map(|(k, v)| (k, unmarked(v)))
                .collect(),
        ),
        Value::Array(list) => Value::Array(list.into_iter().map(unmarked).collect()),
        other => other,
    }
}

/// A value while it is being worked with.
#[derive(Clone, Debug)]
pub enum V {
    J(Value),
    /// Not set. It is only an error once something needs it.
    Not(String),
    /// `hostvars`, and `hostvars[one]`, which are looked up piece by piece.
    Hosts,
    Host(String),
}

impl V {
    /// The value itself. Anything missing or unknown stops here.
    pub fn get(self) -> Result<Value, Bad> {
        match self {
            V::J(value) => match is_later(&value) {
                Some(why) => Err(Bad::Unknown(why)),
                None => Ok(value),
            },
            V::Not(name) => Err(Bad::Undefined(name)),
            V::Hosts | V::Host(_) => {
                unsupported("using the whole of `hostvars` at once is not done (yet)")
            }
        }
    }
}

/// Where names come from.
pub trait Names {
    /// The value as it was written, and whether the templates inside it count.
    /// What a server said back is never treated as a template.
    fn raw(&self, name: &str) -> Result<Option<(Value, bool)>, Bad>;
    /// Every name that is set, for the lookup `varnames`.
    fn all(&self) -> Result<Vec<String>, Bad> {
        unsupported("a list of every name is not done here (yet)")
    }
    /// The same, for another host.
    fn of_host(&self, _host: &str, _name: &str) -> Option<Result<Value, Bad>> {
        None
    }
    fn is_host(&self, _host: &str) -> bool {
        false
    }
    /// Whether this is only a plan, in which nothing may be made up.
    fn planning(&self) -> bool {
        true
    }
    /// Where a path that does not start with a slash begins.
    fn beside(&self, _name: &str) -> Option<std::path::PathBuf> {
        None
    }
    /// Read a file that lies beside the playbook or in the role.
    fn file(&self, _folder: &str, _name: &str) -> Option<std::path::PathBuf> {
        None
    }
}

impl Names for HashMap<String, Value> {
    fn raw(&self, name: &str) -> Result<Option<(Value, bool)>, Bad> {
        Ok(self.get(name).map(|v| (v.clone(), true)))
    }
}

pub fn has_template(text: &str) -> bool {
    text.contains("{{") || text.contains("{%") || text.contains("{#")
}

/// One round of working something out.
pub struct Eval<'a> {
    names: &'a dyn Names,
    locals: Vec<HashMap<String, V>>,
    depth: usize,
}

pub struct Args {
    pub pos: Vec<V>,
    pub named: Vec<(String, V)>,
}

impl Args {
    /// An argument by place or by name, taken out so that leftovers show.
    pub fn take(&mut self, at: usize, name: &str) -> Option<V> {
        if let Some(i) = self.named.iter().position(|(k, _)| k == name) {
            return Some(self.named.remove(i).1);
        }
        self.pos
            .get_mut(at)
            .map(|v| std::mem::replace(v, V::Not("\u{0}taken".into())))
    }

    pub fn value(&mut self, at: usize, name: &str) -> Result<Option<Value>, Bad> {
        match self.take(at, name) {
            None => Ok(None),
            Some(V::Not(n)) if n == "\u{0}taken" => Ok(None),
            Some(v) => v.get().map(Some),
        }
    }

    pub fn need(&mut self, at: usize, name: &str) -> Result<Value, Bad> {
        self.value(at, name)?
            .map_or_else(|| wrong(format!("`{name}` is missing")), Ok)
    }

    pub fn text(&mut self, at: usize, name: &str) -> Result<Option<String>, Bad> {
        Ok(self.value(at, name)?.map(|v| text(&v)))
    }

    pub fn flag(&mut self, at: usize, name: &str) -> Result<bool, Bad> {
        Ok(self.value(at, name)?.is_some_and(|v| truthy(&v)))
    }

    /// Anything nobody asked for is something Molda would have ignored.
    pub fn done(&self, who: &str) -> Result<(), Bad> {
        if let Some((name, _)) = self.named.first() {
            return unsupported(format!("`{who}` with `{name}` is not done (yet)"));
        }
        if self
            .pos
            .iter()
            .any(|v| !matches!(v, V::Not(n) if n == "\u{0}taken"))
        {
            return unsupported(format!("`{who}` with that many values is not done (yet)"));
        }
        Ok(())
    }
}

fn syntax(e: minijinja::Error) -> Bad {
    // It may be Jinja that minijinja does not have, so this is not called a
    // mistake in the playbook.
    Bad::Unsupported(format!("this template could not be read. {e}"))
}

impl<'a> Eval<'a> {
    pub fn new(names: &'a dyn Names) -> Eval<'a> {
        Eval {
            names,
            locals: Vec::new(),
            depth: 0,
        }
    }

    /// What `when` and `changed_when` hold, which is an expression on its own.
    pub fn truth(&mut self, what: &Value) -> Result<bool, Bad> {
        let answer = match what {
            Value::Bool(b) => return Ok(*b),
            Value::Null => return Ok(true),
            Value::String(s) if has_template(s) => self.fill(what)?,
            Value::String(s) => self.expression(s)?.get()?,
            other => other.clone(),
        };
        if let Value::String(s) = &answer {
            if matches!(
                s.to_ascii_lowercase().as_str(),
                "false" | "no" | "off" | "0" | "n" | "f"
            ) {
                return unsupported(format!(
                    "a condition gave the text \"{s}\", which different versions of Ansible read differently"
                ));
            }
            // A condition written with braces gives text back in old playbooks.
            if s == "True" {
                return Ok(true);
            }
        }
        Ok(truthy(&answer))
    }

    pub fn expression(&mut self, source: &str) -> Result<V, Bad> {
        let ast = parse_expr(source.trim()).map_err(syntax)?;
        self.expr(&ast)
    }

    /// Fill in every template inside a value, however deep it lies.
    pub fn fill(&mut self, value: &Value) -> Result<Value, Bad> {
        Ok(match value {
            // Braces around a name that is not known yet are not known yet.
            Value::String(s) if has_template(s) => self.render(s, true)?.get()?,
            Value::Array(list) => {
                let mut out = Vec::with_capacity(list.len());
                for item in list {
                    let item = self.fill(item)?;
                    if item != Value::String(OMIT.into()) {
                        out.push(item);
                    }
                }
                Value::Array(out)
            }
            Value::Object(map) => {
                let mut out = Map::new();
                for (key, item) in map {
                    let key = if has_template(key) {
                        text(&self.fill(&Value::String(key.clone()))?)
                    } else {
                        key.clone()
                    };
                    let item = self.fill(item)?;
                    if item != Value::String(OMIT.into()) {
                        out.insert(key, item);
                    }
                }
                Value::Object(out)
            }
            other => other.clone(),
        })
    }

    /// A whole template file, which always comes out as text.
    pub fn file(&mut self, source: &str) -> Result<String, Bad> {
        // Jinja2 takes one newline off the end and Ansible puts it back.
        match self.render(source, false)? {
            V::J(v) => Ok(text(&v)),
            other => other.get().map(|v| text(&v)),
        }
    }

    fn render(&mut self, source: &str, native: bool) -> Result<V, Bad> {
        self.depth += 1;
        if self.depth > 40 {
            return wrong("a value is made out of itself");
        }
        let config = SyntaxConfig::builder()
            .trim_blocks(true)
            .keep_trailing_newline(true)
            .build()
            .map_err(syntax)?;
        let ast = parse(source, "template", config).map_err(syntax)?;
        let Stmt::Template(top) = &ast else {
            return unsupported("this template could not be read");
        };
        // The names of an outer template do not reach into an inner one.
        let outer = std::mem::replace(&mut self.locals, vec![HashMap::new()]);
        let result = if let (true, [Stmt::EmitExpr(only)]) = (native, top.children.as_slice()) {
            self.expr(&only.expr)
        } else {
            let mut out = String::new();
            self.body(&top.children, &mut out)
                .map(|()| V::J(Value::String(out)))
        };
        self.locals = outer;
        self.depth -= 1;
        result
    }

    fn body(&mut self, list: &[Stmt<'_>], out: &mut String) -> Result<(), Bad> {
        for stmt in list {
            match stmt {
                Stmt::EmitRaw(raw) => out.push_str(raw.raw),
                Stmt::EmitExpr(e) => {
                    let value = self.expr(&e.expr)?.get()?;
                    // Ansible prints nothing for none.
                    whole(&value)?;
                    if !value.is_null() {
                        out.push_str(&text(&value));
                    }
                }
                Stmt::IfCond(cond) => {
                    let branch = if self.truthy(&cond.expr)? {
                        &cond.true_body
                    } else {
                        &cond.false_body
                    };
                    self.body(branch, out)?;
                }
                Stmt::ForLoop(each) => {
                    if each.recursive {
                        return unsupported("a recursive loop in a template is not done (yet)");
                    }
                    let over = self.expr(&each.iter)?.get()?;
                    let mut items = Vec::new();
                    for item in walk(&over)? {
                        if let Some(test) = &each.filter_expr {
                            self.locals.push(HashMap::new());
                            let keep = self
                                .assign(&each.target, item.clone())
                                .and_then(|()| self.truthy(test));
                            self.locals.pop();
                            if !keep? {
                                continue;
                            }
                        }
                        items.push(item);
                    }
                    if items.is_empty() {
                        self.body(&each.else_body, out)?;
                        continue;
                    }
                    let n = items.len();
                    for (i, item) in items.iter().enumerate() {
                        let mut about = json!({
                            "index": i + 1, "index0": i, "revindex": n - i, "revindex0": n - i - 1,
                            "first": i == 0, "last": i + 1 == n, "length": n, "depth": 1, "depth0": 0,
                        });
                        if i > 0 {
                            about["previtem"] = items[i - 1].clone();
                        }
                        if i + 1 < n {
                            about["nextitem"] = items[i + 1].clone();
                        }
                        self.locals
                            .push(HashMap::from([("loop".to_string(), V::J(about))]));
                        let went = self
                            .assign(&each.target, item.clone())
                            .and_then(|()| self.body(&each.body, out));
                        self.locals.pop();
                        went?;
                    }
                }
                Stmt::Set(set) => {
                    let value = self.expr(&set.expr)?.get()?;
                    self.assign(&set.target, value)?;
                }
                Stmt::SetBlock(set) if set.filter.is_none() => {
                    let mut inner = String::new();
                    self.body(&set.body, &mut inner)?;
                    self.assign(&set.target, Value::String(inner))?;
                }
                Stmt::WithBlock(with) => {
                    self.locals.push(HashMap::new());
                    let mut went = Ok(());
                    for (target, value) in &with.assignments {
                        went = self
                            .expr(value)
                            .and_then(V::get)
                            .and_then(|v| self.assign(target, v));
                        if went.is_err() {
                            break;
                        }
                    }
                    let went = went.and_then(|()| self.body(&with.body, out));
                    self.locals.pop();
                    went?;
                }
                // A block with a name is there for a template that builds on this
                // one. On its own it stands where it was written.
                Stmt::Block(block) => {
                    self.locals.push(HashMap::new());
                    let went = self.body(&block.body, out);
                    self.locals.pop();
                    went?;
                }
                _ => {
                    return unsupported(
                        "macros, includes and the like in a template are not done (yet)",
                    );
                }
            }
        }
        Ok(())
    }

    fn assign(&mut self, target: &Expr<'_>, value: Value) -> Result<(), Bad> {
        let parts = match target {
            Expr::Var(var) => {
                if let Some(top) = self.locals.last_mut() {
                    top.insert(var.id.to_string(), V::J(value));
                }
                return Ok(());
            }
            Expr::List(list) => &list.items,
            Expr::Tuple(list) => &list.items,
            _ => return unsupported("setting that in a template is not done (yet)"),
        };
        let values = walk(&value)?;
        if values.len() != parts.len() {
            return wrong("a loop unpacks the wrong number of values");
        }
        for (part, value) in parts.iter().zip(values) {
            self.assign(part, value)?;
        }
        Ok(())
    }

    fn truthy(&mut self, e: &Expr<'_>) -> Result<bool, Bad> {
        Ok(truthy(&self.expr(e)?.get()?))
    }

    fn name(&mut self, name: &str) -> Result<V, Bad> {
        if let Some(v) = self.locals.iter().rev().find_map(|l| l.get(name)) {
            return Ok(v.clone());
        }
        match name {
            "hostvars" => return Ok(V::Hosts),
            "omit" => return Ok(V::J(Value::String(OMIT.into()))),
            _ => {}
        }
        match self.names.raw(name)? {
            None => match name {
                // Python's spelling, which some playbooks still use.
                "True" => Ok(V::J(Value::Bool(true))),
                "False" => Ok(V::J(Value::Bool(false))),
                "None" => Ok(V::J(Value::Null)),
                _ => Ok(V::Not(name.to_string())),
            },
            Some((value, false)) => Ok(V::J(value)),
            Some((value, true)) => {
                self.depth += 1;
                if self.depth > 40 {
                    return wrong(format!("`{name}` is made out of itself"));
                }
                let filled = self.fill(&value);
                self.depth -= 1;
                match filled {
                    Ok(v) => Ok(V::J(v)),
                    Err(Bad::Unknown(why)) => Ok(V::J(later(&why))),
                    Err(Bad::Undefined(inner)) => Ok(V::Not(inner)),
                    Err(e) => Err(e),
                }
            }
        }
    }

    /// `a.b` and `a['b']`, which are the same thing to Ansible.
    pub fn pick(&mut self, from: V, key: &Value) -> Result<V, Bad> {
        let label = |key: &Value| text(key);
        match from {
            V::Not(name) => Ok(V::Not(format!("{name}.{}", label(key)))),
            V::Hosts => {
                let host = label(key);
                if self.names.is_host(&host) {
                    Ok(V::Host(host))
                } else {
                    Ok(V::Not(format!("hostvars.{host}")))
                }
            }
            V::Host(host) => match self.names.of_host(&host, &label(key)) {
                Some(Ok(v)) => Ok(V::J(v)),
                Some(Err(e)) => Err(e),
                None => Ok(V::Not(format!("{}, for {host},", label(key)))),
            },
            V::J(value) => {
                if let Value::String(s) = &value {
                    if let Some(why) = s.strip_prefix(LATER) {
                        return Err(Bad::Unknown(why.to_string()));
                    }
                }
                let found = match (&value, key) {
                    (Value::Object(map), key) => {
                        let key = label(key);
                        if let Some(v) = map.get(&key) {
                            Some(v.clone())
                        } else if let Some(why) = map.get(OPEN).and_then(Value::as_str) {
                            return Err(Bad::Unknown(why.to_string()));
                        } else if map.contains_key(PARTIAL)
                            // What a result is known to lack is written down.
                            && !map[PARTIAL].as_array().is_some_and(|l| l.iter().any(|k| k == key.as_str()))
                            // Only a step of the playbook ever brings these.
                            && !key.starts_with("getent_")
                            && !matches!(key.as_str(), "packages" | "services")
                        {
                            return unsupported(format!("the fact `{key}` is not gathered (yet)"));
                        } else {
                            None
                        }
                    }
                    (Value::Array(list), Value::Number(n)) => n
                        .as_i64()
                        .and_then(|n| at(list.len(), n))
                        .map(|i| list[i].clone()),
                    (Value::String(s), Value::Number(n)) => {
                        let all: Vec<char> = s.chars().collect();
                        n.as_i64()
                            .and_then(|n| at(all.len(), n))
                            .map(|i| Value::String(all[i].to_string()))
                    }
                    _ => None,
                };
                Ok(found.map_or_else(|| V::Not(label(key)), V::J))
            }
        }
    }

    fn args(&mut self, list: &[CallArg<'_>]) -> Result<Args, Bad> {
        let mut out = Args {
            pos: Vec::new(),
            named: Vec::new(),
        };
        for arg in list {
            match arg {
                CallArg::Pos(e) => out.pos.push(self.expr(e)?),
                CallArg::Kwarg(name, e) => out.named.push((name.to_string(), self.expr(e)?)),
                _ => return unsupported("spreading values into a call is not done (yet)"),
            }
        }
        Ok(out)
    }

    pub fn expr(&mut self, e: &Expr<'_>) -> Result<V, Bad> {
        Ok(match e {
            Expr::Var(var) => self.name(var.id)?,
            Expr::Const(c) => V::J(constant(&c.value)?),
            Expr::List(list) => V::J(Value::Array(self.all(&list.items)?)),
            Expr::Tuple(list) => V::J(Value::Array(self.all(&list.items)?)),
            Expr::Map(map) => {
                let mut out = Map::new();
                for (key, value) in map.keys.iter().zip(&map.values) {
                    let key = text(&self.expr(key)?.get()?);
                    out.insert(key, self.expr(value)?.get()?);
                }
                V::J(Value::Object(out))
            }
            Expr::GetAttr(get) => {
                let from = self.expr(&get.expr)?;
                self.pick(from, &Value::String(get.name.to_string()))?
            }
            Expr::GetItem(get) => {
                let from = self.expr(&get.expr)?;
                let key = self.expr(&get.subscript_expr)?.get()?;
                self.pick(from, &key)?
            }
            Expr::Slice(slice) => {
                let from = self.expr(&slice.expr)?.get()?;
                let mut ends = [None, None, None];
                for (end, e) in ends
                    .iter_mut()
                    .zip([&slice.start, &slice.stop, &slice.step])
                {
                    if let Some(e) = e {
                        *end = self.expr(e)?.get()?.as_i64();
                    }
                }
                if !matches!(ends[2], None | Some(1)) {
                    return unsupported("a slice with a step is not done (yet)");
                }
                let cut = |len: usize| {
                    let fix = |n: i64| {
                        (if n < 0 { n + len as i64 } else { n }).clamp(0, len as i64) as usize
                    };
                    let (a, b) = (
                        fix(ends[0].unwrap_or(0)),
                        fix(ends[1].unwrap_or(len as i64)),
                    );
                    a..b.max(a)
                };
                V::J(match &from {
                    Value::Array(list) => Value::Array(list[cut(list.len())].to_vec()),
                    Value::String(s) => {
                        let all: Vec<char> = s.chars().collect();
                        Value::String(all[cut(all.len())].iter().collect())
                    }
                    _ => return wrong("only text and lists can be cut"),
                })
            }
            Expr::UnaryOp(op) => match op.op {
                UnaryOpKind::Not => V::J(Value::Bool(!self.truthy(&op.expr)?)),
                UnaryOpKind::Neg => V::J(filters::minus(&self.expr(&op.expr)?.get()?)?),
            },
            Expr::BinOp(op) => self.both(op.op, &op.left, &op.right)?,
            Expr::Compare(list) => {
                let mut left = self.expr(&list.expr)?.get()?;
                for op in &list.ops {
                    let right = self.expr(&op.expr)?.get()?;
                    let yes = match op.op {
                        CompareOpKind::Eq => same(&left, &right),
                        CompareOpKind::Ne => !same(&left, &right),
                        CompareOpKind::Lt => order(&left, &right)?.is_lt(),
                        CompareOpKind::Lte => order(&left, &right)?.is_le(),
                        CompareOpKind::Gt => order(&left, &right)?.is_gt(),
                        CompareOpKind::Gte => order(&left, &right)?.is_ge(),
                        CompareOpKind::In => within(&left, &right)?,
                        CompareOpKind::NotIn => !within(&left, &right)?,
                    };
                    if !yes {
                        return Ok(V::J(Value::Bool(false)));
                    }
                    left = right;
                }
                V::J(Value::Bool(true))
            }
            Expr::IfExpr(cond) => {
                if self.truthy(&cond.test_expr)? {
                    self.expr(&cond.true_expr)?
                } else {
                    match &cond.false_expr {
                        Some(e) => self.expr(e)?,
                        None => V::Not("the other half of an `if`".into()),
                    }
                }
            }
            Expr::Filter(filter) => {
                let Some(inner) = &filter.expr else {
                    return unsupported("a filter block is not done (yet)");
                };
                let value = self.expr(inner);
                let args = self.args(&filter.args)?;
                filters::filter(self, short(filter.name), value?, args)?
            }
            Expr::Test(test) => {
                let name = short(test.name);
                // Whether a name is set can be known when its value is not.
                if let ("defined" | "undefined", Expr::Var(_)) = (name, &test.expr) {
                    let set = !matches!(self.expr(&test.expr)?, V::Not(_));
                    return Ok(V::J(Value::Bool(set == (name == "defined"))));
                }
                let value = self.expr(&test.expr)?;
                let args = self.args(&test.args)?;
                V::J(Value::Bool(filters::test(self, name, value, args)?))
            }
            Expr::Call(call) => self.call(call)?,
        })
    }

    fn all(&mut self, list: &[Expr<'_>]) -> Result<Vec<Value>, Bad> {
        list.iter().map(|e| self.expr(e)?.get()).collect()
    }

    fn both(&mut self, op: BinOpKind, left: &Expr<'_>, right: &Expr<'_>) -> Result<V, Bad> {
        if let BinOpKind::ScAnd | BinOpKind::ScOr = op {
            let and = matches!(op, BinOpKind::ScAnd);
            return match self.expr(left).and_then(V::get) {
                Ok(l) if truthy(&l) != and => Ok(V::J(l)),
                Ok(_) => self.expr(right),
                // An unknown on the left does not matter when the right side
                // already settles it.
                Err(Bad::Unknown(why)) => match self.expr(right).and_then(V::get) {
                    Ok(r) if truthy(&r) != and => Ok(V::J(r)),
                    Err(e @ Bad::Unsupported(_)) => Err(e),
                    _ => Err(Bad::Unknown(why)),
                },
                Err(e) => Err(e),
            };
        }
        let l = self.expr(left)?.get()?;
        let r = self.expr(right)?.get()?;
        Ok(V::J(match op {
            BinOpKind::Eq => Value::Bool(same(&l, &r)),
            BinOpKind::Ne => Value::Bool(!same(&l, &r)),
            BinOpKind::Lt => Value::Bool(order(&l, &r)?.is_lt()),
            BinOpKind::Lte => Value::Bool(order(&l, &r)?.is_le()),
            BinOpKind::Gt => Value::Bool(order(&l, &r)?.is_gt()),
            BinOpKind::Gte => Value::Bool(order(&l, &r)?.is_ge()),
            BinOpKind::In => Value::Bool(within(&l, &r)?),
            BinOpKind::Concat => Value::String(text(&l) + &text(&r)),
            other => filters::sum(other, &l, &r)?,
        }))
    }

    fn call(&mut self, call: &ast::Call<'_>) -> Result<V, Bad> {
        match &call.expr {
            Expr::Var(var) => {
                let args = self.args(&call.args)?;
                filters::function(self, var.id, args)
            }
            Expr::GetAttr(get) => {
                let on = self.expr(&get.expr)?;
                let args = self.args(&call.args)?;
                filters::method(self, on, get.name, args)
            }
            _ => unsupported("calling that is not done (yet)"),
        }
    }

    pub fn names(&self) -> &'a dyn Names {
        self.names
    }

    /// Work something out with one more name set, for `map` and `select`.
    pub fn nested(&self) -> Eval<'a> {
        Eval {
            names: self.names,
            locals: Vec::new(),
            depth: self.depth + 1,
        }
    }
}

/// `ansible.builtin.default` is `default`.
fn short(name: &str) -> &str {
    for from in ["ansible.builtin.", "ansible.legacy."] {
        if let Some(rest) = name.strip_prefix(from) {
            return rest;
        }
    }
    name
}

fn constant(v: &minijinja::Value) -> Result<Value, Bad> {
    use minijinja::value::ValueKind;
    Ok(match v.kind() {
        ValueKind::None => Value::Null,
        ValueKind::Bool => Value::Bool(v.is_true()),
        ValueKind::Number => match v.as_i64() {
            Some(n) if v.is_integer() => Value::Number(n.into()),
            _ => v
                .to_string()
                .parse::<f64>()
                .ok()
                .and_then(Number::from_f64)
                .map(Value::Number)
                .ok_or_else(|| Bad::Unsupported("a number too large".into()))?,
        },
        ValueKind::String => Value::String(v.as_str().unwrap_or("").to_string()),
        _ => return unsupported("this constant is not read (yet)"),
    })
}

fn at(len: usize, n: i64) -> Option<usize> {
    let i = if n < 0 { n + len as i64 } else { n };
    (i >= 0 && (i as usize) < len).then_some(i as usize)
}

/// What Python calls true.
pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(list) => !list.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

/// What Python calls equal. `1 == 1.0` and `True == 1`, but never `1 == "1"`.
pub fn same(a: &Value, b: &Value) -> bool {
    let number = |v: &Value| match v {
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        Value::Number(n) => n.as_f64(),
        _ => None,
    };
    match (a, b) {
        (Value::Number(x), Value::Number(y)) if x.is_i64() && y.is_i64() => x == y,
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(x, y)| same(x, y))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, v)| y.get(k).is_some_and(|other| same(v, other)))
        }
        _ => match (number(a), number(b)) {
            (Some(x), Some(y)) => x == y,
            _ => a == b,
        },
    }
}

pub fn order(a: &Value, b: &Value) -> Result<std::cmp::Ordering, Bad> {
    use std::cmp::Ordering;
    match (a, b) {
        (Value::String(x), Value::String(y)) => Ok(x.cmp(y)),
        (Value::Array(x), Value::Array(y)) => {
            for (x, y) in x.iter().zip(y) {
                let o = order(x, y)?;
                if o != Ordering::Equal {
                    return Ok(o);
                }
            }
            Ok(x.len().cmp(&y.len()))
        }
        (Value::Number(_) | Value::Bool(_), Value::Number(_) | Value::Bool(_)) => {
            let number = |v: &Value| match v {
                Value::Bool(b) => f64::from(u8::from(*b)),
                other => other.as_f64().unwrap_or(f64::NAN),
            };
            Ok(number(a).total_cmp(&number(b)))
        }
        _ => wrong(format!("{} and {} cannot be compared", repr(a), repr(b))),
    }
}

pub fn within(item: &Value, list: &Value) -> Result<bool, Bad> {
    match list {
        Value::String(s) => match item {
            Value::String(part) => Ok(s.contains(part.as_str())),
            _ => wrong("only text can be looked for in text"),
        },
        Value::Array(list) => Ok(list.iter().any(|v| same(v, item))),
        Value::Object(map) => Ok(map.contains_key(&text(item))),
        _ => wrong("that is not something to look in"),
    }
}

/// Every item, the way Python walks over a value.
pub fn walk(value: &Value) -> Result<Vec<Value>, Bad> {
    match value {
        Value::Array(list) => Ok(list.clone()),
        Value::Object(map) => Ok(map.keys().cloned().map(Value::String).collect()),
        Value::String(s) => Ok(s.chars().map(|c| Value::String(c.to_string())).collect()),
        _ => wrong(format!("{} is not a list", repr(value))),
    }
}

/// What Python prints for a value.
pub fn text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        other => repr(other),
    }
}

pub fn repr(value: &Value) -> String {
    match value {
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Number(n) => match n.as_f64() {
            Some(f) if !n.is_i64() && !n.is_u64() => {
                if f.fract() == 0.0 && f.abs() < 1e16 {
                    format!("{f:.1}")
                } else {
                    format!("{f}")
                }
            }
            _ => n.to_string(),
        },
        Value::String(s) => {
            let quote = if s.contains('\'') && !s.contains('"') {
                '"'
            } else {
                '\''
            };
            let mut out = String::from(quote);
            for c in s.chars() {
                match c {
                    '\n' => out.push_str("\\n"),
                    '\t' => out.push_str("\\t"),
                    '\r' => out.push_str("\\r"),
                    '\\' => out.push_str("\\\\"),
                    c if c == quote => {
                        out.push('\\');
                        out.push(c);
                    }
                    c if (c as u32) < 32 => out.push_str(&format!("\\x{:02x}", c as u32)),
                    c => out.push(c),
                }
            }
            out.push(quote);
            out
        }
        Value::Array(list) => format!("[{}]", list.iter().map(repr).collect::<Vec<_>>().join(", ")),
        Value::Object(map) => format!(
            "{{{}}}",
            map.iter()
                .map(|(k, v)| format!("{}: {}", repr(&Value::String(k.clone())), repr(v)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}
