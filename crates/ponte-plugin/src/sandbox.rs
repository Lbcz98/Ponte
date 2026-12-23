use std::panic::{catch_unwind, AssertUnwindSafe};
use std::time::{Duration, Instant};

use ponte_core::{printable, PonteError, Result};
use wasmi::{
    CompilationMode, Config, EnforcedLimits, Engine, Linker, Module, Store, StoreLimits, StoreLimitsBuilder, TrapCode,
    TypedFunc, TypedResumableCall, WasmParams, WasmResults,
};

pub const MAX_PLUGIN_BYTES: usize = 4 * 1024 * 1024;
/// Reading JSON can take a hundred times its size.
const MAX_ANSWER_BYTES: usize = 1024 * 1024;
const MAX_MEMORY_BYTES: usize = 128 * 1024 * 1024;
const MAX_TABLE_ITEMS: usize = 100_000;
/// About one for each instruction.
const FUEL: u64 = 1_000_000_000;
/// After this much, a plugin stops for a look at the clock: reading memory all over the place takes
/// a hundred times as long as counting.
const FUEL_AT_ONCE: u64 = 2_000_000;
const MAX_TIME: Duration = Duration::from_secs(10);

/// A plugin that can be run. Each run starts from the beginning, so none can leave something behind.
pub struct Plugin {
    module: Module,
}

pub(crate) fn too_large() -> PonteError {
    PonteError::LimitExceeded(format!("a plugin has at most {} MB", MAX_PLUGIN_BYTES / 1024 / 1024))
}

impl Plugin {
    /// Checks the program, and that it asks for nothing.
    pub fn new(wasm: &[u8]) -> Result<Self> {
        if wasm.len() > MAX_PLUGIN_BYTES {
            return Err(too_large());
        }
        let mut config = Config::default();
        config
            .consume_fuel(true)
            .enforced_limits(EnforcedLimits::strict())
            // Blocks with many values can make a small program take gigabytes.
            .wasm_multi_value(false)
            // It could not be stopped by the clock.
            .allow_start_fn(false)
            .compilation_mode(CompilationMode::Eager);
        let engine = Engine::new(&config);
        let module = guard(|| Module::new(&engine, wasm))?
            .map_err(|e| PonteError::InvalidArgument(format!("this is not a plugin that Ponte can run: {}", printable(&e.to_string()))))?;
        if let Some(import) = module.imports().next() {
            return Err(PonteError::InvalidArgument(format!(
                "the plugin asks for `{}.{}`, but plugins get no access to anything outside",
                printable(import.module()),
                printable(import.name())
            )));
        }
        Ok(Self { module })
    }

    pub(crate) fn call(&self, input: &[u8]) -> Result<Vec<u8>> {
        guard(|| self.call_within(input, MAX_TIME))?
    }

    fn call_within(&self, input: &[u8], time: Duration) -> Result<Vec<u8>> {
        let limits = StoreLimitsBuilder::new()
            .memory_size(MAX_MEMORY_BYTES)
            .memories(1)
            .table_elements(MAX_TABLE_ITEMS)
            .tables(4)
            .instances(1)
            .build();
        let mut store = Store::new(self.module.engine(), limits);
        store.limiter(|limits: &mut StoreLimits| limits);
        let mut budget = Budget { fuel: FUEL, end: Instant::now() + time };

        let instance = Linker::new(self.module.engine()).instantiate_and_start(&mut store, &self.module).map_err(failed)?;
        let missing = |what: &str| PonteError::InvalidArgument(format!("the plugin does not export {what}"));
        let memory = instance.get_memory(&store, "memory").ok_or_else(|| missing("`memory`"))?;
        let alloc = instance
            .get_typed_func::<u32, u32>(&store, "alloc")
            .map_err(|_| missing("`alloc(size: i32) -> i32`"))?;
        let run = instance
            .get_typed_func::<(u32, u32), u64>(&store, "run")
            .map_err(|_| missing("`run(at: i32, size: i32) -> i64`"))?;

        let size = input.len() as u32;
        let at = budget.spend(&mut store, &alloc, size)?;
        let outside = |what: &str| PonteError::InvalidArgument(format!("the plugin gives {what} outside of its memory"));
        memory.write(&mut store, at as usize, input).map_err(|_| outside("room"))?;
        let answer = budget.spend(&mut store, &run, (at, size))?;
        let (at, size) = ((answer >> 32) as usize, answer as u32 as usize);
        if size > MAX_ANSWER_BYTES {
            return Err(PonteError::LimitExceeded("the answer of the plugin is too large".into()));
        }
        let bytes = at.checked_add(size).and_then(|end| memory.data(&store).get(at..end));
        bytes.map(<[u8]>::to_vec).ok_or_else(|| outside("an answer"))
    }
}

/// What is left for a run.
struct Budget {
    fuel: u64,
    end: Instant,
}

impl Budget {
    fn spend<P: WasmParams, R: WasmResults>(
        &mut self,
        store: &mut Store<StoreLimits>,
        function: &TypedFunc<P, R>,
        params: P,
    ) -> Result<R> {
        self.refill(store, 0)?;
        let mut call = function.call_resumable(&mut *store, params).map_err(failed)?;
        loop {
            call = match call {
                TypedResumableCall::Finished(result) => return Ok(result),
                TypedResumableCall::OutOfFuel(paused) => {
                    self.refill(store, paused.required_fuel())?;
                    paused.resume(&mut *store).map_err(failed)?
                }
                TypedResumableCall::HostTrap(_) => return Err(PonteError::Internal("a plugin called Ponte".into())),
            };
        }
    }

    /// One instruction may need more than the rest, such as filling the whole memory.
    fn refill(&mut self, store: &mut Store<StoreLimits>, needed: u64) -> Result<()> {
        let fuel = needed.max(FUEL_AT_ONCE);
        if fuel > self.fuel || Instant::now() >= self.end {
            return Err(PonteError::LimitExceeded("the plugin takes too long".into()));
        }
        self.fuel -= fuel;
        store.set_fuel(fuel).map_err(failed)
    }
}

fn failed(e: wasmi::Error) -> PonteError {
    match e.as_trap_code() {
        Some(TrapCode::StackOverflow) => PonteError::LimitExceeded("the plugin calls itself too often".into()),
        Some(TrapCode::UnreachableCodeReached) => PonteError::InvalidArgument("the plugin has crashed".into()),
        _ => PonteError::InvalidArgument(format!("the plugin has failed: {}", printable(&e.to_string()))),
    }
}

/// A mistake in the interpreter must not end Ponte.
fn guard<T>(work: impl FnOnce() -> T) -> Result<T> {
    catch_unwind(AssertUnwindSafe(work)).map_err(|_| PonteError::Internal("the plugin could not be run".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_is_counted_also_when_there_is_time() {
        let limits = StoreLimitsBuilder::new().build();
        let mut config = Config::default();
        config.consume_fuel(true);
        let mut store = Store::new(&Engine::new(&config), limits);
        let mut budget = Budget { fuel: 3 * FUEL_AT_ONCE, end: Instant::now() + Duration::from_secs(3600) };
        budget.refill(&mut store, 0).unwrap();
        budget.refill(&mut store, 2 * FUEL_AT_ONCE).unwrap();
        assert!(budget.refill(&mut store, 0).is_err());
    }

    #[test]
    fn one_instruction_may_fill_the_whole_memory() {
        let wat = r#"(module (memory (export "memory") 2048)
            (func (export "alloc") (param i32) (result i32) (i32.const 0))
            (func (export "run") (param i32 i32) (result i64)
                (memory.fill (i32.const 0) (i32.const 32) (i32.const 134217728)) (i64.const 2)))"#;
        assert_eq!(Plugin::new(&wat::parse_str(wat).unwrap()).unwrap().call(b"{}").unwrap(), b"  ");
    }

    #[test]
    fn the_clock_stops_a_plugin_too() {
        let wat = r#"(module (memory (export "memory") 1)
            (func (export "alloc") (param i32) (result i32) (i32.const 0))
            (func (export "run") (param i32 i32) (result i64) (loop $l (br $l)) (unreachable)))"#;
        let plugin = Plugin::new(&wat::parse_str(wat).unwrap()).unwrap();
        let start = Instant::now();
        let error = plugin.call_within(b"{}", Duration::from_millis(20)).unwrap_err().to_string();
        assert!(error.contains("takes too long"), "{error}");
        assert!(start.elapsed() < Duration::from_secs(1), "{:?}", start.elapsed());
    }
}
