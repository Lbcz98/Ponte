use std::error::Error;

use ponte_core::{PonteError, Result, MAX_SHADER_BYTES};
use wgpu::naga::{
    self,
    front::wgsl,
    proc::GlobalCtx,
    valid::{Capabilities, FunctionInfo, ModuleInfo, ValidationFlags, Validator},
    AddressSpace, BinaryOperator, Block, Expression, Function, GlobalVariable, Handle, Literal, Module, Scalar,
    Span, Statement, TypeInner, VectorSize,
};

/// Work that one pixel may do in loops, in about the number of WGSL operations.
pub(crate) const PIXEL_BUDGET: u32 = 250_000;
/// Work of the code itself, with every call written out and each loop run once. Drivers write out
/// calls when they compile, so this also limits how long that takes.
const MAX_CODE_COST: u32 = 20_000;
/// The largest type, and what all variables of a module may take together.
const MAX_TYPE_BYTES: u32 = 4 * 1024;
const MAX_VARIABLE_BYTES: u32 = 16 * 1024;

const BUDGET: &str = "ponte_budget";
const NEVER: &str = "ponte_never";
pub(crate) const VERTEX: &str = "ponte_vertex";
pub(crate) const FRAGMENT: &str = "ponte_fragment";

/// Goes after the fill, so that the lines in messages are those of the fill. A pixel that ran out
/// of budget is red without alpha, which no other pixel can be: their colors are at most the alpha.
/// `ponte_never` is false, which the driver cannot know: see [`Limiter::charge`].
const FRAME: &str = "
struct PonteFrame { size: vec2<f32>, pixels: vec2<f32> }
@group(0) @binding(0) var<uniform> ponte_frame: PonteFrame;
var<private> ponte_budget: u32;
var<private> ponte_never: bool;

@vertex
fn ponte_vertex(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    return vec4<f32>(f32(i & 1u) * 4.0 - 1.0, f32(i >> 1u) * 4.0 - 1.0, 0.0, 1.0);
}

@fragment
fn ponte_fragment(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    ponte_budget = PIXEL_BUDGETu;
    ponte_never = ponte_frame.pixels.x < 0.0;
    let ponte_out = fill(position.xy / ponte_frame.pixels * ponte_frame.size, ponte_frame.size);
    if ponte_budget == 0u { return vec4<f32>(1.0, 0.0, 0.0, 0.0); }
    let ponte_color = clamp(ponte_out, vec4<f32>(), vec4<f32>(1.0));
    return vec4<f32>(min(ponte_color.rgb * ponte_color.a, vec3<f32>(ponte_color.a)), ponte_color.a);
}
";

/// The names of WGSL that [`FRAME`] uses. A shader could give them another meaning.
const FRAME_NAMES: [&str; 7] = ["f32", "u32", "vec2", "vec3", "vec4", "clamp", "min"];

fn invalid(why: impl std::fmt::Display) -> PonteError {
    PonteError::InvalidArgument(format!("shader: {why}"))
}

fn at_line(line: Option<u32>, why: impl std::fmt::Display) -> PonteError {
    match line {
        Some(line) => invalid(format_args!("line {line}: {why}")),
        None => invalid(why),
    }
}

fn parse(source: &str) -> Result<Module> {
    wgsl::parse_str(source).map_err(|e| at_line(e.location(source).map(|l| l.line_number), e.message()))
}

/// The module to draw `source` with. Its loops stop when a pixel has used up its budget.
pub(crate) fn limited(source: &str) -> Result<Module> {
    if source.len() > MAX_SHADER_BYTES {
        return Err(PonteError::LimitExceeded(format!("a shader has at most {MAX_SHADER_BYTES} bytes")));
    }
    if let Some(why) = crate::nesting::too_deep(source).or_else(|| crate::growth::too_large(source)) {
        return Err(PonteError::LimitExceeded(why));
    }
    // Alone first: what is wrong with it should not be reported in Ponte's own lines.
    let own = parse(source)?;
    if !own.entry_points.is_empty() {
        return Err(invalid("leave out @vertex, @fragment and @compute functions: Ponte adds its own"));
    }
    let is_fill = |f: &&Function| f.name.as_deref() == Some("fill");
    if !own.functions.iter().map(|(_, f)| f).find(is_fill).is_some_and(|f| takes_a_place(&own, f)) {
        return Err(invalid("it needs a function `fn fill(at: vec2f, size: vec2f) -> vec4f`"));
    }
    if own.global_variables.iter().any(|(_, v)| v.space != AddressSpace::Private) {
        return Err(invalid("only `var<private>` is available: there are no textures or buffers"));
    }
    if own.overrides.iter().any(|(_, o)| o.init.is_none()) {
        return Err(invalid("an `override` needs a value"));
    }
    if let Some(name) = crate::growth::declared(source).into_iter().find(|n| FRAME_NAMES.contains(&n.as_str())) {
        return Err(invalid(format_args!("`{name}` is a name of WGSL itself: use another one")));
    }

    let whole = format!("{source}{}", FRAME.replace("PIXEL_BUDGET", &PIXEL_BUDGET.to_string()));
    let mut module = parse(&whole)?;
    check_sizes(&module)?;
    let info = Validator::new(ValidationFlags::all(), Capabilities::empty()).validate(&module).map_err(|e| {
        let mut why: &dyn Error = e.as_inner();
        while let Some(inner) = why.source() {
            why = inner;
        }
        // The smallest place is the code itself, such as an argument where it is declared, and the
        // largest the function around it.
        let mut places: Vec<_> = e.spans().filter_map(|(span, _)| span.to_range()).collect();
        places.sort_by_key(|r| r.len());
        let line = |r: &std::ops::Range<usize>| whole[..r.start].matches('\n').count() + 1;
        match &places[..] {
            [] => invalid(why),
            [code, .., function] if !whole[code.clone()].contains('\n') => invalid(format_args!(
                "in the function at line {}, `{}` of line {}: {why}",
                line(function),
                &whole[code.clone()],
                line(code)
            )),
            [code, ..] => invalid(format_args!("in the function at line {}: {why}", line(code))),
        }
    })?;
    limit_loops(&mut module, &info)?;
    Ok(module)
}

fn takes_a_place(module: &Module, f: &Function) -> bool {
    let is_vector = |ty: Handle<naga::Type>, of: VectorSize| {
        matches!(module.types[ty].inner, TypeInner::Vector { size, scalar: Scalar::F32 } if size == of)
    };
    f.arguments.len() == 2
        && f.arguments.iter().all(|a| is_vector(a.ty, VectorSize::Bi))
        && f.result.as_ref().is_some_and(|r| is_vector(r.ty, VectorSize::Quad))
}

fn check_sizes(module: &Module) -> Result<()> {
    let bytes = |ty: Handle<naga::Type>| module.types[ty].inner.try_size(module.to_ctx()).unwrap_or(u32::MAX);
    if module.types.iter().any(|(ty, _)| bytes(ty) > MAX_TYPE_BYTES) {
        return Err(invalid(format_args!("a type has at most {MAX_TYPE_BYTES} bytes")));
    }
    let locals = module.functions.iter().flat_map(|(_, f)| f.local_variables.iter().map(|(_, v)| v.ty));
    let globals = module.global_variables.iter().map(|(_, v)| v.ty);
    if locals.chain(globals).map(bytes).fold(0, u32::saturating_add) > MAX_VARIABLE_BYTES {
        return Err(invalid(format_args!("all variables together have at most {MAX_VARIABLE_BYTES} bytes")));
    }
    Ok(())
}

#[derive(Clone, Copy, Default)]
struct Cost {
    /// Of all code, with each loop run once.
    code: u32,
    /// Of what runs outside loops, which pay for themselves.
    run: u32,
}

impl Cost {
    fn of(cost: u32) -> Self {
        Self { code: cost, run: cost }
    }

    fn and(self, other: Self) -> Self {
        Self { code: self.code.saturating_add(other.code), run: self.run.saturating_add(other.run) }
    }
}

fn limit_loops(module: &mut Module, info: &ModuleInfo) -> Result<()> {
    let global = |name| {
        let found = module.global_variables.iter().find(|(_, v)| v.name.as_deref() == Some(name));
        found.map(|(handle, _)| handle).ok_or_else(|| PonteError::Internal(format!("no {name}")))
    };
    let (budget, never) = (global(BUDGET)?, global(NEVER)?);

    // A function can only call those before it, and there is no recursion.
    let mut costs: Vec<Cost> = Vec::with_capacity(module.functions.len());
    let handles: Vec<_> = module.functions.iter().map(|(handle, _)| handle).collect();
    for handle in handles {
        let mut f = std::mem::take(&mut module.functions[handle]);
        let mut limiter = Limiter { budget, never, costs: &costs, info: &info[handle], ctx: module.to_ctx() };
        let variables = f.local_variables.iter().map(|(_, v)| limiter.size_cost(&module.types[v.ty].inner));
        let variables = variables.fold(1, u32::saturating_add);
        let mut body = std::mem::take(&mut f.body);
        let cost = limiter.block(&mut body, &mut f.expressions).and(Cost::of(variables));
        f.body = body;
        module.functions[handle] = f;
        if cost.code > MAX_CODE_COST {
            return Err(PonteError::LimitExceeded("the shader has too much code, counting every call".into()));
        }
        costs.push(cost);
    }
    Ok(())
}

struct Limiter<'a> {
    budget: Handle<GlobalVariable>,
    never: Handle<GlobalVariable>,
    /// Of the functions before this one.
    costs: &'a [Cost],
    info: &'a FunctionInfo,
    ctx: GlobalCtx<'a>,
}

impl Limiter<'_> {
    /// Copying a large value takes longer than adding two numbers.
    fn size_cost(&self, ty: &TypeInner) -> u32 {
        1 + ty.try_size(self.ctx).unwrap_or(u32::MAX) / 16
    }

    /// Put a budget on the loops in `block`, and return what it costs.
    fn block(&mut self, block: &mut Block, expressions: &mut naga::Arena<Expression>) -> Cost {
        let mut cost = Cost::default();
        for (mut statement, span) in std::mem::take(block).span_into_iter() {
            cost = cost.and(match &mut statement {
                Statement::Emit(range) => range
                    .clone()
                    .map(|e| Cost::of(self.size_cost(self.info[e].ty.inner_with(self.ctx.types))))
                    .fold(Cost::default(), Cost::and),
                Statement::Block(inner) => self.block(inner, expressions),
                Statement::If { accept, reject, .. } => {
                    self.block(accept, expressions).and(self.block(reject, expressions)).and(Cost::of(1))
                }
                Statement::Switch { cases, .. } => {
                    cases.iter_mut().map(|c| self.block(&mut c.body, expressions)).fold(Cost::of(1), Cost::and)
                }
                Statement::Loop { body, continuing, break_if } => {
                    let once = self
                        .block(body, expressions)
                        .and(self.block(continuing, expressions))
                        .and(Cost::of(4));
                    self.charge(continuing, break_if, expressions, once.run);
                    // The round in which it breaks or returns does not get to its end. It is paid right
                    // before the loop: the code around may not get there, such as with an `if`.
                    self.take(block, expressions, once.run);
                    Cost { code: once.code, run: 4 }
                }
                Statement::Call { function, .. } => {
                    self.costs.get(function.index()).copied().unwrap_or(Cost::of(u32::MAX)).and(Cost::of(1))
                }
                _ => Cost::of(1),
            });
            block.push(statement, span);
        }
        cost
    }

    /// `budget = select(budget - cost, 0, budget <= cost)`
    fn take(&self, block: &mut Block, expressions: &mut naga::Arena<Expression>, cost: u32) {
        let span = Span::UNDEFINED;
        let mut add = |e| expressions.append(e, span);
        let pointer = add(Expression::GlobalVariable(self.budget));
        let price = add(Expression::Literal(Literal::U32(cost)));
        let zero = add(Expression::Literal(Literal::U32(0)));
        let left = add(Expression::Load { pointer });
        let is_spent = add(Expression::Binary { op: BinaryOperator::LessEqual, left, right: price });
        let rest = add(Expression::Binary { op: BinaryOperator::Subtract, left, right: price });
        let value = add(Expression::Select { condition: is_spent, accept: zero, reject: rest });
        block.push(Statement::Emit(naga::Range::new_from_bounds(left, value)), span);
        block.push(Statement::Store { pointer, value }, span);
    }

    /// The budget is taken at the end of each round, and the loop ends when it is 0. Once the budget is
    /// gone, every other loop ends after its round as well.
    ///
    /// If the driver knows all that decides when a loop ends, Mesa goes through its rounds while it
    /// compiles. For thousands of rounds that takes minutes and gigabytes. So the loop also ends if
    /// `ponte_never`, and the budget is not taken at the start, next to the count of rounds that wgpu adds.
    fn charge(
        &self,
        continuing: &mut Block,
        break_if: &mut Option<Handle<Expression>>,
        expressions: &mut naga::Arena<Expression>,
        cost: u32,
    ) {
        self.take(continuing, expressions, cost);

        let span = Span::UNDEFINED;
        let mut add = |e| expressions.append(e, span);
        let pointer = add(Expression::GlobalVariable(self.budget));
        let never = add(Expression::GlobalVariable(self.never));
        let zero = add(Expression::Literal(Literal::U32(0)));
        // From what was stored: for Metal, naga reads the budget again where the loop ends.
        let left = add(Expression::Load { pointer });
        let is_spent = add(Expression::Binary { op: BinaryOperator::Equal, left, right: zero });
        let never = add(Expression::Load { pointer: never });
        let mut ends = add(Expression::Binary { op: BinaryOperator::LogicalOr, left: is_spent, right: never });
        if let Some(own) = *break_if {
            ends = add(Expression::Binary { op: BinaryOperator::LogicalOr, left: ends, right: own });
        }
        continuing.push(Statement::Emit(naga::Range::new_from_bounds(left, ends)), span);
        *break_if = Some(ends);
    }
}
