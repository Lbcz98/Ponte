use std::panic::{catch_unwind, AssertUnwindSafe};

use ponte_core::{PonteError, Result};
use wasmi::errors::ErrorKind;
use wasmi::{Config, EnforcedLimits, Engine, Linker, Module, Store, StoreLimits, StoreLimitsBuilder, TrapCode};

pub const MAX_PLUGIN_BYTES: usize = 4 * 1024 * 1024;
const MAX_ANSWER_BYTES: usize = 8 * 1024 * 1024;
const MAX_MEMORY_BYTES: usize = 128 * 1024 * 1024;
const MAX_TABLE_ITEMS: usize = 100_000;
/// About one for each instruction, so that it does not depend on the machine.
const FUEL: u64 = 1_000_000_000;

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
        config.consume_fuel(true).enforced_limits(EnforcedLimits::strict());
        let engine = Engine::new(&config);
        let module = guard(|| Module::new(&engine, wasm))?
            .map_err(|e| PonteError::InvalidArgument(format!("this is not a plugin that Ponte can run: {e}")))?;
        if let Some(import) = module.imports().next() {
            return Err(PonteError::InvalidArgument(format!(
                "the plugin asks for `{}.{}`, but plugins get no access to anything outside",
                import.module(),
                import.name()
            )));
        }
        Ok(Self { module })
    }

    pub(crate) fn call(&self, input: &[u8]) -> Result<Vec<u8>> {
        guard(|| self.call_unguarded(input))?
    }

    fn call_unguarded(&self, input: &[u8]) -> Result<Vec<u8>> {
        let limits = StoreLimitsBuilder::new()
            .memory_size(MAX_MEMORY_BYTES)
            .memories(1)
            .table_elements(MAX_TABLE_ITEMS)
            .tables(4)
            .instances(1)
            .build();
        let mut store = Store::new(self.module.engine(), limits);
        store.limiter(|limits: &mut StoreLimits| limits);
        store.set_fuel(FUEL).map_err(failed)?;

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
        let at = alloc.call(&mut store, size).map_err(failed)?;
        let outside = |what: &str| PonteError::InvalidArgument(format!("the plugin gives {what} outside of its memory"));
        memory.write(&mut store, at as usize, input).map_err(|_| outside("room"))?;
        let answer = run.call(&mut store, (at, size)).map_err(failed)?;
        let (at, size) = ((answer >> 32) as usize, answer as u32 as usize);
        if size > MAX_ANSWER_BYTES {
            return Err(PonteError::LimitExceeded("the answer of the plugin is too large".into()));
        }
        let bytes = at.checked_add(size).and_then(|end| memory.data(&store).get(at..end));
        bytes.map(<[u8]>::to_vec).ok_or_else(|| outside("an answer"))
    }
}

fn failed(e: wasmi::Error) -> PonteError {
    match e.as_trap_code() {
        Some(TrapCode::OutOfFuel) => PonteError::LimitExceeded("the plugin takes too long".into()),
        Some(TrapCode::StackOverflow) => PonteError::LimitExceeded("the plugin calls itself too often".into()),
        Some(TrapCode::UnreachableCodeReached) => PonteError::InvalidArgument("the plugin has crashed".into()),
        _ if matches!(e.kind(), ErrorKind::ResumableOutOfFuel(_)) => {
            PonteError::LimitExceeded("the plugin takes too long".into())
        }
        _ => PonteError::InvalidArgument(format!("the plugin has failed: {e}")),
    }
}

/// A mistake in the interpreter must not end Ponte.
fn guard<T>(work: impl FnOnce() -> T) -> Result<T> {
    catch_unwind(AssertUnwindSafe(work)).map_err(|_| PonteError::Internal("the plugin could not be run".into()))
}
