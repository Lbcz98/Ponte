//! The part of a TypeScript or JavaScript module that decides what a component shows, with the
//! place of every value in the file.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use oxc_allocator::Allocator;
use oxc_ast::ast::{
    self, Argument, ArrayExpressionElement, ArrowFunctionBody, BindingPattern, ChainElement,
    Declaration, ExportDefaultDeclarationKind, Expression, ImportDeclarationSpecifier,
    JSXAttributeItem, JSXAttributeName, JSXAttributeValue, JSXChild, JSXElementName, JSXExpression,
    JSXMemberExpressionObject, ModuleExportName, ObjectPropertyKind, PropertyKey, Statement,
    VariableDeclarationKind,
};
use oxc_ast_visit::{walk, Visit};
use oxc_parser::Parser;
use oxc_span::{GetSpan, SourceType};

use crate::guard::parse_bounded;

/// A range of bytes in a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Span {
    pub start: u32,
    pub end: u32,
}

impl From<oxc_span::Span> for Span {
    fn from(span: oxc_span::Span) -> Self {
        Self { start: span.start, end: span.end }
    }
}

#[derive(Debug, Clone)]
pub struct Expr {
    /// Of a text: what is between the quotes.
    pub at: Span,
    pub kind: Kind,
}

#[derive(Debug, Clone)]
pub enum Kind {
    Text(String),
    Number(f64),
    Bool(bool),
    /// `null`, `undefined`, or an empty `{}` between tags.
    Nothing,
    /// A template literal, or texts added with `+`.
    Join(Vec<Expr>),
    /// `test ? yes : no`
    Choose(Box<[Expr; 3]>),
    /// `a && b`
    And(Box<[Expr; 2]>),
    /// `a || b`
    Or(Box<[Expr; 2]>),
    /// `a ?? b`
    Else(Box<[Expr; 2]>),
    Not(Box<Expr>),
    /// `a === b`, or `a !== b` when `false`.
    Equal(Box<[Expr; 2]>, bool),
    Object(Vec<(Key, Expr)>),
    List(Vec<Expr>),
    Name(String),
    /// `object.name`
    Member(Box<Expr>, String),
    /// `object[key]`
    Index(Box<[Expr; 2]>),
    Call(Box<Expr>, Vec<Expr>),
    Function(Arc<Function>),
    Element(Arc<Element>),
    /// Something that is calculated while the page runs.
    Other,
}

#[derive(Debug, Clone)]
pub enum Key {
    Name(String, Span),
    Computed(Expr),
    Spread,
}

#[derive(Debug)]
pub struct Function {
    pub params: Vec<(Pattern, Option<Expr>)>,
    pub body: Vec<Step>,
    /// It has `defaultProps`, so a missing prop still has a value.
    pub has_defaults: bool,
}

#[derive(Debug, Clone)]
pub enum Pattern {
    Name(String),
    Object { fields: Vec<(String, Pattern, Option<Expr>)>, rest: Option<String> },
    List(Vec<Option<Pattern>>),
}

/// A statement.
#[derive(Debug)]
pub enum Step {
    /// The value is `None` when it is assigned later.
    Let(Pattern, Option<Expr>),
    Return(Option<Expr>),
    If(Expr, Vec<Step>, Vec<Step>),
    /// May or may not run, such as a loop.
    Maybe(Vec<Step>),
    /// Ends the function without showing anything.
    Throw,
}

/// A JSX element.
#[derive(Debug)]
pub struct Element {
    /// `None` for `<>`.
    pub name: Option<String>,
    /// The opening tag.
    pub at: Span,
    /// In order. A spread has no name.
    pub props: Vec<(Option<String>, Expr)>,
    pub children: Vec<Expr>,
}

/// What an import or a re-export takes from another module.
#[derive(Debug, Clone, PartialEq)]
pub enum Taken {
    Name(String),
    All,
}

/// The name under which a default export is found.
pub const DEFAULT: &str = "default";

#[derive(Debug, Default)]
pub struct Module {
    pub values: HashMap<String, Arc<Expr>>,
    /// Local name to module and what is taken from it.
    pub imports: HashMap<String, (String, Taken)>,
    /// Exported name to local name.
    pub exports: HashMap<String, String>,
    /// Exported name to another module.
    pub passed_on: HashMap<String, (String, Taken)>,
    /// Modules of `export * from`.
    pub passes_all: Vec<String>,
    /// All that it imports in any way, with stylesheets and `import()`.
    pub loads: Vec<String>,
}

/// Cases of a `switch` that are read.
const MAX_CASES: usize = 200;
/// Statements read for the cases of a `switch`. A case without an end repeats all that follow, and
/// those can have a `switch` as well.
const MAX_IN_CASES: usize = 20_000;

impl Module {
    /// `None` if the file cannot be read as JavaScript or TypeScript.
    pub fn parse(src: &str, source_type: SourceType) -> Option<Self> {
        parse_bounded(src, || {
            let allocator = Allocator::default();
            let parsed = Parser::new(&allocator, src, source_type).parse();
            (!parsed.program.body.is_empty() || parsed.diagnostics.is_empty()).then(|| {
                let mut module = Module::default();
                let record = &parsed.module_record;
                module.loads = record.requested_modules.keys().map(|name| name.as_str().to_string()).collect();
                for import in &record.dynamic_imports {
                    let name = src.get(import.module_request.start as usize..import.module_request.end as usize);
                    module.loads.extend(name.map(|name| name.trim_matches(['"', '\'', '`']).to_string()));
                }
                module.loads.sort();
                // Values that change while the page runs, in the whole file and in each statement.
                let changed: Vec<Changed> = parsed.program.body.iter().map(Changed::of).collect();
                let tables: HashSet<&String> = changed.iter().flat_map(|c| &c.tables).collect();
                let extended = changed.iter().flat_map(|c| &c.extended).filter(|name| tables.contains(name));
                let all: HashSet<&String> = changed.iter().flat_map(|c| &c.names).chain(extended).collect();
                let own: HashSet<String> = parsed.program.body.iter().flat_map(declared_names).collect();
                let everywhere = own.iter().filter(|name| all.contains(name));
                let everywhere: HashSet<String> = everywhere.cloned().collect();
                let with_defaults: HashSet<String> = changed.iter().flat_map(|c| &c.with_defaults).cloned().collect();
                for (statement, mut changed) in parsed.program.body.iter().zip(changed) {
                    module.loads.append(&mut changed.required);
                    module.read(statement, &Reader {
                        src,
                        changed: changed.names.into_iter().chain(changed.extended.intersection(&changed.tables).cloned()).collect(),
                        changed_everywhere: &everywhere,
                        with_defaults: &with_defaults,
                        depth: Cell::new(0),
                        in_cases: Cell::new(0),
                    });
                }
                module
            })
        })?
    }

    fn read(&mut self, statement: &Statement<'_>, reader: &Reader<'_>) {
        match statement {
            Statement::ImportDeclaration(import) => {
                let Some(from) = import.source.value.as_str() else {
                    return;
                };
                for specifier in import.specifiers.iter().flatten() {
                    let (local, taken) = match specifier {
                        ImportDeclarationSpecifier::ImportSpecifier(s) => {
                            let Some(name) = export_name(&s.imported) else {
                                continue;
                            };
                            (s.local.name.to_string(), Taken::Name(name))
                        }
                        ImportDeclarationSpecifier::ImportDefaultSpecifier(s) => {
                            (s.local.name.to_string(), Taken::Name(DEFAULT.into()))
                        }
                        ImportDeclarationSpecifier::ImportNamespaceSpecifier(s) => {
                            (s.local.name.to_string(), Taken::All)
                        }
                    };
                    self.imports.insert(local, (from.to_string(), taken));
                }
            }
            Statement::ExportAllDeclaration(export) => {
                let Some(from) = export.source.value.as_str().map(str::to_string) else {
                    return;
                };
                match export.exported.as_ref() {
                    Some(name) => {
                        if let Some(name) = export_name(name) {
                            self.passed_on.insert(name, (from, Taken::All));
                        }
                    }
                    None => self.passes_all.push(from),
                }
            }
            Statement::ExportFromDeclaration(export) => {
                let Some(from) = export.source.value.as_str() else {
                    return;
                };
                for s in &export.specifiers {
                    if let (Some(local), Some(exported)) = (export_name(&s.local), export_name(&s.exported)) {
                        self.passed_on.insert(exported, (from.to_string(), Taken::Name(local)));
                    }
                }
            }
            Statement::ExportNamedDeclaration(export) => {
                for s in &export.specifiers {
                    if let (Some(local), Some(exported)) = (export_name(&s.local), export_name(&s.exported)) {
                        self.exports.insert(exported, local);
                    }
                }
            }
            Statement::ExportDeclaration(export) => {
                for name in self.declare(&export.declaration, reader) {
                    self.exports.insert(name.clone(), name);
                }
            }
            Statement::ExportDefaultDeclaration(export) => {
                let value = match &export.declaration {
                    ExportDefaultDeclarationKind::FunctionDeclaration(f) => {
                        let mut value = reader.function(f);
                        reader.mark_defaults(f.id.as_ref().map_or("", |id| id.name.as_str()), &mut value);
                        if let Some(id) = &f.id {
                            self.values.insert(id.name.to_string(), Arc::new(value));
                            self.exports.insert(DEFAULT.into(), id.name.to_string());
                            return;
                        }
                        value
                    }
                    other => match other.as_expression() {
                        Some(expression) => reader.expr(expression),
                        None => return,
                    },
                };
                self.values.insert(DEFAULT.into(), Arc::new(value));
                self.exports.insert(DEFAULT.into(), DEFAULT.into());
            }
            other => {
                if let Some(declaration) = other.as_declaration() {
                    self.declare(declaration, reader);
                }
            }
        }
    }

    /// Adds what is declared, and returns the names.
    fn declare(&mut self, declaration: &Declaration<'_>, reader: &Reader<'_>) -> Vec<String> {
        let mut names = Vec::new();
        for step in reader.declaration(declaration) {
            if let Step::Let(Pattern::Name(name), value) = step {
                let at = Span { start: 0, end: 0 };
                let value = value.unwrap_or(Expr { at, kind: Kind::Other });
                self.values.insert(name.clone(), Arc::new(value));
                names.push(name);
            }
        }
        names
    }
}

/// Statements with those of plain `{ }` blocks among them.
fn flat<'a, 'b>(statements: &'a [Statement<'b>]) -> Vec<&'a Statement<'b>> {
    let mut all = Vec::new();
    for statement in statements {
        match statement {
            Statement::BlockStatement(block) => all.extend(block.body.iter()),
            other => all.push(other),
        }
    }
    all
}

fn export_name(name: &ModuleExportName<'_>) -> Option<String> {
    match name {
        ModuleExportName::IdentifierName(id) => Some(id.name.to_string()),
        ModuleExportName::IdentifierReference(id) => Some(id.name.to_string()),
        ModuleExportName::StringLiteral(text) => text.value.as_str().map(str::to_string),
    }
}

/// The names that a statement declares at the top of a file.
fn declared_names(statement: &Statement<'_>) -> Vec<String> {
    let of = |declaration: &Declaration<'_>| match declaration {
        Declaration::VariableDeclaration(variables) => {
            let ids = variables.declarations.iter().flat_map(|d| d.id.get_binding_identifiers());
            ids.map(|id| id.name.to_string()).collect()
        }
        Declaration::FunctionDeclaration(f) => f.id.iter().map(|id| id.name.to_string()).collect(),
        _ => Vec::new(),
    };
    match statement {
        Statement::ExportDeclaration(export) => of(&export.declaration),
        other => other.as_declaration().map(of).unwrap_or_default(),
    }
}

/// What a piece of code changes after it was made: `classes.push(…)`, `style.width = …`.
#[derive(Default)]
struct Changed {
    names: HashSet<String>,
    /// Components that get something of their own: `Card.Item = …`. That changes a table with such
    /// a name, but not what a component shows.
    extended: HashSet<String>,
    /// Names for `{ … }` and `[ … ]`.
    tables: HashSet<String>,
    with_defaults: HashSet<String>,
    /// `require('./a.css')`
    required: Vec<String>,
}

/// The name that `a.b[c].d` starts with, and the name after it if there are only these two.
fn root_name<'a>(mut expression: &'a Expression<'_>) -> Option<&'a str> {
    loop {
        expression = match expression {
            Expression::Identifier(id) => return Some(id.name.as_str()),
            Expression::ParenthesizedExpression(e) => &e.expression,
            Expression::TSNonNullExpression(e) => &e.expression,
            Expression::TSAsExpression(e) => &e.expression,
            other => other.as_member_expression()?.object(),
        };
    }
}

/// `Card`, or `_Card`.
fn is_component_name(name: &str) -> bool {
    name.trim_start_matches(['_', '$']).starts_with(char::is_uppercase)
}

/// Whether these are props of a component by their name: `{ Item, displayName: "Card" }`, but not
/// `{ defaultProps }` or something that is not written there.
fn has_no_default_props(value: &ast::Argument<'_>) -> bool {
    let Some(Expression::ObjectExpression(object)) = value.as_expression() else {
        return false;
    };
    object.properties.iter().all(|property| match property {
        ast::ObjectPropertyKind::ObjectProperty(p) => p.key.static_name().is_some_and(|name| name != "defaultProps"),
        _ => false,
    })
}

impl Changed {
    fn of(statement: &Statement<'_>) -> Self {
        let mut changed = Self::default();
        changed.visit_statement(statement);
        changed
    }

    fn add(&mut self, target: &Expression<'_>) {
        match target.as_member_expression() {
            Some(member) => self.add_member(member),
            None => self.names.extend(root_name(target).map(str::to_string)),
        }
    }

    fn add_member(&mut self, member: &ast::MemberExpression<'_>) {
        // The first name after the component, such as `Item` in `Card.Item.displayName`.
        let mut first = member;
        while let Some(inner) = first.object().get_inner_expression().as_member_expression() {
            first = inner;
        }
        let root = root_name(first.object()).unwrap_or("").to_string();
        // `Card.displayName = "Card"` says nothing about what the card shows.
        match first.static_property_name() {
            Some(name) if is_component_name(&root) => {
                if name.as_str() == Some("defaultProps") {
                    self.with_defaults.insert(root.clone());
                }
                self.extended.insert(root);
            }
            _ => self.names.extend((!root.is_empty()).then_some(root)),
        }
    }
}

impl<'a> Visit<'a> for Changed {
    fn visit_simple_assignment_target(&mut self, target: &ast::SimpleAssignmentTarget<'a>) {
        if let ast::SimpleAssignmentTarget::AssignmentTargetIdentifier(id) = target {
            self.names.insert(id.name.to_string());
        } else if let Some(member) = target.as_member_expression() {
            self.add_member(member);
        }
        walk::walk_simple_assignment_target(self, target);
    }

    // `({ a } = b)`
    fn visit_assignment_target_property_identifier(&mut self, target: &ast::AssignmentTargetPropertyIdentifier<'a>) {
        self.names.insert(target.binding.name.to_string());
        walk::walk_assignment_target_property_identifier(self, target);
    }

    fn visit_unary_expression(&mut self, e: &ast::UnaryExpression<'a>) {
        if let ("delete", Some(member)) = (e.operator.as_str(), e.argument.as_member_expression()) {
            self.add_member(member);
        }
        walk::walk_unary_expression(self, e);
    }

    fn visit_variable_declarator(&mut self, variable: &ast::VariableDeclarator<'a>) {
        let init = variable.init.as_ref().map(|init| init.get_inner_expression());
        if let (Some(id), Some(Expression::ObjectExpression(_) | Expression::ArrayExpression(_))) = (variable.id.get_binding_identifier(), init) {
            self.tables.insert(id.name.to_string());
        }
        walk::walk_variable_declarator(self, variable);
    }

    fn visit_call_expression(&mut self, call: &ast::CallExpression<'a>) {
        let first = call.arguments.first().and_then(|a| a.as_expression());
        if let Some(member) = call.callee.as_member_expression() {
            let is_object = matches!(member.object(), Expression::Identifier(id) if id.name == "Object" || id.name == "Reflect");
            match member.static_property_name().and_then(|name| name.as_str()).unwrap_or("") {
                // `Object.assign(Card, { Item })`
                "assign" if is_object && matches!(first, Some(Expression::Identifier(id)) if is_component_name(&id.name)) => {
                    let name = first.and_then(root_name).unwrap_or("").to_string();
                    if !call.arguments.iter().skip(1).all(has_no_default_props) {
                        self.with_defaults.insert(name.clone());
                    }
                    self.extended.insert(name);
                }
                "assign" | "defineProperty" | "defineProperties" | "set" if is_object => {
                    first.into_iter().for_each(|target| self.add(target));
                }
                "push" | "unshift" | "splice" | "pop" | "shift" | "sort" | "reverse" | "fill" | "copyWithin" | "add"
                | "set" | "delete" | "clear" | "setProperty" => self.add(member.object()),
                _ => {}
            }
        }
        if let (Expression::Identifier(id), Some(Expression::StringLiteral(name))) = (&call.callee, first)
            && id.name == "require"
        {
            self.required.extend(name.value.as_str().map(str::to_string));
        }
        walk::walk_call_expression(self, call);
    }
}

struct Reader<'s> {
    src: &'s str,
    /// Names whose value changes while the page runs.
    changed: HashSet<String>,
    /// The same for those of the whole file.
    changed_everywhere: &'s HashSet<String>,
    with_defaults: &'s HashSet<String>,
    /// How many elements, expressions and statements are around the one that is read.
    depth: Cell<usize>,
    in_cases: Cell<usize>,
}

/// What is deeper than this is unknown. A chain such as `a.b().c` has a level for every link.
const MAX_DEPTH: usize = 2_000;

impl Reader<'_> {
    /// Reads what is one level deeper. `None` if that is too deep.
    fn inside<R>(&self, read: impl FnOnce() -> R) -> Option<R> {
        if self.depth.get() >= MAX_DEPTH {
            return None;
        }
        self.depth.set(self.depth.get() + 1);
        let found = read();
        self.depth.set(self.depth.get() - 1);
        Some(found)
    }

    fn is_changed(&self, name: &str) -> bool {
        self.changed.contains(name) || self.changed_everywhere.contains(name)
    }

    /// Remembers that a component has `defaultProps`, also inside `memo(…)`.
    fn mark_defaults(&self, name: &str, value: &mut Expr) {
        if !self.with_defaults.contains(name) {
            return;
        }
        let mut open = vec![value];
        while let Some(value) = open.pop() {
            match &mut value.kind {
                Kind::Function(function) => {
                    if let Some(function) = Arc::get_mut(function) {
                        function.has_defaults = true;
                    }
                }
                Kind::Call(_, arguments) => open.extend(arguments),
                _ => {}
            }
        }
    }

    fn declaration(&self, declaration: &Declaration<'_>) -> Vec<Step> {
        match declaration {
            Declaration::VariableDeclaration(variables) => variables
                .declarations
                .iter()
                .map(|d| {
                    // What a `let` holds in the end depends on what runs.
                    let is_fixed = variables.kind == VariableDeclarationKind::Const;
                    let mut value = d.init.as_ref().filter(|_| is_fixed).map(|init| self.expr(init));
                    let pattern = self.pattern(&d.id);
                    if let (Pattern::Name(name), Some(value)) = (&pattern, &mut value) {
                        self.mark_defaults(name, value);
                    }
                    Step::Let(pattern, value)
                })
                .collect(),
            Declaration::FunctionDeclaration(f) => match &f.id {
                Some(id) => {
                    let mut value = self.function(f);
                    self.mark_defaults(id.name.as_str(), &mut value);
                    vec![Step::Let(Pattern::Name(id.name.to_string()), Some(value))]
                }
                None => Vec::new(),
            },
            Declaration::ClassDeclaration(class) => match &class.id {
                Some(id) => vec![Step::Let(Pattern::Name(id.name.to_string()), None)],
                None => Vec::new(),
            },
            _ => Vec::new(),
        }
    }

    fn pattern(&self, pattern: &BindingPattern<'_>) -> Pattern {
        self.inside(|| self.pattern_inside(pattern)).unwrap_or(Pattern::List(Vec::new()))
    }

    fn pattern_inside(&self, pattern: &BindingPattern<'_>) -> Pattern {
        match pattern {
            BindingPattern::BindingIdentifier(id) => Pattern::Name(id.name.to_string()),
            BindingPattern::AssignmentPattern(assigned) => self.pattern(&assigned.left),
            BindingPattern::ArrayPattern(list) => {
                Pattern::List(list.elements.iter().map(|e| e.as_binding_pattern().map(|e| self.pattern(e))).collect())
            }
            BindingPattern::ObjectPattern(object) => {
                let fields = object.properties.iter().filter_map(|p| {
                    let default = match &p.value {
                        BindingPattern::AssignmentPattern(a) => Some(self.expr(&a.right)),
                        _ => None,
                    };
                    match self.key(&p.key) {
                        Key::Name(name, _) => Some((name, self.pattern(&p.value), default)),
                        _ => None,
                    }
                });
                let rest = object.rest.as_ref().and_then(|rest| match &rest.argument {
                    BindingPattern::BindingIdentifier(id) => Some(id.name.to_string()),
                    _ => None,
                });
                Pattern::Object { fields: fields.collect(), rest }
            }
        }
    }

    fn params(&self, params: &ast::FormalParameters<'_>) -> Vec<(Pattern, Option<Expr>)> {
        let param = |p: &ast::FormalParameter<'_>| {
            (self.pattern(&p.pattern), p.initializer.as_ref().map(|i| self.expr(i)))
        };
        params.items.iter().map(param).collect()
    }

    fn function(&self, f: &ast::Function<'_>) -> Expr {
        let body = f.body.as_ref().map(|b| self.steps(&b.statements)).unwrap_or_default();
        let function = Function { params: self.params(&f.params), body, has_defaults: false };
        Expr { at: f.span.into(), kind: Kind::Function(Arc::new(function)) }
    }

    fn steps(&self, statements: &[Statement<'_>]) -> Vec<Step> {
        statements.iter().flat_map(|s| self.step(s)).collect()
    }

    fn step(&self, statement: &Statement<'_>) -> Vec<Step> {
        // It may return anything.
        let unknown = || vec![Step::Return(Some(Expr { at: statement.span().into(), kind: Kind::Other }))];
        self.inside(|| self.step_inside(statement)).unwrap_or_else(unknown)
    }

    fn step_inside(&self, statement: &Statement<'_>) -> Vec<Step> {
        match statement {
            Statement::ReturnStatement(r) => vec![Step::Return(r.argument.as_ref().map(|a| self.expr(a)))],
            Statement::BlockStatement(block) => self.steps(&block.body),
            Statement::IfStatement(s) => {
                let otherwise = s.alternate.as_ref().map(|a| self.step(a)).unwrap_or_default();
                vec![Step::If(self.expr(&s.test), self.step(&s.consequent), otherwise)]
            }
            Statement::SwitchStatement(s) => self.switch(s),
            Statement::ThrowStatement(_) => vec![Step::Throw],
            Statement::TryStatement(s) => vec![Step::Maybe(self.steps(&s.block.body))],
            Statement::ForStatement(s) => vec![Step::Maybe(self.step(&s.body))],
            Statement::ForOfStatement(s) => vec![Step::Maybe(self.step(&s.body))],
            Statement::ForInStatement(s) => vec![Step::Maybe(self.step(&s.body))],
            Statement::WhileStatement(s) => vec![Step::Maybe(self.step(&s.body))],
            other => other.as_declaration().map(|d| self.declaration(d)).unwrap_or_default(),
        }
    }

    /// One `if` inside the `else` of another. A case without an end goes on with the next one.
    fn switch(&self, s: &ast::SwitchStatement<'_>) -> Vec<Step> {
        let unknown = || vec![Step::Return(Some(Expr { at: s.span.into(), kind: Kind::Other }))];
        if s.cases.len() > MAX_CASES {
            return unknown();
        }
        let body = |from: usize| {
            let mut steps = Vec::new();
            for statement in s.cases[from..].iter().flat_map(|case| flat(&case.consequent)) {
                if self.in_cases.get() >= MAX_IN_CASES {
                    return unknown();
                }
                self.in_cases.set(self.in_cases.get() + 1);
                match statement {
                    Statement::BreakStatement(_) => break,
                    other => steps.extend(self.step(other)),
                }
                if matches!(statement, Statement::ReturnStatement(_) | Statement::ThrowStatement(_) | Statement::ContinueStatement(_)) {
                    break;
                }
            }
            steps
        };
        let otherwise = s.cases.iter().position(|case| case.test.is_none()).map(body).unwrap_or_default();
        let tests = s.cases.iter().enumerate().rev().filter_map(|(i, case)| case.test.as_ref().map(|test| (i, case, test)));
        tests.fold(otherwise, |otherwise, (i, case, test)| {
            let sides = Box::new([self.expr(&s.discriminant), self.expr(test)]);
            let test = Expr { at: case.span.into(), kind: Kind::Equal(sides, true) };
            vec![Step::If(test, body(i), otherwise)]
        })
    }

    fn key(&self, key: &PropertyKey<'_>) -> Key {
        let at = key.span().into();
        match key {
            PropertyKey::StaticIdentifier(id) => Key::Name(id.name.to_string(), at),
            PropertyKey::StaticStringLiteral(s) | PropertyKey::StringLiteral(s) => match self.text(s) {
                Expr { at, kind: Kind::Text(text) } => Key::Name(text, at),
                other => Key::Computed(other),
            },
            PropertyKey::StaticNumericLiteral(n) | PropertyKey::NumericLiteral(n) => {
                Key::Name(n.value.to_string(), at)
            }
            other => other.as_expression().map_or(Key::Spread, |e| Key::Computed(self.expr(e))),
        }
    }

    fn text(&self, literal: &ast::StringLiteral<'_>) -> Expr {
        let at = Span { start: literal.span.start + 1, end: literal.span.end.saturating_sub(1) };
        let kind = literal.value.as_str().map_or(Kind::Other, |s| Kind::Text(s.to_string()));
        Expr { at, kind }
    }

    fn exprs(&self, sides: [&Expression<'_>; 2]) -> Box<[Expr; 2]> {
        Box::new(sides.map(|e| self.expr(e)))
    }

    fn arguments(&self, arguments: &[Argument<'_>]) -> Vec<Expr> {
        let argument = |a: &Argument<'_>| match a.as_expression() {
            Some(e) => self.expr(e),
            None => Expr { at: a.span().into(), kind: Kind::Other },
        };
        arguments.iter().map(argument).collect()
    }

    fn call(&self, call: &ast::CallExpression<'_>) -> Kind {
        Kind::Call(Box::new(self.expr(&call.callee)), self.arguments(&call.arguments))
    }

    fn expr(&self, expression: &Expression<'_>) -> Expr {
        let unknown = || Expr { at: expression.span().into(), kind: Kind::Other };
        self.inside(|| self.expr_inside(expression)).unwrap_or_else(unknown)
    }

    fn expr_inside(&self, expression: &Expression<'_>) -> Expr {
        let kind = match expression {
            Expression::StringLiteral(s) => return self.text(s),
            Expression::NumericLiteral(n) => Kind::Number(n.value),
            Expression::BooleanLiteral(b) => Kind::Bool(b.value),
            Expression::NullLiteral(_) => Kind::Nothing,
            Expression::Identifier(id) if id.name == "undefined" => Kind::Nothing,
            Expression::Identifier(id) if self.is_changed(id.name.as_str()) => Kind::Other,
            Expression::Identifier(id) => Kind::Name(id.name.to_string()),
            Expression::TemplateLiteral(t) => {
                let mut parts = Vec::new();
                for (i, quasi) in t.quasis.iter().enumerate() {
                    let text = quasi.value.cooked.as_ref().and_then(|c| c.as_str());
                    let text = text.unwrap_or(quasi.value.raw.as_str());
                    if !text.is_empty() {
                        parts.push(Expr { at: self.quasi(quasi), kind: Kind::Text(text.to_string()) });
                    }
                    parts.extend(t.expressions.get(i).map(|e| self.expr(e)));
                }
                Kind::Join(parts)
            }
            Expression::ConditionalExpression(c) => {
                Kind::Choose(Box::new([&c.test, &c.consequent, &c.alternate].map(|e| self.expr(e))))
            }
            Expression::LogicalExpression(l) => {
                let sides = self.exprs([&l.left, &l.right]);
                match l.operator.as_str() {
                    "&&" => Kind::And(sides),
                    "||" => Kind::Or(sides),
                    _ => Kind::Else(sides),
                }
            }
            Expression::UnaryExpression(u) => match (u.operator.as_str(), &u.argument) {
                ("!", argument) => Kind::Not(Box::new(self.expr(argument))),
                ("-", Expression::NumericLiteral(n)) => Kind::Number(-n.value),
                _ => Kind::Other,
            },
            Expression::BinaryExpression(b) => match b.operator.as_str() {
                "===" | "==" => Kind::Equal(self.exprs([&b.left, &b.right]), true),
                "!==" | "!=" => Kind::Equal(self.exprs([&b.left, &b.right]), false),
                "+" => Kind::Join(self.exprs([&b.left, &b.right]).to_vec()),
                _ => Kind::Other,
            },
            Expression::ObjectExpression(o) => Kind::Object(
                o.properties
                    .iter()
                    .map(|p| match p {
                        ObjectPropertyKind::ObjectProperty(p) => (self.key(&p.key), self.expr(&p.value)),
                        ObjectPropertyKind::MethodProperty(p) => {
                            (self.key(&p.key), Expr { at: p.span.into(), kind: Kind::Other })
                        }
                        ObjectPropertyKind::SpreadProperty(s) => (Key::Spread, self.expr(&s.argument)),
                    })
                    .collect(),
            ),
            Expression::ArrayExpression(a) => Kind::List(
                a.elements
                    .iter()
                    .map(|e| match (e, e.as_expression()) {
                        (_, Some(e)) => self.expr(e),
                        (ArrayExpressionElement::Elision(e), _) => Expr { at: e.span.into(), kind: Kind::Nothing },
                        _ => Expr { at: e.span().into(), kind: Kind::Other },
                    })
                    .collect(),
            ),
            Expression::CallExpression(call) => self.call(call),
            Expression::ChainExpression(chain) => match &chain.expression {
                ChainElement::CallExpression(call) => self.call(call),
                ChainElement::TSNonNullExpression(e) => return self.expr(&e.expression),
                other => other.as_member_expression().map_or(Kind::Other, |m| self.member(m)),
            },
            Expression::ArrowFunctionExpression(f) => {
                let body = match &f.body {
                    ArrowFunctionBody::FunctionBody(body) => self.steps(&body.statements),
                    other => vec![Step::Return(other.as_expression().map(|e| self.expr(e)))],
                };
                Kind::Function(Arc::new(Function { params: self.params(&f.params), body, has_defaults: false }))
            }
            Expression::FunctionExpression(f) => return self.function(f),
            Expression::ParenthesizedExpression(e) => return self.expr(&e.expression),
            Expression::TSAsExpression(e) => return self.expr(&e.expression),
            Expression::TSSatisfiesExpression(e) => return self.expr(&e.expression),
            Expression::TSNonNullExpression(e) => return self.expr(&e.expression),
            Expression::TSTypeAssertion(e) => return self.expr(&e.expression),
            Expression::TSInstantiationExpression(e) => return self.expr(&e.expression),
            Expression::JSXElement(e) => self.element(e),
            Expression::JSXFragment(f) => Kind::Element(Arc::new(Element {
                name: None,
                at: f.opening_fragment.span.into(),
                props: Vec::new(),
                children: self.children(&f.children),
            })),
            other => other.as_member_expression().map_or(Kind::Other, |m| self.member(m)),
        };
        Expr { at: expression.span().into(), kind }
    }

    /// The text of a template between two `${}`, without the marks around it.
    fn quasi(&self, quasi: &ast::TemplateElement<'_>) -> Span {
        let (start, end) = (quasi.span.start as usize, quasi.span.end as usize);
        let raw = quasi.value.raw.as_str();
        // Whether the span holds the marks depends on the version of the parser.
        let offset = self.src.get(start..end).and_then(|s| s.find(raw)).unwrap_or(0);
        Span { start: (start + offset) as u32, end: (start + offset + raw.len()) as u32 }
    }

    fn member(&self, member: &ast::MemberExpression<'_>) -> Kind {
        match member {
            ast::MemberExpression::StaticMemberExpression(m) => {
                Kind::Member(Box::new(self.expr(&m.object)), m.property.name.to_string())
            }
            ast::MemberExpression::ComputedMemberExpression(m) => {
                Kind::Index(self.exprs([&m.object, &m.expression]))
            }
            ast::MemberExpression::PrivateFieldExpression(_) => Kind::Other,
        }
    }

    fn element(&self, element: &ast::JSXElement<'_>) -> Kind {
        self.inside(|| self.element_inside(element)).unwrap_or(Kind::Other)
    }

    fn element_inside(&self, element: &ast::JSXElement<'_>) -> Kind {
        let opening = &element.opening_element;
        let name = match &opening.name {
            JSXElementName::Identifier(id) => id.name.to_string(),
            JSXElementName::IdentifierReference(id) => id.name.to_string(),
            JSXElementName::MemberExpression(m) => {
                let object = match &m.object {
                    JSXMemberExpressionObject::IdentifierReference(id) => id.name.to_string(),
                    _ => return Kind::Other,
                };
                format!("{object}.{}", m.property.name)
            }
            JSXElementName::NamespacedName(n) => format!("{}:{}", n.namespace.name, n.name.name),
            JSXElementName::ThisExpression(_) => return Kind::Other,
        };
        let props = opening.attributes.iter().map(|attribute| match attribute {
            JSXAttributeItem::SpreadAttribute(s) => (None, self.expr(&s.argument)),
            JSXAttributeItem::Attribute(a) => {
                let name = match &a.name {
                    JSXAttributeName::Identifier(id) => id.name.to_string(),
                    JSXAttributeName::NamespacedName(n) => format!("{}:{}", n.namespace.name, n.name.name),
                };
                let at = a.span.into();
                let value = match &a.value {
                    None => Expr { at, kind: Kind::Bool(true) },
                    Some(JSXAttributeValue::StringLiteral(s)) => self.text(s),
                    Some(JSXAttributeValue::ExpressionContainer(c)) => self.contained(&c.expression, at),
                    Some(JSXAttributeValue::Element(e)) => Expr { at, kind: self.element(e) },
                    Some(JSXAttributeValue::Fragment(_)) => Expr { at, kind: Kind::Other },
                };
                (Some(name), value)
            }
        });
        Kind::Element(Arc::new(Element {
            name: Some(name),
            at: opening.span.into(),
            props: props.collect(),
            children: self.children(&element.children),
        }))
    }

    fn contained(&self, expression: &JSXExpression<'_>, at: Span) -> Expr {
        expression.as_expression().map_or(Expr { at, kind: Kind::Nothing }, |e| self.expr(e))
    }

    fn children(&self, children: &[JSXChild<'_>]) -> Vec<Expr> {
        let unknown = || children.iter().map(|c| Expr { at: c.span().into(), kind: Kind::Other }).collect();
        self.inside(|| self.children_inside(children)).unwrap_or_else(unknown)
    }

    fn children_inside(&self, children: &[JSXChild<'_>]) -> Vec<Expr> {
        let child = |child: &JSXChild<'_>| {
            let at = child.span().into();
            Some(match child {
                JSXChild::Text(text) => return self.jsx_text(text),
                JSXChild::Element(e) => Expr { at, kind: self.element(e) },
                JSXChild::Fragment(f) => {
                    let (name, props, children) = (None, Vec::new(), self.children(&f.children));
                    Expr { at, kind: Kind::Element(Arc::new(Element { name, at, props, children })) }
                }
                JSXChild::ExpressionContainer(c) => self.contained(&c.expression, at),
                JSXChild::Spread(_) => Expr { at, kind: Kind::Other },
            })
        };
        children.iter().filter_map(child).collect()
    }

    /// Text between tags. Line breaks and the spaces around them do not count.
    fn jsx_text(&self, text: &ast::JSXText<'_>) -> Option<Expr> {
        let raw = self.src.get(text.span.start as usize..text.span.end as usize)?;
        let mut lines = raw.lines().peekable();
        let mut shown = String::new();
        let mut is_first = true;
        while let Some(line) = lines.next() {
            let mut line = if is_first { line } else { line.trim_start() };
            if lines.peek().is_some() || raw.ends_with('\n') {
                line = line.trim_end();
            }
            if !shown.is_empty() && !line.is_empty() && !is_first {
                shown.push(' ');
            }
            shown.push_str(line);
            is_first = false;
        }
        if shown.is_empty() {
            return None;
        }
        // Spaces next to a line break are layout of the code, others are text.
        let start = raw.len() - raw.trim_start().len();
        let start = if raw[..start].contains('\n') { start } else { 0 };
        let tail = raw.trim_end().len();
        let end = if raw[tail..].contains('\n') { tail } else { raw.len() };
        let at = Span { start: text.span.start + start as u32, end: text.span.start + end.max(start) as u32 };
        // The parser has already replaced entities such as `&nbsp;`.
        let kind = if shown.contains('&') { Kind::Text(text.value.trim().to_string()) } else { Kind::Text(shown) };
        Some(Expr { at, kind })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(src: &str) -> Module {
        Module::parse(src, SourceType::tsx()).unwrap()
    }

    fn slice(src: &str, at: Span) -> &str {
        &src[at.start as usize..at.end as usize]
    }

    /// Every link of a chain holds the ones before it, so reading it goes as deep as it is long.
    #[test]
    fn endless_chains_are_safe_to_read() {
        for link in [".b", "()", "[0]", "!", " as any", " satisfies A", "?.b", "`a`", "+a", "/a", " in a", "({})", ".then(() => { a.b(); c; })"] {
            let chain = format!("a{}", link.repeat(150_000 / 3 / link.len()));
            for src in [
                format!("export const x = {chain};"),
                format!("export function X() {{ {chain}; return <a b={{{chain}}}>{{{chain}}}</a>; }}"),
                format!("const r = /[/*]/;\nexport const X = () => <p className={{{chain}}}>Hi</p>;"),
                format!("export const X = () => <p>http://{{{chain}}}</p>;"),
                format!("export const X = () => <p>so: '{{{chain}}}'</p>;"),
            ] {
                // Those that look like nesting are refused before.
                let is_refused = ["!", "?.b", "+a", "?"].iter().any(|start| link.starts_with(start));
                assert!(Module::parse(&src, SourceType::tsx()).is_some() || is_refused, "{link}: {}", &src[..60]);
            }
        }
    }

    #[test]
    fn a_file_with_many_values_that_change_is_read_quickly() {
        let lines: String = (0..20_000).map(|i| format!("let a{i} = 1; a{i} = 2;\n")).collect();
        let started = std::time::Instant::now();
        let module = Module::parse(&format!("{lines}const b = 1; const c = [a1, b];"), SourceType::tsx()).unwrap();
        assert!(matches!(&module.values["c"].kind, Kind::List(items) if matches!(items[..], [Expr { kind: Kind::Other, .. }, Expr { kind: Kind::Name(_), .. }])));
        // Before, it took minutes.
        assert!(started.elapsed().as_secs() < 20);
    }

    #[test]
    fn what_is_too_deep_is_unknown_and_the_rest_is_read() {
        for (open, close) in [
            ("(", ")"), ("[", "]"), ("{a:", "}"), ("<a>", "</a>"), ("<>", "</>"), ("()=>{return ", "}"), ("({a:b=", "})=>1"), ("a?1:", ""), ("async()=>{if(a)return ", "}"),
        ] {
            // The text in front hides it from the first check.
            let (open, close) = (open.repeat(5_000), close.repeat(5_000));
            let src = format!("const r = /[/*]/; export const deep = {open}1{close};\nexport const near = 'p-4';");
            let module = parse(&src);
            assert!(module.values.contains_key("deep") && matches!(module.values["near"].kind, Kind::Text(_)), "{}", &src[..60]);
        }
    }

    #[test]
    fn values_know_their_place() {
        let src = "export const sizes = { small: \"w-60\" };\nconst t = (a: string) => `p-2 ${a} m-1`;\n\
                   export function Card() { return <div className=\"p-7\">\n  Fonte: X\n  </div>; }";
        let module = parse(src);
        let Kind::Object(sizes) = &module.values["sizes"].kind else { panic!() };
        assert_eq!(slice(src, sizes[0].1.at), "w-60");
        let Kind::Function(t) = &module.values["t"].kind else { panic!() };
        let Step::Return(Some(Expr { kind: Kind::Join(parts), .. })) = &t.body[0] else { panic!() };
        assert_eq!((slice(src, parts[0].at), slice(src, parts[2].at)), ("p-2 ", " m-1"));
        let Kind::Function(card) = &module.values["Card"].kind else { panic!() };
        let Step::Return(Some(Expr { kind: Kind::Element(div), .. })) = &card.body[0] else { panic!() };
        assert_eq!(slice(src, div.props[0].1.at), "p-7");
        assert_eq!(slice(src, div.children[0].at), "Fonte: X");
        assert!(matches!(&div.children[0].kind, Kind::Text(t) if t == "Fonte: X"));
        assert_eq!(module.exports["Card"], "Card");
    }

    #[test]
    fn imports_and_exports_are_followed_by_name() {
        let module = parse(
            "import A, { B as C } from './a'; import * as D from 'd'; export * from './e';\n\
             export { F as G } from './f'; export { C as H }; export default () => null;",
        );
        assert_eq!(module.imports["A"], ("./a".into(), Taken::Name(DEFAULT.into())));
        assert_eq!(module.imports["C"], ("./a".into(), Taken::Name("B".into())));
        assert_eq!(module.imports["D"], ("d".into(), Taken::All));
        assert_eq!(module.passes_all, ["./e"]);
        assert_eq!(module.passed_on["G"], ("./f".into(), Taken::Name("F".into())));
        assert_eq!((&*module.exports["H"], &*module.exports[DEFAULT]), ("C", DEFAULT));
    }
}
