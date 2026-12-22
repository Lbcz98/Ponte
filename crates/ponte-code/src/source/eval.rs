//! What a component shows, worked out from its source without running it.
//!
//! Values that are written in the code are followed through variables, props, tables of options and
//! wrapping components, and keep the place where they are written. Where the code decides while it
//! runs, all possibilities are kept. Everything else is [`Value::Unknown`].

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use super::project::{Found, Project};
use super::syntax::{self, Expr, Function, Key, Kind, Pattern, Span, Step};

/// Work for one component, or for one value at the top of a file. Large pages need up to a
/// quarter of it.
const MAX_STEPS: u32 = 400_000;
/// Copying this many values is as much work as reading one expression.
const COPIES_PER_STEP: usize = 4;
/// Calls and components inside each other.
const MAX_DEPTH: u32 = 60;
/// Expressions, statements and patterns inside each other, through all calls and variables. One
/// alone can have 2,000.
const MAX_LEVELS: u32 = 10_000;
/// Values or elements inside one value. More are not looked at.
const MAX_WEIGHT: usize = 20_000;
/// Possibilities for one value.
const MAX_CHOICES: usize = 400;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Place {
    pub file: usize,
    pub at: Span,
}

/// A text or number that is written in the code.
#[derive(Debug, Clone, PartialEq)]
pub struct Text {
    pub text: Arc<str>,
    pub is_number: bool,
    /// `None` for what is not written like this, such as the space between two classes.
    pub place: Option<Place>,
    /// Set when the text was looked up in a table of options.
    pub chosen: Option<Arc<Chosen>>,
    /// Set when it is the default of a prop that the element does not have.
    pub default_of: Option<Arc<DefaultOf>>,
}

/// `sizes[size]`: the text comes from the table, the choice from `key`.
#[derive(Debug, PartialEq)]
pub struct Chosen {
    pub key: Text,
    /// All options of the table with their text.
    pub options: Vec<(String, Arc<str>)>,
}

#[derive(Debug, PartialEq)]
pub struct DefaultOf {
    pub prop: String,
    /// The opening tag of the element without the prop.
    pub element: Place,
    /// All of the default, when `text` is only one class of it.
    pub text: Arc<str>,
}

#[derive(Debug, Clone)]
pub enum Value {
    Text(Text),
    Bool(bool),
    Nothing,
    /// Texts next to each other.
    Join(Rc<Many>),
    /// One of these, decided while the page runs.
    OneOf(Rc<Many>),
    /// The same thing for each item of a list.
    Repeat(Rc<Value>),
    Object(Rc<Object>),
    List(Rc<Many>),
    Function(Rc<Closure>),
    /// Something from outside the project, by its name.
    Outside(Rc<str>),
    Module(usize),
    Nodes(Rc<Vec<Node>>),
    Unknown,
}

/// Several values, and how many there are in them. The same list can be in others many times
/// without taking more room, but going through it would take forever.
#[derive(Debug)]
pub struct Many {
    values: Vec<Value>,
    weight: usize,
}

impl std::ops::Deref for Many {
    type Target = [Value];

    fn deref(&self) -> &[Value] {
        &self.values
    }
}

/// Packs values. Unknown if there are too many in them.
fn many(values: Vec<Value>, pack: fn(Rc<Many>) -> Value) -> Value {
    let weight = values.iter().fold(1usize, |sum, value| sum.saturating_add(value.weight()));
    if weight > MAX_WEIGHT { Value::Unknown } else { pack(Rc::new(Many { values, weight })) }
}

#[derive(Debug, Default)]
pub struct Object {
    pub fields: Vec<(String, Value)>,
    /// It may have fields that are not listed.
    pub is_open: bool,
    /// For props: the element that has them.
    element: Option<Place>,
    /// Props that were passed on without a value, and where one is missing.
    missing: Vec<(String, Origin)>,
}

/// An element, and the prop that it does not have.
type Origin = (Place, String);

#[derive(Debug)]
pub struct Closure {
    function: Arc<Function>,
    scope: Rc<Scope>,
}

#[derive(Debug)]
struct Scope {
    names: RefCell<HashMap<String, Value>>,
    /// Names without a value because an element does not have a prop.
    missing: RefCell<HashMap<String, Origin>>,
    parent: Option<Rc<Scope>>,
    file: usize,
}

/// What a component puts on the page.
#[derive(Debug, Clone)]
pub enum Node {
    /// An HTML element.
    Element { tag: Rc<str>, place: Place, props: Rc<Object>, children: Rc<Vec<Node>> },
    /// Everything that a component shows.
    Component { name: Rc<str>, place: Place, inner: Rc<Vec<Node>> },
    Text(Text),
    /// Text that is calculated or loaded.
    Data,
    OneOf(Rc<Vec<Vec<Node>>>),
    Repeat(Rc<Vec<Node>>),
}

impl Object {
    pub fn get(&self, name: &str) -> Value {
        let field = self.fields.iter().rev().find(|(field, _)| field == name);
        match field {
            Some((_, value)) => value.clone(),
            None if self.is_open => Value::Unknown,
            None => Value::Nothing,
        }
    }

    /// Where a prop without a value would have to be written. `None` if its element has it, such as
    /// `size={undefined}`.
    fn origin(&self, prop: &str) -> Option<Origin> {
        if let Some((_, origin)) = self.missing.iter().rev().find(|(name, _)| name == prop) {
            return Some(origin.clone());
        }
        let has_prop = self.fields.iter().any(|(name, _)| name == prop);
        self.element.filter(|_| !has_prop).map(|element| (element, prop.to_string()))
    }
}

impl Text {
    fn plain(text: &str) -> Self {
        Self { text: text.into(), is_number: false, place: None, chosen: None, default_of: None }
    }
}

fn space() -> Value {
    Value::Text(Text::plain(" "))
}

fn one_of(values: Vec<Value>) -> Value {
    let mut flat: Vec<Value> = Vec::with_capacity(values.len());
    let mut add = |value: Value| {
        let is_known = flat.iter().any(|other| match (other, &value) {
            (Value::Nothing, Value::Nothing) | (Value::Unknown, Value::Unknown) => true,
            (Value::Text(a), Value::Text(b)) => a == b,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            _ => false,
        });
        if !is_known {
            flat.push(value);
        }
    };
    let count: usize = values.iter().map(|value| value.each().len()).sum();
    if count > MAX_CHOICES {
        return Value::Unknown;
    }
    for value in values {
        match value {
            Value::OneOf(inner) => inner.iter().cloned().for_each(&mut add),
            other => add(other),
        }
    }
    if flat.len() == 1 { flat.remove(0) } else { many(flat, Value::OneOf) }
}

impl Value {
    fn weight(&self) -> usize {
        match self {
            Value::Join(values) | Value::OneOf(values) | Value::List(values) => values.weight,
            Value::Repeat(value) => value.weight().saturating_add(1),
            Value::Nodes(nodes) => nodes.len().max(1),
            _ => 1,
        }
    }

    /// The possibilities, or the value itself.
    pub fn each(&self) -> &[Value] {
        match self {
            Value::OneOf(values) => values,
            other => std::slice::from_ref(other),
        }
    }

    fn map(&self, mut f: impl FnMut(&Value) -> Value) -> Value {
        match self {
            Value::OneOf(values) => one_of(values.iter().map(f).collect()),
            other => f(other),
        }
    }

    fn truth(&self) -> Option<bool> {
        match self {
            Value::Text(t) if t.is_number => Some(&*t.text != "0"),
            Value::Text(t) => Some(!t.text.is_empty()),
            Value::Bool(b) => Some(*b),
            Value::Nothing => Some(false),
            Value::Join(parts) => parts.iter().any(|p| p.truth() == Some(true)).then_some(true),
            Value::OneOf(values) => {
                let first = values.first()?.truth()?;
                values.iter().all(|v| v.truth() == Some(first)).then_some(first)
            }
            // `process.env.DEBUG` or a flag of a package can be anything.
            Value::Unknown | Value::Outside(_) => None,
            Value::Repeat(_) | Value::Object(_) | Value::List(_) | Value::Function(_) | Value::Module(_)
            | Value::Nodes(_) => Some(true),
        }
    }

    fn nodes(&self) -> Vec<Node> {
        match self {
            Value::Text(t) if t.text.is_empty() => Vec::new(),
            Value::Text(t) => vec![Node::Text(t.clone())],
            Value::Nodes(nodes) => nodes.to_vec(),
            Value::Join(values) | Value::List(values) => values.iter().flat_map(Value::nodes).collect(),
            Value::OneOf(values) => {
                let choices: Vec<Vec<Node>> = values.iter().map(Value::nodes).collect();
                // `value ?? "--"` is a value with something for the time until it is there.
                if values.iter().any(|v| matches!(v, Value::Unknown))
                    && values.iter().all(|v| matches!(v, Value::Unknown | Value::Text(_) | Value::Nothing | Value::Join(_)))
                {
                    return vec![Node::Data];
                }
                vec![Node::OneOf(Rc::new(choices))]
            }
            Value::Repeat(value) => match value.nodes() {
                nodes if nodes.is_empty() => nodes,
                nodes => vec![Node::Repeat(Rc::new(nodes))],
            },
            Value::Unknown | Value::Outside(_) => vec![Node::Data],
            Value::Bool(_) | Value::Nothing | Value::Object(_) | Value::Function(_) | Value::Module(_) => Vec::new(),
        }
    }
}

/// `===`
fn equal(a: &Value, b: &Value) -> Option<bool> {
    match (a, b) {
        (Value::OneOf(values), other) | (other, Value::OneOf(values)) => {
            let first = equal(values.first()?, other)?;
            values.iter().all(|v| equal(v, other) == Some(first)).then_some(first)
        }
        (Value::Text(a), Value::Text(b)) => Some(a.text == b.text && a.is_number == b.is_number),
        (Value::Bool(a), Value::Bool(b)) => Some(a == b),
        (Value::Nothing, Value::Nothing) => Some(true),
        (Value::Text(_) | Value::Bool(_) | Value::Nothing, Value::Text(_) | Value::Bool(_) | Value::Nothing) => {
            Some(false)
        }
        _ => None,
    }
}

pub struct Eval<'p> {
    project: &'p Project,
    /// Values at the top of a file.
    known: RefCell<HashMap<(usize, String), Value>>,
    /// Those that are being worked out, which may lead back to themselves.
    open: RefCell<HashSet<(usize, String)>>,
    /// Scopes and the functions in them hold each other, so they are emptied at the end.
    scopes: RefCell<Vec<Rc<Scope>>>,
    /// The same for those that a component was worked out with. They are not needed after it.
    of_component: RefCell<Vec<Rc<Scope>>>,
    steps: Cell<u32>,
    depth: Cell<u32>,
    levels: Cell<u32>,
    is_too_deep: Cell<bool>,
}

fn empty(scopes: &RefCell<Vec<Rc<Scope>>>) {
    for scope in scopes.take() {
        let names = std::mem::take(&mut *scope.names.borrow_mut());
        drop(names);
    }
}

impl Drop for Eval<'_> {
    fn drop(&mut self) {
        empty(&self.scopes);
        empty(&self.of_component);
    }
}

impl<'p> Eval<'p> {
    pub fn new(project: &'p Project) -> Self {
        Self {
            project,
            known: RefCell::default(),
            open: RefCell::default(),
            scopes: RefCell::default(),
            of_component: RefCell::default(),
            steps: Cell::new(0),
            depth: Cell::new(0),
            levels: Cell::new(0),
            is_too_deep: Cell::new(false),
        }
    }

    /// What the component `name` of a file shows when nothing is known about its props. `None` if
    /// it is no component, or too large.
    pub fn component(&self, file: usize, name: &str) -> Option<Vec<Node>> {
        self.steps.set(0);
        self.depth.set(0);
        self.levels.set(0);
        self.is_too_deep.set(false);
        let props = Object { is_open: true, ..Object::default() };
        let shown = match self.global(file, name) {
            Value::Function(closure) => self.invoke(&closure, &[Value::Object(Rc::new(props))]),
            _ => return None,
        };
        let has_nodes = |v: &Value| matches!(v, Value::Nodes(nodes) if !nodes.is_empty());
        let is_component = shown.each().iter().any(has_nodes);
        let nodes = is_component.then(|| shown.nodes());
        empty(&self.of_component);
        nodes.filter(|_| !self.is_stopped())
    }

    fn scope(&self, file: usize, parent: Option<Rc<Scope>>) -> Rc<Scope> {
        // A block takes room even if there is nothing in it.
        self.steps.set(self.steps.get() + 1);
        let scope = Rc::new(Scope { names: RefCell::default(), missing: RefCell::default(), parent, file });
        // What is worked out for the top of a file is kept.
        let is_kept = !self.open.borrow().is_empty();
        if is_kept { &self.scopes } else { &self.of_component }.borrow_mut().push(scope.clone());
        scope
    }

    fn global(&self, file: usize, name: &str) -> Value {
        let key = (file, name.to_string());
        if let Some(value) = self.known.borrow().get(&key) {
            return value.clone();
        }
        let Some(module) = self.project.module(file) else {
            return Value::Unknown;
        };
        if !self.open.borrow_mut().insert(key.clone()) {
            return Value::Unknown;
        }
        let value = if let Some(expr) = module.values.get(name) {
            // It is the same for all that use it, so it does not matter how much they did before.
            let (steps, depth) = (self.steps.replace(0), self.depth.replace(0));
            let scope = self.scope(file, None);
            let value = self.eval(expr, &scope);
            let is_too_large = self.is_stopped();
            self.steps.set(steps);
            self.depth.set(depth);
            if is_too_large { Value::Unknown } else { value }
        } else if let Some((from, taken)) = module.imports.get(name) {
            match self.project.follow(file, from, taken) {
                Some(Found::Value(file, name)) => self.global(file, &name),
                Some(Found::Module(file)) => Value::Module(file),
                None => {
                    let name = match taken {
                        syntax::Taken::Name(taken) if taken != syntax::DEFAULT => taken,
                        _ => from,
                    };
                    Value::Outside(name.as_str().into())
                }
            }
        } else {
            Value::Outside(name.into())
        };
        self.open.borrow_mut().remove(&key);
        // How deep it is depends on what uses it.
        if !self.is_too_deep.get() {
            self.known.borrow_mut().insert(key, value.clone());
        }
        value
    }

    fn lookup(&self, scope: &Rc<Scope>, name: &str) -> Value {
        let mut next = Some(scope);
        while let Some(scope) = next {
            if let Some(value) = scope.names.borrow().get(name) {
                return value.clone();
            }
            next = scope.parent.as_ref();
        }
        self.global(scope.file, name)
    }

    /// Where a name without a value would have got one.
    fn origin(&self, scope: &Rc<Scope>, name: &str) -> Option<Origin> {
        let mut scopes = std::iter::successors(Some(scope), |s| s.parent.as_ref());
        let scope = scopes.find(|s| s.names.borrow().contains_key(name))?;
        scope.missing.borrow().get(name).cloned()
    }

    fn member(&self, object: &Value, name: &str) -> Value {
        object.map(|object| match object {
            Value::Object(object) => object.get(name),
            Value::Module(file) => match self.project.exported(*file, name) {
                Some(Found::Value(file, name)) => self.global(file, &name),
                Some(Found::Module(file)) => Value::Module(file),
                None => Value::Unknown,
            },
            Value::Outside(_) => Value::Outside(name.into()),
            Value::Nothing => Value::Nothing,
            _ => Value::Unknown,
        })
    }

    fn index(&self, object: &Value, key: &Value) -> Value {
        object.map(|object| match object {
            Value::Object(table) => key.map(|key| match key {
                Value::Text(key) => match table.get(&key.text) {
                    Value::Text(mut text) => {
                        let options = table.fields.iter().filter_map(|(name, value)| match value {
                            Value::Text(t) => Some((name.clone(), t.text.clone())),
                            _ => None,
                        });
                        self.copy(table.fields.len());
                        text.chosen = Some(Arc::new(Chosen { key: key.clone(), options: options.collect() }));
                        Value::Text(text)
                    }
                    other => other,
                },
                Value::Unknown => one_of(table.fields.iter().map(|(_, value)| value.clone()).collect()),
                _ => Value::Unknown,
            }),
            _ => Value::Unknown,
        })
    }

    /// Too much work. Nothing more is worked out.
    fn is_stopped(&self) -> bool {
        self.steps.get() >= MAX_STEPS || self.is_too_deep.get()
    }

    fn stop(&self) {
        self.steps.set(MAX_STEPS);
    }

    /// Counts the work for `count` values that are copied.
    fn copy(&self, count: usize) {
        let steps = u32::try_from(count / COPIES_PER_STEP).unwrap_or(MAX_STEPS);
        self.steps.set(self.steps.get().saturating_add(steps));
    }

    /// Goes one level deeper. Everything that calls itself for what is inside has to ask, because
    /// the limit for calls starts again with each value at the top of a file.
    fn enter(&self) -> bool {
        let is_too_deep = self.levels.get() >= MAX_LEVELS;
        if is_too_deep {
            self.is_too_deep.set(true);
        } else {
            self.levels.set(self.levels.get() + 1);
        }
        !is_too_deep
    }

    fn leave(&self) {
        self.levels.set(self.levels.get() - 1);
    }

    fn eval(&self, expr: &Expr, scope: &Rc<Scope>) -> Value {
        self.steps.set(self.steps.get() + 1);
        if self.is_stopped() || !self.enter() {
            return Value::Unknown;
        }
        let value = self.eval_inner(expr, scope);
        self.leave();
        if matches!(expr.kind, Kind::Join(_) | Kind::List(_) | Kind::Object(_) | Kind::Call(..)) {
            self.copy(match &value {
                Value::Join(values) | Value::OneOf(values) | Value::List(values) => values.len(),
                Value::Object(object) => object.fields.len(),
                _ => 0,
            });
        }
        value
    }

    fn eval_inner(&self, expr: &Expr, scope: &Rc<Scope>) -> Value {
        let eval = |expr: &Expr| self.eval(expr, scope);
        let place = Some(Place { file: scope.file, at: expr.at });
        match &expr.kind {
            Kind::Text(text) => Value::Text(Text { place, ..Text::plain(text) }),
            Kind::Number(n) => Value::Text(Text { place, is_number: true, ..Text::plain(&n.to_string()) }),
            Kind::Bool(b) => Value::Bool(*b),
            Kind::Nothing => Value::Nothing,
            Kind::Other => Value::Unknown,
            Kind::Join(parts) => many(parts.iter().map(eval).collect(), Value::Join),
            Kind::Choose(parts) => match eval(&parts[0]).truth() {
                Some(true) => eval(&parts[1]),
                Some(false) => eval(&parts[2]),
                None => one_of(vec![eval(&parts[1]), eval(&parts[2])]),
            },
            Kind::And(sides) => {
                let test = eval(&sides[0]);
                match test.truth() {
                    Some(true) => eval(&sides[1]),
                    Some(false) => test,
                    None => one_of(vec![eval(&sides[1]), Value::Nothing]),
                }
            }
            Kind::Or(sides) => self.first_of(&sides[0], &sides[1], scope, |v| v.truth()),
            Kind::Else(sides) => self.first_of(&sides[0], &sides[1], scope, |v| match v {
                Value::Unknown => None,
                other => Some(!matches!(other, Value::Nothing)),
            }),
            Kind::Not(inner) => eval(inner).truth().map_or(Value::Unknown, |b| Value::Bool(!b)),
            Kind::Equal(sides, wanted) => {
                equal(&eval(&sides[0]), &eval(&sides[1])).map_or(Value::Unknown, |b| Value::Bool(b == *wanted))
            }
            Kind::Object(fields) => {
                let mut object = Object::default();
                for (key, value) in fields {
                    let value = eval(value);
                    match key {
                        Key::Name(name, _) => object.fields.push((name.clone(), value)),
                        Key::Computed(key) => match eval(key) {
                            Value::Text(key) => object.fields.push((key.text.to_string(), value)),
                            _ => object.cover(),
                        },
                        Key::Spread => {
                            let is_known = value.each().iter().all(|v| match v {
                                Value::Object(other) => !other.is_open,
                                other => matches!(other, Value::Nothing | Value::Bool(_)),
                            });
                            if !is_known {
                                object.cover();
                            }
                            object.spread(&value);
                        }
                    }
                }
                Value::Object(Rc::new(object))
            }
            Kind::List(items) => many(items.iter().map(eval).collect(), Value::List),
            Kind::Name(name) => self.lookup(scope, name),
            Kind::Member(object, name) => self.member(&eval(object), name),
            Kind::Index(sides) => self.index(&eval(&sides[0]), &eval(&sides[1])),
            Kind::Function(function) => {
                Value::Function(Rc::new(Closure { function: function.clone(), scope: scope.clone() }))
            }
            Kind::Call(callee, arguments) => self.call(callee, arguments, scope),
            Kind::Element(element) => Value::Nodes(Rc::new(self.element(element, scope))),
        }
    }

    /// `a || b` and `a ?? b`. `holds` says whether a value of `a` is used.
    fn first_of(&self, a: &Expr, b: &Expr, scope: &Rc<Scope>, holds: impl Fn(&Value) -> Option<bool>) -> Value {
        let first = self.eval(a, scope);
        let mut values = Vec::new();
        let mut needs_second = false;
        for value in first.each() {
            let holds = holds(value);
            needs_second |= holds != Some(true);
            if holds != Some(false) {
                values.push(value.clone());
            }
        }
        if needs_second {
            values.push(self.eval(b, scope));
        }
        one_of(values)
    }

    fn call(&self, callee: &Expr, arguments: &[Expr], scope: &Rc<Scope>) -> Value {
        let eval_all = || arguments.iter().map(|a| self.eval(a, scope)).collect::<Vec<_>>();
        if let Kind::Member(object, method) = &callee.kind {
            let object = self.eval(object, scope);
            match (object, method.as_str()) {
                (Value::Outside(_), "from") => {
                    if let Some(Value::Function(f)) = eval_all().get(1) {
                        return Value::Repeat(Rc::new(self.invoke(f, &[Value::Unknown, Value::Unknown])));
                    }
                    return Value::Unknown;
                }
                (Value::Outside(_) | Value::Module(_), _) => {}
                (object, method) => return self.method(&object, method, &eval_all()),
            }
        }
        match self.eval(callee, scope) {
            Value::Function(closure) => self.invoke(&closure, &eval_all()),
            Value::Outside(name) => match &*name {
                "clsx" | "classnames" | "classNames" | "cn" | "cx" | "twMerge" | "tailwind-merge" | "classcat" => {
                    self.class_names(arguments, scope)
                }
                "useMemo" => match eval_all().first() {
                    Some(Value::Function(f)) => self.invoke(f, &[]),
                    _ => Value::Unknown,
                },
                "String" => eval_all().first().cloned().unwrap_or(Value::Nothing),
                // `memo(Card)`, `forwardRef(…)`: wrappers that show what they wrap.
                _ => match eval_all().into_iter().next() {
                    Some(Value::Function(f)) if !name.starts_with("use") || &*name == "useCallback" => {
                        Value::Function(f)
                    }
                    _ => Value::Unknown,
                },
            },
            _ => Value::Unknown,
        }
    }

    fn method(&self, object: &Value, method: &str, arguments: &[Value]) -> Value {
        object.map(|object| match (object, method, arguments.first()) {
            (Value::List(list), "filter", Some(test)) => {
                let is_boolean = matches!(test, Value::Outside(name) if &**name == "Boolean");
                let is_kept = |v: &&Value| !is_boolean || v.truth() != Some(false);
                many(list.iter().filter(is_kept).cloned().collect(), Value::List)
            }
            (Value::List(list), "join", separator) => {
                let mut parts = Vec::new();
                for (i, value) in list.iter().enumerate() {
                    if i > 0 {
                        parts.push(separator.cloned().unwrap_or(Value::Text(Text::plain(","))));
                    }
                    parts.push(value.clone());
                }
                many(parts, Value::Join)
            }
            (Value::List(list), "map" | "flatMap", Some(Value::Function(f))) => {
                let shown = list.iter().enumerate().map(|(i, item)| {
                    let index = Text { is_number: true, ..Text::plain(&i.to_string()) };
                    self.invoke(f, &[item.clone(), Value::Text(index)])
                });
                many(shown.collect(), Value::List)
            }
            (_, "map" | "flatMap", Some(Value::Function(f))) => {
                Value::Repeat(Rc::new(self.invoke(f, &[Value::Unknown, Value::Unknown])))
            }
            (same, "trim" | "toString" | "slice" | "concat" | "reverse" | "sort", _)
                if !matches!(same, Value::Object(_)) =>
            {
                same.clone()
            }
            (Value::Object(object), name, _) => match object.get(name) {
                Value::Function(f) => self.invoke(&f, arguments),
                _ => Value::Unknown,
            },
            _ => Value::Unknown,
        })
    }

    /// The arguments of `clsx`: texts, lists, and objects with classes as keys.
    fn class_names(&self, arguments: &[Expr], scope: &Rc<Scope>) -> Value {
        let mut parts = Vec::new();
        for argument in arguments {
            parts.push(space());
            match &argument.kind {
                Kind::Object(fields) => {
                    for (key, test) in fields {
                        let class = match key {
                            Key::Name(name, at) => {
                                let place = Some(Place { file: scope.file, at: *at });
                                Value::Text(Text { place, ..Text::plain(name) })
                            }
                            Key::Computed(key) => self.eval(key, scope),
                            Key::Spread => continue,
                        };
                        parts.push(space());
                        match self.eval(test, scope).truth() {
                            Some(true) => parts.push(class),
                            Some(false) => {}
                            None => parts.push(one_of(vec![class, Value::Nothing])),
                        }
                    }
                }
                Kind::List(items) => {
                    if !self.enter() {
                        return Value::Unknown;
                    }
                    parts.push(self.class_names(items, scope));
                    self.leave();
                }
                _ => parts.push(self.eval(argument, scope)),
            }
        }
        many(parts, Value::Join)
    }

    fn invoke(&self, closure: &Closure, arguments: &[Value]) -> Value {
        if self.depth.get() >= MAX_DEPTH {
            return Value::Unknown;
        }
        self.depth.set(self.depth.get() + 1);
        let scope = self.scope(closure.scope.file, Some(closure.scope.clone()));
        for (i, (pattern, default)) in closure.function.params.iter().enumerate() {
            let value = arguments.get(i).cloned().unwrap_or(Value::Nothing);
            let value = match value {
                Value::Object(props) if i == 0 && closure.function.has_defaults => {
                    let (fields, missing) = (props.fields.clone(), props.missing.clone());
                    Value::Object(Rc::new(Object { fields, missing, is_open: true, ..*props }))
                }
                value => value,
            };
            let value = match (value, default) {
                (Value::Nothing, Some(default)) => self.eval(default, &scope),
                (value, _) => value,
            };
            self.bind(pattern, &value, &scope);
        }
        let mut returned = Vec::new();
        let is_done = self.run(&closure.function.body, &scope, &mut returned);
        self.depth.set(self.depth.get() - 1);
        if !is_done {
            returned.push(Value::Nothing);
        }
        one_of(returned)
    }

    fn bind(&self, pattern: &Pattern, value: &Value, scope: &Rc<Scope>) {
        if !self.enter() {
            return;
        }
        match pattern {
            Pattern::Name(name) => {
                scope.names.borrow_mut().insert(name.clone(), value.clone());
            }
            Pattern::List(items) => {
                for (i, item) in items.iter().enumerate() {
                    let value = match value {
                        Value::List(list) => list.get(i).cloned().unwrap_or(Value::Nothing),
                        _ => Value::Unknown,
                    };
                    if let Some(item) = item {
                        self.bind(item, &value, scope);
                    }
                }
            }
            Pattern::Object { fields, rest } => {
                for (name, pattern, default) in fields {
                    let own = self.member(value, name);
                    let own = match default {
                        Some(default) => own.map(|own| match own {
                            Value::Nothing => mark_default(self.eval(default, scope), name, value),
                            Value::Unknown => one_of(vec![self.eval(default, scope), Value::Unknown]),
                            other => other.clone(),
                        }),
                        None => own,
                    };
                    if let (Pattern::Name(local), Value::Nothing, Value::Object(object)) = (pattern, &own, value)
                        && let Some(origin) = object.origin(name)
                    {
                        scope.missing.borrow_mut().insert(local.clone(), origin);
                    }
                    self.bind(pattern, &own, scope);
                }
                if let Some(rest) = rest {
                    let others = value.map(|value| match value {
                        Value::Object(object) => {
                            let is_taken = |name: &str| fields.iter().any(|(field, ..)| field == name);
                            let others = object.fields.iter().filter(|(name, _)| !is_taken(name)).cloned();
                            self.copy(object.fields.len());
                            Value::Object(Rc::new(Object {
                                fields: others.collect(),
                                missing: object.missing.clone(),
                                ..**object
                            }))
                        }
                        _ => Value::Unknown,
                    });
                    scope.names.borrow_mut().insert(rest.clone(), others);
                }
            }
        }
        self.leave();
    }

    /// Runs statements and collects what they may return. Whether they always return.
    fn run(&self, steps: &[Step], scope: &Rc<Scope>, returned: &mut Vec<Value>) -> bool {
        if !self.enter() {
            return true;
        }
        let is_done = self.run_inner(steps, scope, returned);
        self.leave();
        is_done
    }

    fn run_inner(&self, steps: &[Step], scope: &Rc<Scope>, returned: &mut Vec<Value>) -> bool {
        // Functions can be used before they are declared.
        for step in steps {
            if let Step::Let(Pattern::Name(name), Some(value @ Expr { kind: Kind::Function(_), .. })) = step {
                let value = self.eval(value, scope);
                scope.names.borrow_mut().insert(name.clone(), value);
            }
        }
        for step in steps {
            match step {
                Step::Let(pattern, value) => {
                    let value = value.as_ref().map_or(Value::Unknown, |v| self.eval(v, scope));
                    self.bind(pattern, &value, scope);
                }
                Step::Return(value) => {
                    returned.push(value.as_ref().map_or(Value::Nothing, |v| self.eval(v, scope)));
                    return true;
                }
                Step::If(test, yes, no) => {
                    let inner = || self.scope(scope.file, Some(scope.clone()));
                    let is_done = match self.eval(test, scope).truth() {
                        Some(true) => self.run(yes, &inner(), returned),
                        Some(false) => self.run(no, &inner(), returned),
                        None => {
                            let yes = self.run(yes, &inner(), returned);
                            self.run(no, &inner(), returned) && yes
                        }
                    };
                    if is_done {
                        return true;
                    }
                }
                Step::Throw => return true,
                Step::Maybe(steps) => {
                    self.run(steps, &self.scope(scope.file, Some(scope.clone())), returned);
                }
            }
        }
        false
    }

    fn element(&self, element: &syntax::Element, scope: &Rc<Scope>) -> Vec<Node> {
        let children = || {
            let mut nodes = Vec::new();
            for child in &element.children {
                let shown = self.eval(child, scope).nodes();
                self.copy(shown.len());
                nodes.extend(shown);
                if nodes.len() > MAX_WEIGHT {
                    self.stop();
                    return Vec::new();
                }
            }
            nodes
        };
        let Some(name) = element.name.as_deref().filter(|n| !matches!(*n, "Fragment" | "React.Fragment")) else {
            return children();
        };
        let place = Place { file: scope.file, at: element.at };
        let mut props = Object { element: Some(place), ..Object::default() };
        for (prop, value) in &element.props {
            let written = value;
            let value = self.eval(value, scope);
            match prop {
                Some(prop) => {
                    // `<Inner size={size} />` where nobody gave this component a size.
                    if let (Value::Nothing, Kind::Name(name)) = (&value, &written.kind) {
                        props.missing.extend(self.origin(scope, name).map(|origin| (prop.clone(), origin)));
                    }
                    props.fields.push((prop.clone(), value));
                }
                None => {
                    props.spread(&value);
                    self.copy(props.fields.len());
                }
            }
        }
        let is_html = !name.contains('.') && name.starts_with(|c: char| c.is_ascii_lowercase());
        if is_html {
            let children = match children() {
                // `<p children={…} />`, or props that are passed on with `...props`.
                own if own.is_empty() && !props.is_open => props.get("children").nodes(),
                own => own,
            };
            return vec![Node::Element { tag: name.into(), place, props: Rc::new(props), children: Rc::new(children) }];
        }
        if !element.children.is_empty() {
            let values: Vec<Value> = element.children.iter().map(|c| self.eval(c, scope)).collect();
            let value = if values.len() == 1 { values[0].clone() } else { many(values, Value::List) };
            props.fields.push(("children".into(), value));
        }
        let mut parts = name.split('.');
        let first = self.lookup(scope, parts.next().unwrap_or(name));
        let component = parts.fold(first, |value, part| self.member(&value, part));
        let props = Rc::new(props);
        let shown = component.map(|component| match component {
            Value::Function(closure) => self.invoke(closure, &[Value::Object(props.clone())]),
            Value::Nothing => Value::Nothing,
            // Wrappers from elsewhere, such as providers, show what is in them. Routes name what
            // they show: `<Route component={Page} />` or `<Route element={<Page />} />`.
            _ => {
                let mut nodes = props.get("children").nodes();
                nodes.extend(props.get("element").nodes());
                if let Value::Function(closure) = props.get("component") {
                    let page = self.invoke(&closure, &[Value::Object(Rc::new(Object::default()))]);
                    nodes.push(Node::Component { name: "component".into(), place, inner: Rc::new(page.nodes()) });
                }
                Value::Nodes(Rc::new(nodes))
            }
        });
        vec![Node::Component { name: name.into(), place, inner: Rc::new(shown.nodes()) }]
    }
}

impl Object {
    /// Something unknown comes after the fields so far, and can replace each of them.
    fn cover(&mut self) {
        self.is_open = true;
        let names: std::collections::BTreeSet<String> = self.fields.iter().map(|(name, _)| name.clone()).collect();
        for name in names {
            let either = one_of(vec![self.get(&name), Value::Unknown]);
            self.fields.push((name, either));
        }
    }

    fn spread(&mut self, value: &Value) {
        match value {
            Value::Object(other) if self.fields.len() + other.fields.len() > MAX_WEIGHT => {
                self.fields.clear();
                self.is_open = true;
            }
            Value::Object(other) => {
                self.fields.extend(other.fields.iter().cloned());
                self.missing.extend(other.missing.iter().cloned());
                self.is_open |= other.is_open;
                // `<Inner {...props} />`: a missing prop belongs on the element that has `props`.
                self.element = other.element.or(self.element);
            }
            Value::Nothing | Value::Bool(_) => {}
            // `{...(big ? { className: "p-8" } : {})}`: each prop is one of these, or what it was.
            Value::OneOf(options) => {
                let mut names: Vec<&String> = Vec::new();
                for option in options.iter() {
                    match option {
                        Value::Object(other) => {
                            self.is_open |= other.is_open;
                            names.extend(other.fields.iter().map(|(name, _)| name).filter(|name| !names.contains(name)).collect::<Vec<_>>());
                        }
                        Value::Nothing | Value::Bool(_) => {}
                        _ => self.is_open = true,
                    }
                }
                let of = |option: &Value, name: &str| match option {
                    Value::Object(other) => other.fields.iter().rev().find(|(field, _)| field == name).map(|(_, value)| value.clone()),
                    _ => None,
                };
                let fields = names.into_iter().map(|name| {
                    let values = options.iter().map(|option| of(option, name).unwrap_or_else(|| self.get(name)));
                    (name.clone(), one_of(values.collect()))
                });
                let fields: Vec<(String, Value)> = fields.collect();
                self.fields.extend(fields);
            }
            _ => self.is_open = true,
        }
    }
}

/// Remembers that a value is the default of a prop which its element does not have.
fn mark_default(value: Value, prop: &str, props: &Value) -> Value {
    match (value, props) {
        (Value::Text(text), Value::Object(object)) if text.default_of.is_none() => {
            let default = |(element, prop)| Arc::new(DefaultOf { prop, element, text: text.text.clone() });
            let default_of = object.origin(prop).map(default);
            Value::Text(Text { default_of, ..text })
        }
        (value, _) => value,
    }
}

#[cfg(test)]
mod tests {
    use super::super::classes::Themes;
    use super::*;
    use crate::workspace::DesignSystemWorkspace;

    /// Writes a small project, and shows a component of it as text.
    fn show(name: &str, files: &[(&str, &str)], component: (&str, &str)) -> String {
        let root = std::env::temp_dir().join(format!("ponte-eval-{name}-{}", std::process::id()));
        for (path, src) in files {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, src).unwrap();
        }
        let project = Project::read(&root, &Themes::new(&DesignSystemWorkspace::new())).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        let file = project.files.iter().position(|f| f.path == component.0).unwrap();
        let nodes = Eval::new(&project).component(file, component.1).unwrap();
        nodes.iter().map(|n| write(n, &project)).collect()
    }

    fn write_value(value: &Value, project: &Project) -> String {
        match value {
            Value::Text(t) => {
                let from = t.place.map_or(String::new(), |p| {
                    let file = &project.files[p.file];
                    assert!(t.is_number || file.src[p.at.start as usize..p.at.end as usize] == *t.text);
                    let name = file.path.rsplit('/').next().unwrap();
                    format!("@{}:{}", name, file.src[..p.at.start as usize].matches('\n').count() + 1)
                });
                let key = t.chosen.as_ref().map_or(String::new(), |c| {
                    format!("[{}{}]", c.key.text, if c.key.default_of.is_some() { " by default" } else { "" })
                });
                format!("{}{from}{key}", t.text)
            }
            Value::Join(parts) => parts.iter().map(|p| write_value(p, project)).collect(),
            Value::OneOf(values) => {
                format!("({})", values.iter().map(|v| write_value(v, project)).collect::<Vec<_>>().join("|"))
            }
            Value::Nothing => String::new(),
            _ => "?".into(),
        }
    }

    fn write(node: &Node, project: &Project) -> String {
        let all = |nodes: &[Node]| nodes.iter().map(|n| write(n, project)).collect::<String>();
        match node {
            Node::Element { tag, props, children, .. } => {
                let class = write_value(&props.get("className"), project);
                format!("<{tag} {class}>{}</>", all(children))
            }
            Node::Component { name, inner, .. } => format!("{name}{{{}}}", all(inner)),
            Node::Text(text) => write_value(&Value::Text(text.clone()), project),
            Node::Data => "…".into(),
            Node::OneOf(choices) => format!("({})", choices.iter().map(|c| all(c)).collect::<Vec<_>>().join("|")),
            Node::Repeat(nodes) => format!("{}*", all(nodes)),
        }
    }

    const LABEL: (&str, &str) = (
        "ui/src/Label.tsx",
        "const sizes: Record<Size, string> = {\n  big: \"text-xl\",\n  small: \"text-sm\",\n};\n\
         export function Label({ children, size = \"small\", dim }: Props) {\n\
         return <p className={`${sizes[size]} ${dim ? \"opacity-50\" : \"\"} m-0`}>{children}</p>;\n}",
    );

    #[test]
    fn options_and_defaults_keep_the_place_of_the_choice() {
        let app = "import { Label } from \"@acme/ui\";\nexport default function App() {\n\
                   return <div className=\"p-4\">\n<Label size=\"big\">Rate</Label>\n<Label dim>Low</Label></div>;\n}";
        let files = [
            LABEL,
            ("ui/package.json", r#"{"name":"@acme/ui","main":"src/index.ts"}"#),
            ("ui/src/index.ts", "export * from './Label';"),
            ("app/App.tsx", app),
        ];
        assert_eq!(
            show("options", &files, ("app/App.tsx", "App")),
            "<div p-4@App.tsx:3>Label{<p text-xl@Label.tsx:2[big] @Label.tsx:6@Label.tsx:6 m-0@Label.tsx:6>Rate@App.tsx:4</>}\
             Label{<p text-sm@Label.tsx:3[small by default] @Label.tsx:6opacity-50@Label.tsx:6 m-0@Label.tsx:6>Low@App.tsx:5</>}</>"
        );
    }

    #[test]
    fn wrappers_conditions_and_lists_are_followed() {
        let app = "import clsx from 'clsx';\nimport { memo } from 'react';\n\
                   const withBox = (Inner) => (props) => <div className=\"w-72\"><Inner {...props} on={useOn()} /></div>;\n\
                   function Row({ on, title }) {\n  const inside = () => { if (on) return <b>On</b>; return <i>{title}</i>; };\n\
                   return <li className={clsx('flex', { 'p-1': on }, on ? 'm-1' : 'm-2')}>{inside()}</li>;\n}\n\
                   const Item = memo(withBox(Row));\n\
                   export const List = ({ rows }) => <ul>{rows.length > 0 && rows.map((r) => <Item key={r.id} title=\"Hi\" />)}</ul>;";
        assert_eq!(
            show("wrappers", &[("a.jsx", app)], ("a.jsx", "List")),
            "<ul >(Item{<div w-72@a.jsx:3>Inner{<li  flex@a.jsx:6  (p-1@a.jsx:6|) (m-1@a.jsx:6|m-2@a.jsx:6)>\
             (<b >On@a.jsx:5</>|<i >Hi@a.jsx:9</>)</>}</>}*|)</>"
        );
    }

    #[test]
    fn code_that_leads_back_to_itself_ends() {
        let app = "import { b } from './b'; export const a = b; export function Tree() { return <div><Tree /><Tree /></div>; }\n\
                   export const Page = () => <p className={a}>{a}</p>;";
        let files = [("a.jsx", app), ("b.js", "import { a } from './a'; export const b = a;")];
        assert_eq!(show("circle", &files, ("a.jsx", "Page")), "<p ?>…</>");
        let project = files.map(|(p, s)| (p, s.replace("<Tree /><Tree />", "<Tree />")));
        let project: Vec<(&str, &str)> = project.iter().map(|(p, s)| (*p, s.as_str())).collect();
        assert!(show("tree", &project, ("a.jsx", "Tree")).starts_with("<div >Tree{<div "));
    }

    /// A component after `lines` lines that each use the one before, `$0`, to make the next, `$1`.
    fn chain(first: &str, line: &str, lines: usize, shown: &str) -> String {
        let line = |i: usize| line.replace("$1", &format!("a{i}")).replace("$0", &format!("a{}", i - 1));
        let lines: Vec<String> = (1..=lines).map(line).collect();
        let last = format!("a{}", lines.len());
        format!("export function X({{ on }}) {{ const a0 = {first};\n{}\nreturn {}; }}", lines.join("\n"), shown.replace("$n", &last))
    }

    /// Whether the component `X` of a file can be shown. The stack is smaller than the one it has.
    fn is_shown(name: &str, src: &str) -> bool {
        is_shown_with(name, &[("a.tsx".to_string(), src.to_string())])
    }

    /// The same for a component in the first of several files.
    fn is_shown_with(name: &str, files: &[(String, String)]) -> bool {
        let root = std::env::temp_dir().join(format!("ponte-eval-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        files.iter().for_each(|(file, src)| std::fs::write(root.join(file), src).unwrap());
        let themes = Themes::new(&DesignSystemWorkspace::new());
        let project = Project::read(&root, &themes).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        let show = || {
            let file = project.files.iter().position(|f| f.path == files[0].0)?;
            let nodes = Eval::new(&project).component(file, "X")?;
            super::super::parts::Builder { project: &project, themes: &themes }.build(&nodes)
        };
        std::thread::scope(|scope| {
            let thread = std::thread::Builder::new().stack_size(STACK).spawn_scoped(scope, show).unwrap();
            thread.join().unwrap().is_some()
        })
    }

    /// Programs without optimization need several times as much.
    const STACK: usize = if cfg!(debug_assertions) { 128 << 20 } else { 16 << 20 };

    /// Each function is within the limits for calls and for one expression, but not all together.
    #[test]
    fn deep_values_in_many_functions_have_enough_stack() {
        for (name, before, after) in [("dots", "(", format!("){}", ".b".repeat(1_900))), ("nots", &*"!".repeat(1_900), String::new())] {
            let line = |i: usize| format!("const f{i} = () => {before}f{}(){after};\n", i - 1);
            for (functions, is_read) in [(4, true), (50, false)] {
                let lines: String = (1..=functions).map(line).collect();
                let shown = format!("export function X() {{ return <div className={{f{functions}()}}>a</div>; }}");
                assert_eq!(is_shown(name, &format!("const f0 = () => \"p-2\";\n{lines}{shown}")), is_read, "{name}");
            }
        }
    }

    /// Values at the top of several files. Each is within the limit for one expression, and uses the one before.
    #[test]
    fn deep_values_in_several_files_have_enough_stack() {
        let deep = |start: &str, before: &str, value: &str, after: &str, end: &str| {
            let (before, after) = (before.repeat(1_900), after.repeat(1_900));
            [start, &before, value, &after, end].concat()
        };
        for (name, line) in [
            ("classes", deep("clsx(", "[", "$0", "]", ")")),
            ("pattern", deep("(() => { const ", "[", "{ a: x = $0 }", "]", " = u; return x; })()")),
            ("ifs", deep("(() => { ", "if (u) ", "return $0;", "", " })()")),
        ] {
            for (files, is_read) in [(1, true), (4, false)] {
                // The first file only has a few of them.
                let count = if files == 1 { 2 } else { 75 };
                let mut all = vec![("a.tsx".to_string(), format!(
                    "import {{ g{} }} from './m{}';\nexport function X() {{ return <div className={{g{}}}>a</div>; }}",
                    files * count, files - 1, files * count
                ))];
                for file in 0..files {
                    let first = file * count;
                    let mut src = match file {
                        0 => "export const g0 = 'p-2';\n".to_string(),
                        _ => format!("import {{ g{first} }} from './m{}';\n", file - 1),
                    };
                    for i in first + 1..=first + count {
                        src += &format!("export const g{i} = {};\n", line.replace("$0", &format!("g{}", i - 1)));
                    }
                    all.push((format!("m{file}.tsx"), src));
                }
                assert_eq!(is_shown_with(name, &all), is_read, "{name} {files}");
            }
        }
    }

    /// Each of 3,000 texts has the one before in it. Where a class starts and ends is only looked at once.
    #[test]
    fn a_long_chain_of_joined_classes_is_read_quickly() {
        let started = std::time::Instant::now();
        assert!(is_shown("joined", &chain("'p-2'", "const $1 = `${$0} b`;", 3_000, "<div className={$n}>a</div>")));
        // Before, it took minutes.
        assert!(started.elapsed().as_secs() < 20);
    }

    /// 40 lines that each use the one before twice stand for a million million values.
    #[test]
    fn values_that_double_with_every_line_end() {
        let class = "<div className={$n}>a</div>";
        for (name, first, line, shown, is_read) in [
            ("texts", "'p-2'", "const $1 = `${$0} ${$0}`;", class, true),
            ("choices", "'p-2'", "const $1 = on ? `${$0} b` : `${$0} c`;", class, true),
            ("lists", "<b />", "const $1 = [$0, $0];", "<div>{$n}</div>", true),
            ("joined", "'a'", "const $1 = [$0, $0].join(' ');", "<div>{$n}</div>", true),
            ("elements", "<b />", "const $1 = <>{$0}{$0}</>;", "<div>{$n}</div>", false),
            ("inside", "<b />", "const $1 = <p>{$0}{$0}</p>;", "<div>{$n}</div>", false),
            ("maybe", "<b />", "const $1 = on ? <>{$0}{$0}</> : <i />;", "<div>{$n}</div>", false),
            ("words", "'a'", "const $1 = on ? <>{$0}{$0}</> : 'b';", "<div>{$n}</div>", false),
            ("loaded", "on", "const $1 = on ? <>{$0}{$0}</> : on;", "<>{$n}<b /></>", false),
            ("copied", "{ look: 'p-2' }", "const $1 = { ...$0, ...$0 };", "<div className={$n.look}>a</div>", true),
            ("repeated", "<b />", "const $1 = <>{on.map(() => $0)}{on.map(() => $0)}</>;", "<div>{$n}</div>", false),
        ] {
            assert_eq!(is_shown(name, &chain(first, line, 40, shown)), is_read, "{name}");
        }
    }

    /// Without an end, a case also does what the next ones do.
    #[test]
    fn a_switch_inside_the_cases_of_others_ends() {
        let nested = |levels: usize| {
            let inside = (0..levels).fold("return 'p-2';".to_string(), |inside, _| format!("switch (on) {{ case 1: use(on); case 2: {inside} }}"));
            format!("export function X({{ on }}) {{ const look = () => {{ {inside} return 'p-4'; }}; return <div className={{look()}}>a</div>; }}")
        };
        assert!(is_shown("switch-few", &nested(3)));
        assert!(is_shown("switch-many", &nested(40)));
    }

    /// The components of a file that can be shown, as text.
    fn shown(name: &str, src: &str) -> Vec<(String, String)> {
        let root = std::env::temp_dir().join(format!("ponte-eval-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.tsx"), src).unwrap();
        let project = Project::read(&root, &Themes::new(&DesignSystemWorkspace::new())).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        let mut names: Vec<&String> = project.files[0].module.as_ref().unwrap().values.keys().collect();
        names.sort();
        let show = || {
            let eval = Eval::new(&project);
            let found = names.into_iter().filter_map(|name| Some((name.clone(), eval.component(0, name)?)));
            found.map(|(name, nodes)| (name, nodes.iter().map(|n| write(n, &project)).collect())).collect()
        };
        std::thread::scope(|scope| {
            let thread = std::thread::Builder::new().stack_size(STACK).spawn_scoped(scope, show).unwrap();
            thread.join().unwrap()
        })
    }

    fn named(all: &[(&str, &str)]) -> Vec<(String, String)> {
        all.iter().map(|(name, text)| (name.to_string(), text.to_string())).collect()
    }

    /// `Big` comes first and uses the same value at the top of the file, when it is close to a limit.
    #[test]
    fn a_component_that_is_too_large_does_not_spoil_the_others() {
        let lines = |count: usize, line: &dyn Fn(usize, usize) -> String| (1..=count).map(|i| line(i, i - 1)).collect::<String>();
        // Every one of these takes twice as long as the one before.
        let work = lines(16, &|i, before| format!("const f{i} = () => [f{before}(), f{before}()]; "));
        let looks = lines(2_000, &|i, before| format!("const look{i} = true ? look{before} : 'm-1'; "));
        let deep = lines(5, &|i, before| format!("const g{i} = () => {}g{before}(); ", "!".repeat(1_900)));
        let calls = lines(58, &|i, before| format!("const h{i} = () => h{before}(); "));
        let start = format!("const f0 = () => 'a'; {work}const look0 = 'p-2'; {looks}const look = (() => look2000)();\n\
                             const g0 = () => look; {deep}const h0 = () => look; {calls}\nexport const X = () => <p className={{look}}>a</p>;\n");
        let x = named(&[("X", "<p p-2@a.tsx:1>a@a.tsx:3</>")]);
        let mut has_been_shown = Vec::new();
        // The limit is between two of these.
        for more in 0..6 {
            let big = format!("const Big = () => {{ const all = [f15(), {}]; return <p className={{look}}>a</p>; }};", "f13(),".repeat(more));
            let found = shown(&format!("spoil-{more}"), &(start.clone() + &big));
            assert!(found.ends_with(&x), "{more}: {found:?}");
            has_been_shown.push(found.len() == 2);
        }
        assert!(has_been_shown.contains(&true) && has_been_shown.contains(&false));
        for (last, is_shown) in [("g5()", false), ("h58()", true)] {
            let found = shown("spoil-deep", &format!("{start}const Big = () => <p className={{{last}}}>a</p>;"));
            assert!(found.ends_with(&x), "{last}: {found:?}");
            assert_eq!(found.len() == 2, is_shown, "{last}: {found:?}");
        }
        // Too many elements are not the same as none.
        let many = lines(15, &|i, before| format!("const a{i} = <>{{a{before}}}{{a{before}}}</>; "));
        let found = shown("spoil-many", &format!("const a0 = <b />; {many}\nexport const X = () => <p>{{a15}}</p>;"));
        assert_eq!(found, named(&[("X", "<p >…</>")]));
    }

    /// Data that is larger than a component may be is only unknown, and only looked at once.
    #[test]
    fn a_very_long_list_of_data_leaves_the_components_that_use_it() {
        let src = format!("const data = [{}];\nexport const A = () => <p>{{data.length}}</p>;\nexport const B = () => <p>{{data[0]}}</p>;", "0,".repeat(420_000));
        assert_eq!(shown("data", &src), named(&[("A", "<p >…</>"), ("B", "<p >…</>")]));
    }

    /// A few lines can ask for more copies of a long list or table than there is memory.
    #[test]
    fn copies_count_as_work() {
        let items = "'a',".repeat(19_000);
        let options: String = (0..19_000).map(|i| format!("o{i}: 'p-{i}',")).collect();
        for (name, first, line) in [
            ("filter", format!("[{items}]"), "const $1 = a0.filter(Boolean);"),
            ("join", format!("[{}]", &items[..36_000]), "const $1 = a0.join(' ');"),
            ("map", format!("[{items}]"), "const $1 = [a0.slice(), a0.filter(on)];"),
            ("spread", format!("{{{options}}}"), "const $1 = { ...a0 };"),
            ("props", format!("{{{options}}}"), "const $1 = <b {...a0} />;"),
            ("options", format!("{{{options}}}"), "const $1 = a0['o1'];"),
        ] {
            assert!(is_shown(name, &chain(&first, line, 3, "<div>a</div>")), "{name}");
            assert!(!is_shown(name, &chain(&first, line, 8_000, "<div>a</div>")), "{name}");
        }
    }

    /// Each block and each call has names of its own, also when there is nothing in it.
    #[test]
    fn scopes_count_as_work() {
        let page = |blocks: usize, calls: usize| {
            format!("const f = () => {{ {} }};\nexport function X() {{ {} return <div>a</div>; }}", "try {} catch {} ".repeat(blocks), (0..calls).map(|i| format!("const a{i} = f(); ")).collect::<String>())
        };
        assert!(is_shown("few-scopes", &page(50, 50)));
        assert!(!is_shown("many-scopes", &page(2_000, 2_000)));
    }

    #[test]
    fn a_component_leaves_nothing_behind() {
        let root = std::env::temp_dir().join(format!("ponte-eval-left-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.tsx"), "const f = () => 'a';\nexport function X() { const a = f(); return <div>{a}</div>; }").unwrap();
        let project = Project::read(&root, &Themes::new(&DesignSystemWorkspace::new())).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        let eval = Eval::new(&project);
        assert!(eval.component(0, "X").is_some());
        let left = eval.scopes.borrow().len();
        assert!(eval.component(0, "X").is_some());
        assert_eq!((eval.scopes.borrow().len(), eval.of_component.borrow().len()), (left, 0));
    }

    /// Thousands of elements that all have the same thousands of classes.
    #[test]
    fn many_elements_with_many_classes_are_too_large() {
        let page = |doubled: usize| {
            let line = |i: usize| format!("const a{i} = `${{a{}}} ${{a{}}}`;\nconst b{i} = <>{{b{}}}{{b{}}}</>;\n", i - 1, i - 1, i - 1, i - 1);
            let classes: String = (1..=doubled).map(|i| line(i).lines().next().unwrap().to_string() + "\n").collect();
            let elements: String = (1..=doubled).map(|i| line(i).lines().nth(1).unwrap().to_string() + "\n").collect();
            format!("export function X() {{ const a0 = 'p-2';\n{classes}const b0 = <p className={{a{doubled}}}>a</p>;\n{elements}return <div>{{b{doubled}}}</div>; }}")
        };
        assert!(is_shown("few-classes", &page(4)));
        assert!(!is_shown("many-classes", &page(12)));
    }
}
