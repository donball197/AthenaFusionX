use anyhow::Result;
use std::path::Path;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use wasmtime::{Caller, Engine, Linker, Module, Store};
use wasmtime_wasi::p1::{self, WasiP1Ctx};
use wasmtime_wasi::WasiCtxBuilder;

// 1. Define a custom state that holds BOTH WASI and your own host resources
pub struct HostState {
    pub wasi: WasiP1Ctx,
    // Add your turbovec index or other host resources here later:
    // pub vector_vault: Option<std::sync::Arc<VectorVault>>,
}

pub struct SidecarHost {
    engine: Engine,
    shutdown: Arc<AtomicBool>,
}

impl SidecarHost {
    pub fn new(_dummy: bool) -> Result<Self> {
        let mut config = wasmtime::Config::new();
        config.wasm_backtrace_details(wasmtime::WasmBacktraceDetails::Enable);
        config.epoch_interruption(true);
        let engine = Engine::new(&config)?;
        Ok(Self {
            engine,
            shutdown: Arc::new(AtomicBool::new(false)),
        })
    }

    pub fn request_shutdown(&self) {
        if !self.shutdown.swap(true, Ordering::SeqCst) {
            self.engine.increment_epoch();
        }
    }

    pub fn load_and_run(&self, wasm_path: &Path) -> Result<()> {
        self.load_and_run_with_hook(wasm_path, || {})
    }

    fn load_and_run_with_hook<F>(&self, wasm_path: &Path, before_guest: F) -> Result<()>
    where
        F: FnOnce(),
    {
        if self.shutdown.load(Ordering::SeqCst) {
            return Err(anyhow::anyhow!("sidecar host is shutting down"));
        }

        let module = Module::from_file(&self.engine, wasm_path)?;
        if self.shutdown.load(Ordering::SeqCst) {
            return Err(anyhow::anyhow!("sidecar host is shutting down"));
        }

        // 2. Linker must now be typed to our custom HostState
        let mut linker: Linker<HostState> = Linker::new(&self.engine);

        // 3. Link WASI by providing a closure to extract WasiP1Ctx from HostState
        p1::add_to_linker_sync(&mut linker, |state: &mut HostState| &mut state.wasi)?;

        // =====================================================================
        // ⚡ HOST FUNCTION BRIDGE: This is where we expose Rust to Wasm
        // =====================================================================
        linker.func_wrap(
            "env",
            "search_memories",
            |_caller: Caller<'_, HostState>, ptr: u32, dim: u32| -> u32 {
                println!(
                    ">> [HOST] Intercepted Wasm call to search_memories(ptr: {}, dim: {})",
                    ptr, dim
                );

                // Memory bridge logic goes here...
                // 1. Read float array from caller.get_export("memory")
                // 2. Pass to turbovec
                // 3. Write results back

                0 // Return memory pointer of results
            },
        )?;
        // =====================================================================

        let wasi = WasiCtxBuilder::new()
            .inherit_stdout()
            .inherit_stderr()
            .build_p1();

        // 4. Initialize the Store with our composite HostState
        let mut store = Store::new(&self.engine, HostState { wasi });
        store.set_epoch_deadline(1);
        store.epoch_deadline_trap();

        if self.shutdown.load(Ordering::SeqCst) {
            return Err(anyhow::anyhow!("sidecar host is shutting down"));
        }

        // Test hook runs only after the Store deadline is established.
        before_guest();

        let instance = linker.instantiate(&mut store, &module)?;

        if self.shutdown.load(Ordering::SeqCst) {
            return Err(anyhow::anyhow!("sidecar host is shutting down"));
        }

        let start = instance.get_typed_func::<(), ()>(&mut store, "_start")?;
        if self.shutdown.load(Ordering::SeqCst) {
            return Err(anyhow::anyhow!("sidecar host is shutting down"));
        }
        start.call(&mut store, ())?;

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::SidecarHost;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn epoch_interruption_stops_infinite_loop_guest() {
        // Minimal valid WASM module: _start() -> (loop (br 0))
        let wasm: &[u8] = &[
            0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
            0x01, 0x04, 0x01, 0x60, 0x00, 0x00,
            0x03, 0x02, 0x01, 0x00,
            0x07, 0x09, 0x01, 0x06,
            0x5f, 0x73, 0x74, 0x61, 0x72, 0x74, 0x00, 0x00,
            0x0a, 0x09, 0x01, 0x07,
            0x00, 0x03, 0x40, 0x0c, 0x00, 0x0b, 0x0b,
        ];
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir()
            .join(format!("afx_sidecar_loop_{nonce}.wasm"));
        std::fs::write(&path, wasm).unwrap();

        let host = SidecarHost::new(true).unwrap();
        let engine = host.engine.clone();
        let res = host.load_and_run_with_hook(&path, move || {
            // The Store deadline is already set; this deterministically
            // advances the epoch before the infinite guest starts.
            engine.increment_epoch();
        });
        let _ = std::fs::remove_file(&path);
        assert!(res.is_err(), "expected epoch trap on infinite loop");
    }
}

#[cfg(test)]
mod shutdown_tests {
    use super::SidecarHost;

    #[test]
    fn queued_sidecar_is_rejected_after_shutdown() {
        let host = SidecarHost::new(true).unwrap();
        host.request_shutdown();
        host.request_shutdown();

        let missing = std::path::Path::new("/nonexistent/afx-queued-sidecar.wasm");
        let err = host.load_and_run(missing).unwrap_err();
        assert!(err.to_string().contains("shutting down"));
    }
}
